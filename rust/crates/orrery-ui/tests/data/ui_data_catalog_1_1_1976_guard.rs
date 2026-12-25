//! packages/daemon/test/ui-data-catalog-1-1-1976.test.ts, "the sources of spec 1.1 behind the real
//! guard (#1976)": over the fixture. What needs no store is in `ui_data_catalog_1_1_1976`.

use orrery_auth::principal::Principal;
use orrery_base::{Json, json};
use orrery_js::json::{stringify, to_value};
use orrery_protocol::DISPLAY_STATUSES;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::ui_data_fixture::{Fixture, canaries};

async fn one(f: &Fixture, who: &Principal, source: &str, params: Json) -> Json {
    let binding = json!({ "source": source, "params": params });
    to_value(&f.one(who, binding).await)
}

/// The rows of an `ok` answer.
#[track_caller]
fn items(answer: &Json) -> &[Json] {
    assert_eq!(answer["state"], "ok", "{answer:#}");
    answer["rows"]["items"].as_array().unwrap()
}

#[test]
fn counts_over_time_only_the_runs_the_callers_own_list_answers() {
    local(async {
        let f = Fixture::new().await;
        let p = &f.principals;
        let sum = async |who: &Principal, more: Json| {
            let mut params = json!({ "window": "P1D" });
            params
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            let answer = one(&f, who, "runs.countByTime", params).await;
            let mut all = json!({});
            for status in ["total"].iter().chain(DISPLAY_STATUSES) {
                let counted = items(&answer).iter().map(|bucket| bucket[status].as_i64().unwrap());
                match counted.sum::<i64>() {
                    0 => {}
                    sum => all[status] = json!(sum),
                }
            }
            all
        };
        let finished = || json!({ "by": "finished" });
        assert_eq!(
            sum(&p.owner, json!({})).await,
            json!({ "total": 6, "waiting": 4, "succeeded": 1, "failed": 1 })
        );
        assert_eq!(
            sum(&p.client, json!({})).await,
            json!({ "total": 3, "waiting": 2, "failed": 1 })
        );
        assert_eq!(
            sum(&p.owned_runs, json!({})).await,
            json!({ "total": 2, "waiting": 1, "succeeded": 1 })
        );
        assert_eq!(
            sum(&p.workflow_scoped, json!({})).await,
            json!({ "total": 3, "waiting": 2, "failed": 1 })
        );
        assert_eq!(
            sum(&p.owner, finished()).await,
            json!({ "total": 2, "succeeded": 1, "failed": 1 })
        );
        assert_eq!(sum(&p.client, finished()).await, json!({ "total": 1, "failed": 1 }));
        // A filter that names somebody else's workflow or item answers zeros, never their runs.
        let elsewhere = sum(&p.workflow_scoped, json!({ "workflowId": "other" })).await;
        assert_eq!(elsewhere, json!({}));
    });
}

#[test]
fn a_workflow_outside_the_callers_scope_is_not_found_exactly_as_one_that_does_not_exist() {
    local(async {
        let f = Fixture::new().await;
        let (scoped, owner) = (&f.principals.workflow_scoped, &f.principals.owner);
        for source in ["workflow.nodes", "workflow.edges"] {
            let read = async |who: &Principal, id: &str| one(&f, who, source, json!({ "workflowId": id })).await;
            let missing = read(scoped, "nope").await;
            assert_eq!(missing, json!({ "state": "not-found" }));
            assert_eq!(read(scoped, "other").await, missing);
            assert_eq!(read(scoped, "gated").await["state"], "ok");
            assert_eq!(read(owner, "other").await["state"], "ok");
            assert_eq!(read(owner, "nope").await, missing);
        }
    });
}

#[test]
fn a_plan_outside_the_callers_scope_is_not_found_exactly_as_one_that_does_not_exist() {
    local(async {
        let f = Fixture::new().await;
        let (scoped, owner) = (&f.principals.plan_scoped, &f.principals.owner);
        let deps = async |who: &Principal, id: &str| one(&f, who, "plan.dependencies", json!({ "planId": id })).await;
        let missing = deps(scoped, "nope").await;
        assert_eq!(missing, json!({ "state": "not-found" }));
        assert_eq!(deps(scoped, "billing").await, missing);
        assert_eq!(deps(scoped, &f.plans.billing).await, missing);
        assert_eq!(deps(scoped, "sso").await["state"], "ok");
        assert_eq!(deps(owner, "billing").await["state"], "ok");
    });
}

