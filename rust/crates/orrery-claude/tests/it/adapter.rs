//! The client's half of `packages/agents/test/claude-sdk-adapter.test.ts`: the same protocol, from
//! the daemon's end.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::child_process::Signal;
use orrery_base::{AbortController, AbortSignal, Promise, Resolver};
use orrery_claude::adapter::{
    CanUseTool, ClaimOptions, ClaudeAdapterProgram, HookCallback, HookMatcher, McpError, Query, QueryEvent,
    SdkMcpServer, SdkMcpTools, SdkOptions, prewarm, query,
};
use orrery_claude::process::{OwnedClaudeProcess, OwnedClaudeProcessOptions};
use orrery_js::json as text;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

use crate::support::{adapter_program, run, stand_in};

struct Session {
    cwd: tempfile::TempDir,
    process: Rc<OwnedClaudeProcess>,
    abort: AbortController,
    seen: Rc<RefCell<Vec<QueryEvent>>>,
    news: Rc<tokio::sync::Notify>,
}

fn object(value: Value) -> Map<String, Value> {
    let Value::Object(map) = value else {
        panic!("not an object: {value}")
    };
    map
}

fn answering(answer: Value) -> HookCallback {
    Rc::new(move |_, _, _| {
        let answer = answer.clone();
        Box::pin(async move { answer })
    })
}

impl Session {
    fn new() -> Self {
        Self {
            cwd: tempfile::tempdir().unwrap(),
            process: OwnedClaudeProcess::new(OwnedClaudeProcessOptions {
                agent_id: "claude".to_owned(),
                executable: stand_in(),
                cwd: None,
                remote: None,
                on_sdk_abort: None,
            }),
            abort: AbortController::new(),
            seen: Rc::default(),
            news: Rc::default(),
        }
    }

    fn options(&self, env: &[(&str, &str)]) -> SdkOptions {
        let mut variables = object(json!({ "PATH": std::env::var("PATH").unwrap() }));
        variables.extend(env.iter().map(|(k, v)| ((*k).to_owned(), Value::from(*v))));
        SdkOptions {
            plain: object(json!({
                "pathToClaudeCodeExecutable": stand_in(),
                "env": variables,
                "permissionMode": "default",
                "settingSources": [],
                "settings": {},
                "settingsDelivery": "argv",
                "systemPrompt": { "type": "preset", "preset": "claude_code" },
                "strictMcpConfig": true,
            })),
            hooks: IndexMap::from([(
                "PreToolUse",
                vec![HookMatcher {
                    matcher: None,
                    blocks_on_failure: true,
                    hooks: vec![answering(json!({}))],
                }],
            )]),
            can_use_tool: Rc::new(|_, _, _, _| Box::pin(async { json!({ "behavior": "allow" }) })),
            dialogs: None,
            mcp_servers: IndexMap::new(),
            abort: self.abort.signal(),
            process: self.process.clone(),
        }
    }

    /// Starts a session, with its folder and id.
    fn query(&self, mut options: SdkOptions) -> Query {
        options
            .plain
            .insert("cwd".to_owned(), self.cwd().to_str().unwrap().into());
        options
            .plain
            .insert("sessionId".to_owned(), "2f0c7f0e-6f0f-4c0e-9d3b-0a5c1f6a7b8c".into());
        self.heard(query(&adapter_program(), options))
    }

    fn heard(&self, q: Query) -> Query {
        let (seen, news) = (self.seen.clone(), self.news.clone());
        q.listen(Rc::new(move |event| {
            seen.borrow_mut().push(event);
            news.notify_waiters();
        }));
        q
    }

    fn cwd(&self) -> &Path {
        self.cwd.path()
    }

    async fn until(&self, matches: impl Fn(&QueryEvent) -> bool) -> QueryEvent {
        loop {
            let news = self.news.notified();
            if let Some(event) = self.seen.borrow().iter().find(|e| matches(e)) {
                return event.clone();
            }
            news.await;
        }
    }

    async fn ended(&self) -> QueryEvent {
        self.until(|e| !matches!(e, QueryEvent::Message(_))).await
    }

