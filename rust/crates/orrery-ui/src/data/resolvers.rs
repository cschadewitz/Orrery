//! The resolvers (#1968): one per data source in the catalog (`UI_DATA_SOURCES`), each turning a
//! binding's validated params into a call to the source's own daemon method and projecting what
//! comes back through the source's field allowlist.
//!
//! Rules every resolver holds:
//! - It reaches data only through `env.invoke`, which is the guarded method table called as the
//!   viewer. No resolver reads a store or a read model.
//! - It sends only what the binding's strict params allow: enumerations, ids, booleans, and a
//!   relative window resolved here against the daemon's clock. Nothing free-form.
//! - An aggregate counts what the viewer's own calls answer: the `total` of the viewer's
//!   `runs.list`, or the viewer's own rows. Never a store-wide number.
//! - A count is whole or says so: a group count that stopped at the scan bound is `truncated`.
//!
//! Spec 1.1 (#1976) added four: `runs.countByTime`, `plan.dependencies`, `workflow.nodes` and
//! `workflow.edges`. They hold the same rules. A count over time answers only buckets it counted
//! in full: where the scan bound stopped it, the buckets it could not finish are left out and the
//! answer says `truncated`.

use std::cmp::Reverse;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Json, JsonObject, OrreryError, Result};
use orrery_js::{date, number, string};
use orrery_protocol::agent_ui_catalog::{UiDataShape, UiFieldType, UiShapeDefinition};
use orrery_protocol::agent_ui_limits::{UiTimeWindow, UiWindow};
use orrery_protocol::{
    AGENTS_LIST_METHOD, CLAIMS_LIST_METHOD, DEPENDENCIES_LIST_METHOD, DISPLAY_STATUSES, INPUTS_LIST_METHOD,
    ITEMS_LIST_METHOD, PLANS_LIST_METHOD, RUNS_GET_METHOD, RUNS_LIST_METHOD, SCHEDULE_GET_METHOD, UiCellValue,
    UiGroupsData, UiRecordData, UiRow, UiRowsData, UiSubject, WORKFLOWS_GET_METHOD, WORKFLOWS_LIST_METHOD,
    ui_data_source,
};

use super::project::{project_row, result_fields, typed_cell, value_at};
use super::types::{UiDataAnswer, UiDataEnv, UiDataRequest, UiDataResolver};

/// The most rows one underlying list call is asked for (`runs.list` and `items.list` cap at 500).
const PAGE: i64 = 500;
/// Pages a group count reads before it answers with what it has and says `truncated`.
const SCAN_PAGES: usize = 10;

type Params = IndexMap<String, Json>;

fn shape_of(source: &str, shape: UiDataShape) -> Result<&'static UiShapeDefinition> {
    ui_data_source(source)
        .and_then(|definition| definition.shape(shape))
        .ok_or_else(|| OrreryError::plain(format!("data source {source} declares no {shape}")))
}

/// The array at `key` of a method's result; a result without one answers nothing.
fn list_at<'a>(result: &'a Json, key: &str) -> &'a [Json] {
    value_at(result, key)
        .and_then(Json::as_array)
        .map_or(&[], Vec::as_slice)
}

fn as_of_of(result: &Json, env: &UiDataEnv) -> String {
    value_at(result, "asOf")
        .and_then(Json::as_str)
        .filter(|as_of| string::len(as_of) <= 64 && date::parse(as_of).is_some())
        .map_or_else(|| date::to_iso_string(env.now), str::to_owned)
}

fn count_of(result: &Json, key: &str, fallback: usize) -> i64 {
    value_at(result, key)
        .and_then(Json::as_f64)
        .filter(|count| number::is_safe_integer(*count) && *count >= 0.0)
        .map_or(fallback as i64, |count| count as i64)
}

/// The one object the rows of `result` belong to, where the catalog says a source has one.
fn subject_of(shape: &UiShapeDefinition, result: &Json) -> Option<UiSubject> {
    let id_at = |path| match typed_cell(UiFieldType::Id, value_at(result, path), None)? {
        UiCellValue::Id(cell) => Some(cell.id),
        _ => None,
    };
    let subject = shape.subject?;
    Some(UiSubject {
        workflow_id: subject.workflow_from.and_then(id_at),
        ..UiSubject::new(subject.id_kind.as_str().to_owned(), id_at(subject.from)?)
    })
}

