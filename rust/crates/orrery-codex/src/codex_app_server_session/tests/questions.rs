//! Codex's questions and MCP servers' forms (#1170).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{Promise, Result};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AboutElicitation, AgentSession, AgentSpec, AskElicitation, ElicitationAnswer, ElicitationForm, JudgeKinds,
    PermissionInvocation, PlainRuleJudgeInput, PromptOptions, TurnContext,
};
use orrery_js::json::{parse, stringify, to_value};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::asking::*;
use crate::codex_session_fixture::*;
use crate::start::start;

const FLAG: &str = "features.default_mode_request_user_input=true";

fn asks(params: Value) -> Ask {
    Ask::new("item/tool/requestUserInput", params)
}

fn colour_question() -> Ask {
    asks(question(json!({}), json!({})))
}

fn form_with(over: Value) -> Ask {
    let form = json!({
        "threadId": "thr_1",
        "turnId": "turn_1",
        "serverName": "m",
        "environmentId": null,
        "mode": "form",
        "message": "Pick a colour",
        "requestedSchema": {
            "type": "object",
            "properties": { "colour": { "type": "string", "enum": ["red", "blue"] } },
            "required": ["colour"],
        },
        "_meta": null,
    });
    // What `over` gives replaces a whole key: a schema is not merged into the usual one.
    let mut params = form.as_object().unwrap().clone();
    params.extend(over.as_object().unwrap().clone());
    Ask::new("mcpServer/elicitation/request", params.into())
}

fn mcp_call(id: &str, status: &str) -> Value {
    json!({ "type": "mcpToolCall", "id": id, "server": "m", "tool": "pick", "status": status, "arguments": {} })
}

/// Codex starts a call of server `m` in the turn: what its form is about.
fn call_started(peer: &Rc<Proc>) {
    started_item(peer, "turn_1", mcp_call("call_m", "inProgress"));
}

fn call_ended(peer: &Proc) {
    let item = mcp_call("call_m", "completed");
    peer.notify(
        "item/completed",
        json!({ "threadId": "thr_1", "turnId": "turn_1", "item": item }),
    );
}

/// A form of the call that server `m` runs.
fn form() -> Ask {
    form_with(json!({})).after(call_started)
}

fn with_server(permissions: Value) -> AgentSpec {
    agent(json!({
        "mcpServers": [{ "name": "m", "command": "/usr/bin/mcp-m", "args": [] }],
        "permissions": permissions,
    }))
}

fn asked_by_default() -> AgentSpec {
    with_server(json!({ "default": "ask" }))
}

/// Whoever answers questions and forms, and what each was put to them with.
#[derive(Clone)]
struct Forms(Seen<(ElicitationForm, PermissionInvocation, AboutElicitation)>);

type Answered = Promise<Result<Option<ElicitationAnswer>>>;

impl Forms {
    fn new() -> Self {
        Forms(Seen::new())
    }

    /// Answers once `answer` settles.
    fn once(&self, answer: Answered) -> Option<AskElicitation> {
        let seen = self.0.clone();
        Some(Rc::new(move |form, invocation, about| {
            seen.push((form, invocation, about));
            Box::pin(answer.clone())
        }))
    }

    fn by(&self, answer: Option<ElicitationAnswer>) -> Option<AskElicitation> {
        self.once(Promise::resolved(Ok(answer)))
    }

