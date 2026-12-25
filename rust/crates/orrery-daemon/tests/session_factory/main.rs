//! What the daemon's session factory adds to an agent's session, with the agent played by the test.
//! From packages/cli/test/own-memory-wiring-1399.test.ts, and the cases of `makeSessionFactory` in
//! packages/cli/test/bootstrap.test.ts, tool-only-factory-1881.test.ts and
//! codex-exec-gate-route-1026.test.ts that open nothing.

mod pre_tool_hook;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, SystemClock, json};
use orrery_contracts::agents::registry::AgentRegistry;
use orrery_contracts::agents::{
    AgentHost, AgentSession, ConfigOptionValue, OpenSession, OpenSessionOptions, SessionConfigOption, SessionLayer,
    SessionMetaContext,
};
use orrery_core::features::only_features;
use orrery_daemon::config_file::{LoadedConfig, orrery_protected_paths, parse_config};
use orrery_daemon::session_factory::{HookInstall, OrrerySessions, SessionLayout, StandingGrants};
use orrery_guards::claude_pre_tool_hook::run_claude_runtime_attestation;
use orrery_guards::permissions::permission_policy_path;
use orrery_hosts::local_host::LocalHost;
use orrery_hosts::ssh_host::{SshHost, SshHostOptions};
use orrery_js::json::{from_value, parse, to_value};
use orrery_model::{AGENT_SPEC_SCHEMA, AgentSpec, LocalHost as LocalSpec, SshHost as SshSpec};
use orrery_run::orchestrator::SessionFactory as _;
use orrery_testkit::{FakeSession, Lines, TempWorkspace, local};

fn claude() -> Json {
    json!({ "name": "@agentclientprotocol/claude-agent-acp", "version": "0.109.1" })
}

fn codex() -> Json {
    json!({ "name": "@agentclientprotocol/codex-acp", "version": "2.18.0" })
}

/// A session that is in a mode, and takes the one it is given.
struct InMode {
    session: Rc<dyn AgentSession>,
    mode: RefCell<String>,
    closed: Cell<bool>,
}

#[async_trait(?Send)]
impl SessionLayer for InMode {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.session
    }
    fn config_options(&self) -> Vec<SessionConfigOption> {
        let options = json!([{
            "id": "mode",
            "name": "Mode",
            "type": "select",
            "currentValue": *self.mode.borrow(),
            "options": [{ "value": "default", "name": "Manual" }, { "value": "auto", "name": "Auto" }],
        }]);
        from_value(options).unwrap()
    }
    async fn set_config_option(&self, _: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        self.mode.replace(value.to_js_string());
        Ok(SessionLayer::config_options(self))
    }
    async fn close(&self) -> Result<()> {
        self.closed.set(true);
        self.session.close().await
    }
}

/// What an agent was opened with.
#[derive(Default)]
struct Seen {
    options: Option<OpenSessionOptions>,
    meta: Option<Json>,
}

const AGENT_PID: u32 = 4242;

/// Answers one of the agent's ACP extension methods, by what the agent was opened with.
type Ext = Rc<dyn Fn(&Seen, String, JsonObject) -> LocalBoxFuture<'static, Result<Json>>>;

/// The agent the test plays, as it starts.
struct Agent {
    /// Who it says it is at `initialize`.
    info: Option<Json>,
    ext: Ext,
    /// Fires when it goes before its session is open.
    ended: AbortSignal,
    /// The Claude Code process that runs the session-start hook, when the agent is given one.
    runtime: Option<u32>,
}

impl Agent {
    fn that_says(info: Option<Json>) -> Self {
        Agent {
            info,
            ext: Rc::new(|_, method, _| Box::pin(async move { Err(OrreryError::plain(format!("no {method}"))) })),
            ended: AbortSignal::never(),
            runtime: None,
        }
    }

