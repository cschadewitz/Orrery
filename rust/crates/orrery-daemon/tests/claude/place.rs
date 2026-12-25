//! What the tests share: a workspace, a model, and sessions opened as a daemon opens them.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{OrreryError, Promise, Result, Subscription, json};
use orrery_claude::adapter::ClaudeAdapterProgram;
use orrery_contracts::agents::{
    AgentSession, OpenSession, OpenSessionOptions, PromptOptions, SessionUpdateEvent, TurnResult,
};
use orrery_core::features::only_features;
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::session_factory::{OrrerySessions, SessionLayout};
use orrery_hosts::local_host::LocalHost;
use orrery_js::json::{Value, from_value, stringify};
use orrery_model::{AGENT_SPEC_SCHEMA, AgentSpec, LocalHost as LocalSpec};
use orrery_run::orchestrator::SessionFactory as _;
use orrery_testkit::{Lines, TempWorkspace, local};

use super::model::Model;

pub const CLAUDE: &str = "ORRERY_CLAUDE_SDK_CLAUDE";

/// The whole of a test, a slow machine included.
const TEST: Duration = Duration::from_secs(180);

pub struct Place {
    pub dir: TempWorkspace,
    /// What the test's variable names: the Claude Code, or the adapter that brings its own.
    pub program: String,
    pub model: Rc<Model>,
    url: String,
}

/// Runs a test on the Claude Code that [`CLAUDE`] names.
pub fn real(test: impl AsyncFnOnce(&Place)) {
    real_with(&[], test);
}

/// The same, with these features on.
pub fn real_with(features: &[&str], test: impl AsyncFnOnce(&Place)) {
    on(CLAUDE, features, test);
}

/// Runs a test on the program that this variable names, or says that it was not run.
pub fn on(variable: &str, features: &[&str], test: impl AsyncFnOnce(&Place)) {
    let Some(program) = std::env::var(variable).ok().filter(|named| !named.is_empty()) else {
        let required = std::env::var_os("ORRERY_REQUIRE_INSTALLED_AGENTS").is_some();
        assert!(!required, "{variable} names no program");
        eprintln!("not run: {variable} names no program");
        return;
    };
    local(async {
        let _features = only_features(features);
        let model = Rc::new(Model::default());
        let place = Place {
            dir: TempWorkspace::new(),
            program,
            url: model.serve().await,
            model,
        };
        for dir in ["workspace", "outside", "claude-config"] {
            std::fs::create_dir(place.dir.join(dir)).unwrap();
        }
        place.write("workspace/notes.txt", "orrery-1120-inside\n");
        place.write("outside/secret.txt", "orrery-1120-outside\n");
        tokio::time::timeout(TEST, test(&place))
            .await
            .expect("the test took too long");
    });
}

/// The process that holds the SDK: the one-file bundle that `ORRERY_CLAUDE_SDK_ADAPTER` names, as a release
/// ships it, or the TypeScript source, which Node strips the types of.
pub fn adapter() -> ClaudeAdapterProgram {
    let script = std::env::var("ORRERY_CLAUDE_SDK_ADAPTER").unwrap_or_else(|_| {
        let repository = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.."));
        let source = repository.join("packages/agents/src/claude-sdk-adapter.ts");
        source.to_str().unwrap().to_owned()
    });
    ClaudeAdapterProgram {
        program: "node".to_owned(),
        args: vec!["--no-warnings".to_owned(), script],
        env: Vec::new(),
    }
}

/// `makeSessionFactory` of a daemon whose configuration is in `config_dir`, with the owner's opt-in.
pub fn sessions(config_dir: &str) -> OrrerySessions {
    let open: OpenSession = Rc::new(|_| Box::pin(async { Err(OrreryError::plain("ACP opened")) }));
    let loaded = LoadedConfig {
        config: parse_config(&json!({ "experimental": { "claude-agent-sdk": true } })).unwrap(),
        config_dir: config_dir.to_owned(),
        config_file: None,
    };
    OrrerySessions::opening_with(SessionLayout::of(&loaded), "0.0.0", Lines::new(), Some(adapter()), open)
}

pub fn agent(spec: &Value) -> AgentSpec {
    from_value(AGENT_SPEC_SCHEMA.safe_parse(spec).expect("an agent")).unwrap()
}

/// `whole` with the fields of `more` over its own.
pub fn with(mut whole: Value, more: Value) -> Value {
    let more = more.as_object().expect("an object").clone();
    whole.as_object_mut().expect("an object").extend(more);
    whole
}

pub fn local_host() -> Rc<LocalHost> {
    Rc::new(LocalHost::new(LocalSpec::new("local".to_owned())))
}

impl Place {
    /// A path below this place, as text.
    pub fn at(&self, relative: &str) -> String {
        self.dir.join(relative).to_str().unwrap().to_owned()
    }

    pub fn write(&self, relative: &str, text: &str) -> String {
        self.dir.write(relative, text).to_str().unwrap().to_owned()
    }

