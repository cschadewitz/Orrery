//! The `networkHosts` judge class (#1184 on the Codex route, #1150 on the Claude SDK route): network access an
//! agent asks for, judged from the host and protocol only, allowed once by a judged rule with `network`.
//!
//! Ported from packages/agents/test/judged-network-1184.test.ts. What its real judge accepts is in orrery-judge.

use std::rc::Rc;

use orrery_base::OrreryError;
use orrery_contracts::agents::{
    PlainRuleAction, PlainRuleJudgeOutcome, PlainRuleNetwork, PlainRuleReasonCode, PlainRuleVerdict,
};
use orrery_guards::judged_lane::{
    JudgedLaneOptions, JudgedNetworkCall, JudgedNetworkLane, JudgedOperation, judged_lane,
};
use orrery_guards::permissions::{PolicyLoad, explain_permission};
use orrery_guards::policy_call::policy_call_from_acp;
use orrery_model::permission::{JudgedKind, PermissionPolicy};
use orrery_model::{ORRERY_CONFIG_SCHEMA, OrreryConfig, PERMISSION_POLICY_FILE_SCHEMA, PERMISSION_POLICY_SCHEMA};

use crate::common::*;
use crate::judges::*;

const WS: &str = "/work/orrery-network";

fn rule(network: Value, matches: Value) -> Value {
    json!({
        "match": matches,
        "network": network,
        "judge": { "criterion": "May fetch packages from the npm registry." },
    })
}

fn any_host() -> Value {
    rule(json!({}), json!({}))
}

fn asks_first() -> Value {
    json!([any_host(), { "match": { "kind": "fetch" }, "decision": "ask" }])
}

fn access_with(host: &str, raw_input: Value) -> JudgedNetworkCall {
    let request = acp(json!({
        "sessionId": "s",
        "options": [],
        "toolCall": {
            "toolCallId": "t",
            "title": format!("Network access to {host} (https)"),
            "kind": "fetch",
            "rawInput": raw_input,
        },
    }));
    JudgedNetworkCall {
        host: host.into(),
        protocol: "https".into(),
        request: policy_call_from_acp(&request),
        ctx: Some(within(WS)),
    }
}

/// A network access as a route maps it: kind `fetch`, a URL of protocol and host, no command.
fn access(host: &str) -> JudgedNetworkCall {
    access_with(host, json!({ "url": format!("https://{host}") }))
}

/// Decides `call` under `policy`, which is `now` by the time the judge has answered.
async fn decide_then(
    judge: &Rc<FakeJudge>,
    policy: &PermissionPolicy,
    now: &PermissionPolicy,
    call: &JudgedNetworkCall,
) -> JudgedOperation {
    let asked = call.clone();
    let lane = JudgedNetworkLane {
        judge: judge.judge(),
        reload: still(now),
        explain: Rc::new(move |policy| explain_permission(policy, &asked.request, asked.ctx.as_ref())),
        redact: hiding("s3cret"),
    };
    lane.decide(policy, call, &signal()).await
}

async fn decide(judge: &Rc<FakeJudge>, policy: &PermissionPolicy, call: &JudgedNetworkCall) -> JudgedOperation {
    decide_then(judge, policy, policy, call).await
}

fn refused_with(out: &JudgedOperation, verdict: &str) {
    let judged = out.judged().expect("a note");
    assert!(!out.allowed());
    assert_eq!(
        (judged.kind, judged.verdict.as_str()),
        (Some(JudgedKind::Network), verdict)
    );
}

fn unasked(out: &JudgedOperation) {
    assert!(!out.allowed() && out.judged().is_none());
}

/* --------------------------------- the network lane --------------------------------- */

