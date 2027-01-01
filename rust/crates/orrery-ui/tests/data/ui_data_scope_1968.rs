//! packages/daemon/test/ui-data-scope-1968.test.ts
//!
//! #1968: a view never widens what its viewer can read. For every data source and every kind of
//! credential, the rows and counts `ui.data.query`'s resolvers answer are held to the caller's own
//! direct call to the source's method, through the same guard: never a row or a count the direct
//! call would not give. A source whose method the caller may not call is `forbidden` for that
//! binding only, and an object outside the caller's scope is `not-found`, exactly as a missing one.
//!
//! The matrix covers the sources of spec 1.1 too (#1976): the count over time, a plan's
//! dependencies and a workflow's nodes and edges.

use std::collections::{BTreeMap, BTreeSet};

use orrery_auth::principal::Principal;
use orrery_base::{Clock, Json, json};
use orrery_js::date;
use orrery_js::json::to_value;
use orrery_protocol::{
    DISPLAY_STATUSES, ITEM_CLASSIFICATIONS, UI_BINDING_RESULT_SCHEMA, UI_DATA_SOURCES, UiBindingResult, ui_data_source,
};
use orrery_testkit::local;

use crate::support::codes;
use crate::ui_data_fixture::Fixture;

/// A field at a dotted path; nothing there is null.
fn at<'a>(value: &'a Json, path: &str) -> &'a Json {
    path.split('.').fold(value, |value, key| &value[key])
}

#[track_caller]
fn list<'a>(value: &'a Json, path: &str) -> &'a [Json] {
    at(value, path).as_array().unwrap_or_else(|| panic!("no {path}"))
}

fn count(value: &Json) -> i64 {
    value.as_i64().unwrap()
}

/// One field of each row.
fn each<'a>(rows: &'a [Json], path: &str) -> Vec<&'a Json> {
    rows.iter().map(|row| at(row, path)).collect()
}

/// The id in each row's cell; null for a row without the cell.
fn ids<'a>(answer: &'a Json, field: &str) -> Vec<&'a Json> {
    let items = list(answer, "rows.items").iter();
    items.map(|row| &row[field]["id"]).collect()
}

type Counts<'a> = BTreeMap<&'a str, i64>;

fn tally<'a>(rows: &'a [Json], key: &str) -> Counts<'a> {
    let mut counts = Counts::new();
    for row in rows {
        *counts.entry(row[key].as_str().unwrap()).or_default() += 1;
    }
    counts
}

fn group_counts(answer: &Json) -> Counts<'_> {
    let key = at(answer, "groups.key").as_str().unwrap();
    let items = list(answer, "groups.items").iter();
    items
        .map(|group| (group[key].as_str().unwrap(), count(&group["count"])))
        .collect()
}

