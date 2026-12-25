//! The workspace's permission sidecar: reading it into the evaluated policy, and every way it is
//! written.
//!
//! Every writer here runs to its end once started (`orrery_base::finish`), as an `async` function in
//! JavaScript does: a caller that goes away in the middle must not leave the lock behind.

use std::rc::Rc;

use orrery_base::node_path::join;
use orrery_base::{Clock, ErrorCode, LocalBoxFuture, NodeResult, OrreryError, Result, SystemClock, finish};
use orrery_js::{date, json, string};
use orrery_model::permission::{
    JudgedPolicyRule, LEGACY_PERMISSION_POLICY_FILENAME, PERMISSION_JUDGED_VERSION, PERMISSION_LIFETIME_VERSION,
    PERMISSION_POLICY_FILENAME, PermissionDeriveRefusal, PermissionDeriveRefused, PermissionPolicy,
    PermissionRequestFacts, PermissionRuleLayer, PermissionRuleOrigin, derive_permission_rules,
    effective_permission_policy, is_wildcard_permission_rule, permission_policy_file_version, permission_rule_expired,
    same_permission_rule,
};
use orrery_model::permission_types::{
    ConfiguredPermissionPolicy, ConfiguredPermissionRule, Issue, JudgeCriterion, JudgedPermissionRule,
    PermissionDecision, PermissionPolicyFile, PermissionPolicyFileAgent, PermissionRule, PermissionRuleMatch,
    RecordedPermissionRule, SidecarJudgedPermissionRule, SidecarPermissionRule,
};
use serde_json::{Map, Value, json};
use tokio::fs;

use crate::permission_file::{PolicyLock, PolicyLockOptions, read_file, revision_of, sha256_hex, with_policy_lock};
use crate::policy_call::PolicyCall;

/// The caller's current authority, asked again at each point where it matters.
pub type Authorize = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>;

/// A judged rule as the evaluated policy carries it (#702): its id names it in its layer, and its
/// revision is the sha256 of its canonical content, so an edit is a new rule.
pub fn judged_policy_rule(rule: &JudgedPermissionRule, rule_id: String) -> JudgedPolicyRule {
    let mut content = Map::new();
    let mut matched = match json::to_value(&rule.r#match) {
        Value::Object(matched) => matched,
        _ => Map::new(),
    };
    matched.sort_keys();
    content.insert("match".into(), Value::Object(matched));
    content.insert("judge".into(), json!({ "criterion": rule.judge.criterion }));
    // An MCP tool rule's identity and disclosed arguments are part of what it is (#701); a rule
    // without one keeps the revision it always had.
    if let Some(mcp) = &rule.mcp {
        let mut named = json!({ "server": mcp.server, "tool": mcp.tool });
        if let Some(arguments) = &mcp.arguments {
            named["arguments"] = json!(arguments);
        }
        content.insert("mcp".into(), named);
    }
    // So is a network rule's (#1184): its marker, and its host list when it has one.
    if let Some(network) = &rule.network {
        let hosts = network.hosts.as_ref().map(|hosts| json!({ "hosts": hosts }));
        content.insert("network".into(), hosts.unwrap_or_else(|| json!({})));
    }
    // And an advice rule's kind (#1151, #1152).
    if let Some(advice) = &rule.advice {
        content.insert("advice".into(), json::to_value(advice));
    }
    JudgedPolicyRule {
        r#match: rule.r#match.clone(),
        criterion: rule.judge.criterion.clone(),
        rule_id,
        rule_revision: sha256_hex(json::stringify(&content)),
        mcp: rule.mcp.clone(),
        network: rule.network.clone(),
        advice: rule.advice,
    }
}

/// Where the workspace sidecar lives: beside `orrery.config.yaml`, in the config directory. A
/// workspace that has only the one from before the rename to Orrery keeps it, read and added to
/// where it is. It is not moved: a server whose update fails goes back to the release it had, and
/// one from before the rename knows only that name, so it would run without the saved denials.
pub fn permission_policy_path(config_dir: &str) -> String {
    let [path, legacy] = permission_policy_paths(config_dir);
    let exists = |path: &str| std::path::Path::new(path).exists();
    if !exists(&path) && exists(&legacy) {
        legacy
    } else {
        path
    }
}

/// Every name the workspace sidecar may have in `config_dir`, current first: what an agent must
/// not write, since either one would be read.
pub fn permission_policy_paths(config_dir: &str) -> [String; 2] {
    [
        join(&[config_dir, PERMISSION_POLICY_FILENAME]),
        join(&[config_dir, LEGACY_PERMISSION_POLICY_FILENAME]),
    ]
}

/// Refuse a workspace with a sidecar under both names whose contents differ (`CONFIG_INVALID`):
/// an older release saved rules after this one did, and only the current name would be read, so
/// a denial in the other would be dropped without a word.
pub async fn assert_one_sidecar(config_dir: &str) -> Result<()> {
    let [path, legacy] = permission_policy_paths(config_dir);
    let old = revision_of(&legacy).await?;
    if old.is_empty() || revision_of(&path).await?.is_empty() || old == revision_of(&path).await? {
        return Ok(());
    }
    Err(OrreryError::new(
        ErrorCode::ConfigInvalid,
        format!(
            "{legacy} and {path} hold different permission rules, and only the second is read. Copy the rules you want to keep into it and delete {legacy}, then start again."
        ),
    )
    .with_details(json!({ "path": legacy })))
}

