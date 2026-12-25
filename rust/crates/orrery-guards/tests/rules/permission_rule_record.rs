//! What decided a permission (#702): `explain_permission` names the rule, the fallthrough, the
//! protected-path guard or the command restriction, and the loader records where each rule of
//! the evaluated policy came from, so an `agent.permission` event can say which rule it was.
//!
//! Ported from packages/agents/test/permission-rule-record-702.test.ts.

use orrery_base::OrreryError;
use orrery_contracts::acp::RequestPermissionRequest;
use orrery_contracts::agents::{PermissionRuleRecord, ProtectedPaths};
use orrery_guards::permissions::{
    PermissionContext, PermissionEvalContext, PolicyLoad, explain_permission, permission_rule_record,
    read_permission_policy_file_revision, resolve_permission,
};
use orrery_guards::policy_call::policy_call_from_acp;
use orrery_js::json::to_value;
use orrery_model::PermissionDecision;
use orrery_model::permission::{
    DEFAULT_PERMISSION_POLICY, PermissionBasis, PermissionExplanation, PermissionPolicy, PermissionRuleLayer,
    PermissionRuleOrigin,
};
use sha2::{Digest, Sha256};

use crate::common::*;

fn asked(mut tool_call: Value) -> RequestPermissionRequest {
    tool_call["toolCallId"] = json!("t");
    acp(json!({
        "sessionId": "s",
        "toolCall": tool_call,
        "options": [
            { "optionId": "a", "name": "Allow", "kind": "allow_once" },
            { "optionId": "r", "name": "Reject", "kind": "reject_once" },
        ],
    }))
}

fn explained(policy: &PermissionPolicy, tool_call: Value, cwd: Option<&str>) -> PermissionExplanation {
    let call = policy_call_from_acp(&asked(tool_call));
    explain_permission(policy, &call, cwd.map(within).as_ref())
}

fn by_rule(decision: PermissionDecision, index: usize) -> PermissionExplanation {
    PermissionExplanation {
        rule_index: Some(index),
        ..PermissionExplanation::new(decision, PermissionBasis::Rule)
    }
}

fn origin(layer: PermissionRuleLayer, index: usize) -> PermissionRuleOrigin {
    PermissionRuleOrigin {
        layer,
        index,
        file: None,
        revision: None,
        capped: false,
    }
}

fn read_and_edit() -> PermissionPolicy {
    policy(
        Ask,
        json!([
            { "match": { "kind": "read" }, "decision": "allow" },
            { "match": { "kind": "edit", "path": "a.ts" }, "decision": "deny" },
        ]),
    )
}

fn edit() -> Value {
    json!({ "kind": "edit", "title": "e", "locations": [{ "path": "/w/a.ts" }] })
}

#[test]
fn names_the_matching_rule_by_its_index_and_the_fallthrough_when_none_matched() {
    let policy = read_and_edit();
    let read = json!({ "kind": "read", "title": "r" });
    assert_eq!(explained(&policy, read, None), by_rule(Allow, 0));
    assert_eq!(explained(&policy, edit(), Some("/w")), by_rule(Deny, 1));
    assert_eq!(
        explained(&policy, json!({ "kind": "fetch", "title": "f" }), None),
        PermissionExplanation::new(Ask, PermissionBasis::Default)
    );
}

#[test]
fn says_when_orrerys_own_files_were_the_reason_ahead_of_every_rule() {
    let call = policy_call_from_acp(&asked(json!({
        "kind": "edit",
        "title": "e",
        "locations": [{ "path": "/cfg/orrery.config.yaml" }],
    })));
    let ctx = PermissionEvalContext {
        workspace_cwd: None,
        protected_paths: Some(ProtectedPaths {
            read_only: vec!["/cfg/orrery.config.yaml".to_owned()],
            ..Default::default()
        }),
    };
    assert_eq!(
        explain_permission(&policy(Allow, json!([])), &call, Some(&ctx)),
        PermissionExplanation::new(Deny, PermissionBasis::Protected)
    );
}

fn command(policy: &PermissionPolicy, command: &str) -> PermissionExplanation {
    let call = json!({ "kind": "execute", "title": command, "rawInput": { "command": command } });
    explained(policy, call, None)
}

#[test]
fn cites_the_denying_command_rule_an_ask_rule_or_the_restriction_itself() {
    let commands = policy(
        Allow,
        json!([
            { "match": { "kind": "read" }, "decision": "allow" },
            { "match": { "kind": "execute", "command": "git push" }, "decision": "ask" },
            { "match": { "kind": "execute", "command": "rm" }, "decision": "deny" },
        ]),
    );
    assert_eq!(command(&commands, "ls && rm -rf x"), by_rule(Deny, 2));
    assert_eq!(command(&commands, "git push origin"), by_rule(Ask, 1));
    assert_eq!(
        command(&commands, "ls"),
        PermissionExplanation::new(Ask, PermissionBasis::CommandRestricted)
    );
}

