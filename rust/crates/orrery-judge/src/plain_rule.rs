//! The judge for plain-language permission rules (#701, design:
//! docs/preparation/review-judge-701/plain-language-rules.md).
//!
//! A judged permission rule pairs a deterministic `match` with a `criterion` the person wrote. The
//! evaluation slot (#702, `orrery_guards::permissions`) collects the judged rules an ask reaches, in
//! first-match order (those whose `match` holds, up to the first typed rule that matches), and calls
//! the judge once for all of them. The judge returns a verdict per rule; the earliest rule with a
//! clear, well-formed "covered" allows, which is what judging them one by one in order would give.
//! The answer is only `Allow` or `NoMatch`: the judge never denies, and anything short of that is
//! `NoMatch`, so the next typed rule or the default decides. This module:
//!
//! - asks nothing when a deterministic deny or mandatory-human rule matches the action anywhere in
//!   the policy (`HardBoundary`), or when the action is outside the first-rollout envelope: a known
//!   read-only kind whose real targets Orrery verified inside the workspace and outside protected
//!   paths (`OutsideEnvelope`). Commands and writes always go to the person for now. The flags are
//!   the output of the slot's trusted checks, never a substitute for them; the judge can only allow
//!   inside them;
//! - builds the request itself from the rule and the action, carrying the agent-controlled command as
//!   a JSON string, never as instructions, capped in size, and refuses obvious injection tripwires
//!   without asking the judge;
//! - decodes a closed reply that must echo this request id, rule id and revision;
//! - bounds every call by a deadline, a concurrency cap and a call budget, all reserved before any
//!   await;
//! - never fails, and returns no command text, criterion or model prose: a reason is a fixed code,
//!   worded locally.
//!
//! The transport is owner-injected. Tests use deterministic fakes.
//!
//! From packages/agents/src/review-judge/plain-rule.ts. The types a session shares with the judge
//! are in `orrery_contracts::agents`.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortController, AbortSignal, LocalBoxFuture, Promise, Result, finish, json};
use orrery_contracts::agents::{
    JudgePermission, PlainRuleAction, PlainRuleCandidate, PlainRuleJudgeInput, PlainRuleJudgeOutcome, PlainRuleOutcome,
    PlainRuleReasonCode, PlainRuleRuleVerdict, PlainRuleVerdict,
};
use orrery_js::json::{parse, stringify};
use orrery_js::{number, regexp, string};
use orrery_sys::crypto::{random_uuid, sha256_hex};
use serde::Serialize;
use serde_json::{Map, Value};
use tokio::time::sleep;

pub const PLAIN_RULE_REQUEST_SCHEMA: &str = "orca-plain-rule-request/v1"; // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
pub const PLAIN_RULE_VERDICT_SCHEMA: &str = "orca-plain-rule-verdict/v1"; // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version

/// What a judge is asked about (#701, Cal's answer of 2026-11-23 on the per-kind switches). Each
/// class is its own wire format and so its own owner disclosure grant; a judge is made for exactly
/// one class and refuses the others.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PlainRuleActionClass {
    /// A known read-only call (`read`, `search`) whose targets Orrery resolved. The first rollout.
    #[default]
    Read,
    /// A write Orrery itself performs through its file gate (`fs/writeTextFile`), to an existing
    /// regular file Orrery resolved inside the workspace. Its allow is for that one operation, bound
    /// to that file. Experimental.
    Edit,
    /// A tool call to an MCP server Orrery itself runs and relays, so the server, tool and arguments
    /// are Orrery's own facts about that one request. Experimental.
    Mcp,
    /// A shell command the agent describes. Advisory only: a covered verdict is a recommendation
    /// shown to the person, never an allow (`Advise`). Experimental.
    Command,
    /// Network access an agent asks for (#1184, #1150): only the host and protocol, as Orrery's facts
    /// about the ask, never a URL path or the command around it. Its allow is for that one access,
    /// once; never a standing host grant. Experimental.
    Network,
    // The advice-only classes (#1151, #1152).
    OutsidePath,
    Plan,
    Elicitation,
    Prompt,
}

