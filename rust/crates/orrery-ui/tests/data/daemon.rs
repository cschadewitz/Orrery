//! A daemon that answers the agent-ui reads, and a client's calls to it.

use std::rc::Rc;

use orrery_auth::DaemonAuthOptions;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName, ResourceScope};
use orrery_auth::resources::ResourceResolver;
use orrery_auth::transport::TokenAuthOptions;
use orrery_base::{Json, json};
use orrery_js::json::parse;
use orrery_protocol::PROTOCOL_VERSION;
use orrery_schema::Schema;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_ui::view_service::UiViewServiceOptions;

use crate::client::{Socket, rpc};

/// A fixture of `packages/protocol/fixtures/agent-ui-v1`, as text.
pub fn fixture_text(file: &str) -> String {
    let root = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../packages/protocol/fixtures/agent-ui-v1"
    );
    std::fs::read_to_string(format!("{root}/{file}")).unwrap_or_else(|error| panic!("{file}: {error}"))
}

pub fn fixture(file: &str) -> Json {
    parse(&fixture_text(file)).unwrap()
}

/// `Schema.parse(value)`.
#[track_caller]
pub fn read(schema: &Schema, value: &Json) -> Json {
    match schema.safe_parse(value) {
        Ok(value) => value,
        Err(error) => panic!("{error:?}: {value:#}"),
    }
}

/// The code of an answer's error, or nothing.
pub fn code(answer: &Json) -> &str {
    answer["error"]["code"].as_str().unwrap_or("")
}

pub async fn preset(credentials: &CredentialStore, principal: &str, preset: PresetName) -> Issued {
    let options = IssueOptions {
        principal: principal.to_owned(),
        preset: Some(preset),
        ..IssueOptions::default()
    };
    credentials.issue(options).await.unwrap()
}

pub async fn issue(
    credentials: &CredentialStore,
    principal: &str,
    permissions: &[Permission],
    scope: ResourceScope,
) -> Issued {
    let options = IssueOptions {
        principal: principal.to_owned(),
        permissions: Some(permissions.to_vec()),
        scope: Some(scope),
        ..IssueOptions::default()
    };
    credentials.issue(options).await.unwrap()
}

/// What a daemon is started with.
pub struct Serving {
    pub sources: MethodSources,
    pub credentials: Rc<CredentialStore>,
    pub ownership: OwnershipStore,
    pub resolver: Rc<dyn ResourceResolver>,
    pub audit: Rc<MemoryAuditSink>,
    /// The views it keeps, if it keeps any.
    pub views: Option<UiViewServiceOptions>,
}

pub struct Daemon {
    pub handle: DaemonHandle,
}

impl Daemon {
    pub async fn start(serving: Serving) -> Daemon {
        let auth = DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(serving.audit),
            ..TokenAuthOptions::new(serving.credentials, serving.ownership, serving.resolver)
        });
        let mut options = DaemonOptions::new(serving.sources, auth);
        options.ui_views = serving.views;
        Daemon {
            handle: start_daemon(options).await.unwrap(),
        }
    }

    pub async fn close(&self) {
        self.handle.close().await.unwrap();
    }

    /// One call over HTTP: the envelope it answers.
    pub async fn call(&self, token: &str, method: &str, params: Json) -> Json {
        rpc(&self.handle, Some(token), method, &params).await
    }

    /// One request over the socket transport.
    pub async fn over_socket(&self, token: &str, method: &str, params: Json) -> Json {
        Socket::connect(&self.handle, token).await.request(method, params).await
    }

    /// What `hello` lists for a credential.
    pub async fn methods_of(&self, token: &str) -> Vec<String> {
        let params = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
        let hello = self.call(token, "hello", params).await;
        let methods = hello["result"]["methods"].as_array().unwrap();
        methods.iter().map(|name| name.as_str().unwrap().to_owned()).collect()
    }
}
