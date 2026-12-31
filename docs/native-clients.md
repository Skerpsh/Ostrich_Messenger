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

Other crates on the desktop side: `notify-rust` (notifications on both
systems), `keyring` (Windows Credential Manager, Secret Service), `rfd` (the
system's file dialogs; the desktop portal on Linux), `image` (photos),
`rodio` with `cpal` and Symphonia (sound in and out, AAC in MP4), `rusty_aac`
(AAC-LC encoder, Apache-2.0) and `opus-decoder` (Opus from browsers), all
pure Rust; `nokhwa` later for camera frames in video calls. Symphonia is
MPL-2.0, which asks only that changes to its own files stay open; the rest
are MIT or Apache-2.0.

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
in 3 seconds, on Linux.

The desktop app now calls like the apps (`src/app/calls.rs`, ported from
mobile-web `features/calls`): the same encrypted signals, the Ostrich
handshake, ringing for 45 s, keepalives, new addresses after a network
change, the caller's entry in the chat, one call at a time. The microphone
and speakers are the system's (PulseAudio or PipeWire on Linux, through
libwebrtc's audio device module); the camera comes from `nokhwa`, its frames
pushed into a video source. Checked by hand on Linux against the web app in
Chromium (a test microphone and camera): calls both ways, audio and the
other side's video, mute, both handshake sentences found on both sides,
hanging up from either side, the entries in the chat. Not checked yet:
sending this side's camera (no camera on the test machine), Windows (only
built in CI), a call through the TURN server.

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
| Core: HTTP API and websocket | sign-in, chats, messages, files (hashes and short-lived links as the server's next version has them; older servers work as before), settings, signing key; tested against the server |
| Calls | one-to-one voice and video calls in the desktop app, checked against the web app (see Calls) |
| Desktop app: sign-in | log in, register (the OstrichID shown once), the session in the system keyring, log out; QR login not yet |
| Desktop app: text chats | chats list with previews, unread counts and presence, new chat by @username, history with older pages, send, edit, delete, copy, read marks, typing sent, live updates over the websocket |
| Desktop app: tray, notifications, theme | tray icon with unread count (closing hides to it), a notification with the sender only, light and dark |
| Desktop app: settings | privacy (online, read receipts), app lock: PIN on, change, off, lock in the background (window hidden or minimized), wipe PIN, wipe after 10 wrong PINs, "Head in the sand" with safe chats and the silent alert (sent once each time the duress PIN opens the app; then Settings shows a plain app lock), log out, log out on all devices, About |
| Desktop app: groups | read and write with the group's keys, new keys when someone leaves, the server's notes about the group checked against the signed members, make a group, add, remove, roles, rename, new key, leave; checked by hand with the current app both ways |
| Desktop app: safety codes | the code of a direct chat; a contact's changed key stops writing until the codes are compared |
| Desktop app: files and photos | choose files (up to 10, 25 MB each) with the system's file dialog (on Linux through the desktop portal), encrypt and upload with the hash the message carries, photos shown in the chat and large, files saved where asked; downloads checked against the hash and fetched through short-lived links where the server gives them, with the session otherwise; checked by hand with the current app both ways |
| Desktop app: voice messages | record from the microphone into AAC in MP4 (64 kbit/s mono, the format the phones send and every app plays), with the waveform and length the apps show; play AAC in MP4 (also with the index at the end, as phones write it) and Opus in WebM or Ogg (from browsers without AAC); checked with generated audio through a file-backed sound device, and the current app plays what the new one records |
| Desktop app: replies, reactions, forwarding | reply with the quote shown in both bubbles, react from the message's menu (the apps' eight emoji; tapping one's own takes it back), live reactions from others, forward text and files to another chat with "Forwarded from" (files copied on the server, same keys; sealed letters only once opened; in duress only to safe chats); checked by hand with the current app both ways |
| Desktop app: drafts and pinned messages | unsent text kept per chat in the encrypted records on this device (also after a restart), "Draft:" in the chat list, removed when the account logs out; pin and unpin a message for both members (in groups only admins), shown above the chat and updated live; checked by hand |
| Desktop app: color emoji | the system's interface font and emoji font (Noto Color Emoji, Segoe UI Emoji) are handed to Slint first, so emoji are not drawn by black-and-white fallback fonts; costs about 10 ms at start; checked on Linux, Windows only built |
| Desktop app: mentions | in groups, "@" suggests the members whose name starts with what follows, and the members a message mentions are told to the server (same rules as the apps, outside code); "@" in the chat list for unread mentions; checked by hand, the server recorded the mention |
| Desktop app: saved chats and search | the chat list and the newest 300 messages of each chat seen here are kept in the encrypted records (messages still end-to-end encrypted, as the server sent them), so they show at once and without network; removed on logout. Search narrows the chat list by name and searches the kept messages (from 2 letters, newest 50 matches), within the safe chats when opened with the duress PIN; checked by hand, also with the server unreachable |
| Desktop app: link previews | shown when a message carries one; not made, as in the current desktop app (only the phones make them) |
| Desktop app: devices | log in with a QR code that a device of the account approves (the key comes sealed for this device; a code that expires is replaced); the account's devices listed, others logged out from here; approving another device's code pasted as text or read from a picture of it (no camera use yet); with the duress PIN approving fails as if the code had expired; checked with two copies of the app, and in the server test |
| Desktop app: recovery through friends | choosing 2 to 10 guardians among the direct chats and how many are needed (the OstrichID typed, split and sealed here, not kept), requests to recover the account shown with "It's not me", the friends this account guards with approving after comparing the code; logged out, "Forgot your OstrichID?" asks the guardians, keeps the request in the encrypted records across restarts, and once they gave it back logs in and moves the account to a new OstrichID, shown once (also after a lost answer); checked by hand the whole way with the day's wait cut short in the test database, and in the server test |
| Desktop app: sealed letters | the next message (text, files or voice) sealed until a chosen time, as a surprise or not, with the text older apps show; received ones show when they open and open by themselves then, with the round's signature from the server checked against drand's key, and what they held is kept on this device. Sending checked by hand; opening covered by the shared test vectors (letters sealed by the apps and the CLI), not by hand here, because the test server in this sandbox cannot reach drand |
| Desktop app: "If I disappear" | on, off and the days; messages written ahead (text, files, optionally the OstrichID, checked against the account's key) for a chat or group, encrypted here; "I'm here" when the app opens or is used (at most once in ten minutes); the banner when the user came back after a warning or when it went off; received ones marked as sent automatically, with the OstrichID in its own box. Checked by hand and by a server test that lets the server send the message |
| Desktop app: made-up values under the duress PIN | opened with the duress PIN, Settings shows the same made-up guardians, "If I disappear" and devices as the other apps (the same record, kept on this device), and changes made then change only them; nothing about them reaches the server. Covered by unit tests |
| Desktop app: anonymous rooms | the list, entering under a name (the last one, or a random one), writing as the persona with the room's key, names shown with their tag, who is in the room, reporting a message, leaving; the warning that rooms are not end-to-end encrypted. Rooms are not kept on the device, as in the apps. Checked by hand and by a server test with two accounts |
| Desktop app: emoji picker | the apps' categories and the recent ones (on this device), over the composer; a pick goes at the end of the text. Known limit: a few symbols that also have a text form (❤️, ♥️) show in black and white where the interface font has them (Inter on Linux), since the text renderer does not follow the emoji variation selector |
| Desktop app: profile photos | contacts' photos in the chats list, loaded once each and kept in memory, changed live when a contact changes theirs; the account's own photo added, changed or removed in Settings. Checked by hand (a contact's photo) and by a server test (setting, fetching, removing) |
| Desktop app: chat look | the accent (the apps' nine and one's own color, made readable in both themes the same way) and the wallpaper (the apps' ostrich patterns in the accent, a photo, or none; three brightnesses) in Settings → Appearance; each chat's "Wallpaper & color" for oneself, or sent to the chat as an encrypted message (in groups by admins, as signed), with the photo encrypted like a file; one's own look of a chat comes first, then the chat's, then the device's. Kept encrypted on this device in the apps' layout. Checked by hand (both themes, patterns, a photo, a look sent to a direct chat); the message is checked against the apps' test vector. Not yet: syncing the look with one's other devices, the other personalization settings (text size, list density, pure black), the standard switches in the accent |
| Desktop app: outbox | own messages show at once and are sent in the background; without network they wait, are kept encrypted on this device (in the apps' layout) and go when the connection is back or every 15 s, also after a restart; a refused one can be sent again or removed from its menu; a group message refused for a changed key is encrypted again. Checked by hand: a message written with the server down, the app restarted, then the server started: it arrived once |
| Desktop app: jumping to a found message | a message found by the search opens its chat scrolled to it and marked for a moment; when it is older than the newest page, older pages are fetched (up to 20). Checked by hand within the newest page |
| Desktop app: moving in from the Electron app | at the first start with no session of its own, the app reads the Electron profile (Local Storage, opened with the system's key: DPAPI on Windows, the keyring on Linux) and takes over the session, the key, the app lock with its failure count, the wipe and duress settings, known keys, drafts, theme, accent and wallpaper, and an OstrichID not yet confirmed as written down; the old profile and its keyring entry are removed once the session has reached the server. Checked by hand on Linux with a real Electron profile (PIN set, values sealed with gnome-keyring): the lock screen came first, the PIN opened the account, its chat decrypted, and the old profile was gone; with the keyring missing the old profile stayed and the sign-in screen showed. Windows only built (DPAPI not tried) |
| Desktop app: installers and updates | Windows installer (NSIS, per user), AppImage, .deb, .rpm and .pacman that install over the Electron app's (see "Moving users from the Electron app"); the app looks for a new release a moment after start and every four hours, downloads it in the background and installs it only when the release's signed SHA256SUMS lists it (the same key as the CLI and the Electron app), on quit or "Restart to update" (Settings, tray); the packages through pkexec. CI installs each package over the last Electron release (Ubuntu, Fedora, Arch, Windows), starts the app on Windows and uninstalls. The download and install against a real release are not tried yet: there is none |
| Desktop app: account | typing shown in the chat's header ("@x is typing…" in groups); Saved messages; changing the username (with the date of the next allowed change) or the password; deleting the account with the password and the OstrichID. Checked by hand against the web app and the server |
| Desktop app: invite links | admins make, copy, show as a QR code, renew or remove a group's invite link, and let in (adding them with the group's key) or decline whoever asks to join; the chat list shows how many ask. An invite or profile link pasted into the search box or opened as ostrich:// shows the invite (ask to join, take the request back, open the group once let in) or opens the chat (one's own profile: Saved messages). Checked by hand both ways with the web app |
| Desktop app: one copy | starting the app again brings up the copy that runs and hands it the ostrich:// link it was opened with (a socket file in the profile's folder on Linux, a named pipe on Windows); a link that comes while signed out or locked opens after unlocking; a copy that is quitting to restart after an update does not answer, and the new one waits for it to go. Checked by hand on Linux; Windows only built |
| Desktop app: notifications | new messages as system notifications, as the apps decide them (muted chats only for a mention, rooms only for a mention, none for group events or hidden chats under the duress PIN); Settings → Notifications turns them off or leaves out the text ("New message"); both settings come over from the Electron app. Checked by hand (the notification's text read on the session bus) |
| Desktop app: keyboard shortcuts | the web app's: Ctrl K (search), Alt Up / Alt Down (previous / next chat), Up in an empty message (edit the last own message when it is plain text), Enter / Shift Enter, Esc (closes one thing at a time: a window, the edit, the reply, the search, then the chat); listed in Settings. Checked by hand |
| Desktop app: profile link and help | Settings → Account copies one's username or profile link and shows its QR code (opened or scanned, it starts a chat); Help opens the mail app to support@ostrich-messenger.com. Checked by hand |
| Desktop app: what the server sees | for the open chat (a button in its header) and for a message (its menu): the rows the server keeps, fetched from it when opened, next to what stays inside the encryption, also as the JSON the server sent; the same rows and notes as the apps. Checked by hand on a group, Saved messages and a message with a reply and a reaction |
| Desktop app: first screens | a new account sees the apps' welcome (find a friend, share one's profile with its QR code, Saved messages, create a group); with chats and none open, how friends find this account; creating an account asks for the password twice and says the apps' rules before asking the server. Checked by hand with a new account |
| Desktop app: text size, chats list, pure black | Settings → Appearance: the apps' four text sizes (messages and the chats list), the chats list comfortable, compact or minimal (no previews), and pure black in the dark theme; kept under the apps' name, so the Electron app's choice comes over (the theme and these now show at once after moving in, not after a restart). Checked by hand |
| Desktop app: settings sync | Settings → Appearance → "Sync across devices", as in the apps: the theme, accent, wallpaper (not photos), text size, chats list and each chat's own look, encrypted with the account's key; saved a moment after a change and loaded on another device's save, on reconnecting and on turning it on. Off under the duress PIN. Checked by hand both ways against the web app on one account |
| Desktop app: chat menu | right click on a chat in the list: pin to top, mute, block or unblock the other member, clear the history for oneself, delete for both (the last three ask first); pinned, muted and blocked chats are marked in the list; a chat that is cleared or deleted, here or by the other member, closes and leaves the device cache. Checked by hand against the local server |
| Desktop app: scanning a login code | Settings → Devices → "Scan with the camera": the camera's picture shows under the field, its frames are searched for a QR code, and the first code read is checked as a pasted one would be; the camera goes off then, on "Stop the camera" or when Settings close. Checked: reading a code in a frame (a test), and the message when there is no camera; with a real camera only built (the test machine has none) |
| Desktop app: trying it next to the Electron app | `ostrich-desktop --trial` (the build from the Native workflow, not an installer, which replaces the Electron app): a profile of its own (`Ostrich-trial` beside the usual folder, keyring entries under `ostrich-desktop-trial`), no move-in, and nothing of the Electron app is read or removed, sign-out included; the window says "Ostrich (trial)". Logging in with a QR code from the Electron app adds it as a device of its own. Checked on Linux with a copy of a real Electron profile: the sign-in screen, the trial profile made, the Electron profile untouched |
| Desktop app: Tor mode | Settings → Tor → "Connect through Tor", as in the Electron app (docs/tor.md): saved in `tor.json` in the profile and read before anything connects; the app starts again when it changes. Every connection (the server, the websocket, files, updates) goes to Tor's SOCKS port on this computer (9050, else Tor Browser's 9150), which also looks up the names; with no Tor running the app stays offline and Settings says so. The Electron app's setting is taken over on the first start, so moving never connects around Tor. Starting or answering a call first asks ("Call outside Tor?"), and nothing of the call is set up before "Call anyway". Checked through a local SOCKS proxy: every connection went to it, none to the server; offline without it; the setting taken over from an Electron profile; switching it off restarted the app connected directly; the question before a call. Answering an incoming call after the question was not tried by hand (the same path, with a check that it is still the same call) |
| Desktop app: still missing against the current app | nothing |
| Core: shared with the CLI | what the desktop app and the CLI both need lives in the core: showing a message (`show.rs`), encrypting for a chat, links into Ostrich (`links.rs`) and local time (`when.rs`, read from the system's time zone database: the `time` crate gives no local offset once a program has threads, which had the desktop app showing UTC on Linux) |
| CLI in Rust: files and session | `crates/ostrich-cli`, binary `ostrich`, ratatui and crossterm. It reads and writes the Go CLI's own files (settings.json, the remembered session with its secrets in the system keyring under the same entries as go-keyring on Linux, macOS and Windows, or in the file without a keyring, the cache and the known keys), so a Go CLI user stays signed in. Checked by hand both ways on Linux, with the keyring (gnome-keyring) and without |
| CLI in Rust: chats | the Go CLI's layout and keys: log in or create an account (the OstrichID shown once), the chats list (unread counts, mentions, "typing…", drafts, ticks, search over chats and saved messages, a new chat by @username or a pasted profile link, Saved messages), the open chat (history with older pages, day separators, "New messages", sending with the outbox and its retries, replies, edits, reactions, deleting, forwarding, pinning, search in the chat, mentions in groups), the chat's menu (pin, mute, block, clear, delete for both), the safety code, the commands (Ctrl+P), help (F1), the theme (terminal's colors or Ostrich's, accent). Checked by hand against the local server with the desktop app on the other side |
| CLI in Rust: settings | the Go CLI's Settings in the chat's place: copy the username or profile link; the terminal's or Ostrich's colors, the theme, the accent, and "Sync the theme with my devices" (the apps' synced settings, kept as they are, and changes from other devices taken at once); changing the username or password; privacy (online status, read receipts); the bell; devices (log one out, asks first); log out of all devices; deleting the account (asks twice). Checked by hand against the local server, the sync with two CLIs on one account |
| CLI in Rust: groups | a new group (N), its menu and info (Ctrl+K or a click on its name): members with their roles and who is online, adding one, the invite link (copy, QR code on screen, a new one, removing it), who asks to join (let in, decline), renaming, a new key, making or removing an admin, removing a member, a member's safety code and a direct chat, leaving, deleting; a pasted invite link asks to join; the signed list of members is checked as the desktop app does (a banner when it does not check out). Checked by hand with two CLIs and three accounts: an account that asked by link was let in, read the history, read after a new key, as an admin removed a member, then left |
| CLI in Rust: files | Ctrl+A takes a file's path (typed, pasted or dropped into the terminal, quotes and ~ understood), up to 10 files of 25 MB go with the next message, encrypted here then uploaded, shown over the composer (✕ or Ctrl+X takes one off); a message's menu saves its files to Downloads under free names, never over another file. What can be sent and how names are cleaned is now the core's (`files.rs`), shared with the desktop app. Checked by hand: three files sent from the Rust CLI saved back identical, and the Go CLI saved the same files identical |
| CLI in Rust: QR login | Ctrl+L on the login screen shows a login code drawn in the terminal; a logged-in app approves it and the CLI signs in (remembered if asked), with a new code when one expires. Checked by hand: the code read off the terminal by a QR decoder, approved from another session, and the CLI signed in and read the chats |
| Text markup in both | the apps' markup (bold, italic, struck out, code, links, mentions) is read once, by the core (`markup.rs`, the apps' rules and test cases); previews and search show the text without its marks. The CLI draws it with the terminal's styles; the desktop app shows it as Slint styled text: selectable, links open in the browser (links into Ostrich and mentions open in the app). The desktop app writes the sender's text as fully escaped CommonMark and reads it back before use: where CommonMark cannot say a style (bold between letters that starts with punctuation), that part shows without it. Checked by hand in both with one message |
| CLI in Rust: what the server sees | from a message's menu and the chat's menu (also Ctrl+P): the rows the server keeps, fetched when opened, and what only the chat can read, scrolled when taller than the terminal. The rows are now the core's (`server_view.rs`), the same in the desktop app. Checked by hand on a message and a direct chat |
| CLI in Rust: "If I disappear" | as in the Go CLI: using the CLI tells the server the user is here (at most every ten minutes, and on signing in), says once if the switch went off and welcomes back after a warning; the messages it sent and an OstrichID left in one show in the chat. Setting it up stays in the apps. Checked by hand: one request for several keys, answered 200 |
| CLI in Rust: sealed letters | as in the Go CLI: Ctrl+P → "Seal the next message…" takes a date and time or 30m, 2h, 3d, 2w, 1y, then an envelope (arrives now) or a surprise (the server delivers it then); the composer shows the seal. Letters in the open chat count down and open once their round has come, with the signature through the server, tried again every 15 s when it fails. Sealing is now the core's (`sealed::seal_payload`), shared with the desktop app. Checked by hand: a letter sealed in the Rust CLI showed as a letter in the Go CLI; opening could not be checked here, the test server cannot reach drand |
| CLI in Rust: recovery through friends | Settings → Recovery through friends as in the Go CLI: choosing 2 to 10 guardians among one's direct chats and how many are needed (the OstrichID split and sealed here), removing them, cancelling a request that is not one's own, and approving a friend's request with the code they read aloud (a wrong code refuses); a toast when a request starts, on either side. The login screen's Ctrl+F asks the guardians with the username and password, shows the code to read, keeps the request in the Go CLI's own file (so either CLI can go on with it) and, once ready, logs in with a new OstrichID shown once. Checked by hand with three Rust CLIs: guardians chosen, a wrong code refused, both approved, the CLI closed and opened again in between, the day skipped in the database, the account recovered and its chats read; the old device was logged out |
| CLI in Rust: self-update | as the Go CLI: at start, a newer release's program for this system is checked against the release's signed SHA256SUMS and put in place of this one (the next start runs it); where a package manager installed it, or with OSTRICH_NO_SELF_UPDATE=1, it only tells; OSTRICH_NO_UPDATE_CHECK=1 turns it off; builds without a release version (OSTRICH_VERSION at build time) never update. It looks for the Go CLI's file names, so either CLI updates to whichever the release ships. Checked by hand: a build marked v0.0.1 replaced itself with the real, signed v1.5.24 |
| CLI in Rust: release builds | the Native workflow builds the CLI for Linux (static, x86-64 and ARM), macOS (ARM and Intel) and Windows under the release's file names and keeps them for a week; nothing is published. To ship it instead of the Go CLI, release.yml's `cli` job would build these (with `OSTRICH_VERSION=$GITHUB_REF_NAME`) in place of `go build`; the user decides when |
| CLI in Rust: Tor mode | `OSTRICH_TOR=1` (port 9050) or `OSTRICH_TOR=HOST:PORT`, read as the Go CLI reads it: the server, the websocket, files and the update check go through Tor's SOCKS port, which looks up the names; a wrong value stops the CLI before anything connects. Checked through a local SOCKS proxy: every connection went to it with the server's name, none around it; with the proxy gone the CLI stays connecting |
| CLI in Rust: against the Go CLI | nothing the Go CLI does is missing |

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

## Moving users from the Electron app

Every desktop user moves to the native app in one release, through the
update they already get. Nothing to download, no new sign-in.

### How the update reaches each install

| Install | How it updates today | The switch |
|---|---|---|
| Windows (NSIS, per user) | electron-updater, silently on quit | `latest.yml` points to the native installer; it is run with `/S --updated` |
| AppImage | electron-updater replaces the file in place | `latest-linux.yml` lists the native AppImage under the same name |
| .deb, .rpm, .pacman | electron-updater, "Restart to update", installed with pkexec | Native packages named `ostrich-desktop`, higher version, same `/usr/bin/ostrich-desktop` and desktop file |
| AUR (`ostrich-desktop-bin`) | `yay -Syu`, PKGBUILD set by each release | The PKGBUILD points to the native package |
| Flatpak bundle from the release page | Does not update (no remote) | The person downloads the new bundle; the app should tell them first |

The updater checks every file against the release's signed `SHA256SUMS`,
so the native files are signed and listed like the Electron ones. The
native installers keep the app's identity: app id `com.ostrich.messenger`,
the shortcut "Ostrich", the executable `ostrich-desktop`, the Windows
uninstall entry, and the `ostrich://` handler (the Electron app sets it at
each start: in the registry on Windows, in the desktop file on Linux).
The Electron app does not start with the system, so there is no autostart
entry to carry over.

### The native packages

`apps/native/packaging` builds them from the release build of the app:

- `linux/build.sh` makes the .deb, .rpm and .pacman with nfpm and the
  AppImage with appimagetool (pinned by its hash). The packages keep the
  Electron ones' name (`ostrich-desktop`), program path
  (`/opt/Ostrich/ostrich-desktop`), `/usr/bin` link (through
  update-alternatives), desktop file and icon. The Electron .rpm's removal
  script takes the link away after an upgrade, so the native .rpm puts it
  back at the end of the transaction. The Linux build is made on Ubuntu
  22.04 and needs glibc 2.35 (Ubuntu 22.04, Debian 12, Fedora 36 or newer);
  on older systems the update is refused and the Electron app stays.
- `windows/installer.nsi` installs per user into the Electron app's folder
  (as its installer wrote it down in the registry) as `Ostrich.exe`, removes the
  Electron files there, and takes over its registry entries (the same
  GUID), shortcuts and `ostrich://` handler. It accepts what the Electron
  updater passes (`/S --updated`, `--force-run`). The app is not
  code-signed, as the Electron app was not.
- `latest-yml.sh` writes `latest.yml` and `latest-linux.yml` for the
  Electron updater, listing the native files.

### The switch (the user's call)

The release workflow still builds the Electron app. Switching means, in
`.github/workflows/release.yml`:

1. In place of `desktop-linux`: build `ostrich-desktop` in release mode on
   ubuntu-22.04 with `OSTRICH_VERSION` set to the tag's version (as in
   `native.yml`), run `packaging/linux/build.sh`, and
   `packaging/latest-yml.sh` with the AppImage first.
2. In place of `desktop-windows`: the same build on windows-latest,
   `makensis` with `installer.nsi`, and `latest-yml.sh` for `latest.yml`.
3. Drop `desktop-flatpak` (its users install the new bundle by hand
   anyway) or keep the last Electron one; `publish` and the AUR step stay:
   the files have the same names, so SHA256SUMS signs them as before.

`OSTRICH_VERSION` is what turns the app's own updater on: a build without
it never updates itself.

### What the Electron app keeps, and how it is taken over

The profile is in `%APPDATA%\Ostrich` on Windows and `~/.config/Ostrich`
on Linux. What matters is in its Local Storage (a LevelDB database), for
the origin `app://ostrich`:

- `ostrich-token`, `ostrich-user`, `ostrich-private-key`: the session and
  the key, so no new sign-in;
- `ostrich-app-lock`, `ostrich-app-lock-failures`, `ostrich-duress`,
  `ostrich-duress-fake`: the PIN, wipe and duress settings, in the same
  format as the native app's lock (scrypt hashes, never the PINs);
- `ostrich-peer-key-<me>-<peer>`: known keys, so safety warnings stay;
- `ostrich-drafts-<me>`, `ostrich-draft-<me>-<chat>`: drafts;
- `ostrich-pending-id`: an OstrichID shown at sign-up and not yet
  confirmed as written down, shown again;
- `ostrich-theme`, `ostrich-accent` and the wallpaper from
  `ostrich-personalization` (a wallpaper photo stays behind: it was in the
  web cache). Other preferences start at the native app's defaults.

The message cache (IndexedDB `ostrich-cache`) is not taken: messages come
again from the server.

Values are sealed with Electron's `safeStorage` (prefix `\u0001sealed:`)
when the system offers a keyring:

- Windows: AES-256-GCM (`v10`), its key in `Local State`, protected with
  DPAPI for the same Windows user.
- Linux: AES-128-CBC (`v11`), the key derived from the "Chromium Safe
  Storage" password that the keyring keeps for the application "Ostrich".
- Linux without a keyring, or a desktop Electron does not recognise: the
  values are plain text.

All three are read without Electron (checked by hand on Linux with
gnome-keyring: the private key read back matches).

### Order of the first start

1. The native app finds the Electron profile and no data of its own.
2. It reads the values above, without changing the old profile. The
   lock settings come first: if a PIN was set, the native app asks for it
   before anything else, with the failure count carried over, so the lock
   is never weaker during the move.
3. It saves them in its own store (the session and key in the system
   keyring, as it does after a sign-in).
4. It checks the session with the server. Only after that succeeds does
   it remove the old data: Local Storage, IndexedDB, the cache, `Local
   State` and the keyring entry "Chromium Safe Storage" for Ostrich. Old
   program files are removed by the installer or the package manager.
5. If any step fails, the old profile stays, the native app shows the
   sign-in screen, and the next start tries again.

A wipe PIN typed during the move wipes both stores, and so does logging
out before the old profile is gone. The code is
`crates/ostrich-desktop/src/legacy.rs` (reading and unsealing) and
`src/app/movein.rs` (the move).

### What cannot be done

- The Flatpak bundle has no updates: those people must install the new
  bundle by hand. A last Electron release can show them a notice first.
- An install that never updates (updates refused, offline, pkexec
  cancelled) keeps the Electron app until the person updates.
- Removing files does not overwrite them on SSDs; where the values were
  plain text (Linux without a keyring), they may stay readable on the disk
  after removal. Sealed values are safe once the keyring entry is gone.
- If the native app fails to start, the person can sign in from the web
  app or a phone with the username, password and Ostrich ID, and can
  install the last Electron release by hand from the release page.
