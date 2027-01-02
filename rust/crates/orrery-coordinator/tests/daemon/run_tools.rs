//! coordinator-run-tools-1893.test.ts, what needs a daemon: the coordinator's run tools and the coordinator
//! admit field (#1893, protocol 2.87). A scripted coordinator asks for `start_workflow` and `submit_request`
//! through the real daemon, gateway, guard and admission services; the owner approves over the wire; the run
//! is admitted once, as the approver, under the guards the person approved, and records the thread and
//! action it came through on `run.created` and on its run view. What needs no daemon is in
//! ../calls/run_tools.rs and crates/orrery-control/tests/admit_field.rs.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::configuration_generation::{ConfigurationGenerations, GenerationAssets, GenerationOptions};
use orrery_admission::direct_admission::DirectAdmissionService;
use orrery_admission::program::{RequestSubmissionOptions, RequestSubmissionService};
use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::{Permission, unrestricted};
use orrery_base::{FakeClock, Json, Promise, Resolver, Result, json, system_clock};
use orrery_control::admission_retry::{AdmissionRetryModel, AdmissionRetryOptions, never_attached};
use orrery_control::execution_runtime::{DaemonExecutionRuntime, ExecutionRuntimeOptions};
use orrery_control::request_submission::{
    ExecuteRun, RequestSubmissionModel, RequestSubmissionOptions as SubmissionModelOptions, RetrySubmissions,
};
use orrery_coordinator::gateway::CoordinatorMandateLimits;
use orrery_core::config::parse_orrery_config;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{parse, to_value};
use orrery_model::admission_retry::{AdmissionRetryFaults, RetryOptions, RetryResult};
use orrery_model::submission::{SubmissionAuthority, SubmissionResult};
use orrery_model::{OrreryEventPayload, SubmissionCommand};
use orrery_plan::MemoryAdmissionStore;
use orrery_protocol::generated::coordinator::{CoordinatorThreadResult, CoordinatorToolsListResult};
use orrery_protocol::handshake::HelloResult;
use orrery_protocol::{PROTOCOL_VERSION, RunsGetResult};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::live_input::LiveExecution as _;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::Orchestrator as RunOrchestrator;
use orrery_schema::Parse;
use orrery_server::DaemonOptions;
use orrery_store::admission_retry_store::{FileRetryClaimStore, RetryClaimStoreOptions};
use orrery_store::{EventRange, Stores, file_stores};
use orrery_sys::crypto::random_uuid;
use orrery_testkit::{TempWorkspace, local, until};
use pretty_assertions::assert_eq;

use crate::daemon::{Parts, hello, refused};
use crate::fixture::Fixture;
use crate::scripted::{Factory, ScriptedCoordinator, Step, call, say, text_of};
use crate::support::{assert_includes, coordinator_on};
use crate::workflow_drafts::Talk;

/// From packages/engine/test/request-submission-fixture.ts.
const PROGRAM: &str = r#"
id: program
name: Program
version: "1"
inputSchema:
  unknown: allow
  fields:
    request: { type: object }
    capturedGeneration: { type: string }
    token: { type: string, sensitive: true }
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges: [{ from: s, to: e }]
"#;

/// What `operator.preflight` pins of a launch, and `start_workflow` takes back.
const GUARDS: [&str; 4] = [
    "workflowId",
    "workflowVersion",
    "expectedWorkflowRevision",
    "expectedConfigGeneration",
];

/// The service, as the daemon's submissions under a retry key take it.
struct Submits(Rc<RequestSubmissionService>);

#[async_trait(?Send)]
impl RetrySubmissions for Submits {
    async fn submit_retry(
        &self,
        command: SubmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn SubmissionAuthority>,
    ) -> Result<RetryResult<SubmissionResult>> {
        self.0.submit_retry(&command, retry, authority).await
    }
}

/// The engine and what admits its runs, over the files of one store.
struct Admitting {
    orchestrator: Rc<Orchestrator>,
    generations: Rc<ConfigurationGenerations>,
    claims: Rc<RegisteredRetryClaims>,
    requests: Rc<RequestSubmissionService>,
    direct: Rc<DirectAdmissionService>,
}

