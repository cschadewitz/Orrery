//! A daemon that keeps views, and what the tests ask it.
//!
//! `start_daemon` does not mount the views itself yet, so the harness does what server.ts does with
//! the flag on: the view service, its methods, the catalog's and the data query's in the table, and
//! `hello` listing all of it. Everything a caller meets is the daemon's own: its transports, its
//! credentials and its guard.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::errors::{auth_invalid, auth_required, code_of};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName, Principal, PrincipalKind, unrestricted};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{
    Authorizer, AuthorizerOptions, DaemonAuthOptions, Method, MethodContext, MethodTable, RequestMeta,
    SubscriptionSource, bind_principal,
};
use orrery_base::{Clock, Json, JsonObject, Result, Subscription as Attached, json, system_clock};
use orrery_js::date;
use orrery_js::json::{from_value, parse, to_value};
use orrery_model::OrreryEvent;
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_protocol::agent_ui_example::UI_EXAMPLE_SPEC;
use orrery_protocol::envelope::NotificationMessage;
use orrery_protocol::generated::agent_ui::*;
use orrery_protocol::subscriptions::SubscribeParams;
use orrery_protocol::{DaemonCapability, PROTOCOL_VERSION, UI_CHANGED, UiBinding};
use orrery_schema::Schema;
use orrery_server::subscriptions::{Subscription, SubscriptionOptions};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, methods_for, start_daemon};
use orrery_store::{InMemoryUiViewJournal, JsonlUiViewJournal, UiViewJournal, UiViewJournalOptions};
use orrery_ui::caller::{UiAuthority, UiCaller, ui_caller};
use orrery_ui::catalog_methods::ui_catalog_methods;
use orrery_ui::data::{
    UiBindingsQuery, UiDataAccess, UiDataAccessOptions, UiDataMethodsOptions, resolve_ui_bindings, ui_data_methods,
};
use orrery_ui::feedback::ui_feedback_methods;
use orrery_ui::view_methods::ui_view_methods;
use orrery_ui::view_service::{UiViewService, UiViewServiceOptions};
use tokio::sync::mpsc::unbounded_channel;

use crate::client::{Socket, rpc};

/// A view that never existed.
pub const NEVER_VIEW: &str = "view_01HZZZZZZZZZZZZZZZZZZZZZZZ";

/// Run a test with the `agent-ui` flag on. It decides what an owner credential is issued with.
pub fn with_the_flag(test: impl Future<Output = ()>) {
    let _on: OnlyFeatures = only_features(&["agent-ui"]);
    orrery_testkit::local(test);
}

pub fn example() -> Json {
    parse(UI_EXAMPLE_SPEC).unwrap()
}

/// `{ ...spec, ...more }`.
pub fn with(spec: &Json, more: Json) -> Json {
    let mut spec = spec.clone();
    if let (Json::Object(spec), Json::Object(more)) = (&mut spec, more) {
        spec.extend(more);
    }
    spec
}

/// The example with another title: a different spec with the same components, so a different digest.
pub fn titled(title: &str) -> Json {
    with(&example(), json!({ "title": title }))
}

/// A spec with one component, `root`, and none of the example's.
pub fn note() -> Json {
    json!({
        "spec": { "major": 1, "minor": 0 },
        "title": "A note",
        "data": {},
        "root": { "id": "root", "kind": "note", "text": "Hi." },
    })
}

/// The public id of the credential a token names: what the daemon records an author with.
pub fn credential_of(token: &str) -> &str {
    token.split('.').nth(1).unwrap()
}

/// A verified caller as the method handlers build one: the person.
pub fn as_person(principal_id: &str) -> UiCaller {
    caller(principal_id, UiAuthority::Owner)
}

/// Someone who may only propose.
pub fn as_proposer(principal_id: &str) -> UiCaller {
    caller(principal_id, UiAuthority::Proposer)
}

fn caller(principal_id: &str, authority: UiAuthority) -> UiCaller {
    UiCaller {
        actor: orrery_model::MutationActor {
            principal_id: principal_id.to_owned(),
            credential_id: None,
            via: None,
        },
        authority,
        via: None,
    }
}

