//! `packages/daemon/test/live-input-integration.test.ts`: the interpreter, its lease and the read and control
//! paths agree on a permission that an agent's turn waits for (#237).

use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_base::{
    AbortSignal, Clock, Json, JsonObject, LocalBoxFuture, OrreryError, Promise, Result, json, system_clock,
};
use orrery_contracts::acp::{PermissionOption, PermissionOptionKind, ToolCallUpdate};
use orrery_control::control::{AnswerCall, ControlModel, ControlModelOptions};
use orrery_control::live_input_authority::LiveExecutionAuthorities;
use orrery_control::live_target::target_from_wire;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions, RunLeaseOptions};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::{MutationActor, OrreryEventType, RunStatus, WorkflowDefinition};
use orrery_protocol::errors::wire_error;
use orrery_protocol::{InputsAnswerParams, InputsAnswerResult, LiveInputViewState};
use orrery_reads::ReadModel;
use orrery_run::live_input::{
    LiveAnswer, LiveAnswerAuthority, LiveDecisionTarget, LiveExecution, LiveHumanInput, LiveInputState,
};
use orrery_run::orchestrator::{
    AnswerInput, HeldRunLease, Orchestrator as _, OrchestratorControl as _, StartRunOptions,
};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_server::{DaemonHandle, start_daemon};
use orrery_store::{ExecutionInputs, Stores, memory_stores};
use orrery_testkit::{assert_includes, local_paused};
use pretty_assertions::assert_eq;
use tokio::time::{Instant, sleep};

use crate::asking_agent::{AskingAgent, Waiting, asking_options, open_inputs, payloads, token_daemon};
use crate::harness::rpc;
use crate::security_harness::issue;
use crate::support::{Client, run};

fn live_workflow(sensitive: bool) -> WorkflowDefinition {
    let schema = if sensitive {
        "inputSchema: {fields: {secret: {type: string, sensitive: true}}}"
    } else {
        ""
    };
    let source = format!(
        "
id: live
name: live
{schema}
start: s
nodes:
  s: {{type: start}}
  work: {{type: agent, agent: builder, prompt: Execute}}
  end: {{type: end}}
edges: [{{from: s, to: work}}, {{from: work, to: end}}]
"
    );
    parse_workflow(&source, "live.yaml").unwrap()
}

/// The daemon's live execution: a run may go on while the one who started it may.
struct Bound {
    port: Rc<LiveHumanInput>,
    executions: LiveExecutionAuthorities,
}

#[async_trait(?Send)]
impl LiveExecution for Bound {
    fn port(&self) -> &Rc<LiveHumanInput> {
        &self.port
    }
    fn execution_signal(&self, run_id: &str) -> AbortSignal {
        self.executions.signal_for(run_id).unwrap()
    }
}

/// A responder whose every answer is allowed.
struct Allowed(MutationActor);

#[async_trait(?Send)]
impl LiveAnswerAuthority for Allowed {
    fn actor(&self) -> &MutationActor {
        &self.0
    }
    async fn authorize(&self, _: &LiveDecisionTarget, _: bool) -> Result<()> {
        Ok(())
    }
}

fn control_of(orchestrator: &Rc<Orchestrator>, reads: &Rc<ReadModel>) -> ControlModel {
    ControlModel::new(ControlModelOptions {
        orchestrator: orchestrator.clone(),
        reads: reads.clone(),
        generations: None,
        permissions_file: None,
        config: None,
        clock: None,
    })
}

struct Setup {
    /// Whether the one who started the run may still.
    is_current: Box<dyn Fn() -> bool>,
    /// The value of the workflow's sensitive input. `None`: it has no such input.
    secret: Option<&'static str>,
    clock: Rc<dyn Clock>,
    lease: RunLeaseOptions,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            is_current: Box::new(|| true),
            secret: None,
            clock: system_clock(),
            lease: RunLeaseOptions::default(),
        }
    }
}

