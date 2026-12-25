//! `read_file`: the checks a read passes, in order.

use std::rc::Rc;

use orrery_base::node_path::{is_absolute, relative};
use orrery_base::{AbortSignal, Logger, OrreryError, Promise, describe_error, json};
use orrery_codex::codex_app_server_orrery_tools::{
    ORRERY_READ_DEFAULT_LIMIT, ORRERY_READ_LINE_MAX, ORRERY_READ_MAX_FILE_BYTES, ORRERY_READ_TOOL, numbered,
    read_refusals as refusals,
};
use orrery_contracts::agents::{
    AgentHost, BoundReadOptions, FsAccess, FsAuthorizationRecord, FsIoMode, FsOperationOutcome, OwnedFsNotDispatched,
    OwnedFsTarget, OwnedFsTooLarge, PermissionInfo, ProtectedPaths, RecordFsOperation, fs_display,
    is_host_file_missing,
};
use orrery_guards::owned_fs_gate::resolve_owned_fs_target;
use orrery_guards::owned_fs_io::{bind_owned_fs, still_bound};
use orrery_guards::permissions::{PathAccess, protected_path_for};
use orrery_js::string::trim_end;
use orrery_sys::crypto::random_uuid;
use serde_json::Value;

use super::{answer, tool};
use crate::js::{number_of, text_of};
use crate::permission_bridge::ClaudeSdkPermissionBridge;
use crate::tool_only::tool_failure;

const NOT_ADMITTED: &str = "Orrery did not read the file: the session was not admitted.";

pub struct OrreryReadOptions {
    /// Decides the read by Orrery's policy and people, in its live turn (`authorize_read`).
    pub bridge: Rc<ClaudeSdkPermissionBridge>,
    /// The session's directories: its working directory first, then `additionalDirectories`.
    pub roots: Vec<String>,
    pub protected_paths: Option<ProtectedPaths>,
    /// Orrery's own machine, which reads bound to a file's identity (`bound`).
    pub host: Rc<dyn AgentHost>,
    /// Resolves true once the session is open, false if it never is: nothing is read before.
    pub admitted: Promise<bool>,
    /// The engine's durable record of Orrery's own file executor (#703). Required: no read starts
    /// without its authorization recorded first, so a session without a recorder reads nothing.
    pub record_fs_operation: Option<RecordFsOperation>,
    /// A refusal before the policy was read, for the run log (`fs:` decisions, as on the ACP route).
    pub on_refused: Option<Rc<dyn Fn(PermissionInfo)>>,
    pub logger: Rc<dyn Logger>,
}

pub(super) fn tool_spec() -> Value {
    let description = format!(
        "Reads a text file from the local filesystem. Orrery performs the read itself, after checking its permission \
         policy, and may ask a person first. file_path must be an absolute path inside the session's directories. By \
         default it reads up to {ORRERY_READ_DEFAULT_LIMIT} lines from the start of the file; offset (1-based line \
         number) and limit read part of a longer file. Lines longer than {ORRERY_READ_LINE_MAX} characters are cut. \
         The result numbers each line, cat -n style, starting at 1; the numbers are not part of the file."
    );
    let schema = json!({
        "type": "object",
        "properties": {
            "file_path": { "type": "string", "description": "The absolute path to the file to read" },
            "offset": {
                "type": "integer",
                "minimum": 1,
                "description":
                    "The line number to start reading from. Only provide if the file is too large to read at once",
            },
            "limit": {
                "type": "integer",
                "minimum": 1,
                "description": "The number of lines to read. Only provide if the file is too large to read at once",
            },
        },
        "required": ["file_path"],
        "additionalProperties": false,
    });
    tool(ORRERY_READ_TOOL, &description, schema)
}