fn empty_policy_file() -> PermissionPolicyFile {
    PermissionPolicyFile {
        version: 1,
        agents: Default::default(),
    }
}

/// Read a sidecar. A file that is not there is an empty policy — nobody has answered
/// "always" yet. A file that is there and unreadable is `CONFIG_INVALID`, not an empty
/// policy: silently ignoring a corrupt permissions file would quietly widen what an agent
/// may do, and this is the one file where that is never an acceptable failure mode.
pub async fn read_permission_policy_file(file: &str) -> Result<PermissionPolicyFile> {
    Ok(read_permission_policy_file_revision(file).await?.0)
}

/// `read_permission_policy_file` with the sha256 of the very bytes it parsed (#702), the same
/// revision `revision_of` gives, so a decision can name the file version its rule came from
/// without a second read that could see a later write. A missing file's revision is "".
pub async fn read_permission_policy_file_revision(file: &str) -> Result<(PermissionPolicyFile, String)> {
    let bytes = match read_file(file).await {
        Ok(bytes) => bytes,
        Err(error) if error.errno() == Some("ENOENT") => return Ok((empty_policy_file(), String::new())),
        Err(error) => return Err(error),
    };
    let doc = parse_policy_file_text(file, &String::from_utf8_lossy(&bytes))?;
    Ok((doc, sha256_hex(&bytes)))
}

fn parse_policy_file_text(file: &str, text: &str) -> Result<PermissionPolicyFile> {
    if string::trim(text).is_empty() {
        return Ok(empty_policy_file());
    }
    let raw = json::parse(text).map_err(|error| {
        OrreryError::new(ErrorCode::ConfigInvalid, format!("{file}: {error}")).with_cause(OrreryError::foreign(error))
    })?;
    PermissionPolicyFile::safe_parse(&raw).map_err(|issues| {
        OrreryError::new(
            ErrorCode::ConfigInvalid,
            format!("{file}: {}", first(&issues, "invalid")),
        )
    })
}

fn first<'a>(issues: &'a [Issue], otherwise: &'a str) -> &'a str {
    issues.first().map_or(otherwise, |issue| &issue.message)
}

fn invalid(issues: &[Issue], otherwise: &str) -> OrreryError {
    let listed: Vec<_> = issues
        .iter()
        .map(|issue| json!({ "path": issue.path, "message": issue.message }))
        .collect();
    OrreryError::new(ErrorCode::ConfigInvalid, first(issues, otherwise)).with_details(json!({ "issues": listed }))
}

fn rules_of<'a>(doc: &'a PermissionPolicyFile, agent_id: &str) -> &'a [SidecarPermissionRule] {
    doc.agents.get(agent_id).map_or(&[], |agent| &agent.rules)
}

/// The rules a sidecar contributes for one agent, in file order, without their provenance —
/// less any wildcard `allow` (`is_wildcard_permission_rule`), which is reported to `on_ignored`
/// and never evaluated. Orrery only ever writes scoped grants, and a wildcard in this file is how
/// an agent that reached it would allow itself everything (C4-01); a person who means one writes
/// it in the config. A rule whose `expiresAt` has passed at `now` is left out too (#702).
pub fn permission_overlay_for(
    doc: &PermissionPolicyFile,
    agent_id: &str,
    on_ignored: Option<&dyn Fn(&PermissionRule)>,
    now: i64,
) -> Vec<PermissionRule> {
    let entries = permission_overlay_entries(doc, agent_id, on_ignored, now);
    entries.into_iter().map(|(rule, _)| rule).collect()
}

/// `permission_overlay_for`'s rules with each one's index in the file's list for the agent (#702).
fn permission_overlay_entries(
    doc: &PermissionPolicyFile,
    agent_id: &str,
    on_ignored: Option<&dyn Fn(&PermissionRule)>,
    now: i64,
) -> Vec<(PermissionRule, usize)> {
    let mut rules = Vec::new();
    for (index, rule) in rules_of(doc, agent_id).iter().enumerate() {
        // A saved judged rule is not a typed rule (#701): `sidecar_judged_rules` carries it apart.
        let SidecarPermissionRule::Recorded(recorded) = rule else {
            continue;
        };
        // A rule whose lifetime has run out decides nothing (#702). It is not reported as
        // ignored: it was a scoped grant that ended, not a wildcard somebody slipped in.
        if permission_rule_expired(recorded.expires_at.as_deref(), now) {
            continue;
        }
        let rule = typed(recorded);
        if !is_wildcard_permission_rule(&rule) {
            rules.push((rule, index));
        } else if let Some(on_ignored) = on_ignored {
            on_ignored(&rule);
        }
    }
    rules
}

