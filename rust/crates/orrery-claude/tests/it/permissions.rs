//! Orrery's permission policy on a Claude Agent SDK session (#1122): the `PreToolUse` hook and `canUseTool` decide
//! every tool call by Orrery's rules, people and answerer; an allow is for one call and never tells Claude to
//! remember it; a deny says why; an ask outside a live turn, or after the turn was cancelled, is denied and the tool
//! does not run. From packages/agents/test/claude-sdk-permissions-1122.test.ts.
//!
//! The stand-in's `call` script makes one tool use the way Claude Code does (hook first, then its own ask) and
//! reports the hook's decision and the permission answer.
//!
//! The TypeScript's input that throws when it is read has no Rust form, because a JSON value can always be read. A
//! patch the call's mapping refuses to read fails at the same place.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_base::{OrreryError, json, silent_logger};
use orrery_claude::permission_bridge::{
    CLAUDE_SDK_DECLINE_NOTE_LIMIT, ClaudeSdkPermissionBridge, ClaudeSdkPermissionBridgeOptions, denials,
};
use orrery_claude::session::ClaudeSdkSessionOptions;
use orrery_contracts::acp::{PermissionOptionKind, RequestPermissionRequest};
use orrery_contracts::agents::model::{PermissionDecision, PermissionPolicy};
use orrery_contracts::agents::{AgentSession, AskPermission, ProtectedPaths};
use orrery_guards::judged_lane::ReloadPolicy;
use orrery_js::json::from_value;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::judging::{Seen, Turn};
use crate::pre_tool_use::{answered, reported};
use crate::stand::{Held, People, Stand, answer, failure, stand, turn};
use crate::support::agent;

/// A session in `ws`, a directory of the stand's.
async fn open(s: &Stand, change: impl FnOnce(&mut ClaudeSdkSessionOptions)) -> Rc<dyn AgentSession> {
    std::fs::create_dir_all(s.dir.join("ws/src")).unwrap();
    s.open_with(&[], |o| {
        o.cwd = s.dir.join("ws");
        change(o);
    })
    .await
}

fn ruled(o: &mut ClaudeSdkSessionOptions, permissions: Value) {
    o.agent = agent(json!({ "cancelGraceMs": 2_000, "permissions": permissions }));
}

/// One tool use of Claude's: whether it ran, and what the hook and the ask answered.
async fn call(session: &Rc<dyn AgentSession>, call: &Value) -> Value {
    answer(session, &format!("call {call}")).await
}

fn fetched() -> Value {
    json!({ "url": "https://example.com/a", "prompt": "p" })
}

fn fetch() -> Value {
    json!({ "name": "WebFetch", "input": fetched(), "asks": true })
}

fn remove_build() -> Value {
    json!({ "name": "Bash", "input": { "command": "rm -rf build", "description": "d" } })
}

fn read(path: &str) -> Value {
    json!({ "name": "Read", "input": { "file_path": path } })
}

/// A read outside the workspace, which Claude asks about.
fn read_hostname() -> Value {
    let mut call = read("/etc/hostname");
    call["asks"] = json!(true);
    call
}

fn allow_example() -> Value {
    let example = json!({ "kind": "fetch", "titlePattern": r"^Fetch https://example\.com/" });
    json!({ "match": example, "decision": "allow" })
}

/// The hook's deny: the tool never ran, and Claude never asked.
fn denied() -> Value {
    json!({ "ran": "denied", "answer": null })
}

/// Claude asked because the hook told it to, and was told no, for this reason.
#[track_caller]
fn asked_and_told(result: &Value, message: &str) {
    assert_includes(
        &result["answer"],
        json!({ "hook": "ask", "behavior": "deny", "message": message }),
    );
}

fn option_kinds(request: &RequestPermissionRequest) -> Vec<PermissionOptionKind> {
    request.options.iter().map(|option| option.kind).collect()
}

