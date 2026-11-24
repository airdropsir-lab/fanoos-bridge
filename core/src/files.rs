//! File transfer between PC and phone over the normal session (works on LAN and relay).
//!
//! Sender: `file_offer`, then `file_chunk`s (base64, at most [FILE_WINDOW] unacknowledged),
//! then `file_done`. Receiver: `file_ack` for every chunk; `file_cancel` from either side aborts.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::Engine;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;

use crate::protocol::{FileOffer, FromPc, FILE_CHUNK_BYTES, FILE_WINDOW};
use crate::{BridgeEvent, Inner};

const ACK_TIMEOUT: Duration = Duration::from_secs(45);

/// Outgoing transfers run on their own small runtime: `send_file` is called from
/// plain threads (Tauri commands) where no Tokio runtime is current.
fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("fbridge-files")
            .enable_all()
            .build()
            .expect("file transfer runtime")
    })
}

pub(crate) struct Incoming {
    device_id: String,
    name: String,
    path: PathBuf,
    file: File,
    size: u64,
    got: u64,
    next_seq: u64,
    last_report: u64,
}

#[derive(Default)]
pub(crate) struct Transfers {
    pub incoming: HashMap<String, Incoming>,
    /// Outgoing transfer id -> channel for acks from the phone.
    pub acks: HashMap<String, mpsc::UnboundedSender<u64>>,
}

/// Keeps only a safe file name (no folders, no characters Windows rejects).
pub fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .map(|c| if "<>:\"|?*".contains(c) || c.is_control() { '_' } else { c })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    let cleaned: String = cleaned.chars().take(150).collect();
    if cleaned.is_empty() {
        "file".to_string()
    } else {
        cleaned
    }
}

/// `dir/name`, or `dir/name (1).ext` ... if it already exists.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (1..10_000)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

fn send_to(inner: &Inner, device_id: &str, m: FromPc) -> bool {
    inner.sessions.lock().unwrap().get(device_id).map(|s| s.tx.send(m).is_ok()).unwrap_or(false)
}

fn progress(inner: &Inner, device_id: &str, id: &str, name: &str, done: u64, size: u64, incoming: bool) {
    let _ = inner.events.send(BridgeEvent::FileProgress {
        device_id: device_id.to_string(),
        id: id.to_string(),
        name: name.to_string(),
        done,
        size,
        incoming,
    });
}

fn finished(inner: &Inner, device_id: &str, id: &str, name: &str, path: Option<&Path>, incoming: bool, ok: bool) {
    let _ = inner.events.send(BridgeEvent::FileDone {
        device_id: device_id.to_string(),
        id: id.to_string(),
        name: name.to_string(),
        path: path.map(|p| p.to_string_lossy().to_string()),
        incoming,
        ok,
    });
}

// ---------------------------------------------------------------- receiving

pub(crate) fn on_offer(inner: &Inner, device_id: &str, offer: FileOffer) {
    let mut dir = inner.files_dir.lock().unwrap().clone();
    if !offer.folder.trim().is_empty() {
        dir = dir.join(safe_name(&offer.folder));
    }
    let name = safe_name(&offer.name);
    let opened = std::fs::create_dir_all(&dir).and_then(|_| {
        let path = unique_path(&dir, &name);
        File::create(&path).map(|f| (path, f))
    });
    match opened {
        Ok((path, file)) => {
            progress(inner, device_id, &offer.id, &name, 0, offer.size, true);
            inner.transfers.lock().unwrap().incoming.insert(
                offer.id,
                Incoming {
                    device_id: device_id.to_string(),
                    name,
                    path,
                    file,
                    size: offer.size,
                    got: 0,
                    next_seq: 0,
                    last_report: 0,
                },
            );
        }
        Err(e) => {
            log::warn!("cannot save incoming file: {e}");
            send_to(inner, device_id, FromPc::FileCancel { id: offer.id.clone() });
            finished(inner, device_id, &offer.id, &name, None, true, false);
        }
    }
}

pub(crate) fn on_chunk(inner: &Inner, device_id: &str, id: &str, seq: u64, data: &str) {
    let mut t = inner.transfers.lock().unwrap();
    let Some(inc) = t.incoming.get_mut(id) else { return };
    if inc.device_id != device_id {
        return;
    }
    let bytes = match base64::engine::general_purpose::STANDARD.decode(data) {
        Ok(b) if seq == inc.next_seq => b,
        _ => {
            let inc = t.incoming.remove(id).unwrap();
            drop(t);
            abort_incoming(inner, id, inc);
            return;
        }
    };
    if inc.file.write_all(&bytes).is_err() {
        let inc = t.incoming.remove(id).unwrap();
        drop(t);
        abort_incoming(inner, id, inc);
        return;
    }
    inc.got += bytes.len() as u64;
    inc.next_seq += 1;
    let (got, size, name) = (inc.got, inc.size, inc.name.clone());
    let report = got - inc.last_report >= 1 << 20 || got >= size;
    if report {
        inc.last_report = got;
    }
    drop(t);
    send_to(inner, device_id, FromPc::FileAck { id: id.to_string(), seq });
    if report {
        progress(inner, device_id, id, &name, got, size, true);
    }
}

pub(crate) fn on_done(inner: &Inner, id: &str) {
    let Some(mut inc) = inner.transfers.lock().unwrap().incoming.remove(id) else { return };
    let ok = inc.file.flush().is_ok() && inc.got == inc.size;
    drop(inc.file);
    if !ok {
        let _ = std::fs::remove_file(&inc.path);
    }
    finished(inner, &inc.device_id, id, &inc.name, ok.then_some(inc.path.as_path()), true, ok);
}

