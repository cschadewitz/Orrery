//! The methods of the configuration, the templates and the workflow drafts, asked by every kind of caller
//! over a workspace of their own, against the TypeScript's: `rust/vectors/server/configuration.rec.mjs`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Json, Result, Subscription, json};
use orrery_config::config_model::{ChangedWorkflow, ConfigGenerationProvider};
use orrery_config::{Check, ConfigModel};
use orrery_core::workflow::ValidationContext;
use orrery_js::json::{parse, stringify};
use orrery_protocol::{ConfigApplyResult, ConfigDocument, ConfigGenerationStatus};
use orrery_vectors::{load, recorded_here};
use serde::Deserialize;

use crate::activations::Numbers;
use crate::moves::{Happening, Waiting, arrange, happen};
use crate::reads::{difference, report, shorten};
use crate::support::{loopback, run};
use crate::world::{Caller, Opened, Opening, Watched, World, open};

/// What is in the folder of the configuration, by path.
pub type Files = IndexMap<String, String>;

type Listener = Box<dyn Fn(&ConfigGenerationStatus, &[ChangedWorkflow])>;

/// The workspace, and the callers that only it has.
#[derive(Deserialize)]
pub struct Given {
    pub files: Files,
    callers: IndexMap<String, Caller>,
}

impl Given {
    pub fn recorded() -> Given {
        load("server/configuration.given").cases()[0].answer.output()
    }
}

/// Stands for the engine's generations: the saved file is in force once it was applied.
pub struct Generations {
    asked: Rc<Watched>,
    count: Cell<usize>,
    config: RefCell<Json>,
    revision: RefCell<String>,
    listeners: Rc<RefCell<Vec<Listener>>>,
}

impl Generations {
    pub fn new(asked: Rc<Watched>) -> Rc<Self> {
        Rc::new(Generations {
            asked,
            count: Cell::new(1),
            config: RefCell::default(),
            revision: RefCell::default(),
            listeners: Rc::default(),
        })
    }

    /// Has the file be in force as it is.
    pub async fn start(&self, model: &ConfigModel) {
        let file = model.read(ConfigDocument::Config).await.unwrap();
        self.config.replace(file.parsed.unwrap());
        self.revision.replace(file.revision);
    }

    fn note(&self, letter: char) {
        self.asked.note("generations", letter);
    }

    fn answer(&self, outcome: &str, raw: Option<&Json>, revision: &str) -> Result<ConfigApplyResult> {
        let status = self.status(raw, revision)?;
        let answer = json!({ "outcome": outcome, "status": status, "validation": { "errors": [] } });
        Ok(serde_json::from_value(answer).unwrap())
    }
}

#[async_trait(?Send)]
impl ConfigGenerationProvider for Generations {
    fn effective_config(&self) -> Json {
        self.note('e');
        self.config.borrow().clone()
    }

    fn status(&self, raw: Option<&Json>, revision: &str) -> Result<ConfigGenerationStatus> {
        self.note('s');
        let active = self.revision.borrow();
        let state = match raw {
            None => "invalid",
            Some(_) if revision == *active => "active",
            Some(_) => "pending",
        };
        let status = json!({
            "savedRevision": revision,
            "activeRevision": *active,
            "activeGeneration": format!("11111111-1111-4111-8111-{:012}", self.count.get()),
            "state": state,
            "restartRequired": [],
        });
        Ok(serde_json::from_value(status).unwrap())
    }

    async fn apply(
        &self,
        raw: Option<Json>,
        revision: &str,
        _expected_generation: &str,
        validate_only: bool,
        recheck: Check,
    ) -> Result<ConfigApplyResult> {
        self.note('a');
        let Some(raw) = raw else {
            return self.answer("invalid", None, revision);
        };
        recheck().await?;
        if validate_only {
            return self.answer("validated", Some(&raw), revision);
        }
        self.note('p');
        recheck().await?;
        self.count.set(self.count.get() + 1);
        self.config.replace(raw.clone());
        self.revision.replace(revision.to_owned());
        let changed = ChangedWorkflow {
            id: "tiny".to_owned(),
            version: "2".to_owned(),
            removed: None,
        };
        for listener in self.listeners.borrow().iter() {
            listener(&self.status(Some(&raw), revision)?, std::slice::from_ref(&changed));
        }
        self.answer("applied", Some(&raw), revision)
    }

    fn on_change(&self, listener: Listener) -> Subscription {
        self.listeners.borrow_mut().push(listener);
        // The model listens for as long as there are generations.
        Subscription::new(|| {})
    }

    fn validation_context(&self) -> Option<ValidationContext<'static>> {
        Some(ValidationContext::default())
    }
}