/// What Claude said about its ask, as the person is shown it.
fn said_of(request: &RequestPermissionRequest) -> Value {
    request.tool_call.0["_meta"]["claudeAgentSdk"].clone()
}

#[test]
fn allows_a_call_its_rules_allow_for_this_call_only_no_updated_permissions_asked_again_next_time() {
    stand(async |s| {
        let seen = Rc::new(Seen::default());
        let session = open(s, |o| {
            ruled(o, json!({ "rules": [allow_example()] }));
            o.on_permission = seen.log();
        });
        let session = session.await;
        for _ in 0..2 {
            let result = call(&session, &fetch()).await;
            assert_eq!(result["ran"], "allow");
            // The hook leaves an allowed call to Claude; Claude's own ask reaches Orrery, every time.
            assert_includes(
                &result["answer"],
                json!({ "hook": null, "behavior": "allow", "updatedInput": fetched() }),
            );
            assert_eq!(result["answer"].get("updatedPermissions"), None);
        }
        assert_eq!(seen.decisions(), ["allow", "allow"]);
    });
}

#[test]
fn decides_each_call_by_the_policy_as_it_is_now_a_sidecar_grant_taken_back_is_asked_again() {
    stand(async |s| {
        let sidecar = |agents: Value| {
            let text = json!({ "agents": agents }).to_string();
            s.dir.write("orrery/orrery.permissions.json", &text)
        };
        let file = sidecar(json!({ "claude-sdk": { "rules": [allow_example()] } }));
        let people = Rc::new(Seen::default());
        let session = open(s, |o| {
            o.permission_files = vec![file.clone()];
            o.ask_permission = people.people(Some("reject"));
        });
        let session = session.await;
        assert_eq!(call(&session, &fetch()).await["ran"], "allow");
        assert!(people.asked().is_empty());
        sidecar(json!({}));
        // Now the default asks: the hook sends it to Claude's ask, and the person declines.
        asked_and_told(&call(&session, &fetch()).await, denials::DECLINED);
        assert_eq!(people.asked().len(), 1);
        // A fresh session decides afresh too.
        let fresh = open(s, |o| {
            o.permission_files = vec![file.clone()];
            o.ask_permission = Rc::new(Seen::default()).people(Some("allow"));
        });
        let result = call(&fresh.await, &fetch()).await;
        assert_includes(&result["answer"], json!({ "hook": "ask", "behavior": "allow" }));
    });
}

#[test]
fn asks_the_person_about_what_the_policy_asks_and_tells_the_model_when_they_decline() {
    stand(async |s| {
        let people = People::who(|request| match request.tool_call.kind() {
            Some("execute") => "reject",
            _ => "allow",
        });
        let session = open(s, |o| o.ask_permission = people.ask()).await;
        let bash = call(&session, &remove_build()).await;
        assert_eq!(bash["ran"], "deny");
        asked_and_told(&bash, denials::DECLINED);
        let outside = call(&session, &read_hostname()).await;
        assert_includes(&outside["answer"], json!({ "hook": "ask", "behavior": "allow" }));
        let requests = people.requests();
        assert_includes(
            &requests[0].tool_call,
            json!({
                "title": "rm -rf build",
                "kind": "execute",
                "rawInput": { "command": "rm -rf build", "description": "d" },
            }),
        );
        let once = [PermissionOptionKind::AllowOnce, PermissionOptionKind::RejectOnce];
        assert_eq!(option_kinds(&requests[0]), once);
        assert_includes(
            &requests[1].tool_call,
            json!({
                "title": "Read /etc/hostname",
                "kind": "read",
                "locations": [{ "path": "/etc/hostname" }],
            }),
        );
        let asked = people.asked.borrow();
        let [(_, first), (_, second)] = &asked[..] else {
            panic!("asked {} times", asked.len());
        };
        assert!(!first.is_empty());
        assert_ne!(first, second);
    });
}