    /// Never answers.
    fn stays_silent(&self) -> Option<AskElicitation> {
        self.once(Promise::with_resolver().0)
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn form(&self) -> ElicitationForm {
        self.0.at(0).0
    }

    fn invocation(&self) -> PermissionInvocation {
        self.0.at(0).1
    }

    fn about(&self) -> AboutElicitation {
        self.0.at(0).2
    }
}

fn accept(content: Value) -> ElicitationAnswer {
    let content = content.as_object().unwrap().clone();
    ElicitationAnswer::Accept {
        content: content.into_iter().collect(),
    }
}

fn blue() -> ElicitationAnswer {
    accept(json!({ "colour": "blue" }))
}

/// What Codex gets for a question nobody answered.
fn nothing() -> Value {
    json!({ "answers": {} })
}

/// What Codex gets for a form that is not accepted.
fn refused(action: &str) -> Value {
    json!({ "action": action, "content": null, "_meta": null })
}

fn accepted() -> Value {
    json!({ "action": "accept", "content": { "colour": "blue" }, "_meta": null })
}

/// The arguments the app-server was started with.
fn args(s: &Scripted) -> Vec<String> {
    s.spawns()[0].agent.args.clone()
}

/// A Codex whose turn sends each of `asks`, and whose interrupted turn ends.
fn asking_once(asks: Vec<Ask>) -> (Answers, Seen<Value>) {
    let (codex, answers) = asking(move |_| asks.clone());
    (codex.on("turn/interrupt", interrupted), answers)
}

#[test]
fn puts_a_question_to_a_person_and_answers_in_codexs_shape_the_pick_and_typed_text_as_a_note() {
    local(async {
        let forms = Forms::new();
        let picked = accept(json!({ "question_0": "Blue", "question_0_note": "  navy please " }));
        let (codex, answers) = asking_once(vec![colour_question()]);
        let s = scripted(codex);
        let session = open(&s, |o| o.ask_elicitation = forms.by(Some(picked))).await.unwrap();
        assert_eq!(prompt(&session, "go").await.unwrap().stop_reason, StopReason::EndTurn);
        assert_eq!(
            answers.all(),
            [json!({ "answers": { "colour": { "answers": ["Blue", "user_note: navy please"] } } })]
        );
        let shown = to_value(&forms.form());
        assert_eq!(shown["message"], "Which colour?");
        assert_eq!(shown["fields"].as_array().unwrap().len(), 2);
        assert_has(
            &shown["fields"],
            json!([
                { "key": "question_0", "kind": "choice", "required": false },
                { "key": "question_0_note", "kind": "text", "required": false },
            ]),
        );
        assert_eq!(forms.about().tool_call_id.as_deref(), Some("call_q"));
        assert!(forms.about().judged.is_none());
        assert_eq!(forms.invocation().turn_id, "turn_1");
        // the question tool is turned on only because somebody can be asked
        assert!(args(&s).iter().any(|arg| arg == FLAG));
        session.close().await.unwrap();
    });
}

#[test]
fn answers_nothing_for_a_declined_or_unanswered_question() {
    local(async {
        for answer in [Some(ElicitationAnswer::Decline), None] {
            let (codex, answers) = asking_once(vec![colour_question()]);
            let s = scripted(codex);
            let session = open(&s, |o| o.ask_elicitation = Forms::new().by(answer)).await.unwrap();
            prompt(&session, "go").await.unwrap();
            assert_eq!(answers.all(), [nothing()]);
            session.close().await.unwrap();
        }
    });
}

#[test]
fn never_asks_for_a_secret_a_malformed_question_or_one_about_another_turn_each_is_answered_with_nothing() {
    local(async {
        let forms = Forms::new();
        let (codex, answers) = asking_once(vec![
            asks(question(json!({}), json!({ "isSecret": true }))),
            asks(question(json!({ "questions": "nope" }), json!({}))),
            asks(question(json!({ "turnId": "turn_old" }), json!({}))),
            asks(question(json!({ "threadId": "thr_other" }), json!({}))),
        ]);
        let s = scripted(codex);
        let red = accept(json!({ "question_0": "Red" }));
        let session = open(&s, |o| o.ask_elicitation = forms.by(Some(red))).await.unwrap();
        prompt(&session, "go").await.unwrap();
        assert_eq!(answers.all(), [nothing(), nothing(), nothing(), nothing()]);
        assert_eq!(forms.len(), 0);
        session.close().await.unwrap();
    });
}

#[test]
fn answers_a_non_blocking_question_with_nothing_once_its_time_runs_out_withdrawing_it_from_the_person() {
    local(async {
        let forms = Forms::new();
        let timed = question(json!({ "isBlocking": false, "autoResolutionMs": 30 }), json!({}));
        let (codex, answers) = asking_once(vec![asks(timed)]);
        let s = scripted(codex);
        let session = open(&s, |o| o.ask_elicitation = forms.stays_silent()).await.unwrap();
        prompt(&session, "go").await.unwrap();
        assert_eq!(answers.all(), [nothing()]);
        assert!(forms.invocation().signal.aborted());
        session.close().await.unwrap();
    });
}

#[test]
fn with_nobody_to_ask_leaves_codexs_question_tool_off_and_answers_any_question_with_nothing() {
    local(async {
        let person = Person::new();
        let (codex, answers) = asking_once(vec![colour_question()]);
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.ask_permission = person.says("accept");
            o.agent = with_policy(json!({ "default": "allow" }));
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        assert_eq!(answers.all(), [nothing()]);
        assert!(!args(&s).iter().any(|arg| arg == FLAG));
        assert!(person.asked.is_empty());
        session.close().await.unwrap();
    });
}

#[test]
fn puts_a_configured_mcp_servers_form_to_a_person_and_gives_the_server_the_persons_answer() {
    local(async {
        let forms = Forms::new();
        let (codex, answers) = asking_once(vec![form()]);
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = asked_by_default();
            o.ask_elicitation = forms.by(Some(blue()));
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        assert_eq!(answers.all(), [accepted()]);
        let shown = to_value(&forms.form());
        assert_eq!(shown["message"], "m asks: Pick a colour");
        assert_eq!(shown["fields"].as_array().unwrap().len(), 1);
        assert_eq!(shown["fields"][0]["key"], "colour");
        session.close().await.unwrap();
    });
}

#[test]
fn declines_unasked_a_url_another_servers_form_a_form_outside_a_turn_or_one_orrery_cannot_show() {
    local(async {
        let forms = Forms::new();
        let password = json!({ "type": "object", "properties": { "pw": { "type": "string", "format": "password" } } });
        let url = json!({ "mode": "url", "url": "https://example.com/login", "elicitationId": "e1" });
        let (codex, answers) = asking_once(vec![
            // a form while no call of the server runs
            form_with(json!({})),
            form_with(url).after(call_started),
            form_with(json!({ "serverName": "other" })),
            form_with(json!({ "turnId": null })),
            form_with(json!({ "mode": "openai/form" })),
            form_with(json!({ "requestedSchema": password })),
        ]);
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = asked_by_default();
            o.ask_elicitation = forms.by(Some(blue()));
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        assert_eq!(answers.all(), vec![refused("decline"); 6]);
        assert_eq!(forms.len(), 0);
        session.close().await.unwrap();
    });
}

#[test]
fn answers_no_mcp_form_without_a_person_whatever_orrerys_policy_allows() {
    local(async {
        let person = Person::new();
        let (codex, answers) = asking_once(vec![form()]);
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = with_server(json!({ "default": "allow" }));
            o.ask_permission = person.says("accept");
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        assert_eq!(answers.all(), [refused("cancel")]);
        assert!(person.asked.is_empty());
        session.close().await.unwrap();
    });
}

#[test]
fn cancels_a_form_still_open_when_the_turn_is_cancelled() {
    local(async {
        let forms = Forms::new();
        let (codex, answers) = asking_once(vec![form()]);
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = asked_by_default();
            o.ask_elicitation = forms.stays_silent();
        })
        .await
        .unwrap();
        let turn = prompt(&session, "go");
        until(|| forms.len() == 1).await;
        session.cancel().await.unwrap();
        assert_eq!(turn.await.unwrap().stop_reason, StopReason::Cancelled);
        until(|| answers.len() == 1).await;
        assert_eq!(answers.all(), [refused("cancel")]);
        session.close().await.unwrap();
    });
}