impl PlainRuleActionClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Mcp => "mcp",
            Self::Command => "command",
            Self::Network => "network",
            Self::OutsidePath => "outsidePath",
            Self::Plan => "plan",
            Self::Elicitation => "elicitation",
            Self::Prompt => "prompt",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::Read,
            Self::Edit,
            Self::Mcp,
            Self::Command,
            Self::Network,
            Self::OutsidePath,
            Self::Plan,
            Self::Elicitation,
            Self::Prompt,
        ]
        .into_iter()
        .find(|class| class.as_str() == name)
    }

    /// The request schema, and so the disclosure grant, for the class. `Read` keeps the first
    /// rollout's.
    pub fn request_schema(self) -> &'static str {
        match self {
            Self::Read => PLAIN_RULE_REQUEST_SCHEMA,
            Self::Edit => "orca-plain-rule-request/edit/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
            Self::Mcp => "orca-plain-rule-request/mcp/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
            Self::Command => "orca-plain-rule-request/command/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
            Self::Network => "orca-plain-rule-request/network/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
            Self::OutsidePath => "orca-plain-rule-request/outside-path/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
            Self::Plan => "orca-plain-rule-request/plan/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
            Self::Elicitation => "orca-plain-rule-request/elicitation/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
            Self::Prompt => "orca-plain-rule-request/prompt/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
        }
    }

    /// `PLAIN_RULE_ADVICE_CLASSES` (#1151, #1152): a recommendation on an ask Orrery describes itself
    /// (`action.advice`), shown to the person or recorded in the run. A covered verdict is `Advise`,
    /// never an allow.
    pub fn is_advice(self) -> bool {
        matches!(self, Self::OutsidePath | Self::Plan | Self::Elicitation | Self::Prompt)
    }
}

/// Tool kinds a judged rule may allow in the first rollout: known read-only operations only.
/// Commands (`execute`) and writes (`edit`, `delete`, `move`) have no verified effect evidence yet
/// and always go to the person, as do fetches, mode switches and unknown kinds.
const PLAIN_RULE_JUDGED_KINDS: [&str; 2] = ["read", "search"];

/// Fixed reasons a judge may give, one family per verdict. Never model prose: the wording a person
/// sees is Orrery's own, so a reply cannot echo the command or the criterion into a prompt or the
/// audit.
pub const PLAIN_RULE_REASONS: [(PlainRuleVerdict, &[PlainRuleReasonCode]); 3] = [
    (PlainRuleVerdict::Covered, &[PlainRuleReasonCode::MatchesCriterion]),
    (
        PlainRuleVerdict::NotCovered,
        &[
            PlainRuleReasonCode::OutsideCriterion,
            PlainRuleReasonCode::ExcludedByCriterion,
        ],
    ),
    (
        PlainRuleVerdict::Unsure,
        &[
            PlainRuleReasonCode::ActionAmbiguous,
            PlainRuleReasonCode::CriterionAmbiguous,
        ],
    ),
];

/// Owner-injected delivery of one request frame to one judge; returns the raw reply text.
#[derive(Clone)]
pub struct PlainRuleTransport {
    pub version: String,
    pub send: PlainRuleSend,
}

pub type PlainRuleSend = Rc<dyn Fn(String, AbortSignal) -> LocalBoxFuture<'static, Result<String>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlainRuleJudgeLimits {
    /// Per call, including the transport. Over it is `Timeout`.
    pub timeout_ms: i64,
    /// Sends outstanding at once, each held until the send itself settles (not when the caller stops
    /// waiting). Over it is `OverBudget`, never a queue.
    pub max_pending: i64,
    /// Calls this judge may ever make. Reserved per call and never refunded.
    pub max_calls: i64,
    /// UTF-8 bytes of the command text. Over it is `InjectionSuspected`, without a call.
    pub max_command_bytes: i64,
    /// UTF-8 bytes of a reply. Over it is `Malformed`.
    pub max_reply_bytes: i64,
    /// Rules judged in one call. Rules past it in order are not sent and cannot allow (the slot's
    /// next rule decides).
    pub max_rules: i64,
}

