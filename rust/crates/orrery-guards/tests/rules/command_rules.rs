//! Command-word rules (#702): "all git except push", `npm *`, and the ways a text match is
//! dodged. A command rule can deny or ask, never allow (#702 review): words are what the agent
//! shows, not what runs. Its match is lenient, part by part, and the strictest part wins.
//!
//! Ported from packages/agents/test/command-rules.test.ts.

use std::cell::RefCell;

use orrery_base::OrreryError;
use orrery_guards::permissions::{PolicyLoad, decide_permission};
use orrery_guards::policy_call::{PolicyCall, policy_call_from_acp};
use orrery_model::command_words::{
    CommandPart, CommandPattern, broader_command_patterns, command_text_of, parse_command, parse_command_pattern,
};
use orrery_model::permission::{
    PermissionDeriveRefusal, PermissionPolicy, PermissionRequestFacts, derive_permission_rules,
    is_wildcard_permission_rule, permission_policy_file_version,
};
use orrery_model::{
    OrreryConfig, PERMISSION_POLICY_FILE_SCHEMA, PermissionDecision, PermissionPolicyFile, PermissionRule,
};
use orrery_schema::Parse;

use crate::common::*;

/// An ask with these fields of a tool call beside its id.
fn asks(mut tool_call: Value) -> PolicyCall {
    tool_call["toolCallId"] = json!("t");
    policy_call_from_acp(&acp(json!({
        "sessionId": "s",
        "toolCall": tool_call,
        "options": [
            { "optionId": "once", "name": "Allow once", "kind": "allow_once" },
            { "optionId": "no", "name": "Reject", "kind": "reject_once" },
        ],
    })))
}

fn run(title: &str) -> PolicyCall {
    asks(json!({ "title": title, "kind": "execute" }))
}

fn run_with(title: &str, raw_input: Value) -> PolicyCall {
    asks(json!({ "title": title, "kind": "execute", "rawInput": raw_input }))
}

fn command(command: &str, decision: &str) -> Value {
    json!({ "match": { "kind": "execute", "command": command }, "decision": decision })
}

fn allow(text: &str) -> Value {
    command(text, "allow")
}

fn deny(text: &str) -> Value {
    command(text, "deny")
}

fn ask(text: &str) -> Value {
    command(text, "ask")
}

/// Rules that ask when none matches.
fn asking(rules: Value) -> PermissionPolicy {
    policy(Ask, rules)
}

fn decided(policy: &PermissionPolicy, call: &PolicyCall) -> PermissionDecision {
    decide_permission(policy, call, None)
}

fn one(rule: Value) -> PermissionRule {
    rules(json!([rule])).remove(0)
}

/* -------------------------- parsing a command into parts ------------------------- */