/// `models` through the rows shape of `source`: at most `limit` of them, and how many there were.
fn rows_of(source: &str, models: &[Json], limit: i64, total: i64) -> Result<UiRowsData> {
    let shape = shape_of(source, UiDataShape::Rows)?;
    let limit = usize::try_from(limit).unwrap_or(0);
    let items: Vec<UiRow> = models
        .iter()
        .take(limit)
        .map(|model| project_row(shape, model))
        .collect();
    Ok(UiRowsData {
        fields: result_fields(shape),
        subject: None,
        total,
        truncated: total > items.len() as i64,
        items,
    })
}

/// A source that is one list call: its params, where its rows are, and its total when it has one.
struct ListResolver {
    source: &'static str,
    methods: [&'static str; 1],
    params: fn(&Params, i64, &UiDataEnv) -> JsonObject,
    rows: &'static str,
    total: Option<&'static str>,
}

#[async_trait(?Send)]
impl UiDataResolver for ListResolver {
    fn methods(&self) -> &[&'static str] {
        &self.methods
    }

    async fn resolve(&self, request: UiDataRequest, env: &UiDataEnv) -> Result<UiDataAnswer> {
        let UiDataRequest { params, limit } = request;
        let result = (env.invoke)(self.methods[0], (self.params)(&params, limit, env)).await?;
        let models = list_at(&result, self.rows);
        let total = match self.total {
            Some(key) => count_of(&result, key, models.len()),
            None => models.len() as i64,
        };
        let mut rows = rows_of(self.source, models, limit, total)?;
        rows.subject = subject_of(shape_of(self.source, UiDataShape::Rows)?, &result);
        Ok(UiDataAnswer {
            rows: Some(rows),
            record: None,
            groups: None,
            as_of: as_of_of(&result, env),
        })
    }
}

/// Only the keys of `params` that are set.
fn pick(params: &Params, keys: &[&str]) -> JsonObject {
    keys.iter()
        .filter_map(|&key| Some((key.to_owned(), params.get(key)?.clone())))
        .collect()
}

const RUN_FILTER_KEYS: &[&str] = &[
    "status",
    "outcome",
    "workflowId",
    "roots",
    "parentRunId",
    "requestId",
    "workItemId",
];

/// The run filters a count over time passes on: `runs.list`'s own, without a status or a window.
const TIME_FILTER_KEYS: &[&str] = match RUN_FILTER_KEYS {
    [_status, others @ ..] => others,
    [] => &[],
};

/// `filters` with one more param.
fn with(mut filters: JsonObject, key: &str, value: impl Into<Json>) -> JsonObject {
    filters.insert(key.to_owned(), value.into());
    filters
}

/// A binding's run filters as `runs.list` takes them, with its window turned into an instant.
fn run_filters(params: &Params, env: &UiDataEnv) -> JsonObject {
    let filters = pick(params, RUN_FILTER_KEYS);
    let window = params
        .get("createdWithin")
        .and_then(Json::as_str)
        .and_then(UiWindow::parse);
    match window {
        Some(window) => with(filters, "createdFrom", date::to_iso_string(env.now - window.ms())),
        None => filters,
    }
}

/// Groups of `source` from counts by key: non-empty groups only, each key through its field's type.
fn groups_of<'a>(
    source: &str,
    counts: impl IntoIterator<Item = (&'a str, i64)>,
    truncated: bool,
) -> Result<UiGroupsData> {
    let shape = shape_of(source, UiDataShape::Groups)?;
    let (key, key_field) = shape
        .key
        .and_then(|key| Some((key, shape.field(key)?)))
        .ok_or_else(|| OrreryError::plain(format!("the groups of data source {source} have no key")))?;
    let mut items: Vec<UiRow> = Vec::new();
    let mut dropped = false;
    for (value, count) in counts {
        if count <= 0 {
            continue;
        }
        let Some(cell) = typed_cell(key_field.r#type, Some(&Json::from(value)), None) else {
            continue;
        };
        if shape.max.is_some_and(|max| items.len() as i64 >= max) {
            dropped = true;
            break;
        }
        items.push(UiRow::from_iter([
            (key.to_owned(), Some(cell)),
            ("count".to_owned(), Some(UiCellValue::Number(count as f64))),
        ]));
    }
    Ok(UiGroupsData {
        fields: result_fields(shape),
        key: key.to_owned(),
        items,
        truncated: truncated || dropped,
    })
}

/// How many of `runs` have each value at `key`, in the order the values first appear.
fn tally(runs: &[Json], key: &str) -> IndexMap<String, i64> {
    let mut counts = IndexMap::new();
    for value in runs.iter().filter_map(|run| value_at(run, key)?.as_str()) {
        *counts.entry(value.to_owned()).or_insert(0) += 1;
    }
    counts
}

struct ScannedRuns {
    as_of: String,
    runs: Vec<Json>,
    /// Whether these are all of them.
    whole: bool,
}

/// Every run the filters match for the viewer, a page at a time, up to the scan bound.
async fn scan_runs(filters: JsonObject, env: &UiDataEnv) -> Result<ScannedRuns> {
    let filters = with(filters, "limit", PAGE);
    let next_cursor = |page: &Json| value_at(page, "nextCursor").and_then(Json::as_str).map(str::to_owned);
    let first = (env.invoke)(RUNS_LIST_METHOD, filters.clone()).await?;
    let mut runs = list_at(&first, "runs").to_vec();
    let mut cursor = next_cursor(&first);
    for _ in 1..SCAN_PAGES {
        let Some(from) = &cursor else { break };
        let next = (env.invoke)(RUNS_LIST_METHOD, with(filters.clone(), "cursor", from.as_str())).await?;
        let rows = list_at(&next, "runs");
        if rows.is_empty() {
            break;
        }
        runs.extend_from_slice(rows);
        cursor = next_cursor(&next);
    }
    Ok(ScannedRuns {
        as_of: as_of_of(&first, env),
        runs,
        whole: cursor.is_none(),
    })
}

struct RunsCountByStatus;

#[async_trait(?Send)]
impl UiDataResolver for RunsCountByStatus {
    fn methods(&self) -> &[&'static str] {
        &[RUNS_LIST_METHOD]
    }

