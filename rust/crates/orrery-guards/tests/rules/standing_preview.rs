//! The "always" preview (packages/daemon/test/standing-preview-1021.test.ts), and its answers next to the
//! TypeScript's (`rust/vectors/guards/standing-preview.rec.mjs`).

use orrery_guards::standing_preview::{chosen_standing_rules, standing_rule_preview};
use orrery_js::json;
use orrery_model::{HumanInputRequest, HumanInputRequestKind};
use orrery_protocol::AlwaysDecisionDecision::{self, Allow, Deny};
use orrery_protocol::StandingRulePreview;
use orrery_vectors::Answer;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    id: String,
    run_id: String,
    step_run_id: String,
    kind: HumanInputRequestKind,
    context: indexmap::IndexMap<String, Value>,
}

#[derive(Deserialize)]
struct Asked {
    request: Request,
    cwd: String,
    agent: String,
    decision: AlwaysDecisionDecision,
}

fn preview(asked: Asked) -> Option<StandingRulePreview> {
    let made = asked.request;
    let mut request = HumanInputRequest::new(
        made.id,
        made.run_id,
        made.step_run_id,
        made.kind,
        String::new(),
        String::new(),
    );
    request.context = made.context;
    standing_rule_preview(&request, &asked.cwd, &asked.agent, asked.decision)
}

fn of_call(tool_call: &Value, decision: AlwaysDecisionDecision) -> Value {
    let found = preview(Asked {
        request: Request {
            id: "hi_1".into(),
            run_id: "run_1".into(),
            step_run_id: "s1".into(),
            kind: HumanInputRequestKind::Permission,
            context: [("toolCall".to_owned(), tool_call.clone())].into(),
        },
        cwd: "/w".into(),
        agent: "g".into(),
        decision,
    });
    json::to_value(&found)
}

#[test]
fn refuses_an_allow_for_a_claimed_mcp_tool_and_previews_a_deny_by_server_and_tool() {
    let call = json!({
        "toolCallId": "t",
        "kind": "other",
        "title": "create_issue(title: x)",
        "_meta": { "gemini-cli": { "mcp": { "server_name": "github", "tool_name": "create_issue" } } },
    });
    assert_eq!(of_call(&call, Allow)["refused"]["reason"], "unverified-identity");
    assert_eq!(
        of_call(&call, Deny)["rules"],
        json!([{ "match": { "kind": "other", "titlePattern": "^github: create_issue$" }, "decision": "deny" }])
    );
}

#[test]
fn still_previews_an_allow_for_a_call_that_claims_nothing() {
    let call = json!({ "toolCallId": "t", "kind": "other", "title": "create_issue(title: x)" });
    assert_eq!(
        of_call(&call, Allow)["rules"],
        json!([{ "match": { "kind": "other", "titlePattern": "^create_issue\\(title: x\\)$" }, "decision": "allow" }])
    );
}

#[test]
fn previews_a_recorded_call_as_typescript_does() {
    orrery_vectors::load("guards/standing-preview.preview").check(|case| {
        // As the event log is read: it may hold half of a character.
        let asked = json::parse(&case.input).expect("JSON");
        let asked = json::from_value(asked).expect("a recorded ask");
        Answer::Output(json::stringify(&json::to_value(&preview(asked))))
    });
}

#[test]
fn finds_the_rules_an_answer_names() {
    #[derive(Deserialize)]
    struct Input {
        asked: Asked,
        name: isize,
    }
    orrery_vectors::load("guards/standing-preview.chosen").check(|case| {
        let Input { asked, name } = case.input();
        let Some(StandingRulePreview::Rules(preview)) = preview(asked) else {
            panic!("no rules")
        };
        let wider = preview.broader.iter().flatten().map(|entry| entry.r#ref.as_str());
        let refs: Vec<_> = std::iter::once(preview.r#ref.as_str())
            .chain(wider)
            .chain(["sha256:0"])
            .collect();
        // As `Array.at`: a negative place counts from the end.
        let place = name.rem_euclid(refs.len() as isize) as usize;
        let chosen = chosen_standing_rules(&preview, refs[place]);
        Answer::json(&chosen.map(|chosen| json!({ "rules": chosen.rules, "broader": chosen.broader })))
    });
}