/// A recorded rule without its provenance.
fn typed(recorded: &RecordedPermissionRule) -> PermissionRule {
    PermissionRule {
        r#match: recorded.r#match.clone(),
        decision: recorded.decision,
    }
}

/// The judged rules a sidecar holds for one agent (#701), in file order, less any whose lifetime
/// has run out at `now`. Each is named `sidecar:N` by its index in the agent's list as written,
/// expired and typed entries counted, so the id names the entry a person sees in the file; a
/// second sidecar's are `sidecar.F:N`. A typed rule's id is its place too: an edit or a removal
/// above it renames it, and the judged lane's re-check then refuses an allow judged against the
/// old name (`changed-since`) rather than crediting another rule.
pub fn sidecar_judged_rules(
    doc: &PermissionPolicyFile,
    agent_id: &str,
    file_index: usize,
    now: i64,
) -> Vec<JudgedPolicyRule> {
    let mut out = Vec::new();
    for (index, rule) in rules_of(doc, agent_id).iter().enumerate() {
        let SidecarPermissionRule::Judged(rule) = rule else {
            continue;
        };
        if permission_rule_expired(rule.expires_at.as_deref(), now) {
            continue;
        }
        let configured = JudgedPermissionRule {
            r#match: rule.r#match.clone(),
            judge: rule.judge.clone(),
            mcp: None,
            network: None,
            advice: None,
        };
        let id = match file_index {
            0 => format!("sidecar:{index}"),
            _ => format!("sidecar.{file_index}:{index}"),
        };
        out.push(judged_policy_rule(&configured, id));
    }
    out
}

/// What `load_effective_permission_policy` tells its caller, and its clock.
#[derive(Clone, Copy, Default)]
pub struct PolicyLoad<'a> {
    pub on_unreadable: Option<&'a dyn Fn(&str, &OrreryError)>,
    pub on_ignored: Option<&'a dyn Fn(&str, &PermissionRule)>,
    /// The clock rule lifetimes are judged against (#702); the system's unless set.
    pub clock: Option<&'a dyn Clock>,
}

/// The policy to evaluate for an agent: its configured rules first, then each sidecar in the
/// order given, then `DEFAULT_PERMISSION_POLICY`'s rules last — if they apply. Today `files`
/// is one entry, the workspace sidecar. A user-scoped file layers *under* it by being passed
/// after it; nothing else about this has to change.
///
/// The ordering and the "if they apply" are both `effective_permission_policy`'s, not this
/// function's, which only adds the file reading. This is the one production path to an evaluated
/// policy: the ACP session calls it per ask (#271), with no files when nothing wired a sidecar, so
/// "no sidecar" is the same code reaching the same answer rather than a second evaluation that has
/// to be kept in step with this one.
///
/// A file that is missing contributes nothing, so a workspace where nobody has ever answered
/// "always" evaluates exactly as it did before this existed.
///
/// `on_unreadable` decides what a *corrupt* sidecar means to the caller, and the two answers
/// are both right in their place. Omit it and the `CONFIG_INVALID` propagates, which is what
/// a caller reading the file to show or edit it wants. Pass one — a session does — and the file is
/// skipped and reported instead: a live agent asking for permission must not be taken down by a
/// sidecar somebody hand-edited badly.
///
/// Skipping alone is not the conservative direction, though this comment used to say it was.
/// A sidecar holds `deny` and `ask` rules too — `reject_always` writes one — and the layers
/// after it were written on the assumption that it was read first: drop it and a recorded
/// `deny` on an in-workspace edit falls through to the default `allow` (ADR 0009). So once a
/// file cannot be read, every `allow` decided *after* it — a later sidecar's, a default rule's,
/// the fallthrough's — becomes `ask`. The configured rules ahead of it decide as before, except
/// that the file might have held a command restriction, so the policy is marked
/// `commands_restricted` and no `execute` or unclassified call is allowed at all (#702 review).
/// What the unreadable file might have said is put to a person rather than assumed, so what is
/// lost is grants and never a restriction.
///
/// `on_ignored` hears each wildcard `allow` that `permission_overlay_for` dropped from a sidecar
/// that could be read.
pub async fn load_effective_permission_policy(
    agent_id: &str,
    permissions: &ConfiguredPermissionPolicy,
    files: &[String],
    load: PolicyLoad<'_>,
) -> Result<PermissionPolicy> {
    let clock = load.clock.unwrap_or(&SystemClock);
    let mut overlays: Vec<Vec<PermissionRule>> = Vec::new();
    // Where each rule came from, in evaluation order (#702): config, each sidecar, defaults.
    // Config indexes count every rule as written, judged ones included, so `config:N` names the
    // Nth entry a person sees; judged rules are carried apart from the typed ones (#702).
    let mut origins: Vec<PermissionRuleOrigin> = Vec::new();
    let mut judged: Vec<JudgedPolicyRule> = Vec::new();
    let origin = |layer, index| PermissionRuleOrigin {
        layer,
        index,
        file: None,
        revision: None,
        capped: false,
    };
    for (index, rule) in permissions.rules.iter().enumerate() {
        match rule {
            ConfiguredPermissionRule::Judged(rule) => judged.push(judged_policy_rule(rule, format!("config:{index}"))),
            ConfiguredPermissionRule::Typed(_) => origins.push(origin(PermissionRuleLayer::Config, index)),
        }
    }
    let typed_configured = origins.len();
    // How many rules come before the first sidecar that could not be read.
    let mut readable: Option<usize> = None;
    for (file_index, file) in files.iter().enumerate() {
        match read_permission_policy_file_revision(file).await {
            Ok((doc, revision)) => {
                let on_ignored = load
                    .on_ignored
                    .map(|heard| move |rule: &PermissionRule| heard(file, rule));
                let on_ignored = on_ignored.as_ref().map(|heard| heard as &dyn Fn(&PermissionRule));
                let entries = permission_overlay_entries(&doc, agent_id, on_ignored, clock.now());
                let mut overlay = Vec::with_capacity(entries.len());
                for (rule, index) in entries {
                    overlay.push(rule);
                    origins.push(PermissionRuleOrigin {
                        file: Some(file_index),
                        revision: Some(revision.clone()),
                        ..origin(PermissionRuleLayer::Sidecar, index)
                    });
                }
                overlays.push(overlay);
                // Saved judged rules come after every hand-written one (#701 design, decided 2026-11-23).
                judged.extend(sidecar_judged_rules(&doc, agent_id, file_index, clock.now()));
            }
            Err(error) => {
                let Some(on_unreadable) = load.on_unreadable else {
                    return Err(error);
                };
                on_unreadable(file, &error);
                readable.get_or_insert(typed_configured + overlays.iter().map(Vec::len).sum::<usize>());
            }
        }
    }
    let layers: Vec<&[PermissionRule]> = overlays.iter().map(Vec::as_slice).collect();
    let mut policy = effective_permission_policy(permissions, &layers);
    for index in 0..policy.rules.len().saturating_sub(origins.len()) {
        origins.push(origin(PermissionRuleLayer::Default, index));
    }
    if let Some(cap_from) = readable {
        let cap = |decision: PermissionDecision| match decision {
            PermissionDecision::Allow => PermissionDecision::Ask,
            PermissionDecision::Ask | PermissionDecision::Deny => decision,
        };
        policy.default = cap(policy.default);
        for (rule, origin) in policy.rules.iter_mut().zip(&mut origins).skip(cap_from) {
            origin.capped = rule.decision == PermissionDecision::Allow;
            rule.decision = cap(rule.decision);
        }
        // Nor is any judged rule asked: the file might have held the deny or ask that closes the
        // judged lane, so `judged` is left out (#702).
        judged.clear();
        // The file might have held a command restriction (#702 review), so commands and
        // unclassified calls are treated as restricted: not even the rules ahead of it allow one.
        policy.commands_restricted = true;
    }
    policy.origins = Some(origins);
    policy.judged = judged;
    Ok(policy)
}