pub(crate) fn on_cancel(inner: &Inner, id: &str) {
    let mut t = inner.transfers.lock().unwrap();
    t.acks.remove(id); // stops an outgoing transfer
    if let Some(inc) = t.incoming.remove(id) {
        drop(t);
        let (device_id, name, path) = (inc.device_id.clone(), inc.name.clone(), inc.path.clone());
        drop(inc);
        let _ = std::fs::remove_file(&path);
        finished(inner, &device_id, id, &name, None, true, false);
    }
}

pub(crate) fn on_ack(inner: &Inner, id: &str, seq: u64) {
    if let Some(tx) = inner.transfers.lock().unwrap().acks.get(id) {
        let _ = tx.send(seq);
    }
}

fn abort_incoming(inner: &Inner, id: &str, inc: Incoming) {
    let (device_id, name, path) = (inc.device_id.clone(), inc.name.clone(), inc.path.clone());
    drop(inc);
    let _ = std::fs::remove_file(&path);
    send_to(inner, &device_id, FromPc::FileCancel { id: id.to_string() });
    finished(inner, &device_id, id, &name, None, true, false);
}

/// Incoming transfers of a phone that disconnected are dropped.
pub(crate) fn on_disconnect(inner: &Inner, device_id: &str) {
    let gone: Vec<(String, Incoming)> = {
        let mut t = inner.transfers.lock().unwrap();
        let ids: Vec<String> =
            t.incoming.iter().filter(|(_, i)| i.device_id == device_id).map(|(k, _)| k.clone()).collect();
        ids.into_iter().filter_map(|k| t.incoming.remove(&k).map(|i| (k, i))).collect()
    };
    for (id, inc) in gone {
        let (name, path) = (inc.name.clone(), inc.path.clone());
        drop(inc);
        let _ = std::fs::remove_file(&path);
        finished(inner, device_id, &id, &name, None, true, false);
    }
}

// ---------------------------------------------------------------- sending

pub(crate) fn send_file(inner: Arc<Inner>, device_id: String, path: PathBuf) -> Result<String, String> {
    let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a file".into());
    }
    if !inner.sessions.lock().unwrap().contains_key(&device_id) {
        return Err("phone not connected".into());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let name = safe_name(&path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
    let size = meta.len();
    let (ack_tx, ack_rx) = mpsc::unbounded_channel();
    inner.transfers.lock().unwrap().acks.insert(id.clone(), ack_tx);
    let tid = id.clone();
    runtime().spawn(async move {
        let ok = stream_file(&inner, &device_id, &tid, &name, size, &path, ack_rx).await;
        inner.transfers.lock().unwrap().acks.remove(&tid);
        if !ok {
            send_to(&inner, &device_id, FromPc::FileCancel { id: tid.clone() });
        }
        finished(&inner, &device_id, &tid, &name, Some(&path), false, ok);
    });
    Ok(id)
}

async fn stream_file(
    inner: &Inner,
    device_id: &str,
    id: &str,
    name: &str,
    size: u64,
    path: &Path,
    mut acks: mpsc::UnboundedReceiver<u64>,
) -> bool {
    let Ok(mut file) = tokio::fs::File::open(path).await else { return false };
    let offer = FileOffer { id: id.to_string(), name: name.to_string(), size, mime: String::new(), folder: String::new() };
    if !send_to(inner, device_id, FromPc::FileOffer(offer)) {
        return false;
    }
    progress(inner, device_id, id, name, 0, size, false);
    let mut buf = vec![0u8; FILE_CHUNK_BYTES];
    let (mut seq, mut acked, mut sent_bytes, mut last_report) = (0u64, 0u64, 0u64, 0u64);
    let mut eof = size == 0;
    loop {
        while !eof && seq - acked < FILE_WINDOW {
            let mut filled = 0;
            while filled < buf.len() {
                match file.read(&mut buf[filled..]).await {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(_) => return false,
                }
            }
            if filled == 0 {
                eof = true;
                break;
            }
            let data = base64::engine::general_purpose::STANDARD.encode(&buf[..filled]);
            if !send_to(inner, device_id, FromPc::FileChunk { id: id.to_string(), seq, data }) {
                return false;
            }
            seq += 1;
            sent_bytes += filled as u64;
            if filled < buf.len() {
                eof = true;
            }
        }
        if eof && acked == seq {
            break;
        }
        match tokio::time::timeout(ACK_TIMEOUT, acks.recv()).await {
            Ok(Some(s)) => {
                acked = acked.max(s + 1);
                let done = (acked * FILE_CHUNK_BYTES as u64).min(sent_bytes);
                if done - last_report >= 1 << 20 || done >= size {
                    last_report = done;
                    progress(inner, device_id, id, name, done, size, false);
                }
            }
            _ => return false, // cancelled, disconnected or stalled
        }
    }
    send_to(inner, device_id, FromPc::FileDone { id: id.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("C:\\x\\a<b>.txt"), "a_b_.txt");
        assert_eq!(safe_name(".."), "file");
        assert_eq!(safe_name("عکس.jpg"), "عکس.jpg");
    }

    #[test]
    fn unique() {
        let dir = std::env::temp_dir().join(format!("fb-files-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unique_path(&dir, "a.txt"), dir.join("a.txt"));
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        assert_eq!(unique_path(&dir, "a.txt"), dir.join("a (1).txt"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
