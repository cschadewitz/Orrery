//! The session factory's options for a Codex app-server session (#1154): each option Orrery's runs
//! give a session reaches the driver, Orrery's own files are bound, and each one the driver does not
//! carry yet is refused rather than dropped.
//!
//! From packages/cli/test/codex-app-server-factory-1154.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, FakeClock, Promise, system_clock};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentRegistry, AgentSession, AgentSpec, JudgePermission, LocalHost as LocalSpec, LocalMcpCallContext,
    LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult, PermissionInfo, ProtectedPaths,
    SecretSpawnOptions, SessionSecretPlan, TurnResult,
};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_hosts::local_host::LocalHost;
use orrery_js::json::{Value, to_value};
use orrery_model::RunStatus;
use orrery_model::features::only_features;
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::Parse;
use orrery_store::memory_stores;
use orrery_testkit::{FakeSession, TempWorkspace, local};
use pretty_assertions::assert_eq;

use super::*;

fn agent(more: Value) -> AgentSpec {
    let mut spec = json!({ "id": "codex", "command": "codex", "driver": "codex-app-server" });
    let fields = spec.as_object_mut().expect("an object");
    fields.extend(more.as_object().expect("an object").clone());
    AgentSpec::parse(&spec).expect("an agent")
}

fn base() -> OpenSessionOptions {
    let host = LocalHost::new(LocalSpec::new("local".to_owned()));
    OpenSessionOptions::new(Rc::new(host), agent(json!({})), "/w")
}

fn mapped(change: impl FnOnce(&mut OpenSessionOptions)) -> OpenCodexAppServerSessionOptions {
    let mut options = base();
    change(&mut options);
    codex_app_server_session_options(&options, "1.2.3").expect("options the driver carries")
}

fn judge() -> JudgePermission {
    Rc::new(|_, _| unreachable!("not asked"))
}

/// Whether both are the one callback.
fn same<T: ?Sized>(given: &Option<Rc<T>>, carried: &Option<Rc<T>>) -> bool {
    matches!((given, carried), (Some(given), Some(carried)) if Rc::ptr_eq(given, carried))
}

