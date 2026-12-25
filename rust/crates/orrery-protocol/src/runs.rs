//! The order of `runs.list` and its cursor, from packages/protocol/src/runs.ts.

use std::cmp::Ordering;

use orrery_js::json::Value;
use orrery_js::string::locale_compare;

/// Where a row sits in `runs.list`'s order: creation time, then id, both descending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunsListPlace<'a> {
    pub created_at: &'a str,
    pub id: &'a str,
}

/// The cursor is the place as text; a client treats it as opaque and only hands it back.
pub fn runs_list_cursor(row: RunsListPlace<'_>) -> String {
    format!("{}|{}", row.created_at, row.id)
}

/// The place a cursor names, or `None` for text no daemon handed out.
pub fn parse_runs_list_cursor(cursor: &str) -> Option<RunsListPlace<'_>> {
    let (created_at, id) = cursor.split_once('|')?;
    if created_at.is_empty() || id.is_empty() {
        return None;
    }
    orrery_js::date::parse(created_at)?;
    Some(RunsListPlace { created_at, id })
}

/// `runs.list`'s order as a comparator: `Less` when `a` comes first (is newer).
pub fn compare_runs_list_order(a: RunsListPlace<'_>, b: RunsListPlace<'_>) -> Ordering {
    locale_compare(b.created_at, a.created_at).then_with(|| locale_compare(b.id, a.id))
}

/// Whether `row` comes strictly after the place `cursor` names, in `runs.list`'s order.
pub fn is_after_runs_list_cursor(row: RunsListPlace<'_>, cursor: &str) -> bool {
    parse_runs_list_cursor(cursor).is_some_and(|at| compare_runs_list_order(at, row).is_lt())
}

/// `RunsListParamsSchema.cursor`: "not a runs.list cursor".
pub fn refine_runs_list_cursor(cursor: &Value) -> bool {
    cursor.as_str().and_then(parse_runs_list_cursor).is_some()
}

/// `RunsEventsParamsSchema`: one direction at a time.
pub fn refine_runs_events_params(params: &Value) -> bool {
    params.get("after").is_none() || params.get("before").is_none()
}