    async fn resolve(&self, request: UiDataRequest, env: &UiDataEnv) -> Result<UiDataAnswer> {
        let filters = run_filters(&request.params, env);
        let first = (env.invoke)(RUNS_LIST_METHOD, with(filters.clone(), "limit", PAGE)).await?;
        let runs = list_at(&first, "runs");
        let counts = if count_of(&first, "total", runs.len()) <= runs.len() as i64 {
            // Every matching run is in hand: count the viewer's own rows.
            tally(runs, "status")
        } else {
            // More than a page: ask the viewer's own list for each status's total. Still exact, and
            // still only what a direct call would tell this caller.
            let mut counts = IndexMap::new();
            for &status in DISPLAY_STATUSES {
                let one = with(filters.clone(), "status", vec![status]);
                let of = (env.invoke)(RUNS_LIST_METHOD, with(one, "limit", 1)).await?;
                counts.insert(status.to_owned(), count_of(&of, "total", 0));
            }
            counts
        };
        let ordered = DISPLAY_STATUSES
            .iter()
            .map(|&status| (status, counts.get(status).copied().unwrap_or(0)));
        Ok(UiDataAnswer {
            rows: None,
            record: None,
            groups: Some(groups_of("runs.countByStatus", ordered, false)?),
            as_of: as_of_of(&first, env),
        })
    }
}

struct RunsCountByWorkflow;

#[async_trait(?Send)]
impl UiDataResolver for RunsCountByWorkflow {
    fn methods(&self) -> &[&'static str] {
        &[RUNS_LIST_METHOD]
    }