#[test]
fn carries_every_option_orrerys_runs_give_a_session_with_orrerys_files_bound() {
    let secret_values = Rc::new(RefCell::new(Vec::new()));
    let continuities = Rc::new(RefCell::new(Vec::new()));
    let protected = ProtectedPaths {
        read_only: vec!["/cfg/orrery.yaml".to_owned(), "/cfg/.orrery".to_owned()],
        no_access: vec!["/cfg/keys".to_owned()],
        agent_areas: Some(vec!["/cfg/.orrery/work".to_owned()]),
    };
    let secrets = json!({ "tok": { "host": "local", "provider": "env", "name": "TOKEN" } });
    let mut options = base();
    options.env = Some([("A".to_owned(), "1".to_owned())].into());
    options.secrets = Some(orrery_js::json::from_value(secrets).unwrap());
    options.authorize_secret_use = Some(Rc::new(|_| unreachable!("not asked")));
    options.ask_permission = Some(Rc::new(|_, _, _| unreachable!("not asked")));
    options.ask_elicitation = Some(Rc::new(|_, _, _| unreachable!("not asked")));
    options.permission_files = Some(vec!["/cfg/orrery.permissions.json".to_owned()]);
    options.protected_paths = Some(protected.clone());
    options.judge_permission = Some(judge());
    options.judge_kinds = Some(JudgeKinds {
        command: Some(judge()),
        ..JudgeKinds::default()
    });
    options.on_permission = Some(Rc::new(|_: PermissionInfo| unreachable!("nothing asked")));
    options.resume_session_id = Some("thr_old".to_owned());
    options.require_context_recovery = true;
    let seen = continuities.clone();
    options.on_session_continuity = Some(Rc::new(move |continuity| seen.borrow_mut().push(continuity)));
    let redacted = secret_values.clone();
    options.on_secret_values = Some(Rc::new(move |values| redacted.borrow_mut().extend_from_slice(values)));
    // Every run supplies it; nothing on this route invokes it (Orrery's read is not admitted, #1173).
    options.record_fs_operation = Some(Rc::new(|_| unreachable!("not recorded")));
    options.exit_grace_ms = Some(5);
    options.cancel_grace_ms = Some(6);
    options.secret_delivery = Some(Rc::new(EnvSecretDelivery));
    options.relay_mcp_servers = Some(RelayMcpServers::Always(false));

    // Every field by name, so that a new one has to be looked at here.
    let OpenCodexAppServerSessionOptions {
        host,
        agent,
        cwd,
        thread,
        orrery_version,
        env,
        secrets,
        authorize_secret_use,
        ask_permission,
        ask_elicitation,
        permission_files,
        policy_protected_paths,
        protected_paths,
        judge_permission,
        judge_kinds,
        on_permission,
        orrery_tools,
        on_secret_values,
        resume_thread_id,
        require_context_recovery,
        on_session_continuity,
        cancel_grace_ms,
        overrides,
        one_question,
        on_codex_version,
        tool_hooks,
        delegated_prompts,
        record_fs_operation,
        on_verified_config,
        on_mcp_server_status,
        on_account,
        on_rate_limits,
        logger,
        clock,
        request_timeout_ms,
        on_token_usage,
        on_update,
        fork,
        recovery: _,
        native_tool_hook,
        executor,
        launch_seal: _,
    } = codex_app_server_session_options(&options, "1.2.3").unwrap();
    assert!(Rc::ptr_eq(&host, &options.host));
    assert_eq!(agent, options.agent);
    assert_eq!(cwd, "/w");
    assert_eq!(thread, CODEX_FACTORY_THREAD);
    assert_eq!(orrery_version.as_deref(), Some("1.2.3"));
    assert_eq!(env, options.env);
    assert_eq!(to_value(&secrets), to_value(&options.secrets));
    assert!(same(&options.authorize_secret_use, &authorize_secret_use));
    assert!(same(&options.ask_permission, &ask_permission));
    assert!(same(&options.ask_elicitation, &ask_elicitation));
    assert_eq!(permission_files, ["/cfg/orrery.permissions.json"]);
    assert_eq!(policy_protected_paths, Some(protected));
    assert_eq!(protected_paths, ["/cfg/orrery.yaml", "/cfg/.orrery", "/cfg/keys"]);
    assert!(same(&options.judge_permission, &judge_permission));
    assert!(same(&options.judge_kinds.unwrap().command, &judge_kinds.command));
    assert_eq!(kinds(&judge_kinds), ["command"]);
    assert!(same(&options.on_permission, &on_permission));
    let tools = orrery_tools.expect("Orrery's step tools");
    assert!(!tools.read);
    assert!(tools.peers.is_none());
    on_secret_values.expect("the redaction")(&["s3cret".to_owned()]).unwrap();
    assert_eq!(*secret_values.borrow(), ["s3cret"]);
    assert_eq!(resume_thread_id.as_deref(), Some("thr_old"));
    assert!(require_context_recovery);
    let told = on_session_continuity.expect("the continuity");
    told(CodexSessionContinuity::New);
    told(CodexSessionContinuity::Loaded);
    told(CodexSessionContinuity::LoadFailed);
    assert_eq!(
        to_value(&*continuities.borrow()),
        json!([
            { "mode": "fresh", "reason": "new" },
            { "mode": "loaded", "reason": "load-supported" },
            { "mode": "fresh", "reason": "load-failed" },
        ])
    );
    assert_eq!(overrides.exit_grace_ms, Some(5));
    assert_eq!(cancel_grace_ms, Some(6));

    // Nothing else is set.
    assert!(one_question.is_none() && on_codex_version.is_none() && tool_hooks.is_none() && !delegated_prompts);
    assert!(record_fs_operation.is_none() && on_verified_config.is_none() && on_mcp_server_status.is_none());
    assert!(on_account.is_none() && on_rate_limits.is_none() && logger.is_none() && clock.is_none());
    assert!(request_timeout_ms.is_none() && on_token_usage.is_none() && on_update.is_none() && fork.is_none());
    assert!(native_tool_hook.is_none() && executor.is_none());

    let policy = (CODEX_FACTORY_THREAD.approval_policy, CODEX_FACTORY_THREAD.sandbox);
    assert_eq!(
        policy,
        (CodexApprovalPolicy::OnRequest, CodexSandboxMode::WorkspaceWrite)
    );
}

/// The kinds of judge set.
fn kinds(kinds: &JudgeKinds) -> Vec<&'static str> {
    [
        ("edit", &kinds.edit),
        ("mcp", &kinds.mcp),
        ("command", &kinds.command),
        ("network", &kinds.network),
        ("outside_path", &kinds.outside_path),
        ("plan", &kinds.plan),
        ("elicitation", &kinds.elicitation),
        ("prompt", &kinds.prompt),
    ]
    .into_iter()
    .filter_map(|(name, judge)| judge.is_some().then_some(name))
    .collect()
}

/// A delivery that is not Orrery's own.
struct Broker;