/// A run that alice started, held open by the question of its agent.
struct Fixture {
    orchestrator: Rc<Orchestrator>,
    reads: Rc<ReadModel>,
    control: ControlModel,
    stores: Stores,
    agent: Rc<AskingAgent>,
    live: Rc<Bound>,
    asked: Waiting,
}

impl Fixture {
    async fn new() -> Self {
        Self::with(Setup::default()).await
    }

    async fn with(setup: Setup) -> Self {
        let is_current = setup.is_current;
        let live = Rc::new(Bound {
            port: Rc::new(LiveHumanInput::new("boot-a").unwrap()),
            executions: LiveExecutionAuthorities::new(move |_, _| Ok(is_current()), Some(60_000.0)).unwrap(),
        });
        let call = ToolCallUpdate::new("same-tool")
            .with_title("Execute a?")
            .with_kind("execute");
        let options = [
            ("allow", "Allow", PermissionOptionKind::AllowOnce),
            ("deny", "Deny", PermissionOptionKind::RejectOnce),
            ("remember-allow", "Always allow", PermissionOptionKind::AllowAlways),
            ("remember-deny", "Always deny", PermissionOptionKind::RejectAlways),
        ];
        let options = options.map(|(id, name, kind)| PermissionOption::new(id, name, kind));
        let agent = AskingAgent::new(call.with("rawInput", json!({ "data": "a" })), options.to_vec());
        let workflow = live_workflow(setup.secret.is_some());
        let stores = memory_stores(Some(setup.clock.clone()));
        let orchestrator = Orchestrator::new(OrchestratorOptions {
            workspace_provider: Some(Rc::new(LocalWorkspaceProvider::new("/tmp"))),
            live_input: Some(live.clone()),
            lease: setup.lease,
            clock: Some(setup.clock),
            ..asking_options(&stores, [workflow], &agent)
        });
        let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
        let start = StartRunOptions {
            workflow_id: Some("live".to_owned()),
            vars: setup
                .secret
                .map(|secret| JsonObject::from_iter([("secret".to_owned(), json!(secret))])),
            ..StartRunOptions::default()
        };
        let run_id = orchestrator.start_run(start, None).await.unwrap();
        live.executions.bind(&run_id, &actor("alice")).unwrap();
        let asked = Waiting::on(&orchestrator, &reads, &run_id).await;
        Fixture {
            control: control_of(&orchestrator, &reads),
            stores,
            orchestrator,
            reads,
            agent,
            live,
            asked,
        }
    }

    /// Another process of the same store: it has none of this one's callbacks.
    fn peer(&self) -> Rc<Orchestrator> {
        Orchestrator::new(OrchestratorOptions {
            clock: Some(self.orchestrator.clock().clone()),
            ..asking_options(&self.stores, [live_workflow(false)], &self.agent)
        })
    }

    /// `inputs.answer` with `allow` for this question, as `who`.
    async fn answer(&self, asked: &Waiting, who: MutationActor) -> Result<InputsAnswerResult> {
        let call = AnswerCall {
            actor: Some(who.clone()),
            authority: Some(Rc::new(Allowed(who))),
            expected: None,
        };
        self.control.answer_input(params(asked), call).await
    }

    async fn log(&self) -> Vec<Json> {
        let events = self.stores.events.read(&self.asked.run_id).await.unwrap();
        events.iter().map(to_value).collect()
    }

    async fn answers_logged(&self) -> Vec<Json> {
        payloads(&self.stores, &self.asked.run_id, OrreryEventType::HumanAnswered).await
    }

    async fn close(&self) {
        self.live.port.close();
        self.live.executions.close();
        let _ = self.asked.done.clone().await;
    }
}

fn actor(name: &str) -> MutationActor {
    MutationActor::new(name.to_owned())
}

fn params(asked: &Waiting) -> InputsAnswerParams {
    from_value(asked.answer("allow")).unwrap()
}

#[track_caller]
fn assert_refused<T: std::fmt::Debug>(result: Result<T>, code: &str, details: Json) {
    let error = result.unwrap_err();
    assert_eq!(wire_error(&error).code, code, "{error}");
    if details != Json::Null {
        assert_includes(&to_value(&error.details()), details);
    }
}