#[test]
fn a_missing_permission_is_forbidden_for_that_binding_only_and_nothing_is_read() {
    local(async {
        let f = Fixture::new().await;
        let who = &f.principals.runs_only;
        let data = json!({
            "perDay": { "source": "runs.countByTime", "params": { "window": "P7D" } },
            "deps": { "source": "plan.dependencies", "params": { "planId": "sso" } },
            "nodes": { "source": "workflow.nodes", "params": { "workflowId": "gated" } },
            "edges": { "source": "workflow.edges", "params": { "workflowId": "gated" } },
        });
        let answered = f.query(who, data).await;
        assert_includes(
            &answered.results,
            json!({
                "perDay": { "state": "ok" },
                "deps": { "state": "forbidden", "permission": "plan.read" },
                "nodes": { "state": "forbidden", "permission": "workflows.read" },
                "edges": { "state": "forbidden", "permission": "workflows.read" },
            }),
        );
        let called: Vec<&str> = answered.calls.iter().map(|(method, _)| method.as_str()).collect();
        assert_eq!(called, ["runs.list"]);
        // It learns nothing about which plans or workflows exist.
        let nowhere = one(&f, who, "workflow.nodes", json!({ "workflowId": "nope" })).await;
        assert_eq!(nowhere, to_value(&answered.results["nodes"]));
    });
}

#[test]
fn reads_one_workflow_once_for_its_nodes_and_its_edges_and_answers_the_top_level_graph_by_allowlist() {
    local(async {
        let f = Fixture::new().await;
        let owner = &f.principals.owner;
        let data = json!({
            "nodes": { "source": "workflow.nodes", "params": { "workflowId": "gated" } },
            "edges": { "source": "workflow.edges", "params": { "workflowId": "gated" } },
        });
        let answered = f.query(owner, data).await;
        assert_eq!(answered.calls, [("workflows.get".to_owned(), json!({ "id": "gated" }))]);
        let results = to_value(&answered.results);
        // Whose nodes these are (#2253), once and from the workflow read; an edge needs no address.
        let subject = json!({ "idKind": "workflow", "id": "gated" });
        assert_eq!(results["nodes"]["rows"]["subject"], subject);
        assert_eq!(results["edges"]["rows"].get("subject"), None);
        let nodes = json!([
            { "node": "s", "type": "start" },
            { "node": "gate", "type": "gate", "name": "Ship it" },
            { "node": "shipped", "type": "end" },
            { "node": "held", "type": "end" },
        ]);
        assert_eq!(json!(items(&results["nodes"])), nodes);
        let edges = json!([
            { "from": "s", "to": "gate" },
            { "from": "gate", "to": "shipped" },
            { "from": "gate", "to": "held" },
        ]);
        assert_eq!(json!(items(&results["edges"])), edges);
        // The question, the description, the condition, the label and the vars are in the direct read,
        // and not here.
        let direct = f.call(owner, "workflows.get", json!({ "id": "gated" })).await.unwrap();
        let (direct, answered) = (stringify(&direct), stringify(&results));
        for hidden in [
            canaries::NODE_DESCRIPTION,
            canaries::EDGE_LABEL,
            canaries::WORKFLOW_VAR,
            "choice ==",
            "Ship gated?",
        ] {
            assert!(direct.contains(hidden), "{hidden}");
            assert!(!answered.contains(hidden), "{hidden}");
        }
    });
}

#[test]
fn answers_a_plans_dependencies_as_edges_both_ends_what_kind_the_live_state_and_no_prose() {
    local(async {
        let f = Fixture::new().await;
        let owner = &f.principals.owner;
        let params = || json!({ "planId": f.plans.sso });
        let answer = one(&f, owner, "plan.dependencies", params()).await;
        let by_kind = |kind: &str| -> Vec<Json> {
            let rows = items(&answer).iter().filter(|row| row["targetKind"] == kind);
            rows.cloned().collect()
        };
        assert_eq!(items(&answer).len(), 2);
        let mut on_items = by_kind("work-item");
        // `expect.any(String)`
        let updated = on_items[0].as_object_mut().unwrap().shift_remove("updatedAt").unwrap();
        assert!(updated.is_string());
        let expected = json!({
            "from": { "id": f.items["auth-ui"], "name": "auth-ui" },
            "to": { "id": f.items["auth-api"], "name": "auth-api" },
            "targetKind": "work-item",
            "type": "blocks",
            "requiredBy": "start",
            "status": "open",
            "state": "waiting",
        });
        assert_eq!(on_items, [expected]);
        // A decision is not a work item: the edge says what kind it is and has no `to`.
        let on_decisions = by_kind("decision");
        let from = json!({ "id": f.items["auth-store"], "name": "auth-store" });
        assert_includes(&on_decisions, json!([{ "from": from, "state": "waiting" }]));
        assert!(on_decisions[0].get("to").is_none());
        let direct = f.call(owner, "dependencies.list", params()).await.unwrap();
        assert!(stringify(&direct).contains(canaries::DEPENDENCY_RATIONALE));
        let answered = stringify(&answer);
        for prose in ["CANARY", "waiting for", "datastore"] {
            assert!(!answered.contains(prose), "{prose}");
        }
        // A status filter is the method's own.
        let params = json!({ "planId": "sso", "status": ["satisfied"] });
        assert!(items(&one(&f, owner, "plan.dependencies", params).await).is_empty());
    });
}
