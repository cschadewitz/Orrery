//! The owner's `tool.pre` hooks on the Claude Agent SDK route (#1939): asked in Orrery's in-process `PreToolUse`
//! callback, after the policy and only when it did not deny. A hook's deny stops the call with the hook named to
//! Claude; a hook's ask sends an allowed call to Claude's ask, where a person answers it, and the hooks are not
//! asked about it twice. From packages/agents/test/claude-sdk-tool-hooks-1939.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, ErrorCode, OrreryError, Result, json};
use orrery_claude::permission_bridge::{ClaudeSdkPermissionBridge, denials};
use orrery_claude::session::ClaudeSdkSessionOptions;
use orrery_contracts::agents::{
    PermissionInfo, ToolHookDecision, ToolHookEntry, ToolHookStricter, ToolHooks, ToolPreAnswer, ToolPreQuery,
};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::judging::{Seen, Turn};
use crate::stand::{Stand, answer, stand};
use crate::support::agent;

/// The owner's one hook, which keeps what it was asked about.
struct Guard {
    says: Option<ToolHookStricter>,
    asked: RefCell<Vec<String>>,
}

/// A hook that answers this, or fails.
fn guard(says: Option<ToolHookStricter>) -> Rc<Guard> {
    let asked = RefCell::default();
    Rc::new(Guard { says, asked })
}

/// How a decision names the hook that made it stricter.
fn named(decision: ToolHookStricter) -> Vec<ToolHookEntry> {
    vec![ToolHookEntry {
        hook_ref: "daemon/guard".into(),
        hook_id: "guard".into(),
        decision,
    }]
}

#[async_trait(?Send)]
impl ToolHooks for Guard {
    fn deadline_ms(&self) -> i64 {
        2_000
    }

    async fn tool_pre(&self, query: ToolPreQuery, _signal: AbortSignal) -> Result<ToolPreAnswer> {
        let asked = format!("{}:{}", query.call.tool, query.decision.as_str());
        self.asked.borrow_mut().push(asked);
        let says = self.says.ok_or_else(|| OrreryError::new(ErrorCode::Internal, "boom"))?;
        Ok(ToolPreAnswer {
            decision: match says {
                ToolHookStricter::Ask => ToolHookDecision::Ask,
                ToolHookStricter::Deny => ToolHookDecision::Deny,
            },
            hooks: Some(named(says)),
        })
    }
}

fn allow_fetch() -> Value {
    let fetch = json!({ "kind": "fetch", "titlePattern": r"^Fetch https://example\.com/" });
    json!({ "rules": [{ "match": fetch, "decision": "allow" }] })
}

fn fetched() -> Value {
    json!({ "url": "https://example.com/a", "prompt": "p" })
}

/// One fetch of Claude's in a session under these rules and this hook: whether it ran, and what the hook and the
/// ask answered.
async fn fetch(s: &Stand, rules: Value, guard: &Rc<Guard>, change: impl FnOnce(&mut ClaudeSdkSessionOptions)) -> Value {
    let session = s.open_with(&[], |o| {
        o.agent = agent(json!({ "cancelGraceMs": 2_000, "permissions": rules }));
        o.tool_hooks = Some(guard.clone());
        change(o);
    });
    let call = json!({ "name": "WebFetch", "input": fetched(), "asks": true });
    answer(&session.await, &format!("call {call}")).await
}

/// The hook's deny in `PreToolUse`: the tool never ran, and Claude never asked.
fn denied() -> Value {
    json!({ "ran": "denied", "answer": null })
}

#[test]
fn a_hooks_deny_on_an_allowed_call_stops_it_names_the_hook_and_asks_nobody() {
    stand(async |s| {
        let (seen, guard) = (Rc::new(Seen::default()), guard(Some(ToolHookStricter::Deny)));
        let result = fetch(s, allow_fetch(), &guard, |o| {
            o.ask_permission = seen.people(Some("allow"));
            o.on_permission = seen.log();
        });
        assert_eq!(result.await, denied());
        assert!(seen.asked().is_empty());
        assert_eq!(*guard.asked.borrow(), ["WebFetch:allow"]);
        let by_the_hook = |info: &PermissionInfo| {
            let hooks = info.rule.as_ref().and_then(|rule| rule.hooks.clone());
            info.decision == "gate:deny:hook" && hooks == Some(named(ToolHookStricter::Deny))
        };
        assert!(seen.infos().iter().any(by_the_hook), "{:?}", seen.infos());
    });
}

#[test]
fn a_hooks_ask_sends_an_allowed_call_to_a_person_once_and_the_hook_is_asked_once() {
    stand(async |s| {
        let (seen, guard) = (Rc::new(Seen::default()), guard(Some(ToolHookStricter::Ask)));
        let result = fetch(s, allow_fetch(), &guard, |o| {
            o.ask_permission = seen.people(Some("allow"))
        })
        .await;
        assert_includes(&result["answer"], json!({ "hook": "ask", "behavior": "allow" }));
        assert_eq!(result["answer"].get("updatedPermissions"), None);
        assert_eq!(seen.asked().len(), 1);
        assert_eq!(*guard.asked.borrow(), ["WebFetch:allow"]);
    });
}

#[test]
fn a_policy_deny_runs_no_hook() {
    stand(async |s| {
        let guard = guard(None);
        let deny_fetch = json!({ "rules": [{ "match": { "kind": "fetch" }, "decision": "deny" }] });
        assert_eq!(fetch(s, deny_fetch, &guard, |_| {}).await, denied());
        assert!(guard.asked.borrow().is_empty());
    });
}

#[test]
fn a_hook_that_fails_denies() {
    stand(async |s| {
        assert_eq!(fetch(s, allow_fetch(), &guard(None), |_| {}).await, denied());
    });
}

#[test]
fn tells_claude_which_hook_denied_by_id_only() {
    stand(async |s| {
        let mut options = Rc::new(Turn::default()).bridge(s);
        options.permissions = agent(json!({ "permissions": allow_fetch() })).permissions;
        options.tool_hooks = Some(guard(Some(ToolHookStricter::Deny)));
        let bridge = ClaudeSdkPermissionBridge::new(options);
        let call = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "WebFetch",
            "tool_input": fetched(),
            "tool_use_id": "t1",
            "cwd": s.dir.path(),
        });
        assert_includes(
            &bridge.pre_tool_use(&call).await,
            json!({
                "hookSpecificOutput": {
                    "permissionDecision": "deny",
                    "permissionDecisionReason": format!("{} (hook guard)", denials::HOOK),
                },
            }),
        );
    });
}
