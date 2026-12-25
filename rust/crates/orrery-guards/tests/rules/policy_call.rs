//! One neutral call shape for the policy (#1119): a call that reaches Orrery as an ACP
//! `session/request_permission` and the same call as the Claude Agent SDK hands it over (tool
//! name and input, mapped by `claude_tool_policy_call`) are decided by the same code.
//!
//! The ACP asks here are what Claude's ACP adapter (`@agentclientprotocol/claude-agent-acp`
//! 0.109.1, `tool-calls/reporters`) sends for each call: its titles, kinds and locations, with
//! paths inside the session's cwd shown relative to it. Where Orrery reproduces the adapter's title
//! the two routes decide alike, title rules included. Where it cannot, the SDK call is decided at
//! least as strictly: switching routes never loosens a rule (#1119 review).
//!
//! Ported from packages/agents/test/policy-call-1119.test.ts.

use std::rc::Rc;

use orrery_base::node_path::join;
use orrery_base::{AbortController, OrreryError};
use orrery_contracts::agents::ProtectedPaths;
use orrery_guards::claude_acp_title::claude_acp_title;
use orrery_guards::claude_pre_tool_hook::{ClaudePreToolFrame, claude_tool_policy_call};
use orrery_guards::judged_lane::{JudgedLaneOptions, judged_lane};
use orrery_guards::permissions::{
    AlwaysDecision, PermissionEvalContext, RecordAlwaysOptions, SidecarLock, call_facts, explain_permission,
    record_always_decision,
};
use orrery_guards::policy_call::{PolicyCall, policy_call_from_acp};
use orrery_model::command_words::{McpToolClaim, McpToolClaimSource, McpToolIdentity};
use orrery_model::permission::{
    DEFAULT_PERMISSION_POLICY, JudgedPolicyRule, PermissionBasis, PermissionDeriveRefusal, PermissionExplanation,
    PermissionPolicy,
};
use orrery_model::{PermissionDecision, PermissionRuleMatch, ToolKind};

use crate::common::*;

/// A workspace with a file, a sidecar and a store in it, by its real path.
struct Workspace {
    ws: String,
    scope: PermissionEvalContext,
    dir: Dir,
}

/// A call as each route brings it.
struct Case {
    /// Orrery reproduces the adapter's title, so both routes must decide identically.
    exact: bool,
    acp: PolicyCall,
    sdk: PolicyCall,
}

impl Workspace {
    fn new() -> Self {
        let dir = Dir::new();
        dir.write("ws/src/a.ts", "x\n");
        dir.write("ws/orrery.permissions.json", "{}\n");
        dir.mkdir("ws/.orrery");
        let ws = orrery_testkit::real_path(dir.at("ws"));
        let ws = ws.to_str().expect("a text path").to_owned();
        let scope = PermissionEvalContext {
            workspace_cwd: Some(ws.clone()),
            protected_paths: Some(ProtectedPaths {
                read_only: vec![join(&[&ws, "orrery.permissions.json"])],
                no_access: vec![join(&[&ws, ".orrery"])],
                ..Default::default()
            }),
        };
        Self { ws, scope, dir }
    }

    fn at(&self, path: &str) -> String {
        join(&[&self.ws, path])
    }

    fn explain(&self, policy: &PermissionPolicy, call: &PolicyCall) -> PermissionExplanation {
        explain_permission(policy, call, Some(&self.scope))
    }

    /// The same call as the SDK hands it over: the tool's name and input, in the session's cwd.
    fn sdk(&self, tool_name: &str, tool_input: Value) -> PolicyCall {
        claude_tool_policy_call(&ClaudePreToolFrame {
            tool_name: tool_name.to_owned(),
            tool_input: tool_input.as_object().expect("an input").clone(),
            cwd: self.ws.clone(),
            ..Default::default()
        })
        .expect("a call")
    }

    /// A file tool on both routes. The adapter's ask has an absolute location, and shows the path
    /// relative inside the cwd.
    fn file(&self, tool: &str, kind: &str, path: &str, mut input: Value, suffix: &str) -> Case {
        let absolute = self.at(path);
        input["file_path"] = json!(absolute);
        Case {
            exact: true,
            acp: ask(json!({
                "title": format!("{tool} {}{suffix}", shown(path)),
                "kind": kind,
                "locations": [{ "path": absolute }],
                "rawInput": input,
            })),
            sdk: self.sdk(tool, input),
        }
    }

