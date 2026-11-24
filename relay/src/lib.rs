//! Fanoos Bridge relay: joins a PC and a phone that cannot reach each other directly.
//!
//! The relay only forwards opaque bytes. The phone and PC run their normal pinned-TLS
//! session *inside* the tunnel, so the relay can never read what passes through it.
//!
//! Protocol (WebSocket, `GET /v1/link?room=<64 hex>&role=pc|phone`):
//! * The PC keeps one waiting connection per paired phone (`role=pc`).
//! * A phone connecting with the same room is joined to the waiting PC. Both get
//!   the text frame `{"t":"ready"}`; from then on every binary frame is forwarded.
//! * If no PC is waiting, the phone gets `{"t":"nopeer"}` and the socket is closed.
//! * The room id is derived from the pairing secret, so only the paired pair knows it.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

pub const MAX_FRAME: usize = 1 << 20;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(25);
const WAIT_IDLE_LIMIT: Duration = Duration::from_secs(70);
const TUNNEL_IDLE_LIMIT: Duration = Duration::from_secs(150);

pub trait Io: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Io for T {}

type Ws = WebSocketStream<Box<dyn Io>>;

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_connections: usize,
    pub max_per_ip: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_connections: 20_000, max_per_ip: 64 }
    }
}

pub struct Config {
    pub listen: SocketAddr,
    /// `None` = plain WebSocket (behind a TLS proxy or in tests).
    pub tls: Option<Arc<rustls::ServerConfig>>,
    /// Use the `CF-Connecting-IP` / `X-Forwarded-For` header for per-IP limits.
    pub trust_proxy_headers: bool,
    pub limits: Limits,
}

struct Waiting {
    id: u64,
    tx: oneshot::Sender<Ws>,
}

#[derive(Default)]
struct State {
    rooms: Mutex<HashMap<String, Waiting>>,
    per_ip: Mutex<HashMap<IpAddr, usize>>,
    total: AtomicUsize,
    next_id: AtomicU64,
    pub tunnels: AtomicUsize,
}

pub struct Relay {
    pub addr: SocketAddr,
    state: Arc<State>,
}

impl Relay {
    pub fn waiting_rooms(&self) -> usize {
        self.state.rooms.lock().unwrap().len()
    }
    pub fn active_tunnels(&self) -> usize {
        self.state.tunnels.load(Ordering::Relaxed)
    }
}

