//! `read_file`: the checks a read passes, in order, and the text it answers with.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::node_path::{is_absolute, relative};
use orrery_base::{describe_error, json};
use orrery_contracts::acp::{PermissionOption, PermissionOptionKind, RequestPermissionRequest};
use orrery_contracts::agents::{
    BoundReadOptions, FsAccess, FsAuthorizationRecord, FsIoMode, FsOperationOutcome, JudgedDecision, OwnedFsBinding,
    OwnedFsNotDispatched, OwnedFsTarget, OwnedFsTooLarge, PermissionInvocation, PermissionRuleRecord,
    RecordFsOperation, fs_display, is_host_file_missing,
};
use orrery_guards::judged_lane::{JudgedRuleRef, judged_allow_still_holds};
use orrery_guards::owned_fs_gate::{explain_fs_call, fs_tool_call, resolve_owned_fs_target, stricter_explanation};
use orrery_guards::owned_fs_io::{bind_owned_fs, still_bound};
use orrery_guards::permissions::{
    AskPermission, PathAccess, PermissionContext, permission_rule_record, protected_path_for, resolve_permission,
};
use orrery_guards::policy_call::{PolicyCall, policy_call_from_acp};
use orrery_js::string::{len, slice, trim, trim_end};
use orrery_model::permission::{PermissionBasis, PermissionExplanation, PermissionPolicy};
use orrery_model::permission_types::PermissionDecision;
use orrery_sys::crypto::random_uuid;
use serde_json::Value;

use super::read_refusals as refusals;
use super::{
    CodexOrreryToolsOptions, CodexOrreryTurn, DynamicToolCallResponse, ORRERY_READ_DEFAULT_LIMIT, ORRERY_READ_LINE_MAX,
    ORRERY_READ_MAX_CHARS, ORRERY_READ_MAX_FILE_BYTES, answer, refusal,
};
use crate::json::{safe_integer, text};

/// A read the policy and its people allowed, and what must still hold for it.
struct ReadAuthorization {
    grant: Grant,
    rule: PermissionRuleRecord,
}

enum Grant {
    /// A rule's allow holds only while the policy still allows it.
    Allow,
    /// At the I/O and again before the contents go back: the lane's whole check on the same canonical
    /// call, against the policy as it is then, as the very file bound. Once: nothing is remembered.
    Judged {
        call: Box<PolicyCall>,
        by: JudgedRuleRef,
        identities: Vec<String>,
    },
    /// A person's one-time answer holds unless the policy now denies it.
    Person,
}

impl Grant {
    fn decision(&self) -> &'static str {
        match self {
            Grant::Allow => "allow",
            Grant::Judged { .. } => "judged",
            Grant::Person => "ask:allow_once",
        }
    }
}

/// One read being decided.
struct Read<'a> {
    o: &'a CodexOrreryToolsOptions,
    turn: &'a CodexOrreryTurn,
    call_id: Option<&'a str>,
    title: &'a str,
    /// The path as Codex wrote it.
    path: &'a str,
    /// The file it reaches, as named in the workspace; the path itself while nothing is told of it.
    resolved: &'a str,
}