impl Admitting {
    async fn over(stores: &Stores, store_dir: &str) -> Self {
        let program = parse_workflow(PROGRAM, "<inline>").unwrap();
        let mut workflows = WorkflowRegistry::default();
        workflows.register(program.clone());
        let options = OrchestratorOptions::new(
            stores.clone(),
            Rc::new(AgentRegistry::default()),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            Rc::new(Factory(ScriptedCoordinator::playing(Vec::new()))),
        );
        let orchestrator = Orchestrator::new(OrchestratorOptions {
            human_input: Some(Rc::new(PausingHumanInput)),
            ..options
        });
        let launches = Rc::downgrade(&orchestrator);
        let launches: std::rc::Weak<dyn RunOrchestrator> = launches;
        let options = GenerationOptions {
            store: Rc::new(stores.execution.clone()),
            workflows: stores.workflows.clone(),
            load_assets: Rc::new(move |_| {
                let assets = GenerationAssets {
                    workflows: vec![program.clone()],
                    ..GenerationAssets::default()
                };
                Box::pin(async move { Ok(assets) })
            }),
            admission: Rc::new(launches),
            validate_custom_node: None,
            node_types: None,
            restore_plugin_executors: None,
        };
        let config = json!({ "agents": [], "program": { "workflow": "program", "itemWorkflow": "program" } });
        let config = parse_orrery_config(&config).unwrap();
        let generations = ConfigurationGenerations::boot(options, &config, "fixture", None).await;
        let generations = Rc::new(generations.unwrap());
        orchestrator.generations.set(Some(generations.clone()));

        let claims = FileRetryClaimStore::new(RetryClaimStoreOptions {
            store_dir: store_dir.to_owned(),
            execution: stores.execution.clone(),
            faults: Rc::new(AdmissionRetryFaults),
            limits: None,
            lock_timeout_ms: None,
        });
        let claims = Rc::new(claims.unwrap());
        let claims = Rc::new(RegisteredRetryClaims::new(claims, Rc::new(AdmissionRetryFaults)));
        let requests = RequestSubmissionService::new(RequestSubmissionOptions {
            stores: orchestrator.stores().clone(),
            clock: system_clock(),
            admissions: Rc::new(MemoryAdmissionStore::default()),
            launches: generations.clone(),
            retries: Some(claims.clone()),
        });
        let direct = DirectAdmissionService::new(orchestrator.stores().clone(), claims.clone(), generations.clone());
        Admitting {
            orchestrator,
            generations,
            claims,
            requests: Rc::new(requests.unwrap()),
            direct: Rc::new(direct.unwrap()),
        }
    }

    /// Gives the daemon its admission models, whose runs `driving` drives.
    fn admit_for(&self, options: &mut DaemonOptions, driving: &Rc<Driving>) {
        let auth = options
            .auth
            .as_ref()
            .and_then(|auth| auth.token())
            .expect("token authentication");
        let identity = options.sources.identity.clone().expect("an identity");
        let runtime = DaemonExecutionRuntime::new(ExecutionRuntimeOptions {
            instance_id: identity.instance_id,
            workspace_id: Some(identity.workspace_id.clone()),
            orchestrator: self.orchestrator.clone(),
            credentials: auth.credentials.clone(),
            ownership: auth.ownership.clone(),
            revalidate_ms: None,
        });
        let runtime = Rc::new(runtime.unwrap());
        self.orchestrator.live_input.set(Some(runtime.clone()));
        self.orchestrator.admission_execution.set(Some(runtime.clone()));
        let execute = driving.execute(&self.orchestrator, &runtime);
        let attaches = runtime.clone();
        let check: ExecuteRun = Rc::new(move |run_id, authority| {
            let runtime = attaches.clone();
            Box::pin(async move { runtime.check_resume_authority(&run_id, authority).await })
        });
        assert!(driving.runtime.set(runtime).is_ok());

        let orchestrator = self.orchestrator.clone();
        let sources = &mut options.sources;
        sources.submission_workspace_id = Some(identity.workspace_id);
        sources.request_submissions = Some(Rc::new(RequestSubmissionModel::new(SubmissionModelOptions {
            runtime_activity: None,
            orchestrator: None,
            service: self.requests.clone(),
            retries: Some(Rc::new(Submits(self.requests.clone()))),
            execute: execute.clone(),
            check_resume_authority: Some(check),
            execution_failed: Rc::new(|_, _| ()),
            should_dispatch: Some(Rc::new(move |run_id| {
                let orchestrator = orchestrator.clone();
                Box::pin(async move { never_attached(&*orchestrator, &run_id).await })
            })),
        })));
        sources.admission_retries = Some(Rc::new(AdmissionRetryModel::new(AdmissionRetryOptions {
            runtime_activity: None,
            claims: self.claims.clone(),
            requests: self.requests.clone(),
            direct: self.direct.clone(),
            checkpoints: None,
            orchestrator: self.orchestrator.clone(),
            execute,
            check_resume_authority: None,
            execution_failed: Rc::new(|_, _| ()),
        })));
        let operator = options.operator.as_mut().expect("the operator reads");
        operator.generations = Some(self.generations.clone());
    }
}

