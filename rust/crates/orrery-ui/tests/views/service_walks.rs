//! Made-up lists of calls, played on the view service and what stands around it as the TypeScript's
//! were: whose view a caller sees, what one who may not is told, who hears of a change, and what the
//! journal holds in the end. Then the same for the reads of peers and for project memory.
//! `rust/vectors/ui/service.rec.mjs` makes the lists and says what a call is.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use orrery_auth::audit::AuditTransport;
use orrery_auth::changes::PeersChange;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::errors::auth_invalid;
use orrery_auth::guard::CoordinatorCall;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{DeviceAudience, DeviceBinding, MobilePermission, Permission, Principal};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::{Authorizer, AuthorizerOptions, Method, MethodContext, MethodTable, RequestMeta, bind_principal};
use orrery_base::{
    Clock, ErrorCode, FakeClock, Json, JsonObject, Listeners, LogLevel, Logger, OrreryError, Promise, Result,
    Subscription, json,
};
use orrery_core::features::only_features;
use orrery_core::memory::*;
use orrery_core::peers::*;
use orrery_js::buffer::{from_base64, to_base64url};
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_memory::{MemoryBriefLimits, MemoryNote, MemoryService, MemoryServiceOptions, OpenHome};
use orrery_model::*;
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions};
use orrery_protocol::envelope::ResponseMessage;
use orrery_protocol::generated::agent_ui::{
    UI_FEEDBACK_LIST_PARAMS_SCHEMA, UI_VIEWS_DELETE_PARAMS_SCHEMA, UI_VIEWS_GET_PARAMS_SCHEMA,
    UI_VIEWS_LIST_PARAMS_SCHEMA,
};
use orrery_protocol::generated::peers::PEERS_CHANGED;
use orrery_protocol::generated::subscriptions::MEMORY_CHANGED;
use orrery_protocol::{AGENTS_LIST_PARAMS_SCHEMA, INPUTS_LIST_PARAMS_SCHEMA, RUNS_LIST_PARAMS_SCHEMA};
use orrery_schema::Parse;
use orrery_server::dispatch;
use orrery_store::*;
use orrery_ui::caller::{UiAuthority, UiCaller};
use orrery_ui::catalog_methods::ui_catalog_methods;
use orrery_ui::data::{
    UiDataAccess, UiDataAccessOptions, UiDataFailure, UiDataMethodsOptions, UiDataRateLimitOptions, UiDataRateLimiter,
    ui_data_methods,
};
use orrery_ui::feedback::ui_feedback_methods;
use orrery_ui::memory_methods::memory_methods;
use orrery_ui::memory_model::{MemoryModelOptions, memory_model};
use orrery_ui::memory_people::memory_people;
use orrery_ui::peers_methods::{PeersMethodSources, peers_methods};
use orrery_ui::peers_model::*;
use orrery_ui::peers_principal::{PrincipalPeersOptions, principal_peers_model};
use orrery_ui::view_methods::ui_view_methods;
use orrery_ui::view_service::{UiViewChange, UiViewOwnerQuotas, UiViewService, UiViewServiceOptions};
use serde::de::DeserializeOwned;
use tempfile::TempDir;

use crate::private_home;
use crate::support::{instant, params, principal};

const T0: &str = "2026-12-20T09:00:00.000Z";

/// `value.field`, `null` when there is none.
fn field<'a>(value: &'a Json, name: &str) -> &'a Json {
    value.get(name).unwrap_or(&Json::Null)
}

fn is(value: &Json, name: &str) -> bool {
    field(value, name) == &Json::Bool(true)
}

/// The members of an object; none of anything else.
fn members(value: &Json) -> impl Iterator<Item = (&String, &Json)> {
    value.as_object().into_iter().flatten()
}

fn text(value: &Json) -> String {
    value.as_str().unwrap_or_else(|| panic!("no text: {value}")).to_owned()
}

/// `code`, `message` and `details` of an error, as the recorder writes one that was thrown.
fn failure(error: &OrreryError) -> Json {
    let mut all = json!({});
    if error.is_orrery() {
        all["code"] = json!(error.code().as_str());
    }
    all["message"] = json!(error.message());
    if let Some(details) = error.details().filter(|_| error.is_orrery()) {
        all["details"] = Json::Object(details.clone());
    }
    all
}

/// The error that a list of calls says to fail with.
fn thrown(error: &Json) -> OrreryError {
    let message = text(field(error, "message"));
    match field(error, "code").as_str() {
        None => OrreryError::plain(message),
        Some(code) => {
            let made = OrreryError::new(ErrorCode::from(code), message);
            match field(error, "details") {
                Json::Null => made,
                details => made.with_details(details.clone()),
            }
        }
    }
}

/// `value` with what its texts stand for: an id some call answered, the number of the turn, a long text.
fn resolved(value: &Json, answers: &[Json], turn: i64) -> Json {
    match value {
        Json::Array(items) => items.iter().map(|item| resolved(item, answers, turn)).collect(),
        Json::Object(fields) => fields
            .iter()
            .map(|(key, item)| (key.clone(), resolved(item, answers, turn)))
            .collect(),
        Json::String(text) => match text.strip_prefix('<').and_then(|text| text.strip_suffix('>')) {
            Some(made) if text != "<turn>" => stands_for(made, answers, turn),
            _ => json!(text.replace("<turn>", &turn.to_string())),
        },
        _ => value.clone(),
    }
}

fn stands_for(made: &str, answers: &[Json], turn: i64) -> Json {
    let never = |kind: &str| json!(format!("{kind}_{}Z", "0".repeat(25)));
    if let Some((kind, count)) = made.split_once(['*', '+']) {
        let count: usize = count.parse().unwrap();
        return match kind {
            "x" => json!("x".repeat(count)),
            "turn" => json!(turn + count as i64),
            "notes" => (0..count)
                .map(|i| json!({ "id": format!("m{i}"), "kind": "section", "title": "A", "children": [] }))
                .collect(),
            "deep" => (1..count).fold(json!([]), |nested, _| Json::Array(vec![nested])),
            _ => panic!("<{made}>"),
        };
    }
    let (at, kind) = made.split_once('.').unwrap_or((made, "view"));
    let answer = answers.get(at.parse::<usize>().unwrap());
    let result = answer.map_or(&Json::Null, |answer| field(answer, "result"));
    let of = |thing: &str, id: &str| field(field(result, thing), id);
    let or = |first: &Json, second: &Json| if first.is_null() { second.clone() } else { first.clone() };
    let (found, otherwise) = match kind {
        "view" => (or(of("view", "id"), field(result, "viewId")), never("view")),
        "feedback" => (of("feedback", "id").clone(), never("vev")),
        "peer" => (
            or(of("participant", "participantId"), field(result, "participantId")),
            never("ppt"),
        ),
        "message" => (field(result, "messageId").clone(), never("msg")),
        "claim" => (field(result, "claimId").clone(), never("pcl")),
        "cursor" => (field(result, "nextCursor").clone(), json!("m1")),
        "entry" => (of("entry", "id").clone(), never("mem")),
        _ => panic!("<{made}>"),
    };
    or(&found, &otherwise)
}