/// The time of a runtime whose clock is stopped.
struct TimerClock(Instant);

impl Clock for TimerClock {
    fn now(&self) -> i64 {
        1_767_225_600_000 + i64::try_from(self.0.elapsed().as_millis()).unwrap()
    }
}

/// The lease lasts 300 ms and is renewed each 50 ms, on a clock that a busy machine cannot make late.
#[test]
fn answers_the_original_callback_once_while_retaining_and_renewing_the_interpreter_lease() {
    local_paused(async {
        let f = Fixture::with(Setup {
            clock: Rc::new(TimerClock(Instant::now())),
            lease: RunLeaseOptions {
                ttl_ms: Some(300),
                renew_ms: Some(50),
                ..RunLeaseOptions::default()
            },
            ..Setup::default()
        })
        .await;
        sleep(Duration::from_millis(400)).await;
        let run_id = f.asked.run_id.as_str();
        let leases: Vec<HeldRunLease> = f.orchestrator.list_leases().await.unwrap();
        let held = leases.iter().find(|held| held.run_id == run_id).unwrap();
        assert!(!held.lapsed);
        assert_refused(f.peer().run(run_id).await, "RUN_LEASED", Json::Null);
        let parked = AnswerInput {
            request_id: f.asked.input.id.clone(),
            answer: "allow".to_owned(),
            run_id: Some(run_id.to_owned()),
            ..AnswerInput::default()
        };
        assert_refused(f.orchestrator.answer(parked).await, "RUN_LEASED", Json::Null);

        let answer = || f.answer(&f.asked, actor("alice"));
        let (one, other) = tokio::join!(answer(), answer());
        assert!(one.is_ok() != other.is_ok(), "{one:?} {other:?}");
        assert_eq!(f.asked.ended().await, RunStatus::Completed);
        f.agent.assert_answered(&["allow"]);
        assert_eq!(f.agent.opens.get(), 1);
        assert_eq!(f.answers_logged().await.len(), 1);
        f.close().await;
    });
}

#[test]
fn preserves_live_identity_through_protected_projection_without_exempting_context() {
    run(async {
        let f = Fixture::with(Setup {
            secret: Some("a"),
            ..Setup::default()
        })
        .await;
        let requested = payloads(&f.stores, &f.asked.run_id, OrreryEventType::HumanRequested).await;
        let target = &f.asked.target;
        let identity = json!({
            "instanceId": target.instance_id,
            "sessionId": target.session_id,
            "turnId": target.turn_id,
            "invocationId": target.invocation_id,
        });
        assert_eq!(requested[0]["liveDecision"], identity);
        assert!(stringify(&requested[0]["context"]).contains("[REDACTED]"));
        assert_eq!(requested[0]["question"], "Execute [REDACTED]?");
        assert_eq!(f.asked.state(&f.live.port), LiveInputState::Pending);
        f.answer(&f.asked, actor("alice")).await.unwrap();
        assert_eq!(f.asked.ended().await, RunStatus::Completed);
        f.agent.assert_answered(&["allow"]);
        f.close().await;
    });
}

async fn append(stores: &Stores, event_type: &str, run_id: &str, payload: Json) -> Json {
    let input = json!({ "type": event_type, "runId": run_id, "payload": payload });
    to_value(&stores.events.append(from_value(input).unwrap()).await.unwrap())
}

