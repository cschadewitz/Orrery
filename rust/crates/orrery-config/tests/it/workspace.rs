//! Plays the scripts of rust/vectors/config: see workspace.mjs there, which this mirrors.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::method::{DraftInstance, params_of};
use orrery_base::{FakeClock, Json, LocalBoxFuture, OrreryError, Result, Work, json};
use orrery_config::workflow_drafts::{DraftRevision, DryRunSource, WorkflowDraftOptions};
use orrery_config::{Check, ConfigHost, ConfigModel, ConfigModelOptions, DraftCaller, WorkflowDraftService};
use orrery_core::workflow::ValidationContext;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_js::string::len;
use orrery_model::AgentSelector;
use orrery_protocol::generated::workflow_drafts::WORKFLOW_DRAFT_METHOD_CONTRACTS;
use orrery_protocol::{ConfigApplyParams, ConfigApplyResult, ConfigGetResult, ProtocolFault};
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::{TempWorkspace, local};
use orrery_vectors::{Answer, Case};
use serde::Serialize;
use serde::de::DeserializeOwned;

const GENERATION: &str = "11111111-1111-4111-8111-111111111111";
/// A text longer than this is written as its hash.
const LONG: usize = 6000;

pub fn answer(case: &Case) -> Answer {
    let script: Json = orrery_js::json::parse(&case.input).expect("a script");
    Answer::Output(stringify(&local(play(script))))
}

type Tree = BTreeMap<String, Json>;

/// What a check does when it is asked.
type On = Json;

pub struct Stage {
    pub dir: String,
    beside: String,
    clock: Rc<FakeClock>,
    model: Rc<ConfigModel>,
    host: RefCell<Json>,
    drafts: OnceCell<WorkflowDraftService>,
    log: RefCell<Vec<Json>>,
    counts: RefCell<HashMap<String, usize>>,
    seen: RefCell<Tree>,
    last: RefCell<HashMap<String, Json>>,
}

async fn play(script: Json) -> Json {
    let (_top, stage) = set_up(&script).await;
    let mut out = json!({ "steps": stage.clone().played(list(&script["steps"]), false).await });
    if script.get("outside").is_some() {
        out["outside"] = tree(&stage.beside).into_iter().collect();
    }
    stage.shown(&out)
}

/// The folders of a script and the services over them, before its first step.
pub async fn set_up(script: &Json) -> (TempWorkspace, Rc<Stage>) {
    let top = TempWorkspace::new();
    let path = |name: &str| {
        let path = top.join(name);
        fs::create_dir(&path).expect("a folder");
        path.to_str().expect("a path").to_owned()
    };
    let (dir, beside) = (path("work"), path("outside"));
    // 2026-01-02T03:04:05.006Z
    let clock = Rc::new(FakeClock::at(1_767_323_045_006));
    let stage = Rc::new(Stage {
        model: ConfigModel::new(ConfigModelOptions {
            config_dir: dir.clone(),
            clock: Some(clock.clone()),
            ..Default::default()
        }),
        dir,
        beside,
        clock,
        host: RefCell::new(script.get("host").cloned().unwrap_or_else(|| json!({}))),
        drafts: OnceCell::new(),
        log: RefCell::default(),
        counts: RefCell::default(),
        seen: RefCell::default(),
        last: RefCell::default(),
    });
    let drafts = WorkflowDraftService::new(WorkflowDraftOptions {
        base_dir: stage.dir.clone(),
        host: Rc::new(Host(stage.clone())),
        clock: stage.clock.clone(),
    });
    assert!(stage.drafts.set(drafts).is_ok());
    stage.put(&stage.beside, script.get("outside"));
    stage.put(&stage.dir, script.get("files"));
    *stage.seen.borrow_mut() = tree(&stage.dir);
    (top, stage)
}

fn list(steps: &Json) -> Vec<Json> {
    steps.as_array().cloned().unwrap_or_default()
}

impl Stage {
    fn named(&self, text: &str) -> String {
        text.replace("<dir>", &self.dir).replace("<outside>", &self.beside)
    }