    /// The text Claude ended the turn with.
    async fn turn(&self) -> String {
        self.until(|e| matches!(e, QueryEvent::Message(m) if m["type"] == "result"))
            .await;
        let seen = self.seen.take();
        let said = seen.iter().rev().find_map(|e| match e {
            QueryEvent::Message(m) if m["type"] == "assistant" => m["message"]["content"]
                .as_array()?
                .iter()
                .rev()
                .find_map(|c| c["text"].as_str()),
            _ => None,
        });
        said.unwrap_or_default().to_owned()
    }

    async fn close(&self, q: &Query) {
        q.close();
        self.process.exited().await;
    }
}

fn prompt(q: &Query, said: &str) {
    q.prompt(json!({
        "type": "user",
        "parent_tool_use_id": null,
        "message": { "role": "user", "content": said },
    }));
}

#[test]
fn carries_a_turn_with_the_hooks_and_the_permissions_answer() {
    run(async {
        let s = Session::new();
        let asked = Rc::new(RefCell::new(Vec::new()));
        let mut options = s.options(&[]);
        let hook: HookCallback = Rc::new({
            let asked = asked.clone();
            move |input, id, _| {
                asked.borrow_mut().push(json!([input["tool_name"], id.is_some()]));
                Box::pin(async { json!({}) })
            }
        });
        options.hooks["PreToolUse"][0].hooks = vec![hook];
        options.can_use_tool = Rc::new({
            let asked = asked.clone();
            move |tool, input, context, _| {
                asked
                    .borrow_mut()
                    .push(json!([tool, input, context["toolUseID"].is_string()]));
                Box::pin(async { json!({ "behavior": "deny", "message": "not this one" }) })
            }
        });
        let q = s.query(options);
        assert!(q.initialization_result().await.unwrap()["models"].is_array());
        assert_eq!(s.process.pid().is_some(), s.process.spawned());
        prompt(
            &q,
            r#"call {"name":"Read","input":{"file_path":"/etc/hostname"},"asks":true}"#,
        );
        let said = text::parse(&s.turn().await).unwrap();
        assert_eq!(said["ran"], "deny");
        assert_eq!(said["answer"]["message"], "not this one");
        assert_eq!(
            *asked.borrow(),
            [
                json!(["Read", true]),
                json!(["Read", { "file_path": "/etc/hostname" }, true])
            ]
        );
        q.end_prompts();
        assert_eq!(s.ended().await, QueryEvent::End);
        s.close(&q).await;
    });
}

struct Notes(RefCell<Vec<Value>>);

#[async_trait(?Send)]
impl SdkMcpTools for Notes {
    async fn list(&self, _params: Option<Value>, _signal: AbortSignal) -> Result<Value, McpError> {
        Ok(json!({ "tools": [] }))
    }

    async fn call(&self, params: Value, _signal: AbortSignal) -> Result<Value, McpError> {
        let bad = params["name"] == "bad";
        self.0.borrow_mut().push(params);
        if bad {
            return Err(McpError {
                code: -32001,
                message: "refused here".to_owned(),
                data: Some(json!({ "why": "a test" })),
            });
        }
        Ok(json!({ "content": [{ "type": "text", "text": "from the daemon" }] }))
    }
}