#[test]
fn projects_only_the_four_structural_identifiers_never_lookalikes_or_extra_context() {
    run(async {
        let stores = memory_stores(None);
        let inputs = ExecutionInputs::new(
            vec!["secret".to_owned()],
            vec![json!("a")],
            "run".to_owned(),
            "live".to_owned(),
            "1".to_owned(),
            [("secret".to_owned(), json!("a"))].into_iter().collect(),
        );
        stores.execution.put_inputs(inputs).await.unwrap();
        let requested = json!({
            "stepRunId": "step",
            "requestId": "input",
            "kind": "permission",
            "question": "a",
            "options": [],
            "liveDecision": {
                "instanceId": "a", "sessionId": "a", "turnId": "a", "invocationId": "a", "extra": "a",
            },
            "context": { "liveDecision": { "instanceId": "a" }, "value": "a" },
        });
        let event = append(&stores, "human.requested", "run", requested).await;
        let payload = &event["payload"];
        let identity = json!({ "instanceId": "a", "sessionId": "a", "turnId": "a", "invocationId": "a" });
        assert_eq!(payload["liveDecision"], identity);
        let context = json!({
            "liveDecision": { "inst[REDACTED]nceId": "[REDACTED]" },
            "v[REDACTED]lue": "[REDACTED]",
        });
        assert_eq!(payload["context"], context);
        assert_eq!(payload["question"], "[REDACTED]");
    });
}

#[test]
fn rechecks_the_initiating_credential_at_acceptance_before_the_idle_revocation_poll() {
    run(async {
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let initiator = issue(&credentials, "alice", PresetName::Operator).await;
        let (checked, token) = (credentials.clone(), initiator.token);
        let f = Fixture::with(Setup {
            is_current: Box::new(move || checked.authenticate(&token).is_ok()),
            ..Setup::default()
        })
        .await;
        credentials.revoke(&initiator.credential.id).await.unwrap();
        // No time passes: a distinct, still-authorized responder arrives immediately.
        assert_eq!(f.asked.state(&f.live.port), LiveInputState::Pending);
        let expired = json!({ "liveInputState": "expired" });
        assert_refused(f.answer(&f.asked, actor("bob")).await, "RUN_STATE", expired);
        // The run stops where it stands; the agent is not told "cancelled" to end its turn as finished (#2597).
        let required = json!({ "executionResumeRequired": true });
        assert_refused(f.asked.done.clone().await, "RUN_STATE", required);
        f.agent.assert_answered(&[]);
        assert_eq!(f.answers_logged().await, [Json::Null; 0]);
        let last = f.log().await.pop().unwrap();
        assert_eq!(last["type"], "step.waiting");
        let state = f.orchestrator.get_state(&f.asked.run_id).await.unwrap();
        assert_eq!(state.run.status, RunStatus::Waiting);
        assert!(f.orchestrator.list_leases().await.unwrap().is_empty());
        f.close().await;
    });
}

#[test]
fn halts_where_it_stands_when_the_process_stops_with_a_question_open_2597() {
    run(async {
        let f = Fixture::new().await;
        let before = f.log().await;
        f.orchestrator.halt();
        f.close().await;
        assert_refused(f.asked.done.clone().await, "RUN_STATE", Json::Null);
        sleep(Duration::from_millis(50)).await;
        // The closing port ended the ask, but neither the agent nor the log heard of it.
        f.agent.assert_answered(&[]);
        assert_eq!(f.log().await, before);
        assert_refused(f.orchestrator.run(&f.asked.run_id).await, "RUN_STATE", Json::Null);
    });
}

#[test]
fn honestly_reports_cross_process_owner_unavailable_and_refuses_stale_identities() {
    run(async {
        let f = Fixture::new().await;
        let peer = f.peer();
        let peer_reads = Rc::new(ReadModel::new(peer.clone(), None));
        let seen = open_inputs(&peer_reads, &f.asked.run_id).await;
        assert_eq!(
            seen[0].live.as_ref().unwrap().state,
            LiveInputViewState::OwnerUnavailable
        );
        let call = || AnswerCall {
            actor: Some(actor("alice")),
            authority: Some(Rc::new(Allowed(actor("alice")))),
            expected: None,
        };
        let elsewhere = control_of(&peer, &peer_reads);
        let error = elsewhere.answer_input(params(&f.asked), call()).await.unwrap_err();
        let unavailable = json!({ "liveInputState": "owner-unavailable" });
        assert_includes(&to_value(&error.details()), unavailable);
        let mut stale = params(&f.asked);
        stale.live.as_mut().unwrap().turn_id = "old".to_owned();
        let stale = f.control.answer_input(stale, call()).await;
        assert_refused(stale, "RUN_STATE", Json::Null);
        f.answer(&f.asked, actor("alice")).await.unwrap();
        f.asked.done.clone().await.unwrap();
        f.close().await;
    });
}

