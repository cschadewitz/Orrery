//! The configuration model over real files: the scripts of rust/vectors/config/config-model.rec.mjs and
//! config-model-random.rec.mjs, which config-workspace.mjs there plays and this file's `Stage` mirrors.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_auth::method::params_of;
use orrery_base::{ErrorCode, FakeClock, Json, Listeners, LocalBoxFuture, OrreryError, Result, Subscription, json};
use orrery_config::config_form_schema::describe_config_form_schema;
use orrery_config::config_model::ChangedWorkflow;
use orrery_config::config_schema::describe_config_schema;
use orrery_config::workflow_drafts::DraftRevision;
use orrery_config::{
    Check, ConfigChange, ConfigChangeKind, ConfigGenerationProvider, ConfigModel, ConfigModelOptions, DraftCaller,
};
use orrery_core::workflow::ValidationContext;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_js::string::len;
use orrery_protocol::generated::workflow_drafts::WORKFLOW_DRAFT_METHOD_CONTRACTS;
use orrery_protocol::{
    ConfigApplyParams, ConfigApplyResult, ConfigDocument, ConfigGenerationStatus, ConfigSetParams,
    PermissionsSaveJudgedRuleParams,
};
use orrery_schema::Parse;
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::{TempWorkspace, local};
use orrery_vectors::{Answer, Case, load, recorded_here};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::workspace::{failure, validation_context};

/// A text longer than this is written as its hash.
const LONG: usize = 6000;

fn answer(case: &Case) -> Answer {
    let script: Json = orrery_js::json::parse(&case.input).expect("a script");
    Answer::Output(stringify(&local(play(script))))
}

#[test]
fn the_model_does_what_the_typescript_does() {
    if !recorded_here("config/config-model") {
        return;
    }
    load("config/config-model.scripts").check_values(answer);
}

#[test]
fn made_up_edits_are_previewed_alike() {
    if !recorded_here("config/config-model-random") {
        return;
    }
    load("config/config-model-random.previews").check_values(answer);
}

#[test]
fn made_up_documents_have_the_same_rules_in_force() {
    if !recorded_here("config/config-model-random") {
        return;
    }
    load("config/config-model-random.views").check_values(answer);
}

#[test]
fn changes_of_plain_language_rules_ask_for_the_same_authority() {
    if !recorded_here("config/config-model-random") {
        return;
    }
    load("config/config-model-random.judged").check_values(answer);
}

#[test]
fn made_up_stories_end_the_same() {
    if !recorded_here("config/config-model-random") {
        return;
    }
    load("config/config-model-random.stories").check_values(answer);
}

type Tree = BTreeMap<String, Json>;
type Activation = (ConfigGenerationStatus, Vec<ChangedWorkflow>);

struct Stage {
    dir: String,
    clock: Rc<FakeClock>,
    model: OnceCell<Rc<ConfigModel>>,
    provider: RefCell<Json>,
    generation: Cell<usize>,
    activations: Listeners<Activation>,
    listeners: RefCell<HashMap<String, Subscription>>,
    log: RefCell<Vec<Json>>,
    counts: RefCell<HashMap<String, usize>>,
    /// What the step in hand says happens at a check.
    on: RefCell<Json>,
    seen: RefCell<Tree>,
    last: RefCell<HashMap<String, Json>>,
}

async fn play(script: Json) -> Json {
    let (_top, stage) = set_up(&script);
    let out: Json = stage.clone().played(list(&script["steps"]), false).await.into();
    shown(&out, &stage.dir)
}

/// The folder of a script and the model over it, before its first step.
fn set_up(script: &Json) -> (TempWorkspace, Rc<Stage>) {
    let top = TempWorkspace::new();
    let dir = top.join("work");
    fs::create_dir(&dir).expect("a folder");
    let dir = dir.to_str().expect("a path").to_owned();
    // 2026-01-02T03:04:05.006Z
    let clock = Rc::new(FakeClock::at(1_767_323_045_006));
    let stage = Rc::new(Stage {
        dir: dir.clone(),
        clock: clock.clone(),
        model: OnceCell::new(),
        provider: RefCell::new(script.get("provider").cloned().unwrap_or_default()),
        generation: Cell::new(1),
        activations: Listeners::new(),
        listeners: RefCell::default(),
        log: RefCell::default(),
        counts: RefCell::default(),
        on: RefCell::new(json!({})),
        seen: RefCell::default(),
        last: RefCell::default(),
    });
    stage.put(script.get("files"));
    *stage.seen.borrow_mut() = tree(&dir);
    let path = |name: &str| Some(stage.named(script.get("paths")?.get(name)?.as_str()?));
    let model = ConfigModel::new(ConfigModelOptions {
        config_file: path("configFile"),
        permissions_file: path("permissionsFile"),
        config_dir: dir,
        generations: script
            .get("provider")
            .map(|_| Rc::new(Provider(Rc::downgrade(&stage))) as Rc<dyn ConfigGenerationProvider>),
        clock: Some(clock),
    });
    assert!(stage.model.set(model).is_ok());
    (top, stage)
}