/// `text` with what each page's cursor holds in place of the cursor, for it holds an id.
fn opened(text: &str) -> String {
    let mut parts = text.split("\"m1.");
    let mut made = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (held, rest) = part.split_once('"').unwrap();
        let bytes = from_base64(held);
        match to_base64url(&bytes) == held {
            true => made.push_str(&stringify(&json!(format!(
                "m1 of {}",
                String::from_utf8(bytes).unwrap()
            )))),
            false => made.push_str(&format!("\"m1.{held}\"")),
        }
        made.push_str(rest);
    }
    made
}

/// `text` with each made-up id by its time and its number in order of appearance, for its end is random.
fn numbered(text: &str) -> String {
    let mut ids = IndexMap::<&str, usize>::new();
    let mut made = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('_') {
        let (before, after) = (&rest[..at], &rest[at + 1..]);
        let word = before
            .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .map_or(0, |end| end + before[end..].chars().next().map_or(1, char::len_utf8));
        let kind = &before[word..];
        let own = after
            .bytes()
            .take(26)
            .filter(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase());
        if !matches!(kind, "view" | "vev" | "mem" | "msg" | "pcl") || own.count() < 26 {
            made.push_str(&rest[..=at]);
            rest = after;
            continue;
        }
        let next = ids.len();
        let number = *ids.entry(&rest[word..at + 27]).or_insert(next);
        made.push_str(&format!("{}{kind}_{}~{number}", &before[..word], &after[..10]));
        rest = &after[26..];
    }
    made + rest
}

/// What a journal is told to do wrong, once.
struct Fault {
    method: String,
    view_id: Option<String>,
    /// How it fails; absent, what is lost of the view that the journal tells of.
    error: Option<OrreryError>,
    lost: Option<String>,
}

/// The view journal, failing when it is told to.
struct Journal {
    inner: InMemoryUiViewJournal,
    broken: RefCell<Vec<Fault>>,
}

impl Journal {
    fn fault(&self, method: &str, view_id: &str) -> Result<Option<String>> {
        let mut broken = self.broken.borrow_mut();
        let at = broken
            .iter()
            .position(|one| one.method == method && one.view_id.as_deref().is_none_or(|id| id == view_id));
        match at.map(|at| broken.remove(at)) {
            None => Ok(None),
            Some(Fault { error: None, lost, .. }) => Ok(lost),
            Some(Fault { error: Some(error), .. }) => Err(error),
        }
    }
}

#[async_trait(?Send)]
impl UiViewJournal for Journal {
    async fn append(
        &self,
        view_id: &str,
        input: UiViewEventInput,
        options: UiViewAppendOptions,
    ) -> Result<UiViewEvent> {
        self.fault("append", view_id)?;
        self.inner.append(view_id, input, options).await
    }
    async fn read(&self, view_id: &str) -> Result<Vec<UiViewEvent>> {
        self.fault("read", view_id)?;
        self.inner.read(view_id).await
    }
    async fn state(&self, view_id: &str) -> Result<orrery_core::ui_view::UiViewState> {
        let lost = self.fault("state", view_id)?;
        let mut state = self.inner.state(view_id).await?;
        if let (Some(view), Some(lost)) = (state.view.clone(), lost) {
            match lost.as_str() {
                "revision" => state.hollow = vec![view.current_revision],
                "comments" => Arc::make_mut(state.view.as_mut().unwrap()).feedback.clear(),
                _ => state.view = None,
            }
        }
        Ok(state)
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.fault("list", "")?;
        self.inner.list().await
    }
    async fn purge(&self, view_id: &str) -> Result<UiViewPurgeResult> {
        self.fault("purge", view_id)?;
        self.inner.purge(view_id).await
    }
    async fn compact(&self, view_id: &str) -> Result<usize> {
        self.fault("compact", view_id)?;
        self.inner.compact(view_id).await
    }
}

struct NoResources;

#[async_trait(?Send)]
impl ResourceResolver for NoResources {
    async fn run(&self, _: &str) -> Result<Option<RunFacts>> {
        Ok(None)
    }
    async fn input_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _: &str) -> bool {
        false
    }
}

fn principal_of_cast(cast: &Json) -> Principal {
    let permissions: Vec<Permission> = match field(cast, "permissions") {
        Json::Null => Vec::new(),
        permissions => from_value(permissions.clone()).unwrap(),
    };
    let mut who = principal(&text(field(cast, "id")), "", &permissions);
    who.credential_id = field(cast, "credentialId").as_str().map(str::to_owned);
    if !field(cast, "scope").is_null() {
        who.scope = from_value(field(cast, "scope").clone()).unwrap();
    }
    if is(cast, "device") {
        who.device = Some(DeviceBinding {
            enrollment_id: "enrollment-1".to_owned(),
            audience: DeviceAudience::Mobile,
        });
        who.mobile_permissions = Some([MobilePermission::Read].into_iter().collect());
    }
    who
}

fn meta_of_cast(cast: &Json) -> RequestMeta {
    let mut meta = RequestMeta::of(match field(cast, "transport").as_str().unwrap_or("http") {
        "http" => AuditTransport::Http,
        "socket" => AuditTransport::Socket,
        "dashboard" => AuditTransport::Dashboard,
        "coordinator" => AuditTransport::Coordinator,
        "hook" => AuditTransport::Hook,
        other => panic!("no transport {other}"),
    });
    let call = field(cast, "coordinator");
    if !call.is_null() {
        meta.coordinator = Some(CoordinatorCall {
            thread_id: text(field(call, "threadId")),
            action_id: field(call, "actionId").as_str().map(str::to_owned),
        });
    }
    meta
}

/// What the listeners were told and what was logged, since the last call.
#[derive(Default)]
struct Heard {
    told: RefCell<Vec<Json>>,
    log: RefCell<Vec<Json>>,
}

/// The log of a service, among what was heard.
struct Log(Rc<Heard>);

impl Logger for Log {
    fn log(&self, _: LogLevel, message: &str, fields: Json) {
        self.0.log.borrow_mut().push(json!([message, fields]));
    }
    fn child(&self, _: JsonObject) -> Rc<dyn Logger> {
        Rc::new(Log(self.0.clone()))
    }
}

/// The methods of one daemon, as they are and behind the guard.
struct Tables {
    bare: MethodTable,
    guarded: Rc<MethodTable>,
    authorizer: Rc<Authorizer>,
}

fn guard(bare: MethodTable, resolver: Rc<dyn ResourceResolver>) -> Tables {
    let authorizer = Authorizer::new(AuthorizerOptions::new(resolver, OwnershipStore::in_memory()));
    Tables {
        guarded: Rc::new(authorizer.guard(&bare)),
        bare,
        authorizer,
    }
}

/// Who may call a daemon, and what each call left behind.
struct World {
    cast: Json,
    principals: IndexMap<String, Principal>,
    clock: FakeClock,
    answers: RefCell<Vec<Json>>,
    heard: Rc<Heard>,
}

impl World {
    fn new(input: &Json) -> World {
        let cast = field(input, "cast").clone();
        let principals = members(&cast).map(|(who, cast)| (who.clone(), principal_of_cast(cast)));
        World {
            principals: principals.collect(),
            clock: FakeClock::at(instant(T0)),
            answers: RefCell::default(),
            heard: Rc::default(),
            cast,
        }
    }

