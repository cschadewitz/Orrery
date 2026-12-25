//! packages/daemon/test/ui-data-query-1968.test.ts
//!
//! The binding query itself. Each binding answers on its own; only bindings a stored revision
//! declares can run; answers stay within the row and byte bounds and say when they were cut; a
//! credential that stopped being valid ends the call; and the registry of resolvers is held to the
//! catalog and to the daemon's operation inventory.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_auth::operations::operation;
use orrery_base::{ErrorCode, FakeClock, Json, JsonObject, OrreryError, Result, json};
use orrery_js::date;
use orrery_js::json::{stringify, to_value};
use orrery_js::string;
use orrery_protocol::agent_ui_limits::{UI_DATA_LIMITS, UI_LIMITS};
use orrery_protocol::{
    ProtocolFault, ProtocolOnlyErrorCode, UI_BINDING_RESULT_SCHEMA, UI_DATA_SOURCES, UiBindingResult,
};
use orrery_testkit::{assert_includes, local};
use orrery_ui::data::{
    UI_DATA_RESOLVERS, UiBindingsQuery, UiDataInvoke, UiDataRateLimitOptions, UiDataRateLimiter, UiDataRetry,
    resolve_ui_bindings, ui_data_resolver,
};

use crate::support::{Bindings, answering, bindings, codes, instant, ok, state};

const NOW: &str = "2026-12-10T12:00:00.000Z";

fn run(i: i64, extra: &Json) -> Json {
    let mut run = json!({
        "id": format!("run_{i:04}"),
        "name": format!("Run {i}"),
        "workflowId": format!("wf-{}", i % 30),
        "workflowVersion": "1",
        "status": if i % 3 != 0 { "running" } else { "failed" },
        "createdAt": date::to_iso_string(instant(NOW) - i * 1000),
    });
    for (key, value) in extra.as_object().unwrap() {
        run[key] = value.clone();
    }
    run
}

/// A daemon behind `runs.list`, and every call of it: its params, with the method's name.
struct Daemon {
    invoke: UiDataInvoke,
    calls: Rc<RefCell<Vec<Json>>>,
}

impl Daemon {
    fn calls(&self) -> Vec<Json> {
        self.calls.borrow().clone()
    }
}

/// A daemon of `count` runs behind `runs.list`, paging by cursor and filtering by status.
fn runs_daemon(count: i64, extra: Json) -> Daemon {
    let all: Vec<Json> = (0..count).map(|i| run(i, &extra)).collect();
    let calls = Rc::new(RefCell::new(Vec::new()));
    let made = calls.clone();
    let invoke = answering(move |method, params| {
        let mut call = json!({ "method": method });
        call.as_object_mut().unwrap().extend(params.clone());
        made.borrow_mut().push(call);
        if method != "runs.list" {
            return Err(OrreryError::new(ErrorCode::NotSupported, format!("no {method}")));
        }
        let matching: Vec<&Json> = all
            .iter()
            .filter(|run| {
                let status = params.get("status").and_then(Json::as_array);
                status.is_none_or(|status| status.contains(&run["status"]))
            })
            .collect();
        let from = params
            .get("cursor")
            .map_or(0, |cursor| cursor.as_str().unwrap().parse().unwrap());
        let limit = params["limit"].as_u64().unwrap() as usize;
        let page: Vec<&&Json> = matching.iter().skip(from).take(limit).collect();
        let mut answer = json!({ "runs": page, "total": matching.len(), "asOf": NOW });
        if from + limit < matching.len() {
            answer["nextCursor"] = json!((from + limit).to_string());
        }
        Ok(answer)
    });
    Daemon { invoke, calls }
}

/// What a test may set beside the bindings.
#[derive(Default)]
struct Options<'a> {
    bindings: Option<&'a [&'a str]>,
    recheck: Option<&'a dyn Fn() -> Result<()>>,
}

async fn query_with(
    data: &Bindings,
    invoke: &UiDataInvoke,
    options: Options<'_>,
) -> Result<IndexMap<String, UiBindingResult>> {
    let asked: Option<Vec<String>> = options
        .bindings
        .map(|ids| ids.iter().map(|id| (*id).to_owned()).collect());
    resolve_ui_bindings(UiBindingsQuery {
        data,
        bindings: asked.as_deref(),
        invoke: invoke.clone(),
        permitted: &|_| Ok(true),
        now: instant(NOW),
        recheck: options.recheck,
        report: None,
    })
    .await
}

