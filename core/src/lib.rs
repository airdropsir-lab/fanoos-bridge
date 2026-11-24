//! Fanoos Bridge core: the PC-side server that phones connect to.
//!
//! Platform independent (no UI, no Windows APIs) so it can be tested anywhere.
//! The Windows app wraps it and turns [`BridgeEvent`]s into toasts and UI updates.

pub mod files;
pub mod history;
pub mod identity;
pub mod protocol;
pub mod relay;
pub mod store;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use rand::RngCore;
use serde::Serialize;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;

pub use protocol::{CallState, FromPc, FromPhone, InputEvent, MediaState, PhoneNotification, SmsItem};
use store::{DeviceStore, PairedDevice};

pub const DEFAULT_PORT: u16 = 47821;
pub const SERVICE_TYPE: &str = "_fbridge._tcp.local.";
const TOKEN_TTL: Duration = Duration::from_secs(5 * 60);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(30);
const IDLE_LIMIT: Duration = Duration::from_secs(75);

#[derive(Debug, thiserror::Error)]
pub enum BridgeError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("tls: {0}")]
    Tls(String),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("no free port between {0} and {1}")]
    NoPort(u16, u16),
    #[error("qr: {0}")]
    Qr(String),
}

pub struct BridgeConfig {
    /// Where the certificate, PC id and paired devices are kept.
    pub data_dir: PathBuf,
    /// Name shown on the phone, e.g. the Windows computer name.
    pub pc_name: String,
    /// First port to try; the next 10 are tried if it is busy. 0 = any free port.
    pub port: u16,
    /// Bind address. Use 0.0.0.0 in the app, 127.0.0.1 in tests.
    pub bind_ip: IpAddr,
    pub enable_mdns: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub paired_at: i64,
    pub connected: bool,
    /// Connected through a relay server (different networks).
    pub remote: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum BridgeEvent {
    DevicePaired { device: DeviceView },
    DeviceConnected { id: String, name: String, addr: String },
    DeviceDisconnected { id: String },
    Notification { device_id: String, notification: PhoneNotification },
    NotificationRemoved { device_id: String, key: String },
    Clipboard { device_id: String, text: String },
    Battery { device_id: String, level: u8, charging: bool },
    SmsBatch { device_id: String, items: Vec<SmsItem>, done: bool },
    ReplyResult { device_id: String, key: String, ok: bool },
    SmsSent { device_id: String, id: String, ok: bool, error: String },
    /// `incoming`: phone -> PC. `done`/`size` in bytes.
    FileProgress { device_id: String, id: String, name: String, done: u64, size: u64, incoming: bool },
    /// `path`: where a received file was saved (or the sent file).
    FileDone { device_id: String, id: String, name: String, path: Option<String>, incoming: bool, ok: bool },
    Media { device_id: String, media: MediaState },
    Call { device_id: String, call: CallState },
    MirrorState { device_id: String, state: String, width: u32, height: u32, control: bool },
    /// One binary video packet from the phone (never serialized; see PROTOCOL.md).
    #[serde(skip)]
    Frame { device_id: String, data: Vec<u8> },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingInfo {
    pub payload: String,
    pub svg: String,
    pub expires_in_secs: u64,
    pub hosts: Vec<String>,
}

struct Session {
    conn_id: u64,
    name: String,
    remote: bool,
    tx: mpsc::UnboundedSender<FromPc>,
}

pub(crate) struct Inner {
    pc_id: String,
    pc_name: String,
    fingerprint: String,
    port: u16,
    store: Mutex<DeviceStore>,
    tokens: Mutex<Vec<(String, Instant)>>,
    sessions: Mutex<HashMap<String, Session>>,
    events: mpsc::UnboundedSender<BridgeEvent>,
    next_conn: AtomicU64,
    acceptor: tokio_rustls::TlsAcceptor,
    relays: Vec<relay::RelayServer>,
    relay_tasks: Mutex<HashMap<String, Vec<tokio::task::AbortHandle>>>,
    files_dir: Mutex<PathBuf>,
    transfers: Mutex<files::Transfers>,
}

pub struct Bridge {
    inner: Arc<Inner>,
    _mdns: Option<mdns_sd::ServiceDaemon>,
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn random_b64(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

/// IPv4 addresses of this PC on the local network, best candidates first.
pub fn local_ips() -> Vec<String> {
    let mut ips: Vec<std::net::Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.ip() {
            IpAddr::V4(v4) if !v4.is_link_local() && !v4.is_unspecified() => Some(v4),
            _ => None,
        })
        .collect();
    // 192.168.x.x (home Wi-Fi) first, then 10.x, then 172.16-31, then the rest.
    ips.sort_by_key(|ip| match ip.octets() {
        [192, 168, ..] => 0,
        [10, ..] => 1,
        [172, b, ..] if (16..=31).contains(&b) => 2,
        _ => 3,
    });
    ips.dedup();
    ips.into_iter().map(|ip| ip.to_string()).collect()
}

impl Bridge {
    /// Starts the server. Remote access through the built-in relays is enabled
    /// automatically unless bound to loopback (tests).
    pub async fn start(
        cfg: BridgeConfig,
        events: mpsc::UnboundedSender<BridgeEvent>,
    ) -> Result<Bridge, BridgeError> {
        let relays = if cfg.bind_ip.is_loopback() { Vec::new() } else { relay::default_relays() };
        Self::start_with_relays(cfg, relays, events).await
    }

    /// Like [`Bridge::start`] with an explicit relay list (empty = LAN only).
    pub async fn start_with_relays(
        cfg: BridgeConfig,
        relays: Vec<relay::RelayServer>,
        events: mpsc::UnboundedSender<BridgeEvent>,
    ) -> Result<Bridge, BridgeError> {
        let identity = identity::Identity::load_or_create(&cfg.data_dir)?;
        let store = DeviceStore::load(cfg.data_dir.join("devices.json"));

        let (listener, port) = bind(cfg.bind_ip, cfg.port).await?;
        log::info!("listening on {}:{}", cfg.bind_ip, port);

        let inner = Arc::new(Inner {
            pc_id: identity.pc_id.clone(),
            pc_name: cfg.pc_name.clone(),
            fingerprint: identity.fingerprint.clone(),
            port,
            store: Mutex::new(store),
            tokens: Mutex::new(Vec::new()),
            sessions: Mutex::new(HashMap::new()),
            events,
            next_conn: AtomicU64::new(1),
            acceptor: tokio_rustls::TlsAcceptor::from(identity.tls.clone()),
            relays,
            relay_tasks: Mutex::new(HashMap::new()),
            files_dir: Mutex::new(cfg.data_dir.join("received")),
            transfers: Mutex::new(files::Transfers::default()),
        });

        let acceptor = inner.acceptor.clone();
        let accept_inner = inner.clone();
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((tcp, addr)) => {
                        let inner = accept_inner.clone();
                        let acceptor = acceptor.clone();
                        tokio::spawn(async move {
                            if let Err(e) = handle_conn(inner, acceptor, tcp, addr).await {
                                log::debug!("connection {addr} ended: {e}");
                            }
                        });
                    }
                    Err(e) => {
                        log::warn!("accept failed: {e}");
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
            }
        });

        if !inner.relays.is_empty() {
            relay::spawn_supervisor(inner.clone());
        }
        let mdns = if cfg.enable_mdns { advertise(&inner).ok() } else { None };
        Ok(Bridge { inner, _mdns: mdns })
    }

    pub fn port(&self) -> u16 {
        self.inner.port
    }
    pub fn fingerprint(&self) -> &str {
        &self.inner.fingerprint
    }
    pub fn pc_name(&self) -> &str {
        &self.inner.pc_name
    }
    pub fn pc_id(&self) -> &str {
        &self.inner.pc_id
    }

    pub fn devices(&self) -> Vec<DeviceView> {
        let sessions = self.inner.sessions.lock().unwrap();
        self.inner
            .store
            .lock()
            .unwrap()
            .list()
            .into_iter()
            .map(|d| DeviceView {
                connected: sessions.contains_key(&d.id),
                remote: sessions.get(&d.id).map(|s| s.remote).unwrap_or(false),
                id: d.id,
                name: d.name,
                platform: d.platform,
                paired_at: d.paired_at,
            })
            .collect()
    }

    /// Creates a fresh one-time pairing token and the QR code for it.
    pub fn new_pairing(&self) -> Result<PairingInfo, BridgeError> {
        self.new_pairing_for_hosts(local_ips())
    }

    pub fn new_pairing_for_hosts(&self, hosts: Vec<String>) -> Result<PairingInfo, BridgeError> {
        let token = random_b64(16);
        {
            let mut tokens = self.inner.tokens.lock().unwrap();
            tokens.retain(|(_, t)| t.elapsed() < TOKEN_TTL);
            if tokens.len() >= 5 {
                tokens.remove(0);
            }
            tokens.push((token.clone(), Instant::now()));
        }
        let payload = format!(
            "fbridge://pair?v=1&h={}&p={}&fp={}&t={}&n={}&id={}",
            hosts.join(","),
            self.inner.port,
            self.inner.fingerprint,
            token,
            urlencoding::encode(&self.inner.pc_name),
            self.inner.pc_id
        );
        let code = qrcode::QrCode::new(payload.as_bytes()).map_err(|e| BridgeError::Qr(e.to_string()))?;
        let svg = code
            .render::<qrcode::render::svg::Color>()
            .min_dimensions(260, 260)
            .quiet_zone(true)
            .build();
        Ok(PairingInfo { payload, svg, expires_in_secs: TOKEN_TTL.as_secs(), hosts })
    }

    /// Sends PC clipboard text to every connected phone. Returns how many received it.
    pub fn send_clipboard(&self, text: &str) -> usize {
        if text.is_empty() || text.len() > protocol::MAX_CLIPBOARD_BYTES {
            return 0;
        }
        let sessions = self.inner.sessions.lock().unwrap();
        sessions
            .values()
            .filter(|s| s.tx.send(FromPc::Clipboard { text: text.to_string() }).is_ok())
            .count()
    }

    /// Asks every connected phone to send its latest `limit` SMS again.
    pub fn request_sms_sync(&self, limit: u32) -> usize {
        let sessions = self.inner.sessions.lock().unwrap();
        sessions
            .values()
            .filter(|s| s.tx.send(FromPc::SyncRequest { sms: true, sms_limit: limit }).is_ok())
            .count()
    }

    pub fn remove_device(&self, id: &str) -> Result<bool, BridgeError> {
        // Dropping the session's sender ends its connection loop.
        self.inner.sessions.lock().unwrap().remove(id);
        relay::stop_device(&self.inner, id);
        self.inner.store.lock().unwrap().remove(id)
    }

    /// Folder where files from phones are saved.
    pub fn set_files_dir(&self, dir: PathBuf) {
        *self.inner.files_dir.lock().unwrap() = dir;
    }

    fn send_to(&self, device_id: &str, m: FromPc) -> bool {
        self.inner.sessions.lock().unwrap().get(device_id).map(|s| s.tx.send(m).is_ok()).unwrap_or(false)
    }

    /// Answers a phone notification through its direct-reply action.
    pub fn reply(&self, device_id: &str, key: &str, text: &str) -> bool {
        !text.trim().is_empty() && self.send_to(device_id, FromPc::Reply { key: key.into(), text: text.into() })
    }

    /// Sends an SMS from the phone. Returns the request id (echoed back in `SmsSent`).
    pub fn send_sms(&self, device_id: &str, to: &str, text: &str) -> Option<String> {
        if to.trim().is_empty() || text.trim().is_empty() {
            return None;
        }
        let id = uuid::Uuid::new_v4().to_string();
        let m = FromPc::SendSms { id: id.clone(), to: to.trim().into(), text: text.into() };
        self.send_to(device_id, m).then_some(id)
    }

    /// Rings the phone loudly (find my phone), or stops ringing.
    pub fn ring(&self, device_id: &str, on: bool) -> bool {
        self.send_to(device_id, if on { FromPc::Ring } else { FromPc::RingStop })
    }

    /// Media control on the phone: `toggle`, `next` or `previous`.
    pub fn media_cmd(&self, device_id: &str, action: &str) -> bool {
        matches!(action, "toggle" | "next" | "previous")
            && self.send_to(device_id, FromPc::MediaCmd { action: action.into() })
    }

    /// Declines the call that is ringing on the phone.
    pub fn reject_call(&self, device_id: &str) -> bool {
        self.send_to(device_id, FromPc::CallReject)
    }

    /// Asks the phone to share its screen (the user confirms on the phone).
    pub fn mirror_start(&self, device_id: &str, max_size: u32, bitrate: u32) -> bool {
        self.send_to(device_id, FromPc::MirrorStart { max_size, bitrate })
    }

    pub fn mirror_stop(&self, device_id: &str) -> bool {
        self.send_to(device_id, FromPc::MirrorStop)
    }

    /// Remote-control input (tap, swipe, keys, text) for a shared screen.
    pub fn send_input(&self, device_id: &str, input: InputEvent) -> bool {
        self.send_to(device_id, FromPc::Input(input))
    }

    /// Starts sending a file to a phone. Progress arrives as `FileProgress`/`FileDone` events.
    pub fn send_file(&self, device_id: &str, path: PathBuf) -> Result<String, String> {
        files::send_file(self.inner.clone(), device_id.to_string(), path)
    }

    pub fn connected_names(&self) -> Vec<String> {
        self.inner.sessions.lock().unwrap().values().map(|s| s.name.clone()).collect()
    }
}

async fn bind(ip: IpAddr, first: u16) -> Result<(TcpListener, u16), BridgeError> {
    if first == 0 {
        let l = TcpListener::bind(SocketAddr::new(ip, 0)).await?;
        let p = l.local_addr()?.port();
        return Ok((l, p));
    }
    let last = first.saturating_add(10);
    for port in first..=last {
        if let Ok(l) = TcpListener::bind(SocketAddr::new(ip, port)).await {
            return Ok((l, port));
        }
    }
    Err(BridgeError::NoPort(first, last))
}

fn advertise(inner: &Inner) -> Result<mdns_sd::ServiceDaemon, mdns_sd::Error> {
    let mdns = mdns_sd::ServiceDaemon::new()?;
    let instance: String = inner
        .pc_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == ' ')
        .take(40)
        .collect();
    let instance = if instance.trim().is_empty() { "Fanoos Bridge PC".to_string() } else { instance };
    let host = format!("fbridge-{}.local.", &inner.pc_id[..8.min(inner.pc_id.len())]);
    let props = [("fp", inner.fingerprint.as_str()), ("id", inner.pc_id.as_str()), ("v", "1")];
    let info = mdns_sd::ServiceInfo::new(SERVICE_TYPE, &instance, &host, "", inner.port, &props[..])?
        .enable_addr_auto();
    mdns.register(info)?;
    Ok(mdns)
}