fn list(steps: &Json) -> Vec<Json> {
    steps.as_array().cloned().unwrap_or_default()
}

impl Stage {
    fn model(&self) -> &Rc<ConfigModel> {
        self.model.get().expect("the model")
    }

    fn named(&self, text: &str) -> String {
        text.replace("<dir>", &self.dir)
    }

    fn put(&self, files: Option<&Json>) {
        for (path, content) in files.and_then(Json::as_object).into_iter().flatten() {
            let at = Path::new(&self.dir).join(path);
            if content.is_null() {
                match fs::symlink_metadata(&at) {
                    Ok(there) if there.is_dir() => fs::remove_dir_all(&at).expect("a folder removed"),
                    Ok(_) => fs::remove_file(&at).expect("a file removed"),
                    Err(_) => {}
                }
                continue;
            }
            fs::create_dir_all(at.parent().expect("a folder")).expect("folders");
            let text = |key: &str| content.get(key).and_then(Json::as_str);
            if let Some(content) = content.as_str() {
                fs::write(&at, self.named(content)).expect("a file");
            } else if content.get("folder").is_some() {
                fs::create_dir_all(&at).expect("a folder");
            } else if let Some(target) = text("link") {
                link_to(&self.named(target), &at);
            } else if let Some(hex) = text("hex") {
                fs::write(&at, bytes(hex)).expect("a file");
            } else {
                fs::write(&at, self.named(text("private").expect("a file's content"))).expect("a file");
                make_private(&at);
            }
        }
    }

    /// What changed since the last time.
    fn wrote(&self) -> Json {
        let now = tree(&self.dir);
        let before = self.seen.replace(now.clone());
        let mut out = serde_json::Map::new();
        for path in before.keys().filter(|path| !now.contains_key(*path)) {
            out.insert(path.clone(), Json::Null);
        }
        for (path, content) in now {
            if before.get(&path) != Some(&content) {
                out.insert(path, content);
            }
        }
        out.into()
    }

    /// The locks and the half-written files there are.
    fn under_way(&self) -> Vec<String> {
        let mut names = Vec::new();
        under(Path::new(&self.dir), "", &mut |path, _| {
            if path.ends_with(".lock") {
                names.push(path.to_owned());
            } else if let Some(stem) = path.strip_suffix(&format!(".{}.tmp", std::process::id())) {
                names.push(format!("{stem}.<pid>.tmp"));
            } else if path.ends_with(".tmp") {
                names.push(path.to_owned());
            }
        });
        names.sort();
        names
    }

    fn note(&self, entry: impl Into<Json>) {
        self.log.borrow_mut().push(entry.into());
    }

    fn provider(&self, name: &str) -> Option<Json> {
        self.provider.borrow().get(name).cloned()
    }

    fn change_provider(&self, change: &Json) {
        let mut provider = self.provider.borrow_mut();
        let provider = provider.as_object_mut().expect("a provider");
        provider.extend(change.as_object().expect("a change").clone());
    }

    /// Notes that something was asked, and does what the step says happens then.
    async fn asked(self: Rc<Self>, what: &'static str) -> Result<()> {
        let count = {
            let mut counts = self.counts.borrow_mut();
            let count = counts.entry(what.to_owned()).or_default();
            *count += 1;
            *count
        };
        let mut entry = vec![what.to_owned()];
        entry.extend(self.under_way());
        self.note(entry);
        let then = {
            let on = self.on.borrow();
            on.get(format!("{what}:{count}")).or_else(|| on.get(what)).cloned()
        };
        let Some(then) = then else { return Ok(()) };
        self.put(then.get("files"));
        if let Some(change) = then.get("provider") {
            self.change_provider(change);
        }
        if let Some(steps) = then.get("steps") {
            self.clone().played(list(steps), true).await;
        }
        match then.get("refuse").and_then(Json::as_str) {
            Some(refusal) => Err(OrreryError::plain(refusal)),
            None => Ok(()),
        }
    }