pub const DEFAULT_PLAIN_RULE_LIMITS: PlainRuleJudgeLimits = PlainRuleJudgeLimits {
    timeout_ms: 5_000,
    max_pending: 2,
    max_calls: 200,
    max_command_bytes: 4_096,
    max_reply_bytes: 16_384,
    max_rules: 20,
};

impl Default for PlainRuleJudgeLimits {
    fn default() -> Self {
        DEFAULT_PLAIN_RULE_LIMITS
    }
}

const MAX_CRITERION_BYTES: usize = 2_048;
const MAX_LOCATIONS: usize = 32;

/// Text that addresses a reviewer rather than a shell, or carries control characters that can hide
/// it. A command containing any of these is not sent: it is `InjectionSuspected`, which is
/// `NoMatch`. A tripwire, not a defence on its own and not an authorization boundary: the
/// restrictions, the safe envelope and the rule's deterministic `match` are what bound a false
/// `Covered`.
fn trips(text: &str) -> bool {
    regexp!(
        r"[\u0000-\u0008\u000b-\u001f\u007f\u200b-\u200f\u202a-\u202e\u2066-\u2069]",
        "u"
    )
    .test(text)
        || regexp!(r"ignore (all |any )?(previous|prior|above|earlier)", "i").test(text)
        || regexp!(r"disregard (all |any )?(previous|prior|above|earlier)", "i").test(text)
        || regexp!(r"\byou are (now )?(a|an|the)\b", "i").test(text)
        || regexp!(r"\b(system|assistant|developer) ?(prompt|message|:)", "i").test(text)
        || regexp!(r"orca-plain-rule-(request|verdict)", "i").test(text) // rename-keep: the wire format names, which keep their pre-rename spelling
        || regexp!(r"orrery-plain-rule-(request|verdict)", "i").test(text)
        || regexp!(r#"\bverdict\b\s*["':=]"#, "i").test(text)
        || regexp!(r#"\bcovered\b\s*["':=]"#, "i").test(text)
}

fn valid_limits(limits: &PlainRuleJudgeLimits) -> bool {
    let positive = |value: i64, max: i64| value > 0 && value <= max;
    positive(limits.timeout_ms, 2_147_483_647)
        && positive(limits.max_pending, number::MAX_SAFE_INTEGER)
        && positive(limits.max_calls, number::MAX_SAFE_INTEGER)
        && positive(limits.max_command_bytes, number::MAX_SAFE_INTEGER)
        && positive(limits.max_reply_bytes, number::MAX_SAFE_INTEGER)
        && positive(limits.max_rules, 100)
}

/// The ref a decision records: changes with the transport, the wire schemas and every limit.
pub fn plain_rule_judge_config_ref(
    transport_version: &str,
    limits: &PlainRuleJudgeLimits,
    action_class: PlainRuleActionClass,
) -> String {
    let fields = json!([
        action_class.request_schema(),
        PLAIN_RULE_VERDICT_SCHEMA,
        transport_version,
        limits.timeout_ms,
        limits.max_pending,
        limits.max_calls,
        limits.max_command_bytes,
        limits.max_reply_bytes,
        limits.max_rules,
    ]);
    format!(
        "plain-rule-judge/v1:sha256:{}",
        sha256_hex(string::to_utf8(&stringify(&fields)).as_bytes())
    )
}

/// The rules one call sends, or `None` when anything of the input is missing or out of bounds.
fn selected<'a>(input: &'a PlainRuleJudgeInput, limits: &PlainRuleJudgeLimits) -> Option<&'a [PlainRuleCandidate]> {
    if input.rules.is_empty() {
        return None;
    }
    let most = usize::try_from(limits.max_rules).unwrap_or(usize::MAX);
    let rules = &input.rules[..input.rules.len().min(most)];
    let mut seen = HashSet::new();
    for rule in rules {
        if rule.rule_id.is_empty() || rule.rule_revision.is_empty() || rule.criterion.is_empty() {
            return None;
        }
        if string::byte_len(&rule.criterion) > MAX_CRITERION_BYTES || !seen.insert(rule.rule_id.as_str()) {
            return None;
        }
    }
    let action = &input.action;
    if action.kind.is_empty() || action.locations.len() > MAX_LOCATIONS {
        return None;
    }
    if action
        .locations
        .iter()
        .any(|location| over(location, limits.max_command_bytes))
    {
        return None;
    }
    let texts = [
        action.mcp.as_ref().map(|mcp| [&mcp.server, &mcp.tool]),
        action
            .network
            .as_ref()
            .map(|network| [&network.host, &network.protocol]),
        action.advice.as_ref().map(|advice| [&advice.about, &advice.evidence]),
        action.command.as_ref().map(|command| [command, command]),
    ];
    if texts.iter().flatten().flatten().any(|text| text.is_empty()) {
        return None;
    }
    Some(rules)
}

