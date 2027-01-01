//! Which account server the apps and hosts talk to: Secpar's own unless the person set up their
//! own (docs/self-hosting.md).

/// Secpar's own account server.
pub const DEFAULT_ORIGIN: &str = "https://accounts.secpar.win";

/// The relay of the project Secpar started from. The owner's devices met there up to 4.4.4.
pub const OLD_RELAY: &str = "wss://pcr-rendezvous.sadikhossain747.workers.dev";
/// Where to meet a computer whose saved relay is `url`. Hosts have been on Secpar's own relay with
/// the same key all along, so what was saved for the old one works there.
pub fn relay_now(url: &str) -> &str {
    if url.trim_end_matches('/') == OLD_RELAY { "wss://relay.secpar.win" } else { url }
}

/// An account server inside somebody's app goes by a name of its own. It has no address: the apps
/// find it through Secpar's meeting point and where it was before (crates/secpar-home).
pub const HOME: &str = ".home.secpar.win";

/// 3 to 30 letters, digits and single dashes. Same rules as cloud/rendezvous/src/home.ts.
pub fn home_name_ok(name: &str) -> bool {
    (3..=30).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-') && !name.ends_with('-') && !name.contains("--")
        && !["secpar", "admin", "account", "accounts", "support", "help", "official", "relay", "www", "api", "localhost"].contains(&name)
}
pub fn home_origin(name: &str) -> String {
    format!("https://{name}{HOME}")
}
/// The name of the account server inside an app that `origin` stands for.
pub fn home_name(origin: &str) -> Option<&str> {
    origin.strip_prefix("https://")?.strip_suffix(HOME).filter(|n| home_name_ok(n))
}
/// How people know this server: the name of one inside an app, otherwise its address.
pub fn shown(origin: &str) -> &str {
    home_name(origin).unwrap_or_else(|| origin.strip_prefix("https://").unwrap_or(origin))
}

/// An account server an app or host may use: Secpar's own, or a self-hosted one. `https://host[:port]`
/// with nothing after it, or plain `http://` only for an address that can't leave the local network
/// (loopback, private and Tailscale-style ranges, `.local`, `.lan`, `.home.arpa`).
pub fn valid_origin(origin: &str) -> bool {
    let (secure, rest) = if let Some(rest) = origin.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = origin.strip_prefix("http://") {
        (false, rest)
    } else {
        return false;
    };
    if rest.is_empty() || rest.len() > 253 || rest.contains(['/', '?', '#', '@', ' ', '\\']) || rest.chars().any(|c| c.is_control()) {
        return false;
    }
    // `[v6]:port`, `[v6]`, `name:port` or `name`.
    let (host, port) = match rest.strip_prefix('[') {
        Some(v6) => match v6.split_once(']') {
            Some((inner, after)) if after.is_empty() || after.starts_with(':') => (&rest[..inner.len() + 2], after.strip_prefix(':')),
            Some(_) => return false,
            None => return false,
        },
        None => match rest.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (rest, None),
        },
    };
    if port.is_some_and(|p| p.parse::<u16>().map_or(true, |p| p == 0)) {
        return false;
    }
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '[' | ']' | ':')) {
        return false;
    }
    secure || local_host(&host.to_ascii_lowercase())
}

fn local_host(host: &str) -> bool {
    if host == "localhost" || [".local", ".lan", ".home.arpa", ".internal"].iter().any(|s| host.ends_with(s)) {
        return true;
    }
    if host == "[::1]" { return true; }
    match host.parse::<std::net::Ipv4Addr>() {
        Ok(ip) => ip.is_loopback() || ip.is_private() || (ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1])),
        Err(_) => false,
    }
}

/// The account server to use from what the person typed: trimmed, without a trailing slash, with
/// `https://` added when no scheme was typed. One word is the name of a server inside an app. Empty or Secpar's own means None (the default).
pub fn normalize(typed: &str) -> Result<Option<String>, &'static str> {
    let t = typed.trim().trim_end_matches('/');
    if t.is_empty() {
        return Ok(None);
    }
    let word = t.to_ascii_lowercase();
    if home_name_ok(&word) {
        return Ok(Some(home_origin(&word)));
    }
    let full = if t.contains("://") { t.to_string() } else { format!("https://{t}") };
    let lower = match full.split_once("://") { Some((scheme, rest)) => format!("{}://{}", scheme.to_ascii_lowercase(), rest.to_ascii_lowercase()), None => full };
    if lower == DEFAULT_ORIGIN {
        return Ok(None);
    }
    if valid_origin(&lower) { Ok(Some(lower)) } else { Err("Not a server address") }
}

#[cfg(test)]
mod origin_tests {
    use super::{normalize, valid_origin, relay_now, OLD_RELAY};
    #[test]
    fn accepts_secpar_and_self_hosted_servers() {
        for good in ["https://accounts.secpar.win", "https://secpar.example.com:8443", "http://192.168.1.20:8787", "http://localhost:8787", "http://nas.local", "http://100.101.1.2", "http://10.0.0.5"] {
            assert!(valid_origin(good), "{good}");
        }
    }
    #[test]
    fn refuses_plain_http_on_the_internet_and_anything_with_a_path() {
        for bad in ["http://secpar.example.com", "http://8.8.8.8", "https://", "https://a.b/path", "https://a.b/", "https://user@a.b", "ftp://a.b", "https://a.b?x", "https://a.b:0", "https://a.b:99999", "accounts.secpar.win"] {
            assert!(!valid_origin(bad), "{bad}");
        }
    }
    #[test]
    fn a_ticket_saved_for_the_old_relay_is_used_on_ours() {
        assert_eq!(relay_now(&format!("{OLD_RELAY}/")), "wss://relay.secpar.win");
        assert_eq!(relay_now("wss://relay.example.com"), "wss://relay.example.com");
    }
    #[test]
    fn typed_addresses_become_origins() {
        assert_eq!(normalize("  "), Ok(None));
        assert_eq!(normalize(" Riverside "), Ok(Some("https://riverside.home.secpar.win".into())));
        assert_eq!(super::home_name("https://riverside.home.secpar.win"), Some("riverside"));
        assert_eq!(super::shown("https://riverside.home.secpar.win"), "riverside");
        for not in ["https://a.b.home.secpar.win", "http://riverside.home.secpar.win", "https://home.secpar.win", "https://secpar.home.secpar.win"] {
            assert_eq!(super::home_name(not), None, "{not}");
        }
        assert_eq!(normalize("accounts.secpar.win"), Ok(None));
        assert_eq!(normalize("Secpar.Example.com/"), Ok(Some("https://secpar.example.com".into())));
        assert_eq!(normalize("http://192.168.1.20:8787"), Ok(Some("http://192.168.1.20:8787".into())));
        assert!(normalize("http://example.com").is_err());
    }
}
