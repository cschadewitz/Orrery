//! What a session calls back while its turn runs: its asks as human-input requests, one request id for
//! each, recorded in the event log and attributed to the step using the session, and the record of
//! Orrery's own file executor. From packages/engine/test/permissions.test.ts and
//! owned-fs-record-703.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::future::{try_join, try_join_all};
use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, Json, Promise, Resolver, Result, Work, json};
use orrery_contracts::acp::{PermissionOption, PermissionOptionKind, RequestPermissionRequest, ToolCallUpdate};
use orrery_contracts::agents::{
    ElicitationAnswer, FsAccess, FsAuthorizationRecord, FsIoMode, FsOperationOutcome, JudgedDecision, JudgedKind,
    OpenSessionOptions, PermissionBasis, PermissionInfo, PermissionInvocation, PermissionRuleRecord,
};
use orrery_core::features::only_features;
use orrery_engine::orchestrator::OrchestratorOptions;
use orrery_js::json::{from_value, to_value};
use orrery_model::elicitation::encode_elicitation_answer;
use orrery_model::{OrreryEventPayload, OrreryEventType, RunState, RunStatus, StepStatus};
use orrery_run::human_input::{
    HumanAnswer, HumanInputKind, HumanInputPort, HumanInputQuery, auto_human_input, human_input_cancelled,
};
use orrery_run::live_input::{LiveExecution, LiveHumanInput};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_store::{Lease, LeaseRequest, LeaseStore};
use orrery_testkit::{assert_includes, local, until};
use pretty_assertions::assert_eq;

use crate::sessions::{FailingEvents, Sessions, agents, assert_completed, end_turn, engine, payloads, session};
use crate::support::{Engine, starting, workflow};

type Settle = Resolver<Result<Option<String>>>;

/// A port that parks questions until the test answers them. `ask` permissions cannot outlive the
/// agent session that raised them, so they are never persisted (`PausingHumanInput` cancels them); a
/// live port like this one is how a host answers them while the run is in flight.
#[derive(Default)]
struct InProcessHumanInput {
    pending: Rc<RefCell<IndexMap<String, (Rc<HumanInputQuery>, Settle)>>>,
}

impl HumanInputPort for InProcessHumanInput {
    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        let (answer, settle) = Promise::with_resolver();
        let id = query.request_id.clone();
        self.pending.borrow_mut().insert(id, (query.clone(), settle.clone()));
        if let Some(signal) = query.signal.clone() {
            let (pending, id) = (self.pending.clone(), query.request_id.clone());
            orrery_base::spawn(async move {
                signal.wait().await;
                pending.borrow_mut().shift_remove(&id);
                settle.resolve(Err(human_input_cancelled(Some(&signal))));
            });
        }
        Ok(answer)
    }
}

impl InProcessHumanInput {
    fn list(&self) -> Vec<Rc<HumanInputQuery>> {
        self.pending.borrow().values().map(|(query, _)| query.clone()).collect()
    }

    fn answer(&self, request_id: &str, value: &str) -> bool {
        let Some((_, settle)) = self.pending.borrow_mut().shift_remove(request_id) else {
            return false;
        };
        settle.resolve(Ok(Some(value.to_owned())));
        true
    }

    /// Wait for so many questions.
    async fn waiting(&self, count: usize) -> Vec<Rc<HumanInputQuery>> {
        until(|| self.pending.borrow().len() == count).await;
        self.list()
    }
}

fn permission_request(id: &str) -> RequestPermissionRequest {
    let call = ToolCallUpdate::new(id)
        .with_title(format!("Write {id}"))
        .with_kind("edit");
    let options = vec![
        PermissionOption::new("allow", "Allow", PermissionOptionKind::AllowOnce),
        PermissionOption::new("deny", "Deny", PermissionOptionKind::RejectOnce),
    ];
    RequestPermissionRequest::new("acp", call, options)
}

type Answers = Rc<RefCell<Vec<Option<String>>>>;

/// Sessions whose prompt turn raises `asks` permission requests at once, and what they were answered.
fn asking(asks: usize, judged: Option<JudgedDecision>) -> (Rc<Sessions>, Answers) {
    let answers = Answers::default();
    let (given, calls) = (answers.clone(), Rc::new(Cell::new(0)));
    let sessions = Sessions::new(move |options, n| {
        let (given, calls, judged) = (given.clone(), calls.clone(), judged.clone());
        let ask = options.ask_permission.clone().unwrap();
        let tell = options.on_permission.clone().unwrap();
        let mut session = session(options, n);
        session.on_prompt = Some(Box::new(move |_, _| {
            let requests: Vec<_> = (0..asks)
                .map(|_| {
                    calls.set(calls.get() + 1);
                    permission_request(&format!("tool-{}", calls.get()))
                })
                .collect();
            let asked = requests
                .iter()
                .map(|request| ask(request.clone(), None, judged.clone()));
            let asked = try_join_all(asked);
            let (given, tell) = (given.clone(), tell.clone());
            Box::pin(async move {
                let got = asked.await?;
                for (answer, request) in got.iter().zip(requests) {
                    tell(PermissionInfo {
                        tool_call_id: Some(request.tool_call.tool_call_id().to_owned()),
                        title: request.tool_call.title().unwrap().to_owned(),
                        decision: format!("ask:{}", answer.as_deref().unwrap_or("cancelled")),
                        ..PermissionInfo::default()
                    });
                }
                given.borrow_mut().extend(got);
                end_turn()
            })
        }));
        Ok(session)
    });
    (sessions, answers)
}