struct Case {
    source: &'static str,
    /// The binding, without its source.
    binding: Json,
    /// The caller's own call the answer is held to.
    direct: (&'static str, Json),
    /// Holds an `ok` answer to what the direct call returned.
    same: Box<dyn Fn(&Json, &Json)>,
}

fn case(
    source: &'static str,
    binding: Json,
    direct: (&'static str, Json),
    same: impl Fn(&Json, &Json) + 'static,
) -> Case {
    Case {
        source,
        binding,
        direct,
        same: Box::new(same),
    }
}

/// A rows source: the same objects in the same order as the direct call's rows, and its total.
fn rows(
    key: &'static str,
    id_field: &'static str,
    id_path: &'static str,
    total: Option<&'static str>,
) -> impl Fn(&Json, &Json) {
    move |answer, direct| {
        let models = list(direct, key);
        assert_eq!(ids(answer, id_field), each(models, id_path));
        let expected = total.map_or(json!(models.len()), |total| at(direct, total).clone());
        assert_eq!(answer["rows"]["total"], expected);
        assert_eq!(answer["rows"]["truncated"], json!(false));
    }
}

fn cases(f: &Fixture) -> Vec<Case> {
    let (sso, billing) = (&f.plans.sso, &f.plans.billing);
    // A day by the hour, ending at the end of the clock hour the fixture's clock stands in.
    let day_from = (f.clock.now() / 3_600_000 + 1) * 3_600_000 - 86_400_000;
    vec![
        case(
            "runs.list",
            json!({}),
            ("runs.list", json!({ "limit": 50 })),
            rows("runs", "run", "id", Some("total")),
        ),
        case(
            "runs.list",
            json!({ "params": { "status": ["waiting"], "roots": true, "workflowId": "other" }, "limit": 2 }),
            (
                "runs.list",
                json!({ "status": ["waiting"], "roots": true, "workflowId": "other", "limit": 2 }),
            ),
            |answer, direct| {
                assert_eq!(ids(answer, "run"), each(list(direct, "runs"), "id"));
                assert_eq!(answer["rows"]["total"], direct["total"]);
            },
        ),
        case(
            "runs.countByStatus",
            json!({}),
            ("runs.list", json!({ "limit": 500 })),
            |answer, direct| {
                let counted = tally(list(direct, "runs"), "status");
                assert_eq!(group_counts(answer), counted);
                let in_order: Vec<&str> = DISPLAY_STATUSES
                    .iter()
                    .copied()
                    .filter(|status| counted.contains_key(status))
                    .collect();
                assert_eq!(each(list(answer, "groups.items"), "status"), in_order);
            },
        ),
        case(
            "runs.countByWorkflow",
            json!({ "params": { "status": ["waiting", "failed"] } }),
            ("runs.list", json!({ "status": ["waiting", "failed"], "limit": 500 })),
            |answer, direct| assert_eq!(group_counts(answer), tally(list(direct, "runs"), "workflowId")),
        ),
        case(
            "run.steps",
            json!({ "params": { "runId": f.runs.alice } }),
            ("runs.get", json!({ "runId": f.runs.alice })),
            rows("steps", "step", "id", None),
        ),
        case(
            "run.steps",
            json!({ "params": { "runId": f.runs.legacy } }),
            ("runs.get", json!({ "runId": f.runs.legacy })),
            rows("steps", "step", "id", None),
        ),
        case(
            "inputs.list",
            json!({}),
            ("inputs.list", json!({})),
            |answer, direct| {
                rows("inputs", "gate", "id", None)(answer, direct);
                assert_eq!(ids(answer, "run"), each(list(direct, "inputs"), "runId"));
            },
        ),
        case(
            "inputs.list",
            json!({ "params": { "runId": f.runs.bob, "kind": ["decision"] } }),
            ("inputs.list", json!({ "runId": f.runs.bob, "kind": ["decision"] })),
            rows("inputs", "gate", "id", None),
        ),
        case(
            "agents.list",
            json!({}),
            ("agents.list", json!({})),
            rows("agents", "agent", "id", None),
        ),
        case(
            "agents.sessionSlots",
            json!({}),
            ("agents.list", json!({})),
            |answer, direct| {
                let slots = &direct["sessionSlots"];
                let mut expected = json!({});
                for (field, path) in [
                    ("inUse", "inUse.total"),
                    ("queued", "queued"),
                    ("max", "limits.maxAgentSessions"),
                ] {
                    if !at(slots, path).is_null() {
                        expected[field] = at(slots, path).clone();
                    }
                }
                assert_eq!(answer["record"]["values"], expected);
            },
        ),
        case(
            "claims.list",
            json!({}),
            ("claims.list", json!({})),
            |answer, direct| {
                rows("claims", "workItem", "workItemId", None)(answer, direct);
                assert_eq!(ids(answer, "run"), each(list(direct, "claims"), "owner.runId"));
            },
        ),
        case(
            "plans.list",
            json!({}),
            ("plans.list", json!({})),
            rows("plans", "plan", "id", None),
        ),
        case(
            "plan.items",
            json!({ "params": { "planId": sso } }),
            ("items.list", json!({ "planId": sso, "limit": 50 })),
            |answer, direct| {
                rows("items", "item", "id", Some("total"))(answer, direct);
                // A claim's run is shown only where the direct call shows it.
                assert_eq!(ids(answer, "claimRun"), each(list(direct, "items"), "claim.runId"));
            },
        ),
        case(
            "plan.items",
            json!({ "params": { "planId": billing, "status": ["pending", "ready"] } }),
            (
                "items.list",
                json!({ "planId": billing, "status": ["pending", "ready"], "limit": 50 }),
            ),
            rows("items", "item", "id", Some("total")),
        ),
        case(
            "plan.schedule",
            json!({ "params": { "planId": "sso" } }),
            ("schedule.get", json!({ "planId": "sso" })),
            |answer, direct| {
                let (schedule, values) = (&direct["schedule"], &answer["record"]["values"]);
                let sizes = ITEM_CLASSIFICATIONS.iter();
                let sizes: Counts<'_> = sizes.map(|name| (*name, list(schedule, name).len() as i64)).collect();
                for (name, size) in &sizes {
                    assert_eq!(values[name], json!(size), "{name}");
                }
                let some = sizes.into_iter().filter(|(_, size)| *size > 0).collect();
                assert_eq!(group_counts(answer), some);
                assert_eq!(&values["openRisks"], at(schedule, "risk.open"));
                assert_eq!(values["openDecisions"], json!(list(schedule, "openDecisions").len()));
            },
        ),
        case(
            "plan.schedule",
            json!({ "params": { "planId": billing } }),
            ("schedule.get", json!({ "planId": billing })),
            |answer, direct| {
                let ready = list(direct, "schedule.ready").len();
                assert_eq!(answer["record"]["values"]["ready"], json!(ready));
            },
        ),
        case(
            "workflows.list",
            json!({}),
            ("workflows.list", json!({})),
            rows("workflows", "workflow", "id", None),
        ),
        // ---- spec 1.1 (#1976)
        case(
            "runs.countByTime",
            json!({ "params": { "window": "P1D" } }),
            (
                "runs.list",
                json!({ "createdFrom": date::to_iso_string(day_from), "limit": 500 }),
            ),
            |answer, direct| {
                let runs = list(direct, "runs");
                let buckets = list(answer, "rows.items");
                assert_eq!(buckets.len(), 24);
                assert_eq!(answer["rows"]["truncated"], json!(false));
                // Every bucket is the caller's own rows in that hour, in total and status by status.
                for bucket in buckets {
                    let within = bucket["start"].as_str().unwrap()..bucket["end"].as_str().unwrap();
                    let inside: Vec<&Json> = runs
                        .iter()
                        .filter(|run| within.contains(&run["createdAt"].as_str().unwrap()))
                        .collect();
                    assert_eq!(bucket["total"], json!(inside.len()));
                    for status in DISPLAY_STATUSES {
                        let held = inside.iter().filter(|run| run["status"] == *status).count();
                        assert_eq!(bucket[status], json!(held), "{status}");
                    }
                }
                let sum: i64 = buckets.iter().map(|bucket| count(&bucket["total"])).sum();
                assert_eq!(json!(sum), direct["total"]);
            },
        ),
        case(
            "runs.countByTime",
            json!({ "params": { "window": "P7D", "by": "finished", "workflowId": "other" } }),
            ("runs.list", json!({ "workflowId": "other", "limit": 500 })),
            |answer, direct| {
                let mut finished = list(direct, "runs").to_vec();
                finished.retain(|run| !run["finishedAt"].is_null());
                let buckets = list(answer, "rows.items");
                assert_eq!(buckets.len(), 7);
                let sum: i64 = buckets.iter().map(|bucket| count(&bucket["total"])).sum();
                assert_eq!(sum, finished.len() as i64);
                let succeeded = finished.iter().filter(|run| run["status"] == "succeeded").count();
                assert_eq!(buckets[6]["succeeded"], json!(succeeded));
            },
        ),
        case(
            "plan.dependencies",
            json!({ "params": { "planId": sso } }),
            ("dependencies.list", json!({ "planId": sso })),
            |answer, direct| {
                rows("dependencies", "from", "from", None)(answer, direct);
                let models = list(direct, "dependencies");
                assert_eq!(ids(answer, "to"), each(models, "target.workItemId"));
                let states = each(list(answer, "rows.items"), "state");
                assert_eq!(states, each(models, "evaluation.state"));
            },
        ),
        case(
            "plan.dependencies",
            json!({ "params": { "planId": "billing", "status": ["open"] } }),
            ("dependencies.list", json!({ "planId": "billing", "status": ["open"] })),
            rows("dependencies", "from", "from", None),
        ),
        case(
            "workflow.nodes",
            json!({ "params": { "workflowId": "gated" } }),
            ("workflows.get", json!({ "id": "gated" })),
            |answer, direct| {
                let (items, nodes) = (list(answer, "rows.items"), list(direct, "workflow.nodes"));
                assert_eq!(each(items, "node"), each(nodes, "id"));
                assert_eq!(each(items, "type"), each(nodes, "type"));
                assert_eq!(answer["rows"]["total"], json!(nodes.len()));
            },
        ),
        case(
            "workflow.edges",
            json!({ "params": { "workflowId": "other" } }),
            ("workflows.get", json!({ "id": "other" })),
            |answer, direct| {
                let edges = list(direct, "workflow.edges").iter();
                let edges: Vec<Json> = edges
                    .map(|edge| json!({ "from": edge["from"], "to": edge["to"] }))
                    .collect();
                assert_eq!(list(answer, "rows.items"), edges);
            },
        ),
    ]
}

/// `{ ...binding, source }`.
fn bound(source: &str, mut binding: Json) -> Json {
    binding["source"] = json!(source);
    binding
}

mod every_source_answers_what_the_callers_own_direct_call_answers {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn covers_every_source_in_the_catalog() {
        local(async {
            let covered: BTreeSet<&str> = cases(&Fixture::new().await).iter().map(|case| case.source).collect();
            assert_eq!(covered, UI_DATA_SOURCES.iter().map(|source| source.id).collect());
        });
    }

    /// `as %s`, each `<source> #<index>` in turn.
    async fn holds_for(who: impl Fn(&Fixture) -> Principal) {
        let f = Fixture::new().await;
        let who = who(&f);
        for (index, case) in cases(&f).into_iter().enumerate() {
            let (name, source) = (
                format!("{} #{index}", case.source),
                ui_data_source(case.source).unwrap(),
            );
            let (method, params) = case.direct;
            let direct = f.call(&who, method, params).await;
            let audited = f.audit.records.borrow().len();
            let answer = to_value(&f.one(&who, bound(case.source, case.binding)).await);
            assert!(UI_BINDING_RESULT_SCHEMA.safe_parse(&answer).is_ok(), "{name}");
            match direct.map_err(|error| codes(&error)) {
                Err(refused) if refused == "AUTH_FORBIDDEN" => {
                    let forbidden = json!({ "state": "forbidden", "permission": source.permission });
                    assert_eq!(answer, forbidden, "{name}");
                    // Decided before the call: a view the viewer cannot fill writes no denial of its own.
                    assert_eq!(f.audit.records.borrow().len(), audited, "{name}");
                }
                Err(refused) => {
                    let not_found = ["RUN_NOT_FOUND", "PLAN_NOT_FOUND", "WORKFLOW_NOT_FOUND"];
                    assert!(not_found.contains(&refused.as_str()), "{name}: {refused}");
                    assert_eq!(answer, json!({ "state": "not-found" }), "{name}");
                }
                Ok(direct) => {
                    assert_eq!(answer["state"], "ok", "{name}");
                    assert_eq!(answer["refreshOn"], json!(source.refresh_on), "{name}");
                    assert_eq!(answer["asOf"], direct["asOf"], "{name}");
                    // Shown with a failure in what follows.
                    println!("{name}");
                    (case.same)(&answer, &direct);
                }
            }
        }
    }

    macro_rules! as_each {
        ($($test:ident: $who:ident,)*) => {
            $(#[test]
            fn $test() {
                local(holds_for(|f| f.principals.$who.clone()));
            })*
        };
    }

    as_each! {
        as_owner: owner,
        as_operator: operator,
        as_viewer: viewer,
        as_client: client,
        as_workflow_scoped: workflow_scoped,
        as_owned_runs: owned_runs,
        as_plan_scoped: plan_scoped,
        as_runs_only: runs_only,
        as_nothing: nothing,
    }
}

mod what_each_kind_of_credential_sees_through_a_view {
    use super::*;
    use pretty_assertions::assert_eq;

    /// The ids of an answer's runs, sorted; what it says instead when it is not `ok`.
    #[track_caller]
    fn run_ids(answer: &UiBindingResult) -> Vec<String> {
        let answer = to_value(answer);
        assert_eq!(answer["state"], "ok");
        let mut runs: Vec<String> = ids(&answer, "run")
            .iter()
            .map(|id| id.as_str().unwrap().to_owned())
            .collect();
        runs.sort();
        runs
    }

    fn sorted<const N: usize>(runs: [&String; N]) -> Vec<String> {
        let mut runs: Vec<String> = runs.into_iter().cloned().collect();
        runs.sort();
        runs
    }

    #[track_caller]
    fn counts(answer: &UiBindingResult, expected: Json) {
        let answer = to_value(answer);
        assert_eq!(answer["state"], "ok");
        assert_eq!(json!(group_counts(&answer)), sorted_keys(expected));
    }

    /// Counts are compared whatever order they were written in.
    fn sorted_keys(counts: Json) -> Json {
        let counts: BTreeMap<String, Json> = counts.as_object().unwrap().clone().into_iter().collect();
        json!(counts)
    }

    fn of(source: &str) -> Json {
        json!({ "source": source })
    }

    #[test]
    fn an_owned_runs_credential_sees_its_own_runs_in_rows_and_in_every_count() {
        local(async {
            let f = Fixture::new().await;
            let (p, runs) = (&f.principals, &f.runs);
            let mine = sorted([&runs.alice, &runs.alice_other, &runs.alice_failed]);
            assert_eq!(run_ids(&f.one(&p.client, of("runs.list")).await), mine);
            counts(
                &f.one(&p.client, of("runs.countByStatus")).await,
                json!({ "waiting": 2, "failed": 1 }),
            );
            counts(
                &f.one(&p.client, of("runs.countByWorkflow")).await,
                json!({ "gated": 2, "other": 1 }),
            );
            let bobs = run_ids(&f.one(&p.owned_runs, of("runs.list")).await);
            assert_eq!(bobs, sorted([&runs.bob, &runs.bob_done]));
            counts(
                &f.one(&p.owned_runs, of("runs.countByStatus")).await,
                json!({ "waiting": 1, "succeeded": 1 }),
            );
            counts(
                &f.one(&p.owner, of("runs.countByStatus")).await,
                json!({ "waiting": 4, "succeeded": 1, "failed": 1 }),
            );
            // Open inputs and claims follow the runs.
            let inputs = run_ids(&f.one(&p.client, of("inputs.list")).await);
            assert_eq!(inputs, sorted([&runs.alice, &runs.alice_other]));
            let claims = run_ids(&f.one(&p.client, of("claims.list")).await);
            assert_eq!(claims, std::slice::from_ref(&runs.alice));
            let claims = run_ids(&f.one(&p.owned_runs, of("claims.list")).await);
            assert_eq!(claims, std::slice::from_ref(&runs.bob));
        });
    }

    #[test]
    fn a_workflow_scoped_credential_sees_that_workflows_runs_only() {
        local(async {
            let f = Fixture::new().await;
            let (who, runs) = (&f.principals.workflow_scoped, &f.runs);
            let seen = run_ids(&f.one(who, of("runs.list")).await);
            assert_eq!(seen, sorted([&runs.alice, &runs.bob, &runs.alice_failed]));
            counts(&f.one(who, of("runs.countByWorkflow")).await, json!({ "gated": 3 }));
            counts(
                &f.one(who, of("runs.countByStatus")).await,
                json!({ "waiting": 2, "failed": 1 }),
            );
        });
    }

    const NO_RUN: &str = "run_01JNOTTHERE000000000000000";

    #[test]
    fn a_run_outside_the_callers_scope_is_not_found_exactly_as_a_run_that_does_not_exist() {
        local(async {
            let f = Fixture::new().await;
            let p = &f.principals;
            let steps = async |who: &Principal, run_id: &str| {
                let binding = json!({ "source": "run.steps", "params": { "runId": run_id } });
                to_value(&f.one(who, binding).await)
            };
            let missing = steps(&p.client, NO_RUN).await;
            assert_eq!(missing, json!({ "state": "not-found" }));
            assert_eq!(steps(&p.client, &f.runs.bob).await, missing);
            assert_eq!(steps(&p.client, &f.runs.legacy).await, missing);
            assert_eq!(steps(&p.workflow_scoped, &f.runs.alice_other).await, missing);
            assert_eq!(steps(&p.owner, &f.runs.bob).await["state"], "ok");
            assert_eq!(steps(&p.client, &f.runs.alice).await["state"], "ok");
            // A filter that names a hidden run answers nothing, never the hidden run's inputs or claims.
            for source in ["inputs.list", "claims.list"] {
                let filtered = async |run_id: &str| {
                    let binding = json!({ "source": source, "params": { "runId": run_id } });
                    to_value(&f.one(&p.client, binding).await)
                };
                let (hidden, absent) = (filtered(&f.runs.bob).await, filtered(NO_RUN).await);
                if absent["state"] == "ok" {
                    assert_eq!(hidden["rows"]["items"], json!([]), "{source}");
                } else {
                    assert_eq!(hidden, absent, "{source}");
                }
            }
        });
    }

    #[test]
    fn a_plan_outside_the_callers_scope_is_not_found_exactly_as_a_plan_that_does_not_exist() {
        local(async {
            let f = Fixture::new().await;
            let (scoped, owner) = (&f.principals.plan_scoped, &f.principals.owner);
            let read = async |who: &Principal, source: &str, plan_id: &str| {
                let binding = json!({ "source": source, "params": { "planId": plan_id } });
                to_value(&f.one(who, binding).await)
            };
            let missing = read(scoped, "plan.items", "nope").await;
            assert_eq!(missing, json!({ "state": "not-found" }));
            assert_eq!(read(scoped, "plan.items", &f.plans.billing).await, missing);
            assert_eq!(read(scoped, "plan.items", "billing").await, missing);
            assert_eq!(
                read(scoped, "plan.schedule", &f.plans.billing).await,
                read(scoped, "plan.schedule", "nope").await
            );
            assert_eq!(read(owner, "plan.items", &f.plans.billing).await["state"], "ok");
            let plans = to_value(&f.one(scoped, of("plans.list")).await);
            assert_eq!(each(list(&plans, "rows.items"), "key"), ["sso"]);
            // A claim held by somebody else's run is not shown on the plan-scoped caller's items.
            let mine = read(scoped, "plan.items", "sso").await;
            assert_eq!(mine["state"], "ok");
            let mut shown = ids(&mine, "claimRun");
            shown.retain(|run| !run.is_null());
            assert_eq!(shown, [&json!(f.runs.alice)]);
        });
    }

    #[test]
    fn a_missing_permission_is_forbidden_for_that_binding_only() {
        local(async {
            let f = Fixture::new().await;
            let who = &f.principals.runs_only;
            let data = json!({
                "runs": { "source": "runs.list" },
                "agents": { "source": "agents.list" },
                "slots": { "source": "agents.sessionSlots" },
                "plans": { "source": "plans.list" },
                "items": { "source": "plan.items", "params": { "planId": "sso" } },
                "workflows": { "source": "workflows.list" },
                "waiting": { "source": "inputs.list" },
            });
            let results = f.query(who, data).await.results;
            let states: Vec<(&str, &str)> = results
                .iter()
                .map(|(id, result)| (id.as_str(), result.state()))
                .collect();
            let expected = [
                ("runs", "ok"),
                ("agents", "forbidden"),
                ("slots", "forbidden"),
                ("plans", "forbidden"),
                ("items", "forbidden"),
                ("workflows", "forbidden"),
                ("waiting", "ok"),
            ];
            assert_eq!(states, expected);
            let forbidden = |permission: &str| json!({ "state": "forbidden", "permission": permission });
            assert_eq!(to_value(&results["agents"]), forbidden("agents.read"));
            assert_eq!(to_value(&results["items"]), forbidden("plan.read"));
            // A plan it may not read is forbidden, not not-found: it learns nothing about which plans exist.
            let binding = json!({ "source": "plan.items", "params": { "planId": "nope" } });
            assert_eq!(to_value(&f.one(who, binding).await), forbidden("plan.read"));
            let data = json!({ "runs": { "source": "runs.list" }, "agents": { "source": "agents.list" } });
            let nothing = f.query(&f.principals.nothing, data).await;
            let expected = json!({ "runs": forbidden("runs.read"), "agents": forbidden("agents.read") });
            assert_eq!(to_value(&nothing.results), expected);
            assert!(nothing.calls.is_empty());
        });
    }

    #[test]
    fn resolves_a_relative_window_against_the_daemons_clock_and_only_from_the_fixed_set() {
        local(async {
            let f = Fixture::new().await;
            let owner = &f.principals.owner;
            let hour = json!({ "source": "runs.list", "params": { "createdWithin": "PT1H" } });
            // The fixture's runs were created a minute apart; its clock stands at the last one.
            let within = f.query(owner, json!({ "recent": hour })).await;
            let params = &within.calls[0].1;
            assert_eq!(params["createdFrom"], date::to_iso_string(f.clock.now() - 3_600_000));
            assert!(params.get("createdWithin").is_none());
            assert_eq!(run_ids(&within.results["recent"]).len(), 6);
            f.clock.advance(3_600_000 - 2 * 60_000);
            let later = run_ids(&f.one(owner, hour).await);
            let runs = &f.runs;
            assert_eq!(later, sorted([&runs.legacy, &runs.alice_failed, &runs.bob_done]));
            let week = json!({ "source": "runs.countByStatus", "params": { "createdWithin": "P7D" } });
            counts(
                &f.one(owner, week).await,
                json!({ "waiting": 4, "succeeded": 1, "failed": 1 }),
            );
            // A window or a filter the catalog does not list never reaches a method.
            for params in [
                json!({ "createdWithin": "PT5M" }),
                json!({ "createdFrom": "2020-01-01T00:00:00Z" }),
                json!({ "text": "x" }),
                json!({ "limit": 500 }),
            ] {
                let data = json!({ "b": { "source": "runs.list", "params": params } });
                let refused = f.query(owner, data).await;
                assert_eq!(to_value(&refused.results["b"]), json!({ "state": "unavailable" }));
                assert!(refused.calls.is_empty());
            }
        });
    }
}
