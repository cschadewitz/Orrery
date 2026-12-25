//! What the dashboard's tests share.

use std::cell::RefCell;
use std::rc::Rc;

use bytes::Bytes;
use http::HeaderMap;
use http_body_util::BodyExt;
use orrery_base::{Clock, Json};
use orrery_core::features::{FeatureContext, OptIns};

use super::http::HttpResponse;
use super::options::{AssetSource, DashboardAsset, DashboardBindings, MainBinding};
use orrery_auth::transport::{DaemonSecurityError, IncomingRequest};

/// Run `check` with only the environment variables `env` names, and no opt-in.
pub fn with_env<T>(env: &[(&str, &str)], check: impl FnOnce(&FeatureContext<'_>) -> T) -> T {
    let read = |name: &str| {
        env.iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_owned())
    };
    check(&FeatureContext {
        env: Some(&read),
        opt_ins: Some(&OptIns::new()),
    })
}

pub const ON: &[(&str, &str)] = &[("ORRERY_EXPERIMENTAL", "daemon-dashboard")];

/// A daemon on loopback with no proxy in front of it.
pub fn loopback() -> DashboardBindings {
    DashboardBindings {
        main: MainBinding {
            host: "127.0.0.1".to_owned(),
            trusted_proxies: vec![],
        },
        tailnet_ingress: false,
    }
}

/// A bundle that records every path it is asked for.
#[derive(Default)]
pub struct Bundle {
    pub files: Vec<(&'static str, &'static str, &'static str)>,
    pub asked: RefCell<Vec<String>>,
}

impl Bundle {
    pub fn of(files: &[(&'static str, &'static str, &'static str)]) -> Rc<Self> {
        Rc::new(Bundle {
            files: files.to_vec(),
            asked: RefCell::default(),
        })
    }
}

impl AssetSource for Bundle {
    fn get(&self, path: &str) -> Option<DashboardAsset> {
        self.asked.borrow_mut().push(path.to_owned());
        let (_, text, content_type) = self.files.iter().find(|(name, ..)| *name == path)?;
        Some(DashboardAsset {
            bytes: Bytes::from_static(text.as_bytes()),
            content_type: (*content_type).into(),
            hash: orrery_sys::crypto::sha256_hex(text).into(),
        })
    }
}

pub fn request(method: &str, url: &str, headers: &[(&str, &str)]) -> IncomingRequest {
    IncomingRequest::new(method, url, headers.iter().copied(), Some("127.0.0.1".to_owned()))
}

/// `Date.now` under Vitest's fake timers: it moves with the paused runtime.
pub struct PausedClock {
    from: i64,
    since: tokio::time::Instant,
}

impl PausedClock {
    pub fn at(start: &str) -> Self {
        PausedClock {
            from: orrery_js::date::parse(start).expect("a time"),
            since: tokio::time::Instant::now(),
        }
    }
}

impl Clock for PausedClock {
    fn now(&self) -> i64 {
        self.from + i64::try_from(self.since.elapsed().as_millis()).unwrap()
    }
}

/// A response, read whole.
#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: String,
}

impl Reply {
    pub async fn read(response: HttpResponse) -> Self {
        let (head, body) = response.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        Reply {
            status: head.status.as_u16(),
            headers: head.headers,
            body: String::from_utf8(bytes.to_vec()).unwrap(),
        }
    }

    /// What stands for the daemon's ordinary 404: no route answered.
    pub fn not_found() -> Self {
        Reply {
            status: 404,
            headers: HeaderMap::new(),
            body: String::new(),
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(|value| value.to_str().unwrap())
    }

    pub fn cookies(&self) -> Vec<&str> {
        let set = self.headers.get_all("set-cookie").iter();
        set.map(|value| value.to_str().unwrap()).collect()
    }

    /// The first cookie set, as a browser sends it back.
    pub fn cookie(&self) -> Option<String> {
        self.cookies()
            .first()
            .and_then(|set| Some(set.split(';').next()?.to_owned()))
    }

    #[track_caller]
    pub fn json(&self) -> Json {
        orrery_js::json::parse(&self.body).expect("a JSON body")
    }

    /// The code of the error a refusal carries.
    pub fn code(&self) -> Option<String> {
        let body = orrery_js::json::parse(&self.body).ok()?;
        Some(body.get("error")?.get("code")?.as_str()?.to_owned())
    }

    /// The status, and the code of the error a refusal carries.
    pub fn refusal(&self) -> (u16, String) {
        (self.status, self.code().unwrap_or_default())
    }
}

/// The message of an error that must be a `DaemonSecurityError`.
#[track_caller]
pub fn security_refusal<T>(result: orrery_base::Result<T>) -> String {
    let Err(error) = result else { panic!("not refused") };
    let refusal = error.downcast_ref::<DaemonSecurityError>();
    refusal.unwrap_or_else(|| panic!("another error: {error:?}")).0.clone()
}