pub(super) async fn read_file(
    o: &CodexOrreryToolsOptions,
    record: &RecordFsOperation,
    turn: Option<CodexOrreryTurn>,
    call_id: Option<&str>,
    args: Option<&Value>,
) -> DynamicToolCallResponse {
    let input = args.and_then(read_input);
    let title = format!("Read {}", input.as_ref().map_or("", |input| input.path));
    let title = trim_end(&title);
    let refused = |decision: &str, text: &str| {
        o.note(call_id, title, format!("fs:{decision}"), None);
        refusal(text)
    };
    let Some(turn) = turn.filter(CodexOrreryTurn::live) else {
        return refused("no-turn", refusals::NO_TURN);
    };
    let Some(input) = input else {
        return refused("bad-input", refusals::BAD_INPUT);
    };
    let path = input.path;
    if !within_roots(path, &o.roots) {
        return refused("outside", refusals::OUTSIDE);
    }
    if protected_path_for(path, PathAccess::Read, o.protected_paths.as_ref(), None).is_some() {
        let message = "Codex's read through Orrery refused: the path is Orrery's own";
        o.logger.warn(message, json!({"path": path}));
        return refused("deny:protected", refusals::PROTECTED);
    }
    let decide = |resolved| Read {
        o,
        turn: &turn,
        call_id,
        title,
        path,
        resolved,
    };
    // Where it really lands, links followed, and the file there by identity (#703).
    let target = resolve_owned_fs_target(path, &o.roots);
    let fs = o.host.fs();
    let bound = fs.bound();
    let binding = match (&target, bound) {
        (OwnedFsTarget::Inside { io, .. }, Some(_)) => bind_owned_fs(io),
        _ => None,
    };
    let (OwnedFsTarget::Inside { io, as_written }, Some(bound), Some(binding)) = (&target, bound, &binding) else {
        // Nothing about the target is told before the read is authorized: the path as written is
        // decided first, so a caller refused there hears what any refused read hears.
        if let Err(message) = decide(path).authorize(None).await {
            return refusal(message);
        }
        return match target {
            OwnedFsTarget::Outside => refused("outside", refusals::OUTSIDE_LINKED),
            OwnedFsTarget::Unresolvable => refused("unresolvable", refusals::UNRESOLVABLE),
            OwnedFsTarget::Inside { .. } => refused("not-a-file", refusals::NOT_FILE),
        };
    };
    let read = decide(as_written);
    let authorized = match read.authorize(Some(binding)).await {
        Ok(authorized) => authorized,
        Err(message) => return refusal(message),
    };
    // No read without its authorization recorded first.
    let recorded = record(FsAuthorizationRecord {
        operation_id: random_uuid(),
        turn_id: turn.id.clone(),
        access: FsAccess::Read,
        display: fs_display(path, &o.roots),
        linked: io != path,
        io: FsIoMode::Bound,
        decision: authorized.grant.decision().to_owned(),
        rule: Some(authorized.rule.clone()),
    });
    let record_outcome = match recorded.await {
        Ok(record_outcome) => record_outcome,
        Err(error) => {
            let fields = json!({"path": path, "error": describe_error(&error)});
            let message = "the read's authorization could not be recorded; refusing it";
            o.logger.warn(message, fields);
            return refusal(refusals::UNRECORDED);
        }
    };
    let outcome = async |result| {
        if let Err(error) = record_outcome(result).await {
            let fields = json!({"path": path, "error": describe_error(&error)});
            o.logger.warn("the read's outcome could not be recorded", fields);
        }
    };
    // Recording took time: the policy as it is now, the same live turn, the very file bound.
    let current = (o.policy)().await;
    if !current.is_ok_and(|now| turn.live() && read.still_allowed(&authorized.grant, &now))
        || !still_bound(path, binding)
    {
        outcome(FsOperationOutcome::NotDispatched).await;
        return refusal(refusals::CHANGED);
    }
    // A judged read (#1186) opens only a file with one hard link, checked on the opened descriptor before any byte is
    // read, as on the ACP route; a typed or a person's allow reads as before.
    let options = BoundReadOptions {
        max_bytes: Some(ORRERY_READ_MAX_FILE_BYTES),
        single_link: matches!(authorized.grant, Grant::Judged { .. }),
    };
    let content = match bound.read(binding, options).await {
        Ok(content) => content,
        Err(error) if error.downcast_ref::<OwnedFsNotDispatched>().is_some() => {
            outcome(FsOperationOutcome::NotDispatched).await;
            return refusal(refusals::CHANGED);
        }
        Err(error) => {
            outcome(FsOperationOutcome::Failed).await;
            if error.downcast_ref::<OwnedFsTooLarge>().is_some() {
                return refused("too-large", refusals::TOO_LARGE);
            }
            // Past the policy, so a path the policy refuses never learns whether it exists.
            if is_host_file_missing(&error) {
                return refusal(refusals::MISSING);
            }
            let fields = json!({"path": path, "error": describe_error(&error)});
            o.logger.warn("Orrery's read of a file for Codex failed", fields);
            return refusal(refusals::FAILED);
        }
    };
    // The read happened, and is recorded as it happened.
    outcome(FsOperationOutcome::Completed).await;
    // The contents go to Codex only while the turn and the authorization still hold after every
    // wait since the last check (the read, the outcome's record, this policy read).
    let after = (o.policy)().await;
    if !after.is_ok_and(|now| turn.live() && read.still_allowed(&authorized.grant, &now)) {
        return refused("withheld", refusals::WITHHELD);
    }
    answer(numbered(&content, input.offset, input.limit), true)
}

