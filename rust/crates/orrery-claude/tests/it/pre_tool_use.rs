//! Orrery's native tool hook on the Claude Agent SDK route, in process (#1123): the `PreToolUse` callback decides
//! every call as the ACP route's hook program does (Orrery's own files, the policy, then a call running outside the
//! workspace asks), every failure is an explicit deny, and with `diagnostics.toolCalls: keep` it records the ACP
//! hook's v1 telemetry line per decided call. From packages/agents/test/claude-sdk-hook-1123.test.ts.
//!
//! - Its four cases on the in-process telemetry by itself are in `telemetry`.
//! - A telemetry callback that throws has no Rust form, because the callback returns nothing. The case is held by the
//!   failure that is left: a store that keeps nothing of what the hook records.
//! - The proof that a revoked grant is gone (#704 on this route) is in `permissions`: a sidecar grant taken back is
//!   asked about again.
//! - `asks_no_judge_about_a_fetch_or_an_mcp_call_the_hook_did_not_see_in_the_workspace` is not in the TypeScript
//!   suite.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_base::{AbortSignal, OrreryError, json, silent_logger};
use orrery_claude::permission_bridge::{
    ClaudeSdkLiveTurn, ClaudeSdkPermissionBridge, ClaudeSdkPermissionBridgeOptions, denials,
};
use orrery_claude::tool_telemetry::InProcessHookTelemetry;
use orrery_contracts::agents::model::{PermissionDecision, PermissionPolicy};
use orrery_contracts::agents::{AgentSession, HookTelemetryConsumer, HookTelemetrySource, JudgeKinds, ProtectedPaths};
use orrery_guards::claude_pre_tool_hook::{
    ClaudeHookContext, ClaudePreToolFrame, check_claude_pre_tool, pre_tool_telemetry_line,
};
use orrery_js::json::{from_value, to_value};
use orrery_model::{HOOK_TELEMETRY_LINE_VERSION, HookTelemetryLine};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::judging::{FakeJudge, Says, Seen, Turn, allow_but, loading, prepared};
use crate::stand::{Stand, stand, turn};
use crate::support::agent;

/// One tool use as Claude Code reports it to its `PreToolUse` hook.
pub fn reported(tool: &str, input: &Value, cwd: &str, id: &str) -> Value {
    json!({
        "hook_event_name": "PreToolUse",
        "tool_name": tool,
        "tool_input": input,
        "tool_use_id": id,
        "session_id": "s",
        "transcript_path": "",
        "cwd": cwd,
    })
}

/// The answer to Claude's ask about one tool use.
pub async fn answered(bridge: &Rc<ClaudeSdkPermissionBridge>, tool: &str, input: &Value, id: &str) -> Value {
    let context = json!({ "toolUseID": id });
    bridge.can_use_tool(tool, input, &context, &AbortSignal::never()).await
}

/// The person's no, as Claude is told it.
fn declined(id: &str) -> Value {
    json!({ "behavior": "deny", "message": denials::DECLINED, "toolUseID": id })
}

fn allowed(id: &str, input: &Value) -> Value {
    json!({ "behavior": "allow", "updatedInput": input, "toolUseID": id })
}

/// What the hook told Claude Code to do; nothing when it leaves the call to Claude.
fn decision(answer: &Value) -> Option<&str> {
    answer["hookSpecificOutput"]["permissionDecision"].as_str()
}

fn permissions() -> Value {
    json!({
        "default": "allow",
        "rules": [
            { "match": { "kind": "execute" }, "decision": "ask" },
            { "match": { "kind": "edit", "titlePattern": "secrets/" }, "decision": "deny" },
        ],
    })
}

fn own_files(s: &Stand) -> ProtectedPaths {
    ProtectedPaths {
        no_access: vec![s.dir.join("orrery-private")],
        ..ProtectedPaths::default()
    }
}