    fn check(self: &Rc<Self>, what: &'static str) -> Check {
        let stage = self.clone();
        Rc::new(move || Box::pin(stage.clone().asked(what)))
    }

    fn resolved(&self, value: &Json) -> Json {
        match value {
            Json::String(text) => match text.strip_prefix('<').and_then(|text| text.strip_suffix('>')) {
                Some(reference) if reference.contains('.') => {
                    let (call, path) = reference.split_once('.').expect("a reference");
                    if call == "now" {
                        return self.revision_now(read(&path.into())).into();
                    }
                    let last = self.last.borrow();
                    let from = last.get(call).unwrap_or(&Json::Null);
                    path.split('.').fold(from, |from, key| &from[key]).clone()
                }
                _ => self.named(text).into(),
            },
            Json::Array(items) => items.iter().map(|item| self.resolved(item)).collect(),
            Json::Object(map) => match map.get("times").and_then(Json::as_u64) {
                Some(times) => map["repeat"].as_str().expect("a text").repeat(times as usize).into(),
                None => map
                    .iter()
                    .map(|(key, value)| (key.clone(), self.resolved(value)))
                    // What an earlier call did not give is not there.
                    .filter(|(key, value)| !value.is_null() || map[key].is_null())
                    .collect(),
            },
            other => other.clone(),
        }
    }

    fn revision_now(&self, document: ConfigDocument) -> String {
        match fs::read(self.model().path_of(document)) {
            Ok(bytes) => sha256_hex(String::from_utf8_lossy(&bytes).as_bytes()),
            Err(_) => String::new(),
        }
    }

