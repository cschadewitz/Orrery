//! An MCP tool a call's metadata claims is advisory (#1021). Gemini CLI titles an MCP ask
//! `create_issue(title: x)` and keeps the server only in `_meta["gemini-cli"].mcp`, so a rule
//! written for `github: create_issue` did not apply to it, and a grant recorded from its title
//! also allowed the same tool on another server. The agent writes that metadata and Orrery has
//! nothing to check it against, so it can bring a deny or an ask into play and never an allow:
//! such a call is answered once each time, unless something denies it.
//!
//! Ported from packages/agents/test/mcp-title-1021.test.ts.

use orrery_guards::permissions::{
    AlwaysDecision, RecordAlwaysOptions, RecordAlwaysResult, SidecarLock, decide_permission, explain_permission,
    record_always_decision,
};
use orrery_guards::policy_call::{PolicyCall, policy_call_from_acp};
use orrery_model::command_words::{McpToolClaim, McpToolClaimSource, McpToolIdentity, mcp_tool_claim_of};
use orrery_model::permission::{
    PermissionBasis, PermissionDeriveRefusal, PermissionExplanation, PermissionPolicy, PermissionRequestFacts,
    derive_permission_rules,
};
use orrery_model::permission_types::{PermissionDecision, PermissionRule};

use crate::common::*;

fn asks(tool_call: Value) -> PolicyCall {
    policy_call_from_acp(&acp(json!({
        "sessionId": "s",
        "toolCall": tool_call,
        "options": [{ "optionId": "once", "name": "Allow", "kind": "allow_once" }],
    })))
}

/// A Gemini-shaped MCP ask: the title has the tool and its arguments, the server is in `_meta`.
fn gemini_with(server: &str, title: &str, tool: &str, kind: &str) -> PolicyCall {
    asks(json!({
        "toolCallId": "t",
        "kind": kind,
        "title": title,
        "_meta": { "gemini-cli": { "mcp": { "server_name": server, "tool_name": tool } } },
    }))
}

fn gemini(server: &str) -> PolicyCall {
    gemini_with(server, "create_issue(title: x)", "create_issue", "other")
}

fn claude(title: &str) -> PolicyCall {
    asks(json!({ "toolCallId": "t", "kind": "other", "title": title }))
}

fn asking(rules: Value) -> PermissionPolicy {
    policy(Ask, rules)
}

fn titled(pattern: &str, decision: &str) -> Value {
    json!({ "match": { "kind": "other", "titlePattern": pattern }, "decision": decision })
}

fn by_server(decision: &str) -> Value {
    titled("^github: create_issue$", decision)
}

fn by_title(decision: &str) -> Value {
    titled(r"^create_issue\(", decision)
}

fn decided(policy: &PermissionPolicy, call: &PolicyCall) -> PermissionDecision {
    decide_permission(policy, call, None)
}

/// What an explanation says when a rule decided and nobody recorded where it came from.
fn by_rule(decision: PermissionDecision, index: usize) -> PermissionExplanation {
    PermissionExplanation {
        rule_index: Some(index),
        ..PermissionExplanation::new(decision, PermissionBasis::Rule)
    }
}

/// `request` answered with "always".
async fn answered(
    dir: &Dir,
    request: PolicyCall,
    decision: AlwaysDecision,
    rules: Option<Vec<PermissionRule>>,
) -> RecordAlwaysResult {
    record_always_decision(RecordAlwaysOptions {
        file: dir.at("orrery.permissions.json"),
        agent_id: "g".to_owned(),
        request,
        decision,
        workspace_cwd: Some(dir.path().to_owned()),
        expires_at: None,
        rules,
        now: None,
        lock: SidecarLock::default(),
    })
    .await
    .expect("an answer")
}