/// The workspace, in a directory that also holds Orrery's own files.
fn workspace(s: &Stand) -> String {
    for dir in ["ws/src", "orrery-private"] {
        std::fs::create_dir_all(s.dir.join(dir)).unwrap();
    }
    s.dir.join("ws")
}

fn options(s: &Stand) -> ClaudeSdkPermissionBridgeOptions {
    let mut o = Rc::new(Turn::default()).bridge_in(&workspace(s));
    o.permissions = from_value(permissions()).unwrap();
    o.protected_paths = Some(own_files(s));
    o
}

type Lines = Rc<RefCell<Vec<HookTelemetryLine>>>;

/// The bridge, and the line of each call its hook decided.
fn recording(mut o: ClaudeSdkPermissionBridgeOptions) -> (Rc<ClaudeSdkPermissionBridge>, Lines) {
    let lines = Lines::default();
    let into = lines.clone();
    o.on_tool_call_telemetry = Some(Rc::new(move |line| into.borrow_mut().push(line)));
    (ClaudeSdkPermissionBridge::new(o), lines)
}

/// The rule that decided each call.
fn rules(lines: &Lines) -> Vec<String> {
    let lines = lines.borrow();
    lines.iter().map(|line| line.rule.clone().unwrap_or_default()).collect()
}

/// A line without what only differs by clock: when and how long.
fn stable(line: &HookTelemetryLine) -> Value {
    let mut line = to_value(line);
    let fields = line.as_object_mut().unwrap();
    fields.shift_remove("at");
    fields.shift_remove("latencyMs");
    line
}

/// The tool, the decision and the rule of each line.
fn decisions(lines: &[HookTelemetryLine]) -> Value {
    let decided = |line: &HookTelemetryLine| json!([line.tool, line.decision, line.rule]);
    lines.iter().map(decided).collect()
}

fn frame(tool: &str, input: Value, cwd: &str, id: &str) -> ClaudePreToolFrame {
    ClaudePreToolFrame {
        tool_name: tool.into(),
        tool_input: from_value(input).unwrap(),
        cwd: cwd.into(),
        tool_use_id: Some(id.into()),
        session_id: None,
    }
}

#[test]
fn records_the_acp_hooks_telemetry_line_for_each_call_decided_the_same_way() {
    stand(async |s| {
        let (bridge, lines) = recording(options(s));
        let ws = workspace(s);
        let source = json!({ "file_path": s.dir.join("ws/src/a.ts") });
        let secret = json!({ "file_path": s.dir.join("ws/secrets/k"), "content": "x" });
        let frames = [
            frame("Read", source.clone(), &ws, "t1"),
            frame("Bash", json!({ "command": "make test", "description": "d" }), &ws, "t2"),
            frame("Write", secret, &ws, "t3"),
            frame(
                "Read",
                json!({ "file_path": s.dir.join("orrery-private/store") }),
                &ws,
                "t4",
            ),
            frame("mcp__tools__touch", json!({ "path": "a" }), &ws, "t5"),
            frame("Read", source, s.dir.path(), "t6"),
        ];
        let context = ClaudeHookContext {
            agent_id: "claude-sdk".into(),
            permissions: from_value(permissions()).unwrap(),
            permission_files: Vec::new(),
            workspace_cwd: ws.clone(),
            additional_directories: Vec::new(),
            protected_paths: Some(own_files(s)),
            probe_key: None,
            telemetry: None,
            memory_tools: Vec::new(),
            peer_tools: Vec::new(),
        };
        let mut acp = Vec::new();
        for frame in frames {
            let input = Value::Object(frame.tool_input.clone());
            let id = frame.tool_use_id.as_deref().unwrap();
            bridge
                .pre_tool_use(&reported(&frame.tool_name, &input, &frame.cwd, id))
                .await;
            let verdict = check_claude_pre_tool(&context, &frame).await.unwrap();
            acp.push(pre_tool_telemetry_line(Some(frame), Ok(verdict), "x".into(), 0.0));
        }
        let lines = lines.borrow();
        assert_eq!(
            lines.iter().map(stable).collect::<Vec<_>>(),
            acp.iter().map(stable).collect::<Vec<_>>()
        );
        assert_eq!(
            decisions(&lines),
            json!([
                ["Read", "allow", "policy"],
                ["Bash", "ask", "policy"],
                ["Write", "deny", "policy"],
                ["Read", "deny", "protected"],
                ["mcp__tools__touch", "allow", "policy"],
                ["Read", "ask", "cwd-outside-workspace"],
            ])
        );
        for line in lines.iter() {
            assert_eq!(to_value(line)["v"], HOOK_TELEMETRY_LINE_VERSION);
            assert!(orrery_js::date::parse(&line.at).is_some(), "{}", line.at);
        }
    });
}

