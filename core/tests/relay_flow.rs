//! End-to-end: a phone on another network reaches the PC through the relay.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use bridge_core::{Bridge, BridgeConfig, BridgeEvent};
use futures_util::{SinkExt, StreamExt};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// Same rule as the Android app: accept only the pinned certificate.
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
            Err(rustls::Error::General("fingerprint mismatch".into()))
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

type ClientWs = tokio_tungstenite::WebSocketStream<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>;

async fn connect(port: u16, fp: &str) -> Result<ClientWs, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned(fp.to_string(), provider)))
        .with_no_client_auth();
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.map_err(|e| e.to_string())?;
    let tls = tokio_rustls::TlsConnector::from(Arc::new(cfg))
        .connect(ServerName::try_from("fanoos-bridge.local").unwrap(), tcp)
        .await
        .map_err(|e| e.to_string())?;
    let (ws, _) = tokio_tungstenite::client_async(format!("wss://127.0.0.1:{port}/ws"), tls)
        .await
        .map_err(|e| e.to_string())?;
    Ok(ws)
}

async fn recv_json(ws: &mut ClientWs) -> serde_json::Value {
    loop {
        match tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap() {
            Message::Text(t) => return serde_json::from_str(&t).unwrap(),
            _ => continue,
        }
    }
}

async fn next_event(rx: &mut mpsc::UnboundedReceiver<BridgeEvent>) -> BridgeEvent {
    tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap()
}

/// Phone on "another network": reaches the PC only through the relay, inside which
/// the normal pinned-TLS session runs end to end.
#[tokio::test(flavor = "multi_thread")]
async fn session_through_relay() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let relay = fanoos_relay::start(fanoos_relay::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        tls: None,
        trust_proxy_headers: false,
        limits: fanoos_relay::Limits::default(),
    })
    .await
    .unwrap();
    let relay_url = format!("ws://{}/v1/link", relay.addr);

    let dir = std::env::temp_dir().join(format!("fbridge-test-{}", uuid::Uuid::new_v4()));
    let (tx, mut events) = mpsc::unbounded_channel();
    let bridge = Bridge::start_with_relays(
        BridgeConfig {
            data_dir: dir.clone(),
            pc_name: "Relay PC".into(),
            port: 0,
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            enable_mdns: false,
        },
        vec![bridge_core::relay::RelayServer { url: relay_url.clone(), pin: None }],
        tx,
    )
    .await
    .unwrap();
    let fp = bridge.fingerprint().to_string();

    // Pair on the LAN first.
    let pairing = bridge.new_pairing_for_hosts(vec!["127.0.0.1".into()]).unwrap();
    let token = pairing.payload.split("&t=").nth(1).unwrap().split('&').next().unwrap().to_string();
    let mut ws = connect(bridge.port(), &fp).await.unwrap();
    ws.send(Message::Text(format!(
        r#"{{"type":"pair","v":1,"token":"{token}","device":{{"id":"phone-r","name":"Far","platform":"android"}}}}"#
    )))
    .await
    .unwrap();
    let paired = recv_json(&mut ws).await;
    let secret = paired["secret"].as_str().unwrap().to_string();
    let pc_id = paired["pcId"].as_str().unwrap().to_string();
    ws.close(None).await.unwrap();
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(300), events.recv()).await {}

    // Room derived the same way the Android app does it.
    let secret_hash = hex::encode(Sha256::digest(secret.as_bytes()));
    let room = hex::encode(Sha256::digest(format!("fbridge-relay-v1|{pc_id}|{secret_hash}").as_bytes()));
    assert_eq!(room, bridge_core::relay::room_id(&pc_id, &secret_hash));

    // Join the relay as the phone (retry until the PC's waiting connection is up).
    let server = bridge_core::relay::RelayServer { url: relay_url, pin: None };
    let mut tunnel = None;
    for _ in 0..100 {
        let mut t = bridge_core::relay::connect(&server, &room, "phone").await.unwrap();
        match t.next().await {
            Some(Ok(Message::Text(m))) if m.contains("ready") => {
                tunnel = Some(t);
                break;
            }
            _ => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    let tunnel = tunnel.expect("PC never joined the relay");

    // Byte pipe over the relay WebSocket, then the normal TLS + WebSocket session on top.
    let (local, pump) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        let (mut pr, mut pw) = tokio::io::split(pump);
        let (mut wt, mut wr) = tunnel.split();
        let up = async {
            let mut buf = vec![0u8; 16 * 1024];
            while let Ok(n) = pr.read(&mut buf).await {
                if n == 0 || wt.send(Message::Binary(buf[..n].to_vec())).await.is_err() {
                    break;
                }
            }
        };
        let down = async {
            while let Some(Ok(m)) = wr.next().await {
                if let Message::Binary(d) = m {
                    if pw.write_all(&d).await.is_err() {
                        break;
                    }
                }
            }
        };
        tokio::select! { _ = up => {}, _ = down => {} }
    });
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned(fp.clone(), provider)))
        .with_no_client_auth();
    let tls = tokio_rustls::TlsConnector::from(Arc::new(cfg))
        .connect(ServerName::try_from("fanoos-bridge.local").unwrap(), local)
        .await
        .unwrap();
    let (mut ws, _) = tokio_tungstenite::client_async("wss://127.0.0.1/ws", tls).await.unwrap();
    ws.send(Message::Text(format!(r#"{{"type":"hello","v":1,"deviceId":"phone-r","secret":"{secret}"}}"#)))
        .await
        .unwrap();
    loop {
        if let Message::Text(t) = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap() {
            let v: serde_json::Value = serde_json::from_str(&t).unwrap();
            assert_eq!(v["type"], "welcome");
            break;
        }
    }
    match next_event(&mut events).await {
        BridgeEvent::DeviceConnected { addr, .. } => assert!(addr.starts_with("relay:"), "{addr}"),
        e => panic!("unexpected {e:?}"),
    }
    // Data flows through the relay.
    ws.send(Message::Text(r#"{"type":"clipboard","text":"from far away"}"#.into())).await.unwrap();
    assert!(matches!(next_event(&mut events).await, BridgeEvent::Clipboard { text, .. } if text == "from far away"));
    assert_eq!(bridge.send_clipboard("back to you"), 1);
    loop {
        if let Message::Text(t) = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap() {
            if t.contains("back to you") { break; }
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}
