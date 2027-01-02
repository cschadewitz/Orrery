//! The coordinator's action gate (#1885), at the service: decisions, the durable order of the action
//! records, execution-time rechecks, expiry, and what a restart reconciles. The gateway is a stand-in
//! that counts the calls it is asked to make, so "made exactly once" is counted, not inferred. A
//! crash is a durable append that fails before it writes, followed by a new service over the same
//! journal, as after a kill.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::Permission;
use orrery_base::{FakeClock, Json, JsonObject, NodeError, OrreryError, Result, ThrownCode, json};
use orrery_coordinator::coordinator_model::CoordinatorModel;
use orrery_coordinator::gateway::{
    AnswerAuthority, CoordinatorCallScope, CoordinatorDispatchLapsed, CoordinatorExecution, CoordinatorGateway,
    CoordinatorGatewayOptions, CoordinatorTools, Due, ExecutedAnswer, ExecutedOutcome, GatewayAnswer, GatewayCall,
    LinkedWatchAsk, LinkedWatchEnd, LinkedWatchRead, LinkedWatchStart, MandateRefusal, WatchRead, coordinator_digest,
    error_code,
};
use orrery_coordinator::memory::CoordinatorMemoryCall;
use orrery_coordinator::service::{CoordinatorService, CoordinatorServiceOptions};
use orrery_model::{CoordinatorVia, MutationActor};
use orrery_protocol::{
    CoordinatorActionsDecideParams, CoordinatorActionsDecideResult, CoordinatorActionsListParams,
    CoordinatorDaemonsListResult, CoordinatorToolView,
};
use orrery_store::CoordinatorJournal;
use orrery_testkit::local;

use crate::support::{
    START_MS, TestJournal, actor, after, ask_everything, assert_includes, assert_refused, coordinator_on, discovery,
    event_input, from_agent, from_daemon, from_person, invoke, not_supported, service_config, target, typed,
};

const THREAD: &str = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
const DAY_MS: i64 = 24 * 3_600_000;

fn owner() -> MutationActor {
    actor("laptop", "cred_owner")
}

fn args() -> Json {
    json!({ "runId": "run-gate", "reason": "stop it" })
}

fn digest() -> String {
    coordinator_digest(&args())
}

fn via(action: &str) -> CoordinatorVia {
    typed(json!({ "coordinator": THREAD, "action": action }))
}

#[derive(Debug, PartialEq)]
struct Made {
    approver: MutationActor,
    tool: String,
    args: Json,
    via: CoordinatorVia,
}

/// The gateway's two action seams, with the execution-time recheck the real one makes.
struct Gate {
    calls: RefCell<Vec<Made>>,
    /// Whether the decider may decide, and the approver may act, asked each time.
    allowed: Box<dyn Fn(&MutationActor) -> bool>,
}

impl Gate {
    fn when(allowed: impl Fn(&MutationActor) -> bool + 'static) -> Rc<Self> {
        Rc::new(Gate {
            calls: RefCell::default(),
            allowed: Box::new(allowed),
        })
    }

    fn open() -> Rc<Self> {
        Self::when(|_| true)
    }

    fn made(&self) -> usize {
        self.calls.borrow().len()
    }
}