/// What drives the admitted runs.
struct Driving {
    runtime: OnceCell<Rc<DaemonExecutionRuntime>>,
    /// What an admitted run waits on before it is driven: nothing, unless a test holds it.
    held: RefCell<Promise<()>>,
    /// The runs being driven.
    driven: Cell<usize>,
}

impl Driving {
    fn new() -> Rc<Self> {
        Rc::new(Driving {
            runtime: OnceCell::new(),
            held: RefCell::new(Promise::resolved(())),
            driven: Cell::new(0),
        })
    }

    fn execute(self: &Rc<Self>, orchestrator: &Rc<Orchestrator>, runtime: &Rc<DaemonExecutionRuntime>) -> ExecuteRun {
        let (driving, orchestrator, runtime) = (self.clone(), orchestrator.clone(), runtime.clone());
        Rc::new(move |run_id, authority| {
            let (driving, orchestrator, runtime) = (driving.clone(), orchestrator.clone(), runtime.clone());
            driving.driven.set(driving.driven.get() + 1);
            Box::pin(async move {
                let held = driving.held.borrow().clone();
                let run = Box::new(|| {
                    Box::pin(async {
                        held.await;
                        orchestrator.run(&run_id).await
                    }) as _
                });
                let driven = runtime.with_resume_authority(&run_id, authority, run).await;
                driving.driven.set(driving.driven.get() - 1);
                driven.map(drop)
            })
        })
    }

    /// Holds every run admitted from here on before its first step, until what this gives is resolved.
    fn hold(&self) -> Resolver<()> {
        let (held, release) = Promise::with_resolver();
        self.held.replace(held);
        release
    }
}

struct RunTools {
    talk: Talk,
    /// The guards the person approves.
    command: Json,
    driving: Rc<Driving>,
    _store: TempWorkspace,
}

impl std::ops::Deref for RunTools {
    type Target = Talk;
    fn deref(&self) -> &Talk {
        &self.talk
    }
}

impl RunTools {
    async fn start() -> Self {
        let store = TempWorkspace::new();
        let store_dir = store.path().to_str().unwrap();
        let stores = file_stores(store_dir, None, None).unwrap();
        let admitting = Admitting::over(&stores, store_dir).await;
        let driving = Driving::new();
        let fixture = Fixture {
            clock: FakeClock::new(),
            stores,
            orchestrator: admitting.orchestrator.clone(),
        };
        let drives = driving.clone();
        let parts = Parts {
            with: Some(Box::new(move |options| admitting.admit_for(options, &drives))),
            ..Parts::over(fixture)
        };
        let talk = Talk::over(parts, vec![vec![say("Ready.")]]).await;
        talk.section.borrow_mut().service.mandates = Some(CoordinatorMandateLimits {
            max_actions: 20,
            max_hours: 24,
        });
        let preflight = json!({ "target": talk.on.daemon.target, "purpose": "workflow", "workflowId": "program" });
        let preflight = talk.call("operator.preflight", preflight).await.unwrap();
        let mut command = json!({ "vars": {} });
        for guard in GUARDS {
            command[guard] = preflight[guard].clone();
        }
        RunTools {
            talk,
            command,
            driving,
            _store: store,
        }
    }

    /// Say "go", which the agent answers with `steps`, and wait for that turn to end.
    async fn go(&self, steps: Vec<Step>) {
        self.script.turns.replace(vec![steps, vec![say("Noted.")]]);
        self.turn("go").await;
    }

    /// The only action of `tool`.
    async fn action_of(&self, tool: &str) -> Json {
        let actions = self.actions().await;
        to_value(actions.iter().find(|action| action.tool == tool).expect("an action"))
    }

    fn stores(&self) -> &Stores {
        &self.on.daemon.fixture.stores
    }