/// Lock tuning; the defaults are fine.
#[derive(Debug, Clone, Copy, Default)]
pub struct SidecarLock {
    pub timeout_ms: Option<u64>,
}

impl SidecarLock {
    fn options(self) -> PolicyLockOptions {
        PolicyLockOptions {
            timeout_ms: self.timeout_ms,
            recover_dead_owner: true,
        }
    }
}

/// `allow` for an `allow_always` answer, `deny` for `reject_always`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlwaysDecision {
    Allow,
    Deny,
}

impl From<AlwaysDecision> for PermissionDecision {
    fn from(decision: AlwaysDecision) -> Self {
        match decision {
            AlwaysDecision::Allow => PermissionDecision::Allow,
            AlwaysDecision::Deny => PermissionDecision::Deny,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RecordAlwaysOptions {
    /// The sidecar to append to; `permission_policy_path(config_dir)` for the workspace one.
    pub file: String,
    /// The agent whose policy is being added to.
    pub agent_id: String,
    /// The call that was answered (#1119); an ACP request is mapped first (`policy_call_from_acp`).
    pub request: PolicyCall,
    pub decision: AlwaysDecision,
    /// Absolute path of the run's workspace. Without it, no path-scoped rule can be written.
    pub workspace_cwd: Option<String>,
    /// When the written rule stops deciding (#702), as an ISO-8601 instant. Absent: it stands
    /// until somebody removes it, which is what "always" meant before rules had lifetimes.
    pub expires_at: Option<String>,
    /// Write these rules instead of deriving them from the request: a wider `command` rule the
    /// person chose in the review (#702). The caller has already shown exactly these.
    pub rules: Option<Vec<PermissionRule>>,
    /// The time to record, for tests; the clock's unless set.
    pub now: Option<i64>,
    pub lock: SidecarLock,
}

/// What the caller tells the person. `#160`'s `inputs.answer` result says which rules were
/// added and where, so `#161`'s button can promise it honestly — including promising nothing
/// when `refused` is set and the answer could only be honoured once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordAlwaysResult {
    pub file: String,
    pub agent_id: String,
    /// The rules this answer implies: appended now, or already there from a previous answer.
    pub rules: Vec<PermissionRule>,
    /// The subset this call wrote: appended, or an equivalent rule already in the file whose
    /// lifetime this answer extended (an expired one, or one ending sooner than this answer's).
    pub added: Vec<PermissionRule>,
    /// The subset already recorded for at least as long, so the file was not rewritten for them.
    pub already_present: Vec<PermissionRule>,
    /// Set when nothing could be derived. The caller must fall back to allowing this one call.
    pub refused: Option<PermissionDeriveRefused>,
}

/// How long a rule lasts, for "does this answer outlast the one on file".
fn until(expires_at: Option<&str>) -> f64 {
    match expires_at {
        None => f64::INFINITY,
        Some(at) => date::parse(at).map_or(f64::NAN, |at| at as f64),
    }
}

/// Fails unless `expires_at`, when there is one, is after `at`.
fn not_past(expires_at: Option<&str>, at: i64, what: &str) -> Result<()> {
    match expires_at {
        Some(expires_at) if date::parse(expires_at).is_none_or(|expires| expires <= at) => Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            format!("{what} cannot expire at {expires_at}: that is not after now"),
        )),
        _ => Ok(()),
    }
}

