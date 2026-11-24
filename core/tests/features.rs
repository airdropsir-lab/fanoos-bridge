//! End-to-end: reply, SMS sending and file transfer in both directions.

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

async fn next_matching(rx: &mut mpsc::UnboundedReceiver<BridgeEvent>, f: impl Fn(&BridgeEvent) -> bool) -> BridgeEvent {
    loop {
        let e = next_event(rx).await;
        if f(&e) {
            return e;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reply_sms_and_files() {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;

    let dir = std::env::temp_dir().join(format!("fbridge-test-{}", uuid::Uuid::new_v4()));
    let (tx, mut events) = mpsc::unbounded_channel();
    let bridge = Bridge::start(
        BridgeConfig {
            data_dir: dir.clone(),
            pc_name: "PC".into(),
            port: 0,
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            enable_mdns: false,
        },
        tx,
    )
    .await
    .unwrap();
    let inbox = dir.join("inbox");
    bridge.set_files_dir(inbox.clone());
    let fp = bridge.fingerprint().to_string();
    let pairing = bridge.new_pairing_for_hosts(vec!["127.0.0.1".into()]).unwrap();
    let token = pairing.payload.split("&t=").nth(1).unwrap().split('&').next().unwrap().to_string();
    let mut ws = connect(bridge.port(), &fp).await.unwrap();
    ws.send(Message::Text(format!(
        r#"{{"type":"pair","v":1,"token":"{token}","device":{{"id":"p1","name":"P","platform":"android"}}}}"#
    )))
    .await
    .unwrap();
    assert_eq!(recv_json(&mut ws).await["type"], "paired");

    // Reply to a notification.
    assert!(bridge.reply("p1", "k1", "salam"));
    let m = recv_json(&mut ws).await;
    assert_eq!((m["type"].as_str(), m["key"].as_str(), m["text"].as_str()), (Some("reply"), Some("k1"), Some("salam")));
    ws.send(Message::Text(r#"{"type":"reply_result","key":"k1","ok":true}"#.into())).await.unwrap();
    assert!(matches!(next_matching(&mut events, |e| matches!(e, BridgeEvent::ReplyResult { .. })).await,
        BridgeEvent::ReplyResult { ok: true, .. }));

    // Send an SMS.
    let sid = bridge.send_sms("p1", "+989120000000", "hi").unwrap();
    let m = recv_json(&mut ws).await;
    assert_eq!(m["type"], "send_sms");
    assert_eq!(m["id"].as_str().unwrap(), sid);
    ws.send(Message::Text(format!(r#"{{"type":"sms_sent","id":"{sid}","ok":true}}"#))).await.unwrap();
    assert!(matches!(next_matching(&mut events, |e| matches!(e, BridgeEvent::SmsSent { .. })).await,
        BridgeEvent::SmsSent { ok: true, .. }));

    // PC -> phone: 300 KB file in 3 chunks, phone acks each.
    let content: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let src = dir.join("photo.bin");
    std::fs::write(&src, &content).unwrap();
    // Called from a plain thread, like a Tauri command (must not need a runtime context).
    let bridge = std::sync::Arc::new(bridge);
    let b2 = bridge.clone();
    let src2 = src.clone();
    let fid = std::thread::spawn(move || b2.send_file("p1", src2).unwrap()).join().unwrap();
    let offer = recv_json(&mut ws).await;
    assert_eq!(offer["type"], "file_offer");
    assert_eq!(offer["name"], "photo.bin");
    assert_eq!(offer["size"], 300_000);
    let mut got = Vec::new();
    loop {
        let m = recv_json(&mut ws).await;
        match m["type"].as_str().unwrap() {
            "file_chunk" => {
                got.extend(b64.decode(m["data"].as_str().unwrap()).unwrap());
                let seq = m["seq"].as_u64().unwrap();
                ws.send(Message::Text(format!(r#"{{"type":"file_ack","id":"{fid}","seq":{seq}}}"#))).await.unwrap();
            }
            "file_done" => break,
            t => panic!("unexpected {t}"),
        }
    }
    assert_eq!(got, content);
    assert!(matches!(next_matching(&mut events, |e| matches!(e, BridgeEvent::FileDone { incoming: false, .. })).await,
        BridgeEvent::FileDone { ok: true, .. }));

    // Phone -> PC: two chunks, PC acks and saves into the inbox.
    ws.send(Message::Text(r#"{"type":"file_offer","id":"in1","name":"../evil/عکس.txt","size":6,"mime":"text/plain"}"#.into()))
        .await
        .unwrap();
    for (seq, part) in [(0, "abc"), (1, "def")] {
        let data = b64.encode(part);
        ws.send(Message::Text(format!(r#"{{"type":"file_chunk","id":"in1","seq":{seq},"data":"{data}"}}"#)))
            .await
            .unwrap();
        let ack = recv_json(&mut ws).await;
        assert_eq!((ack["type"].as_str(), ack["seq"].as_u64()), (Some("file_ack"), Some(seq)));
    }
    ws.send(Message::Text(r#"{"type":"file_done","id":"in1"}"#.into())).await.unwrap();
    match next_matching(&mut events, |e| matches!(e, BridgeEvent::FileDone { incoming: true, .. })).await {
        BridgeEvent::FileDone { ok, path, name, .. } => {
            assert!(ok);
            assert_eq!(name, "عکس.txt");
            let p = std::path::PathBuf::from(path.unwrap());
            assert_eq!(p, inbox.join("عکس.txt"));
            assert_eq!(std::fs::read(p).unwrap(), b"abcdef");
        }
        _ => unreachable!(),
    }

    // Screen sharing: binary video packets from the phone become Frame events.
    assert!(bridge.mirror_start("p1", 1280, 4_000_000));
    assert_eq!(recv_json(&mut ws).await["type"], "mirror_start");
    ws.send(Message::Binary(vec![1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0xAA])).await.unwrap();
    match next_matching(&mut events, |e| matches!(e, BridgeEvent::Frame { .. })).await {
        BridgeEvent::Frame { data, .. } => assert_eq!(data.last(), Some(&0xAA)),
        _ => unreachable!(),
    }

    // Photo sync: files can go to a sub-folder ("../" can't escape it).
    ws.send(Message::Text(r#"{"type":"file_offer","id":"ph1","name":"IMG_1.jpg","size":1,"folder":"../Photos"}"#.into()))
        .await
        .unwrap();
    let b64x = b64.encode("x");
    ws.send(Message::Text(format!(r#"{{"type":"file_chunk","id":"ph1","seq":0,"data":"{b64x}"}}"#))).await.unwrap();
    assert_eq!(recv_json(&mut ws).await["type"], "file_ack");
    ws.send(Message::Text(r#"{"type":"file_done","id":"ph1"}"#.into())).await.unwrap();
    match next_matching(&mut events, |e| matches!(e, BridgeEvent::FileDone { incoming: true, .. })).await {
        BridgeEvent::FileDone { path, .. } => assert_eq!(std::path::PathBuf::from(path.unwrap()), inbox.join("Photos").join("IMG_1.jpg")),
        _ => unreachable!(),
    }
    let _ = std::fs::remove_dir_all(dir);
}
