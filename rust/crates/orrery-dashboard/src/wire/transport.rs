//! packages/daemon/src/auth/transport.ts, the part this crate reads.

use http::HeaderMap;
use orrery_base::OrreryError;
use orrery_js::regexp;

#[derive(Clone, Debug)]
pub struct DaemonSecurityError(pub String);

impl std::fmt::Display for DaemonSecurityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for DaemonSecurityError {}

pub fn daemon_security_error(message: impl Into<String>) -> OrreryError {
    OrreryError::foreign(DaemonSecurityError(message.into()))
}

pub fn is_loopback_address(address: Option<&str>) -> bool {
    let Some(address) = address.filter(|address| !address.is_empty()) else {
        return false;
    };
    let bare = regexp!(r"^\[|\]$", "g").replace(address, "");
    let bare = regexp!(r"^::ffff:", "i").replace(&bare, "");
    bare == "::1" || bare == "localhost" || regexp!(r"^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$").test(&bare)
}

/// The request head as the gate reads it.
#[derive(Clone, Debug, Default)]
pub struct IncomingRequest {
    pub method: String,
    pub url: String,
    pub headers: HeaderMap,
    pub remote_address: Option<String>,
}

impl IncomingRequest {
    /// `req.headers[name]`, repeats joined as Node joins them.
    pub fn header(&self, name: &str) -> Option<String> {
        let values: Vec<String> = self
            .headers
            .get_all(name)
            .iter()
            .map(|value| value.as_bytes().iter().copied().map(char::from).collect())
            .collect();
        let separator = if name == "cookie" { "; " } else { ", " };
        (!values.is_empty()).then(|| values.join(separator))
    }

    pub fn path(&self) -> &str {
        self.url.split('?').next().unwrap_or_default()
    }
}
