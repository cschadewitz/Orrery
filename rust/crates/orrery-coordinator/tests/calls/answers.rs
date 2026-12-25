//! coordinator-answers-1889.test.ts: answers through the coordinator (#1889), at the gateway, over a
//! discovery and an input list that a test moves under the action. What an answer's action stores, and
//! every refusal at the proposal and again at the call: a permission ask with its link, "always", a
//! closed turn, a moved revision, another daemon's question, a changed input.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{Json, JsonObject, json};
use orrery_coordinator::answers::COORDINATOR_PENDING_KEY;
use orrery_coordinator::gateway::{
    CoordinatorGateway, CoordinatorGatewayOptions, Due, ExecutedAnswer, ExecutedOutcome, GatewayCall,
};
use orrery_js::regexp;
use orrery_model::elicitation::{ElicitationAnswer, encode_elicitation_answer};
use orrery_model::features::OnlyFeatures;
use orrery_model::{CoordinatorVia, MutationActor};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::gate::{answered, assert_not_made, came_to, due, execute, gated, lapsed, lapses_once_asked, object, with};
use crate::support::{
    INSTANCE, actor, ask_everything, assert_includes, coordinator_on, discovery, invoke, not_supported, target, typed,
};

const EPOCH: &str = "1970-01-01T00:00:00.000Z";
const ANSWER: &str = "respond_to_approval";
const LINK: &str = "orrery://gate/req_1";

fn owner() -> MutationActor {
    actor("laptop", "cred_owner")
}

fn via() -> CoordinatorVia {
    crate::gate::via("thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB", "act_9")
}

/// An open decision of the run, with `over` on top.
fn input(over: Json) -> Json {
    let input = json!({
        "id": "req_1",
        "kind": "decision",
        "question": "Ship the rollout?",
        "options": [
            { "id": "approve", "label": "Approve and ship" },
            { "id": "hold", "label": "Hold for now" },
        ],
        "context": { "secret": "never copied" },
        "runId": "run-gate",
        "runName": "sdlc",
        "stepRunId": "s1",
        "requestedAt": EPOCH,
        "waitingMs": 5,
        "artifacts": [],
    });
    with(input, over)
}

/// A gateway whose `inputs.list` answers whatever `inputs` holds when it is asked.
struct Answers {
    gateway: CoordinatorGateway,
    inputs: Rc<RefCell<Vec<Json>>>,
    made: Rc<RefCell<Vec<(String, Json, CoordinatorVia)>>>,
    _on: OnlyFeatures,
}

fn answers() -> Answers {
    let on = coordinator_on();
    let inputs = Rc::new(RefCell::new(Vec::new()));
    let made = Rc::new(RefCell::new(Vec::new()));
    let (listed, calls) = (inputs.clone(), made.clone());
    let reads = invoke(async move |call| match call.method.as_str() {
        "operator.discover" => Ok(discovery(&["operator.discover", "operator.page", "inputs.list"])),
        "inputs.list" => {
            let inputs = listed.borrow();
            Ok(json!({ "inputs": *inputs, "waiting": inputs.len(), "asOf": EPOCH }))
        }
        method => Err(not_supported(method)),
    });
    let options = CoordinatorGatewayOptions {
        approvals: Some(Rc::new(|| Some(ask_everything()))),
        may_act: Some(Rc::new(|_, _| true)),
        execute: Some(execute(async move |call| {
            // Answers that fit each tool's contract: one that does not is unknown, never ok (#1885).
            let answer = match call.method.as_str() {
                "operator.revise" => json!({
                    "state": "resolved",
                    "operationId": "op_1",
                    "replayed": false,
                    "result": {
                        "revisionId": "rev_1",
                        "target": call.params["command"]["target"],
                        "state": "pending",
                        "attemptId": "att_1",
                        "currentRevisionId": "rev_1",
                        "expectedRevision": "cas_2",
                    },
                }),
                _ => json!({ "runId": "run-gate", "requestId": "req_1", "asOf": EPOCH }),
            };
            calls.borrow_mut().push((call.method, call.params, call.via));
            Ok(answer)
        })),
        ..CoordinatorGatewayOptions::new(reads)
    };
    Answers {
        gateway: CoordinatorGateway::new(options),
        inputs,
        made,
        _on: on,
    }
}

impl Answers {
    /// The inputs open from now on.
    fn open(&self, inputs: &[Json]) {
        *self.inputs.borrow_mut() = inputs.to_vec();
    }

    /// The gated call `args` propose, or the refusal.
    async fn propose(&self, tool: &str, args: &Json) -> GatewayCall {
        self.gateway.call(&owner(), tool, args, None, None).await
    }

