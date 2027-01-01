//! What the suites against the real pinned Codex share: a workspace, a `CODEX_HOME` that points
//! Codex at the model stand-in, and a session opened on them.
//!
//! They run when `ORRERY_CODEX_BIN` names the pinned Codex, and `ORRERY_CODEX_ADAPTER` the ACP
//! adapter for the few that compare the two routes. The workflow rust-daemon.yml sets them. Without
//! them a test here says that it was skipped, as its TypeScript does, or fails where
//! `ORRERY_REQUIRE_INSTALLED_AGENTS` is set.

pub mod evidence;
pub mod model;
pub mod wire;

use std::cell::RefCell;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{OrreryError, Result, Subscription};
use orrery_codex::codex_app_server_config::{CodexApprovalPolicy, CodexSandboxMode, CodexThreadPolicy};
use orrery_codex::codex_app_server_session::open_codex_app_server_session;
use orrery_codex::codex_app_server_session::options::OpenCodexAppServerSessionOptions;
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, AgentSpec, HostLayer, LocalHost as LocalSpec, PromptOptions,
    SessionUpdateEvent, SpawnAgentOptions, TurnResult,
};
use orrery_hosts::local_host::LocalHost;
use orrery_js::json::{Value, json};
use orrery_schema::Parse;

use model::ModelStandIn;

/// The environment variable that Codex reads the stand-in's key from.
pub const KEY: &str = "ORRERY_CODEX_TEST_KEY";
pub const KEY_VALUE: &str = "sk-orrery-codex-test";

/// The pinned Codex, when this machine has it.
pub fn codex() -> Option<String> {
    std::env::var("ORRERY_CODEX_BIN").ok().filter(|path| !path.is_empty())
}

/// The pinned ACP adapter, when this machine has it.
pub fn adapter() -> Option<String> {
    std::env::var("ORRERY_CODEX_ADAPTER")
        .ok()
        .filter(|path| !path.is_empty())
}

/// Whether a test may not say that it was skipped, as in the workflow that installs the agents.
pub fn required() -> bool {
    std::env::var_os("ORRERY_REQUIRE_INSTALLED_AGENTS").is_some()
}

/// Run a test of the real Codex, for at most `seconds`; skipped on a machine without it.
pub fn real(seconds: u64, test: impl Future<Output = ()>) {
    if codex().is_none() {
        assert!(!required(), "ORRERY_CODEX_BIN does not name the pinned Codex");
        println!("skipped: ORRERY_CODEX_BIN does not name the pinned Codex");
        return;
    }
    orrery_testkit::local(async {
        let limit = Duration::from_secs(seconds);
        tokio::time::timeout(limit, test).await.expect("the test took too long");
    });
}

/// A workspace, a `CODEX_HOME` and a model of the test's own.
pub struct Place {
    pub model: Rc<ModelStandIn>,
    root: PathBuf,
}

impl Place {
    /// Under the system's temporary directory.
    pub async fn new() -> Place {
        Self::below(&std::env::temp_dir()).await
    }

    /// Under the user's home, as their workspace would be: a workspace-write sandbox may always
    /// write the temporary directory, so no path to protect can be there.
    pub async fn in_home() -> Place {
        Self::below(&std::env::home_dir().expect("a home directory")).await
    }

    async fn below(parent: &Path) -> Place {
        let dir = tempfile::Builder::new()
            .prefix(".orrery-codex-test-")
            .tempdir_in(parent)
            .expect("a temporary directory")
            .keep();
        let place = Place {
            model: ModelStandIn::start().await,
            root: dir.canonicalize().expect("its real path"),
        };
        fs::create_dir(place.join("work")).expect("a workspace");
        fs::create_dir(place.join("codex-home")).expect("a CODEX_HOME");
        place.configure(&[], &[]);
        place
    }