#[async_trait(?Send)]
impl CoordinatorTools for Gate {
    async fn list(&self, _: &MutationActor) -> Result<Vec<CoordinatorToolView>> {
        Ok(Vec::new())
    }
    async fn daemons(&self, _: &MutationActor) -> Result<CoordinatorDaemonsListResult> {
        unreachable!()
    }
    async fn call(
        &self,
        _: &MutationActor,
        _: &str,
        _: &Json,
        _: Option<&CoordinatorCallScope>,
        _: Option<CoordinatorMemoryCall>,
    ) -> GatewayCall {
        GatewayAnswer::denied("NOT_SUPPORTED", "").into()
    }
    async fn execute(
        &self,
        approver: &MutationActor,
        tool: &str,
        args: Option<&JsonObject>,
        via: CoordinatorVia,
        _: Due,
    ) -> ExecutedAnswer {
        let answer = |outcome, made| ExecutedAnswer {
            outcome,
            made,
            result: None,
            result_digest: None,
            refs: Vec::new(),
            receipt: format!("coordinator:{}", via.action),
            code: None,
            message: None,
        };
        if !(self.allowed)(approver) {
            return ExecutedAnswer {
                code: Some("AUTH_FORBIDDEN".to_owned()),
                ..answer(ExecutedOutcome::Failed, false)
            };
        }
        self.calls.borrow_mut().push(Made {
            approver: approver.clone(),
            tool: tool.to_owned(),
            args: Json::Object(args.expect("the arguments").clone()),
            via: via.clone(),
        });
        ExecutedAnswer {
            refs: vec!["run-gate".to_owned()],
            receipt: "op_1".to_owned(),
            result_digest: Some(coordinator_digest(&json!({ "runId": "run-gate" }))),
            ..answer(ExecutedOutcome::Ok, true)
        }
    }
    fn holds(&self, _: &MutationActor, _: &str, _: AnswerAuthority, _: &[Permission]) -> bool {
        true
    }
    fn may_decide(&self, actor: &MutationActor, _: &str, _: Option<&JsonObject>) -> bool {
        (self.allowed)(actor)
    }
    fn mandate_refusal(&self, _: &MutationActor, _: &Json) -> Option<MandateRefusal> {
        unreachable!()
    }
    fn may_use_mandate(&self, _: &MutationActor, _: &str) -> bool {
        unreachable!()
    }
    fn carried_on(&self, credential_id: &str) -> String {
        credential_id.to_owned()
    }
    fn owner_in_force(&self, _: &MutationActor) -> bool {
        unreachable!()
    }
    fn watches_offered(&self, _: &MutationActor) -> bool {
        unreachable!()
    }
    async fn watch_read(&self, _: &MutationActor, _: &str) -> WatchRead {
        unreachable!()
    }
    fn watch_grant(&self, _: &MutationActor) -> Option<String> {
        unreachable!()
    }
    fn watch_grant_holds(&self, _: &MutationActor, _: Option<&str>) -> bool {
        unreachable!()
    }
    fn linked_watch_refusal(&self, _: &MutationActor, _: &str, _: &str, _: Option<&str>) -> Option<LinkedWatchEnd> {
        unreachable!()
    }
    async fn linked_watch_read(&self, _: LinkedWatchAsk) -> LinkedWatchRead {
        unreachable!()
    }
    async fn linked_watch_start(
        &self,
        _: &MutationActor,
        _: &str,
        _: &str,
        _: &JsonObject,
        _: &CoordinatorCallScope,
    ) -> LinkedWatchStart {
        unreachable!()
    }
}

/// A thread whose agent asked for `cancel_run`, proposed as `act_1` and answered `waiting`.
struct Proposed {
    clock: FakeClock,
    journal: Rc<TestJournal>,
}

impl Proposed {
    async fn new() -> Self {
        Self::expiring_in(DAY_MS).await
    }

    async fn expiring_in(expires_in_ms: i64) -> Self {
        let clock = FakeClock::at(START_MS);
        let journal = TestJournal::new(&clock);
        let opened = json!({ "threadId": THREAD, "owner": "laptop" });
        journal
            .add(THREAD, "thread.opened", from_person("laptop"), opened)
            .await;
        let said = json!({ "text": "stop run-gate" });
        journal.add(THREAD, "message.user", from_person("laptop"), said).await;
        let started = json!({ "turnId": "turn_1", "cause": "message", "sessionId": "sess_1" });
        journal.add(THREAD, "turn.started", from_daemon(), started).await;
        let called = json!({ "turnId": "turn_1", "callId": "call_1", "tool": "cancel_run", "argsDigest": digest() });
        journal.add(THREAD, "tool.called", from_agent("sess_1"), called).await;
        let proposed = json!({
            "actionId": "act_1",
            "callId": "call_1",
            "tool": "cancel_run",
            "effect": "mutate",
            "argsDigest": digest(),
            "args": args(),
            "expiresAt": after(&clock, expires_in_ms),
        });
        journal
            .add_durable(THREAD, "action.proposed", from_daemon(), proposed)
            .await;
        let waiting = json!({ "callId": "call_1", "outcome": "waiting" });
        journal.add(THREAD, "tool.result", from_daemon(), waiting).await;
        let finished = json!({ "turnId": "turn_1", "outcome": "waiting" });
        journal.add(THREAD, "turn.finished", from_daemon(), finished).await;
        Proposed { clock, journal }
    }

    fn service(&self, gateway: Rc<dyn CoordinatorTools>) -> CoordinatorService {
        CoordinatorService::new(CoordinatorServiceOptions {
            clock: Rc::new(self.clock.clone()),
            execute_within_ms: 60_000,
            ..CoordinatorServiceOptions::new(self.journal.clone(), gateway, Rc::new(|| Some(service_config())))
        })
    }

    async fn action(&self) -> Json {
        self.journal.thread_json(THREAD).await["actions"]["act_1"].clone()
    }

    async fn call_result(&self) -> Json {
        self.journal.thread_json(THREAD).await["toolCalls"]["call_1"]["result"].clone()
    }
}

fn approve_of(digest: String) -> CoordinatorActionsDecideParams {
    typed(json!({ "threadId": THREAD, "actionId": "act_1", "decision": "approve", "argsDigest": digest }))
}

