# Native clients in Rust

The plan and the state of the native Windows and Linux clients: a desktop app
with no web view and a terminal client, both on one Rust core in
[`apps/native`](../apps/native). The current clients ([`apps/desktop`](../apps/desktop),
Electron around the web build, and [`apps/cli`](../apps/cli), Go) stay as they
are and keep shipping until the new ones do everything they do.

The mobile and web apps are not part of this.

## What the current clients do

**Desktop app** (Electron 44 around `apps/mobile-web`): every screen of the
web app, which is the reference for features:

- accounts: register (the OstrichID shown once), log in with username,
  password and OstrichID, log in with a QR code from another device, recover
  through friends, devices list, log out of one or all devices, delete
  the account
- chats: direct chats, groups with signed members, roles and invite links,
  anonymous rooms, Saved messages, search, pin, mute, block, clear, delete
- messages: text with markup and mentions, replies, edits, deletes,
  reactions, forwards, pinned message, link previews, files and photos
  (encrypted), voice messages with waveform, sealed letters (time-locked
  with drand), "what the server sees", disappearing ("If I disappear")
- calls: one-to-one voice and video over WebRTC with TURN, a key-commitment
  handshake that shows a code to compare, network changes (ICE restart)
- safety: safety codes (v1 and v2 with signing keys), key-change warnings
- local security: app lock with a PIN, background lock, wipe PIN, wipe after
  10 wrong PINs, "Head in the sand" duress PIN with safe chats, made-up
  settings and a silent alert
- settings synced between devices, encrypted (theme, accent, chat looks)
- on top of the web app: tray icon with the unread count, closing hides to
  the tray, system notifications, `ostrich://` links, window size and place
  remembered, updates from GitHub releases checked against the signed
  `SHA256SUMS`, `--hidden` start
- packages: AppImage, deb, rpm, pacman, Flatpak, AUR; NSIS installer on
  Windows. There is no macOS desktop build, so nobody on macOS loses
  anything.

**CLI** (Go, Bubble Tea, ~20 000 lines): the same accounts, chats, groups,
messages, files, sealed letters, recovery, safety codes and synced theme in a
terminal; no calls and no anonymous rooms. Session and key in the system
keyring, an offline cache and outbox, self-update from releases. Builds for
Linux, macOS and Windows.

## UI toolkit

What the desktop app needs from it: text input with an input method (Cyrillic,
emoji, CJK), colour emoji, accessibility (screen readers), a tray icon,
popups and menus, images and video frames (calls), smooth long lists, and
Windows and Linux (X11 and Wayland) without a browser engine.

| | Slint | iced | egui | GTK 4 (gtk4-rs) | GPUI |
|---|---|---|---|---|---|
| Screen readers | yes (AccessKit) | not yet | yes (AccessKit) | yes | no |
| Input methods | yes (winit) | yes since 0.14 | partial | yes | yes |
| Tray icon | built in (1.17) | separate crate | separate crate | separate crate | no |
| Long lists | virtualised `ListView` | lazy widgets | manual | `ListView` | yes |
| Windows | native look, no runtime | yes | yes | needs the GTK runtime bundled | recent |
| Stable API | yes (1.x) | pre-1.0 | pre-1.0 | yes | no public stability |

**Chosen: Slint.** It is the only one with a stable 1.x API, screen-reader
support on both systems, input methods, and the tray in the toolkit itself;
it renders with its own GPU or software renderer, so no web view and no GTK
runtime on Windows. The UI is written in `.slint` files with the logic in
Rust. Its licence for desktop apps is either the royalty-free licence (free,
asks for an attribution such as an "About" entry) or GPLv3; Ostrich is MIT,
so the royalty-free licence fits.

**Licence choice (open until the first release):** the desktop app uses
Slint under its royalty-free licence, with a "Made with Slint" note in
About. The repository stays MIT. It can still change to GPLv3, or another
toolkit, before anything is released.

Other crates on the desktop side: `tray-icon` only if Slint's tray falls
short, `notify-rust` (notifications on both systems), `keyring` (Windows
Credential Manager, Secret Service), `cpal` and `opus` (voice messages),
`nokhwa` (camera frames for video calls).

## Calls

Calls are the hardest part, so they were checked first. The desktop app uses
Google's libwebrtc through the `libwebrtc` crate (from LiveKit's Rust SDK,
used in production, prebuilt for Windows and Linux): the same WebRTC engine
as the browsers, so the existing apps' calls interoperate unchanged (SDP
offer and answer, trickle ICE, TURN, DTLS fingerprints for the key
commitment). It includes the platform audio devices with echo cancellation,
noise suppression and gain control.