#[test]
fn denies_a_call_it_could_not_decide_and_records_the_failure_as_a_block() {
    stand(async |s| {
        let mut o = options(s);
        o.load_policy = Some(Rc::new(|| Box::pin(async { Err(OrreryError::plain("disk on fire")) })));
        let (bridge, lines) = recording(o);
        let call = reported("Read", &json!({ "file_path": "a" }), &workspace(s), "t1");
        assert_includes(
            &bridge.pre_tool_use(&call).await,
            json!({
                "hookSpecificOutput": {
                    "permissionDecision": "deny",
                    "permissionDecisionReason": denials::FAILED,
                },
            }),
        );
        let lines = lines.borrow();
        let blocked = json!({
            "v": HOOK_TELEMETRY_LINE_VERSION,
            "tool": "Read",
            "toolUseId": "t1",
            "input": { "file_path": "a" },
            "decision": "block",
            "rule": "hook-error",
            "hookError": "internal error",
        });
        assert_eq!(lines.iter().map(stable).collect::<Vec<_>>(), [blocked]);
        // The text of the failure goes nowhere Claude or the store can see.
        assert!(!format!("{lines:?}").contains("disk on fire"), "{lines:?}");
    });
}

#[test]
fn never_lets_a_telemetry_failure_change_an_answer() {
    stand(async |s| {
        let telemetry = InProcessHookTelemetry::default();
        telemetry.attach(Rc::new(|_| Box::pin(async { Err(OrreryError::plain("store gone")) })));
        let mut o = options(s);
        let into = telemetry.clone();
        o.on_tool_call_telemetry = Some(Rc::new(move |line| into.record(line)));
        let bridge = ClaudeSdkPermissionBridge::new(o);
        let secret = json!({ "file_path": s.dir.join("ws/secrets/k"), "content": "x" });
        for id in ["t1", "t2"] {
            let answer = bridge
                .pre_tool_use(&reported("Write", &secret, &workspace(s), id))
                .await;
            assert_eq!(decision(&answer), Some("deny"), "{answer}");
            assert_eq!(telemetry.drain().await.dropped, 1);
        }
    });
}

#[test]
fn asks_a_person_about_a_call_running_outside_the_workspace_though_a_rule_allows_it() {
    stand(async |s| {
        let seen = Rc::new(Seen::default());
        let mut o = options(s);
        o.ask_permission = seen.people(Some("reject"));
        let bridge = ClaudeSdkPermissionBridge::new(o);
        let input = json!({ "file_path": "a.ts" });
        let outside = bridge.pre_tool_use(&reported("Read", &input, s.dir.path(), "t1")).await;
        assert_eq!(decision(&outside), Some("ask"), "{outside}");
        assert_eq!(answered(&bridge, "Read", &input, "t1").await, declined("t1"));
        assert_eq!(seen.asked().len(), 1);
        // The same call in the workspace is the rule's to allow, and nobody is asked.
        let inside = reported("Read", &input, &workspace(s), "t2");
        assert_eq!(bridge.pre_tool_use(&inside).await, json!({}));
        assert_eq!(answered(&bridge, "Read", &input, "t2").await, allowed("t2", &input));
        assert_eq!(seen.asked().len(), 1);
    });
}

