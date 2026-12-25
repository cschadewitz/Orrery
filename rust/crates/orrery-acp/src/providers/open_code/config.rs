//! OpenCode's own configuration: which settings are reviewed, and whether its permission rules keep
//! every denial Orrery needs.

use orrery_js::json::{parse, stringify};
use serde_json::{Map, Value, json};

use super::{OPENCODE_REQUIRED_DENIES, REVIEWED_MODE};

/// One native rule as OpenCode 1.19.4 builds it from a `permission` block, in written order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenCodeRule {
    pub permission: String,
    pub pattern: String,
    pub action: String,
}

/// OpenCode's ruleset for one `permission` block: a string value is the rule for pattern `*`,
/// and a pattern map gives one rule per entry, both in written key order. Anything else is
/// reported, since OpenCode's schema would read it differently or refuse it.
pub fn open_code_rules(block: &Value, place: &str, problems: &mut Vec<String>) -> Vec<OpenCodeRule> {
    let Value::Object(block) = block else {
        problems.push(format!("OPENCODE_CONFIG: {place} must be an object"));
        return Vec::new();
    };
    let mut rules = Vec::new();
    let mut rule = |permission: &str, pattern: &str, action: &str| {
        rules.push(OpenCodeRule {
            permission: permission.to_owned(),
            pattern: pattern.to_owned(),
            action: action.to_owned(),
        });
    };
    for (permission, value) in block {
        match value {
            Value::String(action) => rule(permission, "*", action),
            Value::Object(patterns) => {
                for (pattern, action) in patterns {
                    match action {
                        Value::String(action) => rule(permission, pattern, action),
                        _ => problems.push(format!(
                            "OPENCODE_CONFIG: {place}.{permission}.{pattern} must be \"ask\" or \"deny\""
                        )),
                    }
                }
            }
            _ => problems.push(format!(
                "OPENCODE_CONFIG: {place}.{permission} must be \"ask\", \"deny\" or a pattern map of them"
            )),
        }
    }
    for OpenCodeRule { permission, action, .. } in &rules {
        match action.as_str() {
            "ask" | "deny" => {}
            "allow" => problems.push(format!(
                "OPENCODE_CONFIG: {place}.{permission} allows something natively; use ask or deny and let Orrery decide"
            )),
            other => problems.push(format!(
                "OPENCODE_CONFIG: {place}.{permission} has the unreviewed action '{other}'"
            )),
        }
    }
    rules
}

/// OpenCode's wildcard match of a permission's name: `*` is any run, `?` one character, the rest
/// literal.
fn wildcard(name: &str, glob: &str) -> bool {
    let (name, glob) = (name.as_bytes(), glob.as_bytes());
    // `ends[at]`: whether the glob read so far matches the first `at` bytes.
    let mut ends = vec![false; name.len() + 1];
    ends[0] = true;
    for symbol in glob {
        if *symbol == b'*' {
            let mut reached = false;
            for end in &mut ends {
                reached |= *end;
                *end = reached;
            }
            continue;
        }
        for at in (0..name.len()).rev() {
            ends[at + 1] = ends[at] && (*symbol == b'?' || *symbol == name[at]);
        }
        ends[0] = false;
    }
    ends[name.len()]
}

/// Which mandatory denials the effective ruleset does not keep. OpenCode decides an ask by the
/// last rule whose permission and pattern both match (`findLast`), over the built-in defaults,
/// then the top-level `permission`, then the agent's own. So a denial holds for every pattern
/// only if the last matching rule for pattern `*` is `deny` and no later matching rule, for any
/// pattern, says anything else. A later `"t*": "ask"` or an agent-level `"*": "ask"` breaks it.
/// The defaults come first and are outranked by the leading `"*"`, which is checked separately.
pub fn open_code_denial_gaps(rules: &[OpenCodeRule]) -> Vec<&'static str> {
    let kept = |required: &str| {
        let matching: Vec<_> = rules
            .iter()
            .filter(|rule| wildcard(required, &rule.permission))
            .collect();
        matching
            .iter()
            .rposition(|rule| rule.pattern == "*")
            .is_some_and(|last| matching[last..].iter().all(|rule| rule.action == "deny"))
    };
    OPENCODE_REQUIRED_DENIES
        .iter()
        .copied()
        .filter(|required| !kept(required))
        .collect()
}

/// Top-level keys whose effect on OpenCode 1.19.4 has been reviewed. Anything else is refused.
const REVIEWED_CONFIG_KEYS: &[&str] = &[
    "$schema",
    "autoupdate",
    "share",
    "enabled_providers",
    "disabled_providers",
    "provider",
    "model",
    "small_model",
    "plugin",
    "mcp",
    "lsp",
    "formatter",
    "instructions",
    "default_agent",
    "agent",
    "permission",
    "command",
];
/// What an `agent.<name>` entry may set: on or off, and its own (checked) permission block.
const REVIEWED_AGENT_KEYS: &[&str] = &["disable", "permission"];