/// A person who says this to every ask, with the next of these notes.
fn noting(says: &'static str, notes: Vec<String>) -> Option<AskPermission> {
    let notes = RefCell::new(notes.into_iter());
    Some(Rc::new(move |_, invocation, _| {
        let note = notes.borrow_mut().next().expect("another note");
        let tell = invocation.and_then(|invocation| invocation.on_answer_note);
        tell.expect("where a note goes")(&note);
        Box::pin(async { Ok(Some(says.to_owned())) })
    }))
}

#[test]
fn tells_the_model_the_persons_decline_note_marked_as_theirs_and_cut_to_its_limit() {
    stand(async |s| {
        let long = "x".repeat(CLAUDE_SDK_DECLINE_NOTE_LIMIT + 10);
        let notes = vec!["use make clean instead".into(), String::new(), long];
        let session = open(s, |o| o.ask_permission = noting("reject", notes)).await;
        let declined = denials::DECLINED;
        let cut = "x".repeat(CLAUDE_SDK_DECLINE_NOTE_LIMIT);
        for told in [
            format!("{declined} Their note: use make clean instead"),
            declined.to_owned(),
            format!("{declined} Their note: {cut}…"),
        ] {
            assert_eq!(call(&session, &remove_build()).await["answer"]["message"], told);
        }
        // A note with an allow is not told: only a decline says why.
        let notes = vec!["fine this once".into()];
        let allowing = open(s, |o| o.ask_permission = noting("allow", notes)).await;
        let result = call(&allowing, &fetch()).await;
        assert_eq!(result["answer"]["behavior"], "allow");
        assert!(!result.to_string().contains("fine this once"), "{result}");
    });
}

#[test]
fn sends_a_call_claude_would_run_by_itself_to_the_person_when_a_rule_asks_about_it() {
    stand(async |s| {
        let people = Rc::new(Seen::default());
        let ask = json!({ "match": { "kind": "read", "titlePattern": "^Read src/secret" }, "decision": "ask" });
        let session = open(s, |o| {
            ruled(o, json!({ "rules": [ask] }));
            o.ask_permission = people.people(Some("reject"));
        });
        // Claude does not ask here: its own rules would let a read in its working directory through.
        let secret = read(&s.dir.join("ws/src/secret.env"));
        let result = call(&session.await, &secret).await;
        assert_includes(
            &result,
            json!({ "ran": "deny", "answer": { "hook": "ask", "behavior": "deny" } }),
        );
        assert_eq!(people.asked(), ["Read src/secret.env"]);
        // Without the rule, the same read just runs.
        let plain = open(s, |_| {}).await;
        assert_eq!(call(&plain, &read(&s.dir.join("ws/src/a.ts"))).await["ran"], "ran");
    });
}

#[test]
fn denies_before_it_runs_what_the_policy_denies_and_orrerys_own_files_whatever_the_rules_say() {
    stand(async |s| {
        std::fs::create_dir(s.dir.join("orrery")).unwrap();
        let people = Rc::new(Seen::default());
        let session = open(s, |o| {
            let deny = json!({ "match": { "kind": "fetch" }, "decision": "deny" });
            ruled(o, json!({ "default": "allow", "rules": [deny] }));
            o.protected_paths = Some(ProtectedPaths {
                no_access: vec![s.dir.join("orrery")],
                ..ProtectedPaths::default()
            });
            o.ask_permission = people.people(Some("allow"));
        });
        let session = session.await;
        assert_eq!(call(&session, &fetch()).await, denied());
        let mut key = read(&s.dir.join("orrery/key"));
        key["asks"] = json!(true);
        assert_eq!(call(&session, &key).await, denied());
        // Recursive searches stay denied, whatever the policy.
        let search = json!({ "name": "Grep", "input": { "pattern": "x", "path": s.dir.join("ws") } });
        assert_eq!(call(&session, &search).await, denied());
        assert!(people.asked().is_empty());
    });
}