    async fn starts(self: Rc<Self>, seen: Rc<RefCell<Seen>>, options: OpenSessionOptions) -> Result<()> {
        let meta = options.session_meta.clone();
        seen.borrow_mut().options = Some(options);
        let Some(meta) = meta else {
            return Ok(());
        };
        let (agent, asked) = (self.clone(), seen.clone());
        let context = SessionMetaContext {
            agent_info: self.info.clone().map(|info| from_value(info).unwrap()),
            ext: Rc::new(move |method, params| (agent.ext)(&asked.borrow(), method, params)),
            agent_pid: Some(AGENT_PID),
            signal: self.ended.clone(),
        };
        let meta = meta(context).await?.map(Json::Object);
        seen.borrow_mut().meta = meta.clone();
        // Claude Code runs the session-start attestation before `session/new` returns.
        let args = "/claudeCode/options/settings/hooks/SessionStart/0/hooks/0/args";
        let start = meta.and_then(|meta| meta.pointer(args).cloned());
        if let (Some(args), Some(runtime)) = (start, self.runtime) {
            let args: Vec<String> = from_value(args).unwrap();
            let attested =
                run_claude_runtime_attestation(&args[1..], r#"{"hook_event_name":"SessionStart"}"#, runtime).await;
            assert_eq!(attested.exit_code, 0, "{attested:?}");
        }
        Ok(())
    }
}

/// A factory in its own workspace whose ACP client is this test.
struct Factory {
    workspace: TempWorkspace,
    sessions: StandingGrants,
    agents: Rc<AgentRegistry>,
    seen: Rc<RefCell<Seen>>,
    session: Rc<InMode>,
}

impl Factory {
    /// The agent says at `initialize` that it is `agent_info`.
    fn of(agent_info: Option<Json>) -> Self {
        Self::playing(Agent::that_says(agent_info), json!({}), HookInstall::default())
    }

    fn playing(agent: Agent, config: Json, hook: HookInstall) -> Self {
        let workspace = TempWorkspace::new();
        let agents = Rc::new(AgentRegistry::new(Rc::new(SystemClock)));
        let session = Rc::new(InMode {
            session: Rc::new(FakeSession::new("s", "agent")),
            mode: RefCell::new("default".to_owned()),
            closed: Cell::default(),
        });
        let seen: Rc<RefCell<Seen>> = Rc::default();
        let agent = Rc::new(agent);
        let open: OpenSession = {
            let (seen, session) = (seen.clone(), session.clone());
            Rc::new(move |options| {
                let (starting, session) = (agent.clone().starts(seen.clone(), options), session.clone());
                Box::pin(async move { starting.await.map(|()| session as Rc<dyn AgentSession>) })
            })
        };
        let loaded = LoadedConfig {
            config: parse_config(&config).unwrap(),
            config_dir: workspace.path().to_str().unwrap().to_owned(),
            config_file: None,
        };
        let sessions = StandingGrants {
            agents: agents.clone(),
            sessions: Rc::new(
                OrrerySessions::opening_with(SessionLayout::of(&loaded), "0.0.0", Lines::new(), None, open)
                    .installing(hook),
            ),
        };
        Factory {
            workspace,
            sessions,
            agents,
            seen,
            session,
        }
    }

    fn options(&self, agent: Json) -> OpenSessionOptions {
        let mut whole = json!({ "id": "agent", "command": "agent-acp" });
        whole
            .as_object_mut()
            .unwrap()
            .extend(agent.as_object().unwrap().clone());
        let agent: AgentSpec = from_value(AGENT_SPEC_SCHEMA.safe_parse(&whole).unwrap()).unwrap();
        self.agents.add_agent(agent.clone()).unwrap();
        let host = Rc::new(LocalHost::new(LocalSpec::new("local".to_owned())));
        self.agents.add_host(host.clone()).unwrap();
        OpenSessionOptions::new(host, agent, self.workspace.join("work").to_str().unwrap())
    }

    async fn open(&self, options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>> {
        self.sessions.open(options, None).await
    }

    /// The error of an open that never reached the ACP client.
    async fn refused(&self, options: OpenSessionOptions, code: ErrorCode) -> OrreryError {
        let Err(refused) = self.open(options).await else {
            panic!("a session was opened");
        };
        assert!(
            self.seen.borrow().options.is_none(),
            "it reached the agent: {refused:?}"
        );
        assert!(refused.is(code), "{refused:?}");
        refused
    }

    fn env(&self) -> Option<Json> {
        self.seen.borrow().options.as_ref().unwrap().env.as_ref().map(to_value)
    }

    fn meta(&self) -> Option<Json> {
        self.seen.borrow().meta.clone()
    }
}

fn ssh_box() -> Rc<dyn AgentHost> {
    let spec = SshSpec::new("box".to_owned(), "box.example".to_owned());
    Rc::new(SshHost::new(spec, SshHostOptions::default()))
}

fn record(session: &Rc<dyn AgentSession>) -> Option<Json> {
    session.own_memory().map(to_value)
}

mod own_memory {
    use super::*;