pub trait Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static> Io for T {}

type Ws<S> = tokio_tungstenite::WebSocketStream<tokio_rustls::server::TlsStream<S>>;

async fn send<S: Io>(ws: &mut futures_util::stream::SplitSink<Ws<S>, Message>, m: &FromPc) -> Result<(), BridgeError> {
    let s = serde_json::to_string(m)?;
    ws.send(Message::Text(s)).await.map_err(|e| BridgeError::Io(std::io::Error::other(e)))
}

async fn handle_conn(
    inner: Arc<Inner>,
    acceptor: tokio_rustls::TlsAcceptor,
    tcp: TcpStream,
    addr: SocketAddr,
) -> Result<(), BridgeError> {
    let _ = tcp.set_nodelay(true);
    handle_stream(inner, acceptor, tcp, addr.ip().to_string()).await
}

/// Runs one phone session over any byte stream (a LAN socket or a relay tunnel).
pub(crate) async fn handle_stream<S: Io>(
    inner: Arc<Inner>,
    acceptor: tokio_rustls::TlsAcceptor,
    io: S,
    addr: String,
) -> Result<(), BridgeError> {
    let tls = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(io))
        .await
        .map_err(|_| BridgeError::Tls("tls handshake timeout".into()))??;

    let mut ws_cfg = WebSocketConfig::default();
    ws_cfg.max_message_size = Some(protocol::MAX_FRAME_BYTES);
    ws_cfg.max_frame_size = Some(protocol::MAX_FRAME_BYTES);
    let ws = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        tokio_tungstenite::accept_async_with_config(tls, Some(ws_cfg)),
    )
    .await
    .map_err(|_| BridgeError::Tls("websocket handshake timeout".into()))?
    .map_err(|e| BridgeError::Io(std::io::Error::other(e)))?;
    let (mut sink, mut stream) = ws.split();

    // First message must be pair or hello.
    let first = tokio::time::timeout(HANDSHAKE_TIMEOUT, next_text(&mut stream))
        .await
        .map_err(|_| BridgeError::Tls("no hello".into()))?
        .ok_or_else(|| BridgeError::Tls("closed before hello".into()))?;
    let first: FromPhone = match serde_json::from_str(&first) {
        Ok(m) => m,
        Err(_) => {
            let _ = send(&mut sink, &FromPc::Error { code: "bad_request".into() }).await;
            return Ok(());
        }
    };

    let (device_id, device_name) = match first {
        FromPhone::Pair { token, device, .. } => {
            let valid = {
                let mut tokens = inner.tokens.lock().unwrap();
                tokens.retain(|(_, t)| t.elapsed() < TOKEN_TTL);
                let pos = tokens.iter().position(|(t, _)| store::hash_secret(t) == store::hash_secret(&token));
                pos.map(|i| tokens.remove(i)).is_some()
            };
            if !valid || device.id.trim().is_empty() {
                let _ = send(&mut sink, &FromPc::Error { code: "invalid_token".into() }).await;
                return Ok(());
            }
            let secret = random_b64(32);
            let name: String = device.name.chars().take(64).collect();
            let rec = PairedDevice {
                id: device.id.clone(),
                name: name.clone(),
                platform: device.platform.clone(),
                secret_hash: store::hash_secret(&secret),
                paired_at: now_ms(),
            };
            inner.store.lock().unwrap().upsert(rec.clone())?;
            send(
                &mut sink,
                &FromPc::Paired { secret, pc_name: inner.pc_name.clone(), pc_id: inner.pc_id.clone() },
            )
            .await?;
            let _ = inner.events.send(BridgeEvent::DevicePaired {
                device: DeviceView {
                    id: rec.id.clone(),
                    name: rec.name.clone(),
                    platform: rec.platform,
                    paired_at: rec.paired_at,
                    connected: true,
                    remote: addr.starts_with("relay:"),
                },
            });
            (rec.id, rec.name)
        }
        FromPhone::Hello { device_id, secret, .. } => {
            let found = inner.store.lock().unwrap().verify(&device_id, &secret);
            match found {
                Some(d) => {
                    send(&mut sink, &FromPc::Welcome { pc_name: inner.pc_name.clone(), pc_id: inner.pc_id.clone() })
                        .await?;
                    (d.id, d.name)
                }
                None => {
                    let _ = send(&mut sink, &FromPc::Error { code: "unauthorized".into() }).await;
                    return Ok(());
                }
            }
        }
        _ => {
            let _ = send(&mut sink, &FromPc::Error { code: "bad_request".into() }).await;
            return Ok(());
        }
    };

    // Register the session (a newer connection from the same phone replaces the old one).
    let conn_id = inner.next_conn.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::unbounded_channel::<FromPc>();
    inner
        .sessions
        .lock()
        .unwrap()
        .insert(device_id.clone(), Session { conn_id, name: device_name.clone(), remote: addr.starts_with("relay:"), tx });
    let _ = inner.events.send(BridgeEvent::DeviceConnected {
        id: device_id.clone(),
        name: device_name.clone(),
        addr,
    });

    let result = session_loop(&inner, &device_id, &mut sink, &mut stream, &mut rx).await;

    let mut sessions = inner.sessions.lock().unwrap();
    if sessions.get(&device_id).map(|s| s.conn_id) == Some(conn_id) {
        sessions.remove(&device_id);
        drop(sessions);
        files::on_disconnect(&inner, &device_id);
        let _ = inner.events.send(BridgeEvent::DeviceDisconnected { id: device_id });
    }
    result
}

