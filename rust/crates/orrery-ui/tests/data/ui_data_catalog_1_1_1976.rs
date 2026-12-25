//! packages/daemon/test/ui-data-catalog-1-1-1976.test.ts
//!
//! The data half of spec 1.1: the count over time, a plan's dependencies and a workflow's nodes and
//! edges. Each is held to the same guarantees as the sources of #1968 (the scope matrix in
//! `ui_data_scope_1968` has a row for each); this file holds what is particular to them: which
//! buckets a count over time answers, that it never answers a bucket it did not count in full, and
//! that a graph is its top level by allowlist and nothing a workflow or a dependency holds beside it.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use orrery_base::{Json, OrreryError, json};
use orrery_js::json::{stringify, to_value};
use orrery_js::{date, string};
use orrery_protocol::agent_ui_catalog::UiDataShape;
use orrery_protocol::agent_ui_limits::{UI_LIMITS, UI_SPEC_VERSION, UI_TIME_WINDOWS, UiTimeBuckets, UiTimeWindow};
use orrery_protocol::{DISPLAY_STATUSES, NewerMinor, UI_DATA_SOURCES, UiRowsData, ui_data_source, validate_ui_spec};
use orrery_testkit::{assert_includes, local};
use orrery_ui::data::{UiBindingsQuery, UiDataInvoke, resolve_ui_bindings};

use crate::support::{answering, bindings, instant, ok};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
const NOW: &str = "2026-12-10T12:20:00.000Z";
/// The end of the clock hour `NOW` stands in: where every window ends.
const END: &str = "2026-12-10T13:00:00.000Z";

fn text<'a>(row: &'a Json, field: &str) -> &'a str {
    row[field].as_str().unwrap()
}

/// The rows of an answer, as they are on the wire.
struct Rows {
    fields: Vec<String>,
    items: Vec<Json>,
    total: i64,
    truncated: bool,
}

impl Rows {
    #[track_caller]
    fn of(rows: Option<&UiRowsData>) -> Self {
        let rows = rows.expect("expected rows");
        Rows {
            fields: rows.fields.keys().cloned().collect(),
            items: rows.items.iter().map(to_value).collect(),
            total: rows.total,
            truncated: rows.truncated,
        }
    }

    fn totals(&self) -> Vec<i64> {
        self.items
            .iter()
            .map(|bucket| bucket["total"].as_i64().unwrap())
            .collect()
    }

    /// The bucket `back` from the last one, 1 being the last.
    fn at(&self, back: usize) -> &Json {
        &self.items[self.items.len() - back]
    }
}

struct Daemon {
    invoke: UiDataInvoke,
    calls: Rc<RefCell<Vec<Json>>>,
}

/// A daemon of `runs` behind `runs.list`: newest first, `createdFrom`, paging by cursor.
fn runs_daemon(runs: &[Json]) -> Daemon {
    let mut ordered = runs.to_vec();
    ordered.sort_by(|a, b| string::locale_compare(text(b, "createdAt"), text(a, "createdAt")));
    let calls = Rc::new(RefCell::new(Vec::new()));
    let made = calls.clone();
    let invoke = answering(move |method, params| {
        let mut call = json!({ "method": method });
        call.as_object_mut().unwrap().extend(params.clone());
        made.borrow_mut().push(call);
        if method != "runs.list" {
            return Err(OrreryError::plain(format!("no {method}")));
        }
        let from = params.get("createdFrom").and_then(Json::as_str);
        let workflow = params.get("workflowId");
        let matching: Vec<&Json> = ordered
            .iter()
            .filter(|run| {
                from.is_none_or(|from| text(run, "createdAt") >= from)
                    && workflow.is_none_or(|id| run["workflowId"] == *id)
            })
            .collect();
        let at = params
            .get("cursor")
            .map_or(0, |cursor| cursor.as_str().unwrap().parse().unwrap());
        let limit = params["limit"].as_u64().unwrap() as usize;
        let page: Vec<&&Json> = matching.iter().skip(at).take(limit).collect();
        let mut answer = json!({ "runs": page, "total": matching.len(), "asOf": NOW });
        if at + limit < matching.len() {
            answer["nextCursor"] = json!((at + limit).to_string());
        }
        Ok(answer)
    });
    Daemon { invoke, calls }
}

/// The answer to one `runs.countByTime` binding.
async fn answer(binding: Json, invoke: &UiDataInvoke) -> Json {
    to_value(&resolve(binding, invoke).await)
}

