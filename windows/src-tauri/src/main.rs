#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bridge_core::{Bridge, BridgeConfig, BridgeEvent, DeviceView, PairingInfo, DEFAULT_PORT};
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
}

impl Default for Settings {
    fn default() -> Self {
        Settings { clipboard_sync: true, toasts: true }
    }
}

struct Shared {
    bridge: Bridge,
    settings_path: PathBuf,
    clipboard_sync: AtomicBool,
    toasts: AtomicBool,
    /// Last clipboard text we saw or wrote, so we never echo a phone's text back to it.
    last_clip: Mutex<String>,
}

impl Shared {
    fn save_settings(&self) {
        let s = Settings {
            clipboard_sync: self.clipboard_sync.load(Ordering::Relaxed),
            toasts: self.toasts.load(Ordering::Relaxed),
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
fn spawn_clipboard_watcher(shared: AppState) {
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
                shared.bridge.send_clipboard(&text);
            }
        }
    });
}

fn handle_event(app: &AppHandle, shared: &AppState, ev: &BridgeEvent) {
    match ev {
        BridgeEvent::Notification { notification: n, .. } if shared.toasts.load(Ordering::Relaxed) => {
            let title = match (n.app_name.is_empty(), n.title.is_empty()) {
                (false, false) => format!("{} · {}", n.app_name, n.title),
                (false, true) => n.app_name.clone(),
                _ => n.title.clone(),
            };
            let _ = app.notification().builder().title(title).body(n.text.clone()).show();
        }
        BridgeEvent::Clipboard { text, .. } if shared.clipboard_sync.load(Ordering::Relaxed) => {
            *shared.last_clip.lock().unwrap() = text.clone();
            if let Ok(mut c) = arboard::Clipboard::new() {
                let _ = c.set_text(text.clone());
            }
        }
        _ => {}
    }
    let _ = app.emit("bridge", ev);
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![
            overview,
            new_pairing,
            remove_device,
            set_clipboard_sync,
            set_toasts,
            copy_text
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

            let shared: AppState = Arc::new(Shared {
                bridge,
                settings_path,
                clipboard_sync: AtomicBool::new(settings.clipboard_sync),
                toasts: AtomicBool::new(settings.toasts),
                last_clip: Mutex::new(String::new()),
            });
            app.manage(shared.clone());
            spawn_clipboard_watcher(shared.clone());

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