/// A credential's principal, over the whole workspace.
pub fn principal(id: &str, credential_id: &str, permissions: &[Permission]) -> Principal {
    Principal {
        id: id.to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some(credential_id.to_owned()),
        permissions: permissions.iter().copied().collect(),
        scope: unrestricted(),
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

/// The caller of an invocation the guard bound to `who`.
pub fn bound_caller(who: Principal, meta: RequestMeta) -> UiCaller {
    ui_caller(&bind_principal(&MethodContext::default(), who, meta)).unwrap()
}

/// The `data` of a spec.
pub fn bindings(data: Json) -> IndexMap<String, UiBinding> {
    from_value(data).unwrap()
}

/// `Date.parse(text)`, of a time that is one.
pub fn instant(text: &str) -> i64 {
    date::parse(text).unwrap()
}

/// `Schema.parse(value)`.
#[track_caller]
pub fn read(schema: &Schema, value: &Json) -> Json {
    match schema.safe_parse(value) {
        Ok(value) => value,
        Err(error) => panic!("{error:?}: {value:#}"),
    }
}

/// The params as a method hands them to the service.
#[track_caller]
pub fn params<T: serde::de::DeserializeOwned>(schema: &Schema, value: Json) -> T {
    schema.read(&value).unwrap()
}

pub fn strings(value: &Json) -> Vec<&str> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_str().unwrap())
        .collect()
}

/// One field of each item of a list.
pub fn each<'a>(list: &'a Json, field: &str) -> Vec<&'a Json> {
    list.as_array().unwrap().iter().map(|item| &item[field]).collect()
}

pub fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

pub fn ids(views: &Json) -> Vec<String> {
    each(views, "id")
        .iter()
        .map(|id| id.as_str().unwrap().to_owned())
        .collect()
}

/// The error of a refused answer, with its reason checked.
#[track_caller]
pub fn refused(answer: &Json, reason: &str) -> Json {
    assert_eq!(answer["ok"], json!(false), "{answer:#}");
    assert_eq!(answer["error"]["code"], "UI_VIEW_INVALID", "{answer:#}");
    assert_eq!(answer["error"]["details"]["reason"], reason, "{answer:#}");
    answer["error"].clone()
}

/// The code of an answer's error, or nothing.
pub fn code(answer: &Json) -> &str {
    answer["error"]["code"].as_str().unwrap_or("")
}

/// `rejects.toMatchObject({ code, details })`.
#[track_caller]
pub fn rejects<T>(result: Result<T>, code: &str, details: Json) {
    let Err(error) = result else {
        panic!("expected {code}, and it succeeded")
    };
    assert_eq!(code_of(&error), code, "{error}");
    orrery_testkit::assert_includes(&error.details().cloned().map_or(json!({}), Json::Object), details);
}

/// Nothing to find: the daemon under test serves no store.
pub struct NoResources;

#[async_trait(?Send)]
impl ResourceResolver for NoResources {
    async fn run(&self, _run_id: &str) -> Result<Option<RunFacts>> {
        Ok(None)
    }
    async fn input_run(&self, _request_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _artifact_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _work_item_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _workflow_id: &str) -> bool {
        false
    }
}

/// An engine that never says anything.
struct Quiet;

#[async_trait(?Send)]
impl SubscriptionSource for Quiet {
    fn subscribe(&self, _listener: Rc<dyn Fn(&OrreryEvent)>, _run_id: Option<&str>) -> Attached {
        Attached::none()
    }
    async fn events_range(&self, _run_id: &str, _after: Option<i64>, _limit: Option<i64>) -> Result<Vec<OrreryEvent>> {
        Ok(Vec::new())
    }
}

/// What a daemon serves besides the views it keeps.
pub struct Served {
    /// Made twice: for its table and for the daemon.
    pub sources: Rc<dyn Fn() -> MethodSources>,
    /// Methods it answers beside those of its sources.
    pub more: MethodTable,
    pub resolver: Rc<dyn ResourceResolver>,
    pub ownership: OwnershipStore,
}

impl Served {
    /// These methods, and no store to find anything in.
    pub fn only(more: MethodTable) -> Served {
        Served {
            sources: Rc::new(|| {
                let mut sources = MethodSources::new("test", vec![DaemonCapability::RunsRead]);
                sources.source = Some(Rc::new(Quiet));
                sources
            }),
            more,
            resolver: Rc::new(NoResources),
            ownership: OwnershipStore::in_memory(),
        }
    }
}

impl Default for Served {
    fn default() -> Self {
        Served::only(MethodTable::new())
    }
}

/// What a daemon that keeps views is started with.
pub struct Serving {
    pub journal: Rc<dyn UiViewJournal>,
    pub read_only: bool,
    pub clock: Rc<dyn Clock>,
    pub credentials: Rc<CredentialStore>,
    pub served: Served,
}