async fn approve(service: &CoordinatorService) -> Result<CoordinatorActionsDecideResult> {
    service.actions_decide(approve_of(digest()), Some(&owner())).await
}

fn list_params(params: Json) -> CoordinatorActionsListParams {
    typed(params)
}

mod at_the_service {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn makes_an_approved_call_once_as_the_approver_after_the_approval_and_its_start_are_durable() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::new().await;
            let gate = Gate::open();
            let service = at.service(gate.clone());
            let decided = approve(&service).await.unwrap();
            assert_includes(
                &decided.action,
                json!({
                    "status": "executed",
                    "outcome": "ok",
                    "receipt": "op_1",
                    "decidedBy": "laptop",
                    "idempotencyKey": "coordinator:act_1",
                    "args": args(),
                }),
            );
            let made = Made {
                approver: owner(),
                tool: "cancel_run".to_owned(),
                args: args(),
                via: via("act_1"),
            };
            assert_eq!(*gate.calls.borrow(), [made]);
            // Flushed, in order, before the next step: the approval, the start, then the outcome.
            assert_eq!(
                at.journal.flushed(),
                [
                    "act_1/action.proposed",
                    "act_1/action.decided/approved",
                    "act_1/action.started",
                    "act_1/action.executed",
                ]
            );
            let types = at.journal.types(THREAD).await;
            assert_eq!(
                types[types.len() - 4..],
                ["action.decided", "action.started", "action.executed", "tool.result"]
            );
            assert_includes(
                &at.call_result().await,
                json!({ "outcome": "ok", "refs": ["run-gate"] }),
            );
            // A second decision, and a sweep, make nothing again.
            assert_refused(approve(&service).await, "COORDINATOR_INVALID", Some("not-pending"));
            service.sweep().await;
            assert_eq!(gate.made(), 1);
            service.shutdown().await;
        });
    }

    #[test]
    fn two_decisions_at_once_make_one_call() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::new().await;
            let gate = Gate::open();
            let service = at.service(gate.clone());
            let (one, two) = tokio::join!(approve(&service), approve(&service));
            assert_eq!([one, two].iter().filter(|answer| answer.is_ok()).count(), 1);
            assert_eq!(gate.made(), 1);
            service.shutdown().await;
        });
    }

    #[test]
    fn refuses_other_arguments_a_decider_without_the_permission_and_another_principal_recording_nothing() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::new().await;
            let gate = Gate::when(|actor| actor.credential_id.as_deref() == Some("cred_owner"));
            let service = at.service(gate.clone());
            let before = at.journal.read(THREAD).await.unwrap().len();
            let other = coordinator_digest(&json!({ "runId": "run-parent" }));
            assert_refused(
                service.actions_decide(approve_of(other), Some(&owner())).await,
                "COORDINATOR_INVALID",
                Some("args-changed"),
            );
            // The same person through a credential that lacks the method's permission.
            let viewer = actor("laptop", "cred_viewer");
            assert_refused(
                service.actions_decide(approve_of(digest()), Some(&viewer)).await,
                "AUTH_FORBIDDEN",
                None,
            );
            // Another principal does not see the thread at all.
            let desk = actor("desk", "cred_owner");
            assert_refused(
                service.actions_decide(approve_of(digest()), Some(&desk)).await,
                "COORDINATOR_INVALID",
                Some("not-found"),
            );
            assert_eq!(at.journal.read(THREAD).await.unwrap().len(), before);
            assert_eq!(gate.made(), 0);
            service.shutdown().await;
        });
    }

    #[test]
    fn checks_the_approvers_authority_again_when_the_call_is_made_and_records_a_refusal_there_as_failed() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::new().await;
            // Allowed at the decision, refused when the call is made (revoked in between).
            let asked = Cell::new(0);
            let gate = Gate::when(move |_| asked.replace(asked.get() + 1) == 0);
            let service = at.service(gate.clone());
            let decided = approve(&service).await.unwrap();
            assert_includes(
                &decided.action,
                json!({ "status": "executed", "outcome": "failed", "code": "AUTH_FORBIDDEN" }),
            );
            assert_eq!(gate.made(), 0);
            assert_includes(
                &at.call_result().await,
                json!({ "outcome": "error", "code": "AUTH_FORBIDDEN" }),
            );
            service.shutdown().await;
        });
    }

    #[test]
    fn returns_a_denial_to_the_agent_as_the_calls_result_with_the_persons_note() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::new().await;
            let gate = Gate::open();
            let service = at.service(gate.clone());
            let deny =
                typed(json!({ "threadId": THREAD, "actionId": "act_1", "decision": "deny", "note": "not tonight" }));
            let denied = service.actions_decide(deny, Some(&owner())).await.unwrap();
            assert_includes(
                &denied.action,
                json!({ "status": "denied", "note": "not tonight", "decidedBy": "laptop" }),
            );
            assert_includes(
                &at.call_result().await,
                json!({ "outcome": "denied", "code": "denied" }),
            );
            assert_eq!(gate.made(), 0);
            service.shutdown().await;
        });
    }

    #[test]
    fn expires_an_undecided_action_never_a_yes_compared_as_instants() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::expiring_in(60_000).await;
            let gate = Gate::open();
            let service = at.service(gate.clone());
            at.clock.advance(59_999);
            service.sweep().await;
            assert_eq!(at.action().await["status"], "proposed");
            at.clock.advance(1);
            // At the deadline: refused as expired, and recorded so by the refusal itself.
            assert_refused(approve(&service).await, "COORDINATOR_INVALID", Some("expired"));
            let action = at.action().await;
            assert_eq!(action["status"], "expired");
            assert_eq!(action.get("decidedBy"), None);
            assert_includes(
                &at.call_result().await,
                json!({ "outcome": "denied", "code": "expired" }),
            );
            assert_eq!(gate.made(), 0);
            service.shutdown().await;
        });
    }
}

