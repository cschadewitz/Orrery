//! Which proxy a request goes through. Node's `fetch` takes the environment's proxies only when
//! `NODE_USE_ENV_PROXY=1` or `--use-env-proxy` tells it to, and then as undici's `EnvHttpProxyAgent` does.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use http::{HeaderValue, Uri};
use orrery_js::{string, uri};
use url::Url;

use crate::node_options::{Env, switched_on};

/// Where a connection is made instead of at the host itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Proxy {
    /// It is asked for a tunnel (`CONNECT`), for `http:` as well as `https:`.
    Tunnel {
        at: Uri,
        authorization: Option<HeaderValue>,
    },
    Socks {
        at: Uri,
        login: Option<(String, String)>,
    },
    /// The variable names no proxy that `fetch` can use. Node does not even start then. Here every
    /// request it is for fails: going past a proxy that was asked for would be worse.
    Unusable,
}

impl Proxy {
    fn parse(named: &str) -> Self {
        Self::read(named).unwrap_or(Proxy::Unusable)
    }

    fn read(named: &str) -> Option<Self> {
        let url = Url::parse(named).ok()?;
        let (user, password) = (uri::decode_component(url.username())?, url.password().unwrap_or(""));
        let password = uri::decode_component(password)?;
        // One without the other is no login to undici.
        let login = (!user.is_empty() && !password.is_empty()).then_some((user, password));
        let host = url.host_str().filter(|host| !host.is_empty())?;
        let at = |scheme: &str, port: u16| format!("{scheme}://{host}:{port}").parse().ok();
        match url.scheme() {
            "http" | "https" if url.path() == "/" && url.query().is_none() && url.fragment().is_none() => {
                let authorization = login.map(|(user, password)| {
                    let mut value =
                        HeaderValue::try_from(format!("Basic {}", BASE64.encode(format!("{user}:{password}"))));
                    if let Ok(value) = &mut value {
                        value.set_sensitive(true);
                    }
                    value
                });
                Some(Proxy::Tunnel {
                    at: at(url.scheme(), url.port_or_known_default()?)?,
                    authorization: authorization.transpose().ok()?,
                })
            }
            "socks5" | "socks" => Some(Proxy::Socks {
                at: at("http", url.port().unwrap_or(1080))?,
                login,
            }),
            _ => None,
        }
    }
}

/// An entry of `NO_PROXY`.
#[derive(Debug)]
struct Excepted {
    host: String,
    /// 0 for every port.
    port: u64,
}

impl Excepted {
    fn parse(entry: &str) -> Self {
        let digits = |port: &str| !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit());
        let (host, port) = match entry.rsplit_once(':') {
            Some((host, port)) if !host.is_empty() && digits(port) => (host, port.parse().unwrap_or(u64::MAX)),
            _ => (entry, 0),
        };
        let host = host.strip_prefix("*.").or(host.strip_prefix('.')).unwrap_or(host);
        Excepted {
            host: host.to_lowercase(),
            port,
        }
    }

    /// The host itself and those below it.
    fn covers(&self, host: &str, port: u16) -> bool {
        (self.port == 0 || self.port == u64::from(port))
            && host
                .strip_suffix(&self.host)
                .is_some_and(|below| below.is_empty() || below.ends_with('.'))
    }
}

/// The proxies of one client, and the hosts that are reached without one.
#[derive(Debug, Default)]
pub struct Proxies {
    http: Option<Proxy>,
    https: Option<Proxy>,
    none: bool,
    excepted: Vec<Excepted>,
}

impl Proxies {
    /// As the environment asks for them.
    pub fn asked(env: impl Env) -> Self {
        if !switched_on(&env, "use-env-proxy", Some("NODE_USE_ENV_PROXY")) {
            return Self::default();
        }
        // An empty variable in small letters hides the one in capitals.
        let named = |name: &str| env(name).or_else(|| env(&name.to_ascii_uppercase()));
        let proxy = |name: &str| {
            named(name)
                .filter(|named| !named.is_empty())
                .map(|named| Proxy::parse(&named))
        };
        let http = proxy("http_proxy");
        let excepted = named("no_proxy").unwrap_or_default();
        Proxies {
            https: proxy("https_proxy").or_else(|| http.clone()),
            http,
            none: excepted == "*",
            excepted: excepted
                .split(|char| char == ',' || string::is_space(char))
                .filter(|entry| !entry.is_empty())
                .map(Excepted::parse)
                .collect(),
        }
    }