/// A serving daemon that keeps views.
pub struct Daemon {
    pub handle: DaemonHandle,
    pub audit: Rc<MemoryAuditSink>,
    pub credentials: Rc<CredentialStore>,
    pub journal: Rc<dyn UiViewJournal>,
    clock: Rc<dyn Clock>,
    views: UiViewService,
    authorizer: Rc<Authorizer>,
    /// What a view's data is read through.
    guarded: Rc<MethodTable>,
}

/// The principal behind a credential as it stands now.
fn current(credentials: &Rc<CredentialStore>) -> orrery_auth::guard::CurrentPrincipal {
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
    pub async fn start(serving: Serving) -> Daemon {
        let Serving {
            journal,
            read_only,
            clock,
            credentials,
            served,
        } = serving;
        let audit = Rc::<MemoryAuditSink>::default();
        let views = UiViewService::new(UiViewServiceOptions {
            read_only,
            clock: clock.clone(),
            ..UiViewServiceOptions::new(journal.clone())
        });
        let (ownership, resolver) = (served.ownership, served.resolver);
        let auth = DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(audit.clone()),
            ..TokenAuthOptions::new(credentials.clone(), ownership.clone(), resolver.clone())
        });
        let authorizer = Authorizer::new(AuthorizerOptions {
            current_principal: Some(current(&credentials)),
            audit: Some(audit.clone()),
            ..AuthorizerOptions::new(resolver, ownership)
        });

        let mut table = methods_for(&Rc::new((served.sources)()));
        table.extend(served.more);
        table.extend(ui_catalog_methods(clock.clone()));
        table.extend(ui_view_methods(&views));
        table.extend(ui_feedback_methods(&views));
        // The data query calls the guarded table, which holds it.
        let guarded = Rc::<RefCell<std::rc::Weak<MethodTable>>>::default();
        let access = UiDataAccess::new(UiDataAccessOptions {
            base: MethodContext::default(),
            methods: Rc::new({
                let guarded = guarded.clone();
                move || guarded.borrow().upgrade()
            }),
            authorizer: authorizer.clone(),
            current: current(&credentials),
        });
        table.extend(ui_data_methods(UiDataMethodsOptions {
            now: clock.clone(),
            ..UiDataMethodsOptions::new(Rc::new(views.clone()), access)
        }));
        let hello = hello_of(&table);
        table.insert("hello".to_owned(), hello);
        let whole = Rc::new(authorizer.guard(&table));
        *guarded.borrow_mut() = Rc::downgrade(&whole);

        let mut options = DaemonOptions::new((served.sources)(), auth);
        options.methods = Some(table);
        let handle = start_daemon(options).await.unwrap();
        views.start();
        Daemon {
            handle,
            audit,
            credentials,
            journal,
            clock,
            views,
            authorizer,
            guarded: whole,
        }
    }

    /// The bindings of `data` through the resolvers as the credential `token`, and every call they made
    /// of a method, with its params.
    pub async fn read_bindings(&self, token: &str, data: &Json) -> (Json, Vec<(String, Json)>) {
        let who = self.credentials.current(credential_of(token)).unwrap();
        let calls = Rc::<RefCell<Vec<(String, Json)>>>::default();
        let invoke = {
            let (guarded, who, calls) = (self.guarded.clone(), who.clone(), calls.clone());
            Rc::new(move |name: &str, params: JsonObject| {
                let params = Json::Object(params);
                calls.borrow_mut().push((name.to_owned(), params.clone()));
                let method = guarded[name].clone();
                let meta = RequestMeta::of(AuditTransport::Socket);
                let ctx = bind_principal(&MethodContext::default(), who.clone(), meta);
                Box::pin(async move { (method.handle)(method.params.parse(&params)?, ctx).await }) as _
            })
        };
        let resolved = resolve_ui_bindings(UiBindingsQuery {
            data: &bindings(data.clone()),
            bindings: None,
            invoke,
            permitted: &|method| Ok(!self.authorizer.permitted_methods(&who, [method]).is_empty()),
            now: self.clock.now(),
            recheck: None,
            report: None,
        })
        .await
        .unwrap();
        (to_value(&resolved), calls.take())
    }

    pub async fn close(&self) {
        self.handle.close().await.unwrap();
        self.views.close().await;
    }

    /// One call over HTTP: the envelope it answers.
    pub async fn call(&self, token: &str, method: &str, params: Json) -> Json {
        rpc(&self.handle, Some(token), method, &params).await
    }

    /// A call that must succeed: its result.
    #[track_caller]
    pub fn good(&self, token: &str, method: &str, params: Json) -> impl Future<Output = Json> {
        let caller = std::panic::Location::caller();
        async move {
            let mut answer = self.call(token, method, params).await;
            assert_eq!(answer["ok"], json!(true), "{method} at {caller}: {:#}", answer["error"]);
            answer["result"].take()
        }
    }

    pub async fn methods_of(&self, token: &str) -> Vec<String> {
        let params = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
        let hello = self.good(token, "hello", params).await;
        strings(&hello["methods"]).into_iter().map(str::to_owned).collect()
    }

    pub async fn save(&self, token: &str, params: Json) -> Json {
        read(
            &UI_VIEWS_SAVE_RESULT_SCHEMA,
            &self.good(token, "ui.views.save", params).await,
        )
    }

    /// Save a new view, and answer its id.
    pub async fn saved(&self, token: &str, spec: Json) -> String {
        let saved = self.save(token, json!({ "spec": spec })).await;
        saved["view"]["id"].as_str().unwrap().to_owned()
    }

    /// The views of `ui.views.list`.
    pub async fn list(&self, token: &str, params: Json) -> Json {
        let listed = self.good(token, "ui.views.list", params).await;
        read(&UI_VIEWS_LIST_RESULT_SCHEMA, &listed)["views"].take()
    }

    pub async fn get(&self, token: &str, view_id: &str, revision: Option<i64>) -> Json {
        let mut params = json!({ "viewId": view_id });
        if let Some(revision) = revision {
            params["revision"] = json!(revision);
        }
        read(
            &UI_VIEWS_GET_RESULT_SCHEMA,
            &self.good(token, "ui.views.get", params).await,
        )
    }

    /// One of the calls that answer the view after it: `activate`, `pin`, `unpin`, `rename`.
    pub async fn view(&self, token: &str, method: &str, params: Json) -> Json {
        read(&UI_VIEW_RESULT_SCHEMA, &self.good(token, method, params).await)["view"].take()
    }

    pub async fn connect(&self, token: &str) -> Socket {
        Socket::connect(&self.handle, token).await
    }

    /// A subscription of `token`'s to the whole store, as the socket makes one.
    ///
    /// The daemon's own socket has no feed of the views' changes yet, so this is its `subscribe` with
    /// one: the same `Subscription` over the same feed, each frame checked for the credential as it is
    /// then, by the same rule, one after another.
    pub async fn subscribe(&self, token: &str, params: Json) -> Subscribed {
        let id = credential_of(token).to_owned();
        let principal = self.credentials.current(&id).unwrap();
        let scope = self
            .authorizer
            .subscribe_scope(&principal, None, &RequestMeta::of(AuditTransport::Socket))
            .await;
        assert!(scope.is_ok());
        let (queue, mut frames) = unbounded_channel::<NotificationMessage>();
        let viewer = {
            let (credentials, id) = (self.credentials.clone(), id.clone());
            move || credentials.current(&id).ok().map(|principal| principal.id)
        };
        let params: SubscribeParams =
            crate::support::params(&orrery_protocol::subscriptions::SUBSCRIBE_PARAMS_SCHEMA, params);
        let subscription = Subscription::new(SubscriptionOptions {
            id: format!("sub-{}", self.audit.records.borrow().len()),
            params,
            source: Rc::new(Quiet),
            send: Rc::new(move |message| drop(queue.send(message))),
            changes: vec![self.views.changes_for(viewer)],
            peers: None,
            live_inputs: None,
            batch_ms: None,
        });
        subscription.start().await.unwrap();
        let sent = Rc::<RefCell<Vec<NotificationMessage>>>::default();
        let (written, credentials, authorizer) = (sent.clone(), self.credentials.clone(), self.authorizer.clone());
        orrery_base::spawn(async move {
            while let Some(message) = frames.recv().await {
                let Ok(now) = credentials.current(&id) else { continue };
                let params = message.params.unwrap_or_default();
                if let Ok(Some(params)) = authorizer.project_notification(&now, &message.method, &params).await {
                    written.borrow_mut().push(NotificationMessage {
                        params: Some(params.into_owned()),
                        method: message.method,
                    });
                }
            }
        });
        Subscribed {
            sent,
            _subscription: subscription,
        }
    }
}

