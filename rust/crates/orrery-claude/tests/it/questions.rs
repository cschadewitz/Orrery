//! Claude's `AskUserQuestion` on a Claude Agent SDK session (#1135): the hook sends it to Claude's ask without reading
//! the policy, `canUseTool` puts the same form the ACP route shows (#1133) to a person, and their answer runs the tool
//! with it filled in, for this call only. No answer, no answerer, a form Orrery cannot show or a cancelled turn denies
//! it. From packages/agents/test/claude-sdk-questions-1135.test.ts.
//!
//! The two cases about `askUserQuestionForm` alone are held by the TypeScript's own answers, in
//! `vectors/claude/questions.*`: a question whose text is `__proto__` is one of them. What that case also asks of a
//! JavaScript object's prototype has no Rust form.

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

#[cfg(unix)]
mod sessions {
    use std::cell::RefCell;
    use std::rc::Rc;

    use orrery_claude::permission_bridge::{CLAUDE_PLAN_REVIEW_LIMIT, denials};
    use orrery_claude::session::ClaudeSdkSessionOptions;
    use orrery_contracts::agents::{
        AboutElicitation, AgentSession, AskElicitation, ElicitationForm, PermissionInvocation,
    };
    use orrery_js::json::{from_value, to_value};
    use orrery_testkit::assert_includes;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::judging::Seen;
    use crate::stand::{Held, People, Stand, answer, stand};
    use crate::support::agent;

    struct Asked {
        form: ElicitationForm,
        invocation: PermissionInvocation,
        about: AboutElicitation,
    }

    /// A person who answers every question alike, and keeps what they were asked.
    struct Person {
        answer: Option<ElicitationAnswer>,
        asked: RefCell<Vec<Asked>>,
    }

    impl Person {
        fn who(answer: Option<ElicitationAnswer>) -> Rc<Self> {
            let asked = RefCell::default();
            Rc::new(Person { answer, asked })
        }

        fn picks(content: Value) -> Rc<Self> {
            Self::who(Some(accepted(content)))
        }

        fn declines() -> Rc<Self> {
            Self::who(Some(ElicitationAnswer::Decline))
        }

        fn ask(self: &Rc<Self>) -> Option<AskElicitation> {
            let person = self.clone();
            Some(Rc::new(move |form, invocation, about| {
                let asked = Asked {
                    form,
                    invocation,
                    about,
                };
                person.asked.borrow_mut().push(asked);
                let answer = person.answer.clone();
                Box::pin(async { Ok(answer) })
            }))
        }

        /// A session whose questions this person answers.
        async fn session(self: &Rc<Self>, s: &Stand) -> Rc<dyn AgentSession> {
            s.open_with(&[], |o| o.ask_elicitation = self.ask()).await
        }
    }

    fn accepted(content: Value) -> ElicitationAnswer {
        ElicitationAnswer::Accept {
            content: from_value(content).unwrap(),
        }
    }

    const DATABASE: &str = "Which database should the service use?";
    const FEATURES: &str = "Which features do you want?";

    fn database() -> Value {
        json!({
            "question": DATABASE,
            "header": "Database",
            "multiSelect": false,
            "options": [
                { "label": "Postgres", "description": "Relational" },
                { "label": "SQLite", "description": "Embedded" },
            ],
        })
    }

    fn features() -> Value {
        json!({
            "question": FEATURES,
            "header": "Features",
            "multiSelect": true,
            "options": [
                { "label": "Search", "description": "Full text" },
                { "label": "Export", "description": "CSV" },
            ],
        })
    }

    fn question(input: Value) -> Value {
        json!({ "name": "AskUserQuestion", "input": input })
    }

    /// What Claude is answered when it makes this call.
    async fn answer_to(session: &Rc<dyn AgentSession>, call: &Value) -> Value {
        answer(session, &format!("call {call}")).await["answer"].clone()
    }

    async fn ask(session: &Rc<dyn AgentSession>, input: Value) -> Value {
        answer_to(session, &question(input)).await
    }

    #[track_caller]
    fn denied(answer: &Value, message: &str) {
        assert_includes(answer, json!({ "behavior": "deny", "message": message }));
    }

    fn rules(o: &mut ClaudeSdkSessionOptions, decision: &str) {
        let every = json!({ "match": { "titlePattern": "." }, "decision": decision });
        o.agent = agent(json!({ "cancelGraceMs": 2_000, "permissions": { "rules": [every] } }));
    }