/// Starts the relay in the background and returns once it is listening.
pub async fn start(cfg: Config) -> std::io::Result<Relay> {
    let listener = TcpListener::bind(cfg.listen).await?;
    let addr = listener.local_addr()?;
    let state = Arc::new(State::default());
    let acceptor = cfg.tls.clone().map(tokio_rustls::TlsAcceptor::from);
    let st = state.clone();
    let cfg = Arc::new(cfg);
    tokio::spawn(async move {
        loop {
            let (tcp, peer) = match listener.accept().await {
                Ok(x) => x,
                Err(e) => {
                    log::warn!("accept: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
            };
            let st = st.clone();
            let acceptor = acceptor.clone();
            let cfg = cfg.clone();
            tokio::spawn(async move {
                if let Err(e) = handle(st, cfg, acceptor, tcp, peer).await {
                    log::debug!("{peer}: {e}");
                }
            });
        }
    });
    Ok(Relay { addr, state })
}

struct Slot {
    state: Arc<State>,
    ip: Option<IpAddr>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.state.total.fetch_sub(1, Ordering::Relaxed);
        if let Some(ip) = self.ip {
            let mut m = self.state.per_ip.lock().unwrap();
            if let Some(n) = m.get_mut(&ip) {
                *n -= 1;
                if *n == 0 {
                    m.remove(&ip);
                }
            }
        }
    }
}

fn take_slot(state: &Arc<State>, ip: IpAddr, limits: &Limits) -> Option<Slot> {
    if state.total.fetch_add(1, Ordering::Relaxed) >= limits.max_connections {
        state.total.fetch_sub(1, Ordering::Relaxed);
        return None;
    }
    let mut m = state.per_ip.lock().unwrap();
    let n = m.entry(ip).or_insert(0);
    if *n >= limits.max_per_ip {
        drop(m);
        state.total.fetch_sub(1, Ordering::Relaxed);
        return None;
    }
    *n += 1;
    Some(Slot { state: state.clone(), ip: Some(ip) })
}

#[derive(Default)]
struct Target {
    room: String,
    role: String,
    real_ip: Option<IpAddr>,
}

fn parse_query(q: &str) -> (String, String) {
    let mut room = String::new();
    let mut role = String::new();
    for part in q.split('&') {
        let mut kv = part.splitn(2, '=');
        match (kv.next(), kv.next()) {
            (Some("room"), Some(v)) => room = v.to_ascii_lowercase(),
            (Some("role"), Some(v)) => role = v.to_string(),
            _ => {}
        }
    }
    (room, role)
}

fn valid_room(r: &str) -> bool {
    r.len() == 64 && r.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn handle(
    state: Arc<State>,
    cfg: Arc<Config>,
    acceptor: Option<tokio_rustls::TlsAcceptor>,
    tcp: TcpStream,
    peer: SocketAddr,
) -> Result<(), String> {
    let _ = tcp.set_nodelay(true);
    let io: Box<dyn Io> = match acceptor {
        Some(a) => Box::new(
            tokio::time::timeout(HANDSHAKE_TIMEOUT, a.accept(tcp))
                .await
                .map_err(|_| "tls timeout")?
                .map_err(|e| e.to_string())?,
        ),
        None => Box::new(tcp),
    };

    let mut target = Target::default();
    let trust = cfg.trust_proxy_headers;
    let callback = |req: &Request, resp: Response| {
        if req.uri().path() != "/v1/link" {
            let mut r = tokio_tungstenite::tungstenite::handshake::server::ErrorResponse::new(Some("not found".into()));
            *r.status_mut() = StatusCode::NOT_FOUND;
            return Err(r);
        }
        let (room, role) = parse_query(req.uri().query().unwrap_or(""));
        if trust {
            let h = req.headers();
            target.real_ip = h
                .get("cf-connecting-ip")
                .or_else(|| h.get("x-real-ip"))
                .and_then(|v| v.to_str().ok())
                .or_else(|| h.get("x-forwarded-for").and_then(|v| v.to_str().ok()).and_then(|v| v.split(',').next()))
                .and_then(|v| v.trim().parse().ok());
        }
        target.room = room;
        target.role = role;
        Ok(resp)
    };
    let mut ws_cfg = WebSocketConfig::default();
    ws_cfg.max_message_size = Some(MAX_FRAME);
    ws_cfg.max_frame_size = Some(MAX_FRAME);
    let mut ws = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        tokio_tungstenite::accept_hdr_async_with_config(io, callback, Some(ws_cfg)),
    )
    .await
    .map_err(|_| "ws timeout")?
    .map_err(|e| e.to_string())?;

    if !valid_room(&target.room) || !(target.role == "pc" || target.role == "phone") {
        let _ = ws.send(Message::Text(r#"{"t":"error","code":"bad_request"}"#.into())).await;
        let _ = ws.close(None).await;
        return Ok(());
    }
    let ip = target.real_ip.unwrap_or(peer.ip());
    let Some(slot) = take_slot(&state, ip, &cfg.limits) else {
        let _ = ws.send(Message::Text(r#"{"t":"error","code":"busy"}"#.into())).await;
        let _ = ws.close(None).await;
        return Ok(());
    };

    if target.role == "pc" {
        pc_wait(state, ws, target.room, slot).await
    } else {
        phone_join(state, ws, target.room, slot).await
    }
}

async fn pc_wait(state: Arc<State>, mut ws: Ws, room: String, slot: Slot) -> Result<(), String> {
    let id = state.next_id.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = oneshot::channel::<Ws>();
    // A newer waiting PC connection replaces an older one (its sender is dropped).
    state.rooms.lock().unwrap().insert(room.clone(), Waiting { id, tx });

    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    let mut last_seen = tokio::time::Instant::now();
    let result = loop {
        tokio::select! {
            phone = &mut rx => match phone {
                Ok(phone) => break Some(phone),
                Err(_) => break None, // replaced
            },
            msg = ws.next() => match msg {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break None,
                Some(Ok(_)) => last_seen = tokio::time::Instant::now(),
            },
            _ = ping.tick() => {
                if last_seen.elapsed() > WAIT_IDLE_LIMIT { break None; }
                if ws.send(Message::Ping(Vec::new())).await.is_err() { break None; }
            }
        }
    };
    {
        let mut rooms = state.rooms.lock().unwrap();
        if rooms.get(&room).map(|w| w.id) == Some(id) {
            rooms.remove(&room);
        }
    }
    let Some(phone) = result else {
        let _ = ws.close(None).await;
        return Ok(());
    };
    state.tunnels.fetch_add(1, Ordering::Relaxed);
    let r = tunnel(ws, phone).await;
    state.tunnels.fetch_sub(1, Ordering::Relaxed);
    drop(slot);
    r
}

async fn phone_join(state: Arc<State>, mut ws: Ws, room: String, slot: Slot) -> Result<(), String> {
    let waiting = state.rooms.lock().unwrap().remove(&room);
    match waiting {
        Some(w) => {
            if let Err(mut ws) = w.tx.send(ws) {
                let _ = ws.send(Message::Text(r#"{"t":"nopeer"}"#.into())).await;
                let _ = ws.close(None).await;
            }
            // The PC task now owns the phone socket; this connection's slot is
            // released here, the PC's slot covers the tunnel.
            drop(slot);
            Ok(())
        }
        None => {
            let _ = ws.send(Message::Text(r#"{"t":"nopeer"}"#.into())).await;
            let _ = ws.close(None).await;
            Ok(())
        }
    }
}

async fn tunnel(pc: Ws, phone: Ws) -> Result<(), String> {
    let (mut pc_tx, mut pc_rx) = pc.split();
    let (mut ph_tx, mut ph_rx) = phone.split();
    let ready = Message::Text(r#"{"t":"ready"}"#.into());
    pc_tx.send(ready.clone()).await.map_err(|e| e.to_string())?;
    ph_tx.send(ready).await.map_err(|e| e.to_string())?;

    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    let mut last = tokio::time::Instant::now();
    loop {
        tokio::select! {
            m = pc_rx.next() => match m {
                Some(Ok(Message::Binary(d))) => { last = tokio::time::Instant::now(); if ph_tx.send(Message::Binary(d)).await.is_err() { break; } }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
            m = ph_rx.next() => match m {
                Some(Ok(Message::Binary(d))) => { last = tokio::time::Instant::now(); if pc_tx.send(Message::Binary(d)).await.is_err() { break; } }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
            _ = ping.tick() => {
                if last.elapsed() > TUNNEL_IDLE_LIMIT { break; }
                let _ = pc_tx.send(Message::Ping(Vec::new())).await;
                let _ = ph_tx.send(Message::Ping(Vec::new())).await;
            }
        }
    }
    let _ = pc_tx.send(Message::Close(None)).await;
    let _ = ph_tx.send(Message::Close(None)).await;
    Ok(())
}

/// Loads `cert.pem`/`key.pem` from `dir`, creating a self-signed pair on first run.
/// Returns the TLS config and the SHA-256 fingerprint of the certificate.
pub fn load_or_create_tls(dir: &Path) -> std::io::Result<(Arc<rustls::ServerConfig>, String)> {
    use sha2::{Digest, Sha256};
    std::fs::create_dir_all(dir)?;
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    if !cert_path.exists() || !key_path.exists() {
        let ck = rcgen::generate_simple_self_signed(vec!["fanoos-relay".to_string()])
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        std::fs::write(&cert_path, ck.cert.pem())?;
        std::fs::write(&key_path, ck.key_pair.serialize_pem())?;
    }
    let certs: Vec<_> = rustls_pemfile::certs(&mut std::io::BufReader::new(std::fs::File::open(&cert_path)?))
        .collect::<Result<_, _>>()?;
    let key = rustls_pemfile::private_key(&mut std::io::BufReader::new(std::fs::File::open(&key_path)?))?
        .ok_or_else(|| std::io::Error::other("no private key"))?;
    let fp = hex::encode(Sha256::digest(certs[0].as_ref()));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| std::io::Error::other(e.to_string()))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok((Arc::new(cfg), fp))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn connect(addr: SocketAddr, q: &str) -> WebSocketStream<TcpStream> {
        let tcp = TcpStream::connect(addr).await.unwrap();
        tokio_tungstenite::client_async(format!("ws://{addr}/v1/link?{q}"), tcp).await.unwrap().0
    }

    async fn text(ws: &mut WebSocketStream<TcpStream>) -> String {
        loop {
            match tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap() {
                Some(Ok(Message::Text(t))) => return t,
                Some(Ok(_)) => continue,
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn joins_and_forwards() {
        let relay = start(Config {
            listen: "127.0.0.1:0".parse().unwrap(),
            tls: None,
            trust_proxy_headers: false,
            limits: Limits::default(),
        })
        .await
        .unwrap();
        let room = "ab".repeat(32);

        // No PC yet.
        let mut lonely = connect(relay.addr, &format!("room={room}&role=phone")).await;
        assert!(text(&mut lonely).await.contains("nopeer"));

        // Bad room.
        let mut bad = connect(relay.addr, "room=xyz&role=pc").await;
        assert!(text(&mut bad).await.contains("bad_request"));

        let mut pc = connect(relay.addr, &format!("room={room}&role=pc")).await;
        for _ in 0..50 {
            if relay.waiting_rooms() == 1 { break; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let mut phone = connect(relay.addr, &format!("room={room}&role=phone")).await;
        assert!(text(&mut pc).await.contains("ready"));
        assert!(text(&mut phone).await.contains("ready"));

        phone.send(Message::Binary(b"hello".to_vec())).await.unwrap();
        loop {
            if let Message::Binary(d) = pc.next().await.unwrap().unwrap() { assert_eq!(d, b"hello"); break; }
        }
        pc.send(Message::Binary(b"world".to_vec())).await.unwrap();
        loop {
            if let Message::Binary(d) = phone.next().await.unwrap().unwrap() { assert_eq!(d, b"world"); break; }
        }
        pc.close(None).await.unwrap();
        loop {
            match phone.next().await { Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break, _ => {} }
        }
    }
}