    /// A request on the wire: `{ result }` or `{ error }`.
    fn request(&self, tables: Rc<Tables>, call: &Json, turn: i64) -> impl Future<Output = Json> + use<> {
        let name = text(field(call, "who"));
        let (cast, who) = (field(&self.cast, &name), self.principals[&name].clone());
        let mut meta = meta_of_cast(cast);
        if let Json::Object(via) = field(cast, "via") {
            let mut via = via.clone();
            if !via.contains_key("hook") {
                via.insert("action".to_owned(), field(call, "action").clone());
            }
            meta.via = Some(from_value(Json::Object(via)).unwrap());
        }
        let mut ctx = MethodContext::default();
        ctx.coordinator_thread = field(cast, "thread").as_str().map(str::to_owned);
        let check = field(call, "check").clone();
        if !check.is_null() {
            let heard = self.heard.clone();
            ctx.coordinator_write_check = Some(Rc::new(move || {
                heard.log.borrow_mut().push(json!(["check"]));
                match field(&check, "error") {
                    Json::Null => Ok(()),
                    error => Err(thrown(error)),
                }
            }));
        }
        if !is(cast, "nobody") {
            ctx = bind_principal(&ctx, who.clone(), meta.clone());
        }
        let given = resolved(field(call, "params"), &self.answers.borrow(), turn);
        let request = json!({ "kind": "request", "id": 1, "method": field(call, "method"), "params": given });
        let bare = is(call, "bare");
        async move {
            let authorize = |name: &str, exists: bool| tables.authorizer.check_operation(&who, name, exists, &meta);
            let answer = match bare {
                true => dispatch(&stringify(&request), &tables.bare, ctx, None).await,
                false => dispatch(&stringify(&request), &tables.guarded, ctx, Some(&authorize)).await,
            };
            match answer {
                ResponseMessage::Ok(answer) => json!({ "result": answer.result }),
                ResponseMessage::NotOk(answer) => json!({ "error": to_value(&answer.error) }),
            }
        }
    }
}

/// What a list of calls is played on.
#[async_trait(?Send)]
trait Daemon {
    fn world(&self) -> &World;
    /// The methods that answer `call`.
    fn tables(&self, reader: bool) -> Rc<Tables>;
    /// What is not a request, by its name.
    async fn perform(&self, act: &str, call: &Json) -> Result<Json>;
    /// Let everything run that a call set off.
    async fn settle(&self) {}
    /// Everything there is to read in the end.
    async fn end(&self) -> Json;
}

fn ask(daemon: &dyn Daemon, call: &Json, turn: i64) -> impl Future<Output = Json> + use<> {
    let tables = daemon.tables(field(call, "on") == "reader");
    daemon.world().request(tables, call, turn)
}

async fn play(daemon: &dyn Daemon, call: &Json) -> Json {
    let World {
        clock, answers, heard, ..
    } = daemon.world();
    clock.advance(field(call, "after").as_i64().unwrap_or(0));
    heard.told.take();
    heard.log.take();
    let turns = field(call, "turns").as_i64();
    let answered = if let Json::Array(together) = field(call, "together") {
        let asked: Vec<_> = (together.iter())
            .map(|one| Promise::start(ask(daemon, one, 0)))
            .collect();
        let mut answers = Vec::new();
        for one in asked {
            answers.push(one.await);
        }
        answers
    } else if let Json::String(act) = field(call, "act") {
        let given = resolved(call, &answers.borrow(), 0);
        vec![match daemon.perform(act, &given).await {
            Ok(result) => json!({ "result": result }),
            Err(error) => json!({ "error": failure(&error) }),
        }]
    } else {
        let mut answer = Json::Null;
        for turn in 0..turns.unwrap_or(1) {
            if turn > 0 {
                clock.advance(1);
            }
            answer = ask(daemon, call, turn).await;
        }
        vec![answer]
    };
    answers.borrow_mut().extend(answered.clone());
    daemon.settle().await;
    // Of a call that is made many times over, only the last is told in full.
    let shown = |all: Vec<Json>| match turns {
        None => Json::Array(all),
        Some(_) => json!([all.len(), all.last()]),
    };
    json!({ "answers": answered, "told": shown(heard.told.take()), "log": shown(heard.log.take()) })
}

async fn walk(daemon: &dyn Daemon, input: &Json) -> Json {
    let mut played = Vec::new();
    for call in field(input, "calls").as_array().unwrap() {
        played.push(play(daemon, call).await);
    }
    daemon.world().heard.log.take();
    json!({ "played": played, "end": daemon.end().await })
}

// -------------------------------------------------------------------------------------------- views

type Credentials = Rc<RefCell<IndexMap<String, Json>>>;

/// A daemon that keeps views, and one beside it that only reads the same journal.
struct ViewDaemon {
    world: World,
    input: Json,
    journal: Rc<Journal>,
    credentials: Credentials,
    main: RefCell<(UiViewService, Rc<Tables>, Vec<Subscription>)>,
    reader: (UiViewService, Rc<Tables>),
}

impl ViewDaemon {
    fn new(input: &Json) -> ViewDaemon {
        let world = World::new(input);
        let journal = Rc::new(Journal {
            inner: InMemoryUiViewJournal::new(UiViewJournalOptions {
                clock: Some(Rc::new(world.clock.clone())),
                ..UiViewJournalOptions::default()
            }),
            broken: RefCell::default(),
        });
        let credentials = Credentials::default();
        let views = view_service(&world, input, &journal, false);
        let reading = view_service(&world, input, &journal, true);
        let main = started(&world, input, &credentials, views);
        let tables = Rc::new(view_tables(&world, input, &credentials, &reading));
        ViewDaemon {
            input: input.clone(),
            main: RefCell::new(main),
            reader: (reading, tables),
            world,
            journal,
            credentials,
        }
    }
}

fn view_service(world: &World, input: &Json, journal: &Rc<Journal>, read_only: bool) -> UiViewService {
    let given = field(input, "quotas");
    let or = |name: &str, otherwise: i64| field(given, name).as_i64().unwrap_or(otherwise);
    let usual = UiViewOwnerQuotas::default();
    UiViewService::new(UiViewServiceOptions {
        read_only: Some(read_only),
        clock: Rc::new(world.clock.clone()),
        logger: Some(Rc::new(Log(world.heard.clone()))),
        quotas: UiViewOwnerQuotas {
            views: or("views", usual.views),
            drafts: or("drafts", usual.drafts),
            draft_days: or("draftDays", usual.draft_days),
        },
        ..UiViewServiceOptions::new(journal.clone())
    })
}

/// `views` with everyone who listens to it.
fn started(
    world: &World,
    input: &Json,
    credentials: &Credentials,
    views: UiViewService,
) -> (UiViewService, Rc<Tables>, Vec<Subscription>) {
    let heard = world.heard.clone();
    let mut listening = vec![views.on_change(move |change| {
        let UiViewChange {
            view_id,
            owner,
            seq,
            at,
        } = change;
        let change = json!({ "viewId": view_id, "owner": owner, "seq": seq, "at": at });
        heard.told.borrow_mut().push(json!(["*", change]));
    })];
    for id in [Some("casey"), Some("robin"), None] {
        let (heard, name) = (world.heard.clone(), id.unwrap_or("nobody"));
        let feed = views.changes_for(move || id.map(str::to_owned));
        listening.push(feed(Rc::new(move |_, change| {
            heard.told.borrow_mut().push(json!([name, change]));
        })));
    }
    let tables = Rc::new(view_tables(world, input, credentials, &views));
    (views, tables, listening)
}

