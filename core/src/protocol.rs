//! Wire messages. See PROTOCOL.md.

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_CLIPBOARD_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DeviceHello {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub platform: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PhoneNotification {
    pub key: String,
    #[serde(default)]
    pub pkg: String,
    #[serde(default)]
    pub app_name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub sub_text: String,
    #[serde(default)]
    pub time: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The notification has a direct-reply action (messaging apps).
    #[serde(default)]
    pub can_reply: bool,
}

/// A file being offered by either side. Chunks follow as `file_chunk` (base64).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileOffer {
    pub id: String,
    pub name: String,
    pub size: u64,
    #[serde(default)]
    pub mime: String,
    /// Optional sub-folder for the receiver, e.g. "Photos" for automatic photo sync.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
}

pub const FILE_CHUNK_BYTES: usize = 128 * 1024;
pub const FILE_WINDOW: u64 = 8;

/// One SMS from the phone. `kind`: 1 = received, 2 = sent (Android's Telephony.Sms.TYPE).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SmsItem {
    pub id: i64,
    #[serde(default)]
    pub thread: i64,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub date: i64,
    #[serde(default)]
    pub kind: u8,
}

/// Messages a phone may send.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromPhone {
    Pair {
        #[serde(default)]
        v: u32,
        token: String,
        device: DeviceHello,
    },
    #[serde(rename_all = "camelCase")]
    Hello {
        #[serde(default)]
        v: u32,
        device_id: String,
        secret: String,
    },
    Notification(PhoneNotification),
    NotificationRemoved {
        key: String,
    },
    Clipboard {
        text: String,
    },
    Battery {
        level: u8,
        #[serde(default)]
        charging: bool,
    },
    SmsBatch {
        items: Vec<SmsItem>,
        #[serde(default)]
        done: bool,
    },
    /// Result of a `reply` request.
    ReplyResult {
        key: String,
        ok: bool,
    },
    /// Result of a `send_sms` request.
    SmsSent {
        id: String,
        ok: bool,
        #[serde(default)]
        error: String,
    },
    FileOffer(FileOffer),
    FileChunk {
        id: String,
        seq: u64,
        data: String,
    },
    FileAck {
        id: String,
        seq: u64,
    },
    FileDone {
        id: String,
    },
    FileCancel {
        id: String,
    },
    /// What is playing on the phone (`active: false` when nothing is).
    Media(MediaState),
    /// Phone call state: `ringing`, `offhook` (in a call) or `idle`.
    Call(CallState),
    /// Screen sharing: `waiting` (asking the user), `started`, `stopped` or `denied`.
    MirrorState {
        state: String,
        #[serde(default)]
        width: u32,
        #[serde(default)]
        height: u32,
        /// Remote control (accessibility service) is enabled on the phone.
        #[serde(default)]
        control: bool,
    },
    Ping,
    Pong,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct MediaState {
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub playing: bool,
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CallState {
    pub state: String,
    #[serde(default)]
    pub number: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct InputEvent {
    /// `tap`, `long`, `swipe`, `key` or `text`.
    pub kind: String,
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    #[serde(default)]
    pub x2: f32,
    #[serde(default)]
    pub y2: f32,
    #[serde(default)]
    pub ms: u32,
    /// For `key`: back, home, recents, notifications, backspace, enter.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

/// Messages the PC sends.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromPc {
    #[serde(rename_all = "camelCase")]
    Paired {
        secret: String,
        pc_name: String,
        pc_id: String,
    },
    #[serde(rename_all = "camelCase")]
    Welcome { pc_name: String, pc_id: String },
    Error { code: String },
    Clipboard { text: String },
    /// Ask the phone to (re)send its SMS history.
    #[serde(rename_all = "camelCase")]
    SyncRequest { sms: bool, sms_limit: u32 },
    /// Answer a notification through its direct-reply action.
    Reply { key: String, text: String },
    /// Send an SMS from the phone.
    SendSms { id: String, to: String, text: String },
    FileOffer(FileOffer),
    FileChunk { id: String, seq: u64, data: String },
    FileAck { id: String, seq: u64 },
    FileDone { id: String },
    FileCancel { id: String },
    /// Ring the phone loudly (find my phone); `RingStop` silences it.
    Ring,
    RingStop,
    /// Media control: `toggle`, `next` or `previous`.
    MediaCmd { action: String },
    /// Decline the ringing call.
    CallReject,
    /// Start screen sharing. Video arrives as binary frames (see PROTOCOL.md).
    #[serde(rename_all = "camelCase")]
    MirrorStart { max_size: u32, bitrate: u32 },
    MirrorStop,
    /// Touch/keyboard input for remote control (coordinates are 0..1 of the screen).
    Input(InputEvent),
    Ping,
    Pong,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_phone_messages() {
        let m: FromPhone = serde_json::from_str(
            r#"{"type":"pair","v":1,"token":"abc","device":{"id":"d1","name":"Phone","platform":"android"}}"#,
        )
        .unwrap();
        assert!(matches!(m, FromPhone::Pair { .. }));

        let m: FromPhone =
            serde_json::from_str(r#"{"type":"hello","v":1,"deviceId":"d1","secret":"s"}"#).unwrap();
        assert_eq!(
            m,
            FromPhone::Hello { v: 1, device_id: "d1".into(), secret: "s".into() }
        );

        let m: FromPhone = serde_json::from_str(
            r#"{"type":"notification","key":"k","pkg":"org.telegram","appName":"Telegram","title":"Ali","text":"سلام","subText":"","time":5}"#,
        )
        .unwrap();
        match m {
            FromPhone::Notification(n) => {
                assert_eq!(n.app_name, "Telegram");
                assert_eq!(n.text, "سلام");
                assert!(n.icon.is_none());
            }
            _ => panic!(),
        }

        let m: FromPhone = serde_json::from_str(r#"{"type":"notification_removed","key":"k"}"#).unwrap();
        assert_eq!(m, FromPhone::NotificationRemoved { key: "k".into() });
    }

    #[test]
    fn serialises_pc_messages() {
        let s = serde_json::to_string(&FromPc::Welcome { pc_name: "PC".into(), pc_id: "x".into() }).unwrap();
        assert_eq!(s, r#"{"type":"welcome","pcName":"PC","pcId":"x"}"#);
        let s = serde_json::to_string(&FromPc::Ping).unwrap();
        assert_eq!(s, r#"{"type":"ping"}"#);
        let s = serde_json::to_string(&FromPc::SyncRequest { sms: true, sms_limit: 500 }).unwrap();
        assert_eq!(s, r#"{"type":"sync_request","sms":true,"smsLimit":500}"#);
        let m: FromPhone = serde_json::from_str(
            r#"{"type":"sms_batch","done":true,"items":[{"id":5,"thread":2,"address":"+98","name":"","body":"hi","date":9,"kind":1}]}"#,
        )
        .unwrap();
        assert!(matches!(m, FromPhone::SmsBatch { ref items, done: true } if items[0].body == "hi"));

        let s = serde_json::to_string(&FromPc::Reply { key: "k".into(), text: "ok".into() }).unwrap();
        assert_eq!(s, r#"{"type":"reply","key":"k","text":"ok"}"#);
        let s = serde_json::to_string(&FromPc::FileOffer(FileOffer {
            id: "f".into(),
            name: "a.txt".into(),
            size: 3,
            mime: "text/plain".into(),
            folder: String::new(),
        }))
        .unwrap();
        assert_eq!(s, r#"{"type":"file_offer","id":"f","name":"a.txt","size":3,"mime":"text/plain"}"#);
        let m: FromPhone = serde_json::from_str(r#"{"type":"file_chunk","id":"f","seq":0,"data":"YWJj"}"#).unwrap();
        assert!(matches!(m, FromPhone::FileChunk { seq: 0, .. }));
        let m: FromPhone =
            serde_json::from_str(r#"{"type":"media","active":true,"playing":true,"title":"Song"}"#).unwrap();
        assert!(matches!(m, FromPhone::Media(MediaState { playing: true, .. })));
        let m: FromPhone = serde_json::from_str(r#"{"type":"call","state":"ringing","number":"0912"}"#).unwrap();
        assert!(matches!(m, FromPhone::Call(CallState { ref state, .. }) if state == "ringing"));
        assert_eq!(serde_json::to_string(&FromPc::Ring).unwrap(), r#"{"type":"ring"}"#);
        assert_eq!(
            serde_json::to_string(&FromPc::MediaCmd { action: "next".into() }).unwrap(),
            r#"{"type":"media_cmd","action":"next"}"#
        );
        assert_eq!(serde_json::to_string(&FromPc::CallReject).unwrap(), r#"{"type":"call_reject"}"#);
        assert_eq!(
            serde_json::to_string(&FromPc::MirrorStart { max_size: 1280, bitrate: 4_000_000 }).unwrap(),
            r#"{"type":"mirror_start","maxSize":1280,"bitrate":4000000}"#
        );
        let tap = InputEvent { kind: "tap".into(), x: 0.5, y: 0.25, ..Default::default() };
        assert_eq!(
            serde_json::to_string(&FromPc::Input(tap)).unwrap(),
            r#"{"type":"input","kind":"tap","x":0.5,"y":0.25,"x2":0.0,"y2":0.0,"ms":0}"#
        );
        let m: FromPhone = serde_json::from_str(r#"{"type":"mirror_state","state":"started","width":720,"height":1600}"#).unwrap();
        assert!(matches!(m, FromPhone::MirrorState { width: 720, .. }));
        let m: FromPhone = serde_json::from_str(r#"{"type":"sms_sent","id":"s1","ok":true}"#).unwrap();
        assert!(matches!(m, FromPhone::SmsSent { ok: true, .. }));
    }
}
