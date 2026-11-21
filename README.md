# Fanoos Bridge (working name)

Your Android phone on your Windows PC — notifications and clipboard over your local Wi-Fi.
No cloud, no account. A Fanoos Labs product.

## Phase 1 (this build)

- Pair the phone by scanning a QR code shown on the PC.
- Encrypted connection (TLS with a pinned certificate), local network only.
- Phone notifications on the PC (in-app feed + Windows notifications, "copy code" for OTPs).
- Clipboard: PC → phone automatically; phone → PC from the notification button, Quick Settings tile, Share sheet or in-app button (Android 10+ blocks background clipboard reading).
- Battery level of the phone on the PC.
- Persian and English UI.

## Layout

| Folder | What |
|---|---|
| `core/` | Rust server library (pairing, TLS, WebSocket, mDNS). `cargo test` runs an end-to-end pairing test. |
| `windows/` | Tauri 2 app for Windows (`src/` = UI, `src-tauri/` = Rust). |
| `android/` | Kotlin app. |
| `tools/make_icons.py` | Generates placeholder icons (run before building). |
| `PROTOCOL.md` | Wire protocol. |

## Builds

Every push to `main` builds the APK and the Windows installer in GitHub Actions
(**Actions → latest run → Artifacts**). Pushing a tag like `v0.1.0` also creates a pre-release with both files.

## Renaming

The product name is not final. Change it in `windows/src-tauri/tauri.conf.json`,
`windows/src/i18n.js` and `android/app/src/main/res/values*/strings.xml`.
