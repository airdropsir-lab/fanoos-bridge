//! Local history of notifications and SMS, kept in a SQLite file on the PC.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::protocol::{PhoneNotification, SmsItem};

const MAX_NOTIFICATIONS: i64 = 20_000;

pub struct History {
    conn: Mutex<Connection>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AppSummary {
    pub pkg: String,
    pub app_name: String,
    pub count: i64,
    pub last_time: i64,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StoredNotification {
    pub id: i64,
    pub device_id: String,
    pub key: String,
    pub pkg: String,
    pub app_name: String,
    pub title: String,
    pub text: String,
    pub sub_text: String,
    pub time: i64,
}

#[derive(Debug, Clone, Default)]
pub struct NotificationQuery {
    pub pkg: Option<String>,
    pub search: Option<String>,
    /// Only rows older than this id (for "load more").
    pub before_id: Option<i64>,
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SmsThread {
    pub device_id: String,
    pub thread: i64,
    pub address: String,
    pub name: String,
    pub last_body: String,
    pub last_date: i64,
    pub last_kind: u8,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StoredSms {
    pub id: i64,
    pub address: String,
    pub name: String,
    pub body: String,
    pub date: i64,
    pub kind: u8,
}

impl History {
    pub fn open(path: &Path) -> rusqlite::Result<History> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn in_memory() -> rusqlite::Result<History> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> rusqlite::Result<History> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS notifications (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                device_id TEXT NOT NULL, key TEXT NOT NULL, pkg TEXT NOT NULL,
                app_name TEXT NOT NULL, title TEXT NOT NULL, text TEXT NOT NULL,
                sub_text TEXT NOT NULL, time INTEGER NOT NULL);
             CREATE UNIQUE INDEX IF NOT EXISTS notif_uniq ON notifications(device_id, key, title, text);
             CREATE INDEX IF NOT EXISTS notif_pkg ON notifications(pkg, id);
             CREATE TABLE IF NOT EXISTS app_icons (pkg TEXT PRIMARY KEY, icon TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS sms (
                device_id TEXT NOT NULL, id INTEGER NOT NULL, thread INTEGER NOT NULL,
                address TEXT NOT NULL, name TEXT NOT NULL, body TEXT NOT NULL,
                date INTEGER NOT NULL, kind INTEGER NOT NULL,
                PRIMARY KEY (device_id, id));
             CREATE INDEX IF NOT EXISTS sms_thread ON sms(device_id, thread, date);",
        )?;
        Ok(History { conn: Mutex::new(conn) })
    }

    /// Stores a notification. Returns its row id when it is new, None for an exact repeat.
    pub fn add_notification(&self, device_id: &str, n: &PhoneNotification) -> rusqlite::Result<Option<i64>> {
        let conn = self.conn.lock().unwrap();
        if let Some(icon) = n.icon.as_deref().filter(|i| !i.is_empty()) {
            conn.execute(
                "INSERT INTO app_icons(pkg, icon) VALUES (?1, ?2)
                 ON CONFLICT(pkg) DO UPDATE SET icon = excluded.icon",
                params![n.pkg, icon],
            )?;
        }
        let changed = conn.execute(
            "INSERT OR IGNORE INTO notifications(device_id, key, pkg, app_name, title, text, sub_text, time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![device_id, n.key, n.pkg, n.app_name, n.title, n.text, n.sub_text, n.time],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        let id = conn.last_insert_rowid();
        if id % 500 == 0 {
            conn.execute(
                "DELETE FROM notifications WHERE id <= (SELECT MAX(id) FROM notifications) - ?1",
                params![MAX_NOTIFICATIONS],
            )?;
        }
        Ok(Some(id))
    }

    pub fn apps(&self) -> rusqlite::Result<Vec<AppSummary>> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare(
            "SELECT n.pkg,
                    (SELECT app_name FROM notifications x WHERE x.pkg = n.pkg ORDER BY id DESC LIMIT 1),
                    COUNT(*), MAX(n.time), i.icon
             FROM notifications n LEFT JOIN app_icons i ON i.pkg = n.pkg
             GROUP BY n.pkg ORDER BY MAX(n.id) DESC",
        )?;
        let rows = st.query_map([], |r| {
            Ok(AppSummary {
                pkg: r.get(0)?,
                app_name: r.get(1)?,
                count: r.get(2)?,
                last_time: r.get(3)?,
                icon: r.get(4)?,
            })
        })?;
        rows.collect()
    }

    pub fn notifications(&self, q: &NotificationQuery) -> rusqlite::Result<Vec<StoredNotification>> {
        let conn = self.conn.lock().unwrap();
        let like = q
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("%{}%", s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")));
        let mut st = conn.prepare(
            "SELECT id, device_id, key, pkg, app_name, title, text, sub_text, time FROM notifications
             WHERE (?1 IS NULL OR pkg = ?1)
               AND (?2 IS NULL OR title LIKE ?2 ESCAPE '\\' OR text LIKE ?2 ESCAPE '\\'
                    OR app_name LIKE ?2 ESCAPE '\\' OR sub_text LIKE ?2 ESCAPE '\\')
               AND (?3 IS NULL OR id < ?3)
             ORDER BY id DESC LIMIT ?4",
        )?;
        let limit = q.limit.clamp(1, 500);
        let rows = st.query_map(params![q.pkg, like, q.before_id, limit], |r| {
            Ok(StoredNotification {
                id: r.get(0)?,
                device_id: r.get(1)?,
                key: r.get(2)?,
                pkg: r.get(3)?,
                app_name: r.get(4)?,
                title: r.get(5)?,
                text: r.get(6)?,
                sub_text: r.get(7)?,
                time: r.get(8)?,
            })
        })?;
        rows.collect()
    }

    pub fn delete_app(&self, pkg: &str) -> rusqlite::Result<usize> {
        self.conn.lock().unwrap().execute("DELETE FROM notifications WHERE pkg = ?1", params![pkg])
    }

    pub fn clear_notifications(&self) -> rusqlite::Result<usize> {
        self.conn.lock().unwrap().execute("DELETE FROM notifications", [])
    }

    /// Stores SMS; returns how many were new.
    pub fn add_sms(&self, device_id: &str, items: &[SmsItem]) -> rusqlite::Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut added = 0;
        {
            let mut st = tx.prepare(
                "INSERT INTO sms(device_id, id, thread, address, name, body, date, kind)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(device_id, id) DO UPDATE SET name = CASE WHEN excluded.name <> '' THEN excluded.name ELSE sms.name END",
            )?;
            for s in items {
                let exists: Option<i64> = tx
                    .query_row(
                        "SELECT 1 FROM sms WHERE device_id = ?1 AND id = ?2",
                        params![device_id, s.id],
                        |r| r.get(0),
                    )
                    .optional()?;
                st.execute(params![device_id, s.id, s.thread, s.address, s.name, s.body, s.date, s.kind])?;
                if exists.is_none() {
                    added += 1;
                }
            }
        }
        tx.commit()?;
        Ok(added)
    }

    pub fn sms_threads(&self, search: Option<&str>) -> rusqlite::Result<Vec<SmsThread>> {
        let conn = self.conn.lock().unwrap();
        let like = search.map(str::trim).filter(|s| !s.is_empty()).map(|s| format!("%{s}%"));
        let mut st = conn.prepare(
            "SELECT s.device_id, s.thread, s.address, c.name, s.body, s.date, s.kind, c.cnt
             FROM sms s
             JOIN (SELECT device_id, thread, MAX(date) AS md, COUNT(*) AS cnt, MAX(name) AS name
                   FROM sms GROUP BY device_id, thread) c
               ON c.device_id = s.device_id AND c.thread = s.thread AND c.md = s.date
             WHERE ?1 IS NULL OR EXISTS (
                SELECT 1 FROM sms y WHERE y.device_id = s.device_id AND y.thread = s.thread
                  AND (y.body LIKE ?1 OR y.address LIKE ?1 OR y.name LIKE ?1))
             GROUP BY s.device_id, s.thread
             ORDER BY s.date DESC LIMIT 1000",
        )?;
        let rows = st.query_map(params![like], |r| {
            Ok(SmsThread {
                device_id: r.get(0)?,
                thread: r.get(1)?,
                address: r.get(2)?,
                name: r.get(3)?,
                last_body: r.get(4)?,
                last_date: r.get(5)?,
                last_kind: r.get(6)?,
                count: r.get(7)?,
            })
        })?;
        rows.collect()
    }

    pub fn sms_messages(&self, device_id: &str, thread: i64) -> rusqlite::Result<Vec<StoredSms>> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare(
            "SELECT id, address, name, body, date, kind FROM sms
             WHERE device_id = ?1 AND thread = ?2 ORDER BY date ASC LIMIT 5000",
        )?;
        let rows = st.query_map(params![device_id, thread], |r| {
            Ok(StoredSms {
                id: r.get(0)?,
                address: r.get(1)?,
                name: r.get(2)?,
                body: r.get(3)?,
                date: r.get(4)?,
                kind: r.get(5)?,
            })
        })?;
        rows.collect()
    }

    pub fn sms_count(&self) -> rusqlite::Result<i64> {
        self.conn.lock().unwrap().query_row("SELECT COUNT(DISTINCT device_id || ':' || thread) FROM sms", [], |r| r.get(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(key: &str, pkg: &str, title: &str, text: &str, time: i64) -> PhoneNotification {
        PhoneNotification {
            key: key.into(),
            pkg: pkg.into(),
            app_name: pkg.split('.').last().unwrap().into(),
            title: title.into(),
            text: text.into(),
            sub_text: String::new(),
            time,
            icon: Some("aWNvbg==".into()),
            can_reply: false,
        }
    }

    #[test]
    fn notifications_group_search_page() {
        let h = History::in_memory().unwrap();
        assert!(h.add_notification("d", &n("k1", "org.telegram", "Ali", "سلام خوبی؟", 1)).unwrap().is_some());
        // exact repeat is ignored, updated text is kept
        assert!(h.add_notification("d", &n("k1", "org.telegram", "Ali", "سلام خوبی؟", 2)).unwrap().is_none());
        assert!(h.add_notification("d", &n("k1", "org.telegram", "Ali", "کجایی؟", 3)).unwrap().is_some());
        h.add_notification("d", &n("k2", "ir.bale", "بانک", "کد تایید 12345", 4)).unwrap();

        let apps = h.apps().unwrap();
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].pkg, "ir.bale"); // most recent first
        assert_eq!(apps[1].count, 2);
        assert_eq!(apps[1].icon.as_deref(), Some("aWNvbg=="));

        let all = h.notifications(&NotificationQuery { limit: 50, ..Default::default() }).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].text, "کد تایید 12345");

        let tg = h
            .notifications(&NotificationQuery { pkg: Some("org.telegram".into()), limit: 50, ..Default::default() })
            .unwrap();
        assert_eq!(tg.len(), 2);

        let found = h
            .notifications(&NotificationQuery { search: Some("خوبی".into()), limit: 50, ..Default::default() })
            .unwrap();
        assert_eq!(found.len(), 1);
        let none = h
            .notifications(&NotificationQuery { search: Some("100%".into()), limit: 50, ..Default::default() })
            .unwrap();
        assert!(none.is_empty());

        let page2 = h
            .notifications(&NotificationQuery { before_id: Some(all[1].id), limit: 50, ..Default::default() })
            .unwrap();
        assert_eq!(page2.len(), 1);

        assert_eq!(h.delete_app("org.telegram").unwrap(), 2);
        assert_eq!(h.apps().unwrap().len(), 1);
    }

    #[test]
    fn sms_threads_and_messages() {
        let h = History::in_memory().unwrap();
        let s = |id, thread, body: &str, date, kind| SmsItem {
            id,
            thread,
            address: "+98912".into(),
            name: if id == 1 { "مادر".into() } else { String::new() },
            body: body.into(),
            date,
            kind,
        };
        assert_eq!(h.add_sms("d", &[s(1, 7, "سلام", 10, 1), s(2, 7, "علیک", 20, 2), s(3, 9, "کد 5555", 15, 1)]).unwrap(), 3);
        assert_eq!(h.add_sms("d", &[s(2, 7, "علیک", 20, 2)]).unwrap(), 0);
        let threads = h.sms_threads(None).unwrap();
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].thread, 7);
        assert_eq!(threads[0].last_body, "علیک");
        assert_eq!(threads[0].name, "مادر");
        assert_eq!(threads[0].count, 2);
        assert_eq!(h.sms_threads(Some("5555")).unwrap().len(), 1);
        let msgs = h.sms_messages("d", 7).unwrap();
        assert_eq!(msgs.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["سلام", "علیک"]);
        assert_eq!(h.sms_count().unwrap(), 2);
    }
}