/// Restart reconciliation (#1885, ADR 0014 acceptance requirement 6).
mod after_a_restart {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_crash_between_the_approval_and_the_call_makes_nothing_and_the_approval_lapses() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::new().await;
            let gate = Gate::open();
            at.journal.crash_on("act_1/action.started");
            let first = at.service(gate.clone());
            approve(&first).await.unwrap();
            // The approval is durable; the call never started, so it was never made.
            assert_eq!(gate.made(), 0);
            let action = at.action().await;
            assert_eq!(action["status"], "approved");
            assert_eq!(action.get("startedAt"), None);

            at.journal.work_again();
            let second = at.service(gate.clone());
            second.ready().await;
            second.sweep().await;
            assert_eq!(gate.made(), 0);
            // Not made by itself, and not lapsed before its execution deadline.
            assert_eq!(at.action().await["status"], "approved");
            at.clock.advance(60_000);
            second.sweep().await;
            let action = at.action().await;
            assert_includes(&action, json!({ "status": "expired", "decidedBy": "laptop" }));
            assert!(action.get("lapsedAt").is_some());
            assert_includes(
                &at.call_result().await,
                json!({ "outcome": "denied", "code": "lapsed" }),
            );
            assert_eq!(gate.made(), 0);
            first.shutdown().await;
            second.shutdown().await;
        });
    }

    #[test]
    fn a_crash_between_the_call_and_its_record_is_unknown_under_its_key_and_never_made_again() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::new().await;
            let gate = Gate::open();
            at.journal.crash_on("act_1/action.executed");
            let first = at.service(gate.clone());
            approve(&first).await.unwrap();
            assert_eq!(gate.made(), 1);
            assert_includes(
                &at.action().await,
                json!({ "status": "approved", "idempotencyKey": "coordinator:act_1" }),
            );

            at.journal.work_again();
            for _ in 0..2 {
                let again = at.service(gate.clone());
                again.ready().await;
                at.clock.advance(120_000);
                again.sweep().await;
                again.shutdown().await;
            }
            assert_includes(
                &at.action().await,
                json!({
                    "status": "executed",
                    "outcome": "unknown",
                    "receipt": "coordinator:act_1",
                    "code": "no-receipt",
                }),
            );
            assert_includes(
                &at.call_result().await,
                json!({ "outcome": "error", "code": "outcome-unknown" }),
            );
            // Made once, before the crash; never again, by either restart.
            assert_eq!(gate.made(), 1);
            assert_eq!(at.journal.count(THREAD, "action.executed").await, 1);
            first.shutdown().await;
        });
    }

    #[test]
    fn a_crash_after_the_record_but_before_the_calls_result_leaves_the_result_to_the_record() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::new().await;
            let gate = Gate::open();
            let first = at.service(gate.clone());
            // The tool.result after the execution record is lost.
            *at.journal.before_append.borrow_mut() = Some(Box::new(|input| {
                let answered = orrery_js::json::to_value(input);
                if answered["type"] == "tool.result" && answered["payload"]["outcome"] == "ok" {
                    return Err(OrreryError::plain("crashed"));
                }
                Ok(())
            }));
            approve(&first).await.unwrap();
            at.journal.work_again();
            assert_eq!(at.call_result().await["outcome"], "waiting");
            let second = at.service(gate.clone());
            second.ready().await;
            assert_eq!(at.call_result().await["outcome"], "ok");
            assert_eq!(gate.made(), 1);
            first.shutdown().await;
            second.shutdown().await;
        });
    }

    #[test]
    fn an_action_proposed_before_a_restart_can_still_be_decided_after_it_once() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::new().await;
            let gate = Gate::open();
            let second = at.service(gate.clone());
            second.ready().await;
            let of_thread = json!({ "threadId": THREAD, "limit": 50 });
            let listed = second
                .actions_list(list_params(of_thread.clone()), Some(&owner()))
                .await
                .unwrap();
            assert_includes(
                &listed.actions,
                json!([{
                    "id": "act_1",
                    "status": "proposed",
                    "args": args(),
                    "argsDigest": digest(),
                    "threadId": THREAD,
                }]),
            );
            // Another principal lists none of it, and cannot name the thread.
            let desk = MutationActor::new("desk".to_owned());
            let all = second
                .actions_list(list_params(json!({ "limit": 50 })), Some(&desk))
                .await
                .unwrap();
            assert_eq!(all.actions, []);
            assert_refused(
                second.actions_list(list_params(of_thread), Some(&desk)).await,
                "COORDINATOR_INVALID",
                Some("not-found"),
            );
            approve(&second).await.unwrap();
            assert_eq!(gate.made(), 1);
            second.shutdown().await;
        });
    }
}