async fn next_text<S: Io>(stream: &mut futures_util::stream::SplitStream<Ws<S>>) -> Option<String> {
    while let Some(msg) = stream.next().await {
        match msg {
            Ok(Message::Text(t)) => return Some(t),
            Ok(Message::Close(_)) | Err(_) => return None,
            Ok(_) => continue,
        }
    }
    None
}

async fn session_loop<S: Io>(
    inner: &Inner,
    device_id: &str,
    sink: &mut futures_util::stream::SplitSink<Ws<S>, Message>,
    stream: &mut futures_util::stream::SplitStream<Ws<S>>,
    rx: &mut mpsc::UnboundedReceiver<FromPc>,
) -> Result<(), BridgeError> {
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    let mut last_seen = Instant::now();

    loop {
        tokio::select! {
            incoming = stream.next() => {
                let msg = match incoming {
                    Some(Ok(m)) => m,
                    _ => return Ok(()),
                };
                last_seen = Instant::now();
                let text = match msg {
                    Message::Text(t) => t,
                    Message::Ping(p) => { let _ = sink.send(Message::Pong(p)).await; continue; }
                    Message::Binary(data) => {
                        let _ = inner.events.send(BridgeEvent::Frame { device_id: device_id.to_string(), data });
                        continue;
                    }
                    Message::Close(_) => return Ok(()),
                    _ => continue,
                };
                let parsed: FromPhone = match serde_json::from_str(&text) {
                    Ok(m) => m,
                    Err(e) => { log::debug!("bad message from {device_id}: {e}"); continue; }
                };
                let id = device_id.to_string();
                let ev = match parsed {
                    FromPhone::Notification(n) => Some(BridgeEvent::Notification { device_id: id, notification: n }),
                    FromPhone::NotificationRemoved { key } => Some(BridgeEvent::NotificationRemoved { device_id: id, key }),
                    FromPhone::Clipboard { text } if !text.is_empty() && text.len() <= protocol::MAX_CLIPBOARD_BYTES =>
                        Some(BridgeEvent::Clipboard { device_id: id, text }),
                    FromPhone::Battery { level, charging } =>
                        Some(BridgeEvent::Battery { device_id: id, level: level.min(100), charging }),
                    FromPhone::SmsBatch { items, done } =>
                        Some(BridgeEvent::SmsBatch { device_id: id, items, done }),
                    FromPhone::ReplyResult { key, ok } => Some(BridgeEvent::ReplyResult { device_id: id, key, ok }),
                    FromPhone::SmsSent { id: req, ok, error } =>
                        Some(BridgeEvent::SmsSent { device_id: id, id: req, ok, error }),
                    FromPhone::FileOffer(offer) => { files::on_offer(inner, device_id, offer); None }
                    FromPhone::FileChunk { id: fid, seq, data } => { files::on_chunk(inner, device_id, &fid, seq, &data); None }
                    FromPhone::FileDone { id: fid } => { files::on_done(inner, &fid); None }
                    FromPhone::FileAck { id: fid, seq } => { files::on_ack(inner, &fid, seq); None }
                    FromPhone::FileCancel { id: fid } => { files::on_cancel(inner, &fid); None }
                    FromPhone::Media(media) => Some(BridgeEvent::Media { device_id: id, media }),
                    FromPhone::Call(call) => Some(BridgeEvent::Call { device_id: id, call }),
                    FromPhone::MirrorState { state, width, height, control } =>
                        Some(BridgeEvent::MirrorState { device_id: id, state, width, height, control }),
                    FromPhone::Ping => { send(sink, &FromPc::Pong).await?; None }
                    _ => None,
                };
                if let Some(ev) = ev { let _ = inner.events.send(ev); }
            }
            out = rx.recv() => {
                match out {
                    Some(m) => send(sink, &m).await?,
                    None => { let _ = sink.send(Message::Close(None)).await; return Ok(()); }
                }
            }
            _ = ping.tick() => {
                if last_seen.elapsed() > IDLE_LIMIT {
                    return Ok(());
                }
                send(sink, &FromPc::Ping).await?;
            }
        }
    }
}