async fn resolve(mut binding: Json, invoke: &UiDataInvoke) -> orrery_protocol::UiBindingResult {
    binding["source"] = json!("runs.countByTime");
    let mut results = resolve_ui_bindings(UiBindingsQuery {
        data: &bindings(json!({ "b": binding })),
        bindings: None,
        invoke: invoke.clone(),
        permitted: &|_| Ok(true),
        now: instant(NOW),
        recheck: None,
        report: None,
    })
    .await
    .unwrap();
    results.swap_remove("b").unwrap()
}

async fn rows(binding: Json, invoke: &UiDataInvoke) -> Rows {
    Rows::of(ok(&resolve(binding, invoke).await).rows.as_ref())
}

fn ago(ms: i64) -> String {
    date::to_iso_string(instant(NOW) - ms)
}

mod which_buckets_and_what_is_in_each {
    use super::*;
    use pretty_assertions::assert_eq;

    fn runs() -> Vec<Json> {
        vec![
            json!({ "id": "a", "status": "running", "createdAt": ago(5 * MINUTE), "workflowId": "w" }),
            json!({
                "id": "b", "status": "failed", "createdAt": ago(10 * MINUTE), "finishedAt": ago(6 * MINUTE),
                "workflowId": "w",
            }),
            json!({
                "id": "c", "status": "succeeded", "createdAt": ago(3 * HOUR), "finishedAt": ago(30 * MINUTE),
                "workflowId": "v",
            }),
            json!({
                "id": "d", "status": "succeeded", "createdAt": ago(2 * DAY), "finishedAt": ago(2 * DAY - HOUR),
                "workflowId": "w",
            }),
            // Created before any window here, finished inside the last day.
            json!({
                "id": "e", "status": "cancelled", "createdAt": ago(40 * DAY), "finishedAt": ago(2 * HOUR),
                "workflowId": "w",
            }),
        ]
    }

    /// `%s is cut into its fixed buckets, ending at the end of the clock hour`, for each window.
    #[test]
    fn each_window_is_cut_into_its_fixed_buckets_ending_at_the_end_of_the_clock_hour() {
        local(async {
            assert_eq!(UI_TIME_WINDOWS.len(), UiTimeWindow::ALL.len());
            for window in UiTimeWindow::ALL {
                let UiTimeBuckets { bucket_ms, buckets } = window.buckets();
                let binding = json!({ "params": { "window": window.as_str() } });
                let answer = rows(binding, &runs_daemon(&runs()).invoke).await;
                assert_eq!(answer.items.len() as i64, buckets, "{window}");
                assert!(buckets <= UI_LIMITS.time_buckets);
                assert_eq!(answer.total, buckets);
                assert!(!answer.truncated);
                // Oldest first, edge to edge, each as wide as the window says, the last one in progress.
                for (index, bucket) in (0..).zip(&answer.items) {
                    assert_eq!(
                        instant(text(bucket, "start")),
                        instant(END) - (buckets - index) * bucket_ms
                    );
                    assert_eq!(
                        instant(text(bucket, "end")),
                        instant(END) - (buckets - index - 1) * bucket_ms
                    );
                    let by_status: i64 = DISPLAY_STATUSES
                        .iter()
                        .map(|status| bucket[status].as_i64().unwrap())
                        .sum();
                    assert_eq!(bucket["total"], json!(by_status));
                }
                assert!(instant(text(answer.at(1), "end")) > instant(NOW));
                let shape = ui_data_source("runs.countByTime").unwrap().shape(UiDataShape::Rows);
                let declared: Vec<&str> = shape.unwrap().fields.iter().map(|field| field.name).collect();
                assert_eq!(answer.fields, declared);
            }
        });
    }

    #[test]
    fn counts_a_run_where_it_was_created_by_the_status_it_has_now() {
        local(async {
            let binding = json!({ "params": { "window": "P1D" } });
            let day = rows(binding, &runs_daemon(&runs()).invoke).await;
            assert_eq!(day.totals()[20..], [1, 0, 0, 2]);
            assert_includes(
                day.at(1),
                json!({ "total": 2, "running": 1, "failed": 1, "succeeded": 0 }),
            );
            assert_includes(day.at(4), json!({ "total": 1, "succeeded": 1 }));
            let binding = json!({ "params": { "window": "P7D" } });
            let week = rows(binding, &runs_daemon(&runs()).invoke).await;
            assert_eq!(week.totals(), [0, 0, 0, 0, 1, 0, 3]);
        });
    }

