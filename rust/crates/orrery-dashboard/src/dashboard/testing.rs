//! What the dashboard's tests share.

use std::cell::RefCell;
use std::rc::Rc;

use bytes::Bytes;
use http::HeaderMap;
use http_body_util::BodyExt;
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

/// A response, read whole.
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

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(|value| value.to_str().unwrap())
    }
}

/// The message of an error that must be a `DaemonSecurityError`.
#[track_caller]
pub fn security_refusal<T>(result: orrery_base::Result<T>) -> String {
    let Err(error) = result else { panic!("not refused") };
    let refusal = error.downcast_ref::<DaemonSecurityError>();
    refusal.unwrap_or_else(|| panic!("another error: {error:?}")).0.clone()
}