const DISCOVERED: [&str; 3] = ["operator.discover", "operator.page", "inputs.list"];

/// What a daemon was asked to change: the method, its parameters and the route.
type Handled = Rc<RefCell<Vec<(String, Json, CoordinatorVia)>>>;

/// The gateway's action seams (#1885), over a discovery and an input list.
mod at_the_gateway {
    use super::*;
    use pretty_assertions::assert_eq;

    /// `may_act` says whether the person may act now.
    fn real(
        permission_asks: &'static [&'static str],
        may_act: impl Fn() -> bool + 'static,
    ) -> (CoordinatorGateway, Handled) {
        let made = Handled::default();
        let reads = invoke(async move |call| match call.method.as_str() {
            "operator.discover" => Ok(discovery(&DISCOVERED)),
            "inputs.list" => {
                let ask = |id: &&str| {
                    json!({
                        "id": id,
                        "kind": "permission",
                        "question": "Run the tests?",
                        "options": [{ "id": "allow", "label": "Allow" }],
                        "context": {},
                        "runId": "run-gate",
                        "runName": "gate",
                        "stepRunId": "s1",
                        "requestedAt": "1970-01-01T00:00:00.000Z",
                        "waitingMs": 0,
                        "artifacts": [],
                    })
                };
                let inputs: Vec<Json> = permission_asks.iter().map(ask).collect();
                Ok(json!({ "inputs": inputs, "waiting": 0, "asOf": "1970-01-01T00:00:00.000Z" }))
            }
            other => Err(not_supported(other)),
        });
        let made_there = made.clone();
        let gateway = CoordinatorGateway::new(CoordinatorGatewayOptions {
            approvals: Some(Rc::new(|| Some(ask_everything()))),
            may_act: Some(Rc::new(move |_, _| may_act())),
            execute: Some(Rc::new(move |call: CoordinatorExecution| {
                made_there.borrow_mut().push((call.method, call.params, call.via));
                Box::pin(async {
                    Ok(json!({ "runId": "run-gate", "requestId": "req_1", "asOf": "2026-12-11T00:00:00.000Z" }))
                })
            })),
            ..CoordinatorGatewayOptions::new(reads)
        });
        (gateway, made)
    }

    fn map(value: Json) -> JsonObject {
        value.as_object().expect("an object").clone()
    }

    #[test]
    fn never_proposes_or_makes_an_answer_to_a_permission_ask_read_from_the_daemons_own_record() {
        local(async {
            let _on = coordinator_on();
            let answer = json!({
                "decision": {
                    "lifetime": "durable",
                    "runId": "run-gate",
                    "stepRunId": "s1",
                    "requestId": "req_1",
                    "optionId": "yes",
                    "resume": false,
                },
            });
            let (gateway, made) = real(&["req_1"], || true);
            let GatewayCall::Answered(asked) = gateway.call(&owner(), "respond_to_approval", &answer, None, None).await
            else {
                panic!("proposed");
            };
            assert_eq!(asked.outcome.as_str(), "denied");
            assert_eq!(asked.code.as_deref(), Some("AUTH_FORBIDDEN"));
            assert_eq!(asked.refs, ["orrery://gate/req_1"]);
            let done = gateway
                .execute(
                    &owner(),
                    "respond_to_approval",
                    Some(&map(answer)),
                    via("act_9"),
                    Rc::new(|| true),
                )
                .await;
            assert_eq!((done.outcome, done.made), (ExecutedOutcome::Failed, false));
            assert_eq!(done.code.as_deref(), Some("AUTH_FORBIDDEN"));
            assert_eq!(*made.borrow(), []);
        });
    }

    #[test]
    fn gates_a_change_instead_of_making_it_and_makes_it_later_only_with_the_daemons_target_and_key() {
        local(async {
            let _on = coordinator_on();
            let (gateway, made) = real(&[], || true);
            let cancel = json!({ "runId": "run-gate", "reason": "stale" });
            let GatewayCall::Gated(gated) = gateway.call(&owner(), "cancel_run", &cancel, None, None).await else {
                panic!("answered");
            };
            assert_eq!(
                (gated.tool.as_str(), gated.method.as_str()),
                ("cancel_run", "operator.cancel")
            );
            assert_eq!(gated.effect.as_str(), "mutate");
            assert_eq!(gated.args, None);
            assert_eq!(*made.borrow(), []);
            let done = gateway
                .execute(
                    &owner(),
                    "cancel_run",
                    Some(&map(cancel)),
                    via("act_9"),
                    Rc::new(|| true),
                )
                .await;
            assert_eq!((done.outcome, done.made), (ExecutedOutcome::Ok, true));
            assert_eq!(done.receipt, "run-gate");
            let params = json!({ "runId": "run-gate", "reason": "stale", "target": target() });
            assert_eq!(*made.borrow(), [("operator.cancel".to_owned(), params, via("act_9"))]);
        });
    }

    #[test]
    fn refuses_the_call_when_the_approver_may_no_longer_act_before_reaching_the_method() {
        local(async {
            let _on = coordinator_on();
            let allowed = Rc::new(Cell::new(true));
            let now = allowed.clone();
            let (gateway, made) = real(&[], move || now.get());
            let cancel = json!({ "runId": "run-gate" });
            let asked = gateway.call(&owner(), "cancel_run", &cancel, None, None).await;
            assert!(matches!(asked, GatewayCall::Gated(_)));
            allowed.set(false);
            assert!(!gateway.may_decide(&owner(), "cancel_run", None));
            let done = gateway
                .execute(
                    &owner(),
                    "cancel_run",
                    Some(&map(cancel)),
                    via("act_9"),
                    Rc::new(|| true),
                )
                .await;
            assert_eq!((done.outcome, done.made), (ExecutedOutcome::Failed, false));
            assert_eq!(done.code.as_deref(), Some("AUTH_FORBIDDEN"));
            assert_eq!(*made.borrow(), []);
        });
    }
}

