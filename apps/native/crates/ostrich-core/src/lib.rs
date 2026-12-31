//! Ostrich's shared core for the native clients (the desktop app and the
//! CLI): the protocol, end-to-end encryption, local security and sync.
//!
//! It must stay compatible with the other clients: every scheme here is the
//! one in `apps/mobile-web/src/crypto` and `apps/cli`, checked against
//! `shared/test-vectors`.

#[cfg(feature = "net")]
pub mod api;
/// One-to-one calls: signals, the handshake, the server's side.
pub mod calls;
pub mod chain;
pub mod crypto;
#[cfg(feature = "net")]
pub mod disappear;
#[cfg(feature = "net")]
pub mod fake;
/// Files on this computer: types, safe names, saving.
pub mod files;
pub mod group;
#[cfg(feature = "net")]
pub mod groups;
pub mod known;
pub mod links;
pub mod lock;
/// Accent colors, chat wallpapers and chats' own looks.
pub mod look;
pub mod markup;
pub mod payload;
#[cfg(feature = "net")]
pub mod realtime;
pub mod recovery;
pub mod recovery_api;
/// Which release is newer, and whether a download is a signed release.
pub mod release;
#[cfg(feature = "net")]
pub mod rooms;
#[cfg(feature = "sealed")]
pub mod sealed;
#[cfg(all(feature = "net", feature = "sealed"))]
pub mod server_view;
#[cfg(all(feature = "net", feature = "sealed"))]
pub mod show;
pub mod store;
#[cfg(feature = "net")]
pub mod tor;
pub mod when;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("wrong OstrichID")]
    WrongOstrichId,
    #[error("the other user has not set up encryption yet (they need to open the updated Ostrich once)")]
    NoPeerKey,
    #[error("the group key cannot be read")]
    BadGroupKey,
    #[error("the file cannot be decrypted")]
    BadAttachment,
    #[error("this file is not the one that was sent, so it was not opened")]
    ChangedFile,
    #[error("malformed data")]
    Malformed,
    #[error("{0}")]
    Invalid(&'static str),
    #[error("storage: {0}")]
    Storage(String),
}
