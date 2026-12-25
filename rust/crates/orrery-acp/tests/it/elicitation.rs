//! From packages/agents/test/acp-elicitation-1133.test.ts: an agent's question over ACP (#1133, #1169).
//! `elicitation/create` from the agent reaches the session's `ask_elicitation`, and only that.
//!
//! The forms are the shapes the real adapters send: claude-agent-acp's `AskUserQuestion` (a titled
//! `oneOf` plus a free-text companion) and codex-acp's `request_user_input` (required fields, and a
//! secret one).

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_acp::providers::{ProviderGuard, with_guards};
use orrery_base::Result;
use orrery_contracts::acp::SessionUpdate;
use orrery_contracts::agents::model::{AgentSpec, ElicitationAnswer, ElicitationForm};
use orrery_contracts::agents::{
    AboutElicitation, AgentSession, OpenSession, OpenSessionOptions, PermissionInvocation, PromptOptions,
};
use orrery_testkit::{FakeSession, local};
use serde_json::{Value, json};

use crate::common::{Here, agent, json_of, node_agent, open, options, typed};

struct Asked {
    form: ElicitationForm,
    invocation: PermissionInvocation,
    about: AboutElicitation,
}

/// What a person says when asked: an answer as JSON, or nothing.
type Says = Option<Value>;

/// Has the agent ask `request`. Without `says` the session has nobody to ask. What was asked, and what
/// the agent reports: what it was offered, and the answer it got.
async fn ask(request: Value, says: Option<Says>, env: &[(&str, &str)]) -> (Vec<Asked>, Value) {
    let request = request.to_string();
    let env: Vec<_> = [("ASK", &*request)].into_iter().chain(env.iter().copied()).collect();
    let mut options = options(&Here::new(), node_agent("asker", "asking", &env, json!({})));
    let asked: Rc<RefCell<Vec<Asked>>> = Rc::default();
    if let Some(says) = says {
        let asked = asked.clone();
        options.ask_elicitation = Some(Rc::new(move |form, invocation, about| {
            asked.borrow_mut().push(Asked {
                form,
                invocation,
                about,
            });
            let answer: Option<ElicitationAnswer> = says.clone().map(typed);
            Box::pin(async { Ok(answer) })
        }));
    }
    let session = open(options).await;
    let said = Rc::new(RefCell::new(String::new()));
    let heard = said.clone();
    let _hears = session.on_update(Box::new(move |event| {
        if let SessionUpdate::AgentMessageChunk(chunk) = &event.raw {
            heard
                .borrow_mut()
                .push_str(json_of(&chunk.content)["text"].as_str().unwrap());
        }
    }));
    session.prompt("go".into(), PromptOptions::default()).await.unwrap();
    session.close().await.unwrap();
    let reply = orrery_js::json::parse(&said.borrow()).unwrap();
    (asked.take(), reply)
}

/// What claude-agent-acp 0.109.1 sends for one `AskUserQuestion` question.
fn ask_user_question() -> Value {
    json!({
        "mode": "form",
        "message": "Which database should the service use?",
        "requestedSchema": {
            "type": "object",
            "properties": {
                "question_0": {
                    "type": "string",
                    "title": "Database",
                    "oneOf": [
                        { "const": "Postgres", "title": "Postgres", "description": "Relational, already in the stack." },
                        { "const": "SQLite", "title": "SQLite" },
                    ],
                },
                "question_0_custom": {
                    "type": "string",
                    "title": "Other",
                    "description": "Type your own answer, or add a note to the option you chose above (optional).",
                },
            },
        },
    })
}

/// What codex-acp 2.18.0 sends for `request_user_input`.
fn codex_question(secret: bool) -> Value {
    json!({
        "mode": "form",
        "message": "Codex needs your input to continue.",
        "requestedSchema": {
            "type": "object",
            "properties": {
                "target": {
                    "type": "string",
                    "title": "Which environment?",
                    "oneOf": [
                        { "const": "staging", "title": "staging" },
                        { "const": "None of the above", "title": "None of the above" },
                    ],
                    "_meta": { "codex": { "isOther": true, "isSecret": secret } },
                },
                "target__note": { "type": "string", "title": "Additional answer or note" },
            },
            "required": ["target"],
        },
        "_meta": { "codex": { "autoResolutionMs": null } },
    })
}

fn declines() -> Option<Says> {
    Some(Some(json!({ "action": "decline" })))
}

#[test]
fn advertises_form_elicitation_never_url_and_only_with_somebody_to_ask() {
    local(async {
        let ((_, with), (_, without)) = tokio::join!(
            ask(ask_user_question(), declines(), &[]),
            ask(ask_user_question(), None, &[])
        );
        assert_eq!(with["caps"]["elicitation"], json!({ "form": {} }));
        assert_eq!(without["caps"].get("elicitation"), None);
        // As before #1133: a session that cannot ask refuses the method outright.
        assert_eq!(without["error"], -32601);
    });
}

#[test]
fn puts_claudes_ask_user_question_to_the_asker_and_delivers_the_answer() {
    local(async {
        let answer = json!({
            "action": "accept",
            "content": { "question_0": "Postgres", "question_0_custom": "with pgvector" },
        });
        let (asked, reply) = ask(ask_user_question(), Some(Some(answer.clone())), &[]).await;
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].about.tool_call_id.as_deref(), Some("tc-1"));
        assert_eq!(
            json_of(&asked[0].form),
            json!({
                "message": "Which database should the service use?",
                "fields": [
                    {
                        "key": "question_0",
                        "kind": "choice",
                        "title": "Database",
                        "required": false,
                        "options": [
                            {
                                "value": "Postgres",
                                "label": "Postgres",
                                "description": "Relational, already in the stack.",
                            },
                            { "value": "SQLite", "label": "SQLite" },
                        ],
                    },
                    {
                        "key": "question_0_custom",
                        "kind": "text",
                        "title": "Other",
                        "description": "Type your own answer, or add a note to the option you chose above (optional).",
                        "required": false,
                    },
                ],
            })
        );
        assert_eq!(reply["result"], answer);
    });
}