    async fn resolve(&self, request: UiDataRequest, env: &UiDataEnv) -> Result<UiDataAnswer> {
        let scanned = scan_runs(run_filters(&request.params, env), env).await?;
        let mut counts = tally(&scanned.runs, "workflowId");
        // Largest first, then by id so equal counts keep one order between calls.
        counts.sort_by(|a, a_count, b, b_count| {
            Reverse(a_count)
                .cmp(&Reverse(b_count))
                .then_with(|| string::compare(a, b))
        });
        let ordered = counts.iter().map(|(id, count)| (id.as_str(), *count));
        Ok(UiDataAnswer {
            rows: None,
            record: None,
            groups: Some(groups_of("runs.countByWorkflow", ordered, !scanned.whole)?),
            as_of: scanned.as_of,
        })
    }
}

/// The object at `key`; nothing at all when a result has none.
fn model_at<'a>(result: &'a Json, key: &str) -> &'a Json {
    value_at(result, key).unwrap_or(&Json::Null)
}

fn record_of(source: &str, model: &Json) -> Result<UiRecordData> {
    let shape = shape_of(source, UiDataShape::Record)?;
    Ok(UiRecordData {
        fields: result_fields(shape),
        values: project_row(shape, model),
    })
}

struct AgentsSessionSlots;

#[async_trait(?Send)]
impl UiDataResolver for AgentsSessionSlots {
    fn methods(&self) -> &[&'static str] {
        &[AGENTS_LIST_METHOD]
    }

    async fn resolve(&self, _request: UiDataRequest, env: &UiDataEnv) -> Result<UiDataAnswer> {
        let result = (env.invoke)(AGENTS_LIST_METHOD, JsonObject::new()).await?;
        Ok(UiDataAnswer {
            rows: None,
            record: Some(record_of("agents.sessionSlots", model_at(&result, "sessionSlots"))?),
            groups: None,
            as_of: as_of_of(&result, env),
        })
    }
}

struct PlanSchedule;

#[async_trait(?Send)]
impl UiDataResolver for PlanSchedule {
    fn methods(&self) -> &[&'static str] {
        &[SCHEDULE_GET_METHOD]
    }

    async fn resolve(&self, request: UiDataRequest, env: &UiDataEnv) -> Result<UiDataAnswer> {
        let result = (env.invoke)(SCHEDULE_GET_METHOD, pick(&request.params, &["planId"])).await?;
        let schedule = model_at(&result, "schedule");
        let paths = shape_of("plan.schedule", UiDataShape::Groups)?.key_paths.unwrap_or(&[]);
        let counts = paths.iter().map(|&path| (path, list_at(schedule, path).len() as i64));
        Ok(UiDataAnswer {
            rows: None,
            record: Some(record_of("plan.schedule", schedule)?),
            groups: Some(groups_of("plan.schedule", counts, false)?),
            as_of: as_of_of(&result, env),
        })
    }
}

const HOUR_MS: i64 = 3_600_000;

/// An instant a run summary carries, in milliseconds; `None` when it has none that parses.
fn instant_at(run: &Json, key: &str) -> Option<i64> {
    let value = value_at(run, key)?.as_str()?;
    if string::len(value) > 64 {
        return None;
    }
    date::parse(value)
}

/// `runs.countByTime` (spec 1.1): the viewer's runs per bucket of a fixed window, by the status
/// each has now.
///
/// The window ends at the end of the daemon's current clock hour and is cut into the buckets
/// `UiTimeWindow::buckets` fixes for it, so the buckets stand still between two refreshes in one
/// hour; the last one is in progress (its `end` is later than `asOf`). Buckets are oldest first.
///
/// Every count is of rows the viewer's own `runs.list` answered. The scan reads newest first and
/// stops at the scan bound; what it could not finish is not answered:
/// - by creation, the rows are in the order the buckets are, so every bucket newer than the one
///   the scan stopped in is whole and is answered, and the rest are left out;
/// - by finish, a run of any age may have finished in any bucket, so a scan that stopped early
///   answers no bucket at all.
///
/// Either way the answer says `truncated`, and a bucket that is answered is never a partial count.
struct RunsCountByTime;