/// A bridge whose person declines whatever they are asked, under a policy and in a turn that the test may change.
struct Declining {
    bridge: Rc<ClaudeSdkPermissionBridge>,
    lines: Lines,
    people: Rc<Seen>,
    policy: Rc<RefCell<PermissionPolicy>>,
    turn: Rc<Cell<&'static str>>,
    ws: String,
}

impl Declining {
    fn new(s: &Stand, policy: PermissionPolicy) -> Self {
        let (people, policy, turn) = (
            Rc::new(Seen::default()),
            Rc::new(RefCell::new(policy)),
            Rc::new(Cell::new("turn-1")),
        );
        let (ws, now) = (workspace(s), turn.clone());
        let live = Rc::new(move || {
            Some(ClaudeSdkLiveTurn {
                id: now.get().into(),
                signal: AbortSignal::never(),
                step: None,
            })
        });
        let mut o = ClaudeSdkPermissionBridgeOptions::new("claude-sdk", "sess_x", &ws, live, silent_logger());
        o.protected_paths = Some(own_files(s));
        o.load_policy = Some(loading(&policy));
        o.ask_permission = people.people(Some("reject"));
        let (bridge, lines) = recording(o);
        Declining {
            bridge,
            lines,
            people,
            policy,
            turn,
            ws,
        }
    }

    /// The hook sees Claude read `a.ts` in `cwd`.
    async fn hook(&self, id: &str, cwd: &str) -> Value {
        self.bridge.pre_tool_use(&reported("Read", &a_file(), cwd, id)).await
    }

    /// Claude asks about reading `a.ts`.
    async fn ask(&self, id: &str) -> Value {
        answered(&self.bridge, "Read", &a_file(), id).await
    }

    fn asked(&self) -> usize {
        self.people.asked().len()
    }
}

fn a_file() -> Value {
    json!({ "file_path": "a.ts" })
}

fn allow_all() -> PermissionPolicy {
    allow_but(json!([]))
}

fn ask_all() -> PermissionPolicy {
    PermissionPolicy {
        default: PermissionDecision::Ask,
        ..allow_all()
    }
}

/// A call outside the workspace stays a person's to allow, through Claude's ask (#1316 review).
mod a_persons_to_allow {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn when_the_policy_asked_at_the_hook_and_allows_by_the_time_claude_asks() {
        stand(async |s| {
            let t = Declining::new(s, ask_all());
            assert_eq!(decision(&t.hook("t1", s.dir.path()).await), Some("ask"));
            t.policy.replace(allow_all());
            assert_eq!(t.ask("t1").await, declined("t1"));
            assert_eq!(t.asked(), 1);
        });
    }

    #[test]
    fn when_the_hook_never_saw_the_call_saw_other_input_or_saw_it_in_another_turn() {
        stand(async |s| {
            let t = Declining::new(s, allow_all());
            assert_eq!(t.ask("unseen").await, declined("unseen"));
            t.hook("t2", &t.ws).await;
            let other = json!({ "file_path": "b.ts" });
            assert_eq!(answered(&t.bridge, "Read", &other, "t2").await, declined("t2"));
            t.hook("t3", &t.ws).await;
            t.turn.set("turn-2");
            assert_eq!(t.ask("t3").await, declined("t3"));
            assert_eq!(t.asked(), 3);
            // The control: seen inside, in this turn, with this input, the rule allows it.
            t.hook("t4", &t.ws).await;
            assert_eq!(t.ask("t4").await, allowed("t4", &a_file()));
            assert_eq!(t.asked(), 3);
        });
    }