impl Read<'_> {
    fn note(&self, decision: &str, rule: Option<PermissionRuleRecord>) {
        self.o.note(self.call_id, self.title, format!("fs:{decision}"), rule);
    }

    fn explain(&self, policy: &PermissionPolicy) -> PermissionExplanation {
        let explain = |path| explain_fs_call(policy, path, FsAccess::Read, &self.o.scope);
        let written = explain(self.path);
        if self.resolved == self.path {
            written
        } else {
            stricter_explanation(written, explain(self.resolved))
        }
    }

    fn still_allowed(&self, grant: &Grant, now: &PermissionPolicy) -> bool {
        match grant {
            Grant::Allow => self.explain(now).decision == PermissionDecision::Allow,
            Grant::Judged { call, by, identities } => {
                judged_allow_still_holds(now, call, Some(&self.o.scope), by, identities, None)
            }
            Grant::Person => self.explain(now).decision != PermissionDecision::Deny,
        }
    }

    /// The read decided by the policy and its people, or what Codex is told of its refusal.
    async fn authorize(&self, binding: Option<&OwnedFsBinding>) -> Result<ReadAuthorization, String> {
        let Read { o, turn, .. } = self;
        let refuse = |decision: &str, message: &str, rule: Option<PermissionRuleRecord>| {
            self.note(decision, rule);
            Err(message.to_owned())
        };
        let refuse_denied = |explained: &PermissionExplanation| {
            let rule = Some(permission_rule_record(explained));
            if explained.basis == PermissionBasis::Protected {
                refuse("deny:protected", refusals::PROTECTED, rule)
            } else {
                refuse(explained.decision.as_str(), refusals::DENIED, rule)
            }
        };
        let allow = |rule: PermissionRuleRecord| {
            self.note("allow", Some(rule.clone()));
            Ok(ReadAuthorization {
                grant: Grant::Allow,
                rule,
            })
        };
        let Ok(loaded) = (o.policy)().await else {
            return refuse("failed", refusals::FAILED, None);
        };
        if !turn.live() {
            return refuse("turn-ended", refusals::NO_TURN, None);
        }
        let explained = self.explain(&loaded);
        let rule = permission_rule_record(&explained);
        match explained.decision {
            PermissionDecision::Allow => return allow(rule),
            PermissionDecision::Deny => return refuse_denied(&explained),
            PermissionDecision::Ask => {}
        }
        let some_rule = || Some(rule.clone());
        // The judged lane (#1186): only for an existing file the I/O is bound to, reached with no link, so the file the
        // judge is shown, the file the decision covers and the file read are one. Anything else goes to the person.
        let mut advice: Option<JudgedDecision> = None;
        if let (Some(judge), Some(binding)) = (&o.judge_read, binding.filter(|binding| binding.exists))
            && self.resolved == self.path
        {
            // One canonical call for every check of this read, at decision and at I/O: the file gate's own.
            let canonical = fs_tool_call(self.path, FsAccess::Read, None);
            let call = policy_call_from_acp(&RequestPermissionRequest::new(&o.session_id, canonical, Vec::new()));
            let identities = vec![binding.identity.clone()];
            let judged = judge.decide(&loaded, &call, Some(&o.scope), &turn.signal, Some(&identities));
            let Ok(lane) = judged.await else {
                return refuse("judged:failed", refusals::FAILED, some_rule());
            };
            if !turn.live() {
                return refuse("judged:turn-ended", refusals::NO_TURN, some_rule());
            }
            let by = lane.judged.as_ref().and_then(|judged| {
                Some(JudgedRuleRef {
                    rule_id: judged.rule_id.clone()?,
                    rule_revision: judged.rule_revision.clone()?,
                })
            });
            match (lane.decision, by) {
                (PermissionDecision::Allow, Some(by)) if lane.basis == PermissionBasis::Judged => {
                    let rule = permission_rule_record(&lane);
                    self.note("judged", Some(rule.clone()));
                    let call = Box::new(call);
                    let grant = Grant::Judged { call, by, identities };
                    return Ok(ReadAuthorization { grant, rule });
                }
                // A typed deny or protected path since the first read of the policy refuses it, without asking anyone.
                (PermissionDecision::Deny, _) => return refuse_denied(&lane),
                (PermissionDecision::Allow, _) => return allow(permission_rule_record(&lane)),
                // Why the judge did not allow it goes with the ask.
                (PermissionDecision::Ask, _) => advice = lane.judged,
            }
        }
        let person_note: Rc<RefCell<Option<String>>> = Rc::default();
        let Ok(asked) = resolve_permission(&loaded, &self.ask(advice, person_note.clone())).await else {
            return refuse("ask:failed", refusals::FAILED, some_rule());
        };
        if !turn.live() {
            let decision = format!("{}:turn-ended", asked.decision);
            return refuse(&decision, refusals::NO_TURN, some_rule());
        }
        // Only a person's one-time allow for this very read.
        if asked.decision != "ask:allow_once" {
            let message = match (asked.decision.as_str(), person_note.take()) {
                ("ask:no-answerer", _) => refusals::NO_ANSWERER.to_owned(),
                (decision, Some(note)) if decision.starts_with("ask:reject") => {
                    format!("{} They said: {note}", refusals::DECLINED)
                }
                (decision, None) if decision.starts_with("ask:reject") => refusals::DECLINED.to_owned(),
                _ => refusals::UNANSWERED.to_owned(),
            };
            return refuse(&asked.decision, &message, asked.rule.or_else(some_rule));
        }
        // The wait may have been long: the policy again, and the turn must still be live.
        let Ok(after) = (o.policy)().await else {
            return refuse("ask:allow_once:failed", refusals::FAILED, some_rule());
        };
        let now = self.explain(&after);
        if now.decision == PermissionDecision::Deny {
            let rule = Some(permission_rule_record(&now));
            return refuse("ask:allow_once:denied-since", refusals::CHANGED, rule);
        }
        if !turn.live() {
            return refuse("ask:allow_once:turn-ended", refusals::NO_TURN, some_rule());
        }
        self.note("ask:allow_once", some_rule());
        Ok(ReadAuthorization {
            grant: Grant::Person,
            rule,
        })
    }

    /// The ask a person answers, with what the judge said of the read and where their note goes.
    fn ask(&self, advice: Option<JudgedDecision>, person_note: Rc<RefCell<Option<String>>>) -> PermissionContext {
        let Read { o, turn, .. } = self;
        let id = self
            .call_id
            .map_or_else(|| format!("orrery-fs-{}", random_uuid()), str::to_owned);
        let request = RequestPermissionRequest::new(
            &o.session_id,
            fs_tool_call(self.resolved, FsAccess::Read, Some(&id)),
            // One-time options only: nothing a person answers here is remembered.
            vec![
                PermissionOption::new("accept", "Allow once", PermissionOptionKind::AllowOnce),
                PermissionOption::new("decline", "Decline", PermissionOptionKind::RejectOnce),
            ],
        );
        let invocation = PermissionInvocation {
            session_id: o.session_id.clone(),
            turn_id: turn.id.clone(),
            invocation_id: random_uuid(),
            signal: turn.signal.clone(),
            on_answer_note: None,
            on_note: Some(Rc::new(move |note| {
                let note = trim(note);
                if !note.is_empty() {
                    person_note.replace(Some(note.to_owned()));
                }
            })),
        };
        let mut ctx = PermissionContext::new(request);
        ctx.signal = Some(turn.signal.clone());
        ctx.scope = Some(o.scope.clone());
        ctx.ask = o.ask_permission.clone().map(|ask| -> AskPermission {
            let (turn, failed) = ((*turn).clone(), o.on_ask_failed.clone());
            Rc::new(move |request, _judged| {
                let answer = ask(request, Some(invocation.clone()), advice.clone());
                let (turn, failed) = (turn.clone(), failed.clone());
                Box::pin(async move {
                    let answer = answer.await;
                    // A retired ask has nothing left to fail; a live one fails its turn.
                    if let (Err(error), Some(failed), true) = (&answer, failed, turn.live()) {
                        failed(&turn.id, error);
                    }
                    answer
                })
            })
        });
        ctx
    }
}