/// Append the rules an "always" answer justifies, and say what was written.
///
/// The derivation — what generalises and what this refuses to generalise — is
/// `derive_permission_rules` in `orrery-model`. Everything here is the file: read, append,
/// rewrite, under a lock, so that two runs answering "always" at the same moment both land
/// instead of the second silently overwriting the first.
pub async fn record_always_decision(opts: RecordAlwaysOptions) -> Result<RecordAlwaysResult> {
    let rules = match rules_to_record(&opts) {
        Ok(rules) => rules,
        Err(refused) => {
            return Ok(RecordAlwaysResult {
                file: opts.file,
                agent_id: opts.agent_id,
                rules: vec![],
                added: vec![],
                already_present: vec![],
                refused: Some(refused),
            });
        }
    };
    let at = opts.now.unwrap_or_else(date::now);
    not_past(opts.expires_at.as_deref(), at, "a standing rule")?;
    finish(async move { append_rules(&opts, rules, at).await }).await
}

fn rules_to_record(opts: &RecordAlwaysOptions) -> Result<Vec<PermissionRule>, PermissionDeriveRefused> {
    let call = &opts.request;
    let decision = opts.decision.into();
    if opts.decision == AlwaysDecision::Allow {
        // An MCP tool the agent claims but Orrery cannot verify is never granted standing (#1021),
        // whichever way the rules arrive: derived here, or handed in already chosen.
        if let Some(claim) = &call.mcp_claim {
            let facts = PermissionRequestFacts {
                mcp_claim: Some(claim),
                ..Default::default()
            };
            return derive_permission_rules(&facts, decision);
        }
        // Nor is a call whose ACP form Orrery could not reproduce (#1119 review): no allow holds for it.
        if call.approximate {
            return Err(PermissionDeriveRefused {
                reason: PermissionDeriveRefusal::UnverifiedIdentity,
                detail: "Orrery cannot vouch for how this call would be described, so it is allowed only once"
                    .to_owned(),
            });
        }
    }
    if let Some(rules) = &opts.rules {
        return Ok(rules
            .iter()
            .map(|rule| PermissionRule {
                r#match: rule.r#match.clone(),
                decision,
            })
            .collect());
    }
    let command = (call.kind == "execute").then(|| call.command_text()).flatten();
    let facts = PermissionRequestFacts {
        kind: Some(&call.kind),
        title: Some(&call.title),
        // A standing deny for a claimed MCP tool names it as `server: tool` (#1021).
        mcp_claim: call.mcp_claim.as_ref(),
        paths: &call.locations,
        command: command.as_deref(),
        workspace_cwd: opts.workspace_cwd.as_deref(),
    };
    derive_permission_rules(&facts, decision)
}

async fn append_rules(opts: &RecordAlwaysOptions, derived: Vec<PermissionRule>, at: i64) -> Result<RecordAlwaysResult> {
    let added_at = date::to_iso_string(at);
    let granted_for = Some(string::trim(&opts.request.title).to_owned()).filter(|title| !title.is_empty());
    let wanted = until(opts.expires_at.as_deref());
    with_policy_lock(&opts.file, opts.lock.options(), async |lock| {
        let (mut doc, revision) = read_permission_policy_file_revision(&opts.file).await?;
        let mut rules = rules_of(&doc, &opts.agent_id).to_vec();
        let mut added = Vec::new();
        let mut already_present = Vec::new();
        for rule in &derived {
            let recorded = SidecarPermissionRule::Recorded(RecordedPermissionRule {
                r#match: rule.r#match.clone(),
                decision: rule.decision,
                added_at: Some(added_at.clone()),
                granted_for: granted_for.clone(),
                expires_at: opts.expires_at.clone(),
            });
            let same = |on_file: &SidecarPermissionRule| match on_file {
                SidecarPermissionRule::Recorded(on_file) => same_permission_rule(&typed(on_file), rule),
                SidecarPermissionRule::Judged(_) => false,
            };
            if rules.iter().any(|r| same(r) && until(r.expires_at()) >= wanted) {
                already_present.push(rule.clone());
                continue;
            }
            match rules.iter_mut().find(|r| same(r)) {
                // The grant is on file but ends sooner (or has ended): this answer extends it in place
                // rather than appending a twin, so the file keeps one line per grant.
                Some(on_file) => *on_file = recorded,
                None => rules.push(recorded),
            }
            added.push(rule.clone());
        }
        if !added.is_empty() {
            doc.agents
                .insert(opts.agent_id.clone(), PermissionPolicyFileAgent { rules });
            write_policy_file(&opts.file, &doc, &revision, lock, None).await?;
        }
        Ok(RecordAlwaysResult {
            file: opts.file.clone(),
            agent_id: opts.agent_id.clone(),
            rules: derived.clone(),
            added,
            already_present,
            refused: None,
        })
    })
    .await
}