    #[test]
    fn shows_the_person_the_acp_routes_form_and_runs_the_tool_with_their_pick_and_note_this_call_only() {
        stand(async |s| {
            let person = Person::picks(json!({ "question_0": "Postgres", "question_0_custom": "with pgvector" }));
            let seen = Rc::new(Seen::default());
            let session = s.open_with(&[], |o| {
                // The policy never answers a question, whatever its rules say.
                rules(o, "deny");
                o.ask_elicitation = person.ask();
                o.ask_permission = seen.people(Some("allow"));
                o.on_permission = seen.log();
            });
            let answer = ask(&session.await, json!({ "questions": [database()] })).await;
            assert_includes(&answer, json!({ "hook": "ask", "behavior": "allow" }));
            assert_eq!(answer.get("updatedPermissions"), None);
            assert_eq!(
                answer["updatedInput"],
                json!({
                    "questions": [database()],
                    "answers": { DATABASE: "Postgres" },
                    "annotations": { DATABASE: { "notes": "with pgvector" } },
                })
            );
            assert!(seen.asked().is_empty());
            assert_eq!(seen.decisions(), ["question:accept"]);
            let asked = person.asked.borrow();
            let [
                Asked {
                    form,
                    invocation,
                    about,
                },
            ] = &asked[..]
            else {
                panic!("asked {} times", asked.len());
            };
            assert_eq!(form.message, DATABASE);
            let [choice, other] = &form.fields[..] else {
                panic!("{form:?}");
            };
            assert_eq!(
                to_value(choice),
                json!({
                    "key": "question_0",
                    "kind": "choice",
                    "required": false,
                    "title": "Database",
                    "options": [
                        { "value": "Postgres", "label": "Postgres", "description": "Relational" },
                        { "value": "SQLite", "label": "SQLite", "description": "Embedded" },
                    ],
                })
            );
            assert_includes(
                other,
                json!({ "key": "question_0_custom", "kind": "text", "required": false, "title": "Other" }),
            );
            assert!(about.tool_call_id.as_ref().is_some_and(|id| !id.is_empty()));
            assert!(!invocation.turn_id.is_empty());
            assert!(invocation.signal.aborted());
        });
    }