    #[test]
    fn when_the_hook_was_not_told_where_the_call_runs() {
        stand(async |s| {
            let t = Declining::new(s, allow_all());
            let mut nowhere = reported("Read", &a_file(), "", "t1");
            nowhere.as_object_mut().unwrap().shift_remove("cwd");
            let empty = reported("Read", &a_file(), "", "t2");
            for (id, call) in [("t1", nowhere), ("t2", empty)] {
                let answer = t.bridge.pre_tool_use(&call).await;
                assert_eq!(decision(&answer), Some("ask"), "{answer}");
                assert_eq!(t.ask(id).await, declined(id));
            }
            assert_eq!(t.asked(), 2);
            assert_eq!(rules(&t.lines), ["cwd-outside-workspace", "cwd-outside-workspace"]);
        });
    }

    #[test]
    fn when_the_ask_is_for_another_tool_than_the_hook_saw_under_that_id() {
        stand(async |s| {
            let t = Declining::new(s, allow_all());
            t.hook("t1", &t.ws).await;
            let other = answered(&t.bridge, "Write", &a_file(), "t1").await;
            assert_eq!(other, declined("t1"));
            assert_eq!(t.asked(), 1);
        });
    }

    #[test]
    fn for_a_second_ask_while_the_first_for_the_same_use_is_still_being_decided() {
        stand(async |s| {
            let t = Declining::new(s, allow_all());
            t.hook("t1", &t.ws).await;
            let (first, second) = tokio::join!(t.ask("t1"), t.ask("t1"));
            assert_eq!(first, allowed("t1", &a_file()));
            assert_eq!(second, declined("t1"));
            assert_eq!(t.asked(), 1);
        });
    }

    #[test]
    fn once_its_answer_is_settled_and_once_the_session_has_forgotten_it() {
        stand(async |s| {
            let t = Declining::new(s, allow_all());
            t.hook("t1", &t.ws).await;
            assert_eq!(t.ask("t1").await, allowed("t1", &a_file()));
            // The same use asked again is not covered by the hook's earlier look.
            assert_eq!(t.ask("t1").await, declined("t1"));
            assert_eq!(t.asked(), 1);
            t.hook("old", &t.ws).await;
            for n in 0..1024 {
                t.hook(&format!("n{n}"), &t.ws).await;
            }
            assert_eq!(t.ask("old").await, declined("old"));
            assert_eq!(t.ask("n1023").await, allowed("n1023", &a_file()));
            assert_eq!(t.asked(), 2);
        });
    }
}

#[test]
fn takes_the_sessions_additional_directories_as_the_workspace_too() {
    stand(async |s| {
        let extra = s.dir.join("extra");
        std::fs::create_dir(&extra).unwrap();
        let mut o = options(s);
        o.additional_directories = vec![extra.clone()];
        let (bridge, lines) = recording(o);
        let call = reported("Read", &json!({ "file_path": "a" }), &extra, "t1");
        assert_eq!(bridge.pre_tool_use(&call).await, json!({}));
        assert_eq!(rules(&lines), ["policy"]);
    });
}