    /// The arguments the action of a gated call stores.
    async fn stored(&self, tool: &str, args: &Json) -> JsonObject {
        gated(self.propose(tool, args).await).args.expect("stored arguments")
    }

    async fn execute(&self, tool: &str, args: &JsonObject, due: Due) -> ExecutedAnswer {
        self.gateway.execute(&owner(), tool, Some(args), via(), due).await
    }

    async fn refused(&self, tool: &str, args: &Json, code: &str) {
        let answer = self.propose(tool, args).await;
        assert_eq!(came_to(&answer), ("denied", Some(code)), "{answer:?}");
    }

    async fn not_made(&self, tool: &str, args: &JsonObject, code: &str) {
        assert_not_made(&self.execute(tool, args, due()).await, code);
    }

    fn nothing_made(&self) {
        assert_eq!(*self.made.borrow(), []);
    }
}

/// `{ decision: { ...a durable answer, ...over } }`.
fn durable(over: Json) -> Json {
    let decision = json!({
        "lifetime": "durable",
        "runId": "run-gate",
        "stepRunId": "s1",
        "requestId": "req_1",
        "optionId": "approve",
        "resume": false,
    });
    json!({ "decision": with(decision, over) })
}

fn live_target() -> Json {
    json!({
        "instanceId": INSTANCE,
        "sessionId": "sess_1",
        "turnId": "turn_1",
        "invocationId": "inv_1",
        "runId": "run-gate",
        "stepRunId": "s1",
        "requestId": "req_1",
    })
}

fn form() -> Json {
    json!({
        "message": "Which database?",
        "fields": [
            { "key": "db", "kind": "choice", "required": true, "options": [{ "value": "pg", "label": "Postgres" }] },
        ],
    })
}

/// A live question whose turn is as `live` says.
fn question(live: &Json, state: &str) -> Json {
    input(json!({
        "kind": "question",
        "question": "Which database?",
        "options": [],
        "context": { "elicitation": form(), "toolCall": { "title": "not shown" } },
        "live": { "target": live, "state": state },
        "agent": { "id": "builder", "hostId": "local" },
    }))
}

fn live_answer(live: &Json) -> Json {
    let accepted: ElicitationAnswer = typed(json!({ "action": "accept", "content": { "db": "pg" } }));
    json!({ "decision": { "lifetime": "live", "live": live, "optionId": encode_elicitation_answer(&accepted) } })
}

#[test]
fn stores_the_input_as_the_card_shows_it_beside_the_agents_call_and_makes_only_the_agents_call() {
    local(async {
        let at = answers();
        at.open(&[input(json!({}))]);
        let call = durable(json!({}));
        let proposed = gated(at.propose(ANSWER, &call).await);
        assert_eq!((&*proposed.tool, &*proposed.method), (ANSWER, "operator.answer"));
        let args = proposed.args.unwrap();
        assert_eq!(args["decision"], call["decision"]);
        let pending = args[COORDINATOR_PENDING_KEY].clone();
        assert_includes(
            &pending,
            json!({
                "inputId": "req_1",
                "runId": "run-gate",
                "stepRunId": "s1",
                "kind": "decision",
                "question": "Ship the rollout?",
                "options": input(json!({}))["options"],
                "attention": LINK,
                // The coordinator's suggestion, marked as its own.
                "suggested": { "by": "coordinator", "optionId": "approve", "optionLabel": "Approve and ship" },
            }),
        );
        let fingerprint = pending["fingerprint"].as_str().unwrap();
        assert!(regexp!("^sha256:[0-9a-f]{64}$").test(fingerprint), "{fingerprint}");
        // Nothing of the input's context but a question's form is copied.
        assert!(!pending.to_string().contains("never copied"), "{pending}");
        at.nothing_made();
        // The agent cannot supply the input it answers.
        let mut supplied = call.clone();
        supplied[COORDINATOR_PENDING_KEY] = pending;
        let refused = at.propose(ANSWER, &supplied).await;
        assert_eq!(came_to(&refused), ("error", Some("PROTOCOL_MESSAGE")));

        let done = at.execute(ANSWER, &args, due()).await;
        assert_eq!((done.outcome, done.made), (ExecutedOutcome::Ok, true), "{done:?}");
        // The call is the agent's exact call, with the daemon's target: never the snapshot.
        let sent = with(call, json!({ "target": target() }));
        assert_eq!(*at.made.borrow(), [("operator.answer".to_owned(), sent, via())]);
    });
}