    /// What the run's first event says of it.
    async fn created(&self, run_id: &str) -> Json {
        let first = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        let first = self.stores().events.read_range(run_id, first).await.unwrap().remove(0);
        let OrreryEventPayload::RunCreated(created) = first.payload else {
            panic!("the run begins with {first:?}");
        };
        to_value(&created)
    }

    async fn roots(&self) -> Vec<String> {
        let mut roots = Vec::new();
        for run_id in self.stores().events.list_runs().await.unwrap() {
            if self.created(&run_id).await.get("parentRunId").is_none() {
                roots.push(run_id);
            }
        }
        roots
    }

    /// The run as `runs.get` answers it.
    async fn view(&self, run_id: &str) -> Json {
        let read = self.call("runs.get", json!({ "runId": run_id })).await.unwrap();
        to_value(&RunsGetResult::parse(&read).unwrap().run)
    }

    fn workspace_id(&self) -> &str {
        &self.on.daemon.target.workspace_id
    }

    /// This daemon's own record of the run that `action` admitted.
    fn verified(&self, action: &Json) -> Json {
        json!({
            "workspaceId": self.workspace_id(),
            "threadId": self.thread,
            "actionId": action["id"],
            "attribution": "verified",
        })
    }

    /// The params of an operator command under a retry key.
    fn keyed(&self, command: &Json, key: &str) -> Json {
        json!({ "target": self.on.daemon.target, "command": command, "retry": { "idempotencyKey": key } })
    }

    /// The command that submits a request.
    fn request(&self) -> Json {
        let mut command = self.command.clone();
        command["title"] = json!("Coordinator request");
        command["body"] = json!("Synthetic task");
        command
    }

    /// The tools the thread of the credential `token` is offered.
    async fn offered(&self, token: &str) -> Vec<String> {
        let daemon = &self.on.daemon;
        let opened = daemon.call(token, "coordinator.threads.open", json!({})).await.unwrap();
        let thread = json!({ "threadId": opened["thread"]["id"] });
        let listed = daemon.call(token, "coordinator.tools.list", thread).await.unwrap();
        let listed = CoordinatorToolsListResult::parse(&listed).unwrap().tools;
        listed.into_iter().map(|tool| tool.name).collect()
    }

    /// Every call the agent made, in all its sessions, and what it was answered.
    fn answered(&self) -> Vec<(String, String)> {
        let records = self.script.records.borrow();
        let calls = records.iter().flat_map(|record| record.calls.borrow().clone());
        calls.map(|(tool, result)| (tool, text_of(&result))).collect()
    }

    /// Waits for the runs being driven, then closes the daemon and what they are driven under.
    async fn finish(self) {
        until(|| self.driving.driven.get() == 0).await;
        self.talk.on.daemon.close().await;
        self.driving.runtime.get().unwrap().close();
    }
}

/// `command`, which states the coordinator it came through.
fn stating(command: &Json, coordinator: &Json) -> Json {
    let mut command = command.clone();
    command["coordinator"] = coordinator.clone();
    command
}

#[test]
fn announces_the_admit_field_and_offers_the_run_tools_without_it_nor_the_target_or_retry_key() {
    let _coordinator = coordinator_on();
    local(async {
        let s = RunTools::start().await;
        let greeted = HelloResult::parse(&s.call("hello", hello()).await.unwrap()).unwrap();
        assert_eq!(greeted.protocol, PROTOCOL_VERSION);
        let fields = greeted.admit_fields.unwrap_or_default();
        assert!(fields.iter().any(|field| field == "coordinator"), "{fields:?}");
        let listed = s
            .call("coordinator.tools.list", json!({ "threadId": s.thread }))
            .await
            .unwrap();
        let listed = to_value(&CoordinatorToolsListResult::parse(&listed).unwrap().tools);
        let tool = |name: &str| {
            let mut tools = listed.as_array().unwrap().iter();
            tools
                .find(|tool| tool["name"] == name)
                .unwrap_or_else(|| panic!("no {name} in {listed:#}"))
        };
        // continue_run is offered where the daemon has continuation admission; this one has none.
        for name in [
            "start_workflow",
            "submit_request",
            "cancel_run",
            "reconcile_admission",
            "resume_run",
        ] {
            let effect = if name == "cancel_run" { "mutate" } else { "run" };
            assert_eq!(tool(name)["effect"], effect, "{name}");
        }
        let names =
            |schema: &Json| -> Vec<String> { schema["properties"].as_object().unwrap().keys().cloned().collect() };
        let start = &tool("start_workflow")["inputSchema"];
        assert_eq!(names(start), ["command"]);
        assert!(!names(&start["properties"]["command"]).contains(&"coordinator".to_owned()));
        assert_eq!(names(&tool("resume_run")["inputSchema"]), ["runId"]);
        s.finish().await;
    });
}

