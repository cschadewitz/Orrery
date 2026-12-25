//! Orrery roles as Claude subagents (#1141). From packages/agents/test/claude-sdk-subagents-1141.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{AbortSignal, ErrorCode, Result, json, silent_logger};
use orrery_claude::permission_bridge::{
    CLAUDE_SDK_UNATTRIBUTED, ClaudeSdkLiveTurn, ClaudeSdkPermissionBridge, ClaudeSdkPermissionBridgeOptions,
    ClaudeSdkSubagentPolicy, ClaudeSdkSubagents,
};
use orrery_claude::session::ClaudeSdkSessionOptions;
use orrery_contracts::acp::{RequestPermissionRequest, StopReason};
use orrery_contracts::agents::model::{ConfiguredPermissionPolicy, PermissionDecision, PermissionPolicy};
use orrery_contracts::agents::{AgentSession, OpenSessionSubagent, PermissionInfo, SubagentTaskStatus};
use orrery_js::json::{from_value, to_value};
use orrery_mcp::{McpRelayCall, McpRelayContext, McpRelayRequest};
use orrery_testkit::until;
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::stand::{Heard, Stand, answer, begin, fails_as, stand};
use crate::support::agent;

fn allow_fetch() -> Value {
    let rule = json!({ "kind": "fetch", "titlePattern": r"^Fetch https://example\.com/" });
    json!({ "rules": [{ "match": rule, "decision": "allow" }] })
}

fn deny_fetch() -> Value {
    json!({ "rules": [{ "match": { "kind": "fetch" }, "decision": "deny" }] })
}

fn no_rules() -> Value {
    json!({ "rules": [] })
}

fn policy(rules: Value) -> ConfiguredPermissionPolicy {
    from_value(rules).unwrap()
}

fn reviewer(rules: Value) -> OpenSessionSubagent {
    OpenSessionSubagent {
        role: "reviewer".into(),
        agent_id: "review-agent".into(),
        permissions: policy(rules),
        description: "Reviews a change".into(),
        prompt: "You review changes.".into(),
        tools: Some(vec!["Read".into(), "WebFetch".into()]),
        model: Some("sonnet".into()),
        background: None,
    }
}

struct Opened {
    session: Rc<dyn AgentSession>,
    asked: Rc<RefCell<Vec<RequestPermissionRequest>>>,
    decisions: Decisions,
}

type Decisions = Rc<RefCell<Vec<(String, Option<String>)>>>;

fn deciding(into: &Decisions) -> Rc<dyn Fn(PermissionInfo)> {
    let into = into.clone();
    Rc::new(move |info| into.borrow_mut().push((info.decision, info.subagent)))
}

impl Opened {
    fn last(&self) -> (String, Option<String>) {
        self.decisions.borrow().last().unwrap().clone()
    }

    fn asks(&self) -> usize {
        self.asked.borrow().len()
    }
}

/// A session whose own agent allows the fetch, with a person who refuses whatever is asked.
async fn try_open(s: &Stand, change: impl FnOnce(&mut ClaudeSdkSessionOptions)) -> Result<Opened> {
    let asked: Rc<RefCell<Vec<RequestPermissionRequest>>> = Rc::default();
    let decisions = Decisions::default();
    let into = asked.clone();
    let session = s
        .try_open(&[], |o| {
            o.agent = agent(json!({ "cancelGraceMs": 2_000, "permissions": allow_fetch() }));
            o.ask_permission = Some(Rc::new(move |request, _, _| {
                into.borrow_mut().push(request);
                Box::pin(async { Ok(Some("reject".to_owned())) })
            }));
            o.on_permission = Some(deciding(&decisions));
            change(o);
        })
        .await?;
    Ok(Opened {
        session,
        asked,
        decisions,
    })
}

async fn open(s: &Stand, roles: Vec<OpenSessionSubagent>) -> Opened {
    try_open(s, |o| o.subagents = roles).await.unwrap()
}

fn fetch_call() -> Value {
    json!({ "name": "WebFetch", "input": { "url": "https://example.com/a", "prompt": "p" }, "asks": true })
}

async fn via_subagent(opened: &Opened, role: &str, attribution: Option<&str>) -> Value {
    let mut call = json!({ "role": role, "call": fetch_call() });
    if let Some(attribution) = attribution {
        call["attribution"] = json!(attribution);
    }
    answer(&opened.session, &format!("subagent {call}")).await
}

#[test]
fn gives_claude_code_each_role_as_a_subagent_with_its_prompt_tools_and_model() {
    stand(async |s| {
        let planner = OpenSessionSubagent {
            role: "planner".into(),
            background: Some(true),
            tools: None,
            model: None,
            ..reviewer(no_rules())
        };
        let opened = open(s, vec![reviewer(no_rules()), planner]).await;
        assert_eq!(
            via_subagent(&opened, "reviewer", None).await["agents"],
            json!({
                "reviewer": {
                    "description": "Reviews a change",
                    "prompt": "You review changes.",
                    "tools": ["Read", "WebFetch"],
                    "model": "sonnet",
                },
                "planner": {
                    "description": "Reviews a change",
                    "prompt": "You review changes.",
                    "background": true,
                },
            })
        );
    });
}

