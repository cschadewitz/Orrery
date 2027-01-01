//! A workspace with a plugin, and the daemon's engine over it, made as `serve` makes it. Each start loads
//! the plugin in a host of its own.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use orrery_admission::launch::{CapturedLaunch, LaunchSelection, Launches as _};
use orrery_base::{Json, Result, json};
use orrery_core::features::only_features;
use orrery_daemon::bootstrap::{App, bootstrap};
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::launch::{CliHost, InstalledPluginRelease, Launch};
use orrery_daemon::store_opening::StoreOpening;
use orrery_js::json::{parse, to_value};
use orrery_run::orchestrator::{
    AnswerGuard, AnswerInput, Orchestrator as _, OrchestratorControl as _, StartRunOptions,
};
use orrery_store::StoreBackend;
use orrery_testkit::{Lines, TempWorkspace, local};

pub const TINY: &str = "id: tiny
name: Tiny
start: s
nodes:
  s: { type: start }
  done: { type: end }
edges:
  - { from: s, to: done }
";

/// `TINY` with a question for a person before its end.
pub const GATED: &str = "id: tiny
name: Tiny
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: Go?, options: [go] }
  done: { type: end }
edges:
  - { from: s, to: gate }
  - { from: gate, to: done }
";

pub fn repository() -> PathBuf {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    crate_dir.ancestors().nth(3).unwrap().to_owned()
}

/// Node, or the one that the tests beside the TypeScript are given.
pub fn node() -> String {
    std::env::var("ORRERY_ORACLE_NODE").unwrap_or_else(|_| "node".to_owned())
}

/// The CLI of this checkout, as `orrery serve` describes it, with `env` added to what its programs get.
pub fn cli_host(env: &[(&str, &str)]) -> CliHost {
    let repository = repository();
    let file = |path: &str| repository.join(path).to_string_lossy().into_owned();
    let mut node_args: Vec<String> = env.iter().map(|(name, value)| format!("{name}={value}")).collect();
    // By its file: the package's name is only known to a program that is started inside the repository.
    node_args.extend([node(), "--import".to_owned(), file("node_modules/tsx/dist/loader.mjs")]);
    CliHost {
        node: "/usr/bin/env".to_owned(),
        node_args,
        cli: file("packages/cli/src/main.ts"),
        plugin_host: file("packages/cli/src/plugin-host.ts"),
        assets: repository.to_string_lossy().into_owned(),
        version: Launch::default().version().to_owned(),
        owned_fs_addon: None,
    }
}

/// Runs `test` as the daemon runs, with exactly these flags on, where the repository's packages are
/// installed.
pub fn with_plugins<T: Future<Output = ()>>(features: &[&str], test: impl FnOnce() -> T) {
    if !repository().join("node_modules/tsx").exists() {
        assert!(
            std::env::var("ORRERY_ORACLE").as_deref() != Ok("1"),
            "ORRERY_ORACLE=1 needs `pnpm install`"
        );
        eprintln!("skipped: the plugin host needs `pnpm install`");
        return;
    }
    let _flags = only_features(features);
    local(test());
}

pub struct Installation {
    pub files: TempWorkspace,
    /// The configuration that a start uses.
    pub config: RefCell<Json>,
    /// What the plugin host finds in its environment.
    pub env: RefCell<Vec<(&'static str, String)>>,
    pub release: RefCell<Option<InstalledPluginRelease>>,
    pub lines: Rc<Lines>,
}

impl Installation {
    /// `plugin` is a module, `workflow` the one workflow of the workspace.
    pub fn new(plugin: &str, workflow: &str) -> Self {
        let files = TempWorkspace::new();
        files.write("flow.yaml", workflow);
        files.write("plugin.mjs", plugin);
        Installation {
            files,
            config: RefCell::new(json!({
                "workflows": ["flow.yaml"], "templates": [], "plugins": ["./plugin.mjs"],
            })),
            env: RefCell::default(),
            release: RefCell::default(),
            lines: Lines::new(),
        }
    }

    /// A plugin of which only the body of `register(api)` matters.
    pub fn registering(body: &str, workflow: &str) -> Self {
        let plugin = format!("export default {{ name: \"test\", async register(api) {{ {body} }} }};\n");
        Self::new(&plugin, workflow)
    }

    pub fn set(&self, field: &str, value: Json) {
        self.config.borrow_mut()[field] = value;
    }

    pub fn set_env(&self, name: &'static str, value: &str) {
        let mut env = self.env.borrow_mut();
        env.retain(|(known, _)| *known != name);
        env.push((name, value.to_owned()));
    }