#[test]
fn answers_an_in_process_mcp_servers_requests_errors_included() {
    run(async {
        let s = Session::new();
        let notes = Rc::new(Notes(RefCell::default()));
        let mut options = s.options(&[]);
        options.hooks["PreToolUse"][0].hooks = vec![answering(
            json!({ "hookSpecificOutput": { "permissionDecision": "allow" } }),
        )];
        let server = SdkMcpServer {
            name: "notes".to_owned(),
            version: "0".to_owned(),
            instructions: None,
            tools: notes.clone(),
        };
        options.mcp_servers.insert("notes".to_owned(), server);
        let q = s.query(options);
        prompt(&q, r#"mcpcall {"server":"notes","name":"add","arguments":{"n":1}}"#);
        assert_eq!(
            text::parse(&s.turn().await).unwrap(),
            json!({ "result": { "content": [{ "type": "text", "text": "from the daemon" }] } })
        );
        prompt(&q, r#"mcpcall {"server":"notes","name":"bad"}"#);
        let error = &text::parse(&s.turn().await).unwrap()["result"]["mcp_response"]["error"];
        assert_eq!(
            *error,
            json!({ "code": -32001, "message": "refused here", "data": { "why": "a test" } })
        );
        assert_eq!(notes.0.borrow()[0]["arguments"], json!({ "n": 1 }));
        s.close(&q).await;
    });
}

#[test]
fn carries_more_than_a_pipe_and_the_window_hold_both_ways() {
    run(async {
        let s = Session::new();
        let q = s.query(s.options(&[]));
        let long = format!("hello {}", "x".repeat(1_500_000));
        prompt(&q, &long);
        assert!(
            s.turn().await == format!("you said: {long}"),
            "the text came back changed"
        );
        s.close(&q).await;
    });
}

#[test]
fn a_message_is_heard_before_what_claude_asks_after_it() {
    run(async {
        let s = Session::new();
        let mut options = s.options(&[]);
        let hook: HookCallback = Rc::new({
            let seen = s.seen.clone();
            move |_, id, _| {
                let id = id.unwrap();
                let told = seen
                    .borrow()
                    .iter()
                    .any(|e| matches!(e, QueryEvent::Message(m) if m["message"]["content"][0]["id"] == id.as_str()));
                Box::pin(async move {
                    if told {
                        json!({})
                    } else {
                        panic!("asked about a call not yet shown")
                    }
                })
            }
        });
        options.hooks["PreToolUse"][0].hooks = vec![hook];
        let q = s.query(options);
        prompt(&q, r#"call {"name":"Bash","input":{"command":"true"}}"#);
        s.turn().await;
        s.close(&q).await;
    });
}

/// A `canUseTool` that never answers, and what its signal says.
fn hanging(asked: Resolver<()>, called_off: Resolver<()>) -> CanUseTool {
    Rc::new(move |_, _, _, signal| {
        asked.resolve(());
        let called_off = called_off.clone();
        Box::pin(async move {
            signal.wait().await;
            called_off.resolve(());
            json!({ "behavior": "deny", "message": "stopped", "interrupt": true })
        })
    })
}

#[test]
fn aborting_the_query_calls_off_what_claude_still_asks() {
    run(async {
        let s = Session::new();
        let (asked, ask) = Promise::with_resolver();
        let (called_off, calls_off) = Promise::with_resolver();
        let mut options = s.options(&[]);
        options.can_use_tool = hanging(ask, calls_off);
        let q = s.query(options);
        prompt(&q, r#"call {"name":"Bash","input":{"command":"true"},"asks":true}"#);
        asked.await;
        s.abort.abort_default();
        called_off.await;
        s.ended().await;
        s.close(&q).await;
    });
}

#[test]
fn parks_a_spare_and_binds_it_to_a_session() {
    run(async {
        let s = Session::new();
        let spare = prewarm(&adapter_program(), s.options(&[]), Duration::from_secs(20))
            .await
            .unwrap();
        assert!(s.process.spawned());
        let claim = object(json!({ "cwd": s.cwd(), "permissionMode": "default" }));
        let q = s.heard(spare.claim(ClaimOptions(claim.clone())).unwrap());
        let claimed = spare.claimed().await.unwrap();
        assert!(!claimed.session_id.is_empty());
        assert_eq!(Path::new(&claimed.cwd), s.cwd().canonicalize().unwrap());
        assert!(spare.claim(ClaimOptions(claim)).is_err(), "a spare is claimed once");
        prompt(&q, "hello");
        assert_eq!(s.turn().await, "you said: hello");
        spare.close();
        s.process.exited().await;
    });
}

#[test]
fn names_why_a_claim_was_refused_and_only_that() {
    run(async {
        let s = Session::new();
        let options = s.options(&[("STAND_IN_REFUSE_CLAIM", "cwd_not_found")]);
        let spare = prewarm(&adapter_program(), options, Duration::from_secs(20))
            .await
            .unwrap();
        let claim = object(json!({ "cwd": s.cwd(), "permissionMode": "default" }));
        let _q = spare.claim(ClaimOptions(claim)).unwrap();
        assert_eq!(
            spare.claimed().await.unwrap_err().code.as_deref(),
            Some("cwd_not_found")
        );
        spare.close();
        s.process.exited().await;
    });
}

#[test]
fn an_adapter_that_dies_ends_the_query_and_claude_loses_its_input() {
    run(async {
        let s = Session::new();
        let pid_file = s.cwd().join("adapter");
        // The adapter itself, with its pid told first.
        let program = ClaudeAdapterProgram {
            args: [
                "--import".into(),
                format!(
                    "data:text/javascript,import{{writeFileSync}}from'node:fs';writeFileSync({:?},String(process.pid))",
                    pid_file.to_str().unwrap()
                ),
            ]
            .into_iter()
            .chain(adapter_program().args)
            .collect(),
            ..adapter_program()
        };
        let (asked, ask) = Promise::with_resolver();
        let (called_off, calls_off) = Promise::with_resolver();
        let mut options = s.options(&[]);
        options.can_use_tool = hanging(ask, calls_off);
        options.plain.insert("cwd".to_owned(), s.cwd().to_str().unwrap().into());
        let q = s.heard(query(&program, options));
        prompt(&q, r#"call {"name":"Bash","input":{"command":"true"},"asks":true}"#);
        asked.await;
        let usage = orrery_base::spawn({
            let q = q.clone();
            async move { q.supported_commands().await }
        });
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        assert!(
            std::process::Command::new("kill")
                .args(["-9", &pid])
                .status()
                .unwrap()
                .success()
        );
        assert!(matches!(s.ended().await, QueryEvent::Failed(e) if e.code.is_none()));
        called_off.await;
        let _ = usage.await.unwrap();
        assert!(q.interrupt().await.is_err());
        s.process.exited().await;
    });
}

/// The SDK starts Claude Code in the turn it is asked for a query. The adapter has to start first, and
/// whoever closes the query meanwhile is told that no Claude Code is left.
#[test]
fn a_query_closed_before_its_adapter_runs_starts_no_claude_code() {
    run(async {
        let s = Session::new();
        let log = s.cwd().join("stand-in.log");
        let q = s.query(s.options(&[("STAND_IN_LOG", log.to_str().unwrap())]));
        q.close();
        s.ended().await;
        assert!(!s.process.spawned());
        assert!(!log.exists());
    });
}

#[test]
fn an_adapter_that_cannot_start_is_a_query_that_failed() {
    run(async {
        let s = Session::new();
        let program = ClaudeAdapterProgram {
            program: "/nowhere/node".into(),
            ..adapter_program()
        };
        let q = s.heard(query(&program, s.options(&[])));
        assert!(matches!(s.ended().await, QueryEvent::Failed(_)));
        assert!(q.initialization_result().await.is_err());
        assert!(!s.process.spawned());
        let spare = prewarm(&program, s.options(&[]), Duration::from_secs(1)).await;
        assert!(spare.is_err());
    });
}

#[test]
fn starts_only_the_checked_executable() {
    run(async {
        let s = Session::new();
        let mut options = s.options(&[]);
        options
            .plain
            .insert("pathToClaudeCodeExecutable".to_owned(), "/bin/true".into());
        let q = s.query(options);
        assert!(matches!(s.ended().await, QueryEvent::Failed(_)));
        assert!(!s.process.spawned());
        q.close();
    });
}

#[test]
fn signals_reach_claude_and_its_exit_is_seen() {
    run(async {
        let s = Session::new();
        let q = s.query(s.options(&[("STAND_IN_STUBBORN", "1")]));
        q.initialization_result().await.unwrap();
        s.process.kill(Signal::TERM);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!s.process.exit_observed(), "it goes on through SIGTERM");
        s.process.kill_group(Signal::KILL);
        s.process.exited().await;
        assert!(s.process.exit_observed());
        s.process.kill(Signal::KILL);
        s.ended().await;
        q.close();
    });
}