#[test]
fn cites_an_explicit_ask_rule_over_an_earlier_part_that_only_fell_through_to_an_ask_default() {
    let commands = policy(
        Ask,
        json!([{ "match": { "kind": "execute", "command": "git push" }, "decision": "ask" }]),
    );
    // `ls` reaches the default ask first; `git push` is the rule that asks. Same outcome either way.
    assert_eq!(command(&commands, "ls && git push origin"), by_rule(Ask, 0));
    assert_eq!(command(&commands, "git push origin && ls"), by_rule(Ask, 0));
    assert_eq!(
        command(&commands, "ls && pwd"),
        PermissionExplanation::new(Ask, PermissionBasis::Default)
    );
}

#[test]
fn attaches_the_rules_origin_only_when_the_origins_line_up_with_the_rules() {
    let saved = PermissionRuleOrigin {
        file: Some(0),
        revision: Some("abc".to_owned()),
        ..origin(PermissionRuleLayer::Sidecar, 3)
    };
    let mut policy = PermissionPolicy {
        origins: Some(vec![origin(PermissionRuleLayer::Config, 0), saved.clone()]),
        ..read_and_edit()
    };
    let denied = explained(&policy, edit(), Some("/w"));
    assert_eq!(denied.origin, Some(saved));
    // The record has no place for the revision.
    let record = PermissionRuleRecord {
        layer: Some(PermissionRuleLayer::Sidecar),
        index: Some(3),
        file: Some(0),
        ..PermissionRuleRecord::new(PermissionBasis::Rule)
    };
    assert_eq!(permission_rule_record(&denied), record);
    policy.origins.as_mut().expect("origins").truncate(1);
    assert_eq!(explained(&policy, edit(), Some("/w")).origin, None);
}

#[tokio::test]
async fn travels_with_resolve_permissions_answer() {
    local(async {
        let read = PermissionContext::new(asked(json!({ "kind": "read", "title": "r" })));
        let answered = resolve_permission(&read_and_edit(), &read).await.unwrap();
        assert_eq!(answered.decision, "allow");
        assert_eq!(answered.rule, Some(PermissionRuleRecord::new(PermissionBasis::Rule)));
    })
    .await;
}

/* ------------- load_effective_permission_policy records each rule's origin ---------------- */

fn configured_fetch() -> Value {
    json!({ "rules": [{ "match": { "kind": "fetch" }, "decision": "ask" }] })
}

#[tokio::test]
async fn config_by_index_sidecar_by_its_own_index_and_revision_defaults_last() {
    local(async {
        let dir = Dir::new();
        let text = json!({
            "version": 3,
            "agents": { "a1": { "rules": [
                // Expired and wildcard rules are skipped, but the indexes still name file entries.
                {
                    "match": { "kind": "edit", "path": "old.ts" },
                    "decision": "allow",
                    "expiresAt": "2000-01-01T00:00:00.000Z",
                },
                { "match": {}, "decision": "allow" },
                { "match": { "kind": "edit", "path": "b.ts" }, "decision": "deny" },
            ] } },
        })
        .to_string();
        let revision = hex::encode(Sha256::digest(&text));
        let file = dir.write("orrery.permissions.json", text);
        let policy = load("a1", configured_fetch(), &[&file]).await;
        assert_eq!(policy.rules.len(), 1 + 1 + DEFAULT_PERMISSION_POLICY.rules.len());
        let origins = policy.origins.expect("origins");
        assert_eq!(
            origins[..3],
            [
                origin(PermissionRuleLayer::Config, 0),
                PermissionRuleOrigin {
                    file: Some(0),
                    revision: Some(revision.clone()),
                    ..origin(PermissionRuleLayer::Sidecar, 2)
                },
                origin(PermissionRuleLayer::Default, 0),
            ]
        );
        assert_eq!(origins.len(), policy.rules.len());
        assert_eq!(read_permission_policy_file_revision(&file).await.unwrap().1, revision);
    })
    .await;
}

#[tokio::test]
async fn marks_an_allow_capped_to_ask_behind_an_unreadable_sidecar() {
    local(async {
        let dir = Dir::new();
        let bad = dir.write("bad.json", "{not json");
        let skipping = PolicyLoad {
            on_unreadable: Some(&|_: &str, _: &OrreryError| {}),
            ..Default::default()
        };
        let policy = try_load("a1", configured_fetch(), &[&bad], skipping).await.unwrap();
        let first_default_allow = DEFAULT_PERMISSION_POLICY
            .rules
            .iter()
            .position(|rule| rule.decision == Allow)
            .expect("a default allow");
        assert_eq!(policy.rules[1 + first_default_allow].decision, Ask);
        let origins = policy.origins.expect("origins");
        assert_eq!(
            origins[1 + first_default_allow],
            PermissionRuleOrigin {
                capped: true,
                ..origin(PermissionRuleLayer::Default, first_default_allow)
            }
        );
        assert_eq!(origins[0], origin(PermissionRuleLayer::Config, 0));
    })
    .await;
}

#[tokio::test]
async fn a_missing_sidecar_contributes_nothing_and_has_an_empty_revision() {
    local(async {
        let dir = Dir::new();
        let (doc, revision) = read_permission_policy_file_revision(&dir.at("none.json"))
            .await
            .unwrap();
        assert_eq!(to_value(&doc), json!({ "version": 1, "agents": {} }));
        assert_eq!(revision, "");
    })
    .await;
}