impl AgentSecretDelivery for Broker {
    fn kind(&self) -> &str {
        "broker"
    }
    fn spawn_options(&self, _: &SessionSecretPlan) -> SecretSpawnOptions {
        unreachable!("nothing starts")
    }
}

#[test]
fn refuses_naming_it_each_option_the_driver_does_not_carry_yet() {
    type Change = fn(&mut OpenSessionOptions);
    fn judges(o: &mut OpenSessionOptions) -> &mut JudgeKinds {
        o.judge_kinds.get_or_insert_default()
    }
    let cases: [(Change, &str); 12] = [
        (
            |o| o.additional_directories = Some(vec!["/other".to_owned()]),
            "additional directories yet.",
        ),
        (
            |o| o.secret_delivery = Some(Rc::new(Broker)),
            "a secret delivery other than environment variables yet.",
        ),
        (
            |o| o.session_meta = Some(Rc::new(|_| unreachable!("not asked"))),
            "ACP session metadata yet.",
        ),
        (
            |o| o.admission = Some(Promise::resolved(Ok(()))),
            "a runtime admission yet.",
        ),
        (
            |o| o.relay_mcp_servers = Some(RelayMcpServers::Always(true)),
            "relayed MCP servers yet.",
        ),
        (
            |o| o.relay_mcp_servers = Some(RelayMcpServers::When(Rc::new(|_| true))),
            "relayed MCP servers yet.",
        ),
        (
            |o| o.require_embedded_context = Some(Rc::new(|| OrreryError::plain("x"))),
            "embedded context yet.",
        ),
        (
            |o| o.authorize_capability_delivery = Some(Rc::new(|| unreachable!("not asked"))),
            "capability delivery yet.",
        ),
        (
            |o| judges(o).edit = Some(judge()),
            "a judge for edits or MCP calls yet (#1185).",
        ),
        (
            |o| judges(o).mcp = Some(judge()),
            "a judge for edits or MCP calls yet (#1185).",
        ),
        // No ask on this route a person is shown for these (#1187).
        (
            |o| judges(o).outside_path = Some(judge()),
            "a judge for outside paths or plans yet (#1187).",
        ),
        (
            |o| judges(o).plan = Some(judge()),
            "a judge for outside paths or plans yet (#1187).",
        ),
    ];
    for (change, what) in cases {
        let mut options = base();
        change(&mut options);
        let refused = codex_app_server_session_options(&options, "1.2.3");
        let error = refused
            .err()
            .unwrap_or_else(|| panic!("the options were accepted: {what}"));
        assert_eq!(*error.code(), ErrorCode::NotSupported, "{what}");
        let why = format!(
            "agent codex has driver: codex-app-server, which does not carry {what} Orrery refuses the session rather \
             than run it without; remove driver to run Codex through its ACP adapter."
        );
        assert_eq!(error.message(), why);
        let option = what.split(" yet").next().unwrap();
        assert_eq!(
            to_value(&error.details()),
            json!({ "agentId": "codex", "option": option })
        );
    }
    // The network judge is carried, alone or with command advice (#1184).
    let network = mapped(|o| judges(o).network = Some(judge()));
    assert_eq!(kinds(&network.judge_kinds), ["network"]);
    // Advice on an MCP server's form and on a delegated task is carried (#1187).
    let advice = mapped(|o| {
        judges(o).elicitation = Some(judge());
        judges(o).prompt = Some(judge());
    });
    assert_eq!(kinds(&advice.judge_kinds), ["elicitation", "prompt"]);
    // An empty list is no directory.
    mapped(|o| o.additional_directories = Some(Vec::new()));
}

#[test]
fn opens_a_code_review_steps_session_on_a_read_only_thread() {
    // #1176
    let review = mapped(|o| o.read_only = true);
    assert_eq!(review.thread.approval_policy, CodexApprovalPolicy::OnRequest);
    assert_eq!(review.thread.sandbox, CodexSandboxMode::ReadOnly);
    assert_eq!(mapped(|_| {}).thread, CODEX_FACTORY_THREAD);
    // A review session starts no MCP server; an ordinary one keeps the agent's.
    let servers = json!([{ "name": "m", "command": "m", "args": [], "env": { "K": { "secret": "s" } } }]);
    let with_servers = || agent(json!({ "mcpServers": servers }));
    let review = mapped(|o| {
        o.agent = with_servers();
        o.read_only = true;
        o.record_fs_operation = Some(Rc::new(|_| unreachable!("not recorded")));
    });
    assert_eq!(review.agent.mcp_servers, []);
    let ordinary = mapped(|o| o.agent = with_servers());
    assert_eq!(ordinary.agent.mcp_servers, with_servers().mcp_servers);
    // A review session gets none of Orrery's own tools, nor their record (#1173).
    assert!(review.orrery_tools.is_none());
    assert!(review.record_fs_operation.is_none());
}