    /// Plays the steps, and gives what is written down of each.
    fn played(self: Rc<Self>, steps: Vec<Json>, inside: bool) -> LocalBoxFuture<'static, Vec<Json>> {
        Box::pin(async move {
            let mut out = Vec::new();
            for step in steps {
                self.clock.advance(1000);
                let name = |key: &str| step.get(key).and_then(Json::as_str).map(str::to_owned);
                if step.get("files").is_some() {
                    self.put(step.get("files"));
                    self.wrote();
                } else if let Some(change) = step.get("provider") {
                    self.change_provider(change);
                } else if let Some(name) = name("listen") {
                    let (stage, heard) = (Rc::downgrade(&self), name.clone());
                    let subscription = self.model().on_change(move |change| {
                        let stage = stage.upgrade().expect("the stage");
                        stage.note(json!({ "heard": heard, "change": told_of(change) }));
                    });
                    self.listeners.borrow_mut().insert(name, subscription);
                } else if let Some(name) = name("silence") {
                    let subscription = self.listeners.borrow_mut().remove(&name);
                    subscription.expect("a listener").end();
                } else {
                    let above = (self.log.take(), self.counts.take());
                    let on = self.on.replace(step.get("on").cloned().unwrap_or_else(|| json!({})));
                    let name = name("call");
                    let mut entry = json!({ "call": name.as_deref().unwrap_or("activated") });
                    let done = match &name {
                        Some(name) => self.clone().call(name, &step).await,
                        None => self.activated(&step["activated"]).await.map(|()| Json::Null),
                    };
                    match done {
                        Ok(Json::Null) => {}
                        Ok(result) => {
                            entry["result"] = told(&result, "");
                            self.last.borrow_mut().insert(name.unwrap_or_default(), result);
                        }
                        Err(error) => entry["error"] = failure(&error),
                    }
                    entry["log"] = self.log.take().into();
                    entry["wrote"] = self.wrote();
                    (*self.log.borrow_mut(), *self.counts.borrow_mut()) = above;
                    *self.on.borrow_mut() = on;
                    // A step inside a call is told of where it happened.
                    if inside {
                        self.note(entry);
                    } else {
                        out.push(entry);
                    }
                }
            }
            out
        })
    }

    async fn activated(&self, step: &Json) -> Result<()> {
        let saved = self.model().read(ConfigDocument::Config).await?;
        let raw = saved.parsed.filter(|parsed| !parsed.is_null());
        let raw = raw.unwrap_or_else(|| json!({}));
        self.activate(raw, &self.revision_now(ConfigDocument::Config), step.get("workflows"));
        Ok(())
    }

    fn activate(&self, raw: Json, revision: &str, workflows: Option<&Json>) {
        self.generation.set(self.generation.get() + 1);
        self.change_provider(&json!({ "config": raw, "revision": revision }));
        let workflows = list(workflows.unwrap_or(&Json::Null));
        let workflows = workflows.iter().map(|workflow| ChangedWorkflow {
            id: read(&workflow["id"]),
            version: read(&workflow["version"]),
            removed: workflow.get("removed").and_then(Json::as_bool),
        });
        let activation = (self.status_of(Some(&raw), revision), workflows.collect());
        self.activations.emit(&activation);
    }

    fn status_of(&self, raw: Option<&Json>, revision: &str) -> ConfigGenerationStatus {
        let active = self.provider("revision").unwrap_or_default();
        let by_revision = match raw {
            None => "invalid",
            Some(_) if active == revision => "active",
            Some(_) => "pending",
        };
        read(&json!({
            "savedRevision": revision,
            "activeRevision": active,
            "activeGeneration": format!("{:08}-1111-4111-8111-111111111111", self.generation.get()),
            "state": self.provider("state").unwrap_or_else(|| by_revision.into()),
            "restartRequired": self.provider("restartRequired").unwrap_or_else(|| json!([])),
        }))
    }

    /// What one step's call answers.
    async fn call(self: Rc<Self>, name: &str, step: &Json) -> Result<Json> {
        let params = self.resolved(step.get("params").unwrap_or(&json!({})));
        let checks = step
            .get("checks")
            .cloned()
            .unwrap_or_else(|| json!(["authorize", "judged"]));
        let given = |what: &'static str| {
            let named = checks.as_array().expect("names").iter().any(|check| check == what);
            named.then(|| self.check(what))
        };
        let (authorize, judged) = (given("authorize"), given("judged"));
        let model = self.model();
        let document = || read(&params["document"]);
        match name {
            "get" => {
                let flat_schema = params.get("flatSchema") != Some(&Json::Bool(false));
                answered(model.get(authorize, flat_schema).await)
            }
            "set" => answered(model.set(ConfigSetParams::parse(&params)?, authorize, judged).await),
            "apply" => answered(model.apply(ConfigApplyParams::parse(&params)?, authorize).await),
            "saveJudgedRule" => {
                let params = PermissionsSaveJudgedRuleParams::parse(&params)?;
                answered(model.save_judged_rule(params, authorize).await)
            }
            "read" => answered(model.read(document()).await),
            "announce" => model.announce(document()).await.map(|()| Json::Null),
            "operatorStatus" => answered(model.operator_status().await),
            "about" => Ok(json!({
                "config": model.path_of(ConfigDocument::Config),
                "permissions": model.path_of(ConfigDocument::Permissions),
                "canApply": model.can_apply(),
            })),
            draft => {
                self.draft_call(draft.strip_prefix("drafts.").expect("a call"), &params)
                    .await
            }
        }
    }

    async fn draft_call(self: &Rc<Self>, name: &str, params: &Json) -> Result<Json> {
        let params = params_of(&WORKFLOW_DRAFT_METHOD_CONTRACTS, &format!("workflowDrafts.{name}")).parse(params)?;
        let caller = DraftCaller {
            principal_id: "casey".to_owned(),
            read: self.check("read"),
            write: self.check("write"),
            instance: None,
        };
        let drafts = &self.model().workflow_drafts;
        let workflow_id = read::<String>(&params["workflowId"]);
        let revision = |workflow_id: String| DraftRevision {
            workflow_id,
            expected_revision: params["expectedRevision"].as_i64().expect("a revision"),
        };
        match name {
            "open" => answered(drafts.open(workflow_id, caller).await),
            "apply" => answered(drafts.apply(revision(workflow_id), read(&params["ops"]), caller).await),
            "review" => answered(drafts.review(revision(workflow_id), caller).await),
            "publish" => {
                let token = read(&params["reviewToken"]);
                answered(drafts.publish(revision(workflow_id), token, caller).await)
            }
            other => panic!("no call {other}"),
        }
    }
}