    /// The proxy for a request to `to`.
    pub fn of(&self, to: &Uri) -> Option<&Proxy> {
        let secure = to.scheme() == Some(&http::uri::Scheme::HTTPS);
        let proxy = if secure { &self.https } else { &self.http };
        let host = to.host().unwrap_or_default();
        let port = to.port_u16().unwrap_or(if secure { 443 } else { 80 });
        let direct = self.none || self.excepted.iter().any(|entry| entry.covers(host, port));
        proxy.as_ref().filter(|_| !direct)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn asked(variables: &[(&str, &str)]) -> Proxies {
        Proxies::asked(|name| {
            let found = variables.iter().find(|(variable, _)| *variable == name);
            found.map(|(_, value)| (*value).to_owned())
        })
    }

    fn to(proxies: &Proxies, url: &str) -> Option<String> {
        proxies.of(&url.parse().unwrap()).map(|proxy| match proxy {
            Proxy::Tunnel { at, authorization } => {
                let login = authorization.as_ref().map(|value| value.to_str().unwrap());
                format!("{at}{}", login.map(|login| format!(" {login}")).unwrap_or_default())
            }
            Proxy::Socks { at, login } => format!("socks {at} {login:?}"),
            Proxy::Unusable => "unusable".to_owned(),
        })
    }

    /// What Node 24.21 did with each environment, `None` for a request past every proxy.
    #[test]
    fn takes_the_proxies_that_node_takes() {
        const ON: (&str, &str) = ("NODE_USE_ENV_PROXY", "1");
        let both = |variables: &[(&str, &str)]| {
            let proxies = asked(variables);
            let shown = |url| to(&proxies, url).unwrap_or_default();
            [shown("http://a.test/"), shown("https://a.test/")]
        };
        for (variables, [http, https]) in [
            (
                &[("HTTP_PROXY", "http://p:1"), ("HTTPS_PROXY", "http://q:2")][..],
                ["", ""],
            ),
            (
                &[("NODE_USE_ENV_PROXY", "true"), ("HTTP_PROXY", "http://p:1")],
                ["", ""],
            ),
            (
                &[ON, ("NODE_OPTIONS", "--no-use-env-proxy"), ("HTTP_PROXY", "http://p:1")],
                ["", ""],
            ),
            (&[ON, ("ALL_PROXY", "http://p:1")], ["", ""]),
            (
                &[
                    ("NODE_OPTIONS", "--no-warnings --use-env-proxy"),
                    ("HTTP_PROXY", "http://p:1"),
                ],
                ["http://p:1/", "http://p:1/"],
            ),
            (
                &[ON, ("HTTP_PROXY", "http://p:1"), ("HTTPS_PROXY", "https://q")],
                ["http://p:1/", "https://q:443/"],
            ),
            (&[ON, ("HTTPS_PROXY", "http://q")], ["", "http://q:80/"]),
            (
                &[
                    ON,
                    ("http_proxy", ""),
                    ("HTTP_PROXY", "http://p:1"),
                    ("HTTPS_PROXY", "http://q:2"),
                ],
                ["", "http://q:2/"],
            ),
            (
                &[ON, ("http_proxy", "http://small:1"), ("HTTP_PROXY", "http://p:1")],
                ["http://small:1/", "http://small:1/"],
            ),
            (
                &[ON, ("HTTPS_PROXY", "http://us%40er:p%3Aw@q:2")],
                ["", "http://q:2/ Basic dXNAZXI6cDp3"],
            ),
            (&[ON, ("HTTPS_PROXY", "http://user@q:2")], ["", "http://q:2/"]),
            (&[ON, ("HTTPS_PROXY", "socks5://q")], ["", "socks http://q:1080/ None"]),
            (
                &[ON, ("HTTPS_PROXY", "socks://u:p@127.0.0.1:9")],
                ["", "socks http://127.0.0.1:9/ Some((\"u\", \"p\"))"],
            ),
            (&[ON, ("HTTPS_PROXY", "http://[::1]:9")], ["", "http://[::1]:9/"]),
        ] {
            assert_eq!(both(variables), [http, https], "{variables:?}");
        }
        // Node does not start with these.
        for named in [
            "http://us%er:p@q:2",
            "127.0.0.1:3128",
            "localhost:3128",
            "ftp://q",
            "http://q/path",
            "http://q?x",
            "socks5h://q",
        ] {
            assert_eq!(both(&[ON, ("HTTPS_PROXY", named)]), ["", "unusable"], "{named}");
        }
    }

    /// Node 24.21's answers: P where it asked the proxy, d where it went to the host.
    #[test]
    fn leaves_out_the_hosts_that_node_leaves_out() {
        let hosts = [
            "http://api.example.test/",
            "https://api.example.test/",
            "http://example.test:8080/",
            "http://notexample.test/",
            "http://[fe80::1]/",
            "http://example.test./",
        ];
        for (excepted, expected) in [
            ("", "PPPPPP"),
            (",", "PPPPPP"),
            ("*", "dddddd"),
            (" * ", "PPPPPP"),
            ("*,x", "PPPPPP"),
            ("example.test", "dddPPP"),
            (".example.test", "dddPPP"),
            ("*.example.test", "dddPPP"),
            ("**.example.test", "PPPPPP"),
            ("EXAMPLE.TEST", "dddPPP"),
            ("foo,example.test", "dddPPP"),
            ("foo\texample.test", "dddPPP"),
            (" foo , api.example.test ", "ddPPPP"),
            ("ample.test", "PPPPPP"),
            ("example.test:80", "dPPPPP"),
            ("example.test:443", "PdPPPP"),
            ("example.test:8080", "PPdPPP"),
            ("example.test:0", "dddPPP"),
            ("example.test:", "PPPPPP"),
            ("[fe80::1]", "PPPPdP"),
            ("fe80::1", "PPPPPP"),
            ("[fe80::1]:80", "PPPPdP"),
            ("[fe80::1]:81", "PPPPPP"),
            (".", "PPPPPd"),
            ("api.*", "PPPPPP"),
            ("example.test.", "PPPPPd"),
        ] {
            let proxies = asked(&[
                ("NODE_USE_ENV_PROXY", "1"),
                ("HTTP_PROXY", "http://p:1"),
                ("NO_PROXY", excepted),
            ]);
            let went = |host: &&str| if to(&proxies, host).is_some() { 'P' } else { 'd' };
            assert_eq!(hosts.iter().map(went).collect::<String>(), expected, "{excepted:?}");
        }
    }
}
