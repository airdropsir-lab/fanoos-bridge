//! Remote access through a relay server (phone and PC on different networks).
//!
//! For every paired phone the PC keeps one waiting connection on each relay. When the
//! phone joins the same room, the relay sends `{"t":"ready"}` and forwards raw bytes.
//! The normal pinned-TLS session runs inside that tunnel, so the relay sees only
//! ciphertext. See `relay/src/lib.rs` for the server side.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use crate::{Inner, Io};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The relay pings every 25 s; silence longer than this means the link is dead.
const WAIT_SILENCE: Duration = Duration::from_secs(80);
const MAX_BACKOFF: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq)]
pub struct RelayServer {
    /// `wss://host[:port]/v1/link` (or `ws://` in tests).
    pub url: String,
    /// SHA-256 of the relay's certificate. `None` = normal public CA validation.
    pub pin: Option<String>,
}

/// Relays built into the app, tried in parallel by the phone.
pub fn default_relays() -> Vec<RelayServer> {
    vec![
        RelayServer { url: "wss://relay.fanooslabs.com/v1/link".into(), pin: None },
        // Iranian relay: added once the server address and fingerprint are known.
    ]
}

/// Room id both sides derive from the pairing secret. The relay never learns the secret.
pub fn room_id(pc_id: &str, secret_hash: &str) -> String {
    hex::encode(Sha256::digest(format!("fbridge-relay-v1|{pc_id}|{secret_hash}").as_bytes()))
}

type RelayWs = WebSocketStream<Box<dyn Io>>;

