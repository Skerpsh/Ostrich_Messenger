# Ostrich native clients (Rust)

The native Windows and Linux clients, in progress: the plan, the choices and
what is done are in [`docs/native-clients.md`](../../docs/native-clients.md).
Until they do everything the current ones do, the desktop app is
[`apps/desktop`](../desktop) and the terminal client [`apps/cli`](../cli).

| Crate | What |
|---|---|
| [`crates/ostrich-core`](crates/ostrich-core) | Protocol, end-to-end encryption, app lock, local records, HTTP API and websocket, shared by both clients |
| [`crates/ostrich-desktop`](crates/ostrich-desktop) | The desktop app (Slint) |

## Building and testing

```bash
cd apps/native
cargo test
```

The tests read `shared/test-vectors/crypto-vectors.json`, which the app and
the Go CLI also check, so the three read each other's messages.

Against a running server (`apps/server`, see the main README):

```bash
OSTRICH_E2E_SERVER=http://localhost:3000 cargo test --test server_e2e
```

## Running the desktop app

```bash
cargo run --release -p ostrich-desktop
```

On Linux it needs the fontconfig, xkbcommon and ALSA development packages to
build (`libfontconfig1-dev libxkbcommon-dev libasound2-dev` on Debian and
Ubuntu), and what calls need (below).

| Variable | What |
|---|---|
| `OSTRICH_SERVER` | another server, such as `http://localhost:3000` |
| `SLINT_BACKEND` | `winit-femtovg` draws with OpenGL instead of the software renderer |
| `OSTRICH_STARTUP_TIMING` | prints how long the window took to be ready |

`--hidden` starts it in the tray. The session is kept in the system keyring
(Windows Credential Manager, the Secret Service on Linux), or in files only
the user can read where there is no keyring. CI keeps an unsigned release
build of each commit for a week (workflow "Native", artifacts).

To try it against a local server, `examples/peer.rs` in the core registers a
second account and sends it messages:

```bash
cargo run -p ostrich-core --example peer -- http://localhost:3000 <username> "Hello"
```

## Packages

`packaging/linux/build.sh VERSION BINARY OUT_DIR` (run from `apps/native`,
needs nfpm and desktop-file-utils) makes the .deb, .rpm, .pacman and
AppImage;
`packaging/windows/installer.nsi` is built with `makensis -DVERSION=...
-DPROGRAM=...ostrich-desktop.exe`. Both install over the Electron app (see
`docs/native-clients.md`). A release build made with `OSTRICH_VERSION`
set updates itself from the GitHub releases; other builds never do.

## Calls (libwebrtc)

Calls use the `libwebrtc` crate, which links Google's prebuilt libwebrtc
(downloaded while building), with the system's microphone and speakers
(PulseAudio or PipeWire on Linux), and `nokhwa` for the camera (Video4Linux,
Media Foundation). On Linux the build needs:

- clang 21 or newer as `CC` and `CXX` (libwebrtc's C++ bridge is compiled
  against Chromium's libc++, which needs a recent clang); on Debian and
  Ubuntu, [apt.llvm.org](https://apt.llvm.org) has it
- `PKG_CONFIG=$PWD/tools/pkg-config`: keeps `/usr/include` out of the
  include path ahead of those headers
- `libglib2.0-dev`, and libclang for the camera's bindings

```bash
CC=clang-21 CXX=clang++-21 PKG_CONFIG=$PWD/tools/pkg-config cargo run --release -p ostrich-desktop
```

Windows builds with the MSVC toolchain as it is.