    fn other(&self, title: &str, kind: &str, tool: &str, input: Value) -> Case {
        Case {
            exact: true,
            acp: ask(json!({ "title": title, "kind": kind, "rawInput": input })),
            sdk: self.sdk(tool, input),
        }
    }

    fn command(&self, command: &str) -> Case {
        let input = json!({ "command": command, "description": "t" });
        self.other(command, "execute", "Bash", input)
    }

    fn read(&self) -> Case {
        self.file("Read", "read", "src/a.ts", json!({}), "")
    }

    /// A grep, whose title Orrery does not reproduce.
    fn grep(&self) -> Case {
        let input = json!({ "pattern": "password", "-i": true });
        Case {
            exact: false,
            acp: ask(json!({
                "title": r#"grep -i "password""#,
                "kind": "search",
                "locations": [],
                "rawInput": input,
            })),
            sdk: self.sdk("Grep", input),
        }
    }

    fn cases(&self) -> Vec<(&'static str, Case)> {
        vec![
            ("a read inside the workspace", self.read()),
            (
                "a read of a line range",
                self.file(
                    "Read",
                    "read",
                    "src/a.ts",
                    json!({ "offset": 3, "limit": 5 }),
                    " (3 - 7)",
                ),
            ),
            (
                "a read of a secret file inside the workspace",
                self.file("Read", "read", "src/secret.env", json!({}), ""),
            ),
            (
                "a read outside the workspace",
                Case {
                    exact: true,
                    acp: ask(json!({
                        "title": "Read /etc/hosts",
                        "kind": "read",
                        "locations": [{ "path": "/etc/hosts" }],
                        "rawInput": { "file_path": "/etc/hosts" },
                    })),
                    sdk: self.sdk("Read", json!({ "file_path": "/etc/hosts" })),
                },
            ),
            (
                "an edit inside the workspace",
                self.file(
                    "Edit",
                    "edit",
                    "src/a.ts",
                    json!({ "old_string": "x", "new_string": "y" }),
                    "",
                ),
            ),
            (
                "a write to Orrery's permission sidecar",
                self.file(
                    "Write",
                    "edit",
                    "orrery.permissions.json",
                    json!({ "content": "{}" }),
                    "",
                ),
            ),
            (
                "a read of Orrery's store",
                self.file("Read", "read", ".orrery/key", json!({}), ""),
            ),
            ("a command", self.command("npm test")),
            (
                "a push, which a title rule asks about",
                self.command("git push origin main"),
            ),
            (
                "a compound command with a denied part",
                self.command("ls && rm -rf build"),
            ),
            (
                "a fetch",
                self.other(
                    "Fetch https://example.com/x",
                    "fetch",
                    "WebFetch",
                    json!({ "url": "https://example.com/x", "prompt": "p" }),
                ),
            ),
            (
                "an MCP tool",
                self.other(
                    "github: create_issue",
                    "other",
                    "mcp__github__create_issue",
                    json!({ "title": "x" }),
                ),
            ),
            ("a grep, whose title Orrery does not reproduce", self.grep()),
            (
                "a glob, whose title Orrery does not reproduce",
                Case {
                    exact: false,
                    acp: ask(json!({
                        "title": "Find `src` `*.ts`",
                        "kind": "search",
                        "locations": [{ "path": "src" }],
                        "rawInput": { "path": "src", "pattern": "*.ts" },
                    })),
                    sdk: self.sdk("Glob", json!({ "path": self.at("src"), "pattern": "*.ts" })),
                },
            ),
        ]
    }

    /// `rules` over an `allow` fallthrough, on the ACP route and on the SDK route.
    fn both(&self, rules: &[Value], case: &Case) -> [PermissionExplanation; 2] {
        let policy = policy(Allow, Value::Array(rules.to_vec()));
        [self.explain(&policy, &case.acp), self.explain(&policy, &case.sdk)]
    }
}

/// A path in a title, with the system's separators, as the adapter writes it.
fn shown(path: &str) -> String {
    path.replace('/', std::path::MAIN_SEPARATOR_STR)
}

/// A title rule about what the adapter calls `Read <path>…`.
fn read_shown(path: &str, rest: &str, decision: &str) -> Value {
    titled("read", &format!("^Read {}{rest}", escaped(&shown(path))), decision)
}