/// What a schema has accepted, or what this file wrote.
fn read<T: DeserializeOwned>(value: &Json) -> T {
    from_value(value.clone()).expect("what its type holds")
}

fn answered<T: Serialize>(result: Result<T>) -> Result<Json> {
    result.map(|value| to_value(&value))
}

fn told_of(change: &ConfigChange) -> Json {
    let mut out = json!({
        "document": change.document.as_str(),
        "revision": change.revision,
        "path": change.path,
        "at": change.at,
    });
    if let Some(kind) = change.kind {
        out["kind"] = match kind {
            ConfigChangeKind::Saved => "saved",
            ConfigChangeKind::Activated => "activated",
        }
        .into();
    }
    if let Some(generation) = &change.generation {
        out["generation"] = to_value(generation);
    }
    if let Some(workflows) = &change.workflows {
        let view = |workflow: &ChangedWorkflow| {
            let mut out = json!({ "id": workflow.id, "version": workflow.version });
            if let Some(removed) = workflow.removed {
                out["removed"] = removed.into();
            }
            out
        };
        out["workflows"] = workflows.iter().map(view).collect();
    }
    out
}

/// An answer as it is compared: the two descriptions of the schema by whether they are the known ones (their
/// own vectors have them), and what a map keyed by the document's own names holds with its order.
fn told(value: &Json, key: &str) -> Json {
    thread_local! {
        static FLAT_SCHEMA: Json = to_value(&describe_config_schema());
        static FORM_SCHEMA: Json = to_value(&describe_config_form_schema());
    }
    if key == "schema" && FLAT_SCHEMA.with(|schema| schema == value)
        || key == "formSchema" && FORM_SCHEMA.with(|schema| schema == value)
    {
        return "described".into();
    }
    match value {
        value if key == "parsed" => stringify(value).into(),
        Json::Object(map) if key == "agents" => map
            .iter()
            .map(|(id, agent)| json!([id, told(agent, "agent")]))
            .collect(),
        Json::Object(map) => map
            .iter()
            .map(|(name, each)| (name.clone(), told(each, name)))
            .collect(),
        Json::Array(items) => items.iter().map(|each| told(each, "")).collect(),
        other => other.clone(),
    }
}

/// As it is recorded, with the folder's name for its path and hashes for long texts.
fn shown(value: &Json, dir: &str) -> Json {
    let staged = format!(".{}.tmp", std::process::id());
    let unnamed = |text: &str| text.replace(dir, "<dir>").replace(&staged, ".<pid>.tmp");
    match value {
        Json::String(text) => {
            let text = unnamed(text);
            if len(&text) > LONG {
                format!("sha256:{}", sha256_hex(&text)).into()
            } else {
                text.into()
            }
        }
        Json::Array(items) => items.iter().map(|item| shown(item, dir)).collect(),
        Json::Object(map) => map
            .iter()
            .map(|(key, value)| (unnamed(key), shown(value, dir)))
            .collect(),
        other => other.clone(),
    }
}

fn bytes(hex: &str) -> Vec<u8> {
    let pairs = hex.as_bytes().chunks(2);
    pairs
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).expect("ASCII"), 16).expect("hex"))
        .collect()
}

#[cfg(unix)]
fn link_to(target: &str, at: &Path) {
    std::os::unix::fs::symlink(target, at).expect("a link");
}

#[cfg(windows)]
fn link_to(target: &str, at: &Path) {
    std::os::windows::fs::symlink_file(target, at).expect("a link");
}

#[cfg(unix)]
fn make_private(at: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(at, fs::Permissions::from_mode(0o600)).expect("its mode");
}

#[cfg(windows)]
fn make_private(_at: &Path) {}

#[cfg(unix)]
fn is_private(file: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    file.permissions().mode() & 0o077 == 0
}

#[cfg(windows)]
fn is_private(_file: &fs::Metadata) -> bool {
    false
}

/// Every entry below `root` with its path, but for what is in a lock.
fn under(root: &Path, prefix: &str, each: &mut dyn FnMut(&str, &fs::DirEntry)) {
    for entry in fs::read_dir(root.join(prefix)).expect("a folder") {
        let entry = entry.expect("an entry");
        let path = format!("{prefix}{}", entry.file_name().to_str().expect("a name"));
        each(&path, &entry);
        if entry.file_type().expect("its type").is_dir() && !path.ends_with(".lock") {
            under(root, &format!("{path}/"), each);
        }
    }
}