async fn query(data: Json, invoke: &UiDataInvoke) -> IndexMap<String, UiBindingResult> {
    query_with(&bindings(data), invoke, Options::default()).await.unwrap()
}

mod the_registry_of_resolvers {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn has_exactly_one_resolver_for_each_catalog_source() {
        let resolvers: Vec<&str> = UI_DATA_RESOLVERS.iter().map(|(id, _)| *id).collect();
        let sources: Vec<&str> = UI_DATA_SOURCES.iter().map(|source| source.id).collect();
        assert_eq!(resolvers, sources);
        assert_eq!(resolvers.iter().collect::<BTreeSet<_>>().len(), resolvers.len());
        for source in UI_DATA_SOURCES {
            let resolver = ui_data_resolver(source.id).unwrap();
            assert_eq!(resolver.methods()[0], source.method, "{}", source.id);
        }
        for id in [
            "constructor",
            "__proto__",
            "toString",
            "runs.events",
            "artifacts.get",
            "config.get",
            "",
        ] {
            assert!(ui_data_resolver(id).is_none(), "{id}");
        }
    }

    #[test]
    fn holds_every_resolver_to_the_method_its_source_names_a_read_in_operations_under_the_declared_permission() {
        for source in UI_DATA_SOURCES {
            let id = source.id;
            let methods = ui_data_resolver(id).unwrap().methods();
            assert_eq!(methods[0], source.method, "{id}");
            for method in methods {
                let operation = operation(method)
                    .unwrap_or_else(|| panic!("{id} calls {method}, which is not in the operation inventory"));
                let permission = operation.permission.map(|permission| permission.to_string());
                assert_eq!(permission.as_deref(), Some(source.permission), "{id} via {method}");
                // A view reads. A method audited as a mutation is never one a resolver may call.
                assert!(operation.audit.is_none(), "{id} via {method}");
                assert!(operation.additional_permissions.is_empty(), "{id} via {method}");
            }
        }
    }

    #[test]
    fn reads_no_event_text_agent_output_artifact_configuration_secret_memory_or_host_telemetry_method() {
        let methods: BTreeSet<&str> = UI_DATA_RESOLVERS
            .iter()
            .flat_map(|(_, resolver)| resolver.methods().iter().copied())
            .collect();
        let expected = [
            "agents.list",
            "claims.list",
            // Spec 1.1 (#1976): a plan's dependencies and one workflow's graph.
            "dependencies.list",
            "inputs.list",
            "items.list",
            "plans.list",
            "runs.get",
            "runs.list",
            "schedule.get",
            "workflows.get",
            "workflows.list",
        ];
        assert_eq!(methods, BTreeSet::from(expected));
    }
}

mod resolving_bindings {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn answers_only_bindings_the_stored_revision_declares_and_refuses_any_other_before_reading() {
        local(async {
            let daemon = runs_daemon(3, json!({}));
            let data = bindings(json!({
                "runs": { "source": "runs.list" },
                "counts": { "source": "runs.countByStatus" },
            }));
            let all = query_with(&data, &daemon.invoke, Options::default()).await.unwrap();
            assert_eq!(all.keys().collect::<Vec<_>>(), ["runs", "counts"]);
            let options = Options {
                bindings: Some(&["counts", "counts"]),
                ..Options::default()
            };
            let some = query_with(&data, &daemon.invoke, options).await.unwrap();
            assert_eq!(some.keys().collect::<Vec<_>>(), ["counts"]);
            daemon.calls.borrow_mut().clear();
            for asked in [&["nope"][..], &["runs", "nope"], &["__proto__"], &["constructor"]] {
                let options = Options {
                    bindings: Some(asked),
                    ..Options::default()
                };
                let refused = query_with(&data, &daemon.invoke, options).await.unwrap_err();
                assert!(refused.is(ErrorCode::UiViewInvalid), "{asked:?}");
                assert_eq!(refused.detail("reason"), Some(&json!("binding-missing")));
            }
            assert_eq!(daemon.calls(), Vec::<Json>::new());
        });
    }