#[test]
fn parks_after_accepted_standing_write_failure_and_asks_afresh_on_resume() {
    run(async {
        let f = Fixture::new().await;
        let answer = LiveAnswer {
            target: target_from_wire(&f.asked.target),
            option_id: "allow".to_owned(),
            note: None,
            standing: true,
        };
        let alice = Allowed(actor("alice"));
        let write =
            Box::new(|| -> LocalBoxFuture<'_, Result<()>> { Box::pin(async { Err(OrreryError::plain("disk full")) }) });
        let error = f.live.port.answer(answer, &alice, Some(write)).await.unwrap_err();
        assert_includes(&to_value(&error.details()), json!({ "answerRecorded": true }));
        assert_eq!(f.asked.ended().await, RunStatus::Paused);
        f.agent.assert_answered(&[]);

        let resumed = {
            let (orchestrator, run_id) = (f.orchestrator.clone(), f.asked.run_id.clone());
            Promise::spawn(async move { orchestrator.resume(&run_id).await })
        };
        let old = Some(f.asked.input.id.as_str());
        let afresh = Waiting::after(&f.reads, &f.asked.run_id, resumed, old).await;
        assert_ne!(afresh.target.session_id, f.asked.target.session_id);
        let late = f.answer(&f.asked, actor("alice")).await;
        assert_refused(late, "RUN_STATE", Json::Null);
        f.answer(&afresh, actor("alice")).await.unwrap();
        assert_eq!(afresh.ended().await, RunStatus::Completed);
        f.agent.assert_answered(&["allow"]);
        f.close().await;
    });
}

/// One call over a connection of its own, which ends with it.
async fn over_socket(daemon: &DaemonHandle, token: &str, method: &str, params: Json) -> Json {
    let bearer = format!("Bearer {token}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("sec-websocket-protocol", "orrery.v1"),
    ];
    Client::open_with(daemon, &headers).await.call(method, params).await
}

async fn over_http(daemon: &DaemonHandle, token: &str, method: &str, params: Json) -> Json {
    rpc(daemon, Some(token), method, params).await.json()
}

async fn authorizes_reconnects_and_answers_the_same_original_callback(
    call: impl AsyncFn(&DaemonHandle, &str, &str, Json) -> Json,
) {
    let f = Fixture::new().await;
    let credentials = Rc::new(CredentialStore::in_memory().unwrap());
    let owner = issue(&credentials, "owner", PresetName::Owner).await.token;
    let viewer = issue(&credentials, "viewer", PresetName::Viewer).await.token;
    let operator = issue(&credentials, "operator", PresetName::Operator).await.token;
    let control = control_of(&f.orchestrator, &f.reads);
    let ownership = OwnershipStore::in_memory();
    let options = token_daemon(&f.orchestrator, &f.reads, control, &credentials, &ownership);
    let daemon = start_daemon(options).await.unwrap();

    let offered: Vec<&str> = f.asked.input.options.iter().map(|option| option.id.as_str()).collect();
    assert_eq!(offered, ["allow", "deny"]);
    for option in ["remember-allow", "remember-deny"] {
        let refused = call(&daemon, &operator, "inputs.answer", f.asked.answer(option)).await;
        assert_includes(&refused, json!({ "ok": false, "error": { "code": "RUN_STATE" } }));
        assert_eq!(f.asked.state(&f.live.port), LiveInputState::Pending);
        f.agent.assert_answered(&[]);
        assert_eq!(f.answers_logged().await, [Json::Null; 0]);
    }
    let refused = call(&daemon, &viewer, "inputs.answer", f.asked.answer("allow")).await;
    assert_includes(&refused, json!({ "ok": false, "error": { "code": "AUTH_FORBIDDEN" } }));
    let list = async || {
        let listed = call(&daemon, &owner, "inputs.list", json!({ "runId": f.asked.run_id })).await;
        assert_eq!(listed["ok"], true, "{listed}");
        let inputs = listed["result"]["inputs"].as_array().unwrap().clone();
        assert_eq!(inputs.len(), 1);
        inputs[0].clone()
    };
    assert_eq!(list().await["live"]["state"], "pending");
    // Each call above disconnects its client; execution authority remains attached to the run.
    assert_eq!(f.asked.state(&f.live.port), LiveInputState::Pending);
    assert_eq!(list().await["id"], json!(f.asked.input.id));
    let answered = call(&daemon, &owner, "inputs.answer", f.asked.answer("allow")).await;
    assert_eq!(answered["ok"], true, "{answered}");
    assert_eq!(f.asked.ended().await, RunStatus::Completed);
    f.agent.assert_answered(&["allow"]);
    assert_eq!(f.answers_logged().await[0]["actor"], json!({ "principalId": "owner" }));
    daemon.close().await.unwrap();
    f.close().await;
}

#[test]
fn http_authorizes_reconnects_and_answers_the_same_original_callback() {
    run(Box::pin(authorizes_reconnects_and_answers_the_same_original_callback(
        over_http,
    )));
}

#[test]
fn socket_authorizes_reconnects_and_answers_the_same_original_callback() {
    run(Box::pin(authorizes_reconnects_and_answers_the_same_original_callback(
        over_socket,
    )));
}

#[test]
fn refuses_an_orphaned_tool_approval_even_if_an_old_log_describes_it_as_a_parked_gate() {
    run(async {
        let f = Fixture::new().await;
        let start = StartRunOptions {
            workflow_id: Some("live".to_owned()),
            ..StartRunOptions::default()
        };
        let run_id = f.orchestrator.start_run(start, None).await.unwrap();
        let (step, request) = ("dead-step", "dead-permission");
        let scheduled = json!({ "stepRunId": step, "nodeId": "work", "nodeType": "agent", "attempt": 1 });
        let requested = json!({
            "stepRunId": step,
            "requestId": request,
            "kind": "permission",
            "question": "Old tool",
            "options": [{ "id": "allow", "label": "Allow" }],
            "context": {},
        });
        for (event_type, payload) in [
            ("run.started", json!({})),
            ("step.scheduled", scheduled),
            ("step.started", json!({ "stepRunId": step, "inputArtifactIds": [] })),
            ("human.requested", requested),
            (
                "step.waiting",
                json!({ "stepRunId": step, "on": "human-input", "detail": request }),
            ),
            ("run.paused", json!({ "reason": "old callback" })),
        ] {
            append(&f.stores, event_type, &run_id, payload).await;
        }
        let answer = AnswerInput {
            request_id: request.to_owned(),
            answer: "allow".to_owned(),
            run_id: Some(run_id.clone()),
            ..AnswerInput::default()
        };
        let expired = json!({ "liveInputState": "expired" });
        assert_refused(f.orchestrator.answer(answer).await, "RUN_STATE", expired);
        let answered = payloads(&f.stores, &run_id, OrreryEventType::HumanAnswered).await;
        assert_eq!(answered, [Json::Null; 0]);
        f.close().await;
    });
}

#[test]
fn refuses_a_permission_answer_carried_for_a_coordinator_action_at_the_receiving_side_1885() {
    run(async {
        let f = Fixture::new().await;
        assert_eq!(to_value(&f.asked.input.kind), "permission");
        let carried = json!({
            "principalId": "alice",
            "via": { "coordinator": "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB", "action": "act_1" },
        });
        let carried: MutationActor = from_value(carried).unwrap();
        assert!(carried.via.is_some());
        assert_refused(f.answer(&f.asked, carried).await, "AUTH_FORBIDDEN", Json::Null);
        f.agent.assert_answered(&[]);
        assert_eq!(f.answers_logged().await, [Json::Null; 0]);
        // The same answer from the person directly still goes through.
        f.answer(&f.asked, actor("alice")).await.unwrap();
        assert_eq!(f.asked.ended().await, RunStatus::Completed);
        f.close().await;
    });
}