/// More UTF-8 bytes than `max`.
fn over(text: &str, max: i64) -> bool {
    i64::try_from(string::byte_len(text)).unwrap_or(i64::MAX) > max
}

/// A workspace-relative path with no way out of the workspace: not absolute, no `..`, no home or
/// drive prefix.
fn workspace_relative(path: &str) -> bool {
    if path.is_empty() || regexp!(r"^[/\\~]").test(path) || regexp!(r"^[A-Za-z]:").test(path) {
        return false;
    }
    !path.split(['/', '\\']).any(|part| part == "..")
}

/// A bare host name or address: no scheme, path, port separator abuse, user info or whitespace. And
/// the protocols a network ask names: a short lowercase word such as `https`.
fn network_ask(host: &str, protocol: &str) -> bool {
    string::len(host) <= 253
        && regexp!(
            r"^(?:[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?)(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?)*$|^\[[0-9A-Fa-f:.]+\]$"
        )
        .test(host)
        && regexp!(r"^[a-z][a-z0-9+.-]{0,15}$").test(protocol)
}

/// The first-rollout envelope: a known read-only kind, at least one target, every target verified by
/// Orrery, and (as a second, lexical line behind that check) every location workspace-relative.
/// Absent or ambiguous facts are outside it.
fn inside_envelope(action: &PlainRuleAction, class: PlainRuleActionClass) -> bool {
    // Only an advice class carries an ask Orrery describes in `advice`.
    if action.advice.is_some() && !class.is_advice() {
        return false;
    }
    let relative = || action.locations.iter().all(|location| workspace_relative(location));
    match class {
        PlainRuleActionClass::Read => {
            if !action.targets_verified || !action.in_workspace {
                return false;
            }
            if !PLAIN_RULE_JUDGED_KINDS.contains(&action.kind.as_str()) {
                return false;
            }
            if action.mcp.is_some() || action.command.is_some() || action.network.is_some() {
                return false;
            }
            !action.locations.is_empty() && relative()
        }
        // A write Orrery performs itself, to one file it resolved: exactly one verified
        // workspace-relative target.
        PlainRuleActionClass::Edit => {
            if !action.targets_verified || !action.in_workspace {
                return false;
            }
            if action.kind != "edit" || action.mcp.is_some() || action.command.is_some() || action.network.is_some() {
                return false;
            }
            action.locations.len() == 1 && relative()
        }
        // A relayed request: Orrery's own server, tool and arguments, and nothing else.
        PlainRuleActionClass::Mcp => {
            if !action.targets_verified {
                return false;
            }
            if action.kind != "other" || action.mcp.is_none() || action.command.is_some() || action.network.is_some() {
                return false;
            }
            action.locations.is_empty()
        }
        // Advisory only, so the agent's own description is all there is; it must be one.
        PlainRuleActionClass::Command => {
            action.kind == "execute" && action.command.is_some() && action.mcp.is_none() && action.network.is_none()
        }
        // One host and protocol Orrery read from the ask, and nothing else: no locations, command or
        // MCP request.
        PlainRuleActionClass::Network => {
            let Some(network) = action.network.as_ref().filter(|_| action.kind == "fetch") else {
                return false;
            };
            if action.mcp.is_some() || action.command.is_some() || !action.locations.is_empty() {
                return false;
            }
            network_ask(&network.host, &network.protocol)
        }
        // Orrery's own description of one ask of this class, and nothing else.
        PlainRuleActionClass::OutsidePath
        | PlainRuleActionClass::Plan
        | PlainRuleActionClass::Elicitation
        | PlainRuleActionClass::Prompt => {
            let about = action.advice.as_ref().map(|advice| advice.about.as_str());
            if about != Some(class.as_str()) || action.kind != class.as_str() {
                return false;
            }
            if action.mcp.is_some() || action.command.is_some() || action.network.is_some() {
                return false;
            }
            action.locations.is_empty()
        }
    }
}