#[tokio::test]
async fn allows_the_one_access_once_by_a_rule_with_network_showing_only_host_and_protocol() {
    local(async {
        let policy = policy_of(json!([any_host()])).await;
        let call = access("registry.npmjs.org");
        let judge = FakeJudge::covering();
        let out = decide(&judge, &policy, &call).await;
        assert!(out.allowed());
        let judged = out.judged().unwrap();
        assert_eq!(judged.kind, Some(JudgedKind::Network));
        assert_eq!(
            (judged.rule_id.as_deref(), judged.verdict.as_str()),
            (Some("config:0"), "covered")
        );
        assert_eq!(
            judge.asked.borrow()[0].action,
            PlainRuleAction {
                kind: "fetch".into(),
                title: "Network access to registry.npmjs.org (https)".into(),
                locations: vec![],
                in_workspace: false,
                targets_verified: true,
                mcp: None,
                command: None,
                network: Some(PlainRuleNetwork {
                    host: "registry.npmjs.org".into(),
                    protocol: "https".into(),
                }),
                advice: None,
            }
        );
        // Once: the lane keeps nothing, so the next access to the same host is judged again.
        decide(&judge, &policy, &call).await;
        assert_eq!(judge.calls(), 2);
    })
    .await;
}

#[tokio::test]
async fn asks_about_a_host_outside_a_rules_hosts_list_without_contacting_the_judge() {
    local(async {
        let policy = policy_of(json!([rule(json!({ "hosts": ["Registry.NPMJS.org"] }), json!({}))])).await;
        let judge = FakeJudge::covering();
        assert!(decide(&judge, &policy, &access("registry.npmjs.org")).await.allowed());
        unasked(&decide(&judge, &policy, &access("evil.example")).await);
        assert_eq!(judge.calls(), 1);
    })
    .await;
}

