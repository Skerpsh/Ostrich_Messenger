//! Which server the CLI talks to, and the web app its links point to.

use std::sync::OnceLock;

pub const DEFAULT_SERVER: &str = "https://api.ostrich-messenger.online";
/// Where the default server used to be. Sessions, caches and the keyring's
/// entry are named after the server, so they keep this name, or moving the
/// server would log everyone out.
const PREVIOUS_DEFAULT_SERVER: &str = "https://62.238.111.55.nip.io";
const DEFAULT_WEB: &str = "https://ostrich-messenger.online";

/// The server: OSTRICH_SERVER, e.g. http://localhost:3000 for a local
/// backend, or Ostrich's.
pub fn url() -> &'static str {
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| {
        std::env::var("OSTRICH_SERVER")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_SERVER.to_owned())
            .trim_end_matches('/')
            .to_owned()
    })
}

/// The server's name for what is saved on this computer.
pub fn identity() -> &'static str {
    if url() == DEFAULT_SERVER { PREVIOUS_DEFAULT_SERVER } else { url() }
}

/// Where invite and profile links point: Ostrich's site for the default
/// server, the server's own address for another one, or OSTRICH_WEB.
pub fn web_url() -> String {
    if let Ok(web) = std::env::var("OSTRICH_WEB")
        && !web.is_empty()
    {
        return web.trim_end_matches('/').to_owned();
    }
    if url() == DEFAULT_SERVER {
        DEFAULT_WEB.to_owned()
    } else {
        url().to_owned()
    }
}