const ONE_STEP: &str = r#"
id: perm
name: perm
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: fake, prompt: "do it" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

const TWO_STEPS: &str = r#"
id: perm
name: perm
start: s
nodes:
  s: { type: start }
  first: { type: agent, agent: fake, prompt: "one" }
  second: { type: agent, agent: fake, prompt: "two" }
  e: { type: end }
edges: [{ from: s, to: first }, { from: first, to: second }, { from: second, to: e }]
"#;

struct Lab {
    engine: Rc<Engine>,
    human: Rc<InProcessHumanInput>,
}

impl Lab {
    fn new(source: &str, sessions: &Rc<Sessions>, session_mode: &str) -> Self {
        let human = Rc::new(InProcessHumanInput::default());
        let port = human.clone();
        let engine = make(source, sessions, session_mode, move |options| {
            options.human_input = Some(port);
        });
        Lab {
            engine: Rc::new(engine),
            human,
        }
    }

    fn start(&self) -> Promise<RunState> {
        let engine = self.engine.clone();
        Promise::spawn(async move { engine.start_and_run("perm", json!({})).await })
    }
}

fn make(
    source: &str,
    sessions: &Rc<Sessions>,
    session_mode: &str,
    change: impl FnOnce(&mut OrchestratorOptions),
) -> Engine {
    let agent = json!({
        "id": "fake",
        "command": "x",
        "roles": ["builder"],
        "permissions": { "default": "ask" },
        "sessionMode": session_mode,
    });
    engine(source, json!([agent]), sessions, change)
}

/// The `name` of each payload.
fn each(payloads: &[Json], name: &str) -> Vec<Json> {
    payloads.iter().map(|payload| payload[name].clone()).collect()
}

#[test]
fn carries_the_judges_note_with_the_ask_field_by_field() {
    local(async {
        let (sessions, _) = asking(
            1,
            Some(JudgedDecision {
                verdict: "covered".to_owned(),
                kind: Some(JudgedKind::Command),
                advisory: true,
                reason_code: Some("matches-criterion".to_owned()),
                rule_id: Some("config:2".to_owned()),
                rule_revision: Some("sha256:digest-of-the-rule".to_owned()),
                judge_config_ref: Some("judge-config-ref".to_owned()),
            }),
        );
        let lab = Lab::new(ONE_STEP, &sessions, "per-step");
        let done = lab.start();
        let ask = lab.human.waiting(1).await.remove(0);
        // The note goes where the person answers; the rule's digest and the judge config ref do not.
        assert_eq!(Vec::from_iter(ask.context.keys()), ["toolCall", "judge"]);
        assert_eq!(ask.context["toolCall"]["toolCallId"], "tool-1");
        assert_eq!(
            ask.context["judge"],
            json!({
                "verdict": "covered",
                "kind": "command",
                "advisory": true,
                "reasonCode": "matches-criterion",
                "ruleId": "config:2",
            })
        );
        lab.human.answer(&ask.request_id, "allow");
        let state = done.await;
        let input = &state.human_inputs[&ask.request_id];
        assert_includes(&input, json!({ "context": { "judge": { "verdict": "covered" } } }));
    });
}

#[test]
fn adds_no_judge_note_to_an_ask_the_judge_did_not_look_at() {
    local(async {
        let (sessions, _) = asking(1, None);
        let lab = Lab::new(ONE_STEP, &sessions, "per-step");
        let done = lab.start();
        let ask = lab.human.waiting(1).await.remove(0);
        assert_eq!(Vec::from_iter(ask.context.keys()), ["toolCall"]);
        lab.human.answer(&ask.request_id, "allow");
        done.await;
    });
}