#[tokio::test]
async fn is_closed_by_a_typed_deny_or_ask_and_leaves_a_typed_allow_or_deny_alone() {
    local(async {
        let call = access("registry.npmjs.org");
        let judge = FakeJudge::covering();
        let asks = policy_of(asks_first()).await;
        refused_with(&decide(&judge, &asks, &call).await, "hard-boundary");
        let denies = policy_of(json!([
            any_host(),
            { "match": { "titlePattern": "npmjs" }, "decision": "deny" },
        ]))
        .await;
        assert!(!decide(&judge, &denies, &call).await.allowed());
        let allows = policy_of(json!([{ "match": { "kind": "fetch" }, "decision": "allow" }, any_host()])).await;
        unasked(&decide(&judge, &allows, &call).await);
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

#[tokio::test]
async fn refuses_a_command_like_access_and_a_host_holding_a_session_secret() {
    local(async {
        let policy = policy_of(json!([any_host()])).await;
        let judge = FakeJudge::covering();
        let command = access_with(
            "registry.npmjs.org",
            json!({ "command": "curl https://registry.npmjs.org" }),
        );
        refused_with(&decide(&judge, &policy, &command).await, "outside-envelope");
        refused_with(
            &decide(&judge, &policy, &access("s3cret.example")).await,
            "outside-envelope",
        );
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

#[tokio::test]
async fn does_not_allow_on_a_verdict_short_of_covered_a_rule_never_sent_or_a_policy_changed_meanwhile() {
    local(async {
        let policy = policy_of(json!([any_host()])).await;
        let call = access("registry.npmjs.org");
        let unsure = FakeJudge::refusing(PlainRuleVerdict::Unsure, PlainRuleReasonCode::CriterionAmbiguous);
        refused_with(&decide(&unsure, &policy, &call).await, "unsure");
        let stray = FakeJudge::saying(|covered| {
            Ok(PlainRuleJudgeOutcome {
                rule_id: Some("config:9".into()),
                ..covered
            })
        });
        refused_with(&decide(&stray, &policy, &call).await, "malformed");
        let asks_now = policy_of(asks_first()).await;
        let judge = FakeJudge::covering();
        refused_with(&decide_then(&judge, &policy, &asks_now, &call).await, "changed-since");
        let failing = FakeJudge::saying(|_| Err(OrreryError::plain("down")));
        refused_with(&decide(&failing, &policy, &call).await, "unavailable");
    })
    .await;
}

#[tokio::test]
async fn holds_an_allow_at_the_handoff_only_while_the_whole_first_check_still_passes() {
    local(async {
        let policy = policy_of(json!([any_host()])).await;
        let out = decide(&FakeJudge::covering(), &policy, &access("registry.npmjs.org")).await;
        let JudgedOperation::Allowed { still_covered, .. } = out else {
            panic!("not allowed")
        };
        assert!(still_covered(&policy));
        assert!(!still_covered(&policy_of(asks_first()).await));
        assert!(!still_covered(&policy_of(json!([])).await));
    })
    .await;
}

#[tokio::test]
async fn is_the_only_lane_that_reads_a_network_rule() {
    local(async {
        let policy = policy_of(json!([any_host()])).await;
        let judge = FakeJudge::covering();
        let read = acp(json!({
            "sessionId": "s",
            "toolCall": {
                "toolCallId": "t", "title": "Read README.md", "kind": "read", "locations": [], "rawInput": {},
            },
            "options": [],
        }));
        let lane = judged_lane(JudgedLaneOptions {
            judge: judge.judge(),
            command: None,
            reload: still(&policy),
            reads: true,
            local_host: true,
            io: None,
            redact: hiding("s3cret"),
        });
        let out = lane
            .decide(
                &policy,
                &policy_call_from_acp(&read),
                Some(&within(WS)),
                &signal(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(out.decision, Ask);
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

/* ------------------------- where a network rule may be written ------------------------- */

#[test]
fn narrows_by_hosts_only_as_its_match_is_empty_or_kind_fetch() {
    let accepts = |rule: Value| {
        let permissions = json!({ "default": "ask", "rules": [rule] });
        PERMISSION_POLICY_SCHEMA.read::<Value>(&permissions).is_ok()
    };
    assert!(accepts(rule(json!({}), json!({ "kind": "fetch" }))));
    assert!(!accepts(rule(json!({}), json!({ "kind": "read" }))));
    assert!(!accepts(rule(json!({}), json!({ "titlePattern": "npm" }))));
    assert!(!accepts(rule(
        json!({ "hosts": ["https://registry.npmjs.org"] }),
        json!({})
    )));
    let mut tool = any_host();
    tool["mcp"] = json!({ "server": "s", "tool": "t" });
    assert!(!accepts(tool));
}

#[tokio::test]
async fn gives_a_rules_host_list_its_own_revision() {
    let any = policy_of(json!([any_host()])).await;
    let one = policy_of(json!([rule(json!({ "hosts": ["registry.npmjs.org"] }), json!({}))])).await;
    assert_ne!(any.judged[0].rule_revision, one.judged[0].rule_revision);
    let network = one.judged[0].network.as_ref().expect("a network rule");
    assert_eq!(network.hosts.as_deref(), Some(&["registry.npmjs.org".to_owned()][..]));
}

#[tokio::test]
async fn is_refused_in_the_sidecar() {
    let doc = |rule: Value| json!({ "version": 4, "agents": { "a": { "rules": [rule] } } });
    let mut rule = json!({ "match": { "kind": "read" }, "judge": { "criterion": "c" } });
    assert!(PERMISSION_POLICY_FILE_SCHEMA.read::<Value>(&doc(rule.clone())).is_ok());
    rule["network"] = json!({});
    assert!(PERMISSION_POLICY_FILE_SCHEMA.read::<Value>(&doc(rule.clone())).is_err());
    // And so in a file the policy is loaded from: the file counts as one that cannot be read.
    let dir = Dir::new();
    let file = dir.write("permissions.json", doc(rule).to_string());
    let load = PolicyLoad {
        on_unreadable: Some(&|_, _| {}),
        ..Default::default()
    };
    let loaded = try_load("a", json!({ "default": "ask", "rules": [any_host()] }), &[&file], load).await;
    assert!(loaded.expect("a policy").judged.is_empty());
}

#[test]
fn is_switched_on_by_network_hosts_only_off_unless_written() {
    let written = json!({ "review": { "plainRules": { "experimental": { "kinds": { "networkHosts": true } } } } });
    let on: Value = ORRERY_CONFIG_SCHEMA.read(&written).expect("a configuration");
    assert_eq!(
        on["review"]["plainRules"]["experimental"]["kinds"],
        json!({ "networkHosts": true })
    );
    let off: OrreryConfig = ORRERY_CONFIG_SCHEMA.read(&json!({})).expect("a configuration");
    assert!(off.review.is_none());
}