#[test]
fn start_workflow_admits_once_as_the_approver_under_the_approved_guards_recording_thread_and_action() {
    let _coordinator = coordinator_on();
    local(async {
        let s = RunTools::start().await;
        s.go(vec![call("start_workflow", json!({ "command": s.command }))])
            .await;
        let action = to_value(&s.actions().await[0]);
        let expected = json!({ "tool": "start_workflow", "status": "proposed", "args": { "command": s.command } });
        assert_includes(&action, expected);
        assert_eq!(s.roots().await, Vec::<String>::new());

        let id = action["id"].as_str().unwrap();
        let executed = s.approve(id).await;
        let key = format!("coordinator:{id}");
        let expected = json!({ "status": "executed", "outcome": "ok", "idempotencyKey": key });
        assert_includes(&executed, expected);
        let roots = s.roots().await;
        let run_id = &roots[0];
        let created = s.created(run_id).await;
        // This daemon's own coordinator path made the call, so the record is verified.
        assert_eq!(created["coordinator"], s.verified(&action));
        // The approver admitted it. Admission binds its execution authority to the principal and
        // credential alone, so the route is the admit field's to record on an admitted run.
        assert_eq!(created["actor"]["principalId"], "laptop");
        // The guards the person approved are what admission pinned: nothing re-resolved at execution.
        assert_eq!(created["workflowVersion"], s.command["workflowVersion"]);
        assert_eq!(
            created["provenance"]["configGeneration"],
            s.command["expectedConfigGeneration"]
        );

        let view = s.view(run_id).await;
        assert_eq!(view["coordinator"], s.verified(&action));
        assert_eq!(view["startedBy"]["principalId"], "laptop");

        // Never twice: a second approval is refused and there is still one run.
        let again = json!({
            "threadId": s.thread, "actionId": id, "decision": "approve", "argsDigest": action["argsDigest"],
        });
        let again = s.call("coordinator.actions.decide", again).await;
        assert_eq!(refused(&again).1, Some("not-pending"));
        // The action's key is bound to the exact command it admitted, its verified record included: the
        // same public command under that key, from a caller without the coordinator route, conflicts.
        let same = s.call("operator.admitRun", s.keyed(&s.command, &key)).await;
        assert_eq!(refused(&same).0, "RETRY_CONFLICT");
        assert_eq!(s.roots().await, roots);
        s.finish().await;
    });
}

#[test]
fn refuses_a_stale_guard_at_admission_rather_than_re_pinning_it() {
    let _coordinator = coordinator_on();
    local(async {
        let s = RunTools::start().await;
        let mut stale = s.command.clone();
        stale["expectedWorkflowRevision"] = json!(format!("sha256:{}", "0".repeat(64)));
        s.go(vec![call("start_workflow", json!({ "command": stale }))]).await;
        let executed = s.approve(&s.actions().await[0].id).await;
        assert_includes(&executed, json!({ "status": "executed", "outcome": "failed" }));
        assert_eq!(s.roots().await, Vec::<String>::new());
        s.finish().await;
    });
}

#[test]
fn submit_request_records_the_coordinator_on_the_requests_run() {
    let _coordinator = coordinator_on();
    local(async {
        let s = RunTools::start().await;
        s.go(vec![call("submit_request", json!({ "command": s.request() }))])
            .await;
        let action = to_value(&s.actions().await[0]);
        let executed = s.approve(action["id"].as_str().unwrap()).await;
        assert_includes(&executed, json!({ "status": "executed", "outcome": "ok" }));
        let created = s.created(&s.roots().await[0]).await;
        assert_eq!(created["coordinator"], s.verified(&action));
        assert!(created["requestId"].is_string(), "{created}");
        s.finish().await;
    });
}