    #[test]
    fn answers_each_binding_on_its_own_one_failing_does_not_fail_the_others() {
        local(async {
            let invoke = answering(|method, _| match method {
                "runs.list" => Ok(json!({ "runs": [run(1, &json!({}))], "total": 1, "asOf": NOW })),
                "runs.get" => Err(OrreryError::new(ErrorCode::RunNotFound, "run x not found")),
                "items.list" => Err(OrreryError::new(ErrorCode::PlanNotFound, "plan 'x' not found")),
                "agents.list" => Err(ProtocolFault::new(ProtocolOnlyErrorCode::AuthForbidden, "not permitted").into()),
                "workflows.list" => Err(OrreryError::plain("the disk went away")),
                "plans.list" => Err(OrreryError::new(ErrorCode::RunState, "The daemon is closing")),
                _ => Ok(json!({})),
            });
            let reported = RefCell::new(BTreeSet::new());
            let data = bindings(json!({
                "runs": { "source": "runs.list" },
                "steps": { "source": "run.steps", "params": { "runId": "x" } },
                "items": { "source": "plan.items", "params": { "planId": "x" } },
                "agents": { "source": "agents.list" },
                "claims": { "source": "claims.list" },
                "workflows": { "source": "workflows.list" },
                "plans": { "source": "plans.list" },
                "newer": { "source": "runs.countByTime" },
                "badParams": { "source": "runs.list", "params": { "text": "free text" } },
                "idParams": { "source": "run.steps", "params": { "runId": "../../etc/passwd" } },
                "missingParams": { "source": "run.steps" },
            }));
            let results = resolve_ui_bindings(UiBindingsQuery {
                data: &data,
                bindings: None,
                invoke,
                permitted: &|method| Ok(method != "claims.list"),
                now: instant(NOW),
                recheck: None,
                report: Some(&|source, _| {
                    assert!(reported.borrow_mut().insert(source.to_owned()));
                }),
            })
            .await
            .unwrap();
            let states: Vec<(&str, &str)> = results
                .iter()
                .map(|(id, result)| (id.as_str(), state(result)))
                .collect();
            let expected = [
                ("runs", "ok"),
                ("steps", "not-found"),
                ("items", "not-found"),
                ("agents", "forbidden"),
                ("claims", "forbidden"),
                ("workflows", "unavailable"),
                ("plans", "unavailable"),
                ("newer", "unavailable"),
                ("badParams", "unavailable"),
                ("idParams", "unavailable"),
                ("missingParams", "unavailable"),
            ];
            assert_eq!(states, expected);
            let answered = to_value(&results);
            let forbidden = |permission: &str| json!({ "state": "forbidden", "permission": permission });
            assert_eq!(answered["agents"], forbidden("agents.read"));
            assert_eq!(answered["claims"], forbidden("runs.read"));
            // What failed for a reason the viewer is not shown is reported, and only that.
            let expected = ["plans.list", "workflows.list"].map(str::to_owned);
            assert_eq!(reported.into_inner(), BTreeSet::from(expected));
            for (id, result) in answered.as_object().unwrap() {
                assert!(UI_BINDING_RESULT_SCHEMA.accepts(result), "{id}");
            }
            // No refusal says anything about why: not the message, not the id.
            let text = stringify(&answered);
            for hidden in ["disk", "closing", "not found", "passwd"] {
                assert!(!text.contains(hidden), "{hidden}");
            }
        });
    }

    #[test]
    fn ends_the_whole_call_when_the_credential_stopped_being_valid_during_a_read_or_at_the_recheck() {
        local(async {
            for code in [ProtocolOnlyErrorCode::AuthInvalid, ProtocolOnlyErrorCode::AuthRequired] {
                let invoke = answering(move |method, _| {
                    if method == "agents.list" {
                        return Err(ProtocolFault::new(code, "invalid credentials").into());
                    }
                    Ok(json!({ "runs": [run(1, &json!({}))], "total": 1, "asOf": NOW }))
                });
                let data = bindings(json!({
                    "runs": { "source": "runs.list" },
                    "agents": { "source": "agents.list" },
                }));
                let refused = query_with(&data, &invoke, Options::default()).await.unwrap_err();
                assert_eq!(codes(&refused), code.as_str());
            }
            let daemon = runs_daemon(3, json!({}));
            let checks = Cell::new(0);
            let data = bindings(json!({
                "a": { "source": "runs.list" },
                "b": { "source": "runs.list", "params": { "roots": true } },
            }));
            let recheck = || {
                checks.set(checks.get() + 1);
                if checks.get() == 1 {
                    return Err(ProtocolFault::new(ProtocolOnlyErrorCode::AuthForbidden, "not permitted").into());
                }
                Ok(())
            };
            let options = Options {
                recheck: Some(&recheck),
                ..Options::default()
            };
            let refused = query_with(&data, &daemon.invoke, options).await.unwrap_err();
            assert_eq!(codes(&refused), "AUTH_FORBIDDEN");
            // Refused after the first binding's read: the second was never made.
            assert_eq!(daemon.calls().len(), 1);
        });
    }