#[test]
fn never_answers_an_input_once_the_approval_has_lapsed_before_or_inside_the_dispatch() {
    local(async {
        let at = answers();
        at.open(&[input(json!({}))]);
        let args = at.stored(ANSWER, &durable(json!({}))).await;
        // Lapsed by the time the input was read again: refused before the dispatch.
        assert_not_made(&at.execute(ANSWER, &args, lapsed()).await, "lapsed");
        // Lapsed between the gateway's last check and the handler: refused inside the dispatch.
        assert_not_made(&at.execute(ANSWER, &args, lapses_once_asked()).await, "lapsed");
        at.nothing_made();
    });
}

#[test]
fn refuses_a_permission_ask_with_a_link_to_its_card_at_the_proposal_and_again_at_the_call() {
    local(async {
        let at = answers();
        at.open(&[input(json!({
            "kind": "permission",
            "question": "Run rm?",
            "options": [{ "id": "allow", "label": "Allow" }],
        }))]);
        let refused = answered(at.propose(ANSWER, &durable(json!({ "optionId": "allow" }))).await);
        assert_eq!(
            (refused.outcome.as_str(), refused.code.as_deref()),
            ("denied", Some("AUTH_FORBIDDEN"))
        );
        assert_eq!(refused.refs, [LINK]);
        let message = refused.message.unwrap();
        assert!(message.contains(LINK), "{message}");

        // Proposed while the record said decision; a permission ask by the time the call is due.
        at.open(&[input(json!({}))]);
        let args = at.stored(ANSWER, &durable(json!({}))).await;
        at.open(&[input(json!({ "kind": "permission" }))]);
        let answer = at.execute(ANSWER, &args, due()).await;
        assert_not_made(&answer, "AUTH_FORBIDDEN");
        assert_eq!(answer.refs, [LINK]);
        at.nothing_made();
    });
}

#[test]
fn never_gives_an_always_or_remembered_answer() {
    local(async {
        let at = answers();
        at.open(&[input(json!({
            "options": [
                { "id": "allow_always", "label": "Allow" },
                { "id": "yes", "label": "Always allow" },
                { "id": "session", "label": "Allow for this session" },
                { "id": "approve", "label": "Approve" },
            ],
        }))]);
        for option in ["allow_always", "yes", "session"] {
            let args = durable(json!({ "optionId": option }));
            at.refused(ANSWER, &args, "ALWAYS_REFUSED").await;
        }
        // An `always` field is refused by name, before the schema would only call it unknown.
        let always = durable(json!({ "always": { "decision": "allow", "previewRef": "x" } }));
        at.refused(ANSWER, &always, "ALWAYS_REFUSED").await;
        // And at the call, should one ever be stored.
        let mut args = at.stored(ANSWER, &durable(json!({}))).await;
        args["decision"]["always"] = json!({});
        at.not_made(ANSWER, &args, "ALWAYS_REFUSED").await;
        at.nothing_made();
    });
}

#[test]
fn answers_a_live_question_only_while_its_turn_is_open_a_closed_turn_is_never_answered_late() {
    local(async {
        let at = answers();
        let live = live_target();
        at.open(&[question(&live, "pending")]);
        let args = at.stored(ANSWER, &live_answer(&live)).await;
        let pending = &args[COORDINATOR_PENDING_KEY];
        assert_includes(
            pending,
            json!({
                "kind": "question",
                "form": form(),
                "live": live,
                "agent": { "id": "builder", "hostId": "local" },
            }),
        );
        assert!(!pending.to_string().contains("not shown"), "{pending}");

        // The turn ended: the callback expired, then the input left the list.
        at.open(&[question(&live, "expired")]);
        at.not_made(ANSWER, &args, "INPUT_CLOSED").await;
        at.open(&[]);
        at.not_made(ANSWER, &args, "INPUT_CLOSED").await;
        // Asked again in a new turn: the old approval does not reach the new question.
        let again = with(live.clone(), json!({ "turnId": "turn_2", "invocationId": "inv_2" }));
        at.open(&[question(&again, "pending")]);
        at.not_made(ANSWER, &args, "INPUT_CHANGED").await;
        // Closed already at the proposal: not proposed.
        at.open(&[question(&live, "expired")]);
        at.refused(ANSWER, &live_answer(&live), "INPUT_CLOSED").await;
        at.nothing_made();
    });
}