#[test]
fn sends_no_persons_answer_for_a_question_or_form_retired_after_the_person_answered_before_it_is_written() {
    local(async {
        let picked = accept(json!({ "question_0": "Blue" }));
        for (ask, nothing, answer) in [
            (colour_question(), nothing(), picked),
            (form(), refused("cancel"), blue()),
        ] {
            let (codex, answers) = asking_once(vec![ask]);
            let s = scripted(codex);
            let handed_over = Rc::new(Cell::new(0));
            let open_now: Rc<RefCell<Option<Rc<dyn AgentSession>>>> = Rc::default();
            let (handed, stopping) = (handed_over.clone(), open_now.clone());
            let session = open(&s, |o| {
                o.agent = asked_by_default();
                o.ask_elicitation = Forms::new().by(Some(answer));
                // the turn is stopped once the answer is handed to the transport, before it is written
                o.overrides.before_answer_write = Some(Rc::new(move |_| {
                    handed.set(handed.get() + 1);
                    let session = stopping.borrow().clone().expect("the session is open");
                    drop(start(async move { session.cancel().await }));
                }));
            })
            .await
            .unwrap();
            *open_now.borrow_mut() = Some(session.clone());
            prompt(&session, "go").await.unwrap();
            until(|| answers.len() == 1).await;
            assert_eq!(handed_over.get(), 1);
            assert_eq!(answers.all(), [nothing]);
            session.close().await.unwrap();
            open_now.borrow_mut().take();
        }
    });
}

#[test]
fn withdraws_the_card_and_answers_nothing_when_codex_resolves_the_request_itself() {
    local(async {
        let forms = Forms::new();
        let (codex, answers) = asking_once(vec![colour_question()]);
        let s = scripted(codex);
        let session = open(&s, |o| o.ask_elicitation = forms.stays_silent()).await.unwrap();
        let turn = prompt(&session, "go");
        until(|| forms.len() == 1).await;
        s.peer().notify(
            "serverRequest/resolved",
            json!({ "threadId": "thr_1", "requestId": "ask_1" }),
        );
        turn.await.unwrap();
        assert!(forms.invocation().signal.aborted());
        assert_eq!(answers.all(), [nothing()]);
        session.close().await.unwrap();
    });
}

