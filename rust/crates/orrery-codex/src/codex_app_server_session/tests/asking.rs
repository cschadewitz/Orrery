//! What the tests of Codex's asks share: the asks as Codex sends them, a Codex whose turns ask, and
//! the person and the judge who answer.

use std::cell::Cell;
use std::rc::Rc;

use orrery_contracts::agents::{
    AgentSpec, AskPermission, JudgePermission, PermissionInvocation, PlainRuleJudgeInput, PlainRuleJudgeOutcome,
    PlainRuleOutcome, PlainRuleReasonCode, PlainRuleVerdict,
};
use orrery_js::json::to_value;
use orrery_model::permission::JudgedDecision;
use serde_json::{Value, json};

use crate::codex_session_fixture::*;

pub const COMMAND_ASK: &str = "item/commandExecution/requestApproval";
pub const FILE_ASK: &str = "item/fileChange/requestApproval";
pub const PERMISSIONS_ASK: &str = "item/permissions/requestApproval";

/// Codex asks to run a command.
pub fn command(over: Value) -> Value {
    let cwd = cwd();
    merged(
        json!({
            "kind": "command",
            "threadId": "thr_1",
            "turnId": "turn_1",
            "itemId": "call_1",
            "startedAtMs": 1,
            "environmentId": "local",
            "command": "/bin/bash -lc 'cat src/a.ts'",
            "cwd": cwd,
            "reason": "to read the file",
            "commandActions": [
                { "type": "read", "command": "cat src/a.ts", "name": "a.ts", "path": format!("{cwd}/src/a.ts") },
            ],
            "proposedExecpolicyAmendment": ["cat"],
            "proposedNetworkPolicyAmendments": [{ "host": "example.com", "action": "allow" }],
        }),
        over,
    )
}

/// Codex asks to apply the patch of an item it started.
pub fn file_change(over: Value) -> Value {
    merged(
        json!({
            "threadId": "thr_1",
            "turnId": "turn_1",
            "itemId": "patch_1",
            "startedAtMs": 1,
            "reason": null,
            "grantRoot": null,
        }),
        over,
    )
}

/// Codex asks for more permissions for the rest of the turn.
pub fn permissions(over: Value) -> Value {
    merged(
        json!({
            "threadId": "thr_1",
            "turnId": "turn_1",
            "itemId": "perm_1",
            "environmentId": null,
            "startedAtMs": 1,
            "cwd": cwd(),
            "reason": "needs the network",
            "permissions": { "network": { "enabled": true }, "fileSystem": null },
        }),
        over,
    )
}

/// The patch the file ask is about, changing `path`.
pub fn patch_item(path: &str) -> Value {
    let change = json!({ "path": path, "kind": { "type": "update", "move_path": null }, "diff": "@@" });
    patch_of(json!([change]))
}

pub fn patch_of(changes: Value) -> Value {
    json!({ "type": "fileChange", "id": "patch_1", "changes": changes, "status": "inProgress" })
}

/// Says that Codex started `item` in `turn_id`.
pub fn started_item(peer: &Proc, turn_id: &str, item: Value) {
    peer.notify(
        "item/started",
        json!({ "threadId": "thr_1", "turnId": turn_id, "item": item }),
    );
}

/// Something Codex asks in a turn.
#[derive(Clone)]
pub struct Ask {
    method: &'static str,
    params: Value,
    before: Option<Rc<dyn Fn(&Rc<Proc>)>>,
}

impl Ask {
    pub fn new(method: &'static str, params: Value) -> Ask {
        Ask {
            method,
            params,
            before: None,
        }
    }

    /// Codex does this just before it asks.
    pub fn after(mut self, before: impl Fn(&Rc<Proc>) + 'static) -> Ask {
        self.before = Some(Rc::new(before));
        self
    }

    /// Codex starts `item` in `turn_id` just before it asks.
    pub fn about(self, turn_id: &'static str, item: Value) -> Ask {
        self.after(move |peer| started_item(peer, turn_id, item.clone()))
    }
}

/// A Codex whose each turn sends `asks(n)`, counting turns from 1, one by one, waiting for each
/// answer, and then completes; and the answers it got.
pub fn asking(asks: impl Fn(usize) -> Vec<Ask> + 'static) -> (Answers, Seen<Value>) {
    let answers = Seen::new();
    let (got, turns, next) = (answers.clone(), Cell::new(0), Rc::new(Cell::new(0)));
    let codex = scripting(move |peer, _| {
        turns.set(turns.get() + 1);
        let (asks, got, next) = (asks(turns.get()), got.clone(), next.clone());
        async move {
            for ask in asks {
                next.set(next.get() + 1);
                if let Some(before) = &ask.before {
                    before(&peer);
                }
                got.push(peer.ask(format!("ask_{}", next.get()), ask.method, ask.params).await);
            }
        }
    });
    (codex, answers)
}