/// The ask the Claude ACP adapter sends for a tool call.
fn ask(mut tool_call: Value) -> PolicyCall {
    tool_call["toolCallId"] = json!("t");
    policy_call_from_acp(&acp(json!({
        "sessionId": "s",
        "toolCall": tool_call,
        "options": [
            { "optionId": "a", "name": "Allow", "kind": "allow_once" },
            { "optionId": "r", "name": "Reject", "kind": "reject_once" },
        ],
    })))
}

fn titled(kind: &str, pattern: &str, decision: &str) -> Value {
    json!({ "match": { "kind": kind, "titlePattern": pattern }, "decision": decision })
}

/// Title rules written against what ACP asks carry, as a person would write them.
fn title_rules() -> Vec<Value> {
    vec![
        read_shown("src/secret", "", "deny"),
        read_shown("src/a.ts", r" \(3 - 7\)$", "ask"),
        titled("execute", "^git push", "ask"),
        titled("search", "password", "deny"),
        titled("search", "^Find", "allow"),
        titled("fetch", r"^Fetch https://example\.com/", "allow"),
        json!({ "match": { "titlePattern": "^github: create_issue$" }, "decision": "deny" }),
    ]
}

fn typed_rules() -> PermissionPolicy {
    let mut rules = vec![json!({ "match": { "kind": "execute", "command": "rm *" }, "decision": "deny" })];
    rules.extend(title_rules());
    rules.push(json!({ "match": { "kind": "read", "pathPrefix": "/etc/" }, "decision": "allow" }));
    let mut policy = policy(Ask, Value::Array(rules));
    policy.rules.extend(DEFAULT_PERMISSION_POLICY.rules.iter().cloned());
    policy
}

fn title_restrictions() -> PermissionPolicy {
    let mut rules = title_rules();
    rules.retain(|rule| rule["decision"] != "allow");
    rules.push(json!({ "match": { "kind": "edit", "scope": "outside-workspace" }, "decision": "deny" }));
    policy(Allow, Value::Array(rules))
}

fn strictness(decision: PermissionDecision) -> u8 {
    match decision {
        Deny => 2,
        Ask => 1,
        Allow => 0,
    }
}

fn by_rule(decision: PermissionDecision, index: usize) -> PermissionExplanation {
    PermissionExplanation {
        rule_index: Some(index),
        ..PermissionExplanation::new(decision, PermissionBasis::Rule)
    }
}