/// The rules of the `build` agent's own permission block; every agent's block is checked.
fn agent_rules(agents: &Map<String, Value>, problems: &mut Vec<String>) -> Vec<OpenCodeRule> {
    let mut rules = Vec::new();
    for (name, entry) in agents {
        let Value::Object(entry) = entry else {
            problems.push(format!("OPENCODE_CONFIG: agent.{name} must be an object"));
            continue;
        };
        for key in entry.keys().filter(|key| !REVIEWED_AGENT_KEYS.contains(&key.as_str())) {
            problems.push(format!("OPENCODE_CONFIG: agent.{name}.{key} is not a reviewed setting"));
        }
        let Some(permission) = entry.get("permission") else {
            continue;
        };
        let own = open_code_rules(permission, &format!("agent.{name}.permission"), problems);
        if name == REVIEWED_MODE {
            rules.extend(own);
        }
    }
    rules
}

/// What is wrong with OpenCode's own configuration: the reviewed file `OPENCODE_CONFIG` names
/// and the `OPENCODE_PERMISSION` layer, which must say the same thing. The file must use only
/// reviewed keys, and the `build` agent's effective ordered ruleset (top-level `permission`,
/// then `agent.build.permission`) must keep every mandatory denial, not just spell it.
pub fn open_code_config_problems(config: &Value, permission_env: Option<&str>) -> Vec<String> {
    let Value::Object(config) = config else {
        return vec!["OPENCODE_CONFIG: the file is not a JSON object".to_owned()];
    };
    let mut problems: Vec<String> = config
        .keys()
        .filter(|key| !REVIEWED_CONFIG_KEYS.contains(&key.as_str()))
        .map(|key| format!("OPENCODE_CONFIG: {key} is not a reviewed setting"))
        .collect();
    let permission = config.get("permission");
    let mut rules = Vec::new();
    match permission {
        Some(block @ Value::Object(entries)) => {
            let first = entries.iter().next();
            if !first.is_some_and(|(key, value)| key == "*" && (value == "ask" || value == "deny")) {
                problems.push(
                    "OPENCODE_CONFIG: permission must start with \"*\": \"ask\" (OpenCode applies the last matching key)"
                        .to_owned(),
                );
            }
            rules = open_code_rules(block, "permission", &mut problems);
        }
        _ => problems.push("OPENCODE_CONFIG: set a `permission` object".to_owned()),
    }
    match config.get("agent") {
        None => {}
        Some(Value::Object(agents)) => rules.extend(agent_rules(agents, &mut problems)),
        Some(_) => problems.push("OPENCODE_CONFIG: agent must be an object".to_owned()),
    }
    problems.extend(open_code_denial_gaps(&rules).into_iter().map(|gap| {
        format!(
            "OPENCODE_CONFIG: permission.{gap} must be \"deny\", and no later rule (a wildcard key, a pattern or \
             agent.build.permission) may reopen it"
        )
    }));
    problems.extend(permission_layer_problem(permission_env, permission).map(str::to_owned));
    let mut wrong = |text: &str| problems.push(format!("OPENCODE_CONFIG: {text}"));
    let set = |key: &str| config.get(key);
    if set("plugin").is_some_and(|plugin| *plugin != json!([])) {
        wrong("plugin must be []");
    }
    if set("mcp").is_some_and(|mcp| *mcp != json!({})) {
        wrong("mcp must be {}");
    }
    if set("formatter") != Some(&Value::Bool(false)) {
        wrong("formatter must be false (formatters run without an ask)");
    }
    if set("lsp") != Some(&Value::Bool(false)) {
        wrong("lsp must be false (language servers are downloaded and run)");
    }
    if set("share").is_none_or(|share| share != "disabled") {
        wrong("share must be \"disabled\"");
    }
    if set("autoupdate") != Some(&Value::Bool(false)) {
        wrong("autoupdate must be false");
    }
    if set("default_agent").is_some_and(|agent| agent != REVIEWED_MODE) {
        wrong("default_agent must be \"build\"");
    }
    if set("command").is_some_and(|command| *command != json!({})) {
        wrong("command must be {} (custom commands can run shell text without an ask)");
    }
    problems
}

/// `OPENCODE_PERMISSION` must say what the file's `permission` says, in the same order.
fn permission_layer_problem(layer: Option<&str>, permission: Option<&Value>) -> Option<&'static str> {
    let Some(layer) = layer else {
        return Some("env: set OPENCODE_PERMISSION to the config file's `permission`");
    };
    let Ok(layer) = parse(layer) else {
        return Some("env: OPENCODE_PERMISSION is not JSON");
    };
    (permission.map(stringify) != Some(stringify(&layer)))
        .then_some("env: OPENCODE_PERMISSION differs from the config file's `permission`")
}