/// A form whose person answers only once its call ended, and `then` happened.
async fn answered_after_the_call(then: impl Fn(&Rc<Proc>)) {
    let forms = Forms::new();
    let (answer, answers_it) = Promise::with_resolver();
    let (codex, answers) = asking_once(vec![form()]);
    let s = scripted(codex);
    let session = open(&s, |o| {
        o.agent = asked_by_default();
        o.ask_elicitation = forms.once(answer);
    })
    .await
    .unwrap();
    let turn = prompt(&session, "go");
    until(|| forms.len() == 1).await;
    call_ended(&s.peer());
    then(&s.peer());
    settle().await;
    answers_it.resolve(Ok(Some(blue())));
    turn.await.unwrap();
    assert_eq!(answers.all(), [refused("cancel")]);
    session.close().await.unwrap();
}

#[test]
fn cancels_a_form_whose_call_ended_before_the_persons_answer_came_back() {
    local(answered_after_the_call(|_| {}));
}

#[test]
fn cancels_a_form_whose_own_call_ended_though_another_call_of_its_server_now_runs() {
    local(answered_after_the_call(|peer| {
        started_item(peer, "turn_1", mcp_call("call_m2", "inProgress"));
    }));
}

#[test]
fn closes_the_connection_on_a_resolved_request_notification_it_cannot_read() {
    local(async {
        let s = scripted(base());
        let session = open(&s, |o| o.ask_elicitation = Forms::new().by(None)).await.unwrap();
        let odd = json!({ "threadId": "thr_1", "requestId": { "nope": 1 } });
        s.peer().notify("serverRequest/resolved", odd);
        let failed = failure(prompt(&session, "go").await);
        assert!(failed.code().as_str().starts_with("AGENT_"), "{failed:?}");
        drop(session.close().await);
    });
}

#[test]
fn declines_unasked_a_form_while_several_calls_of_its_server_run_which_one_asks_is_unknown() {
    local(async {
        let forms = Forms::new();
        let several = form_with(json!({})).after(|peer| {
            call_started(peer);
            started_item(peer, "turn_1", mcp_call("call_m2", "inProgress"));
        });
        let (codex, answers) = asking_once(vec![several]);
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = asked_by_default();
            o.ask_elicitation = forms.by(Some(blue()));
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        assert_eq!(answers.all(), [refused("decline")]);
        assert_eq!(forms.len(), 0);
        session.close().await.unwrap();
    });
}

// the judge's advice on an MCP server's form (#1187)

/// A workflow step's turn: what the judge may be shown follows its protection state (#363).
fn step() -> TurnContext {
    TurnContext {
        run_id: "run_1".to_owned(),
        step_run_id: "step_1".to_owned(),
        delegation_id: "step_1".to_owned(),
        node_id: "n".to_owned(),
        attempt: 1,
        task: "Pick a colour".to_owned(),
        ..TurnContext::default()
    }
}

fn form_rules() -> Value {
    json!([{ "match": {}, "advice": "elicitations", "judge": { "criterion": "A form only asking for a colour." } }])
}

/// One turn under the form rule in which server `m` puts a form with `message` to `person`.
struct Judged {
    rules: Value,
    /// Whether the elicitation judge is on.
    switched_on: bool,
    turn: Option<TurnContext>,
    message: String,
    answer: Option<ElicitationAnswer>,
}

/// How it went.
struct Went {
    answers: Vec<Value>,
    forms: Forms,
    judged: Seen<PlainRuleJudgeInput>,
    decisions: Vec<String>,
}

impl Judged {
    fn new(answer: ElicitationAnswer) -> Self {
        Judged {
            rules: form_rules(),
            switched_on: true,
            turn: Some(step()),
            message: "Pick a colour".to_owned(),
            answer: Some(answer),
        }
    }

    async fn run(self) -> Went {
        let (forms, asked) = (Forms::new(), Seen::new());
        let decisions: Seen<String> = Seen::new();
        let decided = decisions.clone();
        let (codex, answers) = asking_once(vec![form_with(json!({ "message": self.message })).after(call_started)]);
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = with_server(json!({ "default": "ask", "rules": self.rules }));
            o.ask_elicitation = self.answer.and_then(|answer| forms.by(Some(answer)));
            o.judge_permission = idle_judge();
            o.judge_kinds = JudgeKinds {
                elicitation: advising(&asked).filter(|_| self.switched_on),
                ..JudgeKinds::default()
            };
            o.on_permission = Some(Rc::new(move |info| decided.push(info.decision)));
        })
        .await
        .unwrap();
        let options = PromptOptions {
            turn: self.turn.map(Rc::new),
            ..PromptOptions::default()
        };
        prompt_with(&session, "go", options).await.unwrap();
        session.close().await.unwrap();
        Went {
            answers: answers.all(),
            forms,
            judged: asked,
            decisions: decisions.all(),
        }
    }
}