    #[test]
    fn counts_by_finish_only_runs_that_finished_where_they_finished_whenever_they_were_created() {
        local(async {
            let daemon = runs_daemon(&runs());
            let binding = json!({ "params": { "window": "P1D", "by": "finished" } });
            let day = rows(binding, &daemon.invoke).await;
            // The run created forty days ago finished two hours ago: it is counted, so the read is not
            // narrowed.
            assert!(
                daemon
                    .calls
                    .borrow()
                    .iter()
                    .all(|call| call.get("createdFrom").is_none())
            );
            assert_eq!(day.totals()[21..], [1, 1, 1]);
            assert_includes(day.at(3), json!({ "total": 1, "cancelled": 1 }));
            assert_includes(day.at(1), json!({ "total": 1, "failed": 1, "running": 0 }));
            assert_eq!(day.totals().iter().sum::<i64>(), 3);
        });
    }

    #[test]
    fn sends_the_window_as_an_instant_and_the_closed_filters_and_nothing_else() {
        local(async {
            let daemon = runs_daemon(&runs());
            let params = json!({ "window": "P7D", "workflowId": "w", "roots": true, "outcome": ["success"] });
            let answered = rows(json!({ "params": params }), &daemon.invoke).await;
            let expected = json!({
                "method": "runs.list",
                "createdFrom": date::to_iso_string(instant(END) - 7 * DAY),
                "workflowId": "w",
                "roots": true,
                "outcome": ["success"],
                "limit": 500,
            });
            assert_eq!(*daemon.calls.borrow(), [expected]);
            assert_eq!(answered.totals(), [0, 0, 0, 0, 1, 0, 2]);
            // A status filter, a bucket width, an instant or a window outside the fixed set never
            // reaches a read.
            for params in [
                json!({ "window": "P7D", "status": ["failed"] }),
                json!({ "window": "P7D", "bucket": "PT1M" }),
                json!({ "window": "PT1H" }),
                json!({ "window": "P7D", "createdFrom": "2020-01-01T00:00:00Z" }),
                json!({ "window": "P7D", "by": "updated" }),
                json!({}),
            ] {
                let refused = runs_daemon(&runs());
                let answered = answer(json!({ "params": params }), &refused.invoke).await;
                assert_eq!(answered, json!({ "state": "unavailable" }), "{params}");
                assert!(refused.calls.borrow().is_empty());
            }
        });
    }

    #[test]
    fn keeps_the_newest_buckets_under_a_smaller_limit_and_says_buckets_were_left_out() {
        local(async {
            let binding = json!({ "params": { "window": "P1D" }, "limit": 3 });
            let answer = rows(binding, &runs_daemon(&runs()).invoke).await;
            assert_eq!(answer.totals(), [0, 0, 2]);
            assert_eq!(answer.total, 24);
            assert!(answer.truncated);
            assert_eq!(text(answer.at(1), "end"), END);
        });
    }
}

mod a_bucket_is_counted_in_full_or_not_answered {
    use super::*;
    use pretty_assertions::assert_eq;

    /// 5,400 runs, one every ten seconds back from now: fifteen hours' worth, past the scan bound of
    /// 5,000.
    fn many() -> Vec<Json> {
        (0..5400)
            .map(|i| {
                json!({
                    "id": format!("r{i}"),
                    "status": if i % 2 == 1 { "succeeded" } else { "failed" },
                    "createdAt": ago(i * 10_000),
                    "finishedAt": ago(i * 10_000 - 1000),
                    "workflowId": "w",
                })
            })
            .collect()
    }

    #[test]
    fn by_creation_answers_the_buckets_newer_than_where_the_scan_stopped_each_exactly_and_no_other() {
        local(async {
            let many = many();
            let daemon = runs_daemon(&many);
            let answer = rows(json!({ "params": { "window": "P1D" } }), &daemon.invoke).await;
            assert_eq!(daemon.calls.borrow().len(), 10);
            assert!(answer.truncated);
            // The scan read 5,000 rows, back to 13h53m20s ago: the hour that falls in is left out with
            // all before it.
            let oldest_read = instant(text(&many[4999], "createdAt"));
            assert!(!answer.items.is_empty() && answer.items.len() < 24);
            assert_eq!(answer.total, answer.items.len() as i64);
            for bucket in &answer.items {
                let (start, end) = (text(bucket, "start"), text(bucket, "end"));
                assert!(instant(start) > oldest_read);
                // Exactly what the whole store holds for that hour: never a partial count.
                let inside: Vec<&Json> = many
                    .iter()
                    .filter(|run| (start..end).contains(&text(run, "createdAt")))
                    .collect();
                assert_eq!(bucket["total"], json!(inside.len()));
                let failed = inside.iter().filter(|run| run["status"] == "failed").count();
                assert_eq!(bucket["failed"], json!(failed));
            }
            // The first bucket answered is the one right after the bucket the scan stopped in.
            assert!(instant(text(&answer.items[0], "start")) - oldest_read <= HOUR);
        });
    }

