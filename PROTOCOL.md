# Fanoos Bridge — Protocol v1

Working name. The final product name is not decided yet; all user-visible names come from
one place per app (`windows/src-tauri/tauri.conf.json` + `windows/src/i18n.js`, and
`android/app/src/main/res/values*/strings.xml`).

## Roles

- **PC (Windows app)** is the server. It listens on the local network.
- **Phone (Android app)** is the client. It keeps one connection open from a foreground service.

Nothing leaves the local network. There is no cloud server and no account.

## Transport

- TLS 1.2/1.3 WebSocket: `wss://<pc-ip>:<port>/ws` (default port `47821`, next free port if busy).
- The PC creates a self-signed certificate (ECDSA P-256) on first run and keeps it.
- The phone **pins** the certificate: it accepts the connection only if
  `SHA-256(leaf certificate DER)` equals the fingerprint it got from the QR code. Hostnames are not checked.
- Every message is one JSON text frame. Max frame 1 MiB. Clipboard text max 256 KiB.

## Pairing (QR)

The PC shows a QR code containing:

```
fbridge://pair?v=1&h=<ip1>,<ip2>&p=<port>&fp=<hex sha256>&t=<token>&n=<pc name>&id=<pc id>
```

- `t` is a random one-time token, valid for 5 minutes.
- The phone connects, verifies the fingerprint, then sends:

```json
{"type":"pair","v":1,"token":"…","device":{"id":"<uuid>","name":"Galaxy A54","platform":"android"}}
```

- PC answers and stores the device (only a SHA-256 hash of the secret is stored):

```json
{"type":"paired","secret":"<32 random bytes, base64url>","pcName":"…","pcId":"…"}
```

## Reconnect

```json
{"type":"hello","v":1,"deviceId":"…","secret":"…"}
```

Answer: `{"type":"welcome","pcName":"…","pcId":"…"}` or `{"type":"error","code":"unauthorized"}` and close.

If the PC's IP changed, the phone finds it with mDNS: service `_fbridge._tcp.local.`, TXT `fp=<fingerprint>`, `id=<pc id>`.

## Session messages

Phone → PC

| type | fields |
|---|---|
| `notification` | `key`, `pkg`, `appName`, `title`, `text`, `subText`, `time` (ms), `icon` (base64 PNG, optional) |
| `notification_removed` | `key` |
| `clipboard` | `text` |
| `battery` | `level` (0-100), `charging` (bool) |
| `sms_batch` | `items`: [{`id`, `thread`, `address`, `name`, `body`, `date` (ms), `kind` (1 received, 2 sent)}], `done` (bool). Max 100 items per frame. |

After connecting, the phone re-sends its active notifications (the PC ignores exact repeats) and any SMS newer than the last one it sent.

PC → Phone

| type | fields |
|---|---|
| `clipboard` | `text` |
| `sync_request` | `sms` (bool), `smsLimit` — phone re-sends its latest `smsLimit` SMS |

Both directions: `ping` / `pong` every 30 s. A side that hears nothing for 75 s closes the connection.

## PC storage

The Windows app keeps a local SQLite file (`history.db` in the app data folder) with the last
20,000 notifications, app icons and synced SMS. Nothing is uploaded anywhere.