    #[test]
    fn reads_once_what_two_bindings_share_and_resolves_every_window_against_one_instant() {
        local(async {
            let daemon = runs_daemon(10, json!({}));
            let data = json!({
                "byStatus": { "source": "runs.countByStatus", "params": { "createdWithin": "P1D" } },
                "byWorkflow": { "source": "runs.countByWorkflow", "params": { "createdWithin": "P1D" } },
                "again": { "source": "runs.countByStatus", "params": { "createdWithin": "P1D" } },
                "week": { "source": "runs.countByStatus", "params": { "createdWithin": "P7D" } },
            });
            query(data, &daemon.invoke).await;
            let from: Vec<Json> = daemon.calls().iter().map(|call| call["createdFrom"].clone()).collect();
            let expected = [
                json!(date::to_iso_string(instant(NOW) - 86_400_000)),
                json!(date::to_iso_string(instant(NOW) - 7 * 86_400_000)),
            ];
            assert_eq!(from, expected);
        });
    }

    #[test]
    fn answers_at_most_the_rows_a_binding_asked_for_never_more_than_the_catalogs_maximum() {
        local(async {
            let daemon = runs_daemon(300, json!({}));
            let data = json!({
                "some": { "source": "runs.list", "limit": 7 },
                "plenty": { "source": "runs.list", "limit": 100 },
                "byDefault": { "source": "runs.list", "params": { "roots": true } },
                "tooMany": { "source": "runs.list", "limit": 5000 },
            });
            let results = query(data, &daemon.invoke).await;
            let rows = |id: &str| ok(&results[id]).rows.as_ref().unwrap();
            assert_eq!((rows("some").total, rows("some").truncated), (300, true));
            assert_eq!(rows("some").items.len(), 7);
            assert_eq!(rows("plenty").items.len() as i64, UI_LIMITS.rows);
            assert_eq!(rows("byDefault").items.len() as i64, UI_LIMITS.rows_default);
            assert_eq!(rows("tooMany").items.len() as i64, UI_LIMITS.rows);
            // The over-asked binding is clamped to the same read as `plenty`, so the two share one call.
            let limits: Vec<Json> = daemon.calls().iter().map(|call| call["limit"].clone()).collect();
            assert_eq!(limits, [json!(7), json!(100), json!(50)]);
            // A source whose method has no limit is cut here, and says how many there were.
            let steps = answering(|_, _| {
                let step = |i| json!({ "id": format!("step_{i}"), "nodeId": format!("n{i}"), "status": "succeeded", "attempt": 1 });
                Ok(json!({ "steps": (0..180).map(step).collect::<Vec<_>>(), "asOf": NOW }))
            });
            let data = json!({ "steps": { "source": "run.steps", "params": { "runId": "run_1" }, "limit": 20 } });
            let cut = query(data, &steps).await;
            let cut = ok(&cut["steps"]).rows.as_ref().unwrap();
            assert_eq!((cut.total, cut.truncated, cut.items.len()), (180, true, 20));
            // The run the rows belong to is the one the result names (#2253), never the one the spec asked for.
            assert_eq!(cut.subject, None);
            let named = answering(|_, _| {
                let run = json!({ "id": "run_as_read", "workflowId": "as-read", "name": "not sent" });
                Ok(json!({ "run": run, "steps": [], "asOf": NOW }))
            });
            let data = json!({ "steps": { "source": "run.steps", "params": { "runId": "run_1" } } });
            let named = query(data, &named).await;
            assert_eq!(
                to_value(&ok(&named["steps"]).rows)["subject"],
                json!({ "idKind": "run", "id": "run_as_read", "workflowId": "as-read" })
            );
        });
    }

