//! Resolving a revision's bindings (#1968): the one place a binding turns into rows.
//!
//! `resolve_ui_bindings` is given a spec that was stored and validated, never a source or params a
//! caller sent, and a way to call daemon methods as the viewer. For each binding it validates the
//! params against the source's strict schema again, asks the guard whether the viewer may call the
//! source's method at all, runs the source's resolver, and bounds what comes back.
//!
//! Each binding answers on its own:
//! - `ok`, with the shapes its source declares, `asOf` and `refreshOn`.
//! - `forbidden`: the viewer lacks the permission the source's method needs. Decided by the guard's
//!   own answer before the call, and by the guard again if the call is refused.
//! - `not-found`: a run, plan or workflow the binding names that the viewer cannot see. The guard
//!   answers that exactly as it answers an id that names nothing, so this does too.
//! - `unavailable`: a source or params this daemon does not know, a read that failed, or an answer
//!   that does not fit the bounds even with no rows.
//!
//! A credential that stopped being valid is not a binding's state: it ends the whole call.
//!
//! Bounds: 100 rows and 64 KiB a binding, 256 KiB a result (`UI_LIMITS`, `UI_DATA_LIMITS`). Rows
//! past a byte bound are left out from the end and the answer says `truncated`.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::{IndexMap, IndexSet};
use orrery_auth::errors::code_of;
use orrery_base::{ErrorCode, Json, OrreryError, Promise, Result, json};
use orrery_js::json::stringify;
use orrery_js::string::byte_len;
use orrery_protocol::agent_ui_catalog::{UiDataShape, UiDataSourceDefinition};
use orrery_protocol::agent_ui_limits::{UI_DATA_LIMITS, UI_LIMITS};
use orrery_protocol::{
    UiBinding, UiBindingResult, UiBindingResultForbidden, UiBindingResultNotFound, UiBindingResultOk,
    UiBindingResultUnavailable, UiRow, ui_data_source, ui_params_fit,
};
use serde::Serialize;

use super::resolvers::ui_data_resolver;
use super::types::{UiDataEnv, UiDataInvoke, UiDataRequest};

/// The not-founds the guard and the read models give for an object the viewer cannot see.
const NOT_FOUND: &[&str] = &["RUN_NOT_FOUND", "PLAN_NOT_FOUND", "WORKFLOW_NOT_FOUND"];
/// A credential that is missing, revoked or expired: the call's failure, never a binding's state.
const CALL_ENDS: &[&str] = &["AUTH_REQUIRED", "AUTH_INVALID"];
/// Kept back from a result's byte bound for its envelope (`viewId`, `revision`, `asOf`, braces).
const ENVELOPE_BYTES: i64 = 512;

pub struct UiBindingsQuery<'a> {
    /// The `data` of a stored, validated spec: binding id to its query.
    pub data: &'a IndexMap<String, UiBinding>,
    /// Which bindings to answer; all of them when absent. Each must be one the spec declares.
    pub bindings: Option<&'a [String]>,
    /// Call a daemon method through the guarded table, as the viewer.
    pub invoke: UiDataInvoke,
    /// Whether the viewer may call `method` at all, as the guard decides it. A failure ends the call.
    pub permitted: &'a dyn Fn(&str) -> Result<bool>,
    /// The daemon's clock in milliseconds, read once: every window in this query is resolved against
    /// one instant.
    pub now: i64,
    /// Run after each binding's read, before its answer is kept: the caller's authority, checked
    /// again. It fails to end the call, and nothing read so far is answered.
    pub recheck: Option<&'a dyn Fn() -> Result<()>>,
    /// Told the source of a read that failed for a reason the viewer is not shown.
    pub report: Option<&'a dyn Fn(&str, &OrreryError)>,
}

fn json_bytes(value: &(impl Serialize + ?Sized)) -> i64 {
    byte_len(&stringify(value)) as i64
}

/// One read per method and params within a query: two bindings over one list share its answer.
fn sharing(invoke: UiDataInvoke) -> UiDataInvoke {
    let calls = RefCell::new(IndexMap::<String, Promise<Result<Json>>>::new());
    Rc::new(move |method, params| {
        let key = format!("{method}\0{}", stringify(&params));
        let made = calls.borrow().get(&key).cloned();
        let call = made.unwrap_or_else(|| {
            let call = Promise::start(invoke(method, params));
            calls.borrow_mut().insert(key, call.clone());
            call
        });
        Box::pin(call)
    })
}

/// The items of a shape that rows are left out of, and where it says that some were.
type Shortened = fn(&mut UiBindingResultOk) -> Option<(&mut Vec<UiRow>, &mut bool)>;

/// In the order they are cut.
const SHORTENED: [Shortened; 2] = [
    |answer| {
        let rows = answer.rows.as_mut()?;
        Some((&mut rows.items, &mut rows.truncated))
    },
    |answer| {
        let groups = answer.groups.as_mut()?;
        Some((&mut groups.items, &mut groups.truncated))
    },
];