#[test]
fn a_claim_is_structured_and_unverified_with_no_identity_when_it_is_not_named_plainly() {
    let claim = |identity| {
        Some(McpToolClaim {
            source: McpToolClaimSource::GeminiCliMeta,
            identity,
        })
    };
    let of = |server: Value| {
        mcp_tool_claim_of(Some(
            &json!({ "gemini-cli": { "mcp": { "server_name": server, "tool_name": "create_issue" } } }),
        ))
    };
    let named = McpToolIdentity {
        server: "github".to_owned(),
        tool: "create_issue".to_owned(),
    };
    assert_eq!(of(json!("github")), claim(Some(named.clone())));
    assert_eq!(gemini("github").mcp_claim, claim(Some(named)));
    assert_eq!(claude("github: create_issue").mcp_claim, None);
    for bad in [
        json!(""),
        json!(7),
        json!("git\nhub"),
        json!(" github"),
        json!("git: hub"),
    ] {
        assert_eq!(of(bad.clone()), claim(None), "{bad}");
    }
    assert_eq!(
        mcp_tool_claim_of(Some(&json!({ "gemini-cli": { "mcp": null } }))),
        claim(None)
    );
}

/* ------------------- deny and ask rules written for an MCP tool (#1021) -------------------- */

#[test]
fn apply_to_geminis_call_to_that_servers_tool_in_either_title_form_and_not_another_servers() {
    let denied = asking(json!([by_server("deny")]));
    assert_eq!(decided(&denied, &gemini("github")), Deny);
    let by_the_agents_title = asking(json!([titled(r"^create_issue\(title: x\)$", "deny")]));
    assert_eq!(decided(&by_the_agents_title, &gemini("github")), Deny);
    assert_eq!(decided(&denied, &gemini("gitlab")), Ask);
    let asked = policy(Allow, json!([by_server("ask")]));
    assert_eq!(explain_permission(&asked, &gemini("github"), None), by_rule(Ask, 0));
    // A claim that names its server badly is still denied by the agent's own title.
    assert_eq!(
        decided(&asking(json!([titled("^create_issue", "deny")])), &gemini("")),
        Deny
    );
}

#[test]
fn keep_matching_a_call_with_no_claim_exactly_as_before() {
    let call = claude("github: create_issue");
    assert_eq!(decided(&asking(json!([by_server("deny")])), &call), Deny);
    assert_eq!(decided(&asking(json!([by_server("allow")])), &call), Allow);
}

/* ------------------ no allow decides a call that claims an MCP tool (#1021) ---------------- */

#[test]
fn not_by_the_claimed_tool_by_the_agents_title_or_by_a_rule_with_no_title_at_all() {
    for allow in [
        json!({ "kind": "other", "titlePattern": "^github: create_issue$" }),
        json!({ "kind": "other", "titlePattern": r"^create_issue\(title: x\)$" }),
        json!({ "kind": "other" }),
        json!({}),
    ] {
        let allowing = asking(json!([{ "match": allow, "decision": "allow" }]));
        assert_eq!(decided(&allowing, &gemini("github")), Ask, "{allow}");
        assert_eq!(decided(&allowing, &gemini("gitlab")), Ask, "{allow}");
    }
    // Whatever kind the agent gives it, and whatever the fallthrough says.
    let open = policy(Allow, json!([]));
    assert_eq!(decided(&open, &gemini_with("github", "read it", "read", "read")), Ask);
    assert_eq!(
        explain_permission(&open, &gemini("github"), None),
        PermissionExplanation::new(Ask, PermissionBasis::UnverifiedIdentity)
    );
    assert_eq!(decided(&policy(Deny, json!([])), &gemini("github")), Deny);
}

/* ------------------ standing rules for a call that claims an MCP tool (#1021) -------------- */

#[test]
fn are_never_derived_as_an_allow_by_title_path_or_any_other_scope() {
    for server in ["github", ""] {
        let claimed = gemini(server).mcp_claim;
        let facts = PermissionRequestFacts {
            kind: Some("read"),
            title: Some("x"),
            paths: &["/w/a.txt".to_owned()],
            workspace_cwd: Some("/w"),
            mcp_claim: claimed.as_ref(),
            ..Default::default()
        };
        let refused = derive_permission_rules(&facts, Allow).expect_err("no rule");
        assert_eq!(
            refused.reason,
            PermissionDeriveRefusal::UnverifiedIdentity,
            "{server:?}"
        );
    }
}