struct ReadInput<'a> {
    path: &'a str,
    offset: u64,
    limit: u64,
}

fn read_input(args: &Value) -> Option<ReadInput<'_>> {
    let path = text(args, "file_path").filter(|path| is_absolute(path))?;
    let positive = |name: &str, fallback: u64| match args.get(name) {
        None | Some(Value::Null) => Some(fallback),
        value => u64::try_from(safe_integer(value)?).ok().filter(|n| *n >= 1),
    };
    Some(ReadInput {
        path,
        offset: positive("offset", 1)?,
        limit: positive("limit", ORRERY_READ_DEFAULT_LIMIT)?,
    })
}

/// The lines from `offset`, at most `limit`, numbered cat -n style, within `ORRERY_READ_MAX_CHARS`.
pub fn numbered(content: &str, offset: u64, limit: u64) -> String {
    if content.is_empty() {
        return "<system-reminder>The file exists but is empty.</system-reminder>".to_owned();
    }
    let mut lines: Vec<&str> = content.split('\n').collect();
    let last = lines.len() - 1;
    // `\r\n` ends a line too; what follows the last end is a line only if it holds something.
    for line in &mut lines[..last] {
        *line = line.strip_suffix('\r').unwrap_or(line);
    }
    if last > 0 && lines[last].is_empty() {
        lines.pop();
    }
    let total = lines.len();
    let Some(start) = usize::try_from(offset - 1).ok().filter(|start| *start < total) else {
        return format!(
            "<system-reminder>The file has {total} lines; offset {offset} is past its end.</system-reminder>"
        );
    };
    let end = total.min(start.saturating_add(usize::try_from(limit).unwrap_or(usize::MAX)));
    let mut out = Vec::new();
    let mut size = 0;
    for (i, line) in lines[..end].iter().enumerate().skip(start) {
        let cut = if len(line) > ORRERY_READ_LINE_MAX {
            #[allow(clippy::cast_possible_wrap)] // a small constant
            let kept = slice(line, 0, Some(ORRERY_READ_LINE_MAX as isize));
            format!("{kept}…")
        } else {
            (*line).to_owned()
        };
        let text = format!("{:>6}\t{cut}", i + 1);
        let length = len(&text) + 1;
        if size + length > ORRERY_READ_MAX_CHARS {
            out.push(format!(
                "<system-reminder>Output cut at line {i}; read on with offset {}.</system-reminder>",
                i + 1
            ));
            return out.join("\n");
        }
        out.push(text);
        size += length;
    }
    if end < total {
        out.push(format!(
            "<system-reminder>Showing lines {offset}-{end} of {total}; read on with offset {}.</system-reminder>",
            end + 1
        ));
    }
    out.join("\n")
}

fn within_roots(path: &str, roots: &[String]) -> bool {
    roots.iter().any(|root| {
        let rel = relative(root, path);
        rel.is_empty() || (!rel.starts_with("..") && !is_absolute(&rel))
    })
}
