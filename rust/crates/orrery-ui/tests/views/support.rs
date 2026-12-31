//! A daemon that keeps views, and what the tests ask it.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::errors::code_of;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName, Principal, PrincipalKind, unrestricted};
use orrery_auth::resources::ResourceResolver;
use orrery_auth::transport::{LoopbackAuthOptions, TokenAuthOptions};
use orrery_auth::{Authorizer, AuthorizerOptions, DaemonAuthOptions, MethodContext, RequestMeta, bind_principal};
use orrery_base::{Json, JsonObject, Result, json, system_clock};
use orrery_js::date;
use orrery_js::json::{from_value, parse, to_value};
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_protocol::agent_ui_example::UI_EXAMPLE_SPEC;
use orrery_protocol::generated::agent_ui::*;
use orrery_protocol::{DaemonCapability, PROTOCOL_VERSION, UI_CHANGED, UiBinding};
use orrery_schema::Schema;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, methods_for, start_daemon};
use orrery_store::{InMemoryUiViewJournal, JsonlUiViewJournal, UiViewJournal, UiViewJournalOptions};
use orrery_ui::caller::{UiAuthority, UiCaller, ui_caller};
use orrery_ui::data::{UiBindingsQuery, resolve_ui_bindings};
use orrery_ui::view_service::{UiViewService, UiViewServiceOptions};

use crate::client::{Socket, rpc};
use crate::ui_data_fixture::EmptyStore;

/// A view that never existed.
pub const NEVER_VIEW: &str = "view_01HZZZZZZZZZZZZZZZZZZZZZZZ";

/// Run a test with the `agent-ui` flag on. It decides what an owner credential is issued with.
pub fn with_the_flag(test: impl Future<Output = ()>) {
    let _on: OnlyFeatures = only_features(&["agent-ui"]);
    orrery_testkit::local(test);
}

/// The same with every flag off.
pub fn without_the_flag(test: impl Future<Output = ()>) {
    let _off: OnlyFeatures = only_features(&[]);
    orrery_testkit::local(test);
}

