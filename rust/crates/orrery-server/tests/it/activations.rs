//! What becomes active of a configuration that is saved: the configuration model over the engine's real
//! generations, asked through the method table and over real sockets. `rust/vectors/config/activations.mjs`
//! is the TypeScript's half of the scripts, and says what they hold; [`crate::configuration`] has the same
//! methods for every kind of caller over generations that stand for these.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use orrery_admission::configuration_generation::{
    ConfigurationGenerations, GenerationAdmission, GenerationAssets, GenerationOptions, GenerationStore,
};
use orrery_admission::configuration_provenance::launch_provenance;
use orrery_admission::launch::LaunchCheck;
use orrery_auth::MethodContext;
use orrery_auth::principal::PresetName;
use orrery_base::{FakeClock, Json, JsonObject, Result, json};
use orrery_config::config_model::ConfigChange;
use orrery_config::{ConfigModel, ConfigModelOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::reads::ActiveGenerations;
use orrery_core::template::load_templates;
use orrery_core::workflow::load_workflows;
use orrery_js::json::{parse, stringify, to_value};
use orrery_js::{date, regexp};
use orrery_model::OrreryConfig;
use orrery_protocol::{ConfigDocument, DaemonCapability, HelloResultIdentity};
use orrery_reads::ReadModel;
use orrery_run::generation::GenerationMaterial;
use orrery_run::orchestrator::StartRunOptions;
use orrery_schema::Parse as _;
use orrery_server::{DaemonOptions, MethodSources, dispatch, methods_for, start_daemon};
use orrery_store::{InMemoryWorkflowVersionStore, memory_stores};
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::TempWorkspace;
use orrery_vectors::{load, recorded_here};
use serde::Deserialize;

use crate::configuration::tree;
use crate::reads::{difference, report, shorten};
use crate::support::{Client, Feed, TokenAuth, hello, request, rpc_as, run};
use crate::world::bare_engine;

const CONFIG: &str = "orrery.config.yaml";

/// Files by their path, `None` for one that is not there.
type Files = IndexMap<String, Option<String>>;

/// The generations that the engine kept, in the order it kept them.
#[derive(Default)]
struct Kept(RefCell<IndexMap<String, Json>>);

#[async_trait(?Send)]
impl GenerationStore for Kept {
    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        Ok(self.0.borrow().get(id).cloned())
    }

    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        self.0.borrow_mut().insert(id.to_owned(), snapshot);
        Ok(())
    }
}

#[async_trait(?Send)]
impl GenerationAdmission for Kept {
    async fn validate_start_run(&self, _: StartRunOptions, _: Rc<GenerationMaterial>) -> Result<LaunchCheck> {
        Ok(LaunchCheck::default())
    }

    async fn start_run(&self, _: StartRunOptions, _: Rc<GenerationMaterial>) -> Result<String> {
        Ok("unused".to_owned())
    }
}

/// A folder with a configuration, and a daemon's models over it.
struct Workspace {
    dir: TempWorkspace,
    clock: Rc<FakeClock>,
    kept: Rc<Kept>,
    generations: Rc<ConfigurationGenerations>,
    model: Rc<ConfigModel>,
    /// The digests of the answers, when they are numbered.
    numbers: Option<RefCell<Numbers>>,
}

/// How a daemon is started over a folder.
#[derive(Default, Deserialize)]
struct Given {
    files: Files,
    /// From the file there is, and not from no configuration.
    #[serde(default)]
    started: bool,
    #[serde(default)]
    numbered: bool,
}

impl Workspace {
    async fn open(given: Given) -> Self {
        let Given {
            files,
            started,
            numbered,
        } = given;
        let dir = TempWorkspace::new();
        put(dir.path(), files);
        let root = dir.path().to_str().unwrap().to_owned();
        let raw = match started {
            true => parsed(&root).await,
            false => json!({}),
        };
        let revision = if started { revision(dir.path()) } else { String::new() };
        let kept = Rc::new(Kept::default());
        let options = options(&kept, &root);
        let config = OrreryConfig::parse(&raw).unwrap();
        let generations = ConfigurationGenerations::boot(options, &config, &revision, None).await;
        let generations = Rc::new(generations.unwrap());
        // 2026-01-02T03:04:05.006Z
        let clock = Rc::new(FakeClock::at(1_767_323_045_006));
        let model = ConfigModel::new(ConfigModelOptions {
            config_dir: root,
            generations: Some(Rc::new(ActiveGenerations(generations.clone()))),
            clock: Some(clock.clone()),
            ..ConfigModelOptions::default()
        });
        Workspace {
            dir,
            clock,
            kept,
            generations,
            model,
            numbers: numbered.then(RefCell::default),
        }
    }

    fn active(&self) -> String {
        self.generations.current().snapshot.id.clone()
    }

