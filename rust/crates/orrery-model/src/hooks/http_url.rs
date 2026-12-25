//! Hooks (#1942, experimental flag `hooks`; docs/hooks.md "The `http` handler's contract"): where an
//! `http` hook may post. Checked when a configuration is validated or loaded and again by the
//! runner at every send.
//!
//! A hook's URL is allowed only when all of these hold:
//!
//! - it parses as a URL and names no user or password (a credential in a URL would end up wherever
//!   URLs are shown; a header that names a secret is the way to send one);
//! - its scheme is `https`, or `http` with a loopback host: `localhost`, an address in 127.0.0.0/8
//!   or `[::1]`, as the URL standard writes the host (so `127.1` is `127.0.0.1`). The runner also
//!   refuses a plain-`http` connection whose peer is not a loopback address;
//! - it matches an entry of `hooks.http.allowedUrls`. Nothing is allowed when the list is absent or
//!   empty.
//!
//! Matching an entry: the entry is `<scheme>://<authority><rest>`. The schemes must be equal. The
//! authority is matched against the URL's host and port as the URL standard writes them (lower
//! case, the default port left out), and `<rest>` (`/` when empty) against the URL's path and
//! query as the URL standard writes them (dot segments resolved, characters escaped); the fragment,
//! which is never sent, is not compared. In each part `*` stands for any run of characters,
//! including none, and every other character stands for itself; a part without `*` must be equal.
//! The two parts are matched separately, so a `*` in the authority can never reach into the path
//! and one in the path can never change the host.

use orrery_js::string;
use orrery_js::uri::Url;

use super::names;

names! {
    /// Why a URL may not be posted to, by fixed code.
    HookHttpUrlRefusal {
        Invalid = "invalid",
        Credentials = "credentials",
        Scheme = "scheme",
        NotAllowed = "not-allowed",
    }
}

/// The fixed text for a refusal; never the URL.
pub fn hook_http_url_message(refusal: HookHttpUrlRefusal) -> &'static str {
    match refusal {
        HookHttpUrlRefusal::Invalid => "the URL does not parse",
        HookHttpUrlRefusal::Credentials => {
            "a URL may not carry a user or password; send a credential in a header that names a secret"
        }
        HookHttpUrlRefusal::Scheme => {
            "the URL must be https, or http to a loopback host (localhost, 127.0.0.0/8, [::1])"
        }
        HookHttpUrlRefusal::NotAllowed => {
            "the URL matches no entry of hooks.http.allowedUrls (nothing is allowed by default)"
        }
    }
}

/// Whether `hostname` (as `URL.hostname` writes it) is a loopback host.
pub fn is_hook_loopback_host(hostname: &str) -> bool {
    if hostname == "localhost" || hostname == "[::1]" {
        return true;
    }
    let Some(rest) = hostname.strip_prefix("127.") else {
        return false;
    };
    let octets: Vec<&str> = rest.split('.').collect();
    octets.len() == 3
        && octets.iter().all(|octet| {
            (1..=3).contains(&octet.len())
                && octet.bytes().all(|byte| byte.is_ascii_digit())
                && octet.parse::<u16>().is_ok_and(|value| value <= 255)
        })
}

/// Whether `address` (a socket's peer address) is a loopback address.
pub fn is_hook_loopback_address(address: Option<&str>) -> bool {
    let Some(address) = address else { return false };
    if address == "::1" {
        return true;
    }
    let v4 = address.strip_prefix("::ffff:").unwrap_or(address);
    is_hook_loopback_host(v4) && v4 != "localhost"
}

/// `*` as any run of characters, everything else literal. Linear in the text for each star:
/// no regular expression, so no backtracking on a long pattern.
fn glob_matches(pattern: &str, text: &str) -> bool {
    let (pattern, text) = (pattern.as_bytes(), text.as_bytes());
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        match (pattern.get(p), star) {
            (Some(b'*'), _) => {
                star = Some((p, t));
                p += 1;
            }
            (Some(byte), _) if *byte == text[t] => {
                p += 1;
                t += 1;
            }
            (_, Some((at, mark))) => {
                p = at + 1;
                t = mark + 1;
                star = Some((at, t));
            }
            _ => return false,
        }
    }
    pattern[p..].iter().all(|byte| *byte == b'*')
}

/// An entry's scheme, authority and the rest.
fn entry_parts(entry: &str) -> Option<(&str, &str, &str)> {
    let scheme = if entry.starts_with("https://") {
        "https"
    } else if entry.starts_with("http://") {
        "http"
    } else {
        return None;
    };
    let after = &entry[scheme.len() + 3..];
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    Some((scheme, &after[..end], &after[end..]))
}

/// `url.host`: the host, and the port unless it is the scheme's own.
fn host(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// Whether `url` (parsed) matches one allow-list entry. An entry that does not parse matches nothing.
fn entry_matches(entry: &str, url: &Url) -> bool {
    let Some((scheme, raw_authority, raw_rest)) = entry_parts(entry) else {
        return false;
    };
    if scheme != url.scheme() {
        return false;
    }
    let mut authority = raw_authority.to_lowercase();
    if !authority.contains('*') {
        // Written the way the URL standard writes a host, so `HOST:443` equals `host`.
        match Url::parse(&format!("{scheme}://{raw_authority}/")) {
            Ok(parsed) => authority = host(&parsed),
            Err(_) => return false,
        }
    }
    if authority.is_empty() || authority.contains(|c| c == '@' || string::is_space(c)) {
        return false;
    }
    let rest = if raw_rest.is_empty() {
        "/"
    } else {
        raw_rest.split('#').next().unwrap_or_default()
    };
    let target = match url.query() {
        Some(query) if !query.is_empty() => format!("{}?{query}", url.path()),
        _ => url.path().to_owned(),
    };
    glob_matches(&authority, &host(url)) && glob_matches(rest, &target)
}

/// Why `url` may not be posted to under `allowed_urls`, or `None` when it may.
pub fn hook_http_url_refusal(url: &str, allowed_urls: Option<&[String]>) -> Option<HookHttpUrlRefusal> {
    let Ok(parsed) = Url::parse(url) else {
        return Some(HookHttpUrlRefusal::Invalid);
    };
    if !parsed.username().is_empty() || parsed.password().is_some_and(|password| !password.is_empty()) {
        return Some(HookHttpUrlRefusal::Credentials);
    }
    let loopback = parsed.host_str().is_some_and(is_hook_loopback_host);
    if parsed.scheme() != "https" && !(parsed.scheme() == "http" && loopback) {
        return Some(HookHttpUrlRefusal::Scheme);
    }
    if !allowed_urls
        .unwrap_or_default()
        .iter()
        .any(|entry| entry_matches(entry, &parsed))
    {
        return Some(HookHttpUrlRefusal::NotAllowed);
    }
    None
}
