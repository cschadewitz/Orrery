//! The judged lane (#702): a plain-language rule may allow one call once, only inside the hard boundaries
//! checked in code before any judge is asked, and only if the rule is still there when the answer goes out. A
//! fake judge stands in for #701's.
//!
//! Ported from packages/agents/test/judged-lane-702.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{AbortController, OrreryError, next_turn};
use orrery_contracts::acp::{RequestPermissionRequest, RequestPermissionResponse};
use orrery_contracts::agents::{
    JudgePermission, PermissionRuleRecord, PermissionRuleRecordJudge, PlainRuleJudgeOutcome, PlainRuleReasonCode,
    PlainRuleVerdict, ProtectedPaths,
};
use orrery_guards::judged_lane::{JudgedLane, JudgedLaneOptions, ReloadPolicy, judged_lane};
use orrery_guards::permissions::{
    PermissionContext, PermissionEvalContext, PolicyLoad, decide_permission, resolve_permission,
};
use orrery_guards::policy_call::policy_call_from_acp;
use orrery_model::permission::{
    JudgedDecision, PermissionBasis, PermissionExplanation, PermissionPolicy, PermissionRuleLayer,
};
use orrery_model::{ORRERY_EVENT_SCHEMA, OrreryEvent, OrreryEventPayload, PERMISSION_POLICY_SCHEMA};

use crate::common::*;
use crate::judges::*;

struct World {
    ws: Dir,
    /// The workspace, every link followed.
    cwd: String,
    ctx: PermissionEvalContext,
}

impl World {
    fn new() -> Self {
        let ws = Dir::new();
        ws.write("src/a.ts", "export {};\n");
        ws.write("orrery.config.yaml", "agents: []\n");
        let cwd = orrery_sys::fs::sync::realpath_native(ws.path()).expect("a real path");
        let protected = ProtectedPaths {
            read_only: vec![format!("{cwd}/orrery.config.yaml")],
            ..Default::default()
        };
        let ctx = PermissionEvalContext {
            workspace_cwd: Some(cwd.clone()),
            protected_paths: Some(protected),
        };
        World { ws, cwd, ctx }
    }

    fn at(&self, name: &str) -> String {
        format!("{}/{name}", self.cwd)
    }

    /// The call every test asks about: a read of `src/a.ts`.
    fn read(&self) -> RequestPermissionRequest {
        ask("read", &[&self.at("src/a.ts")], json!({}))
    }

    async fn decide(
        &self,
        judge: &Rc<FakeJudge>,
        now: &PermissionPolicy,
        policy: &PermissionPolicy,
        request: &RequestPermissionRequest,
    ) -> PermissionExplanation {
        self.decide_in(&*lane(judge.judge(), still(now)), policy, request, &self.ctx)
            .await
    }

    async fn decide_in(
        &self,
        lane: &dyn JudgedLane,
        policy: &PermissionPolicy,
        request: &RequestPermissionRequest,
        ctx: &PermissionEvalContext,
    ) -> PermissionExplanation {
        lane.decide(policy, &policy_call_from_acp(request), Some(ctx), &signal(), None)
            .await
            .expect("an explanation")
    }
}

fn read_rule() -> Value {
    json!({ "match": { "kind": "read", "scope": "workspace" }, "judge": { "criterion": "Reading source." } })
}

fn ask(kind: &str, paths: &[&str], more: Value) -> RequestPermissionRequest {
    let mut call = json!({
        "toolCallId": "t",
        "kind": kind,
        "title": format!("{kind} {}", paths.join(" ")),
        "locations": paths.iter().map(|path| json!({ "path": path })).collect::<Vec<_>>(),
    });
    for (key, value) in more.as_object().into_iter().flatten() {
        call[key] = value.clone();
    }
    acp(json!({
        "sessionId": "s",
        "toolCall": call,
        "options": [
            { "optionId": "once", "name": "Allow once", "kind": "allow_once" },
            { "optionId": "always", "name": "Always", "kind": "allow_always" },
            { "optionId": "no", "name": "Reject", "kind": "reject_once" },
        ],
    }))
}

fn options(judge: JudgePermission, reload: ReloadPolicy) -> JudgedLaneOptions {
    JudgedLaneOptions {
        judge,
        command: None,
        reload,
        reads: true,
        local_host: true,
        io: None,
        redact: same(),
    }
}

fn lane(judge: JudgePermission, reload: ReloadPolicy) -> Rc<dyn JudgedLane> {
    judged_lane(options(judge, reload))
}