#[test]
fn gives_every_concurrent_ask_its_own_request_id_and_logs_request_and_answer() {
    local(async {
        let (sessions, answers) = asking(2, None);
        let lab = Lab::new(ONE_STEP, &sessions, "per-step");
        let done = lab.start();
        let asks = lab.human.waiting(2).await;
        let [a, b] = &asks[..] else { panic!("two asks") };
        assert_ne!(a.request_id, b.request_id);
        assert_eq!(a.kind, HumanInputKind::Permission);
        // ACP's `optionId` becomes the id (what the agent is answered with), its `name` the label, and a
        // `reject_*` kind marks the option destructive: what an "always deny" answers with.
        assert_eq!(
            to_value(&a.options),
            json!([{ "id": "allow", "label": "Allow" }, { "id": "deny", "label": "Deny", "destructive": true }])
        );
        assert_eq!(a.context["toolCall"]["toolCallId"], "tool-1");

        // Both asks are visible on the run while pending, and the step is waiting on human input.
        let mid = lab.engine.orchestrator.get_state(&a.run_id).await.unwrap();
        let open = mid.human_inputs.values().filter(|input| input.answer.is_none());
        let mut open: Vec<_> = open.map(|input| input.id.clone()).collect();
        open.sort();
        let mut ids = vec![a.request_id.clone(), b.request_id.clone()];
        ids.sort();
        assert_eq!(open, ids);
        let step = &mid.steps[&a.step_run_id];
        assert_eq!((step.node_id.as_str(), step.status), ("work", StepStatus::Waiting));
        assert_eq!(step.waiting_on.as_deref(), Some("human-input"));
        assert_eq!(mid.run.status, RunStatus::Waiting);

        assert!(lab.human.answer(&a.request_id, "allow"));
        assert!(lab.human.answer(&b.request_id, "deny"));
        let state = done.await;
        assert_completed(&state);
        assert_eq!(answers.take(), [Some("allow".to_owned()), Some("deny".to_owned())]);
        let first = json!({ "kind": "permission", "question": "Write tool-1", "answer": "allow" });
        assert_includes(&state.human_inputs[&a.request_id], first);
        let second = json!({ "kind": "permission", "question": "Write tool-2", "answer": "deny" });
        assert_includes(&state.human_inputs[&b.request_id], second);

        let of = |wanted| payloads(&lab.engine, &state.run.id, wanted);
        let requested = of(OrreryEventType::HumanRequested).await;
        let mut requested: Vec<String> = each(&requested, "requestId")
            .iter()
            .map(|id| id.as_str().unwrap().to_owned())
            .collect();
        requested.sort();
        assert_eq!(requested, ids);
        let mut answered = each(&of(OrreryEventType::HumanAnswered).await, "answer");
        answered.sort_by_key(ToString::to_string);
        assert_eq!(answered, ["allow", "deny"]);
        let decided = of(OrreryEventType::AgentPermission).await;
        assert_eq!(each(&decided, "decision"), ["ask:allow", "ask:deny"]);
        // The step went back to waiting on the agent turn once the last ask was answered.
        let waits = of(OrreryEventType::StepWaiting).await;
        assert_eq!(
            each(&waits, "on"),
            ["agent-turn", "human-input", "human-input", "agent-turn"]
        );
    });
}

#[test]
fn attributes_asks_on_a_pooled_per_run_session_to_the_step_currently_using_it() {
    local(async {
        let (sessions, _) = asking(1, None);
        let lab = Lab::new(TWO_STEPS, &sessions, "per-run");
        let done = lab.start();
        let first = lab.human.waiting(1).await.remove(0);
        lab.human.answer(&first.request_id, "allow");
        let second = lab.human.waiting(1).await.remove(0);
        assert_ne!(second.request_id, first.request_id);
        lab.human.answer(&second.request_id, "allow");
        let state = done.await;
        assert_completed(&state);
        assert_eq!(sessions.opened.borrow().len(), 1);
        assert_eq!(state.steps[&first.step_run_id].node_id, "first");
        assert_eq!(state.steps[&second.step_run_id].node_id, "second");
        let decided = payloads(&lab.engine, &state.run.id, OrreryEventType::AgentPermission).await;
        let steps = each(&decided, "stepRunId");
        let nodes = steps
            .iter()
            .map(|id| state.steps[id.as_str().unwrap()].node_id.as_str());
        assert_eq!(nodes.collect::<Vec<_>>(), ["first", "second"]);
    });
}

/// The unattended case #140 is about. `mode: auto` answers gates by taking the first option; a
/// permission request's options are the *agent's*, and its first option is conventionally "allow once",
/// so taking it would quietly undo the policy that asked.
mod with_nobody_to_answer {
    use pretty_assertions::assert_eq;

    use super::*;

    fn unattended(option: Option<&str>) -> (Engine, Answers) {
        let (sessions, answers) = asking(1, None);
        let option = option.map(str::to_owned);
        let engine = make(ONE_STEP, &sessions, "per-step", |options| {
            options.human_input = Some(auto_human_input(option));
        });
        (engine, answers)
    }

    #[test]
    fn refuses_the_ask_instead_of_taking_the_agents_first_option_and_the_run_carries_on() {
        local(async {
            let (engine, answers) = unattended(None);
            let state = engine.start_and_run("perm", json!({})).await;
            assert_completed(&state);
            // The agent was told "cancelled", not "allow", which is what option[0] would have been.
            assert_eq!(answers.take(), [None]);
            let decided = payloads(&engine, &state.run.id, OrreryEventType::AgentPermission).await;
            assert_eq!(each(&decided, "decision"), ["ask:cancelled"]);
            // And it is on the record as a question that was asked and went unanswered.
            let requested = payloads(&engine, &state.run.id, OrreryEventType::HumanRequested).await;
            assert_eq!(requested.len(), 1);
            let answers = state.human_inputs.values().map(|input| input.answer.as_deref());
            assert_eq!(answers.collect::<Vec<_>>(), [Some("")]);
        });
    }