/// Every file and folder below `root`.
fn tree(root: &str) -> Tree {
    let mut out = Tree::new();
    under(Path::new(root), "", &mut |path, entry| {
        let kind = entry.file_type().expect("its type");
        // What is in a lock names its process.
        let content = if path.ends_with(".lock") {
            json!({ "locked": true })
        } else if kind.is_symlink() {
            json!({ "link": fs::read_link(entry.path()).expect("a link").to_str() })
        } else if kind.is_dir() {
            json!({ "folder": true })
        } else {
            let text = String::from_utf8_lossy(&fs::read(entry.path()).expect("a file")).into_owned();
            if is_private(&entry.metadata().expect("its mode")) {
                json!({ "private": text })
            } else {
                text.into()
            }
        };
        out.insert(path.to_owned(), content);
    });
    out
}

/// What the script says of the engine's configuration generations.
struct Provider(Weak<Stage>);

impl Provider {
    fn stage(&self) -> Rc<Stage> {
        self.0.upgrade().expect("the stage")
    }

    fn refusal(&self, method: &str) -> Result<()> {
        let fails = self.stage().provider("fails").unwrap_or_default();
        let Some(refusal) = fails.get(method) else {
            return Ok(());
        };
        let message = refusal["message"].as_str().expect("a message");
        Err(match refusal.get("code") {
            None => OrreryError::plain(message),
            Some(code) => OrreryError::new(read::<ErrorCode>(code), message),
        })
    }
}

fn value(raw: Option<&Json>) -> String {
    raw.map_or_else(|| "nothing".to_owned(), stringify)
}

#[async_trait(?Send)]
impl ConfigGenerationProvider for Provider {
    fn effective_config(&self) -> Json {
        self.stage().note("effectiveConfig");
        self.stage().provider("config").unwrap_or_default()
    }

    fn status(&self, raw: Option<&Json>, revision: &str) -> Result<ConfigGenerationStatus> {
        self.stage().note(json!({ "status": value(raw), "revision": revision }));
        self.refusal("status")?;
        Ok(self.stage().status_of(raw, revision))
    }

    async fn apply(
        &self,
        raw: Option<Json>,
        revision: &str,
        expected_generation: &str,
        validate_only: bool,
        recheck: Check,
    ) -> Result<ConfigApplyResult> {
        let stage = self.stage();
        stage.note(json!({
            "apply": value(raw.as_ref()),
            "revision": revision,
            "expectedGeneration": expected_generation,
            "validateOnly": validate_only,
        }));
        self.refusal("apply")?;
        let answer = |outcome: &str, status: ConfigGenerationStatus, errors: Json| {
            let status = to_value(&status);
            read(&json!({ "outcome": outcome, "status": status, "validation": { "errors": errors } }))
        };
        let status = stage.status_of(raw.as_ref(), revision);
        stage.clone().asked("assets").await?;
        let raw = match (raw, stage.provider("refuses")) {
            (Some(raw), None) => raw,
            // As the engine does, it takes no text that is not YAML.
            (_, errors) => return Ok(answer("invalid", status, errors.unwrap_or_else(|| json!([])))),
        };
        recheck().await?;
        if validate_only {
            return Ok(answer("validated", status, json!([])));
        }
        stage.clone().asked("persist").await?;
        recheck().await?;
        stage.activate(raw.clone(), revision, stage.provider("workflows").as_ref());
        Ok(answer("applied", stage.status_of(Some(&raw), revision), json!([])))
    }

    fn on_change(&self, listener: Box<dyn Fn(&ConfigGenerationStatus, &[ChangedWorkflow])>) -> Subscription {
        let activations = &self.stage().activations;
        activations.subscribe(move |(status, workflows)| listener(status, workflows))
    }

    fn validation_context(&self) -> Option<ValidationContext<'static>> {
        validation_context(&self.stage().provider("context").unwrap_or_else(|| json!({})))
    }

    fn custom_node_types(&self) -> Option<Vec<String>> {
        self.stage().provider("customNodeTypes").map(|types| read(&types))
    }
}