    fn put(&self, root: &str, files: Option<&Json>) {
        for (path, content) in files.and_then(Json::as_object).into_iter().flatten() {
            let at = Path::new(root).join(path);
            if content.is_null() {
                match fs::symlink_metadata(&at) {
                    Ok(there) if there.is_dir() => fs::remove_dir_all(&at).expect("a folder removed"),
                    Ok(_) => fs::remove_file(&at).expect("a file removed"),
                    Err(_) => {}
                }
                continue;
            }
            fs::create_dir_all(at.parent().expect("a folder")).expect("folders");
            match content {
                Json::String(text) => fs::write(&at, self.named(text)).expect("a file"),
                folder if folder.get("folder").is_some() => fs::create_dir_all(&at).expect("a folder"),
                link => link_to(&self.named(link["link"].as_str().expect("a target")), &at),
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

    fn note(&self, entry: impl Into<Json>) {
        self.log.borrow_mut().push(entry.into());
    }

    /// How many times this has been asked in this call.
    fn count(&self, what: &str) -> usize {
        let mut counts = self.counts.borrow_mut();
        let count = counts.entry(what.to_owned()).or_default();
        *count += 1;
        *count
    }

    /// Notes that something was asked, and does what the step says happens then.
    async fn asked(self: Rc<Self>, what: &str, on: Option<On>) -> Result<()> {
        let count = self.count(what);
        self.note(what);
        let Some(then) = on
            .as_ref()
            .and_then(|on| on.get(format!("{what}:{count}")).or_else(|| on.get(what)))
        else {
            return Ok(());
        };
        self.put(&self.dir, then.get("files"));
        if let Some(steps) = then.get("steps") {
            self.clone().played(list(steps), true).await;
        }
        match then.get("refuse").and_then(Json::as_str) {
            Some(refusal) => Err(OrreryError::plain(refusal)),
            None => Ok(()),
        }
    }

    fn check(self: &Rc<Self>, what: &'static str, on: Option<&On>) -> Check {
        let (stage, on) = (self.clone(), on.cloned());
        Rc::new(move || Box::pin(stage.clone().asked(what, on.clone())))
    }

    fn resolved(&self, value: &Json) -> Json {
        match value {
            Json::String(text) => match text.strip_prefix('<').and_then(|text| text.strip_suffix('>')) {
                Some(reference) if reference.contains('.') => {
                    let (call, field) = reference.split_once('.').expect("a reference");
                    let last = self.last.borrow();
                    last.get(call)
                        .and_then(|last| last.get(field))
                        .cloned()
                        .unwrap_or_default()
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

    /// Plays the steps, and gives what is written down of each.
    pub fn played(self: Rc<Self>, steps: Vec<Json>, inside: bool) -> LocalBoxFuture<'static, Vec<Json>> {
        Box::pin(async move {
            let mut out = Vec::new();
            for step in steps {
                self.clock.advance(1000);
                if step.get("files").is_some() {
                    self.put(&self.dir, step.get("files"));
                    self.wrote();
                    continue;
                }
                if let Some(Json::Object(changed)) = step.get("host") {
                    let mut host = self.host.borrow_mut();
                    host.as_object_mut().expect("a host").extend(changed.clone());
                    continue;
                }
                let above = (self.log.take(), self.counts.take());
                let name = step["call"].as_str().expect("a call");
                let mut entry = json!({ "call": name });
                match self.clone().call(name, &step).await {
                    Ok(result) => {
                        self.last.borrow_mut().insert(name.to_owned(), result.clone());
                        entry["result"] = result;
                    }
                    Err(error) => entry["error"] = failure(&error),
                }
                entry["log"] = self.log.take().into();
                entry["wrote"] = self.wrote();
                (*self.log.borrow_mut(), *self.counts.borrow_mut()) = above;
                // A step inside a call is told of where it happened.
                if inside {
                    self.note(entry);
                } else {
                    out.push(entry);
                }
            }
            out
        })
    }

    /// What one step's call answers.
    pub async fn call(self: Rc<Self>, name: &str, step: &Json) -> Result<Json> {
        let on = step.get("on");
        let mut params = self.resolved(step.get("params").unwrap_or(&json!({})));
        if name != "dryRun" {
            params = params_of(&WORKFLOW_DRAFT_METHOD_CONTRACTS, &format!("workflowDrafts.{name}")).parse(&params)?;
        }
        let caller = DraftCaller {
            principal_id: step.get("as").and_then(Json::as_str).unwrap_or("casey").to_owned(),
            read: self.check("read", on),
            write: self.check("write", on),
            instance: step.get("instance").map(|answers| self.approval(answers)),
        };
        let drafts = self.drafts.get().expect("the service");
        let workflow_id = || params["workflowId"].as_str().expect("a workflow").to_owned();
        let revision = || DraftRevision {
            workflow_id: workflow_id(),
            expected_revision: params["expectedRevision"].as_i64().expect("a revision"),
        };
        match name {
            "get" => told(drafts.get(workflow_id(), caller).await),
            "open" => told(drafts.open(workflow_id(), caller).await),
            "listNew" => told(drafts.list_new(caller).await),
            "apply" => told(drafts.apply(revision(), read(&params["ops"]), caller).await),
            "undo" => told(drafts.undo(revision(), caller).await),
            "redo" => told(drafts.redo(revision(), caller).await),
            "review" => told(drafts.review(revision(), caller).await),
            "publish" => told(drafts.publish(revision(), read(&params["reviewToken"]), caller).await),
            "discard" => {
                drafts.discard(revision(), caller).await?;
                Ok(json!({ "discarded": true }))
            }
            "create" => told(drafts.create(read(&params), caller).await),
            "deleteWorkflow" => told(drafts.delete_workflow(read(&params), caller).await),
            "renameWorkflow" => told(drafts.rename_workflow(read(&params), caller).await),
            "dryRun" => {
                let source = drafts.dry_run_source(revision(), caller).await?;
                if let Some(steps) = step.get("between") {
                    self.clone().played(list(steps), true).await;
                }
                let stage = self.clone();
                (source.admit)(Box::new(move |bind| {
                    Box::pin(async move {
                        stage.note("create");
                        bind()?;
                        stage.note("bound");
                        Ok(())
                    })
                }))
                .await?;
                Ok(json!({
                    "definition": to_value(&source.definition),
                    "revision": source.revision,
                    "instance": instance(&source.instance),
                }))
            }
            other => panic!("no call {other}"),
        }
    }

    /// A dry run's first half, for casey.
    pub async fn dry_run_source(self: &Rc<Self>, workflow_id: &str, expected_revision: i64) -> Result<DryRunSource> {
        let caller = DraftCaller {
            principal_id: "casey".to_owned(),
            read: self.check("read", None),
            write: self.check("write", None),
            instance: None,
        };
        let params = DraftRevision {
            workflow_id: workflow_id.to_owned(),
            expected_revision,
        };
        self.drafts
            .get()
            .expect("the service")
            .dry_run_source(params, caller)
            .await
    }

    fn approval(self: &Rc<Self>, answers: &Json) -> orrery_auth::method::DraftCheck {
        let stage = self.clone();
        let answers = match answers {
            Json::Array(answers) => answers.clone(),
            one => vec![one.clone()],
        };
        Rc::new(move |draft| {
            stage.note(json!({ "instance": draft.map(instance) }));
            let count = stage.count("instance").min(answers.len());
            if answers[count - 1] == "refuse" {
                return Err(OrreryError::plain("refused by the approval"));
            }
            Ok(())
        })
    }

    /// As it is recorded, with the folders' names for their paths and hashes for long texts.
    fn shown(&self, value: &Json) -> Json {
        let unnamed = |text: &str| text.replace(&self.dir, "<dir>").replace(&self.beside, "<outside>");
        match value {
            Json::String(text) => {
                let text = unnamed(text);
                if len(&text) > LONG {
                    format!("sha256:{}", sha256_hex(&text)).into()
                } else {
                    text.into()
                }
            }
            Json::Array(items) => items.iter().map(|item| self.shown(item)).collect(),
            Json::Object(map) => map
                .iter()
                .map(|(key, value)| (unnamed(key), self.shown(value)))
                .collect(),
            other => other.clone(),
        }
    }
}

/// What a schema has accepted, or what this file wrote.
fn read<T: DeserializeOwned>(value: &Json) -> T {
    from_value(value.clone()).expect("what its type holds")
}

fn told<T: Serialize>(result: Result<T>) -> Result<Json> {
    result.map(|value| to_value(&value))
}

fn instance(draft: &DraftInstance) -> Json {
    let mut out = json!({
        "workflowId": draft.workflow_id,
        "owner": draft.owner,
        "createdAt": draft.created_at,
    });
    if let Some(token) = &draft.review_token {
        out["reviewToken"] = token.as_str().into();
    }
    if let Some(writes) = &draft.writes {
        out["writes"] = writes.clone();
    }
    out
}

pub fn failure(error: &OrreryError) -> Json {
    let mut out = json!({ "message": error.message() });
    if let Some(fault) = ProtocolFault::of(error) {
        out["code"] = fault.code.as_str().into();
        if let Some(details) = &fault.details {
            out["details"] = details.clone().into();
        }
    } else if error.is_orrery() {
        out["code"] = error.code().as_str().into();
        if let Some(details) = error.details() {
            out["details"] = details.clone().into();
        }
    } else if let Some(code) = error.errno() {
        out["code"] = code.into();
    }
    out
}

#[cfg(unix)]
fn link_to(target: &str, at: &Path) {
    std::os::unix::fs::symlink(target, at).expect("a link");
}

#[cfg(windows)]
fn link_to(target: &str, at: &Path) {
    std::os::windows::fs::symlink_dir(target, at).expect("a link");
}

/// Every file and folder below `root`.
fn tree(root: &str) -> Tree {
    fn walk(root: &Path, prefix: &str, out: &mut Tree) {
        for entry in fs::read_dir(root.join(prefix)).expect("a folder") {
            let entry = entry.expect("an entry");
            let path = format!("{prefix}{}", entry.file_name().to_str().expect("a name"));
            let kind = entry.file_type().expect("its type");
            // What is in a lock names its process.
            if path.ends_with(".lock") {
                out.insert(path, json!({ "locked": true }));
            } else if kind.is_symlink() {
                let target = fs::read_link(entry.path()).expect("a link");
                out.insert(path, json!({ "link": target.to_str() }));
            } else if kind.is_dir() {
                walk(root, &format!("{path}/"), out);
                out.insert(path, json!({ "folder": true }));
            } else {
                let text = String::from_utf8_lossy(&fs::read(entry.path()).expect("a file")).into_owned();
                let private = is_private(&entry.metadata().expect("its mode"));
                out.insert(
                    path,
                    if private {
                        json!({ "private": text })
                    } else {
                        text.into()
                    },
                );
            }
        }
    }
    let mut out = Tree::new();
    walk(Path::new(root), "", &mut out);
    out
}

#[cfg(unix)]
fn is_private(file: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    file.permissions().mode() & 0o077 == 0
}

#[cfg(windows)]
fn is_private(_file: &fs::Metadata) -> bool {
    false
}

/// `{ templates: true | false | [ids], … }` as a validation context; `null` for no generation.
pub fn validation_context(spec: &Json) -> Option<ValidationContext<'static>> {
    if spec.is_null() {
        return None;
    }
    let listed = |name: &str| {
        let allowed = spec.get(name)?.clone();
        Some(move |value: &str| match &allowed {
            Json::Array(values) => values.iter().any(|each| each == value),
            all => *all == Json::Bool(true),
        })
    };
    let mut context = ValidationContext::default();
    if let Some(listed) = listed("templates") {
        context.has_template = Some(Rc::new(listed));
    }
    if let Some(listed) = listed("workflows") {
        context.has_workflow = Some(Rc::new(listed));
    }
    if let Some(listed) = listed("agents") {
        context.has_agent = Some(Rc::new(move |agent: &AgentSelector| {
            listed(match agent {
                AgentSelector::String(name) => name,
                AgentSelector::Id(agent) => &agent.id,
                AgentSelector::Role(agent) => &agent.role,
            })
        }));
    }
    Some(context)
}

/// The configuration that the services belong to: the real one's documents, with a stand-in for its
/// generations.
struct Host(Rc<Stage>);

impl Host {
    fn on(&self) -> Option<On> {
        self.0.host.borrow().get("on").cloned()
    }

    fn says(&self, name: &str) -> Option<Json> {
        self.0.host.borrow().get(name).cloned()
    }
}

#[async_trait(?Send)]
impl ConfigHost for Host {
    async fn read_config(&self) -> Result<ConfigGetResult> {
        self.0.clone().asked("config", self.on()).await?;
        let mut view = self.0.model.get(None, true).await?;
        if self.says("generation") != Some(Json::Null) {
            view.generation = Some(read(&json!({
                "savedRevision": view.config.revision,
                "activeRevision": view.config.revision,
                "activeGeneration": GENERATION,
                "state": "active",
                "restartRequired": [],
            })));
        }
        Ok(view)
    }

    async fn exclusive(&self, command: Work<'_>) -> Result<()> {
        self.0.note("exclusive");
        let done = command().await;
        self.0.note("released");
        done
    }

    async fn apply_locked(
        self: Rc<Self>,
        params: ConfigApplyParams,
        recheck: Option<Check>,
    ) -> Result<ConfigApplyResult> {
        if let Some(recheck) = recheck {
            recheck().await?;
        }
        let wrote = self.0.wrote();
        self.0.note(json!({ "apply": to_value(&params), "wrote": wrote }));
        self.0.clone().asked("activate", self.on()).await?;
        let status = to_value(&self.read_config().await?.generation);
        let refused = self.says("activation") == Some("invalid".into());
        Ok(read(&json!({
            "outcome": if refused { "invalid" } else { "applied" },
            "status": status,
            "validation": {
                "errors": if refused { json!([{ "path": "workflows", "message": "refused" }]) } else { json!([]) },
            },
        })))
    }

    async fn changed(&self) -> Result<()> {
        self.0.note("changed");
        Ok(())
    }

    fn validation_context(&self) -> Option<ValidationContext<'static>> {
        validation_context(&self.says("context").unwrap_or_else(|| json!({})))
    }

    fn custom_node_types(&self) -> Option<Vec<String>> {
        self.says("customNodeTypes").map(|types| read(&types))
    }
}