fn view_tables(world: &World, input: &Json, credentials: &Credentials, views: &UiViewService) -> Tables {
    let guarded = Rc::<RefCell<Weak<MethodTable>>>::default();
    let clock: Rc<dyn Clock> = Rc::new(world.clock.clone());
    let credentials = credentials.clone();
    let access = UiDataAccess::new(UiDataAccessOptions {
        base: MethodContext::default(),
        methods: {
            let guarded = guarded.clone();
            Rc::new(move || guarded.borrow().upgrade())
        },
        // Decides from the principal alone, as the guard's own does.
        authorizer: Authorizer::new(AuthorizerOptions::new(
            Rc::new(NoResources),
            OwnershipStore::in_memory(),
        )),
        // The credential behind a principal as it stands now.
        current: Rc::new(move |who: &Principal| {
            let credentials = credentials.borrow();
            match who.credential_id.as_ref().and_then(|id| credentials.get(id)) {
                None => Ok(who.clone()),
                Some(changed) if is(changed, "revoked") => Err(auth_invalid()),
                Some(changed) => Ok(principal_of_cast(changed)),
            }
        }),
    });
    let mut bare = ui_catalog_methods(clock.clone());
    bare.extend(ui_view_methods(views));
    bare.extend(ui_feedback_methods(views));
    let heard = world.heard.clone();
    bare.extend(ui_data_methods(UiDataMethodsOptions {
        views: Rc::new(views.clone()),
        access,
        limiter: UiDataRateLimiter::new(UiDataRateLimitOptions {
            calls_per_minute: field(input, "callsPerMinute").as_i64(),
            now: Some(clock.clone()),
        }),
        now: clock,
        report: Some(Rc::new(
            move |UiDataFailure {
                      view_id,
                      binding,
                      error,
                  }| {
                let line = json!(["data", view_id, binding, failure(error)]);
                heard.log.borrow_mut().push(line);
            },
        )),
    }));
    for (name, schema) in [
        ("runs.list", &RUNS_LIST_PARAMS_SCHEMA),
        ("agents.list", &AGENTS_LIST_PARAMS_SCHEMA),
        ("inputs.list", &INPUTS_LIST_PARAMS_SCHEMA),
    ] {
        let Some(answer) = field(input, "reads").get(name).cloned() else {
            continue;
        };
        let read = Method::json(schema, move |_, _| {
            let answer = match field(&answer, "error") {
                Json::Null => Ok(field(&answer, "result").clone()),
                error => Err(thrown(error)),
            };
            async move { answer }
        });
        bare.insert(name.to_owned(), read);
    }
    let tables = guard(bare, Rc::new(NoResources));
    *guarded.borrow_mut() = Rc::downgrade(&tables.guarded);
    tables
}

#[async_trait(?Send)]
impl Daemon for ViewDaemon {
    fn world(&self) -> &World {
        &self.world
    }

    fn tables(&self, reader: bool) -> Rc<Tables> {
        match reader {
            true => self.reader.1.clone(),
            false => self.main.borrow().1.clone(),
        }
    }

    async fn perform(&self, act: &str, call: &Json) -> Result<Json> {
        let views = match field(call, "on") == "reader" {
            true => self.reader.0.clone(),
            false => self.main.borrow().0.clone(),
        };
        Ok(match act {
            "sweep" => json!(views.sweep().await?),
            "restart" => {
                views.close().await;
                let views = view_service(&self.world, &self.input, &self.journal, false);
                let main = started(&self.world, &self.input, &self.credentials, views);
                self.main.replace(main);
                Json::Null
            }
            "append" => {
                let input: UiViewEventInput = from_value(field(call, "input").clone()).unwrap();
                let (view_id, options) = (text(field(call, "viewId")), UiViewAppendOptions::default());
                to_value(&self.journal.inner.append(&view_id, input, options).await?)
            }
            "break" => {
                let fault = field(call, "fault");
                self.journal.broken.borrow_mut().push(Fault {
                    method: text(field(fault, "method")),
                    view_id: field(fault, "viewId").as_str().map(str::to_owned),
                    error: Some(field(fault, "error")).filter(|error| !error.is_null()).map(thrown),
                    lost: field(fault, "lost").as_str().map(str::to_owned),
                });
                Json::Null
            }
            "credential" => {
                let id = text(field(call, "credentialId"));
                self.credentials.borrow_mut().insert(id, field(call, "now").clone());
                Json::Null
            }
            "validated" => {
                let of = field(call, "of");
                let actor = field(field(call, "actor"), "principalId").as_str().map(actor);
                let (view_id, revision) = (text(field(of, "viewId")), field(of, "revision").as_i64().unwrap());
                let valid = views.validated(&view_id, revision, actor.as_ref()).await?;
                json!({
                    "viewId": valid.view_id,
                    "revision": valid.revision,
                    "digest": valid.digest,
                    "spec": to_value(&valid.spec),
                })
            }
            "delete" => {
                let caller = UiCaller {
                    actor: actor("casey"),
                    authority: match field(call, "authority") == "owner" {
                        true => UiAuthority::Owner,
                        false => UiAuthority::Proposer,
                    },
                    via: None,
                };
                let given = params(
                    &UI_VIEWS_DELETE_PARAMS_SCHEMA,
                    json!({ "viewId": field(call, "viewId") }),
                );
                to_value(&views.delete(given, Some(&caller)).await?)
            }
            other => panic!("no act {other}"),
        })
    }

    async fn end(&self) -> Json {
        self.journal.broken.take();
        let mut journal = json!({});
        for view_id in self.journal.inner.list().await.unwrap() {
            journal[&view_id] = to_value(&self.journal.inner.read(&view_id).await.unwrap());
        }
        let views = self.main.borrow().0.clone();
        let held = every_view(&views).await;
        let read = every_view(&view_service(&self.world, &self.input, &self.journal, true)).await;
        json!({ "journal": journal, "held": held, "same": held == read, "log": self.world.heard.log.take() })
    }
}

fn actor(principal_id: &str) -> MutationActor {
    MutationActor {
        principal_id: principal_id.to_owned(),
        credential_id: None,
        via: None,
    }
}

/// Every read of `views`, as each of the two owners.
async fn every_view(views: &UiViewService) -> Json {
    let mut all = json!({});
    for principal_id in ["casey", "robin"] {
        let owner = actor(principal_id);
        let every = params(&UI_VIEWS_LIST_PARAMS_SCHEMA, json!({}));
        let listed = to_value(&views.list(every, Some(&owner)).await.unwrap());
        let mut each = Vec::new();
        for view in listed["views"].as_array().unwrap() {
            let of = json!({ "viewId": view["id"] });
            let shown = views
                .get(params(&UI_VIEWS_GET_PARAMS_SCHEMA, of.clone()), Some(&owner))
                .await;
            let said = views
                .feedback_list(params(&UI_FEEDBACK_LIST_PARAMS_SCHEMA, of), Some(&owner))
                .await;
            each.push(json!([to_value(&shown.unwrap()), to_value(&said.unwrap())["feedback"]]));
        }
        all[principal_id] = json!({ "listed": listed["views"], "quotas": listed["quotas"], "each": each });
    }
    all
}

// -------------------------------------------------------------------------------------------- peers

/// What fails, or answers nothing, once each time it is told to.
#[derive(Default)]
struct Faults(RefCell<Vec<(String, Option<OrreryError>)>>);

