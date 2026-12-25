//! Feedback-triggered workflows (#1852, experimental flag `feedback-triggers`): what the records'
//! schemas check beyond their fields. The types are generated. Design: docs/feedback-triggers.md.
//!
//! Rules every record here follows:
//! - Decisions bind to provider identity: numeric repository, user, review and comment ids, and
//!   git object ids. A login or a repository name is kept for display and never used to grant or
//!   select anything; the one comparison is fail-closed (a repository name that no longer matches
//!   the fetch remote suspends the binding).
//! - Reviewer prose is never in these records. It lives in protected storage, named by
//!   `payloadRef`; a record carries ids, digests, counts and reason codes.
//! - Records are strict: an unknown field is refused, not carried along.
//!
//! A `refine_*` function is one schema's `refine` or `superRefine`, over the value its fields were
//! already checked on.

use std::collections::HashSet;

use orrery_js::{date, number};
use serde_json::Value;

use orrery_schema::{RefineCtx, fields, path};

use crate::generated::{FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS, FEEDBACK_TOOLCHAIN_WHOLE_ROOTS};

/// "a held lane", "an idle lane": the article for a state word in a message.
fn a(word: &str) -> String {
    let article = if word.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    };
    format!("{article} {word}")
}

fn text<'a>(record: &'a Value, field: &str) -> &'a str {
    record.get(field).and_then(Value::as_str).unwrap_or_default()
}

fn has(record: &Value, field: &str) -> bool {
    record.get(field).is_some()
}

fn list<'a>(record: &'a Value, field: &str) -> &'a [Value] {
    record.get(field).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn distinct(values: &[Value]) -> bool {
    let mut seen = HashSet::new();
    values.iter().all(|value| seen.insert(value.to_string()))
}

/// `FeedbackBranchRefSchema`: what git itself forbids in a ref name, beyond the characters the
/// pattern refuses.
pub const NOT_A_VALID_REF_NAME: &str = "not a valid ref name";
pub fn refine_feedback_branch_ref(value: &Value) -> bool {
    let name = value.as_str().unwrap_or_default();
    !["..", "@{", "//", "/.", ".lock/"]
        .iter()
        .any(|part| name.contains(part))
        && !["/", ".lock", "."].iter().any(|end| name.ends_with(end))
}

/// A calendar day, `YYYY-MM-DD`, that exists (no `2026-02-30`).
pub fn refine_calendar_day(value: &Value) -> bool {
    let day = value.as_str().unwrap_or_default();
    // A day past its month's end is the next month's to a JavaScript date, so it reads back as another.
    date::parse(&format!("{day}T00:00:00Z")).is_some_and(|time| date::to_iso_string(time).get(..10) == Some(day))
}

/// `FeedbackArgvSchema`, on each argument.
pub fn refine_feedback_argument(value: &Value) -> bool {
    !value.as_str().unwrap_or_default().contains('\0')
}

/// `FeedbackArgvSchema`.
pub fn refine_feedback_argv(value: &Value) -> bool {
    value.get(0).is_none_or(|command| command != "")
}

/// `FeedbackEventSchema`.
pub fn refine_feedback_event(event: &Value, ctx: &mut RefineCtx) {
    let (kind, state) = (text(event, "kind"), text(event, "state"));
    if kind == "review" && !has(event, "reviewState") {
        ctx.add_issue_message_first("a review needs its state", path!["reviewState"]);
    }
    if kind != "review" && has(event, "reviewState") {
        ctx.add_issue_message_first("only a review has a state", path!["reviewState"]);
    }
    if kind == "review_comment" && !has(event, "reviewId") {
        ctx.add_issue_message_first("an inline comment names its review", path!["reviewId"]);
    }
    if kind != "review_comment" && has(event, "reviewId") {
        ctx.add_issue_message_first("only an inline comment names a review", path!["reviewId"]);
    }
    if state == "accepted" && !has(event, "payloadRef") {
        ctx.add_issue_message_first("an accepted event needs its payload", path!["payloadRef"]);
    }
    let needs_reason = matches!(state, "suppressed" | "superseded" | "tombstoned");
    if needs_reason && !has(event, "reason") {
        ctx.add_issue_message_first(format!("{} event says why", a(state)), path!["reason"]);
    }
    if !needs_reason && has(event, "reason") {
        ctx.add_issue_message_first(format!("{} event carries no reason", a(state)), path!["reason"]);
    }
}

/// `FeedbackBatchSchema`: by provider identity and by observation, neither may appear twice.
pub fn refine_feedback_batch(batch: &Value, ctx: &mut RefineCtx) {
    let mut seen = HashSet::new();
    for (index, event) in list(batch, "events").iter().enumerate() {
        let native_id = number::to_string(fields::number(event, "nativeId"));
        for key in [
            format!("{}:{native_id}", text(event, "kind")),
            format!("event:{}", text(event, "eventId")),
        ] {
            if seen.contains(&key) {
                ctx.add_issue_message_first(format!("{key} is in the batch twice"), path!["events", index]);
            }
            seen.insert(key);
        }
    }
}