/// Without `approvals.message: ask` (packages/daemon/test/operator-sessions-1887.test.ts).
#[test]
fn never_offers_or_calls_an_ask_tool_even_when_discovery_lists_its_method_for_the_person() {
    local(async {
        let _on = coordinator_on();
        let invoked = Rc::new(RefCell::new(Vec::new()));
        let told = invoked.clone();
        let reads = invoke(async move |call| {
            told.borrow_mut().push(call.method.clone());
            if call.method != "operator.discover" {
                let as_of = "1970-01-01T00:00:00.000Z";
                return Ok(json!({ "session": null, "runId": "r", "stepRunId": "s", "asOf": as_of }));
            }
            let mut found = discovery(&["operator.discover", "operator.liveSession", "operator.controlSession"]);
            found["scope"]["permissions"] = json!(["runs.read", "runs.control"]);
            found["operations"] = json!([]);
            Ok(found)
        });
        let gateway = CoordinatorGateway::new(CoordinatorGatewayOptions::new(reads));
        let listed: Vec<String> = gateway
            .list(&owner())
            .await
            .unwrap()
            .into_iter()
            .map(|tool| tool.name)
            .collect();
        let offers = |name: &str| listed.iter().any(|tool| tool == name);
        assert!(offers("get_agent_session"), "{listed:?}");
        assert!(!offers("message_agent") && !offers("set_session_control"), "{listed:?}");

        let step = json!({ "runId": "r", "stepRunId": "s" });
        let model = json!({ "kind": "model", "model": "m" });
        for (name, args) in [
            ("message_agent", json!({ "runId": "r", "stepRunId": "s", "text": "hi" })),
            (
                "set_session_control",
                json!({ "runId": "r", "stepRunId": "s", "control": model }),
            ),
        ] {
            let GatewayCall::Answered(denied) = gateway.call(&owner(), name, &args, None, None).await else {
                panic!("{name} was proposed");
            };
            assert_eq!(
                (denied.outcome.as_str(), denied.code.as_deref()),
                ("denied", Some("NOT_SUPPORTED"))
            );
        }
        assert!(
            !invoked
                .borrow()
                .iter()
                .any(|method| method == "operator.controlSession")
        );
        let GatewayCall::Answered(read) = gateway.call(&owner(), "get_agent_session", &step, None, None).await else {
            panic!("a read was proposed");
        };
        assert_eq!(read.outcome.as_str(), "ok");
        assert!(invoked.borrow().iter().any(|method| method == "operator.liveSession"));
    });
}

