//! Where a session opens with `driver: codex-app-server` (#1154), and where it is refused before
//! anything starts: only with the experimental flag on (#1168), and only on Orrery's own machine.
//!
//! From packages/cli/test/codex-app-server-driver-1154.test.ts, its cases about `makeSessionFactory`.
//! A host that is neither local nor SSH cannot be made here; what is said of one is tested with
//! `codex_app_server_refused` in orrery-codex.

use std::cell::Cell;

use orrery_base::LogLevel;
use orrery_contracts::agents::{
    AgentProcessHandle, HostLayer, HostSpec, LocalHost as LocalSpec, SpawnAgentOptions, SshHost as SshSpec,
};
use orrery_hosts::create_host;
#[cfg(unix)]
use orrery_js::json::from_value;
use orrery_schema::Parse;
use orrery_testkit::{Lines, TempWorkspace, local};
use pretty_assertions::assert_eq;

use super::*;
use crate::config_file::parse_config;

/// A host that counts what asked it to start an agent.
struct Watched {
    host: Rc<dyn AgentHost>,
    spawned: Cell<usize>,
}

impl Watched {
    fn at(spec: HostSpec) -> Rc<Self> {
        Rc::new(Watched {
            host: create_host(spec),
            spawned: Cell::new(0),
        })
    }

    fn here() -> Rc<Self> {
        Self::at(LocalSpec::new("local".to_owned()).into())
    }
}

#[async_trait(?Send)]
impl HostLayer for Watched {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.host
    }

    async fn spawn_agent(&self, _: &AgentSpec, _: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        self.spawned.set(self.spawned.get() + 1);
        Err(OrreryError::plain("an agent was started"))
    }
}

/// The factory of a workspace, whose ACP client only counts its opens.
struct Factory {
    root: TempWorkspace,
    sessions: OrrerySessions,
    opened: Rc<Cell<usize>>,
    lines: Rc<Lines>,
}

impl Factory {
    fn with(experimental: Json) -> Self {
        let root = TempWorkspace::new();
        let config = json!({ "storeDir": ".orrery", "experimental": experimental });
        let loaded = LoadedConfig {
            config: parse_config(&config).unwrap(),
            config_dir: root.path().to_str().unwrap().to_owned(),
            config_file: None,
        };
        let opened = Rc::new(Cell::new(0));
        let acp: OpenSession = Rc::new({
            let opened = opened.clone();
            move |_| {
                opened.set(opened.get() + 1);
                Box::pin(async { Err(OrreryError::plain("ACP opened")) })
            }
        });
        let lines = Lines::new();
        let sessions = OrrerySessions::opening_with(SessionLayout::of(&loaded), "1.2.3", lines.clone(), None, acp);
        Factory {
            root,
            sessions,
            opened,
            lines,
        }
    }

    /// With the owner's opt-in.
    fn on() -> Self {
        Self::with(json!({ "codex-app-server": true }))
    }

    fn path(&self, relative: &str) -> String {
        self.root.join(relative).to_str().unwrap().to_owned()
    }

    fn options(&self, host: &Rc<Watched>, agent: Json) -> OpenSessionOptions {
        let agent = AgentSpec::parse(&agent).unwrap();
        OpenSessionOptions::new(host.clone(), agent, self.root.path().to_str().unwrap())
    }

    async fn refuses(&self, options: OpenSessionOptions) -> OrreryError {
        self.sessions.open(options, None).await.err().expect("a refusal")
    }

    /// Why the factory does not open a session of `agent` on `host`, with nothing started and nothing
    /// opened over ACP.
    async fn starts_nothing(&self, host: &Rc<Watched>, options: OpenSessionOptions) -> OrreryError {
        let error = self.refuses(options).await;
        assert_eq!(self.opened.get(), 0, "opened over ACP: {error}");
        assert_eq!(host.spawned.get(), 0, "started: {error}");
        error
    }
}

/// An agent on the driver, with `more` in its configuration.
fn codex(more: Json) -> Json {
    let mut agent = json!({ "id": "codex", "command": "codex", "driver": "codex-app-server" });
    agent.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    agent
}

// ------------------------------------------------- the experimental codex-app-server flag (#1168)

#[test]
fn refuses_the_agent_while_the_flag_is_off_before_anything_starts_and_names_the_opt_in() {
    local(async {
        let factory = Factory::with(json!({}));
        let host = Watched::here();
        let options = factory.options(&host, codex(json!({})));
        let error = factory.starts_nothing(&host, options).await;
        assert!(error.is(ErrorCode::NotSupported));
        assert_eq!(
            error.details(),
            json!({ "agentId": "codex", "feature": "codex-app-server" }).as_object()
        );
        assert!(
            error.message().contains("experimental: { codex-app-server: true }"),
            "{error}"
        );
    });
}

#[test]
fn leaves_an_agent_on_the_acp_route_alone_with_the_flag_off() {
    local(async {
        let factory = Factory::with(json!({}));
        let options = factory.options(&Watched::here(), json!({ "id": "codex", "command": "codex-acp" }));
        assert_eq!(factory.refuses(options).await.message(), "ACP opened");
    });
}

// --------------------------- where a session opens, and where it is refused before anything starts