    /// What a daemon over this folder answers from. Only one that writes has the control model.
    fn sources(&self, read_only: bool) -> MethodSources {
        use DaemonCapability::{RunsControl, RunsRead};
        let orchestrator = bare_engine(memory_stores(Some(self.clock.clone())), self.clock.clone());
        let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
        let capabilities = if read_only {
            vec![RunsRead]
        } else {
            vec![RunsRead, RunsControl]
        };
        let mut sources = MethodSources::new("0.1.0-test", capabilities);
        sources.identity = Some(HelloResultIdentity {
            workspace_id: "workspace".to_owned(),
            instance_id: "daemon".to_owned(),
        });
        sources.reads = Some(reads.clone());
        sources.config = Some(self.model.clone());
        sources.control = (!read_only).then(|| {
            Rc::new(ControlModel::new(ControlModelOptions {
                orchestrator,
                reads,
                generations: None,
                permissions_file: None,
                config: Some(self.model.clone()),
                clock: None,
            }))
        });
        sources
    }

    /// The params with what a script has names for.
    fn resolved(&self, params: &Json) -> Json {
        let mut text = stringify(params)
            .replace("<active>", &self.active())
            .replace("<saved>", &revision(self.dir.path()));
        for (index, id) in self.kept.0.borrow().keys().enumerate() {
            text = text.replace(&format!("<generation {}>", index + 1), id);
        }
        if let Some(numbers) = &self.numbers {
            text = numbers.borrow().resolved(&text);
        }
        parse(&text).unwrap()
    }

    /// A value with the names for what no two runs have the same.
    fn told(&self, value: &Json) -> Json {
        // The directory as it is inside JSON text: a Windows path has `\\` in it.
        let dir = stringify(self.dir.path().to_str().unwrap());
        let mut text = stringify(value).replace(&dir[1..dir.len() - 1], "<dir>");
        for (index, id) in self.kept.0.borrow().keys().enumerate() {
            text = text.replace(id, &format!("<generation {}>", index + 1));
        }
        if let Some(numbers) = &self.numbers {
            let mut numbers = numbers.borrow_mut();
            numbers.add(value);
            text = numbers.named(&text);
        }
        parse(&text).unwrap()
    }

    /// What a run of this workflow of the active generation is recorded to come from.
    fn provenance(&self, workflow: &str) -> Json {
        let (current, none) = (self.generations.current(), JsonObject::new());
        let workflow = current.workflows.get(workflow).unwrap();
        let provenance = launch_provenance(&current, workflow, &none, &none, None, false).unwrap();
        self.told(&json!({ "provenance": to_value(&provenance) }))
    }
}

fn options(kept: &Rc<Kept>, root: &str) -> GenerationOptions {
    let root = root.to_owned();
    GenerationOptions {
        store: kept.clone(),
        workflows: Rc::new(InMemoryWorkflowVersionStore::default()),
        load_assets: Rc::new(move |config: OrreryConfig| {
            let assets = assets(&config, &root);
            Box::pin(async move { assets })
        }),
        admission: kept.clone(),
        validate_custom_node: None,
        node_types: None,
        restore_plugin_executors: None,
    }
}

/// Numbers for the digests of recorded answers: `rust/vectors/config/numbers.mjs` says why.
#[derive(Default)]
pub struct Numbers(IndexSet<String>);

impl Numbers {
    /// Numbers the digests that a value has and none had before, its fields read in order of their names.
    pub fn add(&mut self, value: &Json) {
        match value {
            Json::String(text) => self.add_text(text),
            Json::Array(items) => items.iter().for_each(|item| self.add(item)),
            Json::Object(map) => {
                for (key, value) in map.iter().collect::<BTreeMap<_, _>>() {
                    self.add_text(key);
                    self.add(value);
                }
            }
            _ => {}
        }
    }

    fn add_text(&mut self, text: &str) {
        for digest in regexp!(r"\b[0-9a-f]{64}\b", "g").match_all(text) {
            self.0.insert(digest.text().to_owned());
        }
    }

    /// A text with the numbers for the digests that have one, and `<now>` for a time of now.
    pub fn named(&self, text: &str) -> String {
        const HOUR: i64 = 3_600_000;
        let text = regexp!(r"\b[0-9a-f]{64}\b", "g").replace_with(text, |digest| {
            let number = self.0.get_index_of(digest.text());
            number.map_or_else(|| digest.text().to_owned(), |at| format!("<digest {}>", at + 1))
        });
        regexp!(r"\b\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z", "g").replace_with(&text, |time| {
            let recent = date::parse(time.text()).is_some_and(|at| (date::now() - at).abs() < HOUR);
            if recent { "<now>" } else { time.text() }.to_owned()
        })
    }