A test of two peers in one process (offer, answer, ICE, an Opus track with a
tone) connected in 14 ms and delivered 300 of 301 audio frames with the tone
in 3 seconds, on Linux. Not checked yet: a real call against the web app,
Windows (only built in CI), video. Camera capture is not in the crate:
frames come from `nokhwa` and are pushed into a video source.

Building it needs clang 21 or newer, and on Linux the system include
directory must not come before the libc++ headers it ships with (see
[`apps/native/README.md`](../apps/native/README.md)).

In Tor mode (planned), a call starts or is answered only after a warning that
the other side and the TURN server see the IP address.

## Stages

Each stage is a pull request that works on its own.

1. **Core** (`crates/ostrich-core`): encryption (accounts, direct and group
   messages, files, device links, safety codes, signing, synced settings),
   signed group members, recovery through friends, sealed letters, message
   payloads, the app lock with wipe and duress PINs, encrypted local records,
   the HTTP API and the websocket. Tested against
   `shared/test-vectors/crypto-vectors.json` (what the app and the CLI
   write) and against the real server (`tests/server_e2e.rs`).
2. **Desktop app, sign-in and text chats**: log in, register, QR login, chats
   list, a chat with history, sending, editing, deleting, replies, unread
   counts, the websocket live, tray and notifications, app lock.
3. **Desktop app, the rest**: files and photos, voice messages, groups and
   their signed members, recovery, settings, sealed letters, duress, calls,
   `ostrich://` links, installers (NSIS on Windows; AppImage, deb, rpm on
   Linux) and signed updates.
4. **CLI in Rust** on the same core, then a comparison with the Go CLI.

Planned for both: the file hashes and short-lived signed download links of
the Ostrich Nest work, and Tor mode (every request through a SOCKS proxy;
the HTTP client already takes one, the websocket refuses to connect around
it until it can use it too).

## State

| Part | State |
|---|---|
| Core: encryption, groups, signed members, recovery, payloads, settings | done, matches the shared vectors |
| Core: sealed letters | done, opens letters sealed by the app and by the CLI |
| Core: app lock, wipe and duress PINs | done (same records and rules as the app); the made-up settings of duress come with the UI |
| Core: HTTP API and websocket | sign-in, chats, messages, files, settings, signing key; tested against the server |
| Core: offline cache and outbox | not yet |
| Calls | engine checked (audio, Linux); not wired to the app |
| Desktop app: sign-in | log in, register (the OstrichID shown once), the session in the system keyring, log out; QR login not yet |
| Desktop app: text chats | chats list with previews, unread counts and presence, new chat by @username, history with older pages, send, edit, delete, copy, read marks, typing sent, live updates over the websocket |
| Desktop app: tray, notifications, theme | tray icon with unread count (closing hides to it), a notification with the sender only, light and dark |
| Desktop app: settings | privacy (online, read receipts), app lock: PIN on, change, off, lock in the background (window hidden or minimized), wipe PIN, wipe after 10 wrong PINs, "Head in the sand" with safe chats and the silent alert (sent once each time the duress PIN opens the app; then Settings shows a plain app lock), log out, log out on all devices, About |
| Desktop app: groups | read and write with the group's keys, new keys when someone leaves, the server's notes about the group checked against the signed members, make a group, add, remove, roles, rename, new key, leave; checked by hand with the current app both ways |
| Desktop app: safety codes | the code of a direct chat; a contact's changed key stops writing until the codes are compared |
| Desktop app: files, replies, reactions | not yet: files show as a line of text |
| CLI in Rust | not started |

Checked by hand against the local server: an account made in the current
app logs in to the new one, its chats open, and messages sent from either
are read by the other (Cyrillic and emoji included).

## Start time and memory

Measured on Linux in a virtual X server with no GPU, signed in with one chat,
10 seconds after start, three runs each. "Window" is the time from launch
until the window is on screen; PSS counts memory shared between processes
once.

| | Window | Processes | Memory (PSS) | Memory (RSS summed) | On disk |
|---|---|---|---|---|---|
| Electron app (Electron 44, the web build) | 450 to 490 ms | 7 | 356 MB | 662 MB | 289 MB |
| Rust app, software renderer (default) | 55 to 60 ms | 1 | 40 MB | 44 MB | 33 MB |
| Rust app, OpenGL renderer | about 710 ms | 1 | 168 MB | 174 MB | 33 MB |

The OpenGL figures here come from Mesa's software OpenGL, as there is no
GPU; on a real GPU they will differ, and so may Electron's. The app uses
Slint's software renderer unless `SLINT_BACKEND` says otherwise
(`winit-femtovg` for OpenGL). Not measured yet: Windows, and scrolling a long
chat.

Only Linux was run locally; Windows is built and tested by CI
(`.github/workflows/native.yml`), not run on a real machine.
