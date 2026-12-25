//! Stand-ins for the types SCHEMA generates from packages/core/src/model/agent.ts: same names, same
//! fields. Removed when the generated ones land.

use indexmap::IndexMap;
// An optional field written as `null` is refused, as Zod does: read as absent, it would widen a rule.
use orrery_schema::types::present;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use orrery_js::string;
use orrery_schema::RefineCtx;

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $text)] $variant),* }
        impl $name {
            pub fn as_str(self) -> &'static str { match self { $(Self::$variant => $text),* } }
        }
        impl std::str::FromStr for $name {
            type Err = ();
            fn from_str(s: &str) -> Result<Self, ()> { match s { $($text => Ok(Self::$variant),)* _ => Err(()) } }
        }
    };
}

string_enum!(ToolKind {
    Read = "read",
    Edit = "edit",
    Delete = "delete",
    Move = "move",
    Search = "search",
    Execute = "execute",
    Think = "think",
    Fetch = "fetch",
    SwitchMode = "switch_mode",
    Other = "other",
});
string_enum!(PermissionDecision { Allow = "allow", Deny = "deny", Ask = "ask" });
string_enum!(PermissionRuleMatchScope { Workspace = "workspace", OutsideWorkspace = "outside-workspace" });
string_enum!(JudgedAdviceKind {
    OutsidePaths = "outsidePaths",
    Plans = "plans",
    Elicitations = "elicitations",
    IncomingPrompts = "incomingPrompts",
});

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRuleMatch {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub kind: Option<ToolKind>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub title_pattern: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub path_prefix: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub scope: Option<PermissionRuleMatchScope>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRule {
    pub r#match: PermissionRuleMatch,
    pub decision: PermissionDecision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgeCriterion {
    pub criterion: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgedMcpTool {
    pub server: String,
    pub tool: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgedNetwork {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub hosts: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgedPermissionRule {
    pub r#match: PermissionRuleMatch,
    pub judge: JudgeCriterion,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub mcp: Option<JudgedMcpTool>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub network: Option<JudgedNetwork>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub advice: Option<JudgedAdviceKind>,
}

/// A configured rule: a typed one, or a judged one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ConfiguredPermissionRule {
    Judged(JudgedPermissionRule),
    Typed(PermissionRule),
}

/// A policy as written: `default` may be absent, meaning nobody chose a fallthrough.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfiguredPermissionPolicy {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub default: Option<PermissionDecision>,
    #[serde(default)]
    pub rules: Vec<ConfiguredPermissionRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedPermissionRule {
    pub r#match: PermissionRuleMatch,
    pub decision: PermissionDecision,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub added_at: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub granted_for: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarJudgedPermissionRule {
    pub r#match: PermissionRuleMatch,
    pub judge: JudgeCriterion,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub added_at: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SidecarPermissionRule {
    Judged(SidecarJudgedPermissionRule),
    Recorded(RecordedPermissionRule),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPolicyFileAgent {
    #[serde(default)]
    pub rules: Vec<SidecarPermissionRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPolicyFile {
    #[serde(default = "one")]
    pub version: i64,
    #[serde(default)]
    pub agents: IndexMap<String, PermissionPolicyFileAgent>,
}

fn one() -> i64 {
    1
}

/// One problem Zod found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub path: Vec<String>,
    pub message: String,
}

fn typed<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T, Vec<Issue>> {
    T::deserialize(value).map_err(|e| {
        vec![Issue {
            path: vec![],
            message: e.to_string(),
        }]
    })
}

/// Whether a rule and the parts of it that are objects are. Serde would take a list of a struct's fields
/// for one, and so `"match": []` for a rule about every call.
fn made_of_objects(rule: &Value) -> bool {
    let part = |key: &str| rule.get(key).is_none_or(Value::is_object);
    rule.is_object() && ["match", "judge", "mcp", "network"].into_iter().all(part)
}

fn not_an_object<T>(path: &[&str]) -> Result<T, Vec<Issue>> {
    Err(vec![Issue {
        path: path.iter().map(|step| (*step).to_owned()).collect(),
        message: "Invalid input: expected object".to_owned(),
    }])
}

fn issues_of(ctx: RefineCtx) -> Vec<Issue> {
    ctx.found()
        .into_iter()
        .map(|(path, message)| Issue {
            path: path.iter().map(ToString::to_string).collect(),
            message: message.to_owned(),
        })
        .collect()
}

fn document(value: &Value) -> Result<PermissionPolicyFile, Vec<Issue>> {
    use crate::permission as p;
    if !value.is_object() {
        return not_an_object(&[]);
    }
    let agents = value.get("agents").and_then(Value::as_object);
    for (id, agent) in agents.into_iter().flatten() {
        let rules = agent.get("rules").and_then(Value::as_array);
        if !agent.is_object() || !rules.into_iter().flatten().all(made_of_objects) {
            return not_an_object(&["agents", id]);
        }
    }
    let mut doc: PermissionPolicyFile = typed(value)?;
    let bad = |message: &str| {
        Err(vec![Issue {
            path: vec![],
            message: message.to_owned(),
        }])
    };
    if ![1, p::PERMISSION_LIFETIME_VERSION, p::PERMISSION_JUDGED_VERSION].contains(&doc.version) {
        return bad("Invalid input");
    }
    for (id, agent) in value.get("agents").and_then(Value::as_object).into_iter().flatten() {
        for (i, rule) in agent
            .get("rules")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let at = format!("agents.{id}.rules.{i}");
            if rule.get("judge").is_some() {
                sidecar_judged(rule).map_err(|mut issues| {
                    issues.iter_mut().for_each(|issue| issue.path.insert(0, at.clone()));
                    issues
                })?;
            } else if rule.get("expiresAt").is_some_and(|v| !p::refine_expires_at(v))
                || rule
                    .pointer("/match/command")
                    .is_some_and(|v| !p::refine_command_pattern(v))
            {
                return Err(vec![Issue {
                    path: vec![at],
                    message: "Invalid input".to_owned(),
                }]);
            }
        }
    }
    for rule in doc.agents.values_mut().flat_map(|agent| &mut agent.rules) {
        if let SidecarPermissionRule::Judged(rule) = rule {
            rule.judge.criterion = orrery_js::string::trim(&rule.judge.criterion).to_owned();
        }
    }
    Ok(doc)
}

fn sidecar_judged(value: &Value) -> Result<SidecarJudgedPermissionRule, Vec<Issue>> {
    use crate::permission as p;
    let one = |path: &[&str], message: String| {
        Err(vec![Issue {
            path: path.iter().map(|s| (*s).to_owned()).collect(),
            message,
        }])
    };
    if !made_of_objects(value) {
        return not_an_object(&[]);
    }
    if value.get("decision").is_some() {
        return one(
            &["decision"],
            "a rule has a `decision` or a `judge`, not both".to_owned(),
        );
    }
    for (key, message) in [
        ("mcp", "a saved judged rule cannot name an MCP tool"),
        ("network", "a saved judged rule cannot be about network access"),
        ("advice", "a saved judged rule cannot be an advice rule"),
    ] {
        if value.get(key).is_some() {
            return one(&[key], message.to_owned());
        }
    }
    let mut rule: SidecarJudgedPermissionRule = typed(value)?;
    rule.judge.criterion = string::trim(&rule.judge.criterion).to_owned();
    if rule.judge.criterion.is_empty() {
        return one(&["judge", "criterion"], "a judged rule needs a criterion".to_owned());
    }
    if string::len(&rule.judge.criterion) > p::JUDGED_CRITERION_MAX {
        return one(
            &["judge", "criterion"],
            format!("a criterion is at most {} characters", p::JUDGED_CRITERION_MAX),
        );
    }
    if value
        .pointer("/match/command")
        .is_some_and(|v| !p::refine_command_pattern(v))
    {
        return one(
            &["match", "command"],
            "a command rule names a program, then words, with `*` only as the last word".to_owned(),
        );
    }
    if value.get("expiresAt").is_some_and(|v| !p::refine_expires_at(v)) {
        return one(&["expiresAt"], "expiresAt must be an ISO-8601 instant".to_owned());
    }
    if !p::refine_judged_no_command(value) {
        return one(
            &["match", "command"],
            "a judged rule cannot match a command yet: write a typed deny or ask rule instead".to_owned(),
        );
    }
    if !p::refine_saved_judged_kind(value) {
        return one(
            &["match", "kind"],
            "a saved judged rule names its kind, one of read or search: other calls go to a person".to_owned(),
        );
    }
    let mut ctx = RefineCtx::default();
    p::refine_saved_judged_match(value, &mut ctx);
    if ctx.found().is_empty() {
        Ok(rule)
    } else {
        Err(issues_of(ctx))
    }
}

/// A configured judged rule (`JudgedPermissionRuleSchema`), or `None`.
fn configured_judged(value: &Value) -> Option<JudgedPermissionRule> {
    use crate::permission as p;
    let mut rule: JudgedPermissionRule = typed(value).ok()?;
    rule.judge.criterion = orrery_js::string::trim(&rule.judge.criterion).to_owned();
    let within = |text: &str, max: usize| (1..=max).contains(&orrery_js::string::len(text));
    let bounded = within(&rule.judge.criterion, p::JUDGED_CRITERION_MAX)
        && rule.mcp.as_ref().is_none_or(|mcp| {
            within(&mcp.server, 128)
                && within(&mcp.tool, 128)
                && mcp
                    .arguments
                    .as_ref()
                    .is_none_or(|names| names.len() <= 32 && names.iter().all(|name| within(name, 128)))
        })
        && rule
            .network
            .as_ref()
            .and_then(|network| network.hosts.as_ref())
            .is_none_or(|hosts| {
                (1..=64).contains(&hosts.len())
                    && hosts.iter().all(|host| {
                        within(host, p::JUDGED_NETWORK_HOST_MAX)
                            && host.bytes().all(|b| b.is_ascii_alphanumeric() || b".:[]-".contains(&b))
                    })
            });
    // What the schema's refinements look at: the rule as read, without the keys it does not know.
    let read = orrery_js::json::to_value(&rule);
    let refined = [
        p::refine_judged_no_command,
        p::refine_judged_mcp_match,
        p::refine_judged_advice_alone,
        p::refine_judged_advice_match,
        p::refine_judged_network_alone,
        p::refine_judged_network_match,
    ]
    .iter()
    .all(|holds| holds(&read));
    (bounded && refined).then_some(rule)
}

impl ConfiguredPermissionPolicy {
    /// `PermissionPolicySchema.safeParse`, without the reasons.
    pub fn safe_parse(value: &Value) -> Option<Self> {
        use crate::permission as p;
        let object = value.as_object()?;
        let default = match object.get("default") {
            Some(default) => Some(PermissionDecision::deserialize(default).ok()?),
            None => None,
        };
        let rules = match object.get("rules") {
            Some(rules) => rules.as_array()?.as_slice(),
            None => &[],
        };
        let rules = rules
            .iter()
            .map(|rule| {
                if !made_of_objects(rule) {
                    return None;
                }
                // A rule with both a `decision` and a `judge` is refused rather than read as either.
                if rule.get("judge").is_some() {
                    return configured_judged(rule).map(ConfiguredPermissionRule::Judged);
                }
                let command = rule.pointer("/match/command");
                if command.is_some_and(|command| !p::refine_command_pattern(command)) {
                    return None;
                }
                typed(rule).ok().map(ConfiguredPermissionRule::Typed)
            })
            .collect::<Option<Vec<_>>>()?;
        let mut ctx = RefineCtx::default();
        if let Some(rules) = object.get("rules") {
            p::refine_policy_rules(rules, &mut ctx);
        }
        p::refine_policy(value, &mut ctx);
        ctx.found().is_empty().then_some(Self { default, rules })
    }
}

impl PermissionPolicyFile {
    /// `PermissionPolicyFileSchema.safeParse`.
    pub fn safe_parse(value: &Value) -> Result<Self, Vec<Issue>> {
        let doc = document(value)?;
        let mut ctx = RefineCtx::default();
        crate::permission::refine_policy_file_version(value, &mut ctx);
        if ctx.found().is_empty() {
            Ok(doc)
        } else {
            Err(issues_of(ctx))
        }
    }

    /// `WritablePermissionPolicyFileSchema.safeParse`.
    pub fn safe_parse_writable(value: &Value) -> Result<Self, Vec<Issue>> {
        if value.get("default").is_some() {
            return Err(vec![Issue {
                path: vec!["default".to_owned()],
                message: "the permission sidecar carries no `default`: answering one prompt must not change the answer to every other one (ADR 0009). Set the default in `agents[].permissions` in the config instead.".to_owned(),
            }]);
        }
        document(value)
    }
}

impl SidecarJudgedPermissionRule {
    /// `SidecarJudgedPermissionRuleSchema.safeParse`.
    pub fn safe_parse(value: &Value) -> Result<Self, Vec<Issue>> {
        sidecar_judged(value)
    }
}