    #[test]
    fn still_takes_a_named_option_when_the_config_names_one_the_agent_offered() {
        local(async {
            let (engine, answers) = unattended(Some("deny"));
            assert_completed(&engine.start_and_run("perm", json!({})).await);
            assert_eq!(answers.take(), [Some("deny".to_owned())]);
        });
    }

    #[test]
    fn refuses_an_option_the_agent_never_offered_rather_than_guessing_a_near_one() {
        local(async {
            // `humanInput: { mode: auto, option: approve }` is the demo's gate answer; no agent offers an
            // option called "approve" on a permission request.
            let (engine, answers) = unattended(Some("approve"));
            assert_completed(&engine.start_and_run("perm", json!({})).await);
            assert_eq!(answers.take(), [None]);
        });
    }
}

/// Sessions whose turn does `turn` with the options they were opened with.
fn turning<F: Future<Output = Result<()>> + 'static>(turn: impl Fn(OpenSessionOptions) -> F + 'static) -> Rc<Sessions> {
    let turn = Rc::new(turn);
    Sessions::new(move |options, n| {
        let (turn, opened) = (turn.clone(), options.clone());
        let mut session = session(options, n);
        session.on_prompt = Some(Box::new(move |_, _| {
            let turn = turn(opened.clone());
            Box::pin(async move {
                turn.await?;
                end_turn()
            })
        }));
        Ok(session)
    })
}

#[test]
fn offers_one_time_choices_only_and_parks_no_ask_that_has_none() {
    local(async {
        let sessions = turning(|options| async move {
            let ask = options.ask_permission.unwrap();
            let mut request = permission_request("tool-1");
            let always = PermissionOption::new("always", "Always", PermissionOptionKind::AllowAlways);
            request.options.insert(0, always.clone());
            assert_eq!(ask(request.clone(), None, None).await?, Some("allow".to_owned()));
            request.options = vec![always];
            assert_eq!(ask(request, None, None).await?, None);
            Ok(())
        });
        let engine = make(ONE_STEP, &sessions, "per-step", |options| {
            options.human_input = Some(auto_human_input(Some("allow".to_owned())));
        });
        let state = engine.start_and_run("perm", json!({})).await;
        assert_completed(&state);
        let requested = payloads(&engine, &state.run.id, OrreryEventType::HumanRequested).await;
        assert_eq!(requested.len(), 1);
        assert_eq!(
            each(requested[0]["options"].as_array().unwrap(), "id"),
            ["allow", "deny"]
        );
        assert_eq!(requested[0]["agent"], json!({ "id": "fake", "hostId": "local" }));
    });
}

#[test]
fn records_which_rule_decided_without_what_the_public_log_must_not_hold() {
    local(async {
        let sessions = turning(|options| async move {
            let rule = PermissionRuleRecord {
                capped: Some(false),
                index: Some(0),
                ..PermissionRuleRecord::new(PermissionBasis::Rule)
            };
            options.on_permission.unwrap()(PermissionInfo {
                tool_call_id: Some(String::new()),
                title: "Read a.ts".to_owned(),
                decision: "allow".to_owned(),
                rule: Some(rule),
                subagent: None,
            });
            Ok(())
        });
        let engine = make(ONE_STEP, &sessions, "per-step", |_| {});
        let state = engine.start_and_run("perm", json!({})).await;
        assert_completed(&state);
        let decided = payloads(&engine, &state.run.id, OrreryEventType::AgentPermission).await;
        let step = &state.steps.values().find(|step| step.node_id == "work").unwrap().id;
        let expected = json!({
            "stepRunId": step,
            "sessionId": "sess_1",
            "title": "Read a.ts",
            "decision": "allow",
            "rule": { "basis": "rule", "index": 0 },
        });
        assert_eq!(decided, [expected]);
    });
}

/// Leases whose writes wait for far more turns of the loop than a run takes to end, while `slow`.
struct SlowLeases {
    inner: Rc<dyn LeaseStore>,
    slow: Rc<Cell<bool>>,
    /// If given, one write waits for the other, in the order in which they came, as with files.
    queue: Option<tokio::sync::Mutex<()>>,
}

impl SlowLeases {
    /// Writes that come one after another, each of them slow.
    fn queued(inner: Rc<dyn LeaseStore>) -> Rc<Self> {
        Rc::new(SlowLeases {
            inner,
            slow: Rc::new(Cell::new(true)),
            queue: Some(tokio::sync::Mutex::default()),
        })
    }
}

