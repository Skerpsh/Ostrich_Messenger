# Ostrich native clients (Rust)

The native Windows and Linux clients, in progress: the plan, the choices and
what is done are in [`docs/native-clients.md`](../../docs/native-clients.md).
Until they do everything the current ones do, the desktop app is
[`apps/desktop`](../desktop) and the terminal client [`apps/cli`](../cli).

| Crate | What |
|---|---|
| [`crates/ostrich-core`](crates/ostrich-core) | Protocol, end-to-end encryption, app lock, local records, HTTP API and websocket, shared by both clients |
| [`crates/ostrich-desktop`](crates/ostrich-desktop) | The desktop app (Slint): sign-in and text chats so far |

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

On Linux it needs the fontconfig and xkbcommon development packages to build
(`libfontconfig1-dev libxkbcommon-dev` on Debian and Ubuntu).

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

## Calls (libwebrtc)

Calls will use the `libwebrtc` crate, which links Google's prebuilt
libwebrtc. Building it needs:

- clang 21 or newer as `CC` and `CXX`
- on Linux, pkg-config must not put `/usr/include` before the libc++ headers
  libwebrtc ships: use a `PKG_CONFIG` wrapper that unsets
  `PKG_CONFIG_ALLOW_SYSTEM_CFLAGS`, and keep `libva.pc` out of
  `PKG_CONFIG_LIBDIR` (its include directory is `/usr/include`)
