//! From packages/agents/test/codex-app-server-questions-1170.test.ts, whose cases are recorded from
//! the TypeScript (vectors/codex/questions).

use orrery_vectors::Answer;
use pretty_assertions::assert_eq;

use super::*;

fn questions(value: &Value) -> Vec<CodexQuestion> {
    let questions = value.as_array().expect("a list").iter();
    questions
        .map(|question| read_question(question).expect("a question"))
        .collect()
}

fn answered(value: &Value) -> Option<ElicitationAnswer> {
    orrery_js::json::from_value(value.clone()).expect("an answer")
}

#[test]
fn reads_a_question_call_or_says_what_is_wrong_with_it() {
    orrery_vectors::load("codex/questions.call").check_values(|case| {
        let call = match codex_question_call(&case.input::<Value>()) {
            Ok(call) => call,
            Err(problem) => return Answer::json(&json!({"problem": problem})),
        };
        let questions = call.questions.iter().map(|q| {
            let options = q.options.as_ref().map(|options| {
                let options = options.iter();
                options
                    .map(|o| json!({"label": o.label, "description": o.description}))
                    .collect::<Value>()
            });
            json!({
                "id": q.id, "header": q.header, "question": q.question, "isOther": q.is_other,
                "isSecret": q.is_secret, "options": options,
            })
        });
        let mut read = json!({
            "threadId": call.thread_id, "turnId": call.turn_id, "itemId": call.item_id,
            "questions": questions.collect::<Value>(),
        });
        if let Some(wait) = call.wait_ms {
            read["waitMs"] = json!(wait);
        }
        Answer::json(&read)
    });
}

#[test]
fn the_form_a_person_answers() {
    orrery_vectors::load("codex/questions.form").check_values(|case| {
        Answer::json(&match codex_question_form(&questions(&case.input())) {
            Ok(form) => json!({"form": orrery_js::json::to_value(&form)}),
            Err(why) => json!({"refused": why}),
        })
    });
}

#[test]
fn the_answer_codex_gets() {
    orrery_vectors::load("codex/questions.answer").check(|case| {
        let input: Value = case.input();
        let answer = answered(&input["answer"]);
        Answer::json(&codex_question_response(
            &questions(&input["questions"]),
            answer.as_ref(),
        ))
    });
}

#[test]
fn an_mcp_servers_own_form() {
    let servers = HashSet::from(["m".to_owned()]);
    orrery_vectors::load("codex/questions.mcp-form").check_values(|case| {
        let params: Value = case.input();
        let mut out = Map::new();
        match codex_mcp_form(&params, &servers) {
            Ok(call) => {
                out.insert("threadId".into(), json!(call.thread_id));
                out.insert("turnId".into(), json!(call.turn_id));
                out.insert("serverName".into(), json!(call.server_name));
                out.insert("form".into(), orrery_js::json::to_value(&call.form));
            }
            Err(declined) => {
                let named = [("threadId", declined.thread_id), ("turnId", declined.turn_id)];
                for (name, id) in named {
                    if let Some(id) = id {
                        out.insert(name.into(), json!(id));
                    }
                }
                out.insert("refused".into(), json!(declined.refused));
            }
        }
        Answer::json(&json!({"toolCall": is_codex_mcp_tool_call_ask(&params), "form": out}))
    });
}

#[test]
fn an_mcp_servers_form_is_answered_with_the_persons_content_or_nothing() {
    orrery_vectors::load("codex/questions.mcp-answer")
        .check(|case| Answer::json(&codex_mcp_form_response(answered(&case.input()).as_ref())));
    // A form Orrery declines itself is answered as a person's decline is.
    let declined = codex_mcp_form_response(Some(&ElicitationAnswer::Decline));
    assert_eq!(declined, json!({"action": "decline", "content": null, "_meta": null}));
}