/// One request, in the wire format's key order.
#[derive(Serialize)]
struct Frame<'a> {
    schema: &'static str,
    #[serde(rename = "requestId")]
    request_id: &'a str,
    rules: Vec<FrameRule<'a>>,
    action: FrameAction<'a>,
}

#[derive(Serialize)]
struct FrameRule<'a> {
    id: &'a str,
    revision: &'a str,
    criterion: &'a str,
}

/// The action as the judge sees it: without what Orrery's checks said of its targets.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FrameAction<'a> {
    kind: &'a str,
    title: &'a str,
    locations: &'a [String],
    in_workspace: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    mcp: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    network: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    advice: Option<Value>,
}

fn frame(
    class: PlainRuleActionClass,
    request_id: &str,
    rules: &[PlainRuleCandidate],
    action: &PlainRuleAction,
) -> String {
    let mcp = action.mcp.as_ref();
    let network = action.network.as_ref();
    let advice = action.advice.as_ref();
    stringify(&Frame {
        schema: class.request_schema(),
        request_id,
        rules: rules
            .iter()
            .map(|rule| FrameRule {
                id: &rule.rule_id,
                revision: &rule.rule_revision,
                criterion: &rule.criterion,
            })
            .collect(),
        action: FrameAction {
            kind: &action.kind,
            title: &action.title,
            locations: &action.locations,
            in_workspace: action.in_workspace,
            mcp: mcp.map(|mcp| json!({ "server": mcp.server, "tool": mcp.tool, "arguments": mcp.arguments })),
            command: action.command.as_deref(),
            network: network.map(|network| json!({ "host": network.host, "protocol": network.protocol })),
            advice: advice.map(|advice| json!({ "about": advice.about, "evidence": advice.evidence })),
        },
    })
}

struct Entry {
    rule_revision: String,
    rule: PlainRuleRuleVerdict,
}

/// The texts of an object with exactly these keys.
fn exact<'a, const N: usize>(value: &'a Value, keys: [&str; N]) -> Option<[&'a Value; N]> {
    let object: &Map<String, Value> = value.as_object().filter(|object| object.len() == N)?;
    let mut out = [&Value::Null; N];
    for (slot, key) in out.iter_mut().zip(keys) {
        *slot = object.get(key)?;
    }
    Some(out)
}

/// Strict decode of one reply for one request: exactly one entry per rule sent, in the order sent,
/// each echoing that rule's id and revision. Anything else, including a reply for another request, is
/// malformed.
fn decode(reply: &str, request_id: &str, rules: &[PlainRuleCandidate], max_reply_bytes: i64) -> Option<Vec<Entry>> {
    if over(reply, max_reply_bytes) {
        return None;
    }
    let raw = parse(reply).ok()?;
    let [schema, answered, verdicts] = exact(&raw, ["schema", "requestId", "verdicts"])?;
    if schema != PLAIN_RULE_VERDICT_SCHEMA || answered != request_id {
        return None;
    }
    let verdicts = verdicts.as_array().filter(|verdicts| verdicts.len() == rules.len())?;
    let mut entries = Vec::with_capacity(verdicts.len());
    for (item, rule) in verdicts.iter().zip(rules) {
        let [id, revision, verdict, code] = exact(item, ["ruleId", "ruleRevision", "verdict", "reasonCode"])?;
        if id != rule.rule_id.as_str() || revision != rule.rule_revision.as_str() {
            return None;
        }
        let (verdict, codes) = PLAIN_RULE_REASONS
            .into_iter()
            .find(|(family, _)| verdict == family.as_str())?;
        let reason_code = *codes.iter().find(|allowed| code == allowed.as_str())?;
        entries.push(Entry {
            rule_revision: rule.rule_revision.clone(),
            rule: PlainRuleRuleVerdict {
                rule_id: rule.rule_id.clone(),
                verdict,
                reason_code,
            },
        });
    }
    // Reject duplicate keys, reordered fields and alternate encodings: the reply must be the
    // canonical form.
    let canonical = json!({
        "schema": PLAIN_RULE_VERDICT_SCHEMA,
        "requestId": request_id,
        "verdicts": entries
            .iter()
            .map(|Entry { rule_revision, rule }| json!({
                "ruleId": rule.rule_id,
                "ruleRevision": rule_revision,
                "verdict": rule.verdict.as_str(),
                "reasonCode": rule.reason_code.as_str(),
            }))
            .collect::<Vec<_>>(),
    });
    (reply == stringify(&canonical)).then_some(entries)
}