/// The runs in one bucket: all of them, and those in each of `DISPLAY_STATUSES`.
#[derive(Clone, Default)]
struct Counted {
    total: i64,
    by_status: [i64; DISPLAY_STATUSES.len()],
}

impl Counted {
    /// `UiTimeBucket`, the read model the rows project.
    fn bucket(&self, start: i64, end: i64) -> Json {
        let mut bucket = JsonObject::new();
        bucket.insert("start".to_owned(), date::to_iso_string(start).into());
        bucket.insert("end".to_owned(), date::to_iso_string(end).into());
        bucket.insert("total".to_owned(), self.total.into());
        for (&status, &count) in DISPLAY_STATUSES.iter().zip(&self.by_status) {
            bucket.insert(status.to_owned(), count.into());
        }
        Json::Object(bucket)
    }
}

#[async_trait(?Send)]
impl UiDataResolver for RunsCountByTime {
    fn methods(&self) -> &[&'static str] {
        &[RUNS_LIST_METHOD]
    }

    async fn resolve(&self, request: UiDataRequest, env: &UiDataEnv) -> Result<UiDataAnswer> {
        let UiDataRequest { params, limit } = request;
        let window = params
            .get("window")
            .and_then(Json::as_str)
            .and_then(UiTimeWindow::parse)
            .ok_or_else(|| OrreryError::plain("runs.countByTime: a window the catalog does not have"))?
            .buckets();
        let (bucket_ms, buckets) = (window.bucket_ms, window.buckets);
        let by_finish = params.get("by").and_then(Json::as_str) == Some("finished");
        let end = (env.now.div_euclid(HOUR_MS) + 1) * HOUR_MS;
        let start = end - buckets * bucket_ms;
        let mut filters = pick(&params, TIME_FILTER_KEYS);
        // A run created before the window may have finished inside it, so only a count by creation
        // may narrow the read to the window.
        if !by_finish {
            filters = with(filters, "createdFrom", date::to_iso_string(start));
        }
        let scanned = scan_runs(filters, env).await?;

        let mut counted = vec![Counted::default(); usize::try_from(buckets).unwrap_or(0)];
        let index_of = |at: i64| (at - start).div_euclid(bucket_ms);
        let mut oldest_read = buckets;
        for run in &scanned.runs {
            let created = instant_at(run, "createdAt");
            if let Some(created) = created {
                oldest_read = oldest_read.min(index_of(created));
            }
            let at = if by_finish {
                instant_at(run, "finishedAt")
            } else {
                created
            };
            let Some(bucket) = at.and_then(|at| counted.get_mut(usize::try_from(index_of(at)).ok()?)) else {
                continue;
            };
            bucket.total += 1;
            let status = value_at(run, "status").and_then(Json::as_str);
            let place = status.and_then(|status| DISPLAY_STATUSES.iter().position(|&known| known == status));
            if let Some(count) = place.and_then(|place| bucket.by_status.get_mut(place)) {
                *count += 1;
            }
        }
        // Which buckets were counted in full: all of them, or see the comment above.
        let from = if scanned.whole {
            0
        } else if by_finish {
            buckets
        } else {
            (oldest_read + 1).clamp(0, buckets)
        };
        let answered = buckets - from;
        // A smaller `limit` keeps the newest buckets: the end of the window, still oldest first.
        let left_out = from + (answered - limit).max(0);
        let shape = shape_of("runs.countByTime", UiDataShape::Rows)?;
        let items: Vec<UiRow> = (0..)
            .zip(&counted)
            .filter(|(index, _)| *index >= left_out)
            .map(|(index, count)| {
                let opens = start + index * bucket_ms;
                project_row(shape, &count.bucket(opens, opens + bucket_ms))
            })
            .collect();
        Ok(UiDataAnswer {
            rows: Some(UiRowsData {
                fields: result_fields(shape),
                subject: None,
                total: answered,
                truncated: !scanned.whole || (items.len() as i64) < answered,
                items,
            }),
            record: None,
            groups: None,
            as_of: scanned.as_of,
        })
    }
}

fn no_params(_: &Params, _: i64, _: &UiDataEnv) -> JsonObject {
    JsonObject::new()
}