impl Faults {
    fn push(&self, fault: &Json) {
        let error = Some(field(fault, "error")).filter(|error| !error.is_null());
        let method = text(field(fault, "method"));
        self.0.borrow_mut().push((method, error.map(thrown)));
    }

    /// Whether `method` answers nothing this time.
    fn ask(&self, method: &str) -> Result<bool> {
        let mut faults = self.0.borrow_mut();
        match faults.iter().position(|(name, _)| name == method) {
            None => Ok(false),
            Some(at) => faults.remove(at).1.map_or(Ok(true), Err),
        }
    }
}

/// The real service, but for its faults and for presence, which is told as a call says.
struct Peers {
    service: JournalPeerService,
    faults: Faults,
    presence: Listeners<PeerChange>,
}

#[async_trait(?Send)]
impl PeerService for Peers {
    async fn register(&self, input: PeerRegistration) -> Result<PeerParticipant> {
        self.service.register(input).await
    }
    async fn advance_generation(&self, input: PeerAdvance) -> Result<PeerParticipant> {
        self.service.advance_generation(input).await
    }
    async fn close(&self, scope_id: &str, participant_id: &str, reason: PeerCloseReason) -> Result<()> {
        self.service.close(scope_id, participant_id, reason).await
    }
    async fn discover(&self, caller: &PeerCaller, page: PeerPageRequest) -> Result<PeerPage<PeerDirectoryEntry>> {
        self.faults.ask("discover")?;
        self.service.discover(caller, page).await
    }
    async fn send(&self, caller: &PeerCaller, input: PeerSendInput) -> Result<PeerSendResult> {
        self.service.send(caller, input).await
    }
    async fn claim(&self, caller: &PeerCaller, options: PeerClaimOptions) -> Result<PeerClaimBatch> {
        self.faults.ask("claim")?;
        self.service.claim(caller, options).await
    }
    async fn confirm(&self, caller: &PeerCaller, claim_id: &str) -> Result<()> {
        self.faults.ask("confirm")?;
        self.service.confirm(caller, claim_id).await
    }
    async fn release(&self, caller: &PeerCaller, claim_id: &str, options: PeerReleaseOptions) -> Result<()> {
        self.service.release(caller, claim_id, options).await
    }
    async fn unacknowledged(&self, caller: &PeerCaller, bounds: PeerBatchBounds) -> Result<PeerUnacknowledged> {
        self.service.unacknowledged(caller, bounds).await
    }
    async fn acknowledge(&self, caller: &PeerCaller, message_ids: &[String]) -> Result<PeerAckResult> {
        self.service.acknowledge(caller, message_ids).await
    }
    async fn wait(&self, caller: &PeerCaller, options: PeerWaitOptions) -> Result<PeerWaitOutcome> {
        self.service.wait(caller, options).await
    }
    async fn participants(&self, scope_id: &str) -> Result<Vec<PeerParticipantSnapshot>> {
        self.faults.ask("participants")?;
        self.service.participants(scope_id).await
    }
    async fn messages(&self, scope_id: &str, filter: PeerMessageFilter) -> Result<PeerPage<PeerMessageRecord>> {
        self.faults.ask("messages")?;
        self.service.messages(scope_id, filter).await
    }
    async fn message(&self, scope_id: &str, message_id: &str) -> Result<Option<PeerMessageRecord>> {
        match self.faults.ask("message")? {
            true => Ok(None),
            false => self.service.message(scope_id, message_id).await,
        }
    }
    async fn cancel(&self, scope_id: &str, message_id: &str, actor: PeerCancelActor) -> Result<()> {
        self.faults.ask("cancel")?;
        self.service.cancel(scope_id, message_id, actor).await
    }
    fn on_change(&self, listener: Rc<dyn Fn(&PeerChange)>) -> Subscription {
        self.service.on_change(listener)
    }
    fn on_presence_change(&self, listener: Rc<dyn Fn(&PeerChange)>) -> Option<Subscription> {
        Some(self.presence.subscribe(move |change| listener(change)))
    }
}

/// The runs there are, as the call last said.
#[derive(Clone)]
struct Runs(Rc<RefCell<Json>>);

#[async_trait(?Send)]
impl ResourceResolver for Runs {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        let runs = self.0.borrow();
        let run = field(&runs, run_id);
        match field(run, "error") {
            Json::Null if run.is_null() || is(run, "unknown") => Ok(None),
            Json::Null => Ok(Some(RunFacts {
                workflow_id: text(field(run, "workflowId")),
                parent_run_id: field(run, "parentRunId").as_str().map(str::to_owned),
                started_by: field(run, "startedBy").as_str().map(str::to_owned),
                ..RunFacts::default()
            })),
            error => Err(thrown(error)),
        }
    }
    async fn input_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _: &str) -> bool {
        false
    }
}

/// A daemon whose runs' steps talk to each other.
struct PeerDaemon {
    world: World,
    runs: Runs,
    peers: Rc<Peers>,
    model: PeersModel,
    main: Rc<Tables>,
    reader: Rc<Tables>,
    changes: Rc<RefCell<Vec<PeersChange>>>,
    _listening: Subscription,
}

impl PeerDaemon {
    fn new(input: &Json) -> PeerDaemon {
        let world = World::new(input);
        let clock: Rc<dyn Clock> = Rc::new(world.clock.clone());
        let runs = Runs(Rc::new(RefCell::new(field(input, "runs").clone())));
        let mut options = JournalPeerServiceOptions::new(Rc::new(InMemoryMailboxJournal::new(clock.clone())));
        options.clock = clock.clone();
        options.limits = Some(from_value(field(input, "limits").clone()).unwrap());
        options.presence = Some(Rc::new(|participant, facts| {
            let presence = match () {
                () if facts.waiting => PeerPresence::Listening,
                () if participant.label.starts_with('B') => PeerPresence::Busy,
                () => PeerPresence::Idle,
            };
            Box::pin(async move { Ok(presence) })
        }));
        options.artifact_visible = Some(Rc::new(|artifact, _| {
            Box::pin(async move { Ok(!artifact.artifact_id.starts_with("hidden")) })
        }));
        let peers = Rc::new(Peers {
            service: JournalPeerService::new(options),
            faults: Faults::default(),
            presence: Listeners::new(),
        });
        let (heard, looked_up) = (world.heard.clone(), runs.clone());
        let run: PeerRunLookup = Rc::new(move |run_id| {
            let runs = looked_up.clone();
            Box::pin(async move {
                let facts = runs.run(&run_id).await?;
                Ok(facts.map(|facts| PeerRunFacts {
                    parent_run_id: facts.parent_run_id,
                }))
            })
        });
        let model = peers_model(PeersModelOptions {
            now: Some(Rc::new(move || clock.iso_now())),
            warn: Some(Rc::new(move |message| {
                heard.log.borrow_mut().push(json!(["warn", message]));
            })),
            max_cached_roots: field(input, "maxCachedRoots").as_u64().map(|most| most as usize),
            ..PeersModelOptions::new(peers.clone(), run)
        });
        let (scopes, threads, bounds) = (
            model.clone(),
            field(input, "threads").clone(),
            field(input, "groupBounds").clone(),
        );
        let principals = principal_peers_model(PrincipalPeersOptions {
            service: peers.clone(),
            scope_of: Rc::new(move |run_id| {
                let model = scopes.clone();
                Box::pin(async move { model.scope_of(&run_id).await })
            }),
            thread_owner: Rc::new(move |thread| {
                let owner = field(&threads, &thread).as_str().map(str::to_owned);
                Box::pin(async move { Ok(owner) })
            }),
            group_bound: Some(Rc::new(move |group| field(&bounds, group).as_i64())),
        });
        let table = |control: bool| {
            let sources = PeersMethodSources {
                peers: model.clone(),
                control,
                steer: None,
                principals: control.then(|| principals.clone()),
            };
            Rc::new(guard(peers_methods(sources), Rc::new(runs.clone())))
        };
        let changes = Rc::<RefCell<Vec<PeersChange>>>::default();
        let told = changes.clone();
        PeerDaemon {
            main: table(true),
            reader: table(false),
            _listening: (model.changes()).on_change(Rc::new(move |change| told.borrow_mut().push(change.clone()))),
            world,
            runs,
            peers,
            model,
            changes,
        }
    }

