//! Tor mode (docs/tor.md): every connection goes to Tor's SOCKS port on this
//! computer, which also looks up the names, so nothing reaches the network
//! around Tor. With Tor not running nothing connects: the apps stay offline
//! rather than connect without it. Calls are the exception the user is asked
//! about each time, as WebRTC cannot go through Tor.

use std::time::Duration;

/// The Tor service's SOCKS port, then Tor Browser's (while it is open).
pub const PORTS: [u16; 2] = [9050, 9150];

/// What OSTRICH_TOR says, as the Go CLI reads it: None for off ("", 0, off,
/// false, no), the Tor service's port for 1 (on, true, yes), or HOST:PORT
/// of another SOCKS port. The proxy comes back as reqwest names it,
/// "socks5h://HOST:PORT" (the "h": names are resolved by the proxy).
pub fn proxy_from_setting(value: &str) -> Result<Option<String>, String> {
    let value = value.trim();
    let address = match value.to_ascii_lowercase().as_str() {
        "" | "0" | "false" | "off" | "no" => return Ok(None),
        "1" | "true" | "on" | "yes" => format!("127.0.0.1:{}", PORTS[0]),
        _ => value
            .strip_prefix("socks5h://")
            .or_else(|| value.strip_prefix("socks5://"))
            .unwrap_or(value)
            .to_owned(),
    };
    match socks_address(&address) {
        Some((host, port)) if !host.is_empty() => Ok(Some(proxy_url(&host, port))),
        _ => Err(format!("OSTRICH_TOR: want 1 or HOST:PORT of a Tor SOCKS port, got \"{value}\"")),
    }
}

/// The proxy of Tor on this computer: the Tor service's port when it
/// listens, else Tor Browser's when that one does, else the Tor service's
/// anyway, so that nothing connects until Tor runs.
pub async fn local_proxy() -> String {
    for port in PORTS {
        let probe = tokio::net::TcpStream::connect(("127.0.0.1", port));
        if matches!(tokio::time::timeout(Duration::from_secs(1), probe).await, Ok(Ok(_))) {
            return proxy_url("127.0.0.1", port);
        }
    }
    proxy_url("127.0.0.1", PORTS[0])
}

fn proxy_url(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("socks5h://[{host}]:{port}")
    } else {
        format!("socks5h://{host}:{port}")
    }
}

/// HOST and PORT of "HOST:PORT", "[v6]:PORT" or a socks5(h):// URL.
pub(crate) fn socks_address(proxy: &str) -> Option<(String, u16)> {
    let rest = proxy
        .strip_prefix("socks5h://")
        .or_else(|| proxy.strip_prefix("socks5://"))
        .unwrap_or(proxy)
        .trim_end_matches('/');
    let (host, port) = rest.rsplit_once(':')?;
    let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    if host.contains(':') && !rest.starts_with('[') {
        return None;
    }
    Some((host.to_owned(), port.parse().ok().filter(|p| *p != 0)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_setting_as_the_go_cli() {
        for off in ["", " ", "0", "off", "False", "no"] {
            assert_eq!(proxy_from_setting(off), Ok(None), "{off:?}");
        }
        for on in ["1", "on", "TRUE", "yes"] {
            assert_eq!(proxy_from_setting(on).unwrap().as_deref(), Some("socks5h://127.0.0.1:9050"));
        }
        assert_eq!(
            proxy_from_setting("127.0.0.1:9150").unwrap().as_deref(),
            Some("socks5h://127.0.0.1:9150")
        );
        assert_eq!(
            proxy_from_setting("socks5://tor.lan:9050").unwrap().as_deref(),
            Some("socks5h://tor.lan:9050")
        );
        assert_eq!(proxy_from_setting("[::1]:9050").unwrap().as_deref(), Some("socks5h://[::1]:9050"));
        for bad in ["2", "localhost", ":9050", "host:", "host:x", "::1:9050", "host:0"] {
            assert!(proxy_from_setting(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn finds_host_and_port() {
        assert_eq!(socks_address("socks5h://127.0.0.1:9050"), Some(("127.0.0.1".into(), 9050)));
        assert_eq!(socks_address("socks5h://[::1]:9150"), Some(("::1".into(), 9150)));
        assert_eq!(socks_address("http://x"), None);
    }
}