/// The agent with this permission policy.
pub fn with_policy(permissions: Value) -> AgentSpec {
    agent(json!({ "permissions": permissions }))
}

/// A person who answers asks: what each showed them, and the judge's view it came with.
#[derive(Clone)]
pub struct Person {
    pub asked: Seen<Value>,
    pub advised: Seen<Option<JudgedDecision>>,
}

impl Person {
    pub fn new() -> Person {
        Person {
            asked: Seen::new(),
            advised: Seen::new(),
        }
    }

    /// Always gives this answer.
    pub fn says(&self, answer: &'static str) -> Option<AskPermission> {
        self.decides(move |_, _| Some(answer))
    }

    /// Answers the `n`th ask, counting from 1.
    pub fn decides(
        &self,
        answer: impl Fn(usize, Option<PermissionInvocation>) -> Option<&'static str> + 'static,
    ) -> Option<AskPermission> {
        let person = self.clone();
        Some(Rc::new(move |request, invocation, judged| {
            person.asked.push(to_value(&request));
            person.advised.push(judged);
            let answer = answer(person.asked.len(), invocation).map(str::to_owned);
            Box::pin(async move { Ok(answer) })
        }))
    }

    /// Never answers.
    pub fn stays_silent(&self) -> Option<AskPermission> {
        let person = self.clone();
        Some(Rc::new(move |request, _, judged| {
            person.asked.push(to_value(&request));
            person.advised.push(judged);
            Box::pin(std::future::pending())
        }))
    }
}

/// A judge that covers every ask by its first rule, and what it was asked.
pub fn covering(asked: &Seen<PlainRuleJudgeInput>) -> Option<JudgePermission> {
    judging(asked, |input| covered(PlainRuleOutcome::Allow, input))
}

/// [`covering`], as advice only.
pub fn advising(asked: &Seen<PlainRuleJudgeInput>) -> Option<JudgePermission> {
    judging(asked, |input| covered(PlainRuleOutcome::Advise, input))
}

fn covered(outcome: PlainRuleOutcome, input: &PlainRuleJudgeInput) -> PlainRuleJudgeOutcome {
    PlainRuleJudgeOutcome {
        outcome,
        verdict: PlainRuleVerdict::Covered,
        rule_id: Some(input.rules[0].rule_id.clone()),
        rule_revision: Some(input.rules[0].rule_revision.clone()),
        reason_code: Some(PlainRuleReasonCode::MatchesCriterion),
        verdicts: Vec::new(),
        judge_config_ref: "judge-ref".to_owned(),
    }
}

/// A judge that is not sure.
pub fn unsure(asked: &Seen<PlainRuleJudgeInput>) -> Option<JudgePermission> {
    judging(asked, |_| PlainRuleJudgeOutcome {
        outcome: PlainRuleOutcome::NoMatch,
        verdict: PlainRuleVerdict::Unsure,
        rule_id: None,
        rule_revision: None,
        reason_code: Some(PlainRuleReasonCode::CriterionAmbiguous),
        verdicts: Vec::new(),
        judge_config_ref: "judge-ref".to_owned(),
    })
}

pub fn judging(
    asked: &Seen<PlainRuleJudgeInput>,
    answer: impl Fn(&PlainRuleJudgeInput) -> PlainRuleJudgeOutcome + 'static,
) -> Option<JudgePermission> {
    let asked = asked.clone();
    Some(Rc::new(move |input, _| {
        let answer = answer(&input);
        asked.push(input);
        Box::pin(async move { Ok(answer) })
    }))
}

/// The judge that turns the judged lanes on, and is not asked itself.
pub fn idle_judge() -> Option<JudgePermission> {
    Some(Rc::new(|input, _| panic!("the judge was asked about {input:?}")))
}

/// Codex's `request_user_input` call (#1170), with what `over` changes of it and `question` of its
/// one question.
pub fn question(over: Value, question: Value) -> Value {
    let one = merged(
        json!({
            "id": "colour",
            "header": "Colour",
            "question": "Which colour?",
            "isOther": true,
            "isSecret": false,
            "options": [
                { "label": "Red", "description": "warm" },
                { "label": "Blue", "description": "cool" },
            ],
        }),
        question,
    );
    merged(
        json!({
            "threadId": "thr_1",
            "turnId": "turn_1",
            "itemId": "call_q",
            "questions": [one],
            "isBlocking": true,
            "autoResolutionMs": null,
        }),
        over,
    )
}