#[tokio::test]
async fn are_not_saved_as_an_allow_derived_or_handed_in_already_chosen() {
    local(async {
        let dir = Dir::new();
        for chosen in [None, Some(rules(json!([by_server("allow")])))] {
            let result = answered(&dir, gemini("github"), AlwaysDecision::Allow, chosen).await;
            let refused = result.refused.expect("a refusal");
            assert_eq!(refused.reason, PermissionDeriveRefusal::UnverifiedIdentity);
        }
        assert!(!std::path::Path::new(&dir.at("orrery.permissions.json")).exists());
    })
    .await;
}

#[tokio::test]
async fn save_a_deny_by_the_claimed_tool_which_denies_that_servers_tool_and_not_anothers() {
    local(async {
        let dir = Dir::new();
        let result = answered(&dir, gemini("github"), AlwaysDecision::Deny, None).await;
        assert_eq!(result.added, rules(json!([by_server("deny")])));
        // The agent's own title is kept as the provenance a person reads, never as the pattern.
        let file = dir.at("orrery.permissions.json");
        let written = orrery_js::json::parse(&read(&file)).unwrap();
        assert_eq!(
            written.pointer("/agents/g/rules/0/grantedFor"),
            Some(&json!("create_issue(title: x)"))
        );
        let loaded = load("g", json!({ "default": "ask", "rules": [] }), &[&file]).await;
        assert_eq!(decided(&loaded, &gemini("github")), Deny);
        assert_eq!(decided(&loaded, &gemini("gitlab")), Ask);
    })
    .await;
}

/* ------------- matching by the claim never weakens a restriction (#1021 review) ------------ */

#[test]
fn keeps_a_deny_the_agents_title_meets_when_an_earlier_ask_meets_only_the_claim() {
    let both = asking(json!([by_server("ask"), by_title("deny")]));
    assert_eq!(explain_permission(&both, &gemini("github"), None), by_rule(Deny, 1));
    // The claim still adds the ask where nothing denies.
    let asked = policy(Allow, json!([by_server("ask")]));
    assert_eq!(explain_permission(&asked, &gemini("github"), None), by_rule(Ask, 0));
}

#[test]
fn keeps_a_deny_the_claim_meets_when_an_earlier_ask_meets_only_the_agents_title() {
    let both = asking(json!([by_title("ask"), by_server("deny")]));
    assert_eq!(decided(&both, &gemini("github")), Deny);
}

#[test]
fn decides_a_call_with_no_claim_exactly_by_its_title_in_the_same_compositions() {
    let both = asking(json!([by_server("ask"), by_title("deny")]));
    let same_title = claude("create_issue(title: x)");
    assert_eq!(explain_permission(&both, &same_title, None), by_rule(Deny, 1));
    let allowed = asking(json!([by_title("allow"), by_server("ask")]));
    assert_eq!(decided(&allowed, &same_title), Allow);
    assert_eq!(decided(&both, &claude("github: create_issue")), Ask);
}

#[tokio::test]
async fn keeps_a_saved_deny_a_deny_when_a_configured_ask_meets_the_claim_first() {
    local(async {
        let dir = Dir::new();
        // A deny saved from a call with no claim, so it names the agent's title.
        answered(&dir, claude("create_issue(title: x)"), AlwaysDecision::Deny, None).await;
        let configured = json!({ "default": "allow", "rules": [by_server("ask")] });
        let loaded = load("g", configured, &[&dir.at("orrery.permissions.json")]).await;
        assert_eq!(decided(&loaded, &gemini("github")), Deny);
        assert_eq!(decided(&loaded, &gemini("gitlab")), Deny);
        assert_eq!(decided(&loaded, &claude("create_issue(title: x)")), Deny);
        let retitled = gemini_with("github", "create_issue (github MCP Server)", "create_issue", "other");
        assert_eq!(decided(&loaded, &retitled), Ask);
    })
    .await;
}

#[tokio::test]
async fn keeps_a_saved_deny_for_the_claimed_tool_a_deny_under_a_configured_ask_by_title() {
    local(async {
        let dir = Dir::new();
        answered(&dir, gemini("github"), AlwaysDecision::Deny, None).await;
        let configured = json!({ "default": "allow", "rules": [by_title("ask")] });
        let loaded = load("g", configured, &[&dir.at("orrery.permissions.json")]).await;
        assert_eq!(decided(&loaded, &gemini("github")), Deny);
        assert_eq!(decided(&loaded, &gemini("gitlab")), Ask);
    })
    .await;
}