/// Every file below a folder by its path, but for the locks.
pub fn tree(root: &Path) -> Json {
    fn walk(root: &Path, folder: &Path, files: &mut Vec<(String, Json)>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(root).unwrap().to_str().unwrap().to_owned();
            if path.is_dir() {
                walk(root, &path, files);
            } else if !name.ends_with(".lock") {
                files.push((name, json!(std::fs::read_to_string(&path).unwrap())));
            }
        }
    }
    let mut files = Vec::new();
    walk(root, root, &mut files);
    files.into_iter().collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Script {
    caller: String,
    #[serde(default)]
    read_only: bool,
    /// Without authentication.
    #[serde(default)]
    loopback: bool,
    /// What the folder has beside the files that every script's has.
    #[serde(default)]
    files: Files,
    /// Its answers have numbers for their digests.
    #[serde(default)]
    numbered: bool,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
struct Step {
    call: Option<(String, Json)>,
    r#as: Option<String>,
    /// Not everything arranged for the call need come to pass.
    #[serde(default)]
    loose: bool,
    during: Option<VecDeque<Waiting>>,
    issue: Option<String>,
    #[serde(flatten)]
    what: Happening,
}

/// The params with what earlier answers gave: `{ from: [method, ...path] }`.
fn resolved(value: &Json, last: &HashMap<String, Json>) -> Json {
    match value {
        Json::Array(entries) => entries.iter().map(|entry| resolved(entry, last)).collect(),
        Json::Object(fields) => {
            if let Some(from) = fields.get("from").and_then(Json::as_array) {
                let mut path = from.iter().map(|key| key.as_str().unwrap());
                let told = last.get(path.next().unwrap());
                let found = path.try_fold(told, |found, key| found.map(|found| found.get(key)));
                // What was never told is asked for in words that fit.
                return found.flatten().cloned().unwrap_or_else(|| json!("0".repeat(64)));
            }
            let fields = fields.iter();
            fields
                .map(|(key, entry)| (key.clone(), resolved(entry, last)))
                .collect()
        }
        other => other.clone(),
    }
}

async fn play(world: &World, files: &Files, script: Script) -> Json {
    let mut files = files.clone();
    files.extend(script.files);
    let opening = Opening {
        control: !script.read_only,
        workspace: Some(files),
        auth: script.loopback.then(|| Box::new(|_| loopback()) as Box<_>),
        ..Opening::default()
    };
    let opened: Rc<Opened> = Rc::new(open(world, &script.caller, opening).await);
    let waiting = arrange(&opened);
    let mut tokens: HashMap<String, String> = HashMap::new();
    let mut last: HashMap<String, Json> = HashMap::new();
    let mut told = Vec::new();
    for step in script.steps {
        if let Some(during) = step.during {
            *waiting.borrow_mut() = during;
        } else if let Some(name) = step.issue {
            let issued = opened.credentials.issue(world.callers[&name].options()).await.unwrap();
            opened.name(&name, &issued.credential.id);
            tokens.insert(name, issued.token);
        } else if let Some((method, params)) = step.call {
            let token = match step.r#as.as_deref() {
                None => Some(opened.issued.token.as_str()),
                Some("nobody") => None,
                Some(name) => Some(tokens[name].as_str()),
            };
            let answer = opened.call_as(token, &method, &resolved(&params, &last)).await;
            if let Some(result) = answer.get("result") {
                last.insert(method.clone(), result.clone());
            }
            let mut answer = shorten(&method, answer);
            let never = waiting.take().len();
            if never > 0 {
                assert!(step.loose, "not everything arranged came to pass");
                answer["never"] = json!(never);
            }
            told.push(answer);
        } else {
            happen(&opened, step.what);
        }
    }
    *opened.events.during.borrow_mut() = None;
    let mut files = tree(opened.config_dir.path());
    opened.settle(&mut files, "");
    Rc::into_inner(opened).unwrap().close().await;
    let left = json!({ "told": told, "files": files });
    if !script.numbered {
        return left;
    }
    let mut numbers = Numbers::default();
    numbers.add(&left);
    parse(&numbers.named(&stringify(&left))).unwrap()
}

#[test]
fn reads_and_writes_of_the_workspace_answer_every_caller_the_same() {
    if !recorded_here("server/configuration") {
        return;
    }
    let given = Given::recorded();
    let mut world = World::recorded();
    world.callers.extend(given.callers);
    let mut differences = Vec::new();
    for case in load("server/configuration.scripts").cases() {
        let script: Json = case.input();
        let calls: Vec<&Json> = script["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|step| step.get("call").is_some())
            .collect();
        let recorded: Json = case.answer.output();
        let told = run(play(&world, &given.files, case.input()));
        let steps = recorded["told"]
            .as_array()
            .unwrap()
            .iter()
            .zip(told["told"].as_array().unwrap());
        for (call, (recorded, told)) in calls.iter().zip(steps) {
            if recorded != told {
                let step = stringify(call);
                differences.push(format!("{}: {step}\n{}", case.name, difference(recorded, told)));
            }
        }
        if recorded["files"] != told["files"] {
            let said = difference(&recorded["files"], &told["files"]);
            differences.push(format!("{}: the files\n{said}", case.name));
        }
    }
    report(&differences);
}
