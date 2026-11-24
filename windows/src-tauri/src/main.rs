#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bridge_core::history::{AppSummary, History, NotificationQuery, SmsThread, StoredNotification, StoredSms};
use bridge_core::{Bridge, BridgeConfig, BridgeEvent, DeviceView, InputEvent, PairingInfo, DEFAULT_PORT};
use tauri::ipc::{Channel, InvokeResponseBody};
use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_notification::NotificationExt;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Settings {
    clipboard_sync: bool,
    toasts: bool,
    /// Apps whose notifications are kept in history but not shown as Windows notifications.
    muted_apps: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            clipboard_sync: true,
            toasts: true,
            muted_apps: vec!["com.android.systemui".to_string()],
        }
    }
}

struct Shared {
    bridge: Bridge,
    settings_path: PathBuf,
    clipboard_sync: AtomicBool,
    toasts: AtomicBool,
    muted: Mutex<HashSet<String>>,
    history: History,
    /// Last clipboard text we saw or wrote, so we never echo a phone's text back to it.
    last_clip: Mutex<String>,
    /// Where files from phones are saved (Downloads\Fanoos Bridge).
    files_dir: PathBuf,
    /// Screen sharing: (phone id, channel that receives raw video packets).
    mirror: Mutex<Option<(String, Channel<InvokeResponseBody>)>>,
}

impl Shared {
    fn save_settings(&self) {
        let s = Settings {
            clipboard_sync: self.clipboard_sync.load(Ordering::Relaxed),
            toasts: self.toasts.load(Ordering::Relaxed),
            muted_apps: self.muted.lock().unwrap().iter().cloned().collect(),
        };
        if let Ok(json) = serde_json::to_vec_pretty(&s) {
            let _ = std::fs::write(&self.settings_path, json);
        }
    }
}

type AppState = Arc<Shared>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Overview {
    pc_name: String,
    fingerprint: String,
    port: u16,
    ips: Vec<String>,
    devices: Vec<DeviceView>,
    clipboard_sync: bool,
    toasts: bool,
    muted_apps: Vec<String>,
    sms_threads: i64,
    version: String,
}

#[tauri::command]
fn overview(state: State<'_, AppState>, app: AppHandle) -> Overview {
    let s = state.inner();
    Overview {
        pc_name: s.bridge.pc_name().to_string(),
        fingerprint: s.bridge.fingerprint().to_string(),
        port: s.bridge.port(),
        ips: bridge_core::local_ips(),
        devices: s.bridge.devices(),
        clipboard_sync: s.clipboard_sync.load(Ordering::Relaxed),
        toasts: s.toasts.load(Ordering::Relaxed),
        muted_apps: s.muted.lock().unwrap().iter().cloned().collect(),
        sms_threads: s.history.sms_count().unwrap_or(0),
        version: app.package_info().version.to_string(),
    }
}

#[tauri::command]
fn new_pairing(state: State<'_, AppState>) -> Result<PairingInfo, String> {
    state.bridge.new_pairing().map_err(|e| e.to_string())
}