impl OrreryReadOptions {
    pub(super) async fn read(&self, args: Option<&Value>, tool_use_id: Option<&str>, signal: &AbortSignal) -> Value {
        let input = args.and_then(read_input);
        let title = format!("Read {}", input.as_ref().map_or("", |input| input.path));
        let refused = |decision: &str, text: &str| {
            if let Some(heard) = &self.on_refused {
                heard(PermissionInfo {
                    tool_call_id: tool_use_id.filter(|id| !id.is_empty()).map(str::to_owned),
                    title: trim_end(&title).to_owned(),
                    decision: format!("fs:{decision}"),
                    ..PermissionInfo::default()
                });
            }
            tool_failure(text)
        };
        if !self.admitted.clone().await {
            return refused("not-admitted", NOT_ADMITTED);
        }
        if self.bridge.live_turn().is_none() || signal.aborted() {
            return refused("no-turn", refusals::NO_TURN);
        }
        let Some(input) = input else {
            return refused("bad-input", refusals::BAD_INPUT);
        };
        let path = input.path;
        if !within_roots(path, &self.roots) {
            return refused("outside", refusals::OUTSIDE);
        }
        if protected_path_for(path, PathAccess::Read, self.protected_paths.as_ref(), None).is_some() {
            let message = "Claude's read refused: the path is Orrery's own";
            self.logger.warn(message, json!({ "path": path }));
            return refused("deny:protected", refusals::PROTECTED);
        }
        // Where it really lands, links followed, and the file there by identity (#703).
        let target = resolve_owned_fs_target(path, &self.roots);
        let fs = self.host.fs();
        let bound = fs.bound();
        let binding = match (&target, bound) {
            (OwnedFsTarget::Inside { io, .. }, Some(_)) => bind_owned_fs(io),
            _ => None,
        };
        let (OwnedFsTarget::Inside { io, as_written }, Some(bound), Some(binding)) = (&target, bound, &binding) else {
            // Nothing about the target is told before the read is authorized (#1623 review): the path as
            // written is decided first, so a caller refused there hears what any refused read hears,
            // whatever lies behind the path. Only an authorized caller learns why nothing was read.
            let decided = self.bridge.authorize_read(path, path, tool_use_id, signal, None);
            if let Err(message) = decided.await {
                return tool_failure(&message);
            }
            return match target {
                OwnedFsTarget::Outside => refused("outside", refusals::OUTSIDE_LINKED),
                OwnedFsTarget::Unresolvable => refused("unresolvable", refusals::UNRESOLVABLE),
                OwnedFsTarget::Inside { .. } => refused("not-a-file", refusals::NOT_FILE),
            };
        };
        // The policy and its people: the bridge records each decision it reaches.
        let decided = self
            .bridge
            .authorize_read(path, as_written, tool_use_id, signal, Some(binding));
        let authorized = match decided.await {
            Ok(authorized) => authorized,
            Err(message) => return tool_failure(&message),
        };
        // No recorder, no read: every read Orrery performs is recorded before its I/O.
        let Some(record) = &self.record_fs_operation else {
            return refused("unrecorded", refusals::UNRECORDED);
        };
        let failed = |message: &str, error: &OrreryError| {
            let fields = json!({ "path": path, "error": describe_error(error) });
            self.logger.warn(message, fields);
        };
        let recorded = record(FsAuthorizationRecord {
            operation_id: random_uuid(),
            turn_id: authorized.turn_id.clone(),
            access: FsAccess::Read,
            display: fs_display(path, &self.roots),
            linked: io != path,
            io: FsIoMode::Bound,
            decision: authorized.decision().to_owned(),
            rule: Some(authorized.rule.clone()),
        });
        let record_outcome = match recorded.await {
            Ok(record_outcome) => record_outcome,
            Err(error) => {
                failed("the read's authorization could not be recorded; refusing it", &error);
                return tool_failure(refusals::UNRECORDED);
            }
        };
        let outcome = async |result| {
            if let Err(error) = record_outcome(result).await {
                failed("the read's outcome could not be recorded", &error);
            }
        };
        let still_allowed = async || {
            let now = self.bridge.current_policy().await;
            now.is_ok_and(|now| !signal.aborted() && authorized.live() && authorized.still_allowed(&now))
        };
        // Recording took time: the policy as it is now, the same live turn, the very file bound.
        if !still_allowed().await || !still_bound(path, binding) {
            outcome(FsOperationOutcome::NotDispatched).await;
            return tool_failure(refusals::CHANGED);
        }
        let options = BoundReadOptions {
            max_bytes: Some(ORRERY_READ_MAX_FILE_BYTES),
            single_link: authorized.single_link(),
        };
        let content = match bound.read(binding, options).await {
            Ok(content) => content,
            Err(error) if error.downcast_ref::<OwnedFsNotDispatched>().is_some() => {
                outcome(FsOperationOutcome::NotDispatched).await;
                return tool_failure(refusals::CHANGED);
            }
            Err(error) => {
                outcome(FsOperationOutcome::Failed).await;
                if error.downcast_ref::<OwnedFsTooLarge>().is_some() {
                    return refused("too-large", refusals::TOO_LARGE);
                }
                // Past the policy, so a path the policy refuses never learns whether it exists.
                if is_host_file_missing(&error) {
                    return tool_failure(refusals::MISSING);
                }
                failed("Orrery's read of a file failed", &error);
                return tool_failure(refusals::FAILED);
            }
        };
        // The read happened, and is recorded as it happened.
        outcome(FsOperationOutcome::Completed).await;
        // The contents go to Claude only while the turn and the authorization still hold after every wait
        // since the last check (the read, the outcome's record, this policy read) (#1623 review).
        if !still_allowed().await {
            return refused("withheld", refusals::WITHHELD);
        }
        answer(numbered(&content, input.offset, input.limit))
    }
}

struct ReadInput<'a> {
    path: &'a str,
    offset: u64,
    limit: u64,
}

fn read_input(args: &Value) -> Option<ReadInput<'_>> {
    let path = text_of(args.get("file_path")).filter(|path| is_absolute(path))?;
    let positive = |name: &str, fallback: u64| match args.get(name) {
        None | Some(Value::Null) => Some(fallback),
        value => number_of(value).and_then(positive_integer),
    };
    Some(ReadInput {
        path,
        offset: positive("offset", 1)?,
        limit: positive("limit", ORRERY_READ_DEFAULT_LIMIT)?,
    })
}

/// `Number.isSafeInteger(n) && n >= 1`.
fn positive_integer(n: f64) -> Option<u64> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // checked to fit
    ((1.0..=9_007_199_254_740_991.0).contains(&n) && n.fract() == 0.0).then_some(n as u64)
}

fn within_roots(path: &str, roots: &[String]) -> bool {
    roots.iter().any(|root| {
        let rel = relative(root, path);
        rel.is_empty() || (!rel.starts_with("..") && !is_absolute(&rel))
    })
}