#[test]
fn reports_codexs_usage_limits_as_the_agents_every_bucket_known_so_far() {
    // #1179
    let reported = Rc::new(RefCell::new(Vec::new()));
    let reports = reported.clone();
    let options = mapped(|o| {
        o.on_usage_limits = Some(Rc::new(move |limits| reports.borrow_mut().push(limits)));
        o.clock = Some(Rc::new(FakeClock::at(1_796_292_000_000)));
    });
    let report = options.on_rate_limits.expect("a reporter");
    let bucket = |limit_id: Option<&str>, used_percent: u32, limit_name: Option<&str>| {
        let weekly = json!({ "usedPercent": 10, "windowDurationMins": 10_080, "resetsAt": null });
        orrery_codex::codex_app_server_account::merge_codex_rate_limits(
            None,
            &json!({
                "limitId": limit_id,
                "limitName": limit_name,
                "primary": { "usedPercent": used_percent, "windowDurationMins": 300, "resetsAt": 1_796_299_200 },
                "secondary": if limit_id.is_none() { weekly } else { Value::Null },
                "planType": "pro",
                "rateLimitReachedType": null,
            }),
        )
    };
    report(Some(&bucket(None, 42, None)));
    report(Some(&bucket(Some("gpt-5.5-codex"), 70, Some("GPT-5.5-Codex"))));
    report(Some(&bucket(None, 88, None)));
    let window = |name: &str, used: u32, minutes: u32, resets_at: Option<&str>| json!({ "name": name, "usedPercent": used, "windowDurationMins": minutes, "resetsAt": resets_at });
    let noon = Some("2026-12-03T12:00:00.000Z");
    assert_eq!(
        to_value(reported.borrow().last().unwrap()),
        json!({
            "observedAt": "2026-12-03T10:00:00.000Z",
            "plan": "pro",
            "windows": [
                window("5-hour window", 88, 300, noon),
                window("weekly window", 10, 10_080, None),
                window("GPT-5.5-Codex 5-hour window", 70, 300, noon),
            ],
        })
    );
    // What Codex reported no longer holds (a new account or process): the agent has none.
    report(None);
    assert_eq!(reported.borrow().last(), Some(&None));
    report(Some(&bucket(Some("gpt-5.5-codex"), 71, None)));
    let known = reported.borrow().last().unwrap().clone().expect("limits");
    assert_eq!(known.windows.len(), 1);
    assert!(mapped(|_| {}).on_rate_limits.is_none());
}

#[test]
fn carries_the_agents_own_mcp_servers_to_the_session() {
    // #1163
    let servers = json!([{ "name": "m", "command": "m", "args": ["--x"], "env": { "K": { "secret": "s" } } }]);
    let own = agent(json!({ "mcpServers": servers }));
    let given = own.mcp_servers.clone();
    assert_eq!(given.len(), 1);
    assert_eq!(mapped(|o| o.agent = own).agent.mcp_servers, given);
}

/// One of the engine's own MCP servers.
struct Served(LocalMcpServerInfo, Vec<LocalMcpTool>);

fn server(name: &str, tools: &[&str]) -> Rc<dyn LocalMcpServer> {
    let tool = |name: &&str| LocalMcpTool {
        name: (*name).to_owned(),
        description: (*name).to_owned(),
        input_schema: json!({ "type": "object" }).as_object().unwrap().clone(),
    };
    let info = LocalMcpServerInfo {
        name: name.to_owned(),
        version: "0".to_owned(),
    };
    Rc::new(Served(info, tools.iter().map(tool).collect()))
}

#[async_trait(?Send)]
impl LocalMcpServer for Served {
    fn name(&self) -> &str {
        &self.0.name
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.0
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &self.1
    }
    async fn call(&self, _: &str, _: Value, _: AbortSignal, _: LocalMcpCallContext) -> Result<LocalMcpToolResult> {
        unreachable!("not called")
    }
}

#[test]
fn offers_the_peer_tools_of_a_participant_only_with_their_feature_on() {
    // #376: of the TypeScript's mapping, which no test there covers.
    let served = |o: &mut OpenSessionOptions| {
        o.local_mcp_servers = Some(vec![server("orrery-memory", &[]), server(ORRERY_PEERS_SERVER, &[])]);
    };
    let peers = |options: OpenCodexAppServerSessionOptions| {
        let peers = options.orrery_tools.expect("Orrery's step tools").peers;
        peers.map(|server| server.name().to_owned())
    };
    let off = only_features(&[]);
    assert_eq!(peers(mapped(served)), None);
    drop(off);
    let _on = only_features(&[PEER_COLLABORATION_FLAG]);
    assert_eq!(peers(mapped(served)).as_deref(), Some(ORRERY_PEERS_SERVER));
    assert_eq!(peers(mapped(|_| {})), None);
}