    #[test]
    fn counts_every_run_the_callers_list_answers_exact_past_a_page_by_the_lists_own_totals() {
        local(async {
            let small = runs_daemon(120, json!({}));
            let data = json!({ "s": { "source": "runs.countByStatus" } });
            let few = query(data.clone(), &small.invoke).await;
            let expected = json!([{ "status": "running", "count": 80 }, { "status": "failed", "count": 40 }]);
            assert_eq!(to_value(&ok(&few["s"]).groups)["items"], expected);
            assert_eq!(small.calls().len(), 1);

            let large = runs_daemon(1800, json!({}));
            let many = query(data, &large.invoke).await;
            let groups = to_value(&ok(&many["s"]).groups);
            assert_includes(&groups, json!({ "key": "status", "truncated": false }));
            let expected = json!([{ "status": "running", "count": 1200 }, { "status": "failed", "count": 600 }]);
            assert_eq!(groups["items"], expected);
            // One page, then one count per status: never a walk of the whole list.
            assert_eq!(large.calls().len(), 9);
            assert!(large.calls()[1..].iter().all(|call| call["limit"] == json!(1)));
        });
    }

    #[test]
    fn counts_by_workflow_over_the_callers_rows_the_top_twenty_and_says_when_it_stopped_early() {
        local(async {
            let some = runs_daemon(1800, json!({}));
            let top = query(json!({ "w": { "source": "runs.countByWorkflow" } }), &some.invoke).await;
            let top = ok(&top["w"]).groups.as_ref().unwrap();
            assert_eq!(top.items.len() as i64, UI_LIMITS.groups);
            assert_eq!(to_value(&top.items[0]), json!({ "workflowId": "wf-0", "count": 60 }));
            // Thirty workflows, twenty shown: the answer says groups were left out.
            assert!(top.truncated);
            assert_eq!(some.calls().len(), 4);

            let whole = runs_daemon(40, json!({}));
            let data = json!({ "w": { "source": "runs.countByWorkflow", "params": { "status": ["failed"] } } });
            let all = query(data, &whole.invoke).await;
            let all = to_value(&ok(&all["w"]).groups);
            assert_eq!(all["truncated"], json!(false));
            let counts = all["items"].as_array().unwrap().iter();
            assert_eq!(counts.map(|group| group["count"].as_i64().unwrap()).sum::<i64>(), 14);

            let huge = runs_daemon(6000, json!({}));
            let data = json!({ "w": { "source": "runs.countByWorkflow", "params": { "workflowId": "wf-1" } } });
            let capped = query(data, &huge.invoke).await;
            // The scan stops at its bound and the count says it is partial; it is never passed off as
            // whole.
            assert_eq!(huge.calls().len(), 10);
            assert!(ok(&capped["w"]).groups.as_ref().unwrap().truncated);
        });
    }

    fn wide() -> Json {
        json!({
            "workflowId": "w".repeat(300),
            "agentId": "a".repeat(300),
            "outcome": "o".repeat(300),
            "waitingOn": "x".repeat(300),
            "workflowVersion": "v".repeat(300),
            "error": { "code": "E".repeat(300) },
        })
    }

    #[test]
    fn keeps_a_binding_within_64_kib_by_leaving_rows_out_and_says_so() {
        local(async {
            let daemon = runs_daemon(100, wide());
            let data = json!({ "runs": { "source": "runs.list", "limit": 100 } });
            let results = query(data, &daemon.invoke).await;
            let result = ok(&results["runs"]);
            assert!(stringify(result).len() as i64 <= UI_DATA_LIMITS.binding_bytes);
            let rows = result.rows.as_ref().unwrap();
            assert!(rows.truncated);
            assert!(!rows.items.is_empty() && rows.items.len() < 100);
            assert_eq!(rows.total, 100);
            // Each cell was cut to the cell bound before the byte bound was reached for.
            let cell = &to_value(&rows.items[0])["workflowId"];
            assert_eq!(string::len(cell.as_str().unwrap()) as i64, UI_DATA_LIMITS.cell_chars);
        });
    }

    #[test]
    fn keeps_the_whole_result_within_256_kib_cutting_later_bindings_harder() {
        local(async {
            let daemon = runs_daemon(100, wide());
            let data: JsonObject = (0..UI_LIMITS.bindings)
                .map(|i| {
                    let binding =
                        json!({ "source": "runs.list", "limit": 100, "params": { "workflowId": format!("wf-{i}") } });
                    (format!("b{i}"), binding)
                })
                .collect();
            let results = query(Json::Object(data), &daemon.invoke).await;
            assert_eq!(results.len() as i64, UI_LIMITS.bindings);
            let envelope = json!({
                "viewId": "view_01JEXAMP1E0000000000000000",
                "revision": 1,
                "bindings": to_value(&results),
                "asOf": NOW,
            });
            assert!(stringify(&envelope).len() as i64 <= UI_DATA_LIMITS.result_bytes);
            assert!(results.values().filter(|result| state(result) == "ok").count() >= 4);
            // Whatever did not fit is marked: cut rows say truncated, and nothing is silently missing.
            for result in results.values() {
                match result {
                    UiBindingResult::Ok(answer) => assert!(answer.rows.as_ref().unwrap().truncated),
                    other => assert_eq!(state(other), "unavailable"),
                }
            }
        });
    }