#[async_trait(?Send)]
impl LeaseStore for SlowLeases {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.inner.clock()
    }
    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        let _turn = match &self.queue {
            Some(queue) => Some(queue.lock().await),
            None => None,
        };
        if self.slow.get() {
            for _ in 0..500 {
                tokio::task::yield_now().await;
            }
        }
        self.inner.with_ownership(lease, write).await
    }
    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        self.inner.acquire(request).await
    }
    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.inner.renew(lease).await
    }
    async fn release(&self, lease: &Lease) -> Result<()> {
        self.inner.release(lease).await
    }
    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.inner.get(resource).await
    }
    async fn list(&self) -> Result<Vec<Lease>> {
        self.inner.list().await
    }
    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.inner.force_release(resource).await
    }
}

/// A session reports its decision from a callback, so nothing there waits for the record. One that is
/// slow to get the run's lease used to find the run finished and its lease given up, and was dropped as
/// an obsolete write (#1815).
#[test]
fn keeps_the_record_of_a_decision_whose_write_is_still_waiting_when_the_turn_ends() {
    local(async {
        let slow = Rc::new(Cell::new(false));
        let sessions = turning({
            let slow = slow.clone();
            move |options| {
                let slow = slow.clone();
                async move {
                    // Only the record's own write is held.
                    slow.set(true);
                    options.on_permission.unwrap()(PermissionInfo {
                        title: "Write tool-1".to_owned(),
                        decision: "allow".to_owned(),
                        ..PermissionInfo::default()
                    });
                    slow.set(false);
                    Ok(())
                }
            }
        });
        let engine = make(ONE_STEP, &sessions, "per-step", |options| {
            let inner = options.stores.leases.clone();
            options.stores.leases = Rc::new(SlowLeases {
                inner,
                slow,
                queue: None,
            });
        });
        let state = engine.start_and_run("perm", json!({})).await;
        assert_completed(&state);
        let types = engine.types(&state.run.id).await;
        let at = |wanted| types.iter().rposition(|&found| found == wanted);
        let decided = at("agent.permission");
        assert!(decided.is_some() && decided < at("step.completed"), "{types:?}");
    });
}

fn question() -> Json {
    json!({
        "message": "",
        "fields": [{
            "kind": "choice",
            "key": "colour",
            "title": "Colour",
            "required": true,
            "options": [{ "value": "red", "label": "Red" }],
        }],
    })
}

fn invocation(signal: orrery_base::AbortSignal) -> PermissionInvocation {
    PermissionInvocation {
        session_id: "sess_1".to_owned(),
        turn_id: "turn-1".to_owned(),
        invocation_id: "call-1".to_owned(),
        signal,
        on_answer_note: None,
        on_note: None,
    }
}

#[test]
fn puts_an_agents_question_to_a_person_and_hands_back_only_an_answer_that_fits_its_form() {
    local(async {
        let got = Rc::new(RefCell::new(Vec::new()));
        let kept = got.clone();
        let sessions = turning(move |options| {
            let kept = kept.clone();
            async move {
                let ask = options.ask_elicitation.unwrap();
                for _ in 0..2 {
                    let form = from_value(question()).unwrap();
                    let asked = ask(form, invocation(orrery_base::AbortSignal::never()), Default::default());
                    let answered = asked.await;
                    kept.borrow_mut().push(answered);
                }
                Ok(())
            }
        });
        let lab = Lab::new(ONE_STEP, &sessions, "per-step");
        let done = lab.start();
        let ask = lab.human.waiting(1).await.remove(0);
        assert_eq!(ask.kind, HumanInputKind::Question);
        assert_eq!(ask.question, "fake has a question");
        assert_eq!(ask.options, []);
        assert_eq!(ask.context["elicitation"], question());
        let answer = ElicitationAnswer::Accept {
            content: [("colour".to_owned(), json!("red"))].into_iter().collect(),
        };
        lab.human.answer(&ask.request_id, &encode_elicitation_answer(&answer));
        let ask = lab.human.waiting(1).await.remove(0);
        lab.human.answer(&ask.request_id, "blue");
        assert_completed(&done.await);
        let got = got.take();
        assert_eq!(got[0].as_ref().unwrap(), &Some(answer));
        assert!(got[1].is_err());
    });
}

/// Callbacks a daemon answers, with an execution authority the test can end.
struct Daemon {
    port: Rc<LiveHumanInput>,
    authority: orrery_base::AbortController,
}

#[async_trait(?Send)]
impl LiveExecution for Daemon {
    fn port(&self) -> &Rc<LiveHumanInput> {
        &self.port
    }
    fn execution_signal(&self, _: &str) -> orrery_base::AbortSignal {
        self.authority.signal()
    }
}