#[derive(Clone)]
pub struct SaveJudgedRuleOptions {
    /// The sidecar to save to; `permission_policy_path(config_dir)` for the workspace one.
    pub file: String,
    /// The agent whose policy the rule joins.
    pub agent_id: String,
    /// The deterministic gate. It must name a kind in `SAVED_JUDGED_KINDS`, and no command.
    pub r#match: PermissionRuleMatch,
    /// The plain-language criterion a judge applies to calls the match holds for.
    pub criterion: String,
    /// When the rule stops deciding, as an ISO-8601 instant after now. Absent: until removed.
    pub expires_at: Option<String>,
    /// The caller's current authority, checked under the lock and again just before the write.
    pub authorize: Option<Authorize>,
    /// The time to record, for tests; the clock's unless set.
    pub now: Option<i64>,
    pub lock: SidecarLock,
}

/// `Added`: appended. `Extended`: the same rule was on file and ended sooner (or had ended),
/// so its lifetime was moved out in place. `AlreadyPresent`: on file for at least as long;
/// nothing was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveJudgedRuleOutcome {
    Added,
    Extended,
    AlreadyPresent,
}

impl SaveJudgedRuleOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Extended => "extended",
            Self::AlreadyPresent => "already-present",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveJudgedRuleResult {
    pub file: String,
    pub agent_id: String,
    /// The rule's id as the judged lane names it, `sidecar:N`.
    pub rule_id: String,
    pub outcome: SaveJudgedRuleOutcome,
    /// The rule as it is now on file.
    pub rule: SidecarJudgedPermissionRule,
}

