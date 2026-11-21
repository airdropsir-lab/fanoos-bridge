//! Wire messages. See PROTOCOL.md.

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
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
    Ping,
    Pong,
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
    }
}