    pub fn dir(&self) -> String {
        std::fs::canonicalize(self.files.path())
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }

    /// The same registrations with other bytes: only the recorded digest tells them apart.
    pub fn change_plugin(&self) {
        let plugin = self.files.read("plugin.mjs");
        self.files.write("plugin.mjs", &format!("{plugin}\n// changed\n"));
    }

    pub fn launch(&self) -> Launch {
        let env = self.env.borrow();
        let env: Vec<(&str, &str)> = env.iter().map(|(name, value)| (*name, value.as_str())).collect();
        Launch {
            host: Some(cli_host(&env)),
            installed_plugin_release: self.release.borrow().clone(),
            ..Launch::default()
        }
    }

    pub async fn try_boot_as(&self, launch: &Launch) -> Result<App> {
        let loaded = LoadedConfig {
            config: parse_config(&self.config.borrow()).unwrap(),
            config_dir: self.dir(),
            config_file: None,
        };
        let store = StoreOpening {
            backend: StoreBackend::File,
            read_only: false,
            writer: None,
            registration: None,
            status: None,
        };
        bootstrap(&loaded, launch, &store, self.lines.clone()).await
    }

    pub async fn try_boot(&self) -> Result<App> {
        self.try_boot_as(&self.launch()).await
    }

    pub async fn boot(&self) -> App {
        self.try_boot().await.unwrap()
    }

    /// What a plugin appended to `file`, one JSON value on each line. The file is how a plugin tells a
    /// test something: it runs in another process.
    pub fn told(&self, file: &str) -> Vec<Json> {
        let text = std::fs::read_to_string(self.files.join(file)).unwrap_or_default();
        text.lines().map(|line| parse(line).unwrap()).collect()
    }
}

/// The start of a plugin that tells: `tell(file, value)`.
pub const TELL: &str = r#"
import { appendFileSync } from "node:fs";
const tell = (file, value) => appendFileSync(new URL(file, import.meta.url), JSON.stringify(value) + "\n");
"#;

/// Everything a run needs from the engine, in the words of the TypeScript suites.
pub async fn capture(app: &App, workflow: &str) -> Rc<dyn CapturedLaunch> {
    let selection = LaunchSelection::workflow(workflow);
    app.generations.capture_launch(selection).await.unwrap()
}

/// Admit a run of `workflow`, without running it.
pub async fn admit(app: &App, workflow: &str) -> String {
    let launch = capture(app, workflow).await;
    launch.start_run(StartRunOptions::default()).await.unwrap()
}

pub async fn run(app: &App, id: &str) -> String {
    app.orchestrator.run(id).await.unwrap().run.status.to_string()
}

pub async fn resume(app: &App, id: &str) -> String {
    app.orchestrator.resume(id).await.unwrap().run.status.to_string()
}

/// Answer the one question that the run waits with.
pub async fn answer(app: &App, id: &str, answer: &str) {
    try_answer(app, id, answer).await.unwrap();
}

pub async fn try_answer(app: &App, id: &str, answer: &str) -> Result<()> {
    let pending = app.orchestrator.pending_inputs(Some(id), None).await.unwrap();
    let input = AnswerInput {
        request_id: pending.into_iter().next().expect("a question").id,
        answer: answer.to_owned(),
        run_id: Some(id.to_owned()),
        note: None,
        after_answer: None,
        actor: None,
        guard: AnswerGuard::default(),
    };
    app.orchestrator.answer(input).await.map(drop)
}

/// The run's public log.
pub async fn events(app: &App, id: &str) -> Vec<Json> {
    let events = app.orchestrator.stores().events.read(id).await.unwrap();
    events.iter().map(to_value).collect()
}

/// The data of each completed step that has any, in order.
pub async fn data(app: &App, id: &str) -> Vec<Json> {
    let completed = events(app, id).await.into_iter();
    let completed = completed.filter(|event| event["type"] == json!("step.completed"));
    let mut data: Vec<Json> = completed
        .map(|event| event["payload"]["result"]["data"].clone())
        .collect();
    data.retain(|data| *data != json!({}));
    data
}

/// Why something was refused: the error's code, and for a restoration its reason.
pub fn reason<T>(refused: Result<T>) -> (String, Json) {
    let error = refused.err().expect("a refusal");
    let reason = error.detail("pluginRestorationReason").cloned().unwrap_or_default();
    (error.code().as_str().to_owned(), reason)
}