#[test]
fn never_lets_the_model_state_the_admit_field_and_no_caller_name_this_daemons_coordinator() {
    let _coordinator = coordinator_on();
    local(async {
        let s = RunTools::start().await;
        let forged = json!({ "workspaceId": s.workspace_id(), "threadId": s.thread, "actionId": "act_forged" });
        let stated = json!({ "command": stating(&s.command, &forged) });
        s.go(vec![call("start_workflow", stated)]).await;
        assert_eq!(s.actions().await, []);
        let told = s.script.record(0).answers()[0].clone();
        assert!(told.contains("invalid arguments"), "{told}");

        // The public operator commands take no coordinator record from any caller, with or without an
        // attribution, naming this daemon's workspace or another's: the strict schema refuses it.
        let linked = json!({ "workspaceId": random_uuid(), "threadId": s.thread, "actionId": "act_linked" });
        let attributed = |attribution: &str| {
            let mut linked = linked.clone();
            linked["attribution"] = json!(attribution);
            linked
        };
        for stated in [&forged, &linked, &attributed("verified")] {
            for (method, command) in [
                ("operator.admitRun", &s.command),
                ("operator.submitRequest", &s.request()),
            ] {
                let key = format!("stated-{method}-{}", stated["actionId"].as_str().unwrap());
                let answer = s.call(method, s.keyed(&stating(command, stated), &key)).await;
                assert_eq!(refused(&answer).0, "PROTOCOL_MESSAGE", "{method}: {stated}");
            }
        }
        assert_eq!(s.roots().await, Vec::<String>::new());
        // An ordinary operator admission still works, and records no coordinator.
        let plain = s.call("operator.admitRun", s.keyed(&s.command, "plain")).await.unwrap();
        let plain = s.created(plain["result"]["runId"].as_str().unwrap()).await;
        assert_eq!(plain.get("coordinator"), None);

        // The daemon-to-daemon `runs.admit` keeps the caller's statement: this daemon's own workspace is
        // refused without the coordinator route, a caller cannot state the attribution...
        let admit = async |coordinator: &Json, key: &str| {
            let mut params = stating(&s.command, coordinator);
            params["idempotencyKey"] = json!(key);
            s.call("runs.admit", params).await
        };
        assert_eq!(refused(&admit(&forged, "forged-admit").await).0, "AUTH_FORBIDDEN");
        for attribution in ["verified", "caller-reported"] {
            let claimed = admit(&attributed(attribution), &format!("claims-admit-{attribution}")).await;
            assert_eq!(refused(&claimed).0, "PROTOCOL_MESSAGE", "{attribution}");
        }
        // ...and another daemon's coordinator is recorded as that caller's unverified report, granting
        // nothing.
        let direct = admit(&linked, "linked-admit").await.unwrap();
        let run_id = direct["runId"].as_str().unwrap();
        let created = s.created(run_id).await;
        assert_eq!(created["coordinator"], attributed("caller-reported"));
        assert_eq!(created["actor"].get("via"), None);
        assert_eq!(s.view(run_id).await["coordinator"], attributed("caller-reported"));
        s.finish().await;
    });
}

#[test]
fn a_mandate_admits_a_named_workflow_without_a_card_and_covers_the_run_it_started() {
    let _coordinator = coordinator_on();
    local(async {
        let s = RunTools::start().await;
        // One turn in the same session, whatever its prompt count.
        let turn = async |step: Step| {
            s.script.turns.replace(vec![vec![step]]);
            s.turn("go").await;
        };
        let asked = json!({
            "summary": "Start program and cancel it if it stalls.",
            "tools": ["start_workflow", "cancel_run"],
            "workflows": [s.command["workflowId"]],
            "maxActions": 2,
            "expiresInMinutes": 60,
        });
        turn(call("request_mandate", asked)).await;
        let request = s.actions().await[0].id.clone();
        let approved = s.approve(&request).await;
        assert_includes(
            &approved,
            json!({ "status": "executed", "outcome": "ok", "kind": "mandate" }),
        );
        let mandate = s.action(&request).await.receipt.expect("the mandate's id");

        // The program is start to end, so holding it back is what keeps it unfinished until the cancel: on
        // a slow machine it would otherwise complete first, and a finished run has no `cancelledBy`.
        let release = s.driving.hold();
        turn(call("start_workflow", json!({ "command": s.command }))).await;
        let run_id = s.roots().await.remove(0);
        let admitted = s.action_of("start_workflow").await;
        let expected = json!({
            "status": "executed", "outcome": "ok", "mandateId": mandate, "decidedBy": "laptop",
        });
        assert_includes(&admitted, expected);
        // Recorded verified, from the guard-bound `via`, and started by the approver.
        let expected = json!({ "actionId": admitted["id"], "attribution": "verified" });
        assert_includes(&s.created(&run_id).await["coordinator"], expected);
        let mandates = s
            .call("coordinator.mandates.list", json!({ "threadId": s.thread }))
            .await
            .unwrap();
        assert_includes(&mandates["mandates"][0], json!({ "startedRuns": [run_id], "used": 1 }));

        // The run it started is covered for its run tools; any other workflow still asks.
        turn(call("cancel_run", json!({ "runId": run_id, "reason": "stalled" }))).await;
        let cancelled = s.action_of("cancel_run").await;
        assert_includes(&cancelled, json!({ "status": "executed", "mandateId": mandate }));
        // Nothing was driving the run, so the cancel wrote `run.cancelled` itself before the tool answered.
        let expected = json!({ "principalId": "laptop", "via": { "mandate": mandate } });
        assert_includes(&s.view(&run_id).await["cancelledBy"], expected);
        release.resolve(());
        s.finish().await;
    });
}

