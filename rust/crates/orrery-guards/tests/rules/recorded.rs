//! Made-up commands, calls and policies, answered as the TypeScript answers them
//! (`rust/vectors/guards/{command-words,permissions,title-patterns,wide-rules}.rec.mjs`).

use orrery_contracts::acp::ToolCallUpdate;
use orrery_guards::permissions::{PermissionEvalContext, explain_permission, judged_policy_rule};
use orrery_guards::policy_call::{PolicyCall, policy_call_from_acp_tool_call};
use orrery_js::json;
use orrery_js::regexp::RegExp;
use orrery_model::command_words as words;
use orrery_model::permission as policy;
use orrery_model::{JudgedPermissionRule, PermissionDecision, PermissionRule};
use orrery_vectors::Answer;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn check<T: DeserializeOwned>(name: &str, run: impl Fn(T) -> Value) {
    orrery_vectors::load(&format!("guards/{name}")).check_values(|case| Answer::json(&run(case.input())));
}

/// `value` without its fields that are `null`: what an optional field that is absent is in JSON.
fn without_nulls(mut value: Value) -> Value {
    if let Value::Object(fields) = &mut value {
        fields.retain(|_, field| !field.is_null());
    }
    value
}

fn claim_json(claim: &words::McpToolClaim) -> Value {
    let source = match claim.source {
        words::McpToolClaimSource::GeminiCliMeta => "gemini-cli-meta",
        words::McpToolClaimSource::CodexAppServerElicitation => "codex-app-server-elicitation",
    };
    let identity = claim.identity.as_ref();
    without_nulls(json!({
        "source": source,
        "verified": false,
        "identity": identity.map(|tool| json!({ "server": tool.server, "tool": tool.tool })),
    }))
}

#[test]
fn reads_a_command_line_into_words() {
    check("command-words.parse", |text: String| {
        let parsed = words::parse_command(&text);
        let part = |part: &words::CommandPart| {
            without_nulls(json!({ "words": part.words, "loose": part.loose, "unsure": part.unsure }))
        };
        let parts: Vec<_> = parsed.parts.iter().map(part).collect();
        without_nulls(json!({ "parts": parts, "unreadable": parsed.unreadable }))
    });
}

#[test]
fn reads_a_rules_command() {
    check("command-words.pattern", |text: String| {
        let pattern = words::parse_command_pattern(&text);
        json!(pattern.map(|pattern| json!({ "words": pattern.words, "rest": pattern.rest })))
    });
}

#[test]
fn offers_the_wider_command_rules() {
    check("command-words.broader", |text: String| {
        json!(words::broader_command_patterns(&text))
    });
}

#[test]
fn catches_a_command_by_a_rules_words() {
    #[derive(Deserialize)]
    struct Input {
        pattern: String,
        text: String,
    }
    check("command-words.catches", |input: Input| {
        let pattern = words::parse_command_pattern(&input.pattern);
        let caught = |part: &words::CommandPart| {
            let caught = pattern.as_ref().map(|pattern| words::command_catches(pattern, part));
            json!([caught, words::neutral_part(part)])
        };
        words::parse_command(&input.text).parts.iter().map(caught).collect()
    });
}

#[test]
fn finds_the_command_and_the_mcp_tool_of_a_call() {
    check("command-words.call", |call: Value| {
        let title = call.get("title").and_then(Value::as_str);
        let claim = words::mcp_tool_claim_of(call.get("_meta"));
        json!({
            "command": words::command_text_of(title, call.get("rawInput")),
            "claim": claim.as_ref().map(claim_json),
        })
    });
}