pub(crate) fn spawn_supervisor(inner: Arc<Inner>) {
    tokio::spawn(async move {
        loop {
            sync_devices(&inner);
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}

/// Starts waiting connections for new phones and stops those of removed ones.
fn sync_devices(inner: &Arc<Inner>) {
    let devices = inner.store.lock().unwrap().list();
    let mut tasks = inner.relay_tasks.lock().unwrap();
    tasks.retain(|key, handles| {
        let keep = devices.iter().any(|d| format!("{}|{}", d.id, d.secret_hash) == *key);
        if !keep {
            handles.iter().for_each(|h| h.abort());
        }
        keep
    });
    for d in devices {
        let key = format!("{}|{}", d.id, d.secret_hash);
        if tasks.contains_key(&key) {
            continue;
        }
        let room = room_id(&inner.pc_id, &d.secret_hash);
        let handles = inner
            .relays
            .iter()
            .map(|server| tokio::spawn(waiter(inner.clone(), server.clone(), room.clone())).abort_handle())
            .collect();
        tasks.insert(key, handles);
    }
}

pub(crate) fn stop_device(inner: &Inner, device_id: &str) {
    let prefix = format!("{device_id}|");
    inner.relay_tasks.lock().unwrap().retain(|key, handles| {
        let gone = key.starts_with(&prefix);
        if gone {
            handles.iter().for_each(|h| h.abort());
        }
        !gone
    });
}

async fn waiter(inner: Arc<Inner>, server: RelayServer, room: String) {
    let host = host_of(&server.url).unwrap_or_default();
    let mut backoff = Duration::from_secs(2);
    loop {
        match connect(&server, &room, "pc").await {
            Ok(mut ws) => match wait_ready(&mut ws).await {
                Ok(()) => {
                    backoff = Duration::from_secs(2);
                    log::info!("relay {host}: phone joined");
                    tokio::spawn(run_tunnel(inner.clone(), ws, format!("relay:{host}")));
                    continue; // immediately wait for the next connection
                }
                Err(e) => log::debug!("relay {host}: {e}"),
            },
            Err(e) => log::debug!("relay {host}: connect failed: {e}"),
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

async fn wait_ready(ws: &mut RelayWs) -> Result<(), String> {
    loop {
        let msg = tokio::time::timeout(WAIT_SILENCE, ws.next()).await.map_err(|_| "relay silent")?;
        match msg {
            Some(Ok(Message::Text(t))) if t.contains("\"ready\"") => return Ok(()),
            Some(Ok(Message::Text(t))) => return Err(format!("relay said {t}")),
            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return Err("closed".into()),
            Some(Ok(_)) => {} // pings are answered automatically
        }
    }
}

/// Joins the relay tunnel to a normal session through an in-memory pipe.
async fn run_tunnel(inner: Arc<Inner>, ws: RelayWs, label: String) {
    let (session_end, pump_end) = tokio::io::duplex(256 * 1024);
    let acceptor = inner.acceptor.clone();
    tokio::spawn(async move {
        if let Err(e) = crate::handle_stream(inner, acceptor, session_end, label).await {
            log::debug!("relay session ended: {e}");
        }
    });

    let (mut pipe_r, mut pipe_w) = tokio::io::split(pump_end);
    let (mut ws_tx, mut ws_rx) = ws.split();
    let up = async {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            match pipe_r.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if ws_tx.send(Message::Binary(buf[..n].to_vec())).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = ws_tx.send(Message::Close(None)).await;
    };
    let down = async {
        while let Some(m) = ws_rx.next().await {
            match m {
                Ok(Message::Binary(d)) => {
                    if pipe_w.write_all(&d).await.is_err() {
                        break;
                    }
                }
                Ok(Message::Close(_)) | Err(_) => break,
                Ok(_) => {}
            }
        }
        let _ = pipe_w.shutdown().await;
    };
    tokio::select! {
        _ = up => {}
        _ = down => {}
    }
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.strip_prefix("wss://").or_else(|| url.strip_prefix("ws://"))?;
    Some(rest.split('/').next()?.to_string())
}

/// Opens a WebSocket to the relay: `<url>?room=..&role=..`.
pub async fn connect(server: &RelayServer, room: &str, role: &str) -> Result<RelayWs, String> {
    let secure = server.url.starts_with("wss://");
    let hostport = host_of(&server.url).ok_or("bad relay url")?;
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || hostport.starts_with('[') => {
            (h.trim_matches(|c| c == '[' || c == ']').to_string(), p.parse::<u16>().map_err(|_| "bad port")?)
        }
        _ => (hostport.clone(), if secure { 443 } else { 80 }),
    };
    let url = format!("{}?room={room}&role={role}&v=1", server.url);
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host.as_str(), port)))
        .await
        .map_err(|_| "connect timeout")?
        .map_err(|e| e.to_string())?;
    let _ = tcp.set_nodelay(true);
    let io: Box<dyn Io> = if secure {
        let name = ServerName::try_from(host.clone()).map_err(|e| e.to_string())?;
        let tls = tokio::time::timeout(CONNECT_TIMEOUT, tls_connector(server.pin.as_deref())?.connect(name, tcp))
            .await
            .map_err(|_| "tls timeout")?
            .map_err(|e| e.to_string())?;
        Box::new(tls)
    } else {
        Box::new(tcp)
    };
    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = Some(1 << 20);
    cfg.max_frame_size = Some(1 << 20);
    let (ws, _) = tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::client_async_with_config(url, io, Some(cfg)),
    )
    .await
    .map_err(|_| "websocket timeout")?
    .map_err(|e| e.to_string())?;
    Ok(ws)
}

fn tls_connector(pin: Option<&str>) -> Result<tokio_rustls::TlsConnector, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?;
    let cfg = match pin {
        Some(fp) => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned(fp.to_ascii_lowercase(), provider)))
            .with_no_client_auth(),
        None => {
            let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            builder.with_root_certificates(roots).with_no_client_auth()
        }
    };
    Ok(tokio_rustls::TlsConnector::from(Arc::new(cfg)))
}

/// Accepts only the relay certificate with the given SHA-256 fingerprint.
#[derive(Debug)]
struct Pinned(String, Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if hex::encode(Sha256::digest(end_entity.as_ref())) == self.0 {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("relay fingerprint mismatch".into()))
        }
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.1.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.1.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.1.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_is_stable_hex() {
        let r = room_id("pc-1", "abc");
        assert_eq!(r.len(), 64);
        assert_eq!(r, room_id("pc-1", "abc"));
        assert_ne!(r, room_id("pc-2", "abc"));
        // Same derivation as Android: sha256("fbridge-relay-v1|pc-1|abc")
        assert_eq!(r, hex::encode(Sha256::digest(b"fbridge-relay-v1|pc-1|abc")));
    }

    #[test]
    fn hosts() {
        assert_eq!(host_of("wss://relay.fanooslabs.com/v1/link").unwrap(), "relay.fanooslabs.com");
        assert_eq!(host_of("ws://127.0.0.1:9/v1/link").unwrap(), "127.0.0.1:9");
    }
}