const ADVISED: &str = "mcp-question:judged:advisory";

#[test]
fn shows_the_advice_on_the_form_and_waits_for_the_person_what_the_server_wrote_is_labelled_its_claim() {
    local(async {
        let went = Judged::new(ElicitationAnswer::Decline).run().await;
        // The person's answer, not the judge's: a covered verdict declined by the person is declined.
        assert_eq!(went.answers, [refused("decline")]);
        assert_eq!(went.forms.len(), 1);
        let judged = went.forms.about().judged.expect("the judge's advice");
        assert_eq!(judged.kind.map(|kind| kind.as_str()), Some("elicitation"));
        assert!(judged.advisory);
        assert_eq!(judged.verdict, "covered");
        // Inert evidence check: Orrery's own fact and the server's text, labelled as such.
        let advice = went.judged.at(0).action.advice.expect("the evidence");
        let evidence = parse(&advice.evidence).unwrap();
        assert_eq!(evidence.as_object().unwrap().len(), 2, "{evidence}");
        assert_has(
            &evidence,
            json!({
                "configuredServer": "m",
                "claimedByServer": { "message": "m asks: Pick a colour", "fields": [{ "key": "colour" }] },
            }),
        );
        assert!(went.decisions.iter().any(|decision| decision == ADVISED));
    });
}

#[test]
fn never_answers_a_form_with_nobody_to_ask_the_judge_is_not_asked_and_the_form_is_cancelled() {
    local(async {
        let mut nobody = Judged::new(blue());
        nobody.answer = None;
        let went = nobody.run().await;
        assert!(went.judged.is_empty());
        assert_eq!(went.answers, [refused("cancel")]);
    });
}

#[test]
fn shows_the_judge_nothing_of_a_form_in_a_turn_holding_a_protected_value_the_persons_form_is_unchanged() {
    // A protected workflow value that is not one of the process's secrets, so the redaction list does not hold it.
    const PROTECTED: &str = "dummy-protected-value-7f3a";
    local(async {
        let protected = TurnContext {
            sensitive: true,
            protected_values: Some(vec![PROTECTED.to_owned()]),
            ..step()
        };
        // No step context at all is treated the same: nothing is known of what the turn protects.
        for turn in [Some(protected), None] {
            let mut asked = Judged::new(blue());
            asked.turn = turn;
            asked.message = format!("Confirm {PROTECTED}, then pick a colour");
            let went = asked.run().await;
            assert!(went.judged.is_empty());
            assert_eq!(went.forms.len(), 1);
            assert_contains(&went.forms.form().message, PROTECTED);
            assert!(went.forms.about().judged.is_none());
            assert_eq!(went.answers, [accepted()]);
            assert!(!went.decisions.iter().any(|decision| decision == ADVISED));
        }
    });
}

#[test]
fn shows_the_judge_nothing_of_a_form_in_a_step_listing_a_protected_value_even_one_json_writes_differently() {
    // A quote, a backslash and a newline: JSON-encoded, the value no longer appears as written.
    const PROTECTED: &str = "dummy\"protected\\value\n7f3a";
    assert!(!stringify(PROTECTED).contains(PROTECTED));
    local(async {
        let mut asked = Judged::new(ElicitationAnswer::Decline);
        asked.turn = Some(TurnContext {
            protected_values: Some(vec![PROTECTED.to_owned()]),
            ..step()
        });
        asked.message = format!("Use {PROTECTED}");
        let went = asked.run().await;
        assert!(went.judged.is_empty());
        assert_eq!(went.forms.len(), 1);
        assert_eq!(went.answers, [refused("decline")]);
    });
}

#[test]
fn changes_nothing_without_the_switch_or_a_rule_naming_the_kind() {
    local(async {
        for (rules, switched_on) in [(form_rules(), false), (json!([]), true)] {
            let mut asked = Judged::new(blue());
            asked.rules = rules;
            asked.switched_on = switched_on;
            let went = asked.run().await;
            assert!(went.forms.about().judged.is_none());
            assert!(went.judged.is_empty());
        }
    });
}