    #[test]
    fn with_project_memory_off_every_agent_starts_as_before_whatever_own_memory_says() {
        local(async {
            let _features = only_features(&[]);
            for (info, agent) in [
                (Some(claude()), json!({ "ownMemory": "on" })),
                (Some(codex()), json!({})),
                (None, json!({ "ownMemory": "off" })),
            ] {
                let factory = Factory::of(info);
                let session = factory.open(factory.options(agent)).await.unwrap();
                assert_eq!((factory.env(), factory.meta(), record(&session)), (None, None, None));
            }
        });
    }

    #[test]
    fn it_switches_claude_codes_own_memory_off_by_default() {
        local(async {
            let _features = only_features(&["project-memory"]);
            let factory = Factory::of(Some(claude()));
            let mut options = factory.options(json!({}));
            options.env = Some([("KEEP".to_owned(), "1".to_owned())].into());
            let session = factory.open(options).await.unwrap();
            let settings = json!({ "autoMemoryEnabled": false, "env": { "CLAUDE_CODE_DISABLE_AUTO_MEMORY": "1" } });
            assert_eq!(
                factory.meta(),
                Some(json!({ "claudeCode": { "options": { "settings": settings } } }))
            );
            // Codex's variable is set on every agent, since it is read before the agent says who it is.
            assert_eq!(
                factory.env(),
                Some(json!({ "KEEP": "1", "CODEX_CONFIG": r#"{"features":{"memories":false}}"# }))
            );
            assert_eq!(
                record(&session),
                Some(json!({
                    "asked": "off",
                    "switch": "claude-code-settings",
                    "sent": "off",
                    "effect": "unknown",
                    "acceptanceCoveredAdapter": true,
                    "agentInfo": claude(),
                }))
            );
        });
    }

    #[test]
    fn a_session_refuses_codexs_title_thread_only_where_it_switched_codexs_memories_off() {
        local(async {
            // #2507
            let off = async |agent: Json| {
                let factory = Factory::of(Some(codex()));
                factory.open(factory.options(agent)).await.unwrap();
                let seen = factory.seen.borrow();
                seen.options.as_ref().unwrap().codex_own_memory_off
            };
            let project_memory = only_features(&["project-memory"]);
            assert!(off(json!({})).await);
            assert!(off(json!({ "ownMemory": "off" })).await);
            assert!(!off(json!({ "ownMemory": "on" })).await);
            // Orrery could not set the switch, and the session's record says so.
            assert!(!off(json!({ "env": { "CODEX_CONFIG": "not json" } })).await);
            drop(project_memory);
            let _features = only_features(&[]);
            assert!(!off(json!({})).await);
        });
    }

    #[test]
    fn it_switches_it_on_when_the_agent_asks_beside_its_own_claude_settings() {
        local(async {
            let _features = only_features(&["project-memory"]);
            let factory = Factory::of(Some(claude()));
            let agent = json!({ "ownMemory": "on", "claudeCode": { "settingSources": ["project"] } });
            let session = factory.open(factory.options(agent)).await.unwrap();
            let options = json!({
                "settingSources": ["project"],
                "allowDangerouslySkipPermissions": false,
                "settings": { "autoMemoryEnabled": true, "env": { "CLAUDE_CODE_DISABLE_AUTO_MEMORY": "0" } },
            });
            assert_eq!(factory.meta(), Some(json!({ "claudeCode": { "options": options } })));
            let record = record(&session).unwrap();
            assert_eq!(
                [&record["asked"], &record["sent"], &record["effect"], &record["switch"]],
                ["on", "on", "unknown", "claude-code-settings"]
            );
        });
    }

    #[test]
    fn it_switches_codexs_memories_through_its_codex_config_keeping_the_agents_own() {
        local(async {
            let _features = only_features(&["project-memory"]);
            let factory = Factory::of(Some(codex()));
            let agent = json!({ "env": { "CODEX_CONFIG": r#"{"model":"m"}"# } });
            let session = factory.open(factory.options(agent)).await.unwrap();
            let env = factory.env().unwrap();
            assert_eq!(
                parse(env["CODEX_CONFIG"].as_str().unwrap()).unwrap(),
                json!({ "model": "m", "features": { "memories": false } })
            );
            assert_eq!(factory.meta(), None);
            assert_eq!(
                record(&session),
                Some(json!({
                    "asked": "off",
                    "switch": "codex-config",
                    "sent": "off",
                    "effect": "unknown",
                    "acceptanceCoveredAdapter": true,
                    "agentInfo": codex(),
                }))
            );
        });
    }

    #[test]
    fn it_assumes_memory_on_for_an_agent_it_has_no_switch_for_and_starts_it_all_the_same() {
        local(async {
            let _features = only_features(&["project-memory"]);
            let gemini = json!({ "name": "gemini-cli", "version": "0.40.0" });
            let factory = Factory::of(Some(gemini.clone()));
            let session = factory.open(factory.options(json!({}))).await.unwrap();
            assert_eq!(factory.meta(), None);
            assert_eq!(
                record(&session),
                Some(json!({
                    "asked": "off",
                    "switch": "none",
                    "effect": "assumed-on",
                    "acceptanceCoveredAdapter": false,
                    "agentInfo": gemini,
                }))
            );
        });
    }

    #[test]
    fn it_does_not_set_codexs_variable_on_another_host_from_a_guess() {
        local(async {
            let _features = only_features(&["project-memory"]);
            let factory = Factory::of(Some(codex()));
            let mut options = factory.options(json!({}));
            options.host = ssh_box();
            let session = factory.open(options).await.unwrap();
            assert_eq!(factory.env(), None);
            let record = record(&session).unwrap();
            assert_eq!([&record["switch"], &record["effect"]], ["none", "assumed-on"]);
        });
    }
}

mod an_acp_agent {
    use super::*;

    /// #271: the sidecar a run's session evaluates has to be the file the daemon's `inputs.answer`
    /// appends to, or an "allow always" the person was told was recorded never decides anything.
    #[test]
    fn is_bound_to_the_permission_sidecar_the_daemon_writes_and_to_orrerys_own_files() {
        local(async {
            let _features = only_features(&[]);
            let factory = Factory::of(None);
            factory.open(factory.options(json!({}))).await.unwrap();
            let dir = factory.workspace.path().to_str().unwrap().to_owned();
            let seen = factory.seen.borrow();
            let options = seen.options.as_ref().unwrap();
            // The workspace sidecar, first and alone: a user-scoped file layers under it later (ADR 0009).
            assert_eq!(options.permission_files, Some(vec![permission_policy_path(&dir)]));
            assert_eq!(
                permission_policy_path(&dir),
                factory.workspace.join("orrery.permissions.json").to_str().unwrap()
            );
            // And Orrery's own files beside it, so no agent policy can open them (C4-01).
            let protected = orrery_protected_paths(&dir, ".orrery", None);
            assert_eq!(options.protected_paths, Some(protected));
        });
    }

    #[test]
    fn that_is_claude_is_moved_to_manual_mode_and_kept_there() {
        local(async {
            let _features = only_features(&[]);
            let factory = Factory::of(Some(claude()));
            factory.session.mode.replace("auto".to_owned());
            let session = factory.open(factory.options(json!({}))).await.unwrap();
            assert_eq!(*factory.session.mode.borrow(), "default");
            let auto = ConfigOptionValue::Choice("auto".to_owned());
            let refused = session.set_config_option("mode", auto).await.unwrap_err();
            assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
            assert_eq!(*factory.session.mode.borrow(), "default");
        });
    }

    #[test]
    fn that_is_not_claude_keeps_its_mode() {
        local(async {
            let _features = only_features(&[]);
            let factory = Factory::of(Some(codex()));
            factory.session.mode.replace("auto".to_owned());
            let session = factory.open(factory.options(json!({}))).await.unwrap();
            assert_eq!(*factory.session.mode.borrow(), "auto");
            let manual = ConfigOptionValue::Choice("default".to_owned());
            session.set_config_option("mode", manual).await.unwrap();
            assert_eq!(*factory.session.mode.borrow(), "default");
        });
    }

    #[test]
    fn with_claude_code_settings_is_refused_when_it_is_not_claude() {
        local(async {
            let _features = only_features(&[]);
            let factory = Factory::of(Some(codex()));
            let options = factory.options(json!({ "claudeCode": { "settingSources": [] } }));
            let Err(refused) = factory.open(options).await else {
                panic!("a session was opened");
            };
            assert!(
                refused.message().contains("apply only to the Claude ACP adapter"),
                "{refused:?}"
            );
        });
    }

    #[test]
    fn of_a_guarded_provider_is_checked_before_it_starts() {
        local(async {
            let _features = only_features(&[]);
            let factory = Factory::of(None);
            // Copilot CLI, unpinned and without its own settings directory.
            let options = factory.options(json!({ "command": "copilot", "args": ["--acp"] }));
            let refused = factory.refused(options, ErrorCode::ConfigInvalid).await;
            assert!(
                refused.message().starts_with("Copilot agent 'agent' cannot start: "),
                "{refused:?}"
            );
        });
    }

    #[test]
    fn is_not_opened_read_only() {
        local(async {
            let _features = only_features(&[]);
            let factory = Factory::of(None);
            let mut options = factory.options(json!({}));
            options.read_only = true;
            let refused = factory.refused(options, ErrorCode::NotSupported).await;
            assert!(
                refused.message().contains("cannot run a code review step"),
                "{refused:?}"
            );
        });
    }
}

/// #1881: no route the factory opens takes an agent's own tools away but the Claude Agent SDK route.
#[test]
fn a_tool_only_session_is_refused_before_anything_opens() {
    local(async {
        // With the coordinator flag off, as a release runs unless its owner opts in.
        let _features = only_features(&[]);
        let config = json!({ "experimental": { "claude-agent-sdk": true, "codex-app-server": true } });
        for (agent, route) in [
            (json!({ "id": "acp", "command": "claude-agent-acp" }), "acp"),
            (
                json!({ "id": "sdk", "command": "claude", "driver": "claude-agent-sdk" }),
                "claude-agent-sdk",
            ),
            (
                json!({ "id": "codex", "command": "codex", "driver": "codex-app-server" }),
                "codex-app-server",
            ),
        ] {
            let factory = Factory::playing(Agent::that_says(None), config.clone(), HookInstall::default());
            let mut options = factory.options(agent);
            options.own_tools_none = true;
            let refused = factory.refused(options, ErrorCode::NotSupported).await;
            let details = refused.details().unwrap();
            assert_eq!(
                [&details["reason"], &details["route"]],
                ["tool-only-unavailable", route]
            );
        }
    });
}

/// #1026: every session that asks for Orrery's gate in Codex's executor path is refused.
mod the_codex_exec_gate {
    use super::*;

    fn gated() -> Json {
        json!({ "id": "codex", "command": "codex-acp", "codexExecGate": "experimental" })
    }

    #[test]
    fn is_refused_before_anything_opens_with_the_layouts_reason_first() {
        local(async {
            let _features = only_features(&[]);
            let factory = Factory::of(None);
            let mut options = factory.options(gated());
            options.cwd = factory.workspace.path().to_str().unwrap().to_owned();
            std::fs::create_dir(factory.workspace.join(".orrery")).unwrap();
            let refused = factory.refused(options, ErrorCode::NotSupported).await;
            let reasons = refused.details().unwrap()["reasons"].as_array().unwrap().clone();
            assert!(
                reasons[0].as_str().unwrap().contains("is Orrery's config directory"),
                "{reasons:?}"
            );
            assert_eq!(
                reasons.last().unwrap(),
                "Orrery does not start Codex on this route yet (#1026)"
            );
        });
    }

    #[test]
    fn is_refused_on_another_machine_and_together_with_the_hook() {
        local(async {
            let _features = only_features(&[]);
            let factory = Factory::of(None);
            let mut options = factory.options(gated());
            options.host = ssh_box();
            let refused = factory.refused(options, ErrorCode::NotSupported).await;
            assert!(
                refused
                    .message()
                    .contains("runs on ssh host box; the gate route applies only to agents on Orrery's own machine"),
                "{refused:?}"
            );
            // Built past the schema, which refuses both.
            let mut options = factory.options(gated());
            options.agent.native_tool_hook = from_value(json!("experimental")).unwrap();
            let refused = factory.refused(options, ErrorCode::NotSupported).await;
            assert!(
                refused.message().contains("has both codexExecGate and nativeToolHook"),
                "{refused:?}"
            );
        });
    }
}