#[test]
fn resume_run_is_an_action_like_the_others_proposed_never_called_on_the_agents_say_so() {
    let _coordinator = coordinator_on();
    local(async {
        let s = RunTools::start().await;
        s.go(vec![call("resume_run", json!({ "runId": "run-missing" }))]).await;
        let action = to_value(&s.actions().await[0]);
        assert_includes(
            &action,
            json!({ "tool": "resume_run", "effect": "run", "status": "proposed" }),
        );
        // Approved, it is made as the approver through the guarded table, which refuses an unknown run.
        let executed = s.approve(action["id"].as_str().unwrap()).await;
        assert_includes(&executed, json!({ "status": "executed", "outcome": "failed" }));
        s.finish().await;
    });
}

// describe("the coordinator's launch reads, as the person (#1875)")

const SCOPED: [&str; 3] = ["preflight_launch", "get_admission", "list_launch_choices"];

/// A credential with `more` than what a coordinator's reader needs, for every run and workflow.
fn granted(principal: &str, more: &[Permission]) -> IssueOptions {
    let mut permissions = vec![
        Permission::RunsRead,
        Permission::WorkflowsRead,
        Permission::CoordinatorUse,
    ];
    permissions.extend(more);
    IssueOptions {
        principal: principal.to_owned(),
        permissions: Some(permissions),
        scope: Some(unrestricted()),
        ..IssueOptions::default()
    }
}

#[test]
fn offers_preflight_admission_and_launch_choices_to_an_owner_who_holds_runs_start_and_config_read_as_reads() {
    let _coordinator = coordinator_on();
    local(async {
        let s = RunTools::start().await;
        let listed = s.call("coordinator.tools.list", json!({ "threadId": s.thread }));
        let listed = CoordinatorToolsListResult::parse(&listed.await.unwrap()).unwrap().tools;
        for name in SCOPED {
            let tool = listed.iter().find(|tool| tool.name == name).expect(name);
            assert_includes(tool, json!({ "effect": "read" }));
        }
        // Host telemetry is never offered, whatever the person holds.
        assert!(!listed.iter().any(|tool| tool.name == "get_daemon_resources"));
        s.finish().await;
    });
}

#[test]
fn offers_each_only_when_the_persons_own_credential_holds_its_grant() {
    let _coordinator = coordinator_on();
    local(async {
        let s = RunTools::start().await;
        let offered = async |principal: &str, more: &[Permission]| {
            let issued = s.on.daemon.credentials.issue(granted(principal, more)).await.unwrap();
            let offered = s.offered(&issued.token).await;
            assert!(offered.iter().any(|name| name == "list_runs"), "{offered:?}");
            SCOPED.map(|name| offered.iter().any(|offered| offered == name))
        };
        assert_eq!(offered("viewer", &[]).await, [false, false, false]);
        assert_eq!(offered("starter", &[Permission::RunsStart]).await, [true, true, false]);
        assert_eq!(
            offered("configurer", &[Permission::ConfigRead]).await,
            [false, false, true]
        );
        s.finish().await;
    });
}