    /// A path below this place's root.
    pub fn join(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    /// The same, as the text that options take.
    pub fn path(&self, relative: &str) -> String {
        text(&self.join(relative))
    }

    pub fn workspace(&self) -> PathBuf {
        self.join("work")
    }

    pub fn codex_home(&self) -> PathBuf {
        self.join("codex-home")
    }

    /// Codex's `config.toml`: the stand-in is its provider. `keys` are more top-level keys, which
    /// must come before any table, and `tables` what comes after.
    pub fn configure(&self, keys: &[&str], tables: &[&str]) {
        let base_url = format!("base_url = \"{}\"", self.model.url());
        let env_key = format!("env_key = \"{KEY}\"");
        let provider = [
            "[model_providers.standin]",
            "name = \"standin\"",
            &base_url,
            "wire_api = \"responses\"",
            &env_key,
        ];
        let model = ["model = \"gpt-5.5\"", "model_provider = \"standin\""];
        let lines = [&model[..], keys, &provider[..], tables].concat();
        fs::write(self.codex_home().join("config.toml"), lines.join("\n") + "\n").expect("a config.toml");
    }

    /// The environment of the agent's spec.
    pub fn env(&self) -> Value {
        json!({
            "CODEX_HOME": self.path("codex-home"),
            KEY: KEY_VALUE,
            "NO_PROXY": "127.0.0.1",
            "no_proxy": "127.0.0.1",
        })
    }

    /// The agent's spec, `more` over it.
    pub fn agent(&self, more: Value) -> AgentSpec {
        let mut spec = json!({
            "id": "codex",
            "command": codex().expect("the pinned Codex"),
            "driver": "codex-app-server",
            "env": self.env(),
        });
        for (key, value) in more.as_object().expect("an object") {
            spec[key] = value.clone();
        }
        AgentSpec::parse(&spec).expect("an agent")
    }

    /// Options for a session that asks for what its workspace-write sandbox refuses.
    pub fn options(&self) -> OpenCodexAppServerSessionOptions {
        self.options_for(CodexSandboxMode::WorkspaceWrite)
    }

    pub fn options_for(&self, sandbox: CodexSandboxMode) -> OpenCodexAppServerSessionOptions {
        let thread = CodexThreadPolicy {
            approval_policy: CodexApprovalPolicy::OnRequest,
            sandbox,
        };
        OpenCodexAppServerSessionOptions::new(local_host(), self.agent(json!({})), self.path("work"), thread)
    }

    pub async fn open(&self) -> Rc<dyn AgentSession> {
        open(self.options()).await
    }

    pub fn exists(&self, relative: &str) -> bool {
        self.join(relative).exists()
    }

    pub fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.join(relative)).unwrap_or_else(|error| panic!("{relative}: {error}"))
    }

    pub fn write(&self, relative: &str, text: &str) -> PathBuf {
        let file = self.join(relative);
        fs::create_dir_all(file.parent().expect("a directory")).expect("directories");
        fs::write(&file, text).expect("a file");
        file
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "tool outputs Codex sent the model:\n{}",
                self.model.outputs.borrow().join("\n")
            );
        }
        // Codex may still be writing its files as it stops.
        for _ in 0..10 {
            if fs::remove_dir_all(&self.root).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

pub fn text(path: &Path) -> String {
    path.to_str().expect("a path in UTF-8").to_owned()
}

/// Why it failed.
#[track_caller]
pub fn failure<T>(result: Result<T>) -> OrreryError {
    result.err().expect("a failure")
}

#[track_caller]
pub fn assert_contains(text: &str, part: &str) {
    assert!(text.contains(part), "{text:?} does not contain {part:?}");
}

pub fn local_host() -> Rc<dyn AgentHost> {
    Rc::new(LocalHost::new(LocalSpec::new("local".to_owned())))
}

pub async fn open(options: OpenCodexAppServerSessionOptions) -> Rc<dyn AgentSession> {
    let session: Result<_> = open_codex_app_server_session(options).await;
    session.expect("a session")
}

/// This machine, keeping every agent process it starts.
pub struct WatchedHost {
    host: Rc<dyn AgentHost>,
    pub started: RefCell<Vec<Rc<dyn AgentProcessHandle>>>,
}

impl WatchedHost {
    pub fn new() -> Rc<WatchedHost> {
        Rc::new(WatchedHost {
            host: local_host(),
            started: RefCell::default(),
        })
    }
}

#[async_trait(?Send)]
impl HostLayer for WatchedHost {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.host
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        let process = self.host.spawn_agent(agent, options).await?;
        self.started.borrow_mut().push(process.clone());
        Ok(process)
    }
}

/// Prompt, and wait for the turn's end for at most a minute.
pub async fn prompt(session: &Rc<dyn AgentSession>, text: &str) -> TurnResult {
    prompt_with(session, text, PromptOptions::default()).await
}

pub async fn prompt_with(session: &Rc<dyn AgentSession>, text: &str, options: PromptOptions) -> TurnResult {
    let options = PromptOptions {
        timeout_ms: options.timeout_ms.or(Some(60_000)),
        ..options
    };
    session.prompt(text.into(), options).await.expect("a turn")
}

/// Every update that a session sends, in order.
pub struct Updates {
    seen: Rc<RefCell<Vec<SessionUpdateEvent>>>,
    _listening: Subscription,
}

impl Updates {
    pub fn of(session: &Rc<dyn AgentSession>) -> Updates {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let kept = seen.clone();
        let listener = Box::new(move |event: &SessionUpdateEvent| kept.borrow_mut().push(event.clone()));
        Updates {
            seen,
            _listening: session.on_update(listener),
        }
    }

    pub fn all(&self) -> Vec<SessionUpdateEvent> {
        self.seen.borrow().clone()
    }

    pub fn any(&self, matches: impl Fn(&SessionUpdateEvent) -> bool) -> bool {
        self.seen.borrow().iter().any(matches)
    }
}

/// Wait until `ready` holds, for at most `seconds`.
#[track_caller]
pub fn within(seconds: u64, ready: impl Fn() -> bool) -> impl Future<Output = ()> {
    let caller = std::panic::Location::caller();
    async move {
        let limit = Duration::from_secs(seconds);
        let waited = tokio::time::timeout(limit, async {
            while !ready() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        assert!(
            waited.await.is_ok(),
            "still not so after {seconds} seconds, at {caller}"
        );
    }
}