#[test]
fn a_live_ask_names_the_turn_that_holds_it_and_ends_with_the_turn() {
    local(async {
        let turn = Rc::new(orrery_base::AbortController::new());
        let held = turn.clone();
        let sessions = turning(move |options| {
            let signal = held.signal();
            async move {
                let ask = options.ask_permission.unwrap();
                // The agent hears that nobody decided.
                let answer = ask(permission_request("tool-1"), Some(invocation(signal)), None).await?;
                assert_eq!(answer, None);
                Ok(())
            }
        });
        let daemon = Rc::new(Daemon {
            port: Rc::new(LiveHumanInput::new("daemon-1").unwrap()),
            authority: orrery_base::AbortController::new(),
        });
        let live = daemon.clone();
        let engine = Rc::new(make(ONE_STEP, &sessions, "per-step", |options| {
            options.live_input = Some(live);
        }));
        let run_id = engine.open("perm").await;
        let (orchestrator, driven) = (engine.orchestrator.clone(), run_id.clone());
        let done = Promise::spawn(async move { orchestrator.run(&driven).await });
        let asked = async {
            loop {
                let requested = payloads(&engine, &run_id, OrreryEventType::HumanRequested).await;
                if let Some(ask) = requested.into_iter().next() {
                    return ask;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        let identity = json!({
            "instanceId": "daemon-1",
            "sessionId": "sess_1",
            "turnId": "turn-1",
            "invocationId": "call-1",
        });
        assert_eq!(asked.await["liveDecision"], identity);
        turn.abort("the turn ended");
        assert_completed(&done.await.unwrap());
    });
}

/// A decision that needed nobody, told from the session's callback.
fn allowed(options: &OpenSessionOptions, title: &str) {
    options.on_permission.clone().unwrap()(PermissionInfo {
        title: title.to_owned(),
        decision: "allow".to_owned(),
        ..PermissionInfo::default()
    });
}

/// An agent may bring several calls at once. What was decided about them and what a person is asked about them
/// is in the log in the order of the calls, however slow the writes are.
#[test]
fn records_the_questions_of_calls_made_at_once_in_the_order_of_the_calls() {
    local(async {
        let turn = Rc::new(orrery_base::AbortController::new());
        let held = turn.clone();
        let sessions = turning(move |options| {
            let signal = held.signal();
            async move {
                let ask = options.ask_permission.clone().unwrap();
                allowed(&options, "tool-1");
                let second = ask(permission_request("tool-2"), Some(invocation(signal.clone())), None);
                let others = async {
                    allowed(&options, "tool-3");
                    ask(permission_request("tool-4"), Some(invocation(signal)), None).await
                };
                assert_eq!(try_join(second, others).await?, (None, None));
                Ok(())
            }
        });
        let daemon = Rc::new(Daemon {
            port: Rc::new(LiveHumanInput::new("daemon-1").unwrap()),
            authority: orrery_base::AbortController::new(),
        });
        let live = daemon.clone();
        let engine = Rc::new(make(ONE_STEP, &sessions, "per-step", |options| {
            options.live_input = Some(live);
            options.stores.leases = SlowLeases::queued(options.stores.leases.clone());
        }));
        let run_id = engine.open("perm").await;
        let (orchestrator, driven) = (engine.orchestrator.clone(), run_id.clone());
        let done = Promise::spawn(async move { orchestrator.run(&driven).await });
        while daemon.port.pending_count() < 2
            || payloads(&engine, &run_id, OrreryEventType::StepWaiting).await.len() < 3
        {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        turn.abort("the turn ended");
        assert_completed(&done.await.unwrap());
        let events = engine.orchestrator.stores().events.read(&run_id).await.unwrap();
        let calls = events.iter().filter_map(|event| match &event.payload {
            OrreryEventPayload::AgentPermission(decided) => Some(decided.title.clone()),
            OrreryEventPayload::HumanRequested(asked) => {
                Some(asked.context["toolCall"]["toolCallId"].as_str().unwrap().to_owned())
            }
            _ => None,
        });
        assert_eq!(calls.collect::<Vec<_>>(), ["tool-1", "tool-2", "tool-3", "tool-4"]);
    });
}

/// The next question finds that the run may not go on and stops it, and a stopped run writes nothing more. What
/// was decided before is still being written then.
#[test]
fn keeps_the_record_of_a_decision_when_the_next_question_finds_the_authority_ended() {
    local(async {
        let daemon = Rc::new(Daemon {
            port: Rc::new(LiveHumanInput::new("daemon-1").unwrap()),
            authority: orrery_base::AbortController::new(),
        });
        let held = daemon.clone();
        let sessions = turning(move |options| {
            let held = held.clone();
            async move {
                allowed(&options, "tool-1");
                held.authority.abort("revoked");
                let ask = options.ask_permission.unwrap();
                let live = invocation(orrery_base::AbortSignal::never());
                let refused = ask(permission_request("tool-2"), Some(live), None).await.unwrap_err();
                assert_eq!(refused.details().unwrap()["executionResumeRequired"], true);
                Err(refused)
            }
        });
        let engine = make(ONE_STEP, &sessions, "per-step", |options| {
            options.live_input = Some(daemon);
            options.stores.leases = SlowLeases::queued(options.stores.leases.clone());
        });
        let run_id = engine.open("perm").await;
        let stopped = engine.orchestrator.run(&run_id).await.unwrap_err();
        assert_eq!(stopped.details().unwrap()["executionResumeRequired"], true);
        let decided = payloads(&engine, &run_id, OrreryEventType::AgentPermission).await;
        assert_eq!(each(&decided, "title"), ["tool-1"]);
        assert_eq!(
            payloads(&engine, &run_id, OrreryEventType::HumanRequested).await,
            [] as [Json; 0]
        );
    });
}

const SIDE_BY_SIDE: &str = r#"
id: both
name: both
start: s
nodes:
  s: { type: start }
  all: { type: parallel, branches: { a: { workflow: perm }, b: { workflow: perm } } }
  e: { type: end }
edges: [{ from: s, to: all }, { from: all, to: e }]
"#;

/// The authority ends while a question is open. What was decided beside it, in the same run and in the one next
/// to it, is still being written then: it stays in both logs. Nothing that comes after does, and no question.
#[test]
fn keeps_the_records_of_decisions_beside_an_open_question_when_the_authority_ends() {
    local(async {
        let daemon = Rc::new(Daemon {
            port: Rc::new(LiveHumanInput::new("daemon-1").unwrap()),
            authority: orrery_base::AbortController::new(),
        });
        let (opened, beside) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(false)));
        let refused = Rc::new(Cell::new(0));
        let (held, refusals) = (daemon.clone(), refused.clone());
        let sessions = turning(move |options| {
            opened.set(opened.get() + 1);
            let (asks, held, beside, refusals) = (opened.get() == 1, held.clone(), beside.clone(), refusals.clone());
            async move {
                let ask = options.ask_permission.clone().unwrap();
                let never = orrery_base::AbortSignal::never;
                if asks {
                    let question = ask(permission_request("tool-1"), Some(invocation(never())), None);
                    let decided = async {
                        while held.port.pending_count() == 0 {
                            tokio::task::yield_now().await;
                        }
                        allowed(&options, "tool-2");
                        beside.set(true);
                        Ok(())
                    };
                    let stopped = try_join(question, decided).await.unwrap_err();
                    assert_eq!(stopped.details().unwrap()["executionResumeRequired"], true);
                } else {
                    while !beside.get() {
                        tokio::task::yield_now().await;
                    }
                    allowed(&options, "tool-3");
                    held.authority.abort("revoked");
                }
                allowed(&options, "too late");
                let stopped = ask(permission_request("tool-4"), Some(invocation(never())), None).await;
                refusals.set(refusals.get() + usize::from(stopped.is_err()));
                stopped.map(drop)
            }
        });
        let agent = json!({ "id": "fake", "command": "x", "permissions": { "default": "ask" } });
        let engine = Engine::with([workflow(SIDE_BY_SIDE), workflow(ONE_STEP)], |options| {
            options.agents = agents(json!([agent]));
            options.session_factory = sessions;
            options.live_input = Some(daemon);
            options.stores.leases = SlowLeases::queued(options.stores.leases.clone());
        });
        let run_id = engine.open("both").await;
        let stopped = engine.orchestrator.run(&run_id).await.unwrap_err();
        assert_eq!(stopped.details().unwrap()["executionResumeRequired"], true);
        assert_eq!(refused.get(), 2);
        let mut decided = Vec::new();
        for run_id in engine.orchestrator.stores().events.list_runs().await.unwrap() {
            decided.extend(each(
                &payloads(&engine, &run_id, OrreryEventType::AgentPermission).await,
                "title",
            ));
            let types = engine.types(&run_id).await;
            let ends = [
                "human.answered",
                "agent.turn.completed",
                "run.cancelled",
                "run.failed",
                "run.completed",
            ];
            assert!(!types.iter().any(|found| ends.contains(found)), "{types:?}");
        }
        decided.sort_by_key(Json::to_string);
        assert_eq!(decided, ["tool-2", "tool-3"]);
    });
}

/// An eval trial (#2471) has nobody to ask, neither the person at a live client nor the configured port.
#[test]
fn an_ask_of_an_eval_trial_goes_to_nobody() {
    local(async {
        let _on = only_features(&["evals"]);
        let answers = Rc::new(RefCell::new(Vec::new()));
        let given = answers.clone();
        let sessions = turning(move |options| {
            let given = given.clone();
            async move {
                let ask = options.ask_permission.unwrap();
                let held = orrery_base::AbortController::new();
                let live = ask(permission_request("tool-1"), Some(invocation(held.signal())), None).await?;
                let plain = ask(permission_request("tool-2"), None, None).await?;
                given.borrow_mut().extend([live, plain]);
                Ok(())
            }
        });
        let daemon = Rc::new(Daemon {
            port: Rc::new(LiveHumanInput::new("daemon-1").unwrap()),
            authority: orrery_base::AbortController::new(),
        });
        let engine = make(ONE_STEP, &sessions, "per-step", |options| {
            options.live_input = Some(daemon);
            options.human_input = Some(auto_human_input(Some("allow".to_owned())));
        });
        let options = StartRunOptions {
            eval_trial: Some(crate::eval_trials::trial()),
            ..starting("perm", json!({}))
        };
        let run_id = engine.orchestrator.start_run(options, None).await.unwrap();
        assert_completed(&engine.orchestrator.run(&run_id).await.unwrap());
        assert_eq!(answers.take(), [None, None]);
        let requested = payloads(&engine, &run_id, OrreryEventType::HumanRequested).await;
        assert_eq!(requested.len(), 2);
        assert!(requested.iter().all(|ask| ask.get("liveDecision").is_none()));
    });
}

/// The orchestrator writes Orrery's own file executor's record into the run's events (#703): each
/// authorization is appended, and awaited, before the session may start the I/O, then its outcome.
mod the_runs_record_of_orrerys_own_file_executor {
    use pretty_assertions::assert_eq;

    use super::*;

    fn operation(id: &str, access: FsAccess, display: &str) -> FsAuthorizationRecord {
        FsAuthorizationRecord {
            operation_id: id.to_owned(),
            turn_id: "turn-1".to_owned(),
            access,
            display: display.to_owned(),
            linked: false,
            io: FsIoMode::Bound,
            decision: "allow".to_owned(),
            rule: None,
        }
    }

    #[test]
    fn holds_each_authorization_and_outcome() {
        local(async {
            let sessions = turning(|options| async move {
                let record = options.record_fs_operation.unwrap();
                let mut first = operation("op-1", FsAccess::Write, "a.ts");
                first.rule = Some(PermissionRuleRecord::new(PermissionBasis::Default));
                let done = record(first).await?;
                done(FsOperationOutcome::Completed).await?;
                // A second outcome for the same authorization is not recorded.
                done(FsOperationOutcome::Failed).await?;
                // The second never gets an outcome: the daemon stopped mid-operation.
                record(FsAuthorizationRecord {
                    linked: true,
                    io: FsIoMode::Compatibility,
                    decision: "ask:allow_once".to_owned(),
                    ..operation("op-2", FsAccess::Write, "b.ts")
                })
                .await?;
                Ok(())
            });
            let engine = make(ONE_STEP, &sessions, "per-step", |_| {});
            let state = engine.start_and_run("perm", json!({})).await;
            assert_completed(&state);
            let step = &state.steps.values().find(|step| step.node_id == "work").unwrap().id;
            let authorized = payloads(&engine, &state.run.id, OrreryEventType::AgentFsAuthorized).await;
            let bound = |operation: &str| json!({ "stepRunId": step, "sessionId": "sess_1", "turnId": "turn-1", "operationId": operation });
            let with = |mut payload: Json, more: Json| {
                let more = more.as_object().unwrap().clone();
                payload.as_object_mut().unwrap().extend(more);
                payload
            };
            let first = json!({
                "access": "write",
                "display": "a.ts",
                "io": "bound",
                "decision": "allow",
                "rule": { "basis": "default" },
            });
            let second = json!({
                "access": "write",
                "display": "b.ts",
                "linked": true,
                "io": "compatibility",
                "decision": "ask:allow_once",
            });
            assert_eq!(authorized, [with(bound("op-1"), first), with(bound("op-2"), second)]);
            let completed = payloads(&engine, &state.run.id, OrreryEventType::AgentFsCompleted).await;
            assert_eq!(completed, [with(bound("op-1"), json!({ "outcome": "completed" }))]);
        });
    }

    #[test]
    fn refuses_a_file_authorization_on_a_store_that_cannot_make_it_durable_before_appending_it() {
        local(async {
            let refusal = Rc::new(RefCell::new(None));
            let unsynced = Rc::new(Cell::new(false));
            let (kept, lost) = (refusal.clone(), unsynced.clone());
            let sessions = turning(move |options| {
                let (kept, lost) = (kept.clone(), lost.clone());
                async move {
                    let record = options.record_fs_operation.unwrap();
                    // The turn record itself was made durable; then the store loses the barrier.
                    lost.set(true);
                    let refused = record(operation("op-1", FsAccess::Read, "a.ts")).await;
                    lost.set(false);
                    *kept.borrow_mut() = refused.err();
                    Ok(())
                }
            });
            let engine = make(ONE_STEP, &sessions, "per-step", |options| {
                options.stores.events = Rc::new(FailingEvents {
                    inner: options.stores.events.clone(),
                    refuse: Rc::default(),
                    unsynced,
                });
            });
            let state = engine.start_and_run("perm", json!({})).await;
            let refusal = refusal.take().unwrap();
            assert_eq!(*refusal.code(), ErrorCode::NotSupported);
            let message = "this event store cannot make a file authorization durable";
            assert_eq!(refusal.message(), message);
            let authorized = payloads(&engine, &state.run.id, OrreryEventType::AgentFsAuthorized).await;
            assert_eq!(authorized, Vec::<Json>::new());
        });
    }
}