/// A daemon over an empty store on loopback, which does not authenticate its callers.
pub async fn unauthenticated() -> DaemonHandle {
    let auth = DaemonAuthOptions::LoopbackUnauthenticated(LoopbackAuthOptions::default());
    let mut options = DaemonOptions::new((Served::default().sources)(), auth);
    options.ui_views = Some(UiViewServiceOptions::new(memory_journal()));
    start_daemon(options).await.unwrap()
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

/// What a daemon serves besides the views it keeps.
pub struct Served {
    /// Made twice: for the daemon, and for `Daemon::read_bindings`.
    pub sources: Rc<dyn Fn() -> MethodSources>,
    pub resolver: Rc<dyn ResourceResolver>,
    pub ownership: OwnershipStore,
}

impl Served {
    /// A store with nothing in it, which a daemon that is not `read_only` also drives.
    pub fn nothing(read_only: bool) -> Served {
        let store = EmptyStore::new();
        let resolver = store.engine.clone();
        let capabilities: &[DaemonCapability] = match read_only {
            true => &[DaemonCapability::RunsRead],
            false => &[DaemonCapability::RunsRead, DaemonCapability::RunsControl],
        };
        Served {
            sources: Rc::new(move || store.sources(capabilities)),
            resolver,
            ownership: OwnershipStore::in_memory(),
        }
    }
}

impl Default for Served {
    fn default() -> Self {
        Served::nothing(false)
    }
}

/// Where the daemon under test keeps its views.
pub enum Kept {
    /// In its store, as `orrery serve` does.
    InStore(String),
    /// Where these options say.
    With(UiViewServiceOptions),
}

/// A serving daemon that keeps views.
pub struct Daemon {
    pub handle: DaemonHandle,
    pub audit: Rc<MemoryAuditSink>,
    pub credentials: Rc<CredentialStore>,
    pub journal: Rc<dyn UiViewJournal>,
    served: Served,
}

impl Daemon {
    pub async fn start(kept: Kept, credentials: Rc<CredentialStore>, served: Served) -> Daemon {
        let audit = Rc::<MemoryAuditSink>::default();
        let auth = DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(audit.clone()),
            ..TokenAuthOptions::new(credentials.clone(), served.ownership.clone(), served.resolver.clone())
        });
        let mut options = DaemonOptions::new((served.sources)(), auth);
        let journal = match kept {
            Kept::InStore(dir) => {
                let journal = JsonlUiViewJournal::new(dir.as_str(), UiViewJournalOptions::default());
                options.sources.store_dir = Some(dir);
                Rc::new(journal)
            }
            Kept::With(views) => options.ui_views.insert(views).journal.clone(),
        };
        Daemon {
            handle: start_daemon(options).await.unwrap(),
            audit,
            credentials,
            journal,
            served,
        }
    }

    /// The bindings of `data` through the resolvers as the credential `token`, and every call they made
    /// of a method, with its params.
    pub async fn read_bindings(&self, token: &str, data: &Json) -> (Json, Vec<(String, Json)>) {
        let who = self.credentials.current(credential_of(token)).unwrap();
        let calls = Rc::<RefCell<Vec<(String, Json)>>>::default();
        let authorizer = Authorizer::new(AuthorizerOptions::new(
            self.served.resolver.clone(),
            self.served.ownership.clone(),
        ));
        let table = authorizer.guard(&methods_for(&Rc::new((self.served.sources)())));
        let invoke = {
            let (guarded, who, calls) = (Rc::new(table), who.clone(), calls.clone());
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
            permitted: &|method| Ok(!authorizer.permitted_methods(&who, [method]).is_empty()),
            now: system_clock().now(),
            recheck: None,
            report: None,
        })
        .await
        .unwrap();
        (to_value(&resolved), calls.take())
    }

    pub async fn close(&self) {
        self.handle.close().await.unwrap();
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
        methods_of(&self.handle, Some(token)).await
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

    /// A socket of `token`'s, subscribed to the whole store.
    pub async fn subscribe(&self, token: &str, params: Json) -> Subscribed {
        let mut socket = self.connect(token).await;
        let answer = socket.request("subscribe", params).await;
        assert_eq!(answer["ok"], json!(true), "{answer:#}");
        let sent = Rc::<RefCell<Vec<Json>>>::default();
        let received = sent.clone();
        orrery_base::spawn(async move {
            while let Some(frame) = socket.next().await {
                received.borrow_mut().push(frame);
            }
        });
        Subscribed { sent }
    }
}

/// What `hello` lists for a caller with this token, or without one.
pub async fn methods_of(daemon: &DaemonHandle, token: Option<&str>) -> Vec<String> {
    let params = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
    let hello = rpc(daemon, token, "hello", &params).await;
    strings(&hello["result"]["methods"])
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// The frames one subscriber was sent.
pub struct Subscribed {
    sent: Rc<RefCell<Vec<Json>>>,
}

impl Subscribed {
    /// The params of each `ui.changed`.
    pub fn changed(&self) -> Vec<Json> {
        let sent = self.sent.borrow();
        let changed = sent.iter().filter(|frame| frame["method"] == UI_CHANGED);
        changed.map(|frame| frame["params"].clone()).collect()
    }

    /// The methods of every other frame.
    pub fn others(&self) -> Vec<String> {
        let sent = self.sent.borrow();
        let methods = sent.iter().filter_map(|frame| frame["method"].as_str());
        methods
            .filter(|method| *method != UI_CHANGED)
            .map(str::to_owned)
            .collect()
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
    let kept = match options.store_dir {
        Some(dir) => Kept::InStore(dir.to_owned()),
        None => Kept::With(UiViewServiceOptions::new(memory_journal())),
    };
    let daemon = Daemon::start(kept, credentials, Served::nothing(options.read_only)).await;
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