#[test]
fn names_a_program_and_quotes_a_word() {
    check(
        "command-words.word",
        |word: String| json!({ "program": words::program_name(&word), "quoted": words::quote_word(&word) }),
    );
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Policy {
    default: PermissionDecision,
    rules: Vec<PermissionRule>,
    #[serde(default)]
    commands_restricted: bool,
    origins: Option<Vec<Origin>>,
}

#[derive(Deserialize)]
struct Origin {
    layer: String,
    index: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Context {
    workspace_cwd: Option<String>,
}

#[derive(Deserialize)]
struct Asked {
    policy: Policy,
    call: Value,
    ctx: Context,
}

fn explained(asked: Asked, call: &PolicyCall) -> Value {
    let origin = |origin: Origin| policy::PermissionRuleOrigin {
        layer: match &*origin.layer {
            "config" => policy::PermissionRuleLayer::Config,
            "sidecar" => policy::PermissionRuleLayer::Sidecar,
            _ => policy::PermissionRuleLayer::Default,
        },
        index: origin.index,
        file: None,
        revision: None,
        capped: false,
    };
    let origins = asked.policy.origins;
    let policy = policy::PermissionPolicy {
        default: asked.policy.default,
        rules: asked.policy.rules,
        commands_restricted: asked.policy.commands_restricted,
        origins: origins.map(|origins| origins.into_iter().map(origin).collect()),
        ..Default::default()
    };
    let ctx = PermissionEvalContext {
        workspace_cwd: asked.ctx.workspace_cwd,
        protected_paths: None,
    };
    let found = explain_permission(&policy, call, Some(&ctx));
    without_nulls(json!({
        "decision": found.decision,
        "basis": found.basis.as_str(),
        "ruleIndex": found.rule_index,
        "origin": found.origin.map(|origin| json!({ "layer": origin.layer.as_str(), "index": origin.index })),
    }))
}

#[test]
fn decides_an_acp_ask() {
    check("permissions.asked", |asked: Asked| {
        let mut call = asked.call.as_object().cloned().unwrap_or_default();
        call.insert("toolCallId".to_owned(), json!("t"));
        let call = policy_call_from_acp_tool_call(&ToolCallUpdate(call));
        explained(asked, &call)
    });
}

fn decides_calls(name: &str) {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Call {
        title: String,
        kind: String,
        input: Option<Value>,
        locations: Vec<String>,
        #[serde(default)]
        title_forms: Vec<String>,
        #[serde(default)]
        approximate: bool,
    }
    check(name, |asked: Asked| {
        let call: Call = json::from_value(asked.call.clone()).expect("a recorded call");
        let call = PolicyCall {
            title: call.title,
            kind: call.kind,
            input: call.input,
            locations: call.locations,
            title_forms: call.title_forms,
            approximate: call.approximate,
            ..Default::default()
        };
        explained(asked, &call)
    });
}

#[test]
fn decides_a_call_of_another_route() {
    decides_calls("permissions.call");
}

#[test]
fn decides_a_call_that_names_several_files_by_rules_with_paths_and_saved_ones() {
    decides_calls("wide-rules.files");
}

#[test]
fn derives_the_rule_an_always_answer_saves() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Facts {
        kind: Option<String>,
        title: Option<String>,
        command: Option<String>,
        paths: Vec<String>,
        workspace_cwd: Option<String>,
    }
    #[derive(Deserialize)]
    struct Input {
        facts: Facts,
        meta: Option<Value>,
        decision: PermissionDecision,
    }
    check("permissions.derive", |Input { facts, meta, decision }: Input| {
        let claim = words::mcp_tool_claim_of(meta.as_ref());
        let facts = policy::PermissionRequestFacts {
            kind: facts.kind.as_deref(),
            title: facts.title.as_deref(),
            command: facts.command.as_deref(),
            paths: &facts.paths,
            workspace_cwd: facts.workspace_cwd.as_deref(),
            mcp_claim: claim.as_ref(),
        };
        match policy::derive_permission_rules(&facts, decision) {
            Ok(rules) => json!({ "ok": true, "rules": rules }),
            Err(refused) => json!({ "ok": false, "reason": refused.reason.as_str(), "detail": refused.detail }),
        }
    });
}

#[test]
fn gives_a_judged_rule_its_revision() {
    #[derive(Deserialize)]
    struct Input {
        rule: JudgedPermissionRule,
        id: String,
    }
    check("permissions.revision", |Input { rule, id }: Input| {
        let rule = judged_policy_rule(&rule, id);
        without_nulls(json!({
            "match": rule.r#match,
            "criterion": rule.criterion,
            "ruleId": rule.rule_id,
            "ruleRevision": rule.rule_revision,
            "mcp": rule.mcp,
            "network": rule.network,
            "advice": rule.advice,
        }))
    });
}

#[test]
fn knows_a_rule_for_every_call() {
    check("permissions.wildcard", |rule: PermissionRule| {
        json!(policy::is_wildcard_permission_rule(&rule))
    });
}

#[test]
fn knows_which_title_patterns_and_paths_narrow_a_rule_to_something() {
    let wild = |fields: Value| {
        let mut allow = json!({ "match": { "kind": "edit" }, "decision": "allow" });
        if let (Some(m), Value::Object(fields)) = (allow["match"].as_object_mut(), fields) {
            m.extend(fields);
        }
        json!(policy::is_wildcard_permission_rule(
            &json::from_value(allow).expect("a rule")
        ))
    };
    check("wide-rules.title", |title: String| {
        wild(json!({ "titlePattern": title }))
    });
    check("wide-rules.path", wild);
}

#[test]
fn matches_title_patterns_as_javascript_does_and_refuses_the_same_ones() {
    let agrees = |case: &orrery_vectors::Case| {
        // Half characters stand here as private ones, so the case is read as this port reads JSON.
        let input = json::parse(&case.input).expect("a case");
        let text = |value: &Value| value.as_str().expect("a text").to_owned();
        let found = match RegExp::new(&text(&input["pattern"]), &text(&input["flags"])) {
            Err(_) => json!({ "refused": "SyntaxError" }),
            Ok(regexp) => input["texts"]
                .as_array()
                .expect("texts")
                .iter()
                .map(|one| {
                    let found = regexp.exec(one.as_str()?)?;
                    let groups = (0..found.len()).map(|group| json!(found.get(group)));
                    Some(json!(
                        [json!(found.index)].into_iter().chain(groups).collect::<Vec<_>>()
                    ))
                })
                .map(|found| found.unwrap_or_default())
                .collect(),
        };
        Answer::Output(json::stringify(&found))
    };
    orrery_vectors::load("guards/title-patterns.exec").check(agrees);
    orrery_vectors::load("guards/title-patterns.pieces").check(agrees);
}
