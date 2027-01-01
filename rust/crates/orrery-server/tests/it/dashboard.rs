//! The daemon dashboard on a running daemon: its page, its browser sessions and its reads over real
//! sockets. The rules behind them are tested without one in orrery-dashboard.

mod ask;
mod canaries;
mod deployed;
mod files;
mod fleet;
mod fleet_browser;
mod fleet_fixture;
mod lan;
mod pages;
mod reads;
mod reads_fixture;
mod restricted;
mod rows;
mod serving;
mod sessions;
mod signin;
mod watch;

use std::rc::Rc;

use http::Method;
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_base::{Json, json};
use orrery_dashboard::dashboard::options::{
    AssetSource, DashboardAsset, DashboardListener, DashboardOptions, GivenSessionLimits,
};
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_server::DaemonHandle;

use crate::harness::{Harness, harness_with};
use crate::support::{Answered, fetch};

pub const WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";
pub const SESSION: &str = "/dashboard/api/session";
pub const RPC: &str = "/dashboard/api/rpc";
pub const SHELL: &str = "<!doctype html><title>Orrery</title>";

/// The `daemon-dashboard` flag on, until the guard is dropped.
pub fn flag_on() -> OnlyFeatures {
    only_features(&["daemon-dashboard"])
}

/// A web bundle of one page and one script.
pub struct Bundle;

impl AssetSource for Bundle {
    fn get(&self, path: &str) -> Option<DashboardAsset> {
        let (text, content_type, hash) = match path {
            "index.html" => (SHELL, "text/html; charset=utf-8", "cd34"),
            "assets/app.3f9c2d1a.js" => ("1+1", "text/javascript; charset=utf-8", "ab12"),
            _ => return None,
        };
        Some(DashboardAsset {
            bytes: text.into(),
            content_type: content_type.into(),
            hash: hash.into(),
        })
    }
}

pub fn dashboard_on(listeners: &[DashboardListener]) -> DashboardOptions {
    DashboardOptions {
        assets: Rc::new(Bundle),
        listeners: listeners.to_vec(),
        sessions: GivenSessionLimits::default(),
        ingress_origin: None,
        lan: None,
    }
}

/// The harness's daemon with an identity and the dashboard on its main listener.
pub async fn with_dashboard() -> Harness {
    harness_with(|_, options| {
        options.sources.identity = Some(create_daemon_identity(WORKSPACE));
        options.dashboard = Some(dashboard_on(&[DashboardListener::Main]));
    })
    .await
}

/// A page of the main listener's own origin, signed in or not.
pub struct Browser {
    daemon: Rc<DaemonHandle>,
    pub cookie: Option<String>,
}

impl Browser {
    pub fn new(daemon: &Rc<DaemonHandle>) -> Self {
        Browser {
            daemon: daemon.clone(),
            cookie: None,
        }
    }

    pub async fn signed_in(daemon: &Rc<DaemonHandle>, token: &str) -> Self {
        let mut browser = Browser::new(daemon);
        let credential = orrery_js::json::stringify(&json!({ "credential": token }));
        let answered = browser.send(Method::POST, SESSION, &credential).await;
        assert_eq!(answered.status, 200, "{:?}", answered.body);
        let set = answered.headers["set-cookie"].to_str().unwrap();
        browser.cookie = set.split(';').next().map(str::to_owned);
        browser
    }

    pub async fn send(&self, method: Method, path: &str, body: &str) -> Answered {
        let mut headers = vec![
            ("origin", self.daemon.url.as_str()),
            ("x-orrery-dashboard", "1"),
            ("content-type", "application/json"),
            ("sec-fetch-site", "same-origin"),
        ];
        headers.extend(self.cookie.as_deref().map(|cookie| ("cookie", cookie)));
        fetch(&self.daemon, method, path, &headers, body).await
    }

    /// One call through the page's own route, and its envelope.
    pub async fn rpc(&self, method: &str, params: Json) -> Json {
        let body = orrery_js::json::stringify(&crate::support::request(9, method, params));
        self.send(Method::POST, RPC, &body).await.json()
    }
}