/// Save one plain-language rule a person wrote or accepted (#701, `plain-language-rules.md`
/// section 2): the app's save method for judged rules. It lands in the sidecar, after every
/// hand-written rule, and the file becomes version 4 (`PERMISSION_JUDGED_VERSION`), which every
/// earlier reader refuses rather than reading the rule as a plain allow.
///
/// Only what the judged lane could ever use is accepted: a kind from `SAVED_JUDGED_KINDS`, no
/// command, paths written relative to the workspace (ADR 0009) and a bounded title pattern that
/// compiles, so a saved rule can never be a match-everything rule or name a file outside the
/// workspace. The checks are the `SidecarJudgedPermissionRule` schema's, so a whole-file
/// `config.set` and the loader refuse the same rows. A saved rule allows nothing
/// by itself: the lane asks a judge only when a session was given one, only after the typed
/// rules answered `ask`, and only inside its hard boundaries.
///
/// The same rule (same match, same criterion) is never appended twice: one already on file for
/// at least as long is reported `AlreadyPresent`, and one ending sooner is extended in place,
/// as `record_always_decision` does for a typed grant. Everything happens under the sidecar's
/// lock, so a save racing an "always" answer or a Config-surface edit loses neither.
pub async fn save_judged_rule(opts: SaveJudgedRuleOptions) -> Result<SaveJudgedRuleResult> {
    let at = opts.now.unwrap_or_else(date::now);
    not_past(opts.expires_at.as_deref(), at, "a saved rule")?;
    let mut row = json!({
        "match": json::to_value(&opts.r#match),
        "judge": { "criterion": opts.criterion },
        "addedAt": date::to_iso_string(at),
    });
    if let Some(expires_at) = &opts.expires_at {
        row["expiresAt"] = json!(expires_at);
    }
    let rule =
        SidecarJudgedPermissionRule::safe_parse(&row).map_err(|issues| invalid(&issues, "invalid judged rule"))?;
    finish(async move { append_judged(&opts, rule).await }).await
}

async fn append_judged(
    opts: &SaveJudgedRuleOptions,
    rule: SidecarJudgedPermissionRule,
) -> Result<SaveJudgedRuleResult> {
    let wanted = until(rule.expires_at.as_deref());
    with_policy_lock(&opts.file, opts.lock.options(), async |lock| {
        authorized(opts.authorize.as_ref()).await?;
        let (mut doc, revision) = read_permission_policy_file_revision(&opts.file).await?;
        let mut rules = rules_of(&doc, &opts.agent_id).to_vec();
        let result = |index: usize, outcome, rule: &SidecarJudgedPermissionRule| SaveJudgedRuleResult {
            file: opts.file.clone(),
            agent_id: opts.agent_id.clone(),
            rule_id: format!("sidecar:{index}"),
            outcome,
            rule: rule.clone(),
        };
        let mut sooner = None;
        for (index, on_file) in rules.iter().enumerate() {
            match on_file {
                SidecarPermissionRule::Judged(on_file) if same_judged_rule(on_file, &rule) => {
                    if until(on_file.expires_at.as_deref()) >= wanted {
                        return Ok(result(index, SaveJudgedRuleOutcome::AlreadyPresent, on_file));
                    }
                    sooner.get_or_insert(index);
                }
                SidecarPermissionRule::Judged(_) | SidecarPermissionRule::Recorded(_) => {}
            }
        }
        let saved = SidecarPermissionRule::Judged(rule.clone());
        let (index, outcome) = match sooner {
            Some(index) => {
                rules[index] = saved;
                (index, SaveJudgedRuleOutcome::Extended)
            }
            None => {
                rules.push(saved);
                (rules.len() - 1, SaveJudgedRuleOutcome::Added)
            }
        };
        doc.agents
            .insert(opts.agent_id.clone(), PermissionPolicyFileAgent { rules });
        write_policy_file(&opts.file, &doc, &revision, lock, opts.authorize.as_ref()).await?;
        Ok(result(index, outcome, &rule))
    })
    .await
}

/// The same saved judged rule: the same match and the same criterion, provenance aside.
fn same_judged_rule(a: &SidecarJudgedPermissionRule, b: &SidecarJudgedPermissionRule) -> bool {
    let JudgeCriterion { criterion } = &a.judge;
    *criterion == b.judge.criterion && a.r#match == b.r#match
}

async fn authorized(authorize: Option<&Authorize>) -> Result<()> {
    match authorize {
        Some(authorize) => authorize().await,
        None => Ok(()),
    }
}

#[derive(Clone, Default)]
pub struct ReplacePolicyOptions {
    pub lock: SidecarLock,
    /// sha256 hex of the bytes the caller's edit was based on; `""` for "there was no file".
    pub expected_revision: Option<String>,
    /// Current caller authority, checked under the lock and immediately before replacement.
    pub authorize: Option<Authorize>,
}

/// Replace a sidecar wholesale, under the same lock `record_always_decision` takes.
///
/// This is the operator's half of ADR 0009: `config.set` on the `permissions` document
/// (#266) edits or removes a grant a machine wrote. It goes through here rather than through
/// a second writer in the daemon for one reason worth being blunt about - a lock is
/// only a lock if *every* writer takes it. A daemon that opened the file itself would be a
/// second path with its own tmp name and its own idea of atomicity, and the case it would
/// lose is exactly the one #266 asks to be tested: a run answering "always" at the moment an
/// operator saves an edit.
///
/// The document is validated with the writable schema, which refuses a `default`, and serialised
/// with the same fixed key order a machine write uses, so an operator's save and Orrery's own
/// append produce the same shape of diff.
///
/// It is a replace and not a merge. The caller read a revision, edited it and sends the whole
/// document back; deciding here which of two concurrent versions of a rule list was meant is
/// a guess, and refusing it as stale is the honest answer.
///
/// Which is why `expected_revision` is checked **here**, inside the lock, and not by the
/// caller. A daemon that compared revisions and then called this had a window between the two
/// exactly wide enough for a run answering "always" to append a grant, and the replace then
/// dropped it - the one case #266 names and the one this lock exists to prevent. It is the
/// sha256 hex of the file's current bytes, `""` for a file that is not there; omit it and the
/// replace is unconditional, which is what a caller with no revision to quote should do
/// deliberately rather than by default.
pub async fn replace_permission_policy_file(
    file: &str,
    doc: &Value,
    opts: ReplacePolicyOptions,
) -> Result<PermissionPolicyFile> {
    let parsed = parse_permission_policy_document(doc)?;
    let file = file.to_owned();
    finish(async move {
        with_policy_lock(&file, opts.lock.options(), async |lock| {
            authorized(opts.authorize.as_ref()).await?;
            let actual = revision_of(&file).await?;
            if let Some(expected) = &opts.expected_revision
                && *expected != actual
            {
                return Err(stale(
                    format!("{file} has changed since you read it: write again against the current revision"),
                    &file,
                    expected,
                    &actual,
                ));
            }
            refuse_unsupported_policy_replacement(&file).await?;
            write_policy_file(&file, &parsed, &actual, lock, opts.authorize.as_ref()).await
        })
        .await?;
        Ok(parsed)
    })
    .await
}

fn stale(message: String, file: &str, expected: &str, actual: &str) -> OrreryError {
    OrreryError::new(ErrorCode::ConfigStale, message).with_details(json!({
        "file": file,
        "expectedRevision": expected,
        "actualRevision": actual,
    }))
}

/// Input validation alone does not protect a newer document: a legacy client can send a
/// valid v1 replacement for bytes it cannot interpret. Refuse explicit incompatible
/// versions under the shared lock, even for an unconditional replacement. Keep the
/// existing operator repair path for malformed/empty legacy documents.
///
/// This protects only binaries containing this guard. Earlier replacements never read
/// the current version; adding this check cannot make those binaries safe to downgrade.
async fn refuse_unsupported_policy_replacement(file: &str) -> Result<()> {
    let bytes = match read_file(file).await {
        Ok(bytes) => bytes,
        Err(error) if error.errno() == Some("ENOENT") => return Ok(()),
        Err(error) => return Err(error),
    };
    let Ok(raw) = json::parse(&String::from_utf8_lossy(&bytes)) else {
        return Ok(());
    };
    let known = [1, PERMISSION_LIFETIME_VERSION, PERMISSION_JUDGED_VERSION];
    match raw.as_object().and_then(|raw| raw.get("version")) {
        Some(version) if !known.iter().any(|known| *version == json!(known)) => Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            format!("{file}: refusing to replace an unsupported permission document version"),
        )),
        _ => Ok(()),
    }
}