#[test]
fn shows_the_parent_tool_call_and_claudes_reason_on_a_subagents_ask() {
    stand(async |s| {
        let people = People::who(|_| "reject");
        let session = open(s, |o| o.ask_permission = people.ask()).await;
        let mut by_subagent = read_hostname();
        by_subagent["parent"] = json!("toolu_task_1");
        by_subagent["extra"] = json!({
            "agent_id": "agent-7",
            "decision_reason": "Path is outside allowed working directories\u{7}",
            "blocked_path": "/etc/hostname",
        });
        call(&session, &by_subagent).await;
        assert_eq!(
            said_of(&people.requests()[0]),
            json!({
                "toolName": "Read",
                "decisionReason": "Path is outside allowed working directories",
                "blockedPath": "/etc/hostname",
                "agentId": "agent-7",
                "parentToolCallId": "toolu_task_1",
            })
        );
    });
}

#[test]
fn tells_the_model_an_ask_nobody_answered_or_answered_with_no_offered_option_was_unanswered() {
    stand(async |s| {
        let log = Rc::new(Seen::default());
        for reply in [None, Some("allow-everything")] {
            let people = Rc::new(Seen::default());
            let session = open(s, |o| {
                o.ask_permission = people.people(reply);
                o.on_permission = log.log();
            });
            asked_and_told(&call(&session.await, &fetch()).await, denials::UNANSWERED);
            assert_eq!(people.asked().len(), 1);
        }
        assert_eq!(log.decisions(), ["ask:cancelled", "ask:cancelled"]);
    });
}

#[test]
fn offers_the_decline_first_when_claude_says_the_ask_must_default_to_no() {
    stand(async |s| {
        let people = People::who(|_| "reject");
        let session = open(s, |o| o.ask_permission = people.ask()).await;
        let mut careful = fetch();
        careful["extra"] = json!({ "default_to_no": true, "suppress_always_allow_rule": true });
        call(&session, &careful).await;
        let request = &people.requests()[0];
        let decline_first = [PermissionOptionKind::RejectOnce, PermissionOptionKind::AllowOnce];
        assert_eq!(option_kinds(request), decline_first);
        assert_includes(
            &said_of(request),
            json!({ "defaultToNo": true, "suppressAlwaysAllowRule": true }),
        );
    });
}

#[test]
fn never_allows_a_call_it_cannot_describe_exactly_a_subagent_start_without_a_person() {
    stand(async |s| {
        let seen = Rc::new(Seen::default());
        let session = open(s, |o| {
            ruled(o, json!({ "default": "allow", "rules": [] }));
            o.on_permission = seen.log();
        });
        let input = json!({ "description": "look around", "prompt": "p" });
        let start = json!({ "name": "Task", "input": input, "asks": true });
        asked_and_told(&call(&session.await, &start).await, denials::NO_ANSWERER);
        assert_eq!(seen.decisions(), ["ask:no-answerer"]);
    });
}

#[test]
fn denies_an_ask_the_person_was_still_answering_when_the_turn_was_cancelled_and_stops_claude() {
    stand(async |s| {
        let held = Held::new();
        let asked = held.clone();
        let session = open(s, |o| {
            o.ask_permission = Some(Rc::new(move |_, _, _| {
                let released = asked.wait();
                Box::pin(async move {
                    released.await;
                    Ok(Some("allow".to_owned()))
                })
            }));
        });
        held.outlives_its_turn(&session.await, &fetch()).await;
    });
}

#[test]
fn denies_an_ask_that_comes_outside_a_live_turn_before_anybody_is_asked() {
    stand(async |s| {
        let people = Rc::new(Seen::default());
        let between_turns = Rc::new(|| None);
        let cwd = s.dir.path();
        let mut o = ClaudeSdkPermissionBridgeOptions::new("claude-sdk", "sess_x", cwd, between_turns, silent_logger());
        o.ask_permission = people.people(Some("allow"));
        let bridge = ClaudeSdkPermissionBridge::new(o);
        assert_includes(&asks(&bridge).await, refused(denials::NO_TURN));
        assert_includes(&hooks(&bridge, cwd).await, hook_refused(denials::NO_TURN));
        assert!(people.asked().is_empty());
    });
}