#[tauri::command]
fn remove_device(state: State<'_, AppState>, id: String) -> Result<bool, String> {
    state.bridge.remove_device(&id).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_clipboard_sync(state: State<'_, AppState>, enabled: bool) {
    state.clipboard_sync.store(enabled, Ordering::Relaxed);
    state.save_settings();
}

#[tauri::command]
fn set_toasts(state: State<'_, AppState>, enabled: bool) {
    state.toasts.store(enabled, Ordering::Relaxed);
    state.save_settings();
}

/// Copies text (e.g. a code from a notification) to the PC clipboard.
#[tauri::command]
fn copy_text(state: State<'_, AppState>, text: String) -> Result<(), String> {
    *state.last_clip.lock().unwrap() = text.clone();
    arboard::Clipboard::new()
        .and_then(|mut c| c.set_text(text))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn apps(state: State<'_, AppState>) -> Result<Vec<AppSummary>, String> {
    state.history.apps().map_err(|e| e.to_string())
}

#[tauri::command]
fn notifications(
    state: State<'_, AppState>,
    pkg: Option<String>,
    search: Option<String>,
    before_id: Option<i64>,
    limit: Option<u32>,
) -> Result<Vec<StoredNotification>, String> {
    let q = NotificationQuery { pkg, search, before_id, limit: limit.unwrap_or(60) };
    state.history.notifications(&q).map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_app_history(state: State<'_, AppState>, pkg: String) -> Result<usize, String> {
    state.history.delete_app(&pkg).map_err(|e| e.to_string())
}

#[tauri::command]
fn clear_history(state: State<'_, AppState>) -> Result<usize, String> {
    state.history.clear_notifications().map_err(|e| e.to_string())
}

#[tauri::command]
fn set_app_muted(state: State<'_, AppState>, pkg: String, muted: bool) {
    {
        let mut m = state.muted.lock().unwrap();
        if muted {
            m.insert(pkg);
        } else {
            m.remove(&pkg);
        }
    }
    state.save_settings();
}

#[tauri::command]
fn sms_threads(state: State<'_, AppState>, search: Option<String>) -> Result<Vec<SmsThread>, String> {
    state.history.sms_threads(search.as_deref()).map_err(|e| e.to_string())
}

#[tauri::command]
fn sms_messages(state: State<'_, AppState>, device_id: String, thread: i64) -> Result<Vec<StoredSms>, String> {
    state.history.sms_messages(&device_id, thread).map_err(|e| e.to_string())
}

/// Answers a notification on the phone through its reply action.
#[tauri::command]
fn reply(state: State<'_, AppState>, device_id: String, key: String, text: String) -> bool {
    state.bridge.reply(&device_id, &key, &text)
}

/// Sends an SMS from the phone. Returns the request id, or null if no phone is connected.
#[tauri::command]
fn send_sms(state: State<'_, AppState>, device_id: String, to: String, text: String) -> Option<String> {
    state.bridge.send_sms(&device_id, &to, &text)
}

/// Sends files to a phone (default: the first connected one). Returns how many were started.
#[tauri::command]
fn send_files(state: State<'_, AppState>, device_id: Option<String>, paths: Vec<String>) -> Result<usize, String> {
    let target = match device_id {
        Some(d) => d,
        None => state
            .bridge
            .devices()
            .into_iter()
            .find(|d| d.connected)
            .map(|d| d.id)
            .ok_or_else(|| "no_phone".to_string())?,
    };
    let mut started = 0;
    for p in paths {
        if state.bridge.send_file(&target, PathBuf::from(p)).is_ok() {
            started += 1;
        }
    }
    Ok(started)
}

/// Shows a file in Explorer (or opens the received-files folder when `path` is empty).
#[tauri::command]
fn show_file(state: State<'_, AppState>, path: Option<String>) {
    let mut cmd = std::process::Command::new("explorer");
    match path {
        Some(p) if !p.is_empty() => cmd.arg(format!("/select,{p}")),
        _ => cmd.arg(&state.files_dir),
    };
    let _ = cmd.spawn();
}

/// Starts screen sharing. Video packets are pushed to `channel` as raw bytes.
#[tauri::command]
fn mirror_start(
    state: State<'_, AppState>,
    device_id: String,
    max_size: u32,
    bitrate: u32,
    channel: Channel<InvokeResponseBody>,
) -> bool {
    *state.mirror.lock().unwrap() = Some((device_id.clone(), channel));
    state.bridge.mirror_start(&device_id, max_size, bitrate)
}

#[tauri::command]
fn mirror_stop(state: State<'_, AppState>, device_id: String) -> bool {
    *state.mirror.lock().unwrap() = None;
    state.bridge.mirror_stop(&device_id)
}

/// Remote-control input for the shared screen.
#[tauri::command]
fn mirror_input(state: State<'_, AppState>, device_id: String, input: InputEvent) -> bool {
    state.bridge.send_input(&device_id, input)
}

/// Rings the phone loudly so it can be found (or stops ringing).
#[tauri::command]
fn ring_phone(state: State<'_, AppState>, device_id: String, on: bool) -> bool {
    state.bridge.ring(&device_id, on)
}

/// Play/pause, next or previous for what is playing on the phone.
#[tauri::command]
fn media_cmd(state: State<'_, AppState>, device_id: String, action: String) -> bool {
    state.bridge.media_cmd(&device_id, &action)
}

/// Declines the call ringing on the phone.
#[tauri::command]
fn reject_call(state: State<'_, AppState>, device_id: String) -> bool {
    state.bridge.reject_call(&device_id)
}

/// Asks connected phones to resend their recent SMS. Returns how many phones were asked.
#[tauri::command]
fn sync_sms(state: State<'_, AppState>) -> usize {
    state.bridge.request_sms_sync(1000)
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn pc_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "Windows PC".to_string())
}

/// Watches the PC clipboard and sends new text to connected phones.
fn spawn_clipboard_watcher(app: AppHandle, shared: AppState) {
    std::thread::spawn(move || {
        let mut cb = loop {
            match arboard::Clipboard::new() {
                Ok(c) => break c,
                Err(_) => std::thread::sleep(Duration::from_secs(2)),
            }
        };
        if let Ok(t) = cb.get_text() {
            *shared.last_clip.lock().unwrap() = t;
        }
        loop {
            std::thread::sleep(Duration::from_millis(700));
            if !shared.clipboard_sync.load(Ordering::Relaxed) {
                continue;
            }
            let Ok(text) = cb.get_text() else { continue };
            if text.trim().is_empty() {
                continue;
            }
            let mut last = shared.last_clip.lock().unwrap();
            if *last != text {
                *last = text.clone();
                drop(last);
                let sent = shared.bridge.send_clipboard(&text);
                if sent > 0 {
                    let _ = app.emit("clip_sent", sent);
                }
            }
        }
    });
}

fn handle_event(app: &AppHandle, shared: &AppState, ev: &BridgeEvent) {
    match ev {
        BridgeEvent::Notification { device_id, notification: n } => {
            if n.can_reply {
                // Reply works only while the notification is still on the phone, so this is
                // sent for repeats too (they arrive again after every reconnect).
                let _ = app.emit("replyable", serde_json::json!({ "deviceId": device_id, "key": n.key }));
            }
            let is_new = shared.history.add_notification(device_id, n).ok().flatten().is_some();
            if !is_new {
                return; // exact repeat (e.g. re-sent after reconnect)
            }
            let muted = shared.muted.lock().unwrap().contains(&n.pkg);
            if shared.toasts.load(Ordering::Relaxed) && !muted {
                let title = match (n.app_name.is_empty(), n.title.is_empty()) {
                    (false, false) => format!("{} · {}", n.app_name, n.title),
                    (false, true) => n.app_name.clone(),
                    _ => n.title.clone(),
                };
                let _ = app.notification().builder().title(title).body(n.text.clone()).show();
            }
        }
        BridgeEvent::Clipboard { text, .. } if shared.clipboard_sync.load(Ordering::Relaxed) => {
            *shared.last_clip.lock().unwrap() = text.clone();
            if let Ok(mut c) = arboard::Clipboard::new() {
                let _ = c.set_text(text.clone());
            }
        }
        BridgeEvent::Call { call, .. } if call.state == "ringing" && shared.toasts.load(Ordering::Relaxed) => {
            let who = if call.name.is_empty() { call.number.clone() } else { call.name.clone() };
            let who = if who.is_empty() { "📞".to_string() } else { format!("📞 {who}") };
            let _ = app.notification().builder().title(who).body("تماس ورودی · Incoming call").show();
        }
        BridgeEvent::Frame { device_id, data } => {
            if let Some((id, ch)) = shared.mirror.lock().unwrap().as_ref() {
                if id == device_id {
                    let _ = ch.send(InvokeResponseBody::Raw(data.clone()));
                }
            }
            return;
        }
        BridgeEvent::SmsBatch { device_id, items, done } => {
            let added = shared.history.add_sms(device_id, items).unwrap_or(0);
            let _ = app.emit("sms", serde_json::json!({ "added": added, "done": done }));
            return;
        }
        _ => {}
    }
    let _ = app.emit("bridge", ev);
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            overview,
            new_pairing,
            remove_device,
            set_clipboard_sync,
            set_toasts,
            copy_text,
            apps,
            notifications,
            delete_app_history,
            clear_history,
            set_app_muted,
            sms_threads,
            sms_messages,
            sync_sms,
            reply,
            send_sms,
            send_files,
            show_file,
            ring_phone,
            media_cmd,
            reject_call,
            mirror_start,
            mirror_stop,
            mirror_input
        ])
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            let settings_path = data_dir.join("settings.json");
            let settings: Settings = std::fs::read_to_string(&settings_path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();

            let (etx, mut erx) = tokio::sync::mpsc::unbounded_channel::<BridgeEvent>();

            let bridge = tauri::async_runtime::block_on(Bridge::start(
                BridgeConfig {
                    data_dir: data_dir.join("bridge"),
                    pc_name: pc_name(),
                    port: DEFAULT_PORT,
                    bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                    enable_mdns: true,
                },
                etx,
            ))?;

            let files_dir = app
                .path()
                .download_dir()
                .unwrap_or_else(|_| data_dir.clone())
                .join("Fanoos Bridge");
            bridge.set_files_dir(files_dir.clone());

            let history = History::open(&data_dir.join("history.db"))?;
            let shared: AppState = Arc::new(Shared {
                bridge,
                muted: Mutex::new(settings.muted_apps.iter().cloned().collect()),
                history,
                settings_path,
                clipboard_sync: AtomicBool::new(settings.clipboard_sync),
                toasts: AtomicBool::new(settings.toasts),
                last_clip: Mutex::new(String::new()),
                files_dir,
                mirror: Mutex::new(None),
            });
            app.manage(shared.clone());
            spawn_clipboard_watcher(app.handle().clone(), shared.clone());

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                while let Some(ev) = erx.recv().await {
                    handle_event(&handle, &shared, &ev);
                }
            });

            let show = MenuItem::with_id(app, "show", "Open / باز کردن", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit / خروج", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &quit])?;
            let mut tray = TrayIconBuilder::with_id("main")
                .tooltip("Fanoos Bridge")
                .menu(&menu)
                .show_menu_on_left_click(false) // left click opens the window, right click the menu
                .on_menu_event(|app, e| match e.id.as_ref() {
                    "show" => show_main(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window keeps the app running in the tray.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running Fanoos Bridge");
}