/// The frames one subscriber was sent.
pub struct Subscribed {
    sent: Rc<RefCell<Vec<NotificationMessage>>>,
    _subscription: Rc<Subscription>,
}

impl Subscribed {
    /// The params of each `ui.changed`.
    pub fn changed(&self) -> Vec<Json> {
        let sent = self.sent.borrow();
        let changed = sent.iter().filter(|message| message.method == UI_CHANGED);
        changed.map(|message| message.params.clone().unwrap()).collect()
    }

    /// The methods of every other frame.
    pub fn others(&self) -> Vec<String> {
        let sent = self.sent.borrow();
        let others = sent.iter().filter(|message| message.method != UI_CHANGED);
        others.map(|message| message.method.clone()).collect()
    }
}

/// Long enough for a frame nobody should get to have come.
pub async fn quiet() {
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
}

/// The credentials of `setup`.
pub struct Tokens {
    pub owner: String,
    /// The same person's agent: a second credential of theirs that may read views and propose.
    pub proposer: String,
    /// A second person with every view grant: everything the first may do, over their own views.
    pub other: String,
    /// Reads views and may not change one.
    pub reader: String,
    pub viewer: String,
    pub client: String,
}

pub async fn issue(credentials: &CredentialStore, principal: &str, permissions: &[Permission]) -> String {
    let options = IssueOptions {
        principal: principal.to_owned(),
        permissions: Some(permissions.to_vec()),
        scope: Some(unrestricted()),
        ..IssueOptions::default()
    };
    credentials.issue(options).await.unwrap().token
}