    #[test]
    fn by_finish_a_scan_that_stopped_early_answers_no_bucket_at_all() {
        local(async {
            let binding = json!({ "params": { "window": "P1D", "by": "finished" } });
            let answer = rows(binding, &runs_daemon(&many()).invoke).await;
            assert!(answer.items.is_empty());
            assert_eq!(answer.total, 0);
            assert!(answer.truncated);
        });
    }

    #[test]
    fn a_store_within_the_scan_bound_is_whole_in_every_bucket() {
        local(async {
            let binding = json!({ "params": { "window": "P1D" } });
            let answer = rows(binding, &runs_daemon(&many()[..4999]).invoke).await;
            assert!(!answer.truncated);
            assert_eq!(answer.items.len(), 24);
            assert_eq!(answer.totals().iter().sum::<i64>(), 4999);
        });
    }

    #[test]
    fn ignores_a_row_with_no_instant_that_parses_and_a_status_that_is_not_one_of_the_eight() {
        local(async {
            let odd = json!([
                { "id": "x", "status": "exploded", "createdAt": ago(MINUTE), "workflowId": "w" },
                { "id": "y", "status": "running", "createdAt": "not a time", "workflowId": "w" },
                {
                    "id": "z", "status": "running", "createdAt": ago(2 * MINUTE), "finishedAt": "<script>",
                    "workflowId": "w",
                },
            ]);
            let invoke = answering(move |_, _| Ok(json!({ "runs": odd, "total": 3 })));
            let created = rows(json!({ "params": { "window": "P1D" } }), &invoke).await;
            assert_includes(created.at(1), json!({ "total": 2, "running": 1 }));
            let written = stringify(&created.items);
            for hidden in ["exploded", "script", "not a time"] {
                assert!(!written.contains(hidden), "{hidden}");
            }
            let binding = json!({ "params": { "window": "P1D", "by": "finished" } });
            let finished = rows(binding, &invoke).await;
            assert!(finished.totals().iter().all(|total| *total == 0));
        });
    }
}

mod spec_1_1_on_this_daemon {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn is_what_the_validator_writes_and_every_1_1_source_has_a_resolver_bound_by_the_catalogs_limits() {
        assert_eq!((UI_SPEC_VERSION.major, UI_SPEC_VERSION.minor), (1, 1));
        let added: BTreeSet<&str> = UI_DATA_SOURCES
            .iter()
            .filter(|source| source.since == 1)
            .map(|source| source.id)
            .collect();
        let expected = [
            "plan.dependencies",
            "runs.countByTime",
            "workflow.edges",
            "workflow.nodes",
        ];
        assert_eq!(added, BTreeSet::from(expected));
        for id in added {
            let rows = ui_data_source(id).unwrap().shape(UiDataShape::Rows).unwrap();
            assert!(rows.max.unwrap() <= UI_LIMITS.rows, "{id}");
        }
    }

    #[test]
    fn refuses_a_1_1_source_in_a_spec_that_says_1_0_so_a_stored_minor_is_always_true() {
        let spec = |minor: i64| {
            json!({
                "spec": { "major": 1, "minor": minor },
                "title": "Runs per day",
                "data": { "week": { "source": "runs.countByTime", "params": { "window": "P7D" } } },
                "root": { "id": "root", "kind": "timeline", "data": "week" },
            })
        };
        assert!(validate_ui_spec(&spec(1), NewerMinor::Refuse).is_ok());
        let issues = validate_ui_spec(&spec(0), NewerMinor::Refuse).unwrap_err();
        let codes: BTreeSet<&str> = issues.iter().map(|issue| issue.code.as_str()).collect();
        assert_eq!(codes, BTreeSet::from(["spec-version"]));
    }
}