#[test]
fn asks_no_judge_about_a_fetch_or_an_mcp_call_the_hook_did_not_see_in_the_workspace() {
    stand(async |s| {
        let docs = json!({
            "match": { "kind": "fetch" },
            "network": { "hosts": ["docs.example.com"] },
            "judge": { "criterion": "Reading public documentation." },
        });
        let touch = json!({
            "match": {},
            "mcp": { "server": "tools", "tool": "touch" },
            "judge": { "criterion": "Touching the tools server." },
        });
        let page = json!({ "url": "https://docs.example.com/guide", "prompt": "p" });
        for (rule, tool, input) in [
            (docs, "WebFetch", page),
            (touch, "mcp__tools__touch", json!({ "path": "a" })),
        ] {
            let (people, judge) = (Rc::new(Seen::default()), FakeJudge::new(Says::Allow));
            let mut o = options(s);
            o.permissions = from_value(json!({ "default": "ask", "rules": [rule] })).unwrap();
            o.ask_permission = people.people(Some("reject"));
            o.judge_permission = prepared();
            o.judge_kinds = JudgeKinds {
                network: judge.permission(),
                mcp: judge.permission(),
                ..JudgeKinds::default()
            };
            o.redact = Some(Rc::new(str::to_owned));
            o.mcp_server_names = vec!["tools".into()];
            let bridge = ClaudeSdkPermissionBridge::new(o);
            let ask = async |id: &str| {
                let context = json!({ "toolUseID": id, "mcpServer": { "name": "tools", "source": "sdk" } });
                let answer = bridge.can_use_tool(tool, &input, &context, &AbortSignal::never()).await;
                assert_eq!(answer, declined(id), "{tool}");
            };
            ask("unseen").await;
            bridge
                .pre_tool_use(&reported(tool, &input, s.dir.path(), "outside"))
                .await;
            ask("outside").await;
            assert_eq!(people.advice(), [None, None], "{tool}");
            assert_eq!(judge.calls(), 0, "{tool}");
            // The control: seen in the workspace, the same call is judged, and the person told.
            bridge
                .pre_tool_use(&reported(tool, &input, &workspace(s), "inside"))
                .await;
            ask("inside").await;
            let advice = people.advice().pop().flatten().expect("what the judge said");
            assert_eq!(&*advice.verdict, "covered", "{tool}");
            assert_eq!(judge.calls(), 1, "{tool}");
        }
    });
}

/// A session in the workspace under these rules, which keeps its tool-call telemetry or not.
async fn session(s: &Stand, keep: bool) -> Rc<dyn AgentSession> {
    let ws = workspace(s);
    s.open_with(&[], |o| {
        o.agent = agent(json!({ "cancelGraceMs": 2_000, "permissions": permissions() }));
        o.cwd = ws;
        o.tool_call_telemetry = keep;
    })
    .await
}

fn read_source(s: &Stand) -> String {
    let input = json!({ "file_path": s.dir.join("ws/src/a.ts") });
    format!("call {}", json!({ "name": "Read", "input": input }))
}

#[test]
fn offers_the_hooks_lines_as_hook_telemetry_when_kept_and_hands_the_last_ones_over_at_close() {
    stand(async |s| {
        let session = session(s, true).await;
        let telemetry = session.hook_telemetry().expect("the hook's telemetry");
        let got = Lines::default();
        let into = got.clone();
        let keeping: HookTelemetryConsumer = Rc::new(move |lines| {
            into.borrow_mut().extend(lines);
            Box::pin(async { Ok(()) })
        });
        telemetry.attach(keeping);
        turn(&session, &read_source(s)).await.unwrap();
        telemetry.drain().await;
        assert_eq!(decisions(&got.borrow()), json!([["Read", "allow", "policy"]]));
        let bash = json!({ "name": "Bash", "input": { "command": "ls" }, "cwd": s.dir.path() });
        turn(&session, &format!("call {bash}")).await.unwrap();
        session.close().await.unwrap();
        assert_eq!(
            decisions(&got.borrow()),
            json!([["Read", "allow", "policy"], ["Bash", "ask", "policy"]])
        );
    });
}

#[test]
fn closes_though_the_engines_consumer_never_answers() {
    stand(async |s| {
        let session = session(s, true).await;
        let telemetry = session.hook_telemetry().expect("the hook's telemetry");
        telemetry.attach(Rc::new(|_| Box::pin(std::future::pending())));
        turn(&session, &read_source(s)).await.unwrap();
        tokio::task::spawn_local(async move { telemetry.drain().await });
        let started = Instant::now();
        session.close().await.unwrap();
        session.closed().await;
        assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
    });
}

#[test]
fn offers_no_telemetry_by_default() {
    stand(async |s| {
        assert!(session(s, false).await.hook_telemetry().is_none());
    });
}