#[test]
fn fails_the_turn_when_the_answerer_fails_and_retires_the_session_so_nothing_late_reaches_the_next_turn() {
    stand(async |s| {
        let session = open(s, |o| {
            o.ask_permission = Some(Rc::new(|_, _, _| {
                Box::pin(async { Err(OrreryError::plain("the human-input store is gone")) })
            }));
        });
        let session = session.await;
        let failed = failure(turn(&session, &format!("call {}", fetch())).await);
        assert!(failed.message().contains("human-input store is gone"), "{failed:?}");
        // Claude's own turn never ended: the session takes no further prompt that could be handed its result.
        let over = failure(turn(&session, "hello").await);
        let told =
            over.message().contains("stopped after its permission answerer failed") || over.message().contains("ended");
        assert!(told, "{over:?}");
        session.terminated().expect("its process's end").await.unwrap();
    });
}

/// Claude's ask about the fetch.
async fn asks(bridge: &Rc<ClaudeSdkPermissionBridge>) -> Value {
    answered(bridge, "WebFetch", &fetched(), "t1").await
}

/// The hook's answer to the fetch, made in `cwd`.
async fn hooks(bridge: &Rc<ClaudeSdkPermissionBridge>, cwd: &str) -> Value {
    bridge.pre_tool_use(&reported("WebFetch", &fetched(), cwd, "t1")).await
}

fn refused(message: &str) -> Value {
    json!({ "behavior": "deny", "message": message })
}

fn hook_refused(reason: &str) -> Value {
    json!({ "hookSpecificOutput": { "permissionDecision": "deny", "permissionDecisionReason": reason } })
}

/// Every failure on the way to a verdict is an explicit deny (#1306 review), and so is a policy that changed between
/// the verdict and the answer to Claude.
mod on_the_way_to_a_verdict {
    use pretty_assertions::assert_eq;

    use super::*;

    /// The policy as each read of it finds it, the last one for good; `None` is a read that fails.
    struct Policies {
        found: Vec<Option<PermissionPolicy>>,
        reads: Cell<usize>,
    }

    impl Policies {
        fn new<const N: usize>(found: [Option<PermissionPolicy>; N]) -> Rc<Self> {
            Rc::new(Policies {
                found: found.into(),
                reads: Cell::new(0),
            })
        }

        fn load(self: &Rc<Self>) -> ReloadPolicy {
            let policies = self.clone();
            Rc::new(move || {
                let read = policies.reads.get();
                policies.reads.set(read + 1);
                let found = policies.found[read.min(policies.found.len() - 1)].clone();
                Box::pin(async { found.ok_or_else(|| OrreryError::plain("disk gone")) })
            })
        }
    }

    /// A policy that asks, but for fetches.
    fn fetches(decision: &str) -> Option<PermissionPolicy> {
        Some(PermissionPolicy {
            default: PermissionDecision::Ask,
            rules: from_value(json!([{ "match": { "kind": "fetch" }, "decision": decision }])).unwrap(),
            ..PermissionPolicy::default()
        })
    }

    fn bridge(
        s: &Stand,
        load: ReloadPolicy,
        change: impl FnOnce(&mut ClaudeSdkPermissionBridgeOptions),
    ) -> Rc<ClaudeSdkPermissionBridge> {
        let mut o = Rc::new(Turn::default()).bridge(s);
        o.load_policy = Some(load);
        o.decision_timeout_ms = 100;
        change(&mut o);
        ClaudeSdkPermissionBridge::new(o)
    }

    /// What Claude does: the hook (one policy read, and where the call runs), then its ask. The person, if asked,
    /// says yes.
    async fn hook_then_ask(s: &Stand, policies: &Rc<Policies>, seen: &Rc<Seen>) -> Value {
        let bridge = bridge(s, policies.load(), |o| {
            o.ask_permission = seen.people(Some("allow"));
            o.on_permission = seen.log();
        });
        hooks(&bridge, s.dir.path()).await;
        asks(&bridge).await
    }