#[test]
fn holds_a_reviewer_subagents_calls_to_the_reviewers_rules_and_asks_under_its_name() {
    stand(async |s| {
        // The session agent allows the fetch; the reviewer's agent has no rule for it, so it is asked.
        let opened = open(s, vec![reviewer(no_rules())]).await;
        assert_eq!(via_subagent(&opened, "reviewer", None).await["ran"], "deny");
        assert_eq!(opened.asks(), 1);
        let call = to_value(&opened.asked.borrow()[0].tool_call);
        let title = call["title"].as_str().unwrap();
        assert!(title.starts_with("reviewer: Fetch https://example.com/a"), "{title}");
        assert_eq!(call["_meta"]["claudeAgentSdk"]["subagentRole"], "reviewer");
        assert_eq!(opened.last(), ("ask:reject_once".into(), Some("reviewer".into())));

        // The same call from the main thread follows the session agent's rules: allowed, nobody asked.
        let main = answer(&opened.session, &format!("call {}", fetch_call())).await;
        assert_eq!(main["ran"], "allow");
        assert_eq!(opened.asks(), 1);
        assert_eq!(opened.last(), ("allow".into(), None));
    });
}

#[test]
fn denies_what_the_reviewers_rules_deny_before_claude_code_asks() {
    stand(async |s| {
        let opened = open(s, vec![reviewer(deny_fetch())]).await;
        assert_eq!(via_subagent(&opened, "reviewer", None).await["ran"], "denied");
        assert_eq!(opened.asks(), 0);
        assert_eq!(opened.last(), ("gate:deny".into(), Some("reviewer".into())));
    });
}

#[test]
fn never_lets_a_role_widen_what_the_session_agents_rules_allow() {
    stand(async |s| {
        let opened = try_open(s, |o| {
            o.agent = agent(json!({ "cancelGraceMs": 2_000, "permissions": deny_fetch() }));
            o.subagents = vec![reviewer(allow_fetch())];
        })
        .await
        .unwrap();
        assert_eq!(via_subagent(&opened, "reviewer", None).await["ran"], "denied");
        assert_eq!(opened.asks(), 0);
    });
}

#[test]
fn holds_any_other_subagent_to_the_session_agents_rules_alone() {
    stand(async |s| {
        let opened = open(s, vec![reviewer(deny_fetch())]).await;
        assert_eq!(via_subagent(&opened, "general-purpose", None).await["ran"], "allow");
        assert_eq!(opened.asks(), 0);
        assert_eq!(opened.last(), ("allow".into(), None));
    });
}

#[test]
fn holds_a_caller_it_cannot_place_to_every_roles_rules_never_the_broader_policy() {
    // The session agent allows the fetch; the reviewer's rules deny it. A role subagent is running each time,
    // so an unplaced call may be the reviewer's.
    stand(async |s| {
        for attribution in ["none", "unknown", "mismatch"] {
            let planner = OpenSessionSubagent {
                role: "planner".into(),
                ..reviewer(no_rules())
            };
            let opened = open(s, vec![reviewer(deny_fetch()), planner]).await;
            let ran = via_subagent(&opened, "reviewer", Some(attribution)).await;
            assert_eq!(ran["ran"], "denied", "{attribution}");
            assert_eq!(opened.asks(), 0, "{attribution}");
            let (decision, subagent) = opened.last();
            assert_eq!(subagent.as_deref(), Some("unattributed"), "{attribution}");
            assert!(decision.contains("deny"), "{attribution}: {decision}");
        }
    });
}

#[test]
fn never_runs_orrerys_own_read_beside_roles_it_could_not_hold_to_their_rules() {
    stand(async |s| {
        let refused = try_open(s, |o| {
            o.subagents = vec![reviewer(deny_fetch())];
            o.orrery_read = true;
        });
        let says = "cannot hold a role subagent's read";
        fails_as(refused.await.map(|_| ()), ErrorCode::NotSupported, says);
    });
}