/// `answer` within `budget` bytes: rows are left out from the end until it fits, then groups, and
/// what was left out is said (`truncated`). `None` when it does not fit even empty.
fn bounded(mut answer: UiBindingResultOk, budget: i64) -> Option<UiBindingResultOk> {
    if json_bytes(&answer) <= budget {
        return Some(answer);
    }
    for shape in SHORTENED {
        let Some((_, truncated)) = shape(&mut answer) else {
            continue;
        };
        *truncated = true;
        // Halve until it fits: a few measurements, never one per row.
        while json_bytes(&answer) > budget {
            match shape(&mut answer) {
                Some((items, _)) if !items.is_empty() => items.truncate(items.len() / 2),
                _ => break,
            }
        }
        if json_bytes(&answer) <= budget {
            return Some(answer);
        }
    }
    None
}

fn unavailable() -> UiBindingResult {
    UiBindingResultUnavailable {}.into()
}

fn forbidden(definition: &UiDataSourceDefinition) -> UiBindingResult {
    let permission = Some(definition.permission.to_owned());
    UiBindingResultForbidden { permission }.into()
}

async fn resolve_one(binding: &UiBinding, env: &UiDataEnv, query: &UiBindingsQuery<'_>) -> Result<UiBindingResult> {
    // A source from a newer catalog: an older daemon says it has none, and guesses nothing.
    let (Some(definition), Some(resolver)) = (ui_data_source(&binding.source), ui_data_resolver(&binding.source))
    else {
        return Ok(unavailable());
    };
    if !ui_params_fit(definition, binding.params.as_ref()) {
        return Ok(unavailable());
    }
    for method in resolver.methods() {
        if !(query.permitted)(method)? {
            return Ok(forbidden(definition));
        }
    }
    let rows = definition.shape(UiDataShape::Rows);
    let max = rows.and_then(|rows| rows.max).unwrap_or(UI_LIMITS.rows);
    let asked = binding.limit.or(rows.and_then(|rows| rows.default));
    let limit = asked
        .unwrap_or(UI_LIMITS.rows_default)
        .max(1)
        .min(max)
        .min(UI_LIMITS.rows);
    let request = UiDataRequest {
        params: binding.params.clone().unwrap_or_default(),
        limit,
    };
    let answer = match resolver.resolve(request, env).await {
        Ok(answer) => answer,
        Err(error) => {
            let code = code_of(&error);
            if CALL_ENDS.contains(&code.as_str()) {
                return Err(error);
            }
            if code == "AUTH_FORBIDDEN" {
                return Ok(forbidden(definition));
            }
            if NOT_FOUND.contains(&code.as_str()) {
                return Ok(UiBindingResultNotFound {}.into());
            }
            if let Some(report) = query.report {
                report(&binding.source, &error);
            }
            return Ok(unavailable());
        }
    };
    let answered = UiBindingResultOk {
        rows: answer.rows,
        record: answer.record,
        groups: answer.groups,
        as_of: answer.as_of,
        refresh_on: definition.refresh_on.iter().map(|&name| name.to_owned()).collect(),
    };
    Ok(answered.into())
}

/// Answer the bindings of one stored revision, each on its own, within the result's bounds. A
/// binding the revision does not declare is refused with `UI_VIEW_INVALID`, reason
/// `binding-missing`, before anything is read.
pub async fn resolve_ui_bindings(query: UiBindingsQuery<'_>) -> Result<IndexMap<String, UiBindingResult>> {
    let ids: IndexSet<&String> = match query.bindings {
        Some(asked) => asked.iter().collect(),
        None => query.data.keys().collect(),
    };
    let mut bindings = Vec::with_capacity(ids.len());
    for id in ids {
        let Some(binding) = query.data.get(id) else {
            let message = format!("this revision declares no binding \"{id}\"");
            let details = json!({ "reason": "binding-missing", "binding": id });
            return Err(OrreryError::new(ErrorCode::UiViewInvalid, message).with_details(details));
        };
        bindings.push((id, binding));
    }
    let env = UiDataEnv {
        invoke: sharing(query.invoke.clone()),
        now: query.now,
    };
    let mut results = IndexMap::new();
    let mut remaining = UI_DATA_LIMITS.result_bytes - ENVELOPE_BYTES;
    for (id, binding) in bindings {
        let mut result = resolve_one(binding, &env, &query).await?;
        if let Some(recheck) = query.recheck {
            recheck()?;
        }
        if let UiBindingResult::Ok(answer) = result {
            let budget = UI_DATA_LIMITS.binding_bytes.min(remaining);
            result = bounded(answer, budget).map_or_else(unavailable, UiBindingResult::Ok);
        }
        remaining -= json_bytes(&result) + json_bytes(id) + 2;
        results.insert(id.clone(), result);
    }
    Ok(results)
}