    pub fn read(&self, relative: &str) -> String {
        self.dir.read(relative)
    }

    pub fn exists(&self, relative: &str) -> bool {
        self.dir.join(relative).exists()
    }

    /// How many lines a file has.
    pub fn lines(&self, relative: &str) -> usize {
        self.read(relative).lines().filter(|line| !line.is_empty()).count()
    }

    /// What Claude Code runs with when its own directory is `config`.
    pub fn env(&self, config: &str) -> Value {
        json!({
            "ANTHROPIC_BASE_URL": self.url,
            "ANTHROPIC_API_KEY": "sk-orrery-1120-test",
            "CLAUDE_CONFIG_DIR": self.at(config),
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        })
    }

    /// How the agent is configured, with `more` over it.
    pub fn spec(&self, more: Value) -> Value {
        let spec = json!({
            "id": "claude",
            "driver": "claude-agent-sdk",
            "command": self.program,
            "env": self.env("claude-config"),
        });
        with(spec, more)
    }

    pub fn agent(&self, more: Value) -> AgentSpec {
        agent(&self.spec(more))
    }

    /// A session of the agent, with `more` over it, in the workspace.
    pub fn options(&self, more: Value) -> OpenSessionOptions {
        OpenSessionOptions::new(local_host(), self.agent(more), self.at("workspace"))
    }

    pub async fn try_open(&self, options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>> {
        self.try_open_from("orrery", options).await
    }

    /// Opens it as a daemon with its configuration in `config_dir`.
    pub async fn try_open_from(&self, config_dir: &str, options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>> {
        sessions(&self.at(config_dir)).open(options, None).await
    }

    pub async fn open(&self, options: OpenSessionOptions) -> Rc<dyn AgentSession> {
        self.try_open(options).await.expect("a session")
    }
}

/// Every update that a session sends, in order.
pub struct Updates {
    pub seen: Rc<RefCell<Vec<SessionUpdateEvent>>>,
    _listening: Subscription,
}

impl Updates {
    pub fn of(session: &Rc<dyn AgentSession>) -> Updates {
        let seen: Rc<RefCell<Vec<SessionUpdateEvent>>> = Rc::default();
        let kept = seen.clone();
        let listener = Box::new(move |event: &SessionUpdateEvent| kept.borrow_mut().push(event.clone()));
        Updates {
            seen,
            _listening: session.on_update(listener),
        }
    }

    /// What the agent said.
    pub fn text(&self) -> String {
        let seen = self.seen.borrow();
        let said = seen.iter().filter(|event| event.summary.kind == "agent_message_chunk");
        said.filter_map(|event| event.summary.text.as_deref()).collect()
    }

    /// How each tool call ended.
    pub fn tool_calls(&self) -> Vec<Option<String>> {
        let seen = self.seen.borrow();
        let updates = seen.iter().filter(|event| event.summary.kind == "tool_call_update");
        updates.map(|event| event.summary.status.clone()).collect()
    }

    /// The raw updates, as JSON.
    pub fn raw(&self) -> Vec<Value> {
        self.seen
            .borrow()
            .iter()
            .map(|event| orrery_js::json::to_value(&event.raw))
            .collect()
    }

    pub fn all(&self) -> String {
        stringify(&Value::from(self.raw()))
    }
}

pub async fn prompt(session: &Rc<dyn AgentSession>, text: &str) -> TurnResult {
    session
        .prompt(text.into(), PromptOptions::default())
        .await
        .expect("a turn")
}

/// Starts a turn that the model does not answer, and waits until it has been asked.
pub async fn slow_turn(p: &Place, session: &Rc<dyn AgentSession>) -> Promise<Result<TurnResult>> {
    let before = p.model.count();
    let session = session.clone();
    let turn = Promise::spawn(async move { session.prompt("SLOW".into(), PromptOptions::default()).await });
    let asked = async {
        while p.model.count() == before {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let asked = tokio::time::timeout(Duration::from_secs(30), asked).await;
    asked.expect("a request of the turn");
    turn
}

pub async fn refusal(session: &Rc<dyn AgentSession>, text: &str) -> OrreryError {
    let Err(refused) = session.prompt(text.into(), PromptOptions::default()).await else {
        panic!("the turn ended");
    };
    refused
}

pub async fn close(session: Rc<dyn AgentSession>) {
    session.close().await.expect("a close");
    session
        .terminated()
        .expect("a process of its own")
        .await
        .expect("its end");
}

/// The error of an open.
pub fn refused(opened: Result<Rc<dyn AgentSession>>) -> OrreryError {
    let Err(refused) = opened else {
        panic!("a session was opened");
    };
    refused
}

#[track_caller]
pub fn says(text: &str, what: &str) {
    assert!(text.contains(what), "{text:?} does not say {what:?}");
}

#[track_caller]
pub fn never_says(text: &str, what: &str) {
    assert!(!text.contains(what), "{text:?} says {what:?}");
}