    /// Answer one who may read every run.
    async fn read(&self, method: &str, params: Json) -> Json {
        let call = json!({ "who": "casey", "method": method, "params": params });
        ask(self, &call, 0).await["result"].take()
    }
}

/// `value[name]` as a `T`, when it is there.
fn some<T: DeserializeOwned>(value: &Json, name: &str) -> Option<T> {
    value.get(name).map(|found| from_value(found.clone()).unwrap())
}

#[track_caller]
fn need<T: DeserializeOwned>(value: &Json, name: &str) -> T {
    some(value, name).unwrap_or_else(|| panic!("no {name}: {value}"))
}

fn registration(input: &Json) -> PeerRegistration {
    PeerRegistration {
        scope: need(input, "scope"),
        binding: need(input, "binding"),
        groups: need(input, "groups"),
        role: some(input, "role"),
        label: need(input, "label"),
        owner_principal_id: need(input, "ownerPrincipalId"),
        attempt: need(input, "attempt"),
        can: need(input, "can"),
        delivery_mode: need(input, "deliveryMode"),
        steer: need(input, "steer"),
        inbox_turns: need(input, "inboxTurns"),
        bridged: some(input, "bridged"),
        limits: None,
        max_participants: None,
    }
}

#[async_trait(?Send)]
impl Daemon for PeerDaemon {
    fn world(&self) -> &World {
        &self.world
    }

    fn tables(&self, reader: bool) -> Rc<Tables> {
        if reader { self.reader.clone() } else { self.main.clone() }
    }

    async fn perform(&self, act: &str, call: &Json) -> Result<Json> {
        let (service, input) = (&self.peers.service, field(call, "input"));
        let caller = || {
            let caller = field(call, "as");
            PeerCaller {
                scope_id: need(caller, "scopeId"),
                participant_id: need(caller, "participantId"),
                generation: need(caller, "generation"),
            }
        };
        Ok(match act {
            "register" => {
                let registered = service.register(registration(input)).await?;
                json!({ "participantId": registered.participant_id, "generation": registered.generation })
            }
            "advance" => {
                let advance = PeerAdvance {
                    scope_id: need(input, "scopeId"),
                    participant_id: need(input, "participantId"),
                    attempt: need(input, "attempt"),
                    delivery_mode: need(input, "deliveryMode"),
                };
                json!({ "generation": service.advance_generation(advance).await?.generation })
            }
            "close" => {
                let (scope, who) = (text(field(input, "scopeId")), text(field(input, "participantId")));
                service.close(&scope, &who, need(input, "reason")).await?;
                Json::Null
            }
            "send" => {
                let message = PeerSendInput {
                    to: need(input, "to"),
                    body: need(input, "body"),
                    kind: some(input, "kind"),
                    priority: some(input, "priority"),
                    intent: some(input, "intent"),
                    in_reply_to: some(input, "inReplyTo"),
                    thread_id: some(input, "threadId"),
                    artifact_refs: some(input, "artifactRefs").unwrap_or_default(),
                    idempotency_key: need(input, "idempotencyKey"),
                };
                let sent = service.send(&caller(), message).await?;
                json!({
                    "messageId": sent.message_id,
                    "replayed": sent.replayed,
                    "recipients": sent.recipients,
                    "expiresAt": sent.expires_at,
                })
            }
            "claim" => {
                let options = PeerClaimOptions {
                    max_messages: some(call, "max"),
                    ..PeerClaimOptions::via(PeerDeliveredVia::Tools)
                };
                let claimed = service.claim(&caller(), options).await?;
                match claimed.claim_id {
                    None => json!({ "messages": claimed.messages.len() }),
                    Some(id) => json!({ "claimId": id, "messages": claimed.messages.len() }),
                }
            }
            "confirm" => {
                service.confirm(&caller(), &text(field(call, "claimId"))).await?;
                Json::Null
            }
            "release" => {
                let options = PeerReleaseOptions {
                    may_have_reached: is(field(call, "options"), "mayHaveReached"),
                    unused: false,
                };
                service
                    .release(&caller(), &text(field(call, "claimId")), options)
                    .await?;
                Json::Null
            }
            "sweep" => json!(service.sweep(&text(field(call, "scopeId"))).await?),
            "presence" => {
                self.peers.presence.emit(&PeerChange {
                    scope_id: need(call, "scopeId"),
                    seq: need(call, "seq"),
                });
                Json::Null
            }
            "run" => {
                self.runs.0.borrow_mut()[text(field(call, "runId"))] = field(call, "facts").clone();
                Json::Null
            }
            "break" => {
                self.peers.faults.push(field(call, "fault"));
                Json::Null
            }
            other => panic!("no act {other}"),
        })
    }

    /// Let every change find its run, and say who of the cast may be told of it.
    async fn settle(&self) {
        orrery_testkit::settle().await;
        for PeersChange { run_id, seq, presence } in self.changes.take() {
            let params = json!({ "runId": run_id, "seq": seq });
            let mut may = Vec::new();
            for (name, who) in &self.world.principals {
                let allowed = self.main.authorizer.allows_notification(who, PEERS_CHANGED, &params);
                if allowed.await.unwrap_or(false) {
                    may.push(name);
                }
            }
            let line = json!([run_id, seq, presence, may]);
            self.world.heard.told.borrow_mut().push(line);
        }
    }

    /// Every read of every run, as one who may read them all.
    async fn end(&self) -> Json {
        self.peers.faults.0.take();
        let mut all = json!({});
        let runs = self.runs.0.borrow().clone();
        for (run_id, _) in members(&runs) {
            let root = self.model.changes().root_of(run_id).await.ok().flatten();
            let mut read = vec![json!(root)];
            if root.as_ref() == Some(run_id) {
                let page = json!({ "runId": run_id, "limit": 200 });
                let messages = self.read("peers.messages.list", page).await["messages"].take();
                let mut bodies = Vec::new();
                for message in messages.as_array().unwrap() {
                    let one = json!({ "runId": run_id, "messageId": message["messageId"] });
                    bodies.push(self.read("peers.messages.get", one).await["message"]["body"].take());
                }
                read.push(self.read("peers.participants.list", json!({ "runId": run_id })).await);
                read.push(messages);
                read.push(json!(bodies));
            }
            all[run_id] = json!(read);
        }
        all
    }
}

// ------------------------------------------------------------------------------------------- memory

