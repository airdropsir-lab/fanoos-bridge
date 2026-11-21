//! End-to-end: pair a fake phone over pinned TLS, reconnect, exchange messages.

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

#[tokio::test(flavor = "multi_thread")]
async fn pair_reconnect_and_exchange() {
    let dir = std::env::temp_dir().join(format!("fbridge-test-{}", uuid::Uuid::new_v4()));
    let (tx, mut events) = mpsc::unbounded_channel();
    let bridge = Bridge::start(
        BridgeConfig {
            data_dir: dir.clone(),
            pc_name: "Test PC".into(),
            port: 0,
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            enable_mdns: false,
        },
        tx,
    )
    .await
    .unwrap();
    let port = bridge.port();
    let fp = bridge.fingerprint().to_string();

    // Wrong fingerprint is refused by the client.
    assert!(connect(port, &"00".repeat(32)).await.is_err());

    // Pairing payload contains what the phone needs.
    let pairing = bridge.new_pairing_for_hosts(vec!["127.0.0.1".into()]).unwrap();
    assert!(pairing.payload.starts_with("fbridge://pair?v=1&h=127.0.0.1&p="));
    assert!(pairing.payload.contains(&format!("fp={fp}")));
    assert!(pairing.svg.contains("<svg"));
    let token = pairing.payload.split("&t=").nth(1).unwrap().split('&').next().unwrap().to_string();

    // Bad token.
    let mut ws = connect(port, &fp).await.unwrap();
    ws.send(Message::Text(
        r#"{"type":"pair","v":1,"token":"nope","device":{"id":"phone-1","name":"Phone","platform":"android"}}"#.into(),
    ))
    .await
    .unwrap();
    assert_eq!(recv_json(&mut ws).await["code"], "invalid_token");

    // Good token.
    let mut ws = connect(port, &fp).await.unwrap();
    ws.send(Message::Text(format!(
        r#"{{"type":"pair","v":1,"token":"{token}","device":{{"id":"phone-1","name":"Galaxy","platform":"android"}}}}"#
    )))
    .await
    .unwrap();
    let paired = recv_json(&mut ws).await;
    assert_eq!(paired["type"], "paired");
    assert_eq!(paired["pcName"], "Test PC");
    let secret = paired["secret"].as_str().unwrap().to_string();
    assert!(matches!(next_event(&mut events).await, BridgeEvent::DevicePaired { .. }));
    assert!(matches!(next_event(&mut events).await, BridgeEvent::DeviceConnected { .. }));

    // Token is single use.
    let mut ws2 = connect(port, &fp).await.unwrap();
    ws2.send(Message::Text(format!(
        r#"{{"type":"pair","v":1,"token":"{token}","device":{{"id":"phone-2","name":"X","platform":"android"}}}}"#
    )))
    .await
    .unwrap();
    assert_eq!(recv_json(&mut ws2).await["code"], "invalid_token");

    // Notification from phone becomes an event.
    ws.send(Message::Text(
        r#"{"type":"notification","key":"k1","pkg":"org.telegram.messenger","appName":"Telegram","title":"Ali","text":"سلام","subText":"","time":1}"#.into(),
    ))
    .await
    .unwrap();
    match next_event(&mut events).await {
        BridgeEvent::Notification { device_id, notification } => {
            assert_eq!(device_id, "phone-1");
            assert_eq!(notification.text, "سلام");
        }
        e => panic!("unexpected {e:?}"),
    }

    // Phone clipboard to PC.
    ws.send(Message::Text(r#"{"type":"clipboard","text":"hello pc"}"#.into())).await.unwrap();
    assert!(matches!(next_event(&mut events).await, BridgeEvent::Clipboard { text, .. } if text == "hello pc"));

    // PC clipboard to phone.
    assert_eq!(bridge.send_clipboard("hello phone"), 1);
    let m = recv_json(&mut ws).await;
    assert_eq!(m["type"], "clipboard");
    assert_eq!(m["text"], "hello phone");

    // App-level ping.
    ws.send(Message::Text(r#"{"type":"ping"}"#.into())).await.unwrap();
    assert_eq!(recv_json(&mut ws).await["type"], "pong");

    assert!(bridge.devices().iter().any(|d| d.id == "phone-1" && d.connected));
    ws.close(None).await.unwrap();
    assert!(matches!(next_event(&mut events).await, BridgeEvent::DeviceDisconnected { .. }));

    // Reconnect with the secret.
    let mut ws = connect(port, &fp).await.unwrap();
    ws.send(Message::Text(format!(r#"{{"type":"hello","v":1,"deviceId":"phone-1","secret":"{secret}"}}"#)))
        .await
        .unwrap();
    assert_eq!(recv_json(&mut ws).await["type"], "welcome");
    assert!(matches!(next_event(&mut events).await, BridgeEvent::DeviceConnected { .. }));

    // Wrong secret.
    let mut bad = connect(port, &fp).await.unwrap();
    bad.send(Message::Text(r#"{"type":"hello","v":1,"deviceId":"phone-1","secret":"wrong"}"#.into()))
        .await
        .unwrap();
    assert_eq!(recv_json(&mut bad).await["code"], "unauthorized");

    // Removing the device closes its session and revokes it.
    assert!(bridge.remove_device("phone-1").unwrap());
    let mut ws = connect(port, &fp).await.unwrap();
    ws.send(Message::Text(format!(r#"{{"type":"hello","v":1,"deviceId":"phone-1","secret":"{secret}"}}"#)))
        .await
        .unwrap();
    assert_eq!(recv_json(&mut ws).await["code"], "unauthorized");

    // Identity survives a restart (same fingerprint).
    drop(bridge);
    let (tx2, _rx2) = mpsc::unbounded_channel();
    let again = Bridge::start(
        BridgeConfig {
            data_dir: dir.clone(),
            pc_name: "Test PC".into(),
            port: 0,
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            enable_mdns: false,
        },
        tx2,
    )
    .await
    .unwrap();
    assert_eq!(again.fingerprint(), fp);
    let _ = std::fs::remove_dir_all(dir);
}