// The driver starts nothing on Windows and macOS: Orrery has verified no Codex for them.
#[cfg(unix)]
#[test]
fn opens_the_driver_on_this_machine_never_acp_and_says_it_is_experimental() {
    if !cfg!(target_os = "linux") {
        return;
    }
    local(async {
        let factory = Factory::on();
        let host = Watched::here();
        // A Codex that is not there: the driver's own launch refuses it, which shows the route ran.
        let missing = json!({ "command": factory.path("no-such-codex") });
        let mut options = factory.options(&host, codex(missing));
        let lines = Lines::new();
        options.logger = Some(lines.clone());
        let error = factory.starts_nothing(&host, options).await;
        assert!(error.is(ErrorCode::AgentNotFound), "{error}");
        assert!(!error.message().contains("not qualified yet"), "{error}");
        assert!(error.message().contains("no-such-codex"), "{error}");
        let warned: Vec<_> = lines
            .all()
            .into_iter()
            .filter(|line| line.level == LogLevel::Warn)
            .collect();
        let [warned] = &warned[..] else {
            panic!("not one warning: {warned:?}");
        };
        assert_eq!(
            warned.message,
            "agent runs on the experimental Codex app-server driver, which is not qualified as a guard (#1165)"
        );
        assert_eq!(Json::Object(warned.fields.clone()), json!({ "agentId": "codex" }));
        // The session's own logger has it, not the daemon's too.
        assert_eq!(factory.lines.all(), []);
    });
}

/// #1171 review. Each way Codex could be handed `CODEX_EXEC_SERVER_URL`, or a relay setting of the same
/// family, is refused on the plain local route, which passes no executor.
#[cfg(unix)]
mod an_executor_codex_would_take_from_its_environment {
    use std::os::unix::fs::PermissionsExt;

    use orrery_contracts::agents::SecretsConfig;
    use pretty_assertions::assert_eq;

    use super::*;

    const URL: &str = "CODEX_EXEC_SERVER_URL";

    async fn refused(env: Json, name: &str) {
        let factory = Factory::on();
        let host = Watched::here();
        // An inert fixture: a "codex" that exists but must never run, and a secret source that must never
        // be read. It is not there, so reading it would be the refusal.
        let ran = factory.root.join("codex-ran");
        let codex_bin = factory
            .root
            .write("codex", &format!("#!/bin/sh\ntouch '{}'\n", ran.display()));
        std::fs::set_permissions(&codex_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut options = factory.options(&host, codex(json!({ "command": codex_bin, "env": env })));
        let source = json!({ "host": "local", "provider": "file", "path": factory.path("secret-was-read") });
        options.secrets = Some(from_value::<SecretsConfig>(json!({ "exec": source })).unwrap());
        let error = factory.starts_nothing(&host, options).await;
        assert!(error.is(ErrorCode::NotSupported), "{error}");
        let details = error.details().expect("details");
        assert_eq!(details["reason"], json!("codex-exec-server-override"));
        assert_eq!(details["name"], json!(name));
        assert!(!ran.exists(), "Codex ran");
    }

    #[test]
    fn is_refused_before_any_spawn_or_secret_read() {
        local(async {
            let noise = "CODEX_EXEC_SERVER_NOISE_REGISTRY_URL";
            for (name, value) in [
                (URL, json!("ws://127.0.0.1:1/")),
                ("codex_exec_server_url", json!("ws://127.0.0.1:1/")),
                (noise, json!("https://x/")),
                (URL, json!({ "secret": "exec" })),
            ] {
                refused(json!({ name: value }), name).await;
            }
        });
    }

    /// Codex inherits what Orrery itself was started with. In a process of its own, for a test cannot give
    /// the variable to the others.
    #[test]
    fn is_refused_in_orrerys_own_environment_too() {
        let name = std::thread::current().name().expect("the test's name").to_owned();
        if std::env::var_os(URL).is_none() {
            let mut own = std::process::Command::new(std::env::current_exe().unwrap());
            let ran = own
                .args([&name, "--exact"])
                .env(URL, "ws://127.0.0.1:1/")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&ran.stdout);
            assert!(ran.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        local(refused(json!({}), URL));
    }
}

#[test]
fn refuses_the_exec_gate_route_at_the_gates_admission_starting_nothing() {
    local(async {
        let factory = Factory::on();
        let host = Watched::here();
        let options = factory.options(&host, codex(json!({ "codexExecGate": "experimental" })));
        let error = factory.starts_nothing(&host, options).await;
        assert!(
            error
                .message()
                .contains("has codexExecGate: experimental, and Orrery refuses the session"),
            "{error}"
        );
    });
}

#[test]
fn still_refuses_an_ssh_host_until_the_route_is_qualified() {
    local(async {
        let factory = Factory::on();
        let host = Watched::at(SshSpec::new("box".to_owned(), "box.example".to_owned()).into());
        let options = factory.options(&host, codex(json!({})));
        let error = factory.starts_nothing(&host, options).await;
        assert!(
            error.message().contains("the route is not qualified yet (#1165)"),
            "{error}"
        );
    });
}

#[test]
fn leaves_an_agent_on_the_acp_route_to_the_acp_launch() {
    local(async {
        let factory = Factory::on();
        let agent = codex(json!({ "driver": "acp", "command": "codex-acp" }));
        let options = factory.options(&Watched::here(), agent);
        assert_eq!(factory.refuses(options).await.message(), "ACP opened");
        assert_eq!(factory.opened.get(), 1);
    });
}