    /// The other way round.
    fn resolved(&self, text: &str) -> String {
        let numbered = self.0.iter().enumerate();
        numbered.fold(text.to_owned(), |text, (index, digest)| {
            text.replace(&format!("<digest {}>", index + 1), digest)
        })
    }
}

fn put(root: &Path, files: Files) {
    for (path, text) in files {
        let at = root.join(path);
        match text {
            Some(text) => {
                std::fs::create_dir_all(at.parent().unwrap()).unwrap();
                std::fs::write(at, text).unwrap();
            }
            None => std::fs::remove_file(at).unwrap(),
        }
    }
}

/// The document as the model reads it.
async fn parsed(root: &str) -> Json {
    let model = ConfigModel::new(ConfigModelOptions {
        config_dir: root.to_owned(),
        ..ConfigModelOptions::default()
    });
    model.read(ConfigDocument::Config).await.unwrap().parsed.unwrap()
}

/// The revision of the file as it is.
fn revision(root: &Path) -> String {
    std::fs::read_to_string(root.join(CONFIG)).map_or_else(|_| String::new(), |text| sha256_hex(&text))
}

fn assets(config: &OrreryConfig, root: &str) -> Result<GenerationAssets> {
    let workflows = load_workflows(&config.workflows, root)?;
    let templates = load_templates(&config.templates, root)?;
    Ok(GenerationAssets {
        workflows: workflows.list().map(|workflow| (**workflow).clone()).collect(),
        templates: templates.list().cloned().collect(),
        ..GenerationAssets::default()
    })
}

/// What a listener is told, with the fields that it has.
fn change(change: &ConfigChange) -> Json {
    let mut told = json!({
        "document": to_value(&change.document),
        "revision": change.revision,
        "path": change.path,
        "at": change.at,
    });
    if let Some(kind) = &change.kind {
        told["kind"] = to_value(kind);
    }
    if let Some(generation) = &change.generation {
        told["generation"] = to_value(generation);
    }
    if let Some(workflows) = &change.workflows {
        let workflow = |workflow: &orrery_config::config_model::ChangedWorkflow| {
            let mut told = json!({ "id": workflow.id, "version": workflow.version });
            if let Some(removed) = workflow.removed {
                told["removed"] = removed.into();
            }
            told
        };
        told["workflows"] = workflows.iter().map(workflow).collect();
    }
    told
}

/// The files that are not as they were, `null` for one that is gone.
fn changes(before: &Json, after: &Json) -> Json {
    let (before, after) = (before.as_object().unwrap(), after.as_object().unwrap());
    let gone = before.keys().filter(|path| !after.contains_key(*path));
    let gone = gone.map(|path| (path.clone(), Json::Null));
    let changed = after.iter().filter(|(path, text)| before.get(*path) != Some(*text));
    gone.chain(changed.map(|(path, text)| (path.clone(), text.clone())))
        .collect()
}