/// `text` with what a regular expression reads as more than itself escaped.
fn escaped(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if r".*+?^${}()|[]\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[test]
fn one_decision_for_a_call_on_either_route() {
    let ws = Workspace::new();
    for (label, policy) in [
        ("the default policy", DEFAULT_PERMISSION_POLICY.clone()),
        ("typed rules", typed_rules()),
        ("allow by default, with title restrictions", title_restrictions()),
    ] {
        for (name, case) in ws.cases() {
            let via_acp = ws.explain(&policy, &case.acp);
            let via_sdk = ws.explain(&policy, &case.sdk);
            if case.exact {
                assert_eq!(via_sdk, via_acp, "{name}, under {label}");
            } else {
                // Never looser than the ACP ask, whatever the title.
                assert!(
                    strictness(via_sdk.decision) >= strictness(via_acp.decision),
                    "{name}, under {label}"
                );
            }
        }
    }
}

#[test]
fn holds_title_restrictions_written_against_the_acp_ask_on_the_sdk_route() {
    let ws = Workspace::new();
    let typed = typed_rules();
    let cases = ws.cases();
    let by = |name: &str| {
        let (_, case) = cases.iter().find(|(case, _)| case.starts_with(name)).expect("a case");
        case
    };
    for (name, acp, sdk) in [
        ("a read of a secret file", Deny, Deny),
        ("a read of a line range", Ask, Ask),
        ("a push", Ask, Ask),
        ("a grep", Deny, Deny),
        ("an MCP tool", Deny, Deny),
        // A glob's ask is not reproduced: no allow decides it, and every search title restriction
        // holds for it (here the deny written for greps), so it is stricter, never looser.
        ("a glob", Allow, Deny),
        ("a fetch", Allow, Allow),
        ("a read inside the workspace", Allow, Allow),
        ("a command", Ask, Ask),
        ("a compound command", Deny, Deny),
        ("a write to Orrery's permission sidecar", Deny, Deny),
    ] {
        let case = by(name);
        assert_eq!(ws.explain(&typed, &case.acp).decision, acp, "{name}");
        assert_eq!(ws.explain(&typed, &case.sdk).decision, sdk, "{name}");
    }
    let store = ws.explain(&typed, &by("a read of Orrery's store").sdk);
    assert_eq!(store.basis, PermissionBasis::Protected);
}

#[test]
fn holds_a_title_rule_written_against_the_hooks_form_of_the_title_too() {
    let ws = Workspace::new();
    // The hook titles a read by its absolute path; a deny written for that form holds here as well.
    let pattern = format!("^Read {}", escaped(&ws.at("src/a")));
    let call = ws.read().sdk;
    assert_eq!(call.title, format!("Read {}", shown("src/a.ts")));
    assert_eq!(call.title_forms, [format!("Read {}", ws.at("src/a.ts"))]);
    let denied = policy(Allow, json!([titled("read", &pattern, "deny")]));
    assert_eq!(ws.explain(&denied, &call).decision, Deny);
    // No allow is matched by the other form.
    let allowed = policy(Ask, json!([titled("read", &pattern, "allow")]));
    assert_eq!(ws.explain(&allowed, &call).decision, Ask);
}

/* ------------- overlapping restrictions only get stricter (#1303 review) ------------------ */

/// A rule about reads by the hook's form of the title, which has the absolute path.
fn by_hook_form(ws: &Workspace, decision: &str) -> Value {
    titled("read", &format!("^Read {}", escaped(&ws.at("src"))), decision)
}

#[test]
fn an_ask_met_only_by_the_hooks_form_does_not_shadow_a_deny_the_acp_title_meets() {
    let ws = Workspace::new();
    let rules = [by_hook_form(&ws, "ask"), read_shown("src/a", "", "deny")];
    assert_eq!(ws.both(&rules, &ws.read()), [by_rule(Deny, 1), by_rule(Deny, 1)]);
}

#[test]
fn an_earlier_allow_with_no_title_does_not_end_the_hook_form_pass_ahead_of_its_deny() {
    let ws = Workspace::new();
    let inside = json!({ "match": { "kind": "read", "scope": "workspace" }, "decision": "allow" });
    let [via_acp, via_sdk] = ws.both(&[inside.clone(), by_hook_form(&ws, "deny")], &ws.read());
    // The ACP route is unchanged: its first match, the allow, decides.
    assert_eq!(via_acp, by_rule(Allow, 0));
    assert_eq!(via_sdk, by_rule(Deny, 1));
    // A hook-form ask behind both an allow and an ACP-title ask still counts, and a later deny beats it.
    let stacked = [inside, by_hook_form(&ws, "ask"), by_hook_form(&ws, "deny")];
    let [_, stacked] = ws.both(&stacked, &ws.read());
    assert_eq!(stacked, by_rule(Deny, 2));
}

#[test]
fn a_deny_met_only_by_the_hooks_form_holds_over_an_ask_the_acp_title_meets() {
    let ws = Workspace::new();
    let rules = [read_shown("src/a", "", "ask"), by_hook_form(&ws, "deny")];
    let [via_acp, via_sdk] = ws.both(&rules, &ws.read());
    assert_eq!(via_acp.decision, Ask);
    assert_eq!(via_sdk, by_rule(Deny, 1));
}

#[test]
fn on_an_uncertain_title_an_earlier_ask_does_not_shadow_a_later_deny() {
    let ws = Workspace::new();
    let deny = titled("search", "password", "deny");
    let rules = [titled("search", "^Find", "ask"), deny.clone()];
    assert_eq!(ws.both(&rules, &ws.grep()), [by_rule(Deny, 1), by_rule(Deny, 1)]);
    // An ask the ACP title itself meets first stays first on the ACP route, as before.
    let acp_first = [titled("search", "^grep", "ask"), deny];
    assert_eq!(ws.both(&acp_first, &ws.grep()), [by_rule(Ask, 0), by_rule(Deny, 1)]);
}

#[test]
fn an_earlier_non_title_ask_does_not_shadow_a_deny_on_an_uncertain_title() {
    let ws = Workspace::new();
    let rules = [
        json!({ "match": { "kind": "search" }, "decision": "ask" }),
        titled("search", "password", "deny"),
    ];
    let [_, via_sdk] = ws.both(&rules, &ws.grep());
    assert_eq!(via_sdk, by_rule(Deny, 1));
}

/// Every order of these rules.
fn orders(rules: &[Value]) -> Vec<Vec<Value>> {
    if rules.len() <= 1 {
        return vec![rules.to_vec()];
    }
    let mut out = Vec::new();
    for (index, first) in rules.iter().enumerate() {
        let mut rest = rules.to_vec();
        rest.remove(index);
        for order in orders(&rest) {
            out.push([vec![first.clone()], order].concat());
        }
    }
    out
}

#[test]
fn in_every_order_of_overlapping_allows_asks_and_denies_the_sdk_call_is_never_looser() {
    let ws = Workspace::new();
    let for_read = [
        read_shown("src/a", "", "allow"),
        read_shown("src/", "", "ask"),
        by_hook_form(&ws, "ask"),
        titled("read", &format!("^Read {}", escaped(&ws.ws)), "deny"),
        json!({ "match": { "kind": "read", "scope": "workspace" }, "decision": "allow" }),
    ];
    let for_grep = [
        titled("search", "^grep", "allow"),
        titled("search", "^Find", "ask"),
        titled("search", "password", "deny"),
        json!({ "match": { "kind": "search" }, "decision": "ask" }),
        json!({ "match": { "kind": "search", "scope": "workspace" }, "decision": "allow" }),
    ];
    for (rules, case) in [(for_read, ws.read()), (for_grep, ws.grep())] {
        let orders = orders(&rules);
        assert_eq!(orders.len(), 120);
        for order in orders {
            let [via_acp, via_sdk] = ws.both(&order, &case);
            assert!(
                strictness(via_sdk.decision) >= strictness(via_acp.decision),
                "{order:?}"
            );
            // Any deny that may hold for the uncertain grep wins, wherever it sits; so does the
            // read's deny met by the hook's form, whatever allow comes before it.
            assert_eq!(via_sdk.decision, Deny, "{order:?}");
        }
    }
}

/* ------------------------------------------------------------------------------------------ */

#[test]
fn reproduces_the_adapters_titles_and_claims_none_it_cannot() {
    let ws = Workspace::new();
    let title = |name: &str, input: Value| claude_acp_title(name, input.as_object().expect("an input"), &ws.ws);
    let file = |path: &str| json!({ "file_path": path });
    for (name, input, expected) in [
        ("Bash", json!({ "command": "ls -la" }), "ls -la"),
        ("Bash", json!({}), "Terminal"),
        ("Read", file(&ws.at("src/a.ts")), &format!("Read {}", shown("src/a.ts"))),
        (
            "Read",
            json!({ "file_path": ws.at("src/a.ts"), "offset": 10 }),
            &format!("Read {} (from line 10)", shown("src/a.ts")),
        ),
        (
            "Read",
            json!({ "file_path": "/etc/hosts", "limit": 2 }),
            "Read /etc/hosts (1 - 2)",
        ),
        ("Read", json!({}), "Read File"),
        (
            "Write",
            json!({ "file_path": ws.at("x.md"), "content": "" }),
            "Write x.md",
        ),
        ("Edit", file(&ws.ws), "Edit "),
        (
            "WebFetch",
            json!({ "url": "https://a.example/", "offset": 100 }),
            "Fetch https://a.example/ (from char 100)",
        ),
        ("WebSearch", json!({ "query": "q" }), r#"Search "q""#),
        ("mcp__github__create_issue", json!({}), "github: create_issue"),
        ("SomeNewTool", json!({}), "SomeNewTool"),
    ] {
        assert_eq!(title(name, input.clone()).as_deref(), Some(expected), "{name} {input}");
    }
    // Inputs the adapter would turn into text its own way, and tools with their own reporters.
    assert_eq!(title("Read", json!({ "file_path": "/x", "limit": "5" })), None);
    assert_eq!(title("WebFetch", json!({ "url": 42 })), None);
    assert_eq!(title("Write", json!({ "path": "/x" })), None);
    for name in [
        "Grep",
        "Glob",
        "NotebookEdit",
        "Agent",
        "Task",
        "TodoWrite",
        "MultiEdit",
        "Skill",
    ] {
        assert_eq!(title(name, json!({})), None, "{name}");
    }
    assert!(ws.sdk("Grep", json!({ "pattern": "x" })).approximate);
    assert!(!ws.sdk("Bash", json!({ "command": "ls" })).approximate);
}

#[tokio::test]
async fn records_no_standing_allow_for_a_call_whose_ask_orrery_could_not_reproduce() {
    local(async {
        let ws = Workspace::new();
        let recorded = record_always_decision(RecordAlwaysOptions {
            file: ws.dir.at("always.json"),
            agent_id: "claude".to_owned(),
            request: ws.sdk("Grep", json!({ "pattern": "x", "path": ws.at("src") })),
            decision: AlwaysDecision::Allow,
            workspace_cwd: Some(ws.ws.clone()),
            expires_at: None,
            rules: None,
            now: None,
            lock: SidecarLock::default(),
        })
        .await
        .unwrap();
        let refused = recorded.refused.expect("a refusal");
        assert_eq!(refused.reason, PermissionDeriveRefusal::UnverifiedIdentity);
        assert!(recorded.added.is_empty());
    })
    .await;
}

#[test]
fn maps_an_acp_request_field_for_field_with_an_mcp_claim_from_its_metadata() {
    let call = ask(json!({
        "title": "create_issue(title: x)",
        "kind": "other",
        "rawInput": { "title": "x" },
        "locations": [{ "path": "a" }, { "path": "b" }],
        "_meta": { "gemini-cli": { "mcp": { "server_name": "github", "tool_name": "create_issue" } } },
    }));
    assert_eq!(
        call,
        PolicyCall {
            title: "create_issue(title: x)".to_owned(),
            kind: "other".to_owned(),
            input: Some(json!({ "title": "x" })),
            locations: vec!["a".to_owned(), "b".to_owned()],
            mcp_claim: Some(McpToolClaim {
                source: McpToolClaimSource::GeminiCliMeta,
                identity: Some(McpToolIdentity {
                    server: "github".to_owned(),
                    tool: "create_issue".to_owned(),
                }),
            }),
            ..PolicyCall::default()
        }
    );
    // What the agent left out reads as it always did: no title, kind `other`, no locations.
    let bare = acp(json!({ "sessionId": "s", "toolCall": { "toolCallId": "t" }, "options": [] }));
    assert_eq!(
        policy_call_from_acp(&bare),
        PolicyCall {
            kind: "other".to_owned(),
            ..PolicyCall::default()
        }
    );
}

#[tokio::test]
async fn gives_the_same_call_facts_and_the_same_judged_answer_on_either_route() {
    local(async {
        let ws = Workspace::new();
        let policy = PermissionPolicy {
            judged: vec![JudgedPolicyRule {
                r#match: PermissionRuleMatch {
                    kind: Some(ToolKind::Read),
                    ..Default::default()
                },
                criterion: "reads under src".to_owned(),
                rule_id: "config:0".to_owned(),
                rule_revision: "r0".to_owned(),
                mcp: None,
                network: None,
                advice: None,
            }],
            ..DEFAULT_PERMISSION_POLICY.clone()
        };
        let (_, outside) = ws
            .cases()
            .into_iter()
            .find(|(name, _)| *name == "a read outside the workspace")
            .expect("a case");
        let facts = |call: &PolicyCall| {
            let facts = call_facts(call, Some(&ws.scope));
            (
                facts.kind.to_owned(),
                facts.command_like,
                facts.claimed,
                facts.claimed_title,
            )
        };
        assert_eq!(facts(&outside.sdk), facts(&outside.acp));
        let now = policy.clone();
        let lane = judged_lane(JudgedLaneOptions {
            judge: Rc::new(|_, _| {
                Box::pin(async { Err(OrreryError::plain("not asked: the read is outside the workspace")) })
            }),
            command: None,
            reload: Rc::new(move || {
                let now = now.clone();
                Box::pin(async move { Ok(now) })
            }),
            reads: true,
            local_host: true,
            io: None,
            redact: Rc::new(str::to_owned),
        });
        let signal = AbortController::new().signal();
        let answer = async |call: &PolicyCall| {
            lane.decide(&policy, call, Some(&ws.scope), &signal, None)
                .await
                .expect("an answer")
        };
        assert_eq!(answer(&outside.sdk).await, answer(&outside.acp).await);
    })
    .await;
}