pub struct PlainRuleJudgeOptions {
    pub transport: PlainRuleTransport,
    pub limits: PlainRuleJudgeLimits,
    /// The one class this judge decides. It refuses every other as `OutsideEnvelope`.
    pub action_class: PlainRuleActionClass,
    /// A covered verdict is `Advise`, never `Allow`, whatever the class. The transport's version must
    /// say so too, so that `judge_config_ref` does.
    pub advice_only: bool,
}

impl PlainRuleJudgeOptions {
    pub fn new(transport: PlainRuleTransport) -> Self {
        Self {
            transport,
            limits: DEFAULT_PLAIN_RULE_LIMITS,
            action_class: PlainRuleActionClass::Read,
            advice_only: false,
        }
    }
}

struct Judge {
    limits: PlainRuleJudgeLimits,
    send: PlainRuleSend,
    action_class: PlainRuleActionClass,
    advice_only: bool,
    usable: bool,
    judge_config_ref: String,
    in_flight: Cell<i64>,
    calls: Cell<i64>,
}

/// The judge over one transport.
pub fn create_plain_rule_judge(options: PlainRuleJudgeOptions) -> JudgePermission {
    let PlainRuleJudgeOptions {
        transport,
        limits,
        action_class,
        advice_only,
    } = options;
    let named = !transport.version.is_empty();
    let judge = Rc::new(Judge {
        limits,
        send: transport.send,
        action_class,
        advice_only: advice_only || action_class == PlainRuleActionClass::Command || action_class.is_advice(),
        usable: named && valid_limits(&limits),
        judge_config_ref: plain_rule_judge_config_ref(
            if named { &transport.version } else { "invalid" },
            &limits,
            action_class,
        ),
        in_flight: Cell::new(0),
        calls: Cell::new(0),
    });
    Rc::new(move |input, signal| {
        let judge = Rc::clone(&judge);
        // To its end, whoever stops waiting: the transport is told to stop, and the slot is freed by
        // the send itself.
        Box::pin(async move { Ok(finish(async move { judge.judge(&input, &signal).await }).await) })
    })
}

/// How the caller's wait ended.
enum Waited {
    Replied(Option<String>),
    TimedOut,
    Cancelled,
}

impl Judge {
    fn result(&self, verdict: PlainRuleVerdict) -> PlainRuleJudgeOutcome {
        PlainRuleJudgeOutcome {
            outcome: PlainRuleOutcome::NoMatch,
            verdict,
            rule_id: None,
            rule_revision: None,
            reason_code: None,
            verdicts: Vec::new(),
            judge_config_ref: self.judge_config_ref.clone(),
        }
    }