/// The approval deadline at dispatch, and a malformed receipt (#1885, review): the real gateway over
/// a synthetic daemon.
mod at_dispatch {
    use super::*;
    use pretty_assertions::assert_eq;

    /// What the daemon does while the gateway waits for it.
    type Meanwhile = Rc<dyn Fn()>;

    struct Daemon {
        /// Runs inside `operator.discover`: a slow discovery.
        discovering: Meanwhile,
        /// Runs inside the guarded dispatch, before it asks `due` the way the daemon's table does,
        /// immediately before the handler.
        dispatching: Meanwhile,
        answer: Json,
    }

    impl Default for Daemon {
        fn default() -> Self {
            Daemon {
                discovering: Rc::new(|| {}),
                dispatching: Rc::new(|| {}),
                answer: json!({ "runId": "run-gate", "operationId": "op_7", "asOf": "2026-12-11T00:00:00.000Z" }),
            }
        }
    }

    impl Daemon {
        /// The gateway, and what its handler was given.
        fn gateway(self) -> (Rc<CoordinatorGateway>, Handled) {
            let handled = Handled::default();
            let Daemon {
                discovering,
                dispatching,
                answer,
            } = self;
            let reads = invoke(async move |call| match call.method.as_str() {
                "operator.discover" => {
                    tokio::task::yield_now().await;
                    discovering();
                    Ok(discovery(&DISCOVERED))
                }
                other => Err(not_supported(other)),
            });
            let into = handled.clone();
            let gateway = CoordinatorGateway::new(CoordinatorGatewayOptions {
                approvals: Some(Rc::new(|| Some(ask_everything()))),
                may_act: Some(Rc::new(|_, _| true)),
                execute: Some(Rc::new(move |call: CoordinatorExecution| {
                    let (into, answer, dispatching) = (into.clone(), answer.clone(), dispatching.clone());
                    Box::pin(async move {
                        tokio::task::yield_now().await;
                        dispatching();
                        if !(call.due)() {
                            return Err(OrreryError::foreign(CoordinatorDispatchLapsed));
                        }
                        into.borrow_mut().push((call.method, call.params, call.via));
                        Ok(answer)
                    })
                })),
                ..CoordinatorGatewayOptions::new(reads)
            });
            (Rc::new(gateway), handled)
        }
    }

    fn advancing(clock: &FakeClock, ms: i64) -> Meanwhile {
        let clock = clock.clone();
        Rc::new(move || clock.advance(ms))
    }