/// States that hold a batch. `uncertain` too: an unknown outcome keeps its batch until it is reconciled.
const LANE_STATES_WITH_BATCH: [&str; 5] = ["sealed", "dispatched", "running", "publishing", "uncertain"];

/// `FeedbackLaneSchema`.
pub fn refine_feedback_lane(lane: &Value, ctx: &mut RefineCtx) {
    let state = text(lane, "state");
    if LANE_STATES_WITH_BATCH.contains(&state) && !has(lane, "activeBatchId") {
        ctx.add_issue_message_first(format!("{} lane names its batch", a(state)), path!["activeBatchId"]);
    }
    if matches!(state, "idle" | "accumulating") && has(lane, "activeBatchId") {
        ctx.add_issue_message_first(format!("{} lane has no active batch", a(state)), path!["activeBatchId"]);
    }
    let needs_reason = matches!(state, "held" | "uncertain");
    let may_have_reason = needs_reason || state == "publishing";
    if needs_reason && !has(lane, "reason") {
        ctx.add_issue_message_first(format!("{} lane says why", a(state)), path!["reason"]);
    }
    if !may_have_reason && has(lane, "reason") {
        ctx.add_issue_message_first(format!("{} lane carries no reason", a(state)), path!["reason"]);
    }
    let events = list(lane, "pending");
    if state == "accumulating" && events.is_empty() {
        ctx.add_issue_message_first("nothing is pending", path!["pending"]);
    }
    if state == "idle" && !events.is_empty() {
        ctx.add_issue_message_first("an idle lane has nothing pending", path!["pending"]);
    }
    // All or none: with events pending both times are set, with none neither is.
    let pending = !events.is_empty();
    for field in ["pendingFirstAt", "pendingLastAt"] {
        if has(lane, field) != pending {
            let message = if pending {
                "pending events have their times"
            } else {
                "nothing pending has no times"
            };
            ctx.add_issue_message_first(message, path![field]);
        }
    }
    let time = |field| date::parse(text(lane, field));
    if let (Some(first), Some(last)) = (time("pendingFirstAt"), time("pendingLastAt"))
        && last < first
    {
        ctx.add_issue_message_first("the last pending event is not before the first", path!["pendingLastAt"]);
    }
    if !distinct(events) {
        ctx.add_issue_message_first("an event is pending twice", path!["pending"]);
    }
}

/// `FeedbackBindingSchema`.
pub fn refine_feedback_binding(binding: &Value, ctx: &mut RefineCtx) {
    let state = text(binding, "state");
    let reviewers = list(binding, "reviewers");
    let ids: Vec<Value> = reviewers.iter().filter_map(|r| r.get("id").cloned()).collect();
    if !distinct(&ids) {
        ctx.add_issue_message_first("a reviewer is enrolled twice", path!["reviewers"]);
    }
    if state == "enabled" && !has(binding, "baseline") {
        ctx.add_issue_message_first("an enabled binding needs a complete baseline", path!["baseline"]);
    }
    if binding.get("sourceSecret") == binding.get("publishSecret") {
        ctx.add_issue_message_first(
            "reading and publishing use two different secrets",
            path!["publishSecret"],
        );
    }
    if state == "suspended" && !has(binding, "reason") {
        ctx.add_issue_message_first("a suspended binding says why", path!["reason"]);
    }
    if state != "suspended" && has(binding, "reason") {
        ctx.add_issue_message_first(format!("{} binding carries no reason", a(state)), path!["reason"]);
    }
}

/// `FeedbackDispatchIntentSchema`: the launch vars name the very batch and pull request the intent
/// is for, never another.
pub fn refine_feedback_dispatch_intent(intent: &Value, ctx: &mut RefineCtx) {
    let vars = |field: &str| intent.pointer(&format!("/command/vars/{field}"));
    let lane = |field: &str| intent.pointer(&format!("/lane/{field}"));
    if vars("batchId") != intent.get("batchId") {
        let path = path!["command", "vars", "batchId"];
        ctx.add_issue_message_first("the launch vars name the intent's batch", path);
    }
    if vars("repositoryId") != lane("repositoryId") {
        let path = path!["command", "vars", "repositoryId"];
        ctx.add_issue_message_first("the launch vars name the lane's repository", path);
    }
    if vars("prNumber") != lane("prNumber") {
        let path = path!["command", "vars", "prNumber"];
        ctx.add_issue_message_first("the launch vars name the lane's pull request", path);
    }
}

/// `FeedbackEffectIntentSchema`.
pub fn refine_feedback_effect_intent(intent: &Value, ctx: &mut RefineCtx) {
    if text(intent, "kind") == "push" && intent.get("candidate") == intent.get("expectedHead") {
        ctx.add_issue_message_first("a push moves the ref", path!["candidate"]);
    }
}