#[test]
fn puts_codexs_question_to_the_asker_required_fields_and_all() {
    local(async {
        let answer = json!({ "action": "accept", "content": { "target": "staging" } });
        let (asked, reply) = ask(codex_question(false), Some(Some(answer.clone())), &[]).await;
        let form = json_of(&asked[0].form);
        let fields = form["fields"].as_array().unwrap();
        let fields: Vec<_> = fields
            .iter()
            .map(|f| json!([f["key"], f["kind"], f["required"]]))
            .collect();
        assert_eq!(
            fields,
            [
                json!(["target", "choice", true]),
                json!(["target__note", "text", false])
            ]
        );
        assert_eq!(reply["result"], answer);
    });
}

#[test]
fn returns_decline_when_the_person_declines() {
    local(async {
        let (_, reply) = ask(ask_user_question(), declines(), &[]).await;
        assert_eq!(reply["result"], json!({ "action": "decline" }));
    });
}

#[test]
fn returns_cancel_when_nobody_answered() {
    local(async {
        let (asked, reply) = ask(ask_user_question(), Some(None), &[]).await;
        assert_eq!(asked.len(), 1);
        assert_eq!(reply["result"], json!({ "action": "cancel" }));
    });
}

#[test]
fn declines_what_it_cannot_show_without_asking_anybody() {
    let form = |message: &str, properties: Value| {
        json!({
            "mode": "form",
            "message": message,
            "requestedSchema": { "type": "object", "properties": properties },
        })
    };
    let mut with_meta = form("Name?", json!({ "name": { "type": "string" } }));
    with_meta["requestedSchema"]["_meta"] = false.into();
    let requests = [
        ("a secret field", codex_question(true)),
        ("a form with no fields (a confirmation)", form("Proceed?", json!({}))),
        (
            "a URL elicitation",
            json!({
                "mode": "url",
                "message": "Sign in",
                "url": "https://example.invalid/login",
                "elicitationId": "e1",
            }),
        ),
        (
            "a field type Orrery cannot show",
            form("Shape?", json!({ "o": { "type": "object" } })),
        ),
        // The SDK drops what it cannot read of `_meta`, and keeps the name.
        ("a form with a `_meta` that cannot be read", with_meta),
        (
            "a list whose items have a `_meta` that cannot be read",
            form(
                "Which?",
                json!({ "l": { "type": "array", "items": { "type": "string", "enum": ["a"], "_meta": 1 } } }),
            ),
        ),
    ];
    local(async {
        let accepts = Some(Some(json!({ "action": "accept", "content": {} })));
        let asks = requests.map(|(what, request)| {
            let accepts = accepts.clone();
            async move { (what, ask(request, accepts, &[]).await) }
        });
        for (what, (asked, reply)) in futures_util::future::join_all(asks).await {
            assert!(asked.is_empty(), "{what}");
            assert_eq!(reply["result"], json!({ "action": "decline" }), "{what}");
        }
    });
}

#[test]
fn cancels_a_question_for_another_session_without_asking() {
    local(async {
        let (asked, reply) = ask(ask_user_question(), declines(), &[("ASK_SESSION", "other")]).await;
        assert!(asked.is_empty());
        assert_eq!(reply["result"], json!({ "action": "cancel" }));
    });
}

#[test]
fn binds_the_ask_to_the_live_turn() {
    local(async {
        let (asked, _) = ask(ask_user_question(), declines(), &[]).await;
        let invocation = &asked[0].invocation;
        assert!(!invocation.turn_id.is_empty());
        assert!(!invocation.invocation_id.is_empty());
        // The turn has ended by now, and the ask's signal with it.
        assert!(invocation.signal.aborted());
    });
}

/// The pinned behaviour of an agent that a provider guard vouches for did not include questions, so it
/// is not offered them.
#[test]
fn an_agent_behind_a_provider_guard_is_not_offered_questions() {
    struct Pinned;

    #[async_trait(?Send)]
    impl ProviderGuard for Pinned {
        fn id(&self) -> &str {
            "pinned"
        }
        fn matches(&self, _: &AgentSpec) -> bool {
            true
        }
        async fn prepare(&self, options: OpenSessionOptions) -> Result<OpenSessionOptions> {
            Ok(options)
        }
        fn guard(&self, session: Rc<dyn AgentSession>) -> Result<Rc<dyn AgentSession>> {
            Ok(session)
        }
    }

    local(async {
        let seen: Rc<RefCell<Vec<bool>>> = Rc::default();
        let offered = seen.clone();
        let open: OpenSession = Rc::new(move |options| {
            offered.borrow_mut().push(options.ask_elicitation.is_some());
            let session: Rc<dyn AgentSession> = Rc::new(FakeSession::new("a", "pinned"));
            Box::pin(async move { Ok(session) })
        });
        let guarded = with_guards(open, vec![Rc::new(Pinned)]);
        let mut options = options(&Here::new(), agent(json!({ "id": "pinned", "command": "x" })));
        options.ask_elicitation = Some(Rc::new(|_, _, _| Box::pin(async { Ok(None) })));
        guarded(options).await.unwrap();
        assert_eq!(*seen.borrow(), [false]);
    });
}