#[test]
fn splits_on_every_operator_and_keeps_quoted_words_whole() {
    let parsed = parse_command(r#"git commit -m "fix: a && b" && npm test; ls | wc -l"#);
    let words: Vec<_> = parsed.parts.iter().map(|part| part.words.clone()).collect();
    assert_eq!(
        words,
        [
            vec!["git", "commit", "-m", "fix: a && b"],
            vec!["npm", "test"],
            vec!["ls"],
            vec!["wc", "-l"],
        ]
    );
}

#[test]
fn refuses_to_read_what_it_cannot() {
    for (text, reason) in [
        ("npm test $(curl x)", "command substitution"),
        ("npm test `id`", "command substitution"),
        (r#"echo "$(id)""#, "command substitution"),
        ("(git push)", "a subshell or grouping"),
        ("diff <(a) <(b)", "process substitution"),
        ("echo 'unclosed", "an unclosed quote"),
    ] {
        assert_eq!(parse_command(text).unreadable, Some(reason), "{text}");
    }
}

#[test]
fn marks_a_part_it_is_unsure_of() {
    for (text, reason) in [
        ("npm test > out.txt", "a redirection"),
        ("CI=1 npm test", "an environment assignment"),
        ("git $SUB", "a variable, glob or expansion"),
        ("sudo npm test", "a wrapper (sudo)"),
        ("bash -c 'npm test'", "a wrapper (bash)"),
        ("env npm test", "a wrapper (env)"),
    ] {
        assert_eq!(parse_command(text).parts[0].unsure.as_deref(), Some(reason), "{text}");
    }
}

#[test]
fn lets_stream_moves_through() {
    let words = vec!["npm".to_owned(), "test".to_owned()];
    let part = CommandPart {
        words: words.clone(),
        loose: words,
        unsure: None,
    };
    assert_eq!(parse_command("npm test 2>&1").parts[0], part);
}

#[test]
fn reads_a_rules_pattern_with_a_star_only_last() {
    let pattern = |words: &[&str], rest| {
        Some(CommandPattern {
            words: words.iter().map(|word| (*word).to_owned()).collect(),
            rest,
        })
    };
    assert_eq!(parse_command_pattern("npm *"), pattern(&["npm"], true));
    assert_eq!(parse_command_pattern("git push"), pattern(&["git", "push"], false));
    assert_eq!(parse_command_pattern("'*'"), pattern(&["*"], false));
    for bad in ["*", "", "git * push", "a && b", "$X *", "npm > f"] {
        assert_eq!(parse_command_pattern(bad), None, "{bad}");
    }
}

#[test]
fn takes_the_command_from_raw_input_before_the_title() {
    let text = |title: &str, raw: Option<Value>| command_text_of(Some(title), raw.as_ref());
    let sent = |command: Value| Some(json!({ "command": command }));
    assert_eq!(
        text("Run command", sent(json!("npm test"))).as_deref(),
        Some("npm test")
    );
    assert_eq!(
        text("x", sent(json!(["bash", "-lc", "git push"]))).as_deref(),
        Some("git push")
    );
    assert_eq!(
        text("x", sent(json!(["git", "commit", "-m", "a b"]))).as_deref(),
        Some("git commit -m 'a b'")
    );
    assert_eq!(text("`npm test`", None).as_deref(), Some("npm test"));
    assert_eq!(text("  ", None), None);
}

/* ------------- all git except push, and asking before npm publish ---------------- */

fn no_push() -> PermissionPolicy {
    asking(json!([deny("git push"), ask("npm publish")]))
}

#[test]
fn denies_every_way_of_writing_the_denied_command() {
    for title in [
        "git push",
        "git push origin main",
        "git -C repo push",
        "/usr/bin/git push",
        "cd x && git push",
        "npm test && git push",
        "sudo git push",
        "bash -c 'git push --force'",
        "git log; git push",
        "npm publish && git push",
    ] {
        assert_eq!(decided(&no_push(), &run(title)), Deny, "{title}");
    }
}

#[test]
fn asks_for_the_command_that_is_to_be_asked_and_for_one_no_rule_names() {
    for title in [
        "npm publish",
        "npm publish --tag next",
        "npm test && npm publish",
        "sudo npm publish",
        "npm test",
    ] {
        assert_eq!(decided(&no_push(), &run(title)), Ask, "{title}");
    }
}

#[test]
fn matches_the_command_the_agent_will_run_not_the_title_it_shows() {
    let decided = |title: &str, command: Value| decided(&no_push(), &run_with(title, json!({ "command": command })));
    assert_eq!(decided("npm test", json!("git push")), Deny);
    assert_eq!(decided("git push", json!("npm test")), Ask);
    assert_eq!(decided("Run command", json!(["bash", "-lc", "git push"])), Deny);
}

#[test]
fn is_first_match_per_part() {
    let early = asking(json!([ask("git *"), deny("git push")]));
    assert_eq!(decided(&early, &run("git push")), Ask);
}

#[test]
fn never_allows_by_a_command_rule_even_one_that_reached_the_matcher() {
    assert_eq!(decided(&asking(json!([allow("npm *")])), &run("npm test")), Ask);
    let both = asking(json!([allow("npm test"), deny("git push")]));
    assert_eq!(decided(&both, &run("npm test && git push")), Deny);
}

#[test]
fn leaves_a_policy_with_no_command_rule_deciding_as_before() {
    let old = asking(json!([legacy_allow()]));
    assert_eq!(decided(&old, &run("npm test && rm -rf ~")), Allow);
}

#[test]
fn never_applies_a_command_rule_to_a_call_that_is_not_an_execute() {
    let read = asks(json!({ "title": "git push", "kind": "read" }));
    assert_eq!(decided(&policy(Allow, json!([deny("git push")])), &read), Allow);
}

/* -------------- a policy that restricts commands allows none (#702 review) ---------------- *
 * An evaluated policy layers the config, the sidecar and the defaults, so a legacy allow can
 * sit beside a command rule written elsewhere. None of them may approve a command.
 * ------------------------------------------------------------------------------------------ */

fn legacy_allow() -> Value {
    json!({ "match": { "kind": "execute", "titlePattern": "^npm " }, "decision": "allow" })
}

fn kindless() -> Value {
    json!({ "match": { "titlePattern": "^npm " }, "decision": "allow" })
}

#[test]
fn asks_where_a_legacy_title_allow_comes_before_a_command_restriction() {
    let mixed = asking(json!([legacy_allow(), deny("git push")]));
    assert_eq!(decided(&mixed, &run("npm test")), Ask);
    assert_eq!(decided(&mixed, &run("npm test && rm -rf ~")), Ask);
    // A deny still wins, wherever its part is.
    assert_eq!(decided(&mixed, &run("npm test && git push")), Deny);
    // The legacy allow's own title is never proof either.
    assert_eq!(
        decided(&asking(json!([kindless(), deny("git push")])), &run("npm test")),
        Ask
    );
}

#[test]
fn asks_where_the_fallthrough_is_allow() {
    let open = policy(Allow, json!([deny("git push")]));
    assert_eq!(decided(&open, &run("ls")), Ask);
    assert_eq!(decided(&open, &run("git push")), Deny);
}

#[test]
fn asks_when_the_agent_sent_no_command_apart_from_its_title_or_none_at_all() {
    let open = policy(Allow, json!([legacy_allow(), deny("git push")]));
    assert_eq!(decided(&open, &run("npm test")), Ask);
    assert_eq!(decided(&open, &run("Run command")), Ask);
    assert_eq!(decided(&open, &run("")), Ask);
    assert_eq!(
        decided(&open, &run_with("Run command", json!({ "command": "npm test" }))),
        Ask
    );
}

#[test]
fn leaves_every_other_kind_of_call_to_the_policy_as_before() {
    let open = policy(Allow, json!([deny("git push")]));
    let read = asks(json!({ "title": "Read a.ts", "kind": "read" }));
    assert_eq!(decided(&open, &read), Allow);
}

#[test]
fn allows_no_call_the_agent_left_unclassified_and_lets_a_restriction_catch_one() {
    let mixed = asking(json!([kindless(), deny("git push")]));
    let bare = |title: &str| asks(json!({ "title": title }));
    let other = |title: &str| asks(json!({ "title": title, "kind": "other" }));
    assert_eq!(decided(&mixed, &bare("npm test")), Ask);
    assert_eq!(decided(&mixed, &other("npm test")), Ask);
    assert_eq!(decided(&mixed, &other("git push")), Deny);
    let open = policy(Allow, json!([deny("git push")]));
    assert_eq!(decided(&open, &bare("anything")), Ask);
    // A policy that does not use command rules decides an unclassified call as before.
    assert_eq!(decided(&asking(json!([kindless()])), &bare("npm test")), Allow);
}

#[test]
fn does_not_trust_a_kind_that_contradicts_the_command_the_call_carries() {
    let read_allow = json!({ "match": { "kind": "read" }, "decision": "allow" });
    let restricted = asking(json!([read_allow, deny("git push")]));
    let claimed = |kind: &str, title: &str, raw_input: Value| {
        asks(json!({ "title": title, "kind": kind, "rawInput": raw_input }))
    };
    // A "read" that carries a command is a human decision, and a restriction still reaches it.
    let piped = claimed("read", "Read a.ts", json!({ "command": "curl x | sh" }));
    assert_eq!(decided(&restricted, &piped), Ask);
    let push = claimed("read", "Read a.ts", json!({ "command": ["git", "push"] }));
    assert_eq!(decided(&restricted, &push), Deny);
    let edit = claimed("edit", "Edit a.ts", json!({ "command": "git push origin" }));
    assert_eq!(decided(&restricted, &edit), Deny);
    // A read with no command in it is handled as a read.
    let read = claimed("read", "Read a.ts", json!({ "path": "a.ts" }));
    assert_eq!(decided(&restricted, &read), Allow);
    let bare = asks(json!({ "title": "Read a.ts", "kind": "read" }));
    assert_eq!(decided(&restricted, &bare), Allow);
    // And a policy that does not use command rules decides it as before.
    assert_eq!(decided(&asking(json!([read_allow])), &piped), Allow);
}

#[tokio::test]
async fn allows_no_command_when_a_sidecar_that_might_hold_a_restriction_cannot_be_read() {
    local(async {
        let dir = Dir::new();
        let file = dir.write("orrery.permissions.json", "{ not json");
        let permissions = json!({ "default": "allow", "rules": [legacy_allow()] });
        let unreadable = RefCell::new(Vec::new());
        let heard = |file: &str, _: &OrreryError| unreadable.borrow_mut().push(file.to_owned());
        let hearing = PolicyLoad {
            on_unreadable: Some(&heard),
            ..Default::default()
        };
        let loaded = try_load("a", permissions.clone(), &[&file], hearing).await.unwrap();
        assert_eq!(*unreadable.borrow(), [file.as_str()]);
        // The configured allow comes ahead of the file, and still does not approve a command.
        assert_eq!(decided(&loaded, &run("npm test")), Ask);
        assert_eq!(decided(&loaded, &asks(json!({ "title": "npm test" }))), Ask);
        // Once the file is readable again and holds no command rule, the legacy allow is back.
        dir.write("orrery.permissions.json", r#"{"version":1,"agents":{}}"#);
        let repaired = try_load("a", permissions, &[&file], hearing).await.unwrap();
        assert_eq!(decided(&repaired, &run("npm test")), Allow);
    })
    .await;
}

/// What the configuration's schema says of an agent with these `permissions`: its issues, if any.
fn configuration(version: Option<i64>, permissions: Value) -> Result<(), String> {
    let mut config = json!({
        "agents": [{ "id": "a", "type": "acp", "command": "agent", "permissions": permissions }],
    });
    if let Some(version) = version {
        config["version"] = json!(version);
    }
    OrreryConfig::parse(&config)
        .map(drop)
        .map_err(|error| error.to_string())
}

#[test]
fn refuses_a_config_that_pairs_command_rules_with_an_allow_for_commands_and_says_what_to_change() {
    let restriction = || deny("git push");
    let any_command = json!({ "match": { "kind": "execute" }, "decision": "allow" });
    for permissions in [
        json!({ "rules": [restriction()], "default": "allow" }),
        json!({ "rules": [legacy_allow(), restriction()] }),
        json!({ "rules": [kindless(), restriction()] }),
        json!({ "rules": [restriction(), any_command] }),
    ] {
        let issues = configuration(Some(2), permissions).expect_err("a refusal");
        assert!(issues.contains("cannot also allow shell commands"), "{issues}");
    }
    // What it needs instead: ask by default, and allows that name a kind other than execute.
    let reads = json!({ "match": { "kind": "read", "scope": "workspace" }, "decision": "allow" });
    let asking = json!({ "rules": [restriction(), reads], "default": "ask" });
    assert_eq!(configuration(Some(2), asking), Ok(()));
    // An untouched legacy policy is still accepted as it was.
    let legacy = json!({ "rules": [legacy_allow()], "default": "allow" });
    assert_eq!(configuration(Some(2), legacy), Ok(()));
}

/* -------------------------- where command rules may be written ----------------------------- */

#[test]
fn ignores_every_command_allow_in_the_sidecar_and_keeps_a_deny() {
    for wide in ["bash *", "npm *", "npm test"] {
        assert!(is_wildcard_permission_rule(&one(allow(wide))), "{wide}");
    }
    assert!(!is_wildcard_permission_rule(&one(deny("bash *"))));
    assert!(!is_wildcard_permission_rule(&one(ask("npm publish"))));
}

#[test]
fn writes_a_sidecar_with_a_command_rule_as_version_3_and_refuses_one_as_version_1() {
    let document = |version: i64| json!({ "version": version, "agents": { "a": { "rules": [deny("git push")] } } });
    let parsed = |version| PERMISSION_POLICY_FILE_SCHEMA.read::<PermissionPolicyFile>(&document(version));
    let read = parsed(3).expect("a version 3 file");
    assert_eq!(permission_policy_file_version(&read.agents["a"].rules), 3);
    assert!(parsed(1).is_err());
}

#[test]
fn needs_config_version_2_for_a_command_rule_so_0_7_refuses_the_config() {
    let permissions = || json!({ "rules": [deny("git push")] });
    let issues = configuration(None, permissions()).expect_err("a refusal");
    assert!(issues.contains("version: 2"), "{issues}");
    assert_eq!(configuration(Some(2), permissions()), Ok(()));
    assert_eq!(configuration(Some(2), json!({ "rules": [] })), Ok(()));
}

#[test]
fn refuses_a_command_allow_in_the_config_at_any_version() {
    let issues = configuration(Some(2), json!({ "rules": [allow("npm *")] })).expect_err("a refusal");
    assert!(issues.contains("can deny or ask, not allow"), "{issues}");
}

#[test]
fn refuses_a_command_rule_that_is_not_a_pattern() {
    let rules = |command: &str| json!({ "rules": [{ "match": { "command": command }, "decision": "deny" }] });
    assert!(configuration(Some(2), rules("a && b")).is_err());
    assert_eq!(configuration(Some(2), rules("git push")), Ok(()));
}

/* -------------------------- saving a command rule from an answer --------------------------- */

fn derive(
    title: &str,
    command: &str,
    decision: PermissionDecision,
) -> Result<Vec<PermissionRule>, PermissionDeriveRefusal> {
    let facts = PermissionRequestFacts {
        kind: Some("execute"),
        title: Some(title),
        command: Some(command),
        ..Default::default()
    };
    derive_permission_rules(&facts, decision).map_err(|refused| refused.reason)
}

#[test]
fn never_saves_a_standing_allow_for_a_command() {
    for command in ["npm test", "git commit -m 'a b'"] {
        assert_eq!(
            derive("Run command", command, Allow),
            Err(PermissionDeriveRefusal::UnverifiedCommand),
            "{command}"
        );
    }
}

#[test]
fn names_the_command_in_a_deny_not_a_title_that_is_not_the_command() {
    assert_eq!(
        derive("Run command", "git commit -m 'a b'", Deny),
        Ok(rules(json!([deny("git commit -m 'a b'")])))
    );
    // Where the title is the command, the rule is the anchored title, as before.
    let titled = json!([{ "match": { "kind": "execute", "titlePattern": "^npm test$" }, "decision": "deny" }]);
    assert_eq!(derive("npm test", "npm test", Deny), Ok(rules(titled)));
}

#[test]
fn refuses_a_command_it_cannot_name_exactly() {
    for command in [
        "npm test && npm run lint",
        "sudo npm test",
        "npm test $(id)",
        "CI=1 npm test",
    ] {
        assert!(derive("Run command", command, Deny).is_err(), "{command}");
    }
}

#[test]
fn offers_wider_deny_rules_for_one_plain_command() {
    assert_eq!(broader_command_patterns("npm run build"), ["npm run *", "npm *"]);
    assert_eq!(broader_command_patterns("git -C repo status"), ["git *"]);
    assert_eq!(broader_command_patterns("cd pkg && npm test"), ["npm *"]);
    for none in [
        "npm",
        "bash -c 'npm test'",
        "sudo npm test",
        "npm test && git push",
        "npm test > f",
    ] {
        assert!(broader_command_patterns(none).is_empty(), "{none}");
    }
}