/// `FeedbackEffectOutcomeSchema`.
pub fn refine_feedback_effect_outcome(outcome: &Value, ctx: &mut RefineCtx) {
    let (kind, settled) = (text(outcome, "kind"), text(outcome, "outcome"));
    if settled == "success" && has(outcome, "reason") {
        ctx.add_issue_message_first("a success carries no reason", path!["reason"]);
    }
    if settled != "success" && !has(outcome, "reason") {
        ctx.add_issue_message_first(format!("{} effect says why", a(settled)), path!["reason"]);
    }
    if settled == "success" && kind == "push" && !has(outcome, "remoteHead") {
        ctx.add_issue_message_first("a pushed effect records the remote head", path!["remoteHead"]);
    }
    if settled == "success" && kind == "comment" && !has(outcome, "commentId") {
        ctx.add_issue_message_first("a posted comment records its id", path!["commentId"]);
    }
}

/// `path` is `root` or a directory above it.
fn is_above(path: &str, root: &str) -> bool {
    path == "/" || root == path || root.strip_prefix(path).is_some_and(|rest| rest.starts_with('/'))
}

fn is_inside(path: &str, root: &str) -> bool {
    path.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'))
}

/// Why `path` may not be named as a verify toolchain directory, from its spelling alone, or `None`:
/// an absolute, normal path (no `.`, `..`, empty segment or trailing `/`) that is not, holds or is
/// inside a private root, and is not and does not hold a whole root. Only part of the check: the
/// daemon checks each directory again where it runs (a real directory, no link on the way, not its
/// own home or temporary directory) before it offers sealed verify.
pub fn feedback_toolchain_path_issue(path: &str) -> Option<String> {
    let normal = |rest: &str| rest.split('/').all(|segment| !matches!(segment, "" | "." | ".."));
    if !path.strip_prefix('/').is_some_and(normal) {
        return Some(format!("{path} is not an absolute, normal path"));
    }
    if FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS
        .iter()
        .any(|root| is_above(path, root) || is_inside(path, root))
    {
        return Some(format!(
            "{path} is, holds or is inside a directory a verify command may not read"
        ));
    }
    if FEEDBACK_TOOLCHAIN_WHOLE_ROOTS.iter().any(|root| is_above(path, root)) {
        let roots = FEEDBACK_TOOLCHAIN_WHOLE_ROOTS.join(", ");
        return Some(format!("{path} is, or holds, {roots} whole"));
    }
    None
}

/// Why `path` may not be named as a verify scratch directory, from its spelling alone, or `None`:
/// relative to the work directory, normal (no `.`, `..`, empty segment, leading or trailing `/`), of
/// letters, digits and `_ @ + . -`, and with no `.git` segment. The verify step checks each again on
/// the work directory it runs in (`prepare_feedback_scratch` in `orrery-triggers`).
pub fn feedback_scratch_path_issue(path: &str) -> Option<String> {
    let plain = |segment: &str| {
        let known = |c: char| c.is_ascii_alphanumeric() || "_@+.-".contains(c);
        !matches!(segment, "" | "." | "..") && segment.chars().all(known)
    };
    if !path.split('/').all(plain) {
        return Some(format!("{path} is not a normal path relative to the work directory"));
    }
    if path.split('/').any(|segment| segment.eq_ignore_ascii_case(".git")) {
        return Some(format!("{path} names .git"));
    }
    None
}

/// `FeedbackTriggersConfigSchema.verifyIsolation.toolchain`, on each directory.
pub fn refine_feedback_toolchain_path(path: &Value, ctx: &mut RefineCtx) {
    if let Some(issue) = feedback_toolchain_path_issue(path.as_str().unwrap_or_default()) {
        ctx.add_message(issue);
    }
}

/// `FeedbackTriggersConfigSchema.verifyIsolation.toolchain`.
pub fn refine_feedback_toolchain(dirs: &Value) -> bool {
    dirs.as_array().is_none_or(|dirs| distinct(dirs))
}

/// `FeedbackTriggersConfigSchema.verifyIsolation.scratch`, on each directory.
pub fn refine_feedback_scratch_path(path: &Value, ctx: &mut RefineCtx) {
    if let Some(issue) = feedback_scratch_path_issue(path.as_str().unwrap_or_default()) {
        ctx.add_message(issue);
    }
}

/// `FeedbackTriggersConfigSchema.verifyIsolation.scratch`: none twice, or inside another.
pub fn refine_feedback_scratch(dirs: &Value) -> bool {
    let dirs = dirs.as_array().map(Vec::as_slice).unwrap_or_default();
    let dirs: Vec<&str> = dirs.iter().filter_map(Value::as_str).collect();
    let apart = |i: usize, dir: &str| {
        dirs.iter()
            .enumerate()
            .all(|(j, other)| i == j || !is_above(dir, other))
    };
    dirs.iter().enumerate().all(|(i, dir)| apart(i, dir))
}

#[cfg(test)]
mod tests;