#[derive(Deserialize)]
struct Script {
    #[serde(flatten)]
    given: Given,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Step {
    Files(Files),
    Call(String, Json),
    Provenance(String),
}

async fn play(script: Script) -> Vec<Json> {
    let workspace = Workspace::open(script.given).await;
    let heard: Rc<RefCell<Vec<Json>>> = Rc::default();
    let listener = heard.clone();
    let _listening = workspace
        .model
        .on_change(move |said| listener.borrow_mut().push(change(said)));
    let methods = methods_for(&Rc::new(workspace.sources(false)));
    let mut seen = tree(workspace.dir.path());
    let mut told = Vec::new();
    for step in script.steps {
        match step {
            Step::Files(files) => {
                put(workspace.dir.path(), files);
                seen = tree(workspace.dir.path());
            }
            Step::Provenance(workflow) => told.push(workspace.provenance(&workflow)),
            Step::Call(method, params) => {
                let text = stringify(&request(1, &method, workspace.resolved(&params)));
                workspace.clock.advance(1000);
                let answer = to_value(&dispatch(&text, &methods, MethodContext::default(), None).await);
                let part = if answer["ok"] == json!(true) { "result" } else { "error" };
                let answer = shorten(&method, json!({ part: answer[part] }));
                let now = tree(workspace.dir.path());
                told.push(workspace.told(&json!({
                    part: answer[part],
                    "heard": heard.take(),
                    "wrote": changes(&seen, &now),
                })));
                seen = now;
            }
        }
    }
    told
}

/// The documents in an answer, as text: their fields are the person's own, and keep their order.
fn documents(told: &Json) -> Vec<String> {
    let views = ["config", "document"].iter().map(|view| &told["result"][*view]);
    views.filter_map(|view| view.get("parsed")).map(stringify).collect()
}

fn replay(group: &str) {
    if !recorded_here(group.rsplit_once('.').unwrap().0) {
        return;
    }
    let mut differences = Vec::new();
    for case in load(group).cases() {
        let script: Json = case.input();
        let calls = script["steps"].as_array().unwrap().iter();
        let calls = calls.filter(|step| step.get("files").is_none());
        let recorded: Vec<Json> = case.answer.output();
        let told = run(play(case.input()));
        assert_eq!(recorded.len(), told.len(), "{}", case.name);
        for (call, (recorded, told)) in calls.zip(recorded.iter().zip(&told)) {
            let said = if recorded != told {
                difference(recorded, told)
            } else if documents(recorded) != documents(told) {
                "the order of what is in the document".to_owned()
            } else {
                continue;
            };
            differences.push(format!("{}: {}\n{said}", case.name, stringify(call)));
        }
    }
    report(&differences);
}

/// The calls that the app's configuration editor makes in every case of
/// packages/daemon/test/configuration-studio-integration.test.ts that makes any, and in more.
#[test]
fn what_the_apps_configuration_editor_asks_is_answered_as_the_typescript_answers_it() {
    replay("config/activations.studio");
}

/// Those of packages/daemon/test/config-generation.test.ts, and more.
#[test]
fn what_is_saved_becomes_active_as_it_does_in_the_typescript() {
    replay("config/activations.scripts");
}

/// The calls that the app's prompt template editor makes in the cases of
/// packages/daemon/test/template-authoring-integration.test.ts that go through it, and in more.
#[test]
fn what_the_apps_template_editor_asks_is_answered_as_the_typescript_answers_it() {
    replay("config/authoring.stories");
}

/// packages/daemon/test/config-generation-security.test.ts.
#[test]
fn only_a_daemon_that_writes_offers_config_apply_and_only_to_who_may_write() {
    for read_only in [false, true] {
        run(async {
            let workspace = Workspace::open(Given::default()).await;
            let auth = TokenAuth::new();
            let owner = auth.token("owner", PresetName::Owner).await;
            let viewer = auth.token("viewer", PresetName::Viewer).await;
            let mut sources = workspace.sources(read_only);
            sources.source = Some(Feed::new());
            let options = DaemonOptions::new(sources, auth.options());
            let daemon = start_daemon(options).await.unwrap();
            let mut socket = Client::open_as(&daemon, &viewer).await;

            let offered = rpc_as(&daemon, &owner, &hello(1)).await;
            let methods = offered["result"]["methods"].as_array().unwrap();
            assert_eq!(methods.contains(&json!("config.apply")), !read_only);
            assert!(methods.contains(&json!("config.get")));

            // What is wrong with the params is not told to who may not ask.
            let canary = json!({ "secret": "canary" });
            let over_http = rpc_as(&daemon, &viewer, &request(1, "config.apply", canary.clone())).await;
            for answer in [over_http, socket.call("config.apply", canary.clone()).await] {
                assert_eq!(
                    answer["error"],
                    json!({ "code": "AUTH_FORBIDDEN", "message": "not permitted" })
                );
            }
            let told = rpc_as(&daemon, &owner, &request(1, "config.apply", canary)).await;
            let code = if read_only {
                "PROTOCOL_METHOD"
            } else {
                "PROTOCOL_MESSAGE"
            };
            assert_eq!(told["error"]["code"], code);

            let active = workspace.active();
            let check = json!({ "expectedRevision": "", "expectedGeneration": active, "validateOnly": true });
            let checked = rpc_as(&daemon, &owner, &request(1, "config.apply", check)).await;
            let outcome = if read_only { Json::Null } else { json!("validated") };
            assert_eq!(checked["result"]["outcome"], outcome);
            assert_eq!(workspace.active(), active);
            assert_eq!(workspace.kept.0.borrow().len(), 1);
            daemon.close().await.unwrap();
        });
    }
}

/// The step types of the runtime's own executors, in the workflow editor (#1376).
#[test]
fn a_generation_without_executors_of_its_own_offers_the_runtimes_custom_types() {
    run(async {
        let kept = Rc::new(Kept::default());
        let config = OrreryConfig::parse(&json!({ "workflows": [], "templates": [] })).unwrap();
        let types = ["agent", "custom:plan-await", "end", "custom:deploy"];
        let known = GenerationOptions {
            node_types: Some(Rc::new(move || types.map(str::to_owned).to_vec())),
            ..options(&kept, "")
        };
        let known = ConfigurationGenerations::boot(known, &config, "", None).await.unwrap();
        assert_eq!(known.custom_node_types(), ["custom:deploy", "custom:plan-await"]);
        let unknown = ConfigurationGenerations::boot(options(&kept, ""), &config, "", None).await;
        assert_eq!(unknown.unwrap().custom_node_types(), [""; 0]);
    });
}