/// `value` with each object's keys in order, but for an error's details. An entry's own order differs:
/// in TypeScript it is how the entry came about, here it is the schema's.
fn in_order(value: Json) -> Json {
    match value {
        Json::Array(items) => items.into_iter().map(in_order).collect(),
        Json::Object(mut fields) => {
            fields.sort_keys();
            let ordered = fields.into_iter().map(|(key, value)| {
                let value = if key == "details" { value } else { in_order(value) };
                (key, value)
            });
            Json::Object(ordered.collect())
        }
        plain => plain,
    }
}

const WORKSPACE: &str = "6f1c2a3b-4d5e-4f60-8a7b-9c0d1e2f3a4b";
const REPO: &str = "github.com/acme/widgets";

/// The workspace's journal and its counters, but for their faults.
struct Memories(Rc<dyn MemoryJournal>, Rc<Faults>);
struct Counters(Rc<dyn MemoryUsageLog>, Rc<Faults>);

#[async_trait(?Send)]
impl MemoryJournal for Memories {
    async fn append(&self, id: &str, input: MemoryEventInput, options: MemoryAppendOptions) -> Result<MemoryEvent> {
        self.1.ask("append")?;
        self.0.append(id, input, options).await
    }
    async fn append_consolidation(
        &self,
        id: &str,
        input: MemoryEventInput,
        options: MemoryAppendOptions,
    ) -> Result<UniqueAppend<MemoryEvent>> {
        self.0.append_consolidation(id, input, options).await
    }
    async fn read(&self, id: &str) -> Result<Vec<MemoryEvent>> {
        self.1.ask("read")?;
        self.0.read(id).await
    }
    async fn state(&self, id: &str) -> Result<MemoryState> {
        self.1.ask("state")?;
        self.0.state(id).await
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.0.list().await
    }
    async fn purge(&self, id: &str, entry_id: &str) -> Result<usize> {
        self.1.ask("purge")?;
        self.0.purge(id, entry_id).await
    }
    fn usage(&self) -> Rc<dyn MemoryUsageLog> {
        Rc::new(Counters(self.0.usage(), self.1.clone()))
    }
}

#[async_trait(?Send)]
impl MemoryUsageLog for Counters {
    async fn read(&self, id: &str) -> Result<MemoryUsageCounts> {
        self.1.ask("read")?;
        self.0.read(id).await
    }
    async fn record(&self, id: &str, entry_ids: &[String], at: &str, live: &IndexSet<String>) -> Result<()> {
        self.0.record(id, entry_ids, at, live).await
    }
    async fn forget(&self, id: &str, entry_id: &str) -> Result<()> {
        self.0.forget(id, entry_id).await
    }
    async fn declines(&self, id: &str) -> Result<MemoryPinDeclines> {
        self.1.ask("declines")?;
        self.0.declines(id).await
    }
    async fn decline(
        &self,
        id: &str,
        entry_id: &str,
        decline: MemoryPinDecline,
        live: &IndexSet<String>,
    ) -> Result<()> {
        self.1.ask("decline")?;
        self.0.decline(id, entry_id, decline, live).await
    }
}

/// A daemon that keeps project memory, with real credentials.
struct MemoryDaemon {
    world: World,
    credentials: Rc<CredentialStore>,
    repo: Rc<RefCell<Option<String>>>,
    journal: Rc<dyn MemoryJournal>,
    faults: Rc<Faults>,
    service: MemoryService,
    main: Rc<Tables>,
    reader: Rc<Tables>,
    _home: TempDir,
    _listening: Vec<Subscription>,
}

fn actor_of(who: &Principal) -> MutationActor {
    MutationActor {
        credential_id: who.credential_id.clone(),
        ..actor(&who.id)
    }
}

impl MemoryDaemon {
    async fn open(input: &Json) -> MemoryDaemon {
        let mut world = World::new(&json!({}));
        world.cast = field(input, "cast").clone();
        let clock: Rc<dyn Clock> = Rc::new(world.clock.clone());
        let credentials = Rc::new(CredentialStore::with(None, clock.clone()).unwrap());
        for (who, cast) in members(field(input, "cast")) {
            let issue = field(cast, "issue");
            let holder = match issue {
                Json::Null => principal_of_cast(cast),
                issue => {
                    let options = IssueOptions {
                        principal: need(issue, "principal"),
                        preset: some(issue, "preset"),
                        permissions: some(issue, "permissions"),
                        scope: some(issue, "scope"),
                        ..IssueOptions::default()
                    };
                    let issued = credentials.issue(options).await.unwrap();
                    credentials.current(&issued.credential.id).unwrap()
                }
            };
            world.principals.insert(who.clone(), holder);
        }
        let stores = memory_stores(Some(clock.clone()));
        for (who, run_id) in [("owner", "run_owner"), ("reader", "run_reader"), ("local", "run_local")] {
            let inputs = json!({
                "runId": run_id, "workflowId": "wf", "workflowVersion": "1", "vars": {},
                "sensitiveNames": [], "secrets": [],
            });
            let inputs = ExecutionInputs::parse(&inputs).unwrap();
            stores.execution.put_inputs(inputs).await.unwrap();
            let created = json!({ "type": "run.created", "runId": run_id, "payload": {
                "workflowId": "wf", "workflowVersion": "1", "vars": {},
                "workspace": { "hostId": "local", "cwd": "/w" }, "actor": actor_of(&world.principals[who]),
            } });
            let created: OrreryEventInput = from_value(created).unwrap();
            stores.events.append(created).await.unwrap();
        }
        let repo = Rc::new(RefCell::new(is(input, "repo").then(|| REPO.to_owned())));
        let named = repo.clone();
        let repo_now: Rc<dyn Fn() -> Option<String>> = Rc::new(move || named.borrow().clone());
        let (journal, faults) = (stores.memory.clone().unwrap(), Rc::<Faults>::default());
        let dir = TempDir::new().unwrap();
        let (home, home_clock) = (dir.path().join("home"), clock.clone());
        let home: OpenHome = Rc::new(move || {
            let (home, clock) = (home.to_str().unwrap().to_owned(), home_clock.clone());
            Box::pin(async move {
                let options = UserMemoryHomeOptions {
                    clock: Some(clock),
                    privacy: private_home::privacy(),
                    ..UserMemoryHomeOptions::default()
                };
                open_user_memory_home(&home, "local-owner", options).await
            })
        });
        let options = MemoryServiceOptions {
            events: stores.events.clone(),
            execution: stores.execution.clone(),
            workspace: WORKSPACE.to_owned(),
            repo: Some(repo_now.clone()),
            people: memory_people((!is(input, "loopback")).then(|| credentials.clone())),
            home: is(input, "home").then_some(home),
            clock: Some(clock.clone()),
        };
        let service = MemoryService::new(Rc::new(Memories(journal.clone(), faults.clone())), options).unwrap();
        let mut options = MemoryModelOptions::new(service.clone(), WORKSPACE, repo_now);
        options.now = Some(Rc::new(move || clock.iso_now()));
        if let Some(secrets) = some::<Vec<Json>>(input, "secrets") {
            options.secrets = Some(Rc::new(move || secrets.clone()));
        }
        if let Some(settings) = input.get("promotion") {
            let settings = MemoryPromotionSettings {
                pin_kinds: need(settings, "pinKinds"),
                pin_confirmations: need(settings, "pinConfirmations"),
                pin_reads: need(settings, "pinReads"),
                fade_days: need(settings, "fadeDays"),
            };
            options.promotion = Some(Rc::new(move || settings.clone()));
        }
        let model = memory_model(options);
        let listening = world.principals.iter().map(|(who, holder)| {
            let actor = (!is(field(&world.cast, who), "nobody")).then(|| actor_of(holder));
            let (heard, who) = (world.heard.clone(), who.clone());
            let feed = model.changes_for(Rc::new(move || actor.clone()));
            feed(Rc::new(move |_, change| {
                heard.told.borrow_mut().push(json!([who, change]));
            }))
        });
        let table = |control| Rc::new(guard(memory_methods(&model, control), Rc::new(NoResources)));
        MemoryDaemon {
            _listening: listening.collect(),
            main: table(true),
            reader: table(false),
            _home: dir,
            world,
            credentials,
            repo,
            journal,
            faults,
            service,
        }
    }