pub async fn preset(credentials: &CredentialStore, principal: &str, preset: PresetName) -> String {
    let options = IssueOptions {
        principal: principal.to_owned(),
        preset: Some(preset),
        ..IssueOptions::default()
    };
    credentials.issue(options).await.unwrap().token
}

#[derive(Default)]
pub struct SetupOptions<'a> {
    pub read_only: bool,
    /// A store on disk; absent, views are kept in memory.
    pub store_dir: Option<&'a str>,
    pub credentials: Option<Rc<CredentialStore>>,
}

pub fn memory_journal() -> Rc<dyn UiViewJournal> {
    Rc::new(InMemoryUiViewJournal::new(UiViewJournalOptions::default()))
}

/// A service over a journal of its own, on the system's clock.
pub fn service() -> UiViewService {
    service_over(&memory_journal())
}

pub fn service_over(journal: &Rc<dyn UiViewJournal>) -> UiViewService {
    UiViewService::new(UiViewServiceOptions::new(journal.clone()))
}

pub async fn setup(options: SetupOptions<'_>) -> (Daemon, Tokens) {
    use Permission::{UiManage, UiPropose, UiRead};
    let credentials = options
        .credentials
        .unwrap_or_else(|| Rc::new(CredentialStore::in_memory().unwrap()));
    let tokens = Tokens {
        owner: preset(&credentials, "casey", PresetName::Owner).await,
        proposer: issue(&credentials, "casey", &[UiRead, UiPropose]).await,
        other: issue(&credentials, "robin", &[UiRead, UiPropose, UiManage]).await,
        reader: issue(&credentials, "reader", &[UiRead]).await,
        viewer: preset(&credentials, "viewer", PresetName::Viewer).await,
        client: preset(&credentials, "bot", PresetName::Client).await,
    };
    let journal = match options.store_dir {
        Some(dir) => Rc::new(JsonlUiViewJournal::new(dir, UiViewJournalOptions::default())),
        None => memory_journal(),
    };
    let daemon = Daemon::start(Serving {
        journal,
        read_only: options.read_only,
        clock: system_clock(),
        credentials,
        served: Served::default(),
    })
    .await;
    (daemon, tokens)
}

/// `UI_METHOD_GRANTS`: the grant each view method needs.
pub fn method_grants() -> [(&'static str, Vec<&'static str>); 4] {
    [
        (
            "ui.read",
            [UI_CATALOG_METHODS, UI_VIEW_READ_METHODS, UI_FEEDBACK_READ_METHODS].concat(),
        ),
        ("ui.propose", UI_PROPOSE_METHODS.to_vec()),
        ("ui.manage", UI_MANAGE_METHODS.to_vec()),
        ("ui.data.read", UI_DATA_METHODS.to_vec()),
    ]
}

/// `UI_METHOD_GRANTS[grant]`.
pub fn granted(grant: &str) -> Vec<&'static str> {
    let grants = method_grants();
    grants.into_iter().find(|(name, _)| *name == grant).unwrap().1
}

pub fn names(permissions: &[Permission]) -> Vec<&'static str> {
    permissions.iter().map(|permission| permission.as_str()).collect()
}

/// The records since `from`.
pub fn records(audit: &MemoryAuditSink, from: usize) -> Vec<Json> {
    audit.records.borrow()[from..].iter().map(to_value).collect()
}