/// Two bindings over one workflow share one `workflows.get` within a query. Only the top-level
/// graph is read: a node's `fields` and nested graphs never pass the allowlist.
fn one_workflow(params: &Params, _: i64, _: &UiDataEnv) -> JsonObject {
    let id = params.get("workflowId").map(|id| ("id".to_owned(), id.clone()));
    id.into_iter().collect()
}

/// The registry: exactly one resolver for each catalog source, in the catalog's order. A test holds
/// the two sets equal, and each resolver's methods to the guard's operations.
pub static UI_DATA_RESOLVERS: &[(&str, &dyn UiDataResolver)] = &[
    (
        "runs.list",
        &ListResolver {
            source: "runs.list",
            methods: [RUNS_LIST_METHOD],
            params: |params, limit, env| with(run_filters(params, env), "limit", limit),
            rows: "runs",
            total: Some("total"),
        },
    ),
    ("runs.countByStatus", &RunsCountByStatus),
    ("runs.countByWorkflow", &RunsCountByWorkflow),
    (
        "run.steps",
        &ListResolver {
            source: "run.steps",
            methods: [RUNS_GET_METHOD],
            params: |params, _, _| pick(params, &["runId"]),
            rows: "steps",
            total: None,
        },
    ),
    (
        "inputs.list",
        &ListResolver {
            source: "inputs.list",
            methods: [INPUTS_LIST_METHOD],
            params: |params, _, _| pick(params, &["kind", "runId"]),
            rows: "inputs",
            total: None,
        },
    ),
    (
        "agents.list",
        &ListResolver {
            source: "agents.list",
            methods: [AGENTS_LIST_METHOD],
            params: no_params,
            rows: "agents",
            total: None,
        },
    ),
    ("agents.sessionSlots", &AgentsSessionSlots),
    (
        "claims.list",
        &ListResolver {
            source: "claims.list",
            methods: [CLAIMS_LIST_METHOD],
            params: |params, _, _| pick(params, &["runId"]),
            rows: "claims",
            total: None,
        },
    ),
    (
        "plans.list",
        &ListResolver {
            source: "plans.list",
            methods: [PLANS_LIST_METHOD],
            params: no_params,
            rows: "plans",
            total: None,
        },
    ),
    (
        "plan.items",
        &ListResolver {
            source: "plan.items",
            methods: [ITEMS_LIST_METHOD],
            params: |params, limit, _| {
                let filters = pick(params, &["planId", "status", "classification", "requestId"]);
                with(filters, "limit", limit)
            },
            rows: "items",
            total: Some("total"),
        },
    ),
    ("plan.schedule", &PlanSchedule),
    (
        "workflows.list",
        &ListResolver {
            source: "workflows.list",
            methods: [WORKFLOWS_LIST_METHOD],
            params: no_params,
            rows: "workflows",
            total: None,
        },
    ),
    // ---- spec 1.1 (#1976)
    ("runs.countByTime", &RunsCountByTime),
    (
        "plan.dependencies",
        &ListResolver {
            source: "plan.dependencies",
            methods: [DEPENDENCIES_LIST_METHOD],
            params: |params, _, _| pick(params, &["planId", "status"]),
            rows: "dependencies",
            total: None,
        },
    ),
    (
        "workflow.nodes",
        &ListResolver {
            source: "workflow.nodes",
            methods: [WORKFLOWS_GET_METHOD],
            params: one_workflow,
            rows: "workflow.nodes",
            total: None,
        },
    ),
    (
        "workflow.edges",
        &ListResolver {
            source: "workflow.edges",
            methods: [WORKFLOWS_GET_METHOD],
            params: one_workflow,
            rows: "workflow.edges",
            total: None,
        },
    ),
];

/// The resolver for `source`, or `None` for an id this daemon does not know.
pub fn ui_data_resolver(source: &str) -> Option<&'static dyn UiDataResolver> {
    UI_DATA_RESOLVERS
        .iter()
        .find(|(id, _)| *id == source)
        .map(|(_, resolver)| *resolver)
}