    /// `text` with each credential by who has it, for its id is random.
    fn credentialless(&self, mut text: String) -> String {
        for (who, holder) in &self.world.principals {
            if let Some(id) = &holder.credential_id {
                text = text.replace(&format!("\"{id}\""), &format!("\"({who}'s)\""));
            }
        }
        text
    }
}

#[async_trait(?Send)]
impl Daemon for MemoryDaemon {
    fn world(&self) -> &World {
        &self.world
    }

    fn tables(&self, reader: bool) -> Rc<Tables> {
        if reader { self.reader.clone() } else { self.main.clone() }
    }

    async fn perform(&self, act: &str, call: &Json) -> Result<Json> {
        let place = MemorySessionPlace {
            workspace: WORKSPACE.to_owned(),
            repo: self.repo.borrow().clone(),
        };
        let run = some::<String>(call, "run").unwrap_or_default();
        Ok(match act {
            "propose" => {
                let note = field(call, "note");
                let note = MemoryNote {
                    kind: need(note, "kind"),
                    text: need(note, "text"),
                    why: some(note, "why"),
                    topic: some(note, "topic"),
                };
                let options = MemoryAppendOptions::default();
                let proposed = self
                    .service
                    .propose_from_run(&run, "claude-code", &place, note, options);
                json!({ "entry": to_value(&proposed.await?) })
            }
            "brief" => {
                let limits = MemoryBriefLimits {
                    allow_private: true,
                    ..MemoryBriefLimits::default()
                };
                self.service.brief_for_run(&run, &place, limits).await?;
                Json::Null
            }
            "journal" => {
                let event: MemoryEventInput = from_value(field(call, "event").clone()).unwrap();
                let options = MemoryAppendOptions::default();
                self.journal.append(WORKSPACE, event, options).await?;
                Json::Null
            }
            "revoke" => {
                let holder = &self.world.principals[&text(field(call, "who"))];
                json!(
                    self.credentials
                        .revoke(holder.credential_id.as_deref().unwrap())
                        .await?
                )
            }
            "repo" => {
                self.repo.replace(field(call, "repo").as_str().map(str::to_owned));
                Json::Null
            }
            "break" => {
                self.faults.push(field(call, "fault"));
                Json::Null
            }
            other => panic!("no act {other}"),
        })
    }

    /// Say who of those that hear of a change may be told.
    async fn settle(&self) {
        let mut told = self.world.heard.told.take();
        for line in &mut told {
            let who = &self.world.principals[line[0].as_str().unwrap()];
            let allowed = (self.main.authorizer).allows_notification(who, MEMORY_CHANGED, &line[1]);
            let allowed = allowed.await.unwrap();
            line.as_array_mut().unwrap().push(json!(allowed));
        }
        self.world.heard.told.replace(told);
    }

    async fn end(&self) -> Json {
        self.faults.0.take();
        let mut all = json!({});
        for who in ["owner", "reader", "local"] {
            let read = |method: &str| ask(self, &json!({ "who": who, "method": method, "params": {} }), 0);
            all[who] = json!([read("memory.list").await, read("memory.digest").await]);
        }
        all
    }
}

// ------------------------------------------------------------------------------------ the comparison

/// Where two values differ first, and how.
fn difference(at: &str, expected: &Json, actual: &Json) -> Option<String> {
    match (expected, actual) {
        (Json::Object(a), Json::Object(b)) => {
            if !a.keys().eq(b.keys()) {
                let keys = |of: &orrery_base::JsonObject| of.keys().cloned().collect::<Vec<_>>().join(",");
                if a.len() != b.len() || !a.keys().all(|key| b.contains_key(key)) {
                    return Some(format!(
                        "{at}: keys {} / {}\n  {expected}\n  {actual}",
                        keys(a),
                        keys(b)
                    ));
                }
                if a.iter().all(|(key, value)| value == &b[key]) {
                    return Some(format!("{at}: order {} / {}", keys(a), keys(b)));
                }
            }
            a.iter()
                .find_map(|(key, value)| difference(&format!("{at}.{key}"), value, &b[key]))
        }
        (Json::Array(a), Json::Array(b)) if a.len() == b.len() => {
            let pairs = a.iter().zip(b).enumerate();
            pairs
                .into_iter()
                .find_map(|(i, (a, b))| difference(&format!("{at}[{i}]"), a, b))
        }
        _ if expected == actual => None,
        _ => Some(format!("{at}:\n  TypeScript {expected}\n  Rust       {actual}")),
    }
}

/// Play every recorded list of `group`, and compare the text of what came of it.
fn answers_as_recorded<F: Future<Output = String>>(group: &str, features: &[&'static str], play: impl Fn(Json) -> F) {
    let _on = only_features(features);
    orrery_testkit::local(async {
        let vectors = concat!(env!("CARGO_MANIFEST_DIR"), "/../../vectors/ui");
        let recorded = std::fs::read_to_string(format!("{vectors}/service.{group}.jsonl")).unwrap();
        assert!(!recorded.is_empty());
        let mut differ = Vec::new();
        for line in recorded.lines() {
            let mut case = parse(line).unwrap();
            let name = text(&case["case"]);
            let expected = stringify(&case["output"]);
            let actual = numbered(&opened(&play(case["input"].take()).await));
            if actual != expected {
                let how = difference("", &parse(&expected).unwrap(), &parse(&actual).unwrap());
                differ.push(format!(
                    "--- {name}\n{}",
                    how.unwrap_or_else(|| "only the text".to_owned())
                ));
            }
        }
        let shown = differ.iter().take(12).cloned().collect::<Vec<_>>().join("\n");
        assert!(differ.is_empty(), "{} differ\n{shown}", differ.len());
    });
}

#[test]
fn views_answer_made_up_calls_as_the_typescript_does() {
    answers_as_recorded("views", &["agent-ui"], async |input| {
        stringify(&walk(&ViewDaemon::new(&input), &input).await)
    });
}

const COLLABORATION: [&str; 3] = ["project-memory", "peer-collaboration", "coordinator"];

#[test]
fn peers_answer_made_up_calls_as_the_typescript_does() {
    answers_as_recorded("peers", &COLLABORATION, async |input| {
        stringify(&walk(&PeerDaemon::new(&input), &input).await)
    });
}

#[test]
fn memory_answers_made_up_calls_as_the_typescript_does() {
    answers_as_recorded("memory", &COLLABORATION, async |input| {
        let daemon = MemoryDaemon::open(&input).await;
        let played = walk(&daemon, &input).await;
        daemon.service.close();
        daemon.credentialless(stringify(&in_order(played)))
    });
}
