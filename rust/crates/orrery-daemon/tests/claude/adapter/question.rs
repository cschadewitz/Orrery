//! An agent's question on the ACP route (#1133): Claude's `AskUserQuestion` reaches Orrery as a live question
//! with its form, and the person's answer reaches the model as the tool's result.
//!
//! From tools/test/claude-acp-question-1133.test.js.

use orrery_js::json::to_value;
use orrery_model::ELICITATION_DECLINE;
use orrery_protocol::generated::inputs::InputKind;
use orrery_protocol::generated::live_input::LiveInputViewState;
use pretty_assertions::assert_eq;

use super::*;
use crate::live::{QUESTION, Waiting, postgres, which_database};
use crate::place::{never_says, says};

/// One run whose agent asks the question. Returns what the model was told after this answer.
async fn told(p: &Place, answer: &str) -> String {
    let sessions = Rc::new(factory(&p.at("orrery")));
    let ask = call("AskUserQuestion", which_database());
    let run = Waiting::through(p, agent(&plain(p, json!({}))), sessions, &ask).await;
    assert_eq!(run.input.kind, InputKind::Question);
    assert_eq!(run.input.question, QUESTION);
    assert_eq!(
        run.input.live.as_ref().expect("a live question").state,
        LiveInputViewState::Pending
    );
    assert_eq!(run.fields(), [["question_0", "choice"], ["question_0_custom", "text"]]);
    let context = to_value(&run.input.context);
    let offered = context["elicitation"]["fields"][0]["options"]
        .as_array()
        .expect("options");
    let offered: Vec<_> = offered.iter().map(|option| option["value"].clone()).collect();
    assert_eq!(offered, ["Postgres", "SQLite"]);
    let before = p.model.count();
    run.answer(answer, None).await;
    let told = p.model.told(before);
    // One result, the tool's own, as Claude Code hands it to the model.
    assert_eq!(told.matches(r#""type":"tool_result""#).count(), 1, "{told}");
    never_says(&told, r#""is_error":true"#);
    told
}

#[test]
fn puts_the_question_to_the_person_with_its_form_and_their_answer_reaches_the_model() {
    adapted(async |p| {
        let told = told(p, &postgres()).await;
        says(&told, &format!(r#"\"{QUESTION}\"=\"Postgres\" notes: with pgvector"#));
    });
}

#[test]
fn tells_the_model_the_person_declined_without_an_answer() {
    adapted(async |p| {
        says(
            &told(p, ELICITATION_DECLINE).await,
            "The user did not answer the questions.",
        );
    });
}