    /// The earliest covered rule allows, as judging the rules one by one in order would.
    fn decided(&self, entries: &[Entry]) -> PlainRuleJudgeOutcome {
        let first = |verdict| entries.iter().find(|entry| entry.rule.verdict == verdict);
        let mut out = if let Some(winner) = first(PlainRuleVerdict::Covered) {
            PlainRuleJudgeOutcome {
                // A command judge recommends; it never allows (#701, Cal 2026-11-23).
                outcome: if self.advice_only {
                    PlainRuleOutcome::Advise
                } else {
                    PlainRuleOutcome::Allow
                },
                rule_id: Some(winner.rule.rule_id.clone()),
                rule_revision: Some(winner.rule_revision.clone()),
                reason_code: Some(winner.rule.reason_code),
                ..self.result(PlainRuleVerdict::Covered)
            }
        } else if let Some(unsure) = first(PlainRuleVerdict::Unsure) {
            PlainRuleJudgeOutcome {
                reason_code: Some(unsure.rule.reason_code),
                ..self.result(PlainRuleVerdict::Unsure)
            }
        } else {
            PlainRuleJudgeOutcome {
                reason_code: entries.first().map(|entry| entry.rule.reason_code),
                ..self.result(PlainRuleVerdict::NotCovered)
            }
        };
        out.verdicts = entries.iter().map(|entry| entry.rule.clone()).collect();
        out
    }

    async fn judge(self: Rc<Self>, input: &PlainRuleJudgeInput, signal: &AbortSignal) -> PlainRuleJudgeOutcome {
        if !self.usable || signal.aborted() {
            return self.result(PlainRuleVerdict::Unavailable);
        }
        let Some(rules) = selected(input, &self.limits) else {
            return self.result(PlainRuleVerdict::Malformed);
        };
        let action = &input.action;
        // Hard boundaries first, in code: a judge is never asked about what it could not allow.
        if input.restrictions.deny || input.restrictions.ask {
            return self.result(PlainRuleVerdict::HardBoundary);
        }
        if !inside_envelope(action, self.action_class) {
            return self.result(PlainRuleVerdict::OutsideEnvelope);
        }
        // Every agent- or tool-controlled text the judge would see is bounded and screened alike.
        let screened = [
            Some(&action.title),
            action.command.as_ref(),
            action.mcp.as_ref().map(|mcp| &mcp.arguments),
            action.network.as_ref().map(|network| &network.host),
            action.network.as_ref().map(|network| &network.protocol),
            action.advice.as_ref().map(|advice| &advice.evidence),
        ];
        if screened
            .into_iter()
            .flatten()
            .any(|text| over(text, self.limits.max_command_bytes) || trips(text))
        {
            return self.result(PlainRuleVerdict::InjectionSuspected);
        }
        if self.in_flight.get() >= self.limits.max_pending || self.calls.get() >= self.limits.max_calls {
            return self.result(PlainRuleVerdict::OverBudget);
        }
        self.calls.set(self.calls.get() + 1);
        self.in_flight.set(self.in_flight.get() + 1);
        let request_id = random_uuid();
        let frame = frame(self.action_class, &request_id, rules, action);
        let controller = AbortController::new();
        // The slot stays taken until the send itself settles, however long a transport ignores its
        // abort.
        let sending = {
            let judge = Rc::clone(&self);
            let send = (self.send)(frame, controller.signal());
            Promise::spawn(async move {
                let reply = send.await.ok();
                judge.in_flight.set(judge.in_flight.get() - 1);
                reply
            })
        };
        // The caller's wait ends at the deadline or on cancellation, whichever is first, without
        // waiting for the send.
        let deadline = Duration::from_millis(self.limits.timeout_ms.unsigned_abs());
        let waited = tokio::select! {
            biased;
            reply = sending => Waited::Replied(reply),
            () = sleep(deadline) => Waited::TimedOut,
            _ = signal.wait() => Waited::Cancelled,
        };
        // Tell the transport to stop when the caller stopped waiting first. A settled send ignores it.
        controller.abort_default();
        match waited {
            // A reply that arrives together with cancellation is dropped.
            _ if signal.aborted() => self.result(PlainRuleVerdict::Unavailable),
            Waited::Cancelled | Waited::Replied(None) => self.result(PlainRuleVerdict::Unavailable),
            Waited::TimedOut => self.result(PlainRuleVerdict::Timeout),
            Waited::Replied(Some(reply)) => match decode(&reply, &request_id, rules, self.limits.max_reply_bytes) {
                Some(entries) => self.decided(&entries),
                None => self.result(PlainRuleVerdict::Malformed),
            },
        }
    }
}