#[test]
fn stops_one_background_subagent_and_leaves_the_turn_that_started_it_running() {
    stand(async |s| {
        let background = OpenSessionSubagent {
            background: Some(true),
            ..reviewer(no_rules())
        };
        let session = open(s, vec![background]).await.session;
        let subagents = session.subagents().unwrap();
        let heard = Heard::of(&session);
        let turn = begin(&session, "bgsub reviewer");
        let running = || {
            subagents
                .tasks()
                .iter()
                .any(|t| t.status == SubagentTaskStatus::Running)
        };
        until(running).await;
        let [task] = &subagents.tasks()[..] else {
            panic!("one task")
        };
        assert_eq!((task.role.as_str(), task.background), ("reviewer", true));
        let unknown = subagents.stop("task-nobody-started").await;
        fails_as(unknown, ErrorCode::RunState, "");
        subagents.stop(&task.task_id).await.unwrap();
        // The turn was still running, and goes on to end by itself.
        assert_eq!(turn.await.unwrap().stop_reason, StopReason::EndTurn);
        assert_eq!(heard.last(), "the turn went on after the subagent stopped");
        let [stopped] = &subagents.tasks()[..] else {
            panic!("one task")
        };
        assert_eq!(
            (&stopped.task_id, stopped.status),
            (&task.task_id, SubagentTaskStatus::Stopped)
        );
        fails_as(subagents.stop(&task.task_id).await, ErrorCode::RunState, "");
    });
}

#[test]
fn refuses_roles_it_cannot_define_as_asked_before_anything_starts() {
    stand(async |s| {
        let named = |role: &str, prompt: &str| OpenSessionSubagent {
            role: role.into(),
            prompt: prompt.into(),
            ..reviewer(no_rules())
        };
        for (roles, says) in [
            (vec![named("--agents", "p")], "letters, digits"),
            (vec![named("reviewer", "p"), named("reviewer", "p")], "defined twice"),
            (vec![named("reviewer", " ")], "needs a prompt"),
        ] {
            let refused = try_open(s, |o| o.subagents = roles).await;
            fails_as(refused.map(|_| ()), ErrorCode::ConfigInvalid, says);
        }
    });
}

#[test]
fn has_no_subagents_when_no_role_is_defined() {
    stand(async |s| assert!(open(s, Vec::new()).await.session.subagents().is_none()));
}

/// The MCP relay's final authorization (#1141 review): with roles active, a relayed call no hook or ask bound
/// to a caller is held to every role's rules too. A relay call of the test's own stands in for the tool
/// dispatch; nothing is sent to a server.
fn relay_bridge(s: &Stand, with_roles: bool) -> (Rc<ClaudeSdkPermissionBridge>, Decisions) {
    let decisions = Decisions::default();
    let live = Rc::new(|| {
        Some(ClaudeSdkLiveTurn {
            id: "turn-1".into(),
            signal: AbortSignal::never(),
            step: None,
        })
    });
    let mut o = ClaudeSdkPermissionBridgeOptions::new("claude-sdk", "sess_x", s.dir.path(), live, silent_logger());
    o.permissions = policy(json!({ "default": "allow", "rules": [] }));
    let allow_all = PermissionPolicy {
        default: PermissionDecision::Allow,
        ..PermissionPolicy::default()
    };
    o.load_policy = Some(Rc::new(move || {
        let loaded = allow_all.clone();
        Box::pin(async move { Ok(loaded) })
    }));
    o.on_permission = Some(deciding(&decisions));
    if with_roles {
        let deny_touch = json!({ "rules": [{ "match": { "titlePattern": "^tools: touch$" }, "decision": "deny" }] });
        let role = ClaudeSdkSubagentPolicy {
            role: "reviewer".into(),
            agent_id: "review-agent".into(),
            permissions: policy(deny_touch),
        };
        o.subagents = Some(ClaudeSdkSubagents {
            roles: IndexMap::from([("reviewer".to_owned(), Rc::new(role))]),
            task_type: Rc::new(|_| None),
            role_running: Rc::new(|| false),
        });
    }
    (ClaudeSdkPermissionBridge::new(o), decisions)
}

fn touch() -> McpRelayCall {
    McpRelayCall {
        server: "tools".into(),
        request: McpRelayRequest::ToolsCall {
            tool: "touch".into(),
            arguments: Some(json!({})),
        },
        local: false,
    }
}

fn unbound() -> Option<McpRelayContext> {
    Some(McpRelayContext {
        tool_use_id: Some("toolu_unbound".into()),
    })
}

#[test]
fn holds_a_relayed_call_with_no_bound_caller_to_every_roles_rules_and_logs_it_unattributed() {
    stand(async |s| {
        let (bridge, decisions) = relay_bridge(s, true);
        for context in [unbound(), None] {
            let refused = bridge.authorize_mcp(touch(), AbortSignal::never(), context).await;
            let refused = refused.map(|_| ()).unwrap_err();
            assert!(refused.message().contains("policy denies"), "{refused:?}");
        }
        let denied = ("mcp:denied".to_owned(), Some(CLAUDE_SDK_UNATTRIBUTED.to_owned()));
        assert_eq!(decisions.take(), [denied.clone(), denied]);
    });
}

#[test]
fn allows_the_same_relayed_call_when_the_session_has_no_roles() {
    stand(async |s| {
        let (bridge, decisions) = relay_bridge(s, false);
        let dispatch = bridge.authorize_mcp(touch(), AbortSignal::never(), unbound()).await;
        dispatch.unwrap().dispatch().unwrap();
        assert_eq!(decisions.take(), [("mcp:allow".to_owned(), None)]);
    });
}
