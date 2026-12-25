//! A daemon that answers the agent-ui reads, and a client's calls to it.
//!
//! `start_daemon` does not mount them itself yet, so the harness does what server.ts does: with the
//! flag on, the catalog's methods, and where it keeps views, theirs and the data query's, with
//! `hello` listing all of it. Everything a caller meets is the daemon's own: its transports, its
//! credentials and its guard.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::errors::{auth_invalid, auth_required};
use orrery_auth::guard::CurrentPrincipal;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName, ResourceScope};
use orrery_auth::resources::ResourceResolver;
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{Authorizer, AuthorizerOptions, DaemonAuthOptions, Method, MethodContext, MethodTable};
use orrery_base::{Clock, Json, json};
use orrery_js::json::{parse, to_value};
use orrery_model::features::feature_enabled;
use orrery_protocol::PROTOCOL_VERSION;
use orrery_schema::Schema;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, methods_for, start_daemon};
use orrery_ui::catalog_methods::ui_catalog_methods;
use orrery_ui::data::{UiDataAccess, UiDataAccessOptions, UiDataMethodsOptions, ui_data_methods};
use orrery_ui::view_methods::ui_view_methods;
use orrery_ui::view_service::UiViewService;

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
pub struct Serving<'a> {
    /// Its sources, made twice: for its table and for the daemon.
    pub sources: &'a dyn Fn() -> MethodSources,
    /// Methods it answers beside those of its sources.
    pub more: MethodTable,
    pub credentials: Rc<CredentialStore>,
    pub ownership: OwnershipStore,
    pub resolver: Rc<dyn ResourceResolver>,
    pub audit: Rc<MemoryAuditSink>,
    /// The views it keeps, if it keeps any.
    pub views: Option<UiViewService>,
    pub clock: Rc<dyn Clock>,
}

pub struct Daemon {
    pub handle: DaemonHandle,
    views: Option<UiViewService>,
    /// What a view's data is read through. The method that reads through it holds it weakly.
    _guarded: Rc<MethodTable>,
}

/// The principal behind a credential as it stands now.
fn current(credentials: &Rc<CredentialStore>) -> CurrentPrincipal {
    let credentials = credentials.clone();
    Rc::new(move |principal| {
        let id = principal.credential_id.as_deref().ok_or_else(auth_required)?;
        credentials.current(id).map_err(|_| auth_invalid())
    })
}

/// `hello`, listing every method of the table it is in.
fn hello_of(table: &MethodTable) -> Method {
    let hello = table["hello"].clone();
    let methods = to_value(&table.keys().collect::<Vec<_>>());
    Method::json(&hello.params.clone(), move |params, ctx| {
        let (answer, methods) = ((hello.handle)(params, ctx), methods.clone());
        async move {
            let mut answer = answer.await?;
            answer["methods"] = methods;
            Ok(answer)
        }
    })
}

impl Daemon {
    pub async fn start(serving: Serving<'_>) -> Daemon {
        let mut table = methods_for(&Rc::new((serving.sources)()));
        table.extend(serving.more);
        let guarded = Rc::<RefCell<Weak<MethodTable>>>::default();
        let authorizer = Authorizer::new(AuthorizerOptions {
            current_principal: Some(current(&serving.credentials)),
            audit: Some(serving.audit.clone()),
            ..AuthorizerOptions::new(serving.resolver.clone(), serving.ownership.clone())
        });
        if feature_enabled("agent-ui") {
            table.extend(ui_catalog_methods(serving.clock.clone()));
            if let Some(views) = &serving.views {
                table.extend(ui_view_methods(views));
                let access = UiDataAccess::new(UiDataAccessOptions {
                    base: MethodContext::default(),
                    methods: Rc::new({
                        let guarded = guarded.clone();
                        move || guarded.borrow().upgrade()
                    }),
                    authorizer: authorizer.clone(),
                    current: current(&serving.credentials),
                });
                table.extend(ui_data_methods(UiDataMethodsOptions {
                    now: serving.clock,
                    ..UiDataMethodsOptions::new(Rc::new(views.clone()), access)
                }));
            }
        }
        let hello = hello_of(&table);
        table.insert("hello".to_owned(), hello);
        let whole = Rc::new(authorizer.guard(&table));
        *guarded.borrow_mut() = Rc::downgrade(&whole);

        let auth = DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(serving.audit),
            ..TokenAuthOptions::new(serving.credentials, serving.ownership, serving.resolver)
        });
        let mut options = DaemonOptions::new((serving.sources)(), auth);
        options.methods = Some(table);
        let handle = start_daemon(options).await.unwrap();
        if let Some(views) = &serving.views {
            views.start();
        }
        Daemon {
            handle,
            views: serving.views,
            _guarded: whole,
        }
    }

    pub async fn close(&self) {
        self.handle.close().await.unwrap();
        if let Some(views) = &self.views {
            views.close().await;
        }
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