    #[test]
    fn refuses_an_approval_whose_deadline_passes_during_a_slow_discovery() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::new().await;
            // The approval is checked in time; the discovery the call waits on then takes past executeBy.
            let slow = Rc::new(Cell::new(false));
            let (now, clock) = (slow.clone(), at.clock.clone());
            let (gateway, handled) = Daemon {
                discovering: Rc::new(move || {
                    if now.get() {
                        clock.advance(60_000);
                    }
                }),
                ..Daemon::default()
            }
            .gateway();
            let service = at.service(gateway);
            slow.set(true);
            let decided = approve(&service).await.unwrap();
            assert_eq!(*handled.borrow(), []);
            // Recorded that no effect was attempted.
            assert_includes(
                &decided.action,
                json!({
                    "status": "executed",
                    "outcome": "failed",
                    "code": "lapsed",
                    "attempted": false,
                    "idempotencyKey": "coordinator:act_1",
                }),
            );
            assert_includes(
                &at.call_result().await,
                json!({ "outcome": "error", "code": "lapsed", "refs": [] }),
            );
            service.sweep().await;
            assert_eq!(*handled.borrow(), []);
            service.shutdown().await;
        });
    }

    #[test]
    fn refuses_inside_the_guarded_dispatch_when_the_deadline_passes_after_the_gateways_own_checks() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::new().await;
            let (gateway, handled) = Daemon {
                dispatching: advancing(&at.clock, 60_000),
                ..Daemon::default()
            }
            .gateway();
            let service = at.service(gateway);
            let decided = approve(&service).await.unwrap();
            assert_eq!(*handled.borrow(), []);
            assert_includes(
                &decided.action,
                json!({ "status": "executed", "outcome": "failed", "code": "lapsed", "attempted": false }),
            );
            service.shutdown().await;
        });
    }

    #[test]
    fn makes_the_call_when_it_is_dispatched_just_before_the_deadline_as_an_instant() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::new().await;
            let (gateway, handled) = Daemon {
                dispatching: advancing(&at.clock, 59_999),
                ..Daemon::default()
            }
            .gateway();
            let service = at.service(gateway);
            let decided = approve(&service).await.unwrap();
            assert_eq!(handled.borrow().len(), 1);
            assert_includes(
                &decided.action,
                json!({ "status": "executed", "outcome": "ok", "receipt": "op_7", "attempted": true }),
            );
            service.shutdown().await;
        });
    }

    #[test]
    fn records_a_malformed_receipt_as_unconfirmed_never_ok_and_never_makes_the_call_again() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::new().await;
            let (gateway, handled) = Daemon {
                answer: json!({ "runId": 42, "operationId": "op_forged" }),
                ..Daemon::default()
            }
            .gateway();
            let service = at.service(gateway.clone());
            let decided = approve(&service).await.unwrap();
            assert_eq!(handled.borrow().len(), 1);
            assert_includes(
                &decided.action,
                json!({
                    "status": "executed",
                    "outcome": "unknown",
                    "code": "receipt-malformed",
                    "attempted": true,
                    // The key it was made under, not an identifier read out of an answer nobody could verify.
                    "receipt": "coordinator:act_1",
                }),
            );
            let result = at.call_result().await;
            assert_includes(
                &result,
                json!({ "outcome": "error", "code": "outcome-unknown", "refs": [] }),
            );
            assert_eq!(result.get("resultDigest"), None);
            // Neither a second decision, a sweep nor a restart makes it again.
            assert_refused(approve(&service).await, "COORDINATOR_INVALID", Some("not-pending"));
            service.sweep().await;
            let again = at.service(gateway);
            again.ready().await;
            at.clock.advance(120_000);
            again.sweep().await;
            assert_eq!(handled.borrow().len(), 1);
            assert_eq!(at.journal.count(THREAD, "action.executed").await, 1);
            service.shutdown().await;
            again.shutdown().await;
        });
    }

    #[test]
    fn the_gateway_answers_a_malformed_receipt_unknown_and_a_lapsed_dispatch_not_made() {
        local(async {
            let _on = coordinator_on();
            let cancel = json!({ "runId": "run-gate" });
            let cancel = cancel.as_object();
            let (gateway, _) = Daemon {
                answer: json!("not a receipt"),
                ..Daemon::default()
            }
            .gateway();
            let mut malformed = gateway
                .execute(&owner(), "cancel_run", cancel, via("act_9"), Rc::new(|| true))
                .await;
            assert!(malformed.message.take().is_some());
            let expected = ExecutedAnswer {
                outcome: ExecutedOutcome::Unknown,
                made: true,
                result: None,
                result_digest: None,
                refs: Vec::new(),
                receipt: "coordinator:act_9".to_owned(),
                code: Some("receipt-malformed".to_owned()),
                message: None,
            };
            assert_eq!(malformed, expected);
            let (gateway, handled) = Daemon::default().gateway();
            let lapsed = gateway
                .execute(&owner(), "cancel_run", cancel, via("act_9"), Rc::new(|| false))
                .await;
            assert_eq!((lapsed.outcome, lapsed.made), (ExecutedOutcome::Failed, false));
            assert_eq!(lapsed.code.as_deref(), Some("lapsed"));
            assert_eq!(*handled.borrow(), []);
        });
    }

    #[test]
    fn the_journal_refuses_an_unattempted_call_recorded_as_anything_but_failed() {
        local(async {
            let _on = coordinator_on();
            let at = Proposed::new().await;
            let decided = json!({
                "actionId": "act_1",
                "decision": "approved",
                "argsDigest": digest(),
                "executeBy": after(&at.clock, 60_000),
            });
            at.journal
                .add_durable(THREAD, "action.decided", from_person("laptop"), decided)
                .await;
            let started = json!({ "actionId": "act_1", "idempotencyKey": "coordinator:act_1" });
            let started = at
                .journal
                .add_durable(THREAD, "action.started", from_daemon(), started)
                .await;
            let executed = json!({
                "actionId": "act_1",
                "startedAt": started.event.at,
                "outcome": "ok",
                "attempted": false,
            });
            let refused = at
                .journal
                .append_durable(THREAD, event_input("action.executed", from_daemon(), executed))
                .await;
            assert_refused(refused, "COORDINATOR_INVALID", None);
        });
    }
}

#[test]
fn a_refusal_has_the_code_its_error_has_in_node_when_that_is_a_plain_word() {
    let sqlite = OrreryError::plain("disk I/O error").attach(ThrownCode("ERR_SQLITE_ERROR"));
    assert_eq!(error_code(&sqlite), "ERR_SQLITE_ERROR");
    assert_eq!(error_code(&NodeError::of("EACCES", "open").into()), "EACCES");
    assert_eq!(error_code(&NodeError::of("E2BIG", "spawn").into()), "INTERNAL");
    assert_eq!(error_code(&OrreryError::plain("no code")), "INTERNAL");
    assert_eq!(error_code(&OrreryError::new("RUN_NOT_FOUND", "gone")), "RUN_NOT_FOUND");
}