#[test]
fn answers_a_live_question_only_on_the_daemon_that_owns_its_turn() {
    local(async {
        let at = answers();
        let live = live_target();
        let elsewhere = with(
            live.clone(),
            json!({ "instanceId": "11111111-2222-4333-8444-555555555555" }),
        );
        at.open(&[question(&elsewhere, "pending")]);
        at.refused(ANSWER, &live_answer(&elsewhere), "INPUT_NOT_OWNED").await;
        at.open(&[question(&live, "owner-unavailable")]);
        at.refused(ANSWER, &live_answer(&live), "INPUT_NOT_OWNED").await;
        // Owned here at the proposal, not by the time the call is due.
        at.open(&[question(&live, "pending")]);
        let args = at.stored(ANSWER, &live_answer(&live)).await;
        at.open(&[question(&live, "owner-unavailable")]);
        at.not_made(ANSWER, &args, "INPUT_NOT_OWNED").await;
        at.nothing_made();
    });
}

#[test]
fn binds_a_revision_to_its_token_a_moved_revision_is_refused_at_the_proposal_and_at_the_call() {
    local(async {
        const REVISE: &str = "revise_input";
        let at = answers();
        let of = |expected: &str| {
            json!({
                "runId": "run-gate",
                "stepRunId": "s1",
                "requestId": "req_1",
                "destinationId": "dst_1",
                "expectedRevision": expected,
            })
        };
        let boundary = |expected: &str| {
            json!({
                "target": of(expected),
                "capability": {
                    "actionId": "changes",
                    "destinationNodeId": "build",
                    "composition": "replace-revision-slot",
                    "payload": { "kind": "text", "maxBytes": 8192 },
                },
                "destinationDescription": "build",
            })
        };
        let revise = json!({
            "command": {
                "target": of("cas_1"),
                "payload": { "kind": "text", "text": "use the v2 API" },
                "actionId": "changes",
            },
        });
        at.open(&[input(json!({ "revision": boundary("cas_2") }))]);
        at.refused(REVISE, &revise, "INPUT_CHANGED").await;

        at.open(&[input(json!({ "revision": boundary("cas_1") }))]);
        let proposed = gated(at.propose(REVISE, &revise).await);
        assert_eq!(proposed.method, "operator.revise");
        let args = proposed.args.unwrap();
        assert_includes(
            &args[COORDINATOR_PENDING_KEY],
            json!({
                "revision": boundary("cas_1"),
                "suggested": { "by": "coordinator", "revisionActionId": "changes" },
            }),
        );
        // The revision option is not answered as a plain option.
        let plain = durable(json!({ "optionId": "changes" }));
        at.refused(ANSWER, &plain, "REVISION_REQUIRED").await;

        at.open(&[input(json!({ "revision": boundary("cas_2") }))]);
        at.not_made(REVISE, &args, "INPUT_CHANGED").await;
        at.nothing_made();
        at.open(&[input(json!({ "revision": boundary("cas_1") }))]);
        let done = at.execute(REVISE, &args, due()).await;
        assert_eq!((done.outcome, done.made), (ExecutedOutcome::Ok, true), "{done:?}");
        let made = at.made.borrow();
        assert_eq!(made.len(), 1);
        assert_eq!(made[0].1.get(COORDINATOR_PENDING_KEY), None);
    });
}

#[test]
fn refuses_a_changed_or_re_asked_input_an_option_it_does_not_offer_and_a_snapshot_that_is_not_the_inputs() {
    local(async {
        let at = answers();
        at.open(&[input(json!({}))]);
        at.refused(ANSWER, &durable(json!({ "optionId": "ship-it" })), "NOT_AN_OPTION")
            .await;
        let args = at.stored(ANSWER, &durable(json!({}))).await;

        // Other options under the same id: changed.
        let relabelled = json!({ "options": [{ "id": "approve", "label": "Approve and delete prod" }] });
        at.open(&[input(relabelled)]);
        at.not_made(ANSWER, &args, "INPUT_CHANGED").await;
        // Asked again by another step attempt.
        at.open(&[input(json!({ "stepRunId": "s2" }))]);
        at.not_made(ANSWER, &args, "INPUT_CHANGED").await;
        // A snapshot edited after the proposal is not the input that was checked.
        at.open(&[input(json!({}))]);
        let mut edited = args.clone();
        edited[COORDINATOR_PENDING_KEY]["question"] = json!("Something else?");
        at.not_made(ANSWER, &edited, "INPUT_CHANGED").await;
        // No snapshot at all: an answer is never made blind.
        let bare = object(durable(json!({})));
        at.not_made(ANSWER, &bare, "NOT_EXECUTABLE").await;
        // An input list that does not answer fails closed.
        at.open(&[json!({ "id": "req_1" })]);
        at.not_made(ANSWER, &args, "INPUT_UNREADABLE").await;
        at.nothing_made();
    });
}