#[test]
fn gives_an_ordinary_session_the_project_memory_tools_the_engine_offers_and_a_code_review_none() {
    // #1815
    let offered = |o: &mut OpenSessionOptions| {
        o.local_mcp_servers = Some(vec![
            server("orrery-memory", &["memory_search", "other"]),
            server("elsewhere", &["memory_search"]),
        ]);
    };
    // Only Orrery's own server, and only its memory tools.
    let memory = mapped(offered).orrery_tools.unwrap().memory.unwrap();
    assert_eq!(memory.name(), "orrery-memory");
    let tools: Vec<&str> = memory.tools().iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(tools, ["memory_search"]);
    let review = mapped(|o| {
        offered(o);
        o.read_only = true;
    });
    assert!(review.orrery_tools.is_none());
    // A server the agent configures under the name keeps it, as on the ACP route.
    let own = json!([{ "name": "orrery-memory", "command": "m", "args": [], "env": {} }]);
    let own = mapped(|o| {
        offered(o);
        o.agent = agent(json!({ "mcpServers": own }));
    });
    let given = own.orrery_tools.unwrap();
    assert!(given.memory.is_none() && given.peers.is_none());
}

/// Maps each session's options as the factory does for this driver, and answers with a session that
/// ends its turn.
#[derive(Default)]
struct Mapping {
    given: RefCell<Option<OpenSessionOptions>>,
    mapped: RefCell<Option<OpenCodexAppServerSessionOptions>>,
}

#[async_trait(?Send)]
impl SessionFactory for Mapping {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        *self.mapped.borrow_mut() = Some(codex_app_server_session_options(&options, "1.2.3")?);
        let mut session = FakeSession::new("sess_1", &options.agent.id);
        session.cwd = options.cwd.clone();
        session.on_prompt = Some(Box::new(|_, _| {
            Box::pin(async { Ok(TurnResult::new(StopReason::EndTurn, 1)) })
        }));
        *self.given.borrow_mut() = Some(options);
        Ok(Rc::new(session))
    }
}

#[test]
fn accepts_the_options_the_orchestrator_opens_an_ordinary_agent_session_with() {
    local(async {
        let workspace = TempWorkspace::new();
        let agents = AgentRegistry::new(system_clock());
        let here = LocalHost::new(LocalSpec::new("local".to_owned()));
        agents.add_host(Rc::new(here)).unwrap();
        agents.add_agent(agent(json!({ "hostId": "local" }))).unwrap();
        let workflow = r#"
id: contract
name: contract
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: codex, prompt: "do it" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;
        let mut workflows = WorkflowRegistry::default();
        workflows.register(parse_workflow(workflow, "workflow").unwrap());
        let factory = Rc::new(Mapping::default());
        let mut options = OrchestratorOptions::new(
            memory_stores(None),
            Rc::new(agents),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            factory.clone(),
        );
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(workspace.path().to_string_lossy())));
        let orchestrator = Orchestrator::new(options);
        let start = StartRunOptions {
            workflow_id: Some("contract".to_owned()),
            ..StartRunOptions::default()
        };
        let run_id = orchestrator.start_run(start, None).await.unwrap();
        let state = orchestrator.run(&run_id).await.unwrap();
        assert_eq!(state.run.status, RunStatus::Completed);

        let given = factory.given.borrow_mut().take().expect("a session was opened");
        let mapped = factory.mapped.borrow_mut().take().expect("its options were mapped");
        // The orchestrator gives every ordinary session Orrery's file-executor record, which this
        // route does not carry: Orrery's step tools are on, its host-side read is not admitted (#1173).
        assert!(given.record_fs_operation.is_some());
        assert!(mapped.record_fs_operation.is_none());
        let tools = mapped.orrery_tools.expect("Orrery's step tools");
        assert!(!tools.read && tools.peers.is_none());
        // The run's redaction and answerer reach the driver,
        assert!(mapped.on_secret_values.is_some());
        assert!(mapped.ask_permission.is_some());
        // and so does the answerer of the agent's questions (#1170).
        assert!(mapped.ask_elicitation.is_some());
        assert_eq!(mapped.thread, CODEX_FACTORY_THREAD);
    });
}