    #[test]
    fn a_policy_read_that_fails_denies() {
        stand(async |s| {
            let bridge = bridge(s, Policies::new([None]).load(), |_| {});
            assert_includes(&hooks(&bridge, s.dir.path()).await, hook_refused(denials::FAILED));
            assert_includes(&asks(&bridge).await, refused(denials::FAILED));
        });
    }

    #[test]
    fn a_policy_read_that_never_ends_denies_well_inside_the_sdks_own_timeout() {
        stand(async |s| {
            let bridge = bridge(s, Rc::new(|| Box::pin(std::future::pending())), |_| {});
            let started = Instant::now();
            assert_includes(&hooks(&bridge, s.dir.path()).await, hook_refused(denials::FAILED));
            assert_includes(&asks(&bridge).await, refused(denials::FAILED));
            assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        });
    }

    #[test]
    fn the_read_again_after_an_allow_denies_when_it_fails_before_claude_is_told_yes() {
        stand(async |s| {
            let policies = Policies::new([fetches("allow"), fetches("allow"), None]);
            let answer = hook_then_ask(s, &policies, &Rc::default()).await;
            assert_includes(&answer, refused(denials::FAILED));
            assert_eq!(policies.reads.get(), 3);
        });
    }

    #[test]
    fn an_automatic_allow_is_refused_when_the_policy_now_asks_nobody_answered() {
        stand(async |s| {
            let seen = Rc::new(Seen::default());
            let policies = Policies::new([fetches("allow"), fetches("allow"), fetches("ask")]);
            let answer = hook_then_ask(s, &policies, &seen).await;
            assert_includes(&answer, refused(denials::ASKED_SINCE));
            assert_eq!(seen.decisions(), ["allow:ask-since"]);
            assert!(seen.asked().is_empty());
        });
    }

    #[test]
    fn an_automatic_allow_stands_when_the_policy_still_allows() {
        stand(async |s| {
            let seen = Rc::new(Seen::default());
            let policies = Policies::new([fetches("allow")]);
            let answer = hook_then_ask(s, &policies, &seen).await;
            assert_eq!(answer["behavior"], "allow", "{answer}");
            assert!(seen.asked().is_empty());
        });
    }

    #[test]
    fn a_persons_allow_once_stands_while_the_policy_still_asks() {
        stand(async |s| {
            let seen = Rc::new(Seen::default());
            let answer = hook_then_ask(s, &Policies::new([fetches("ask")]), &seen).await;
            assert_eq!(answer["behavior"], "allow", "{answer}");
            assert_eq!(seen.asked().len(), 1);
        });
    }

    #[test]
    fn a_deny_that_appears_meanwhile_wins_over_an_automatic_allow_and_over_a_persons_allow() {
        stand(async |s| {
            for (first, people) in [("allow", 0), ("ask", 1)] {
                let seen = Rc::new(Seen::default());
                let policies = Policies::new([fetches(first), fetches(first), fetches("deny")]);
                let answer = hook_then_ask(s, &policies, &seen).await;
                assert_includes(&answer, refused(denials::CHANGED));
                assert_eq!(seen.asked().len(), people, "after {first}");
            }
        });
    }

    #[test]
    fn a_tool_input_the_mapping_cannot_read_denies() {
        stand(async |s| {
            let allow_all = Policies::new([Some(crate::judging::allow_but(json!([])))]);
            let bridge = bridge(s, allow_all.load(), |_| {});
            let elsewhere = json!({ "command": "*** Environment ID: elsewhere\n*** Add File: a\n+x" });
            let call = reported("apply_patch", &elsewhere, s.dir.path(), "t1");
            assert_includes(&bridge.pre_tool_use(&call).await, hook_refused(denials::FAILED));
            assert_includes(
                &answered(&bridge, "apply_patch", &elsewhere, "t1").await,
                refused(denials::FAILED),
            );
        });
    }
}