fn verdict(explained: &PermissionExplanation) -> Option<&str> {
    explained.judged.as_ref().map(|judged| judged.verdict.as_str())
}

/// What the lane says when it is closed: a verdict of its own, and nothing else.
fn closed(verdict: &str) -> JudgedDecision {
    JudgedDecision {
        verdict: verdict.into(),
        ..Default::default()
    }
}

/* --------------------------- a judged rule in the config --------------------------- */

#[test]
fn parses_with_a_criterion_in_place_of_a_decision_and_is_refused_with_both_or_with_none() {
    let accepts = |rule: Value| {
        PERMISSION_POLICY_SCHEMA
            .read::<Value>(&json!({ "rules": [rule] }))
            .is_ok()
    };
    assert!(accepts(read_rule()));
    let mut both = read_rule();
    both["decision"] = json!("allow");
    assert!(!accepts(both));
    assert!(!accepts(json!({ "match": {}, "judge": { "criterion": "  " } })));
    assert!(!accepts(
        json!({ "match": { "kind": "execute", "command": "git *" }, "judge": { "criterion": "x" } })
    ));
}

#[tokio::test]
async fn is_carried_apart_from_the_typed_rules_named_by_its_place_as_written() {
    let world = World::new();
    let policy = policy_of(json!([{ "match": { "kind": "fetch" }, "decision": "deny" }, read_rule()])).await;
    assert_eq!(
        policy.rules,
        rules(json!([{ "match": { "kind": "fetch" }, "decision": "deny" }]))
    );
    let origins = policy.origins.as_deref().expect("origins");
    assert_eq!(origins.len(), 1);
    assert_eq!((origins[0].layer, origins[0].index), (PermissionRuleLayer::Config, 0));
    let [judged] = &policy.judged[..] else {
        panic!("{:?}", policy.judged)
    };
    assert_eq!(serde_json::to_value(&judged.r#match).unwrap(), read_rule()["match"]);
    assert_eq!(
        (judged.criterion.as_str(), judged.rule_id.as_str()),
        ("Reading source.", "config:1")
    );
    let revision = &judged.rule_revision;
    assert!(
        revision.len() == 64 && revision.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "{revision}"
    );
    assert_eq!((&judged.mcp, &judged.network, judged.advice), (&None, &None, None));
    // Synchronous decisions never consult a judged rule: this is ask, as without it.
    let call = policy_call_from_acp(&world.read());
    assert_eq!(decide_permission(&policy, &call, Some(&world.ctx)), Ask);
}

#[tokio::test]
async fn is_left_out_when_a_sidecar_could_not_be_read_as_it_might_have_held_the_restriction() {
    let dir = Dir::new();
    let bad = dir.write("bad.json", "{not json");
    let load = PolicyLoad {
        on_unreadable: Some(&|_, _| {}),
        ..Default::default()
    };
    let permissions = json!({ "default": "ask", "rules": [read_rule()] });
    let policy = try_load("a", permissions, &[&bad], load).await.expect("a policy");
    assert!(policy.judged.is_empty());
}

/* --------------------------------- the judged lane --------------------------------- */

#[tokio::test]
async fn allows_once_by_the_rule_the_judge_said_covers_the_call_after_reading_the_policy_again() {
    local(async {
        let world = World::new();
        let policy = policy_of(json!([read_rule()])).await;
        let judge = FakeJudge::covering();
        let reads = Rc::new(Cell::new(0));
        let reload: ReloadPolicy = {
            let (reads, policy) = (reads.clone(), policy.clone());
            Rc::new(move || {
                reads.set(reads.get() + 1);
                let policy = policy.clone();
                Box::pin(async move { Ok(policy) })
            })
        };
        let explained = world
            .decide_in(&*lane(judge.judge(), reload), &policy, &world.read(), &world.ctx)
            .await;
        let judged = JudgedDecision {
            verdict: "covered".into(),
            reason_code: Some("matches-criterion".into()),
            judge_config_ref: Some("judge-ref".into()),
            rule_id: Some("config:0".into()),
            rule_revision: Some(policy.judged[0].rule_revision.clone()),
            ..Default::default()
        };
        assert_eq!(
            explained,
            PermissionExplanation::new(Allow, PermissionBasis::Judged).with_judged(judged)
        );
        assert_eq!(reads.get(), 1);
        // The judge saw Orrery's verified, workspace-relative location, and no restriction.
        let asked = judge.asked.borrow();
        let [asked] = &asked[..] else { panic!("{asked:?}") };
        assert_eq!(asked.rules.len(), 1);
        assert_eq!(
            (asked.rules[0].rule_id.as_str(), asked.rules[0].criterion.as_str()),
            ("config:0", "Reading source.")
        );
        assert!(!asked.restrictions.deny && !asked.restrictions.ask);
        assert_eq!(asked.action.kind, "read");
        assert_eq!(asked.action.locations, ["src/a.ts"]);
        assert!(asked.action.in_workspace && asked.action.targets_verified);
    })
    .await;
}

#[tokio::test]
async fn does_not_ask_the_judge_when_a_typed_rule_already_allows_or_for_orrerys_own_files() {
    local(async {
        let world = World::new();
        let judge = FakeJudge::covering();
        let allowing = policy_of(json!([{ "match": { "kind": "read" }, "decision": "allow" }, read_rule()])).await;
        let allowed = world.decide(&judge, &allowing, &allowing, &world.read()).await;
        assert_eq!(allowed.basis, PermissionBasis::Rule);
        let policy = policy_of(json!([{ "match": { "kind": "read" }, "judge": { "criterion": "anything" } }])).await;
        let config = world.at("orrery.config.yaml");
        let ctx = PermissionEvalContext {
            protected_paths: Some(ProtectedPaths {
                no_access: vec![config.clone()],
                ..Default::default()
            }),
            ..world.ctx.clone()
        };
        let own = world
            .decide_in(
                &*lane(judge.judge(), still(&policy)),
                &policy,
                &ask("read", &[&config], json!({})),
                &ctx,
            )
            .await;
        assert_eq!(own, PermissionExplanation::new(Deny, PermissionBasis::Protected));
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

#[tokio::test]
async fn is_closed_by_a_deny_or_an_ask_rule_that_matches_anywhere_even_after_the_judged_rule() {
    local(async {
        let world = World::new();
        for (restriction, decision) in [
            (
                json!({ "match": { "kind": "read", "pathPrefix": "src" }, "decision": "deny" }),
                Deny,
            ),
            (
                json!({ "match": { "kind": "read", "path": "src/a.ts" }, "decision": "ask" }),
                Ask,
            ),
        ] {
            let policy = policy_of(json!([read_rule(), restriction])).await;
            let judge = FakeJudge::covering();
            let explained = world.decide(&judge, &policy, &policy, &world.read()).await;
            assert_eq!((explained.decision, explained.basis), (decision, PermissionBasis::Rule));
            assert_eq!(verdict(&explained), Some("hard-boundary"));
            assert_eq!(judge.calls(), 0);
        }
    })
    .await;
}

#[tokio::test]
async fn is_closed_outside_the_envelope_writes_commands_missing_or_outside_files_directories() {
    local(async {
        let world = World::new();
        let judge = FakeJudge::covering();
        let wide = policy_of(json!([{ "match": {}, "judge": { "criterion": "anything" } }])).await;
        let file = world.at("src/a.ts");
        for (what, request) in [
            ("a write", ask("edit", &[&file], json!({}))),
            (
                "a command",
                ask("read", &[&file], json!({ "rawInput": { "command": "cat src/a.ts" } })),
            ),
            ("a missing file", ask("read", &[&world.at("src/missing.ts")], json!({}))),
            ("a directory", ask("read", &[&world.at("src")], json!({}))),
            ("no file", ask("read", &[], json!({}))),
            (
                // A call claiming an MCP tool Orrery cannot verify is never allowed (#1021).
                "a claimed MCP tool",
                ask(
                    "read",
                    &[&file],
                    json!({ "_meta": { "gemini-cli": { "mcp": { "server_name": "fs", "tool_name": "read" } } } }),
                ),
            ),
        ] {
            let explained = world.decide(&judge, &wide, &wide, &request).await;
            assert_eq!(explained.judged, Some(closed("outside-envelope")), "{what}");
        }
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

#[tokio::test]
async fn leaves_the_typed_answer_on_any_other_verdict_a_failure_or_an_allow_for_a_rule_it_was_not_sent() {
    local(async {
        let world = World::new();
        let policy = policy_of(json!([read_rule()])).await;
        let asked = PermissionExplanation::new(Ask, PermissionBasis::Default);
        let judge = FakeJudge::refusing(PlainRuleVerdict::NotCovered, PlainRuleReasonCode::OutsideCriterion);
        assert_eq!(
            world.decide(&judge, &policy, &policy, &world.read()).await,
            asked.clone().with_judged(JudgedDecision {
                verdict: "not-covered".into(),
                reason_code: Some("outside-criterion".into()),
                judge_config_ref: Some("judge-ref".into()),
                ..Default::default()
            })
        );
        let failing = FakeJudge::saying(|_| Err(OrreryError::plain("boom")));
        assert_eq!(
            world.decide(&failing, &policy, &policy, &world.read()).await,
            asked.with_judged(closed("unavailable"))
        );
        let stranger = FakeJudge::saying(|covered| {
            Ok(PlainRuleJudgeOutcome {
                rule_id: Some("config:9".into()),
                ..covered
            })
        });
        let explained = world.decide(&stranger, &policy, &policy, &world.read()).await;
        assert_eq!((explained.decision, verdict(&explained)), (Ask, Some("malformed")));
    })
    .await;
}

#[tokio::test]
async fn does_not_honour_a_rule_edited_or_newly_restricted_while_the_judge_was_thinking() {
    local(async {
        let world = World::new();
        let policy = policy_of(json!([read_rule()])).await;
        let mut edited = read_rule();
        edited["judge"]["criterion"] = json!("Reading tests only.");
        let edited = policy_of(json!([edited])).await;
        let denied = policy_of(json!([read_rule(), { "match": { "kind": "read" }, "decision": "deny" }])).await;
        let judge = FakeJudge::covering();
        for (now, decision) in [(edited, Ask), (denied, Deny)] {
            let explained = world.decide(&judge, &now, &policy, &world.read()).await;
            assert_eq!(
                (explained.decision, verdict(&explained)),
                (decision, Some("changed-since"))
            );
        }
        assert_eq!(judge.calls(), 2);
    })
    .await;
}

#[tokio::test]
async fn allows_only_the_very_file_the_judge_was_shown_not_a_file_that_took_its_place() {
    local(async {
        let world = World::new();
        let policy = policy_of(json!([read_rule()])).await;
        // Replaced while the judge was thinking: same name, still eligible, another file.
        let (next, file) = (world.ws.at("src/next.ts"), world.ws.at("src/a.ts"));
        let replacing = FakeJudge::saying(move |covered| {
            std::fs::write(&next, "other\n").expect("written");
            std::fs::rename(&next, &file).expect("renamed");
            Ok(covered)
        });
        let explained = world.decide(&replacing, &policy, &policy, &world.read()).await;
        assert_eq!((explained.decision, verdict(&explained)), (Ask, Some("changed-since")));
    })
    .await;
}

#[tokio::test]
async fn stays_closed_for_a_session_whose_files_are_not_on_the_daemons_own_machine() {
    local(async {
        let world = World::new();
        let policy = policy_of(json!([read_rule()])).await;
        let judge = FakeJudge::covering();
        let remote = judged_lane(JudgedLaneOptions {
            local_host: false,
            ..options(judge.judge(), still(&policy))
        });
        assert_eq!(
            world.decide_in(&*remote, &policy, &world.read(), &world.ctx).await,
            PermissionExplanation::new(Ask, PermissionBasis::Default).with_judged(closed("outside-envelope"))
        );
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

/* -------------------------- answering with the judged lane -------------------------- */

fn answering(world: &World, judged: Rc<dyn JudgedLane>) -> PermissionContext {
    PermissionContext {
        scope: Some(world.ctx.clone()),
        judged: Some(judged),
        ..PermissionContext::new(world.read())
    }
}

#[tokio::test]
async fn answers_allow_once_never_allow_always_and_records_the_rule_by_its_id_without_its_revision() {
    local(async {
        let world = World::new();
        let policy = policy_of(json!([read_rule()])).await;
        let judged = lane(FakeJudge::covering().judge(), still(&policy));
        let answered = resolve_permission(&policy, &answering(&world, judged)).await.unwrap();
        assert_eq!(answered.response, RequestPermissionResponse::selected("once"));
        assert_eq!(answered.decision, "allow");
        let rule = answered.rule.expect("a rule");
        assert_eq!(
            rule,
            PermissionRuleRecord {
                judge: Some(PermissionRuleRecordJudge {
                    verdict: "covered".into(),
                    rule_id: Some("config:0".into()),
                    reason_code: Some("matches-criterion".into()),
                    judge_config_ref: Some("judge-ref".into()),
                    kind: None,
                    advisory: None,
                }),
                ..PermissionRuleRecord::new(PermissionBasis::Judged)
            }
        );
    })
    .await;
}

#[tokio::test]
async fn hands_the_judges_no_to_the_persons_ask_so_the_card_can_say_why_it_came_to_them() {
    local(async {
        let world = World::new();
        let policy = policy_of(json!([read_rule()])).await;
        let judge = FakeJudge::refusing(PlainRuleVerdict::NotCovered, PlainRuleReasonCode::OutsideCriterion);
        let shown = Rc::new(RefCell::new(None));
        let kept = shown.clone();
        let ctx = PermissionContext {
            ask: Some(Rc::new(move |_, judged| {
                *kept.borrow_mut() = judged;
                Box::pin(async { Ok(Some("once".to_owned())) })
            })),
            ..answering(&world, lane(judge.judge(), still(&policy)))
        };
        let answered = resolve_permission(&policy, &ctx).await.unwrap();
        assert_eq!(answered.decision, "ask:allow_once");
        let shown = shown.take().expect("the judge's note");
        assert_eq!(
            (shown.verdict.as_str(), shown.reason_code.as_deref()),
            ("not-covered", Some("outside-criterion"))
        );
    })
    .await;
}

#[tokio::test]
async fn answers_a_turn_that_ended_while_the_judge_was_thinking_as_expired_not_allowed() {
    local(async {
        let world = World::new();
        let policy = policy_of(json!([read_rule()])).await;
        let controller = AbortController::new();
        let signal = controller.signal();
        let judge = FakeJudge::saying(move |covered| {
            controller.abort_default();
            Ok(covered)
        });
        let ctx = PermissionContext {
            signal: Some(signal),
            ..answering(&world, lane(judge.judge(), still(&policy)))
        };
        let answered = resolve_permission(&policy, &ctx).await.unwrap();
        assert_eq!(judge.calls(), 1);
        assert_eq!(answered.decision, "ask:expired");
        assert_eq!(answered.response, RequestPermissionResponse::cancelled());
    })
    .await;
}

/// Not in the TypeScript suite: there the order of the two follows from the order of the promises.
#[tokio::test]
async fn an_ask_hears_that_its_turn_ended_before_the_decision_is_told() {
    local(async {
        let world = World::new();
        let policy = policy_of(json!([read_rule()])).await;
        let controller = AbortController::new();
        let signal = controller.signal();
        let judge = FakeJudge::refusing(PlainRuleVerdict::NotCovered, PlainRuleReasonCode::OutsideCriterion);
        let (asked, heard) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
        let (asks, hears, turn) = (asked.clone(), heard.clone(), signal.clone());
        let ctx = PermissionContext {
            signal: Some(signal),
            ask: Some(Rc::new(move |_, _| {
                asks.set(true);
                let (hears, turn) = (hears.clone(), turn.clone());
                Box::pin(async move {
                    turn.wait().await;
                    hears.set(true);
                    std::future::pending().await
                })
            })),
            ..answering(&world, lane(judge.judge(), still(&policy)))
        };
        let answered = tokio::task::spawn_local(async move {
            let answered = resolve_permission(&policy, &ctx).await.unwrap();
            (answered.decision, heard.get())
        });
        while !asked.get() {
            next_turn().await;
        }
        next_turn().await;
        controller.abort_default();
        assert_eq!(answered.await.unwrap(), ("ask:expired".to_owned(), true));
    })
    .await;
}

#[test]
fn keeps_the_rules_revision_out_of_the_public_event() {
    let event: OrreryEvent = ORRERY_EVENT_SCHEMA
        .read(&json!({
            "id": "evt_0",
            "seq": 0,
            "runId": "run_1",
            "at": "2026-01-01T00:00:00.000Z",
            "type": "agent.permission",
            "payload": {
                "stepRunId": "s",
                "sessionId": "x",
                "title": "read",
                "decision": "allow",
                "rule": {
                    "basis": "judged",
                    "judge": { "verdict": "covered", "ruleId": "config:0", "ruleRevision": "ab".repeat(32) },
                },
            },
        }))
        .expect("an event");
    let OrreryEventPayload::AgentPermission(payload) = &event.payload else {
        panic!("another event")
    };
    assert_eq!(
        serde_json::to_value(&payload.rule).unwrap(),
        json!({ "basis": "judged", "judge": { "verdict": "covered", "ruleId": "config:0" } })
    );
}