    #[test]
    fn never_invents_a_result_with_nothing_in_it_answers_empty_shapes_not_guesses() {
        local(async {
            let data = json!({
                "runs": { "source": "runs.list" },
                "counts": { "source": "runs.countByStatus" },
                "slots": { "source": "agents.sessionSlots" },
                "schedule": { "source": "plan.schedule", "params": { "planId": "sso" } },
            });
            let results = query(data, &answering(|_, _| Ok(json!({ "asOf": "not a time" })))).await;
            let runs = to_value(&ok(&results["runs"]).rows);
            assert_includes(&runs, json!({ "items": [], "total": 0, "truncated": false }));
            assert!(ok(&results["counts"]).groups.as_ref().unwrap().items.is_empty());
            assert!(ok(&results["slots"]).record.as_ref().unwrap().values.is_empty());
            assert!(ok(&results["schedule"]).record.as_ref().unwrap().values.is_empty());
            assert!(ok(&results["schedule"]).groups.as_ref().unwrap().items.is_empty());
            // A method that gave no usable time is stamped with the daemon's own.
            assert_eq!(ok(&results["runs"]).as_of, NOW);
        });
    }
}

mod the_per_principal_rate_limit {
    use super::*;
    use pretty_assertions::assert_eq;

    fn limiter(calls_per_minute: Option<i64>, clock: &FakeClock) -> UiDataRateLimiter {
        UiDataRateLimiter::new(UiDataRateLimitOptions {
            calls_per_minute,
            now: Some(Rc::new(clock.clone())),
        })
    }

    fn wait(retry_after_ms: i64) -> Option<UiDataRetry> {
        Some(UiDataRetry { retry_after_ms })
    }

    #[test]
    fn allows_a_minutes_calls_at_once_then_one_as_each_second_passes_and_says_when_to_retry() {
        let clock = FakeClock::at(1_000_000);
        let limiter = limiter(None, &clock);
        for _ in 0..UI_DATA_LIMITS.calls_per_minute {
            assert_eq!(limiter.take("casey"), None);
        }
        assert_eq!(limiter.take("casey"), wait(1000));
        clock.advance(400);
        assert_eq!(limiter.take("casey"), wait(600));
        clock.advance(600);
        assert_eq!(limiter.take("casey"), None);
        assert_eq!(limiter.take("casey"), wait(1000));
        // A refusal spends nothing, and a full minute refills the whole bucket and no more.
        clock.advance(10 * 60_000);
        for _ in 0..UI_DATA_LIMITS.calls_per_minute {
            assert_eq!(limiter.take("casey"), None);
        }
        assert!(limiter.take("casey").is_some());
    }

    #[test]
    fn is_per_principal_and_a_clock_that_steps_back_takes_nothing_away() {
        let clock = FakeClock::at(1_000_000);
        let limiter = limiter(Some(2), &clock);
        assert_eq!(limiter.take("casey"), None);
        assert_eq!(limiter.take("casey"), None);
        assert_eq!(limiter.take("casey"), wait(30_000));
        assert_eq!(limiter.take("riley"), None);
        clock.advance(-60_000);
        assert_eq!(limiter.take("casey"), wait(30_000));
        assert_eq!(limiter.take("riley"), None);
        assert!(limiter.take("riley").is_some());
    }

    #[test]
    fn forgets_principals_whose_bucket_is_full_again_and_never_one_still_being_limited() {
        let clock = FakeClock::at(0);
        let limiter = limiter(Some(1), &clock);
        assert_eq!(limiter.take("held"), None);
        for i in 0..2000 {
            clock.advance(1);
            assert_eq!(limiter.take(&format!("p{i}")), None);
        }
        // Two seconds on, `held` is still inside its minute however many others came and went.
        assert_eq!(limiter.take("held"), wait(60_000 - 2000));
        clock.set(61_000);
        assert_eq!(limiter.take("held"), None);
    }
}