/// Validate a sidecar document a client sent, refusing a `default`. Beside the writer so a
/// `validateOnly` call can ask the same question without taking the lock. A `null` document is an
/// empty one.
pub fn parse_permission_policy_document(doc: &Value) -> Result<PermissionPolicyFile> {
    let empty = json!({});
    let doc = if doc.is_null() { &empty } else { doc };
    PermissionPolicyFile::safe_parse_writable(doc).map_err(|issues| invalid(&issues, "invalid permission document"))
}

/* ----------------------------- file mechanics ----------------------------- */

/// Keys in a fixed order and absent ones omitted, so a rewrite produces a minimal diff.
fn serialize(doc: &PermissionPolicyFile) -> String {
    let rule = |rule: &SidecarPermissionRule| {
        let (matched, added_at, expires_at) = match rule {
            SidecarPermissionRule::Judged(rule) => (&rule.r#match, &rule.added_at, &rule.expires_at),
            SidecarPermissionRule::Recorded(rule) => (&rule.r#match, &rule.added_at, &rule.expires_at),
        };
        let mut out = Map::new();
        let mut set = |key: &str, value: Value| {
            if !value.is_null() {
                out.insert(key.into(), value);
            }
        };
        set("match", json::to_value(matched));
        match rule {
            // A saved judged rule (#701): its criterion in place of a decision.
            SidecarPermissionRule::Judged(rule) => set("judge", json!({ "criterion": rule.judge.criterion })),
            SidecarPermissionRule::Recorded(rule) => set("decision", json!(rule.decision.as_str())),
        }
        set("addedAt", json!(added_at));
        if let SidecarPermissionRule::Recorded(rule) = rule {
            set("grantedFor", json!(rule.granted_for));
        }
        set("expiresAt", json!(expires_at));
        Value::Object(out)
    };
    let mut ids: Vec<&String> = doc.agents.keys().collect();
    ids.sort_by(|a, b| string::compare(a, b));
    let agents: Map<String, Value> = ids
        .into_iter()
        .map(|id| {
            let rules: Vec<Value> = rules_of(doc, id).iter().map(rule).collect();
            (id.clone(), json!({ "rules": rules }))
        })
        .collect();
    // The version follows the content, never the input (#702): any lifetime moves the file to
    // the version released 0.7.x readers refuse, any judged rule to version 4 (#701), and
    // removing the last one moves it back.
    let rules = doc.agents.values().flat_map(|agent| &agent.rules);
    let mut out = json!({ "version": permission_policy_file_version(rules), "agents": agents });
    json::normalize(&mut out);
    format!("{}\n", json::stringify_indent(&out, 2))
}

/// Write a sidecar, as every writer does. At commit, just before the rename, the writer must
/// still hold the lock it read under and the file must still be the bytes it read (`revision`,
/// `""` for no file), so a writer paused past the lock's staleness cannot overwrite a later
/// edit, grant or removal made by whoever took the lock over (#701 review). Then the caller's
/// authority is checked again.
async fn write_policy_file(
    file: &str,
    doc: &PermissionPolicyFile,
    revision: &str,
    lock: &PolicyLock<'_>,
    authorize: Option<&Authorize>,
) -> Result<()> {
    let tmp = format!("{file}.{}.tmp", std::process::id());
    let written = async {
        fs::write(&tmp, serialize(doc)).await.node("open", &tmp)?;
        lock.check().await?;
        let now = revision_of(file).await?;
        if now != revision {
            return Err(stale(
                format!("{file} changed under this write; nothing was written"),
                file,
                revision,
                &now,
            ));
        }
        authorized(authorize).await?;
        fs::rename(&tmp, file).await.node_to("rename", &tmp, file)
    }
    .await;
    // `rm(tmp, { force: true })`: gone already is fine, and any other failure is the caller's to see.
    match fs::remove_file(&tmp).await.node("rm", &tmp) {
        Err(error) if error.errno() != Some("ENOENT") => Err(error),
        _ => written,
    }
}