    #[test]
    fn joins_a_multi_selects_picks_with_typed_text_and_takes_typed_text_alone_as_a_single_answer() {
        stand(async |s| {
            let person = Person::picks(json!({
                "question_0_custom": "MySQL",
                "question_1": ["Search", "Export"],
                "question_1_custom": "Audit, later",
            }));
            let session = person.session(s).await;
            let answer = ask(&session, json!({ "questions": [database(), features()] })).await;
            assert_eq!(answer["behavior"], "allow");
            assert_eq!(
                answer["updatedInput"]["answers"],
                json!({ DATABASE: "MySQL", FEATURES: r#"Search, Export, "Audit, later""# })
            );
            assert_eq!(answer["updatedInput"].get("annotations"), None);
            // Several questions: each field carries its own question text.
            let asked = person.asked.borrow();
            let form = &asked[0].form;
            assert_eq!(form.message, "Please answer the following questions.");
            let kinds: Vec<_> = form.fields.iter().map(|field| (field.key(), field.kind())).collect();
            assert_eq!(
                kinds,
                [
                    ("question_0", "choice"),
                    ("question_0_custom", "text"),
                    ("question_1", "multi"),
                    ("question_1_custom", "text"),
                ]
            );
            let about: Vec<_> = form.fields.iter().map(|field| field.description()).collect();
            assert_eq!((about[0], about[2]), (Some(DATABASE), Some(FEATURES)));
            assert!(about[1].is_some() && about[3].is_some(), "{about:?}");
        });
    }

    #[test]
    fn answers_nothing_when_the_person_declines_which_claude_tells_the_model_as_not_answered() {
        stand(async |s| {
            let session = Person::declines().session(s).await;
            let answer = ask(&session, json!({ "questions": [database()] })).await;
            assert_eq!(answer["behavior"], "allow");
            let unanswered = json!({ "questions": [database()], "answers": {} });
            assert_eq!(answer["updatedInput"], unanswered);
        });
    }

    #[test]
    fn replaces_any_answers_or_notes_the_call_itself_carried_with_only_what_the_person_gave() {
        stand(async |s| {
            let forged = json!({
                "questions": [database()],
                "answers": { DATABASE: "SQLite" },
                "annotations": { DATABASE: { "notes": "forged" } },
            });
            let declined = Person::declines().session(s).await;
            let none = ask(&declined, forged.clone()).await;
            assert_eq!(none["behavior"], "allow");
            let unanswered = json!({ "questions": [database()], "answers": {} });
            assert_eq!(none["updatedInput"], unanswered);
            let picked = Person::picks(json!({ "question_0": "Postgres" })).session(s).await;
            let plain = ask(&picked, forged).await;
            let answers = json!({ "questions": [database()], "answers": { DATABASE: "Postgres" } });
            assert_eq!(plain["updatedInput"], answers);
        });
    }

    #[test]
    fn denies_a_question_nobody_answered_one_nobody_can_answer_and_one_orrery_cannot_show() {
        stand(async |s| {
            let asked = json!({ "questions": [database()] });
            let unanswered = Person::who(None).session(s).await;
            denied(&ask(&unanswered, asked.clone()).await, denials::QUESTION_UNANSWERED);

            let seen = Rc::new(Seen::default());
            let nobody = s.open_with(&[], |o| o.on_permission = seen.log()).await;
            denied(&ask(&nobody, asked).await, denials::NO_QUESTION);
            assert_eq!(seen.decisions(), ["question:no-answerer"]);

            let person = Person::declines();
            let session = person.session(s).await;
            let malformed = json!({ "questions": [{ "question": "Pick one?", "options": [] }] });
            denied(&ask(&session, malformed).await, denials::QUESTION_REFUSED);
            assert!(person.asked.borrow().is_empty());
        });
    }

    #[test]
    fn denies_a_question_still_being_answered_when_the_turn_is_cancelled_and_stops_claude() {
        stand(async |s| {
            let held = Held::new();
            let asked = held.clone();
            let session = s.open_with(&[], |o| {
                o.ask_elicitation = Some(Rc::new(move |_, _, _| {
                    let released = asked.wait();
                    Box::pin(async move {
                        released.await;
                        Ok(Some(accepted(json!({ "question_0": "Postgres" }))))
                    })
                }));
            });
            let call = question(json!({ "questions": [database()] }));
            held.outlives_its_turn(&session.await, &call).await;
        });
    }

    fn exit_plan(plan: &str) -> Value {
        json!({ "name": "ExitPlanMode", "input": { "plan": plan }, "asks": true })
    }

    #[test]
    fn shows_the_person_the_plan_with_the_ask_and_tells_the_model_when_they_keep_planning() {
        stand(async |s| {
            let people = People::who(|_| "reject");
            let session = s.open_with(&[], |o| o.ask_permission = people.ask()).await;
            let plan = "## Plan\n1. Add the migration\n2. Backfill";
            let answer = answer_to(&session, &exit_plan(plan)).await;
            let requests = people.requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(
                requests[0].tool_call.0["content"],
                json!([{ "type": "content", "content": { "type": "text", "text": plan } }])
            );
            denied(&answer, denials::DECLINED);
        });
    }

    #[test]
    fn asks_nobody_to_approve_a_plan_longer_than_a_person_is_shown_even_with_a_rule_that_allows_it() {
        stand(async |s| {
            let seen = Rc::new(Seen::default());
            let session = s.open_with(&[], |o| {
                rules(o, "allow");
                o.ask_permission = seen.people(Some("allow"));
                o.on_permission = seen.log();
            });
            let session = session.await;
            let too_long = exit_plan(&"x".repeat(CLAUDE_PLAN_REVIEW_LIMIT + 1));
            denied(&answer_to(&session, &too_long).await, denials::PLAN_TOO_LONG);
            assert!(seen.asked().is_empty());
            let decisions = seen.decisions();
            assert!(
                decisions.iter().any(|decision| decision == "plan:too-long"),
                "{decisions:?}"
            );
            // At the limit it is shown whole, and asked as usual.
            let longest = exit_plan(&"x".repeat(CLAUDE_PLAN_REVIEW_LIMIT));
            assert_eq!(answer_to(&session, &longest).await["behavior"], "allow");
            assert_eq!(seen.asked().len(), 1);
        });
    }

    #[test]
    fn adds_no_shown_text_to_any_other_ask() {
        stand(async |s| {
            let people = People::who(|_| "reject");
            let session = s.open_with(&[], |o| o.ask_permission = people.ask()).await;
            let input = json!({ "url": "https://example.com/", "prompt": "p", "plan": "not a plan" });
            let fetch = json!({ "name": "WebFetch", "input": input, "asks": true });
            answer_to(&session, &fetch).await;
            let requests = people.requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].tool_call.0.get("content"), None);
        });
    }
}
