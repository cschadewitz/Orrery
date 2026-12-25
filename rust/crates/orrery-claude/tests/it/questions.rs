//! Claude's questions as a form and its answer (#1135). From
//! packages/agents/test/claude-sdk-questions-1135.test.ts, the part that needs no session.

use orrery_base::{JsonObject, json};
use orrery_claude::questions::{answered_ask_user_question, ask_user_question_form};
use orrery_contracts::agents::ElicitationAnswer;
use orrery_js::json::stringify;
use orrery_vectors::Answer;
use serde::Deserialize;
use serde_json::Value;

#[test]
fn a_calls_questions_become_the_typescripts_form_or_are_refused_whole() {
    orrery_vectors::load("claude/questions.form").check(|case| match ask_user_question_form(&case.input::<Value>()) {
        Ok((form, questions)) => {
            let asked: Vec<_> = questions.iter().map(|question| &question.question).collect();
            Answer::json(&json!({ "form": form, "asked": asked }))
        }
        Err(why) => Answer::json(&json!({ "refused": why })),
    });
}

#[test]
fn a_persons_answer_is_folded_as_the_typescript_folds_it() {
    #[derive(Deserialize)]
    struct Given {
        input: JsonObject,
        answer: ElicitationAnswer,
    }
    orrery_vectors::load("claude/questions.answer").check(|case| {
        let Given { input, answer } = case.input();
        let (_, questions) = ask_user_question_form(&Value::Object(input.clone())).unwrap();
        Answer::Output(stringify(&answered_ask_user_question(input, &questions, &answer)))
    });
}