#[test]
fn preflights_without_admitting_anything_answering_the_guards_start_workflow_takes_and_no_step_selections() {
    let _coordinator = coordinator_on();
    local(async {
        let s = RunTools::start().await;
        let asked = json!({ "purpose": "workflow", "workflowId": "program" });
        s.go(vec![call("preflight_launch", asked)]).await;
        let (tool, answer) = s.answered().remove(0);
        assert_eq!(tool, "preflight_launch");
        let answer = parse(&answer).unwrap();
        for guard in GUARDS {
            assert_eq!(answer[guard], s.command[guard], "{guard}");
        }
        // Read without config.read: the resolved agents, MCP servers and skills are left out.
        assert_eq!(answer.get("selections"), None);
        // A read: no action, no run.
        assert_eq!(s.actions().await, []);
        assert_eq!(s.roots().await, [""; 0]);
        s.finish().await;
    });
}

#[test]
fn reads_the_persons_own_admission_by_id_and_lists_launch_choices() {
    let _coordinator = coordinator_on();
    local(async {
        let s = RunTools::start().await;
        s.go(vec![call("start_workflow", json!({ "command": s.command }))])
            .await;
        let executed = s.approve(&s.actions().await[0].id).await;
        let operation = executed["receipt"].as_str().expect("a receipt");
        let before = s.answered().len();
        // The session's second prompt reads the script's second turn.
        let reads = vec![
            call("get_admission", json!({ "operationId": operation })),
            call("list_launch_choices", json!({})),
        ];
        s.script.turns.replace(vec![reads.clone(), reads, vec![say("Noted.")]]);
        s.send("check").await;
        until(|| s.answered().len() == before + 2).await;
        let mut answered = s.answered().split_off(before).into_iter();
        let (tool, admission) = answered.next().unwrap();
        assert_eq!(tool, "get_admission");
        let expected = json!({
            "state": "resolved", "operationId": operation, "result": { "state": "accepted" },
        });
        assert_includes(&parse(&admission).unwrap(), expected);
        let (tool, choices) = answered.next().unwrap();
        assert_eq!(tool, "list_launch_choices");
        let choices = parse(&choices).unwrap();
        let rows = choices["items"].as_array().unwrap();
        assert!(!rows.is_empty(), "{choices}");
        // Identifiers only: no command, host or environment of any agent.
        for row in rows {
            assert_eq!(row.get("command"), None, "{row}");
        }
        // Still one action, and the reads were reads.
        assert_eq!(s.actions().await.len(), 1);
        s.settled().await;
        s.finish().await;
    });
}

#[test]
fn answers_another_principals_admission_as_missing() {
    let _coordinator = coordinator_on();
    local(async {
        let s = RunTools::start().await;
        // The owner admits directly; another person with runs.start cannot read that admission through
        // their coordinator.
        let admitted = s
            .call("operator.admitRun", s.keyed(&s.command, "direct-1"))
            .await
            .unwrap();
        let operation = admitted["operationId"].as_str().unwrap();
        let daemon = &s.on.daemon;
        let other = daemon
            .credentials
            .issue(granted("other", &[Permission::RunsStart]))
            .await
            .unwrap()
            .token;
        let as_other = async |method: &str, params: Json| daemon.call(&other, method, params).await.unwrap();
        let opened = as_other("coordinator.threads.open", json!({})).await;
        let thread = CoordinatorThreadResult::parse(&opened).unwrap().thread.id;
        let read = call("get_admission", json!({ "operationId": operation }));
        s.script.turns.replace(vec![vec![read]]);
        as_other("coordinator.send", json!({ "threadId": thread, "text": "check" })).await;
        let ended = async {
            loop {
                let read = as_other("coordinator.threads.get", json!({ "threadId": thread })).await;
                let thread = CoordinatorThreadResult::parse(&read).unwrap().thread;
                if thread.running_turn.is_none() {
                    break thread;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let ended = tokio::time::timeout(Duration::from_secs(5), ended)
            .await
            .expect("the turn ends");
        assert_eq!(ended.tool_calls.len(), 1);
        let record = s.script.record(s.script.opened() - 1);
        let (tool, answer) = record.calls.borrow().last().unwrap().clone();
        assert_eq!(tool, "get_admission");
        // The same refusal as an id that names nothing: possession of an id grants no authority.
        assert_eq!(answer.is_error, Some(true));
        let told = text_of(&answer);
        assert!(
            !told.contains(s.command["expectedConfigGeneration"].as_str().unwrap()),
            "{told}"
        );
        assert!(!told.contains(operation), "{told}");
        s.finish().await;
    });
}
