//! The agents, plans, planItems and schedule collections of the operator reads (#1882, protocol 2.84):
//! bounded, cursor-signed and scope-filtered like the collections before them, and refused while the
//! flag is off. From the second half of packages/daemon/test/operator-coordinator-reads-1882.test.ts.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_auth::principal::{Grant, Permission, Principal, PrincipalKind, ResourceScope, RunScope};
use orrery_base::{Json, OrreryError, Result, json};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_plan::fixture::PlanFixture;
use orrery_protocol::generated::operator_reads::OperatorDiscoveryProtocol;
use orrery_protocol::{OperatorTarget, wire_error};
use orrery_reads::PlanModel;
use orrery_reads::operator_read_model::{AllowsRun, OperatorCollections, OperatorReadModel, OperatorReadOptions};
use orrery_reads::operator_workspace_collections::{ListAgents, operator_agent_collections, operator_plan_collections};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::ReadOnly;

const WORKSPACE: &str = "a05d4634-3cb0-451c-b0ba-6255ac03bf89";
const INSTANCE: &str = "030ed95f-f03c-49c0-a3ae-8c932c508311";

fn principal(id: &str, runs: RunScope, permissions: &[Permission]) -> Principal {
    Principal {
        id: id.to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some(format!("{id}-credential")),
        scope: ResourceScope {
            runs,
            workflows: Grant::All,
            plans: None,
        },
        permissions: permissions.iter().copied().collect(),
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

fn owner() -> Principal {
    use Permission::{AgentsRead, ArtifactsRead, PlanRead, RunsRead, WorkflowsRead};
    let permissions = [RunsRead, ArtifactsRead, WorkflowsRead, PlanRead, AgentsRead];
    principal("owner", RunScope::All, &permissions)
}

/// The client preset's shape: its own runs only, and no workspace grant.
fn client() -> Principal {
    use Permission::{ArtifactsRead, InputsAnswer, RunsRead, RunsStart, WorkflowsRead};
    let permissions = [RunsRead, ArtifactsRead, WorkflowsRead, RunsStart, InputsAnswer];
    principal("client", RunScope::Owned, &permissions)
}

/// The owner of a credential that names the plans it may read (#366).
fn of_plans(plans: &[&str]) -> Principal {
    let mut principal = owner();
    principal.scope.plans = Some(Grant::Only(plans.iter().map(|plan| (*plan).to_owned()).collect()));
    principal
}

/// A caller limited to its own runs started none of those that a test here names.
fn allows_run() -> AllowsRun {
    Rc::new(|principal, _| {
        let all = principal.scope.runs == RunScope::All;
        Box::pin(async move { Ok(all) })
    })
}

fn model(principal: Principal, collections: OperatorCollections, coordinator_reads: bool) -> OperatorReadModel {
    let target = OperatorTarget {
        workspace_id: WORKSPACE.to_owned(),
        instance_id: INSTANCE.to_owned(),
    };
    let current = Rc::new(move || {
        let principal = principal.clone();
        Box::pin(async move { Ok(principal) }) as orrery_base::LocalBoxFuture<_>
    });
    let operations = Rc::new(|_: &Principal| vec!["operator.discover".to_owned(), "operator.page".to_owned()]);
    OperatorReadModel::new(OperatorReadOptions {
        collections,
        coordinator_reads,
        ..OperatorReadOptions::new(
            target,
            "test",
            OperatorDiscoveryProtocol { major: 2, minor: 85 },
            current,
            allows_run(),
            operations,
        )
    })
    .unwrap()
}

/// A page of `collection`, 50 rows long unless `more` says otherwise.
async fn page(model: &OperatorReadModel, collection: &str, more: Json) -> Result<Json> {
    let mut params = json!({
        "target": { "workspaceId": WORKSPACE, "instanceId": INSTANCE },
        "collection": collection,
        "limit": 50,
    });
    for (name, value) in more.as_object().unwrap() {
        params[name] = value.clone();
    }
    Ok(to_value(&model.page(&params).await?))
}

fn code<T>(result: Result<T>) -> String {
    let Err(error) = result else {
        panic!("expected a refusal")
    };
    wire_error(&error).code
}

fn agents() -> OperatorCollections {
    let list: ListAgents = Rc::new(|| {
        Box::pin(async {
            from_value(json!({
                "agents": [
                    {
                        "id": "claude",
                        "name": "Claude",
                        "command": "/usr/local/bin/claude",
                        "hostId": "local",
                        "roles": ["coder"],
                        "state": "ok",
                        "consecutiveFailures": 0,
                        "lastSeenAt": "2026-12-10T00:00:00.000Z",
                    },
                    {
                        "id": "codex",
                        "hostId": "builder",
                        "roles": [],
                        "state": "down",
                        "consecutiveFailures": 2,
                        "lastError": { "code": "AGENT_TRANSPORT", "message": "PRIVATE detail" },
                    },
                ],
                "claims": [],
                "sessionSlots": {
                    "limits": { "maxAgentSessions": 4, "agents": { "claude": 2 }, "hosts": {} },
                    "inUse": { "total": 1, "agents": { "claude": 1 }, "hosts": { "local": 1 } },
                    "queued": 3,
                },
                "asOf": "2026-12-10T00:00:00.000Z",
            }))
            .map_err(OrreryError::foreign)
        })
    });
    operator_agent_collections(list)
}

fn plans(fixture: &PlanFixture) -> OperatorCollections {
    let orchestrator = ReadOnly::over((*fixture.stores).clone(), &fixture.clock);
    let model = PlanModel::new(fixture.plan.clone(), Rc::new(orchestrator), None);
    operator_plan_collections(Rc::new(model), allows_run())
}

fn rows(page: &Json) -> &Vec<Json> {
    page["items"].as_array().unwrap()
}

fn row_of<'a>(rows: &'a [Json], slug: &str) -> &'a Json {
    rows.iter()
        .find(|row| row["slug"] == slug)
        .unwrap_or_else(|| panic!("no row '{slug}'"))
}

fn ids(page: &Json) -> Vec<&str> {
    rows(page).iter().map(|row| row["id"].as_str().unwrap()).collect()
}

#[test]
fn lists_agents_with_health_host_and_sessions_then_the_daemons_slots_never_command_or_error_text() {
    local(async {
        let result = page(&model(owner(), agents(), true), "agents", json!({}))
            .await
            .unwrap();
        assert_eq!(
            result["items"],
            json!([
                {
                    "id": "claude",
                    "kind": "agent",
                    "agentId": "claude",
                    "hostId": "local",
                    "status": "ok",
                    "text": "Claude",
                    "at": "2026-12-10T00:00:00.000Z",
                    "counts": { "sessions": 1, "maxSessions": 2 },
                    "omitted": ["command", "error-message"],
                },
                {
                    "id": "codex",
                    "kind": "agent",
                    "agentId": "codex",
                    "hostId": "builder",
                    "status": "down",
                    "errorCode": "AGENT_TRANSPORT",
                    "counts": { "sessions": 0 },
                    "omitted": ["command", "error-message"],
                },
                {
                    "id": "session-slots",
                    "kind": "session-slots",
                    "counts": { "sessions": 1, "queued": 3, "maxSessions": 4 },
                },
            ])
        );
        let text = stringify(&result);
        assert!(!text.contains("PRIVATE") && !text.contains("usr/local"), "{text}");
    });
}

#[test]
fn offers_the_workspace_collections_only_to_a_caller_with_their_grant_and_only_with_the_flag_on() {
    local(async {
        let f = PlanFixture::new().await;
        let collections = || {
            let mut all = agents();
            all.extend(plans(&f));
            all
        };
        let offered = async |principal, on| {
            let discovery = model(principal, collections(), on).discover().await.unwrap();
            let mut names: Vec<String> = from_value(to_value(&discovery)["collections"].clone()).unwrap();
            names.sort();
            names
        };
        let all = ["agents", "planItems", "plans", "schedule"];
        assert_eq!(offered(owner(), true).await, all);
        assert_eq!(offered(owner(), false).await, [""; 0]);
        assert_eq!(offered(client(), true).await, [""; 0]);
        let client = model(client(), collections(), true);
        for collection in ["plans", "agents"] {
            let refused = page(&client, collection, json!({})).await;
            assert_eq!(code(refused), "AUTH_FORBIDDEN", "{collection}");
        }
    });
}

#[test]
fn lists_plans_with_counts_one_plan_by_id_or_key() {
    local(async {
        let f = PlanFixture::new().await;
        let m = model(owner(), plans(&f), true);
        let all = page(&m, "plans", json!({})).await.unwrap();
        assert_eq!(ids(&all), [f.plan_id.as_str()]);
        let expected = json!({
            "kind": "plan",
            "planId": f.plan_id,
            "slug": "sso",
            "text": "SSO rollout",
            "counts": { "ready": 1, "running": 1, "waiting": 4, "held": 1, "done": 1, "failed": 1 },
        });
        assert_includes(&rows(&all)[0], expected);
        let named = page(&m, "plans", json!({ "planId": "sso" })).await.unwrap();
        assert_eq!(ids(&named), [f.plan_id.as_str()]);
        let other = page(&m, "plans", json!({ "planId": "other" })).await.unwrap();
        assert_eq!(ids(&other), [""; 0]);
    });
}

#[test]
fn reads_one_plans_items_with_dependencies_and_risk_then_its_open_decisions_and_risks_in_signed_pages() {
    local(async {
        let f = PlanFixture::new().await;
        let m = model(owner(), plans(&f), true);
        let mut all: Vec<Json> = Vec::new();
        let mut asked = json!({ "planId": "sso", "limit": 4 });
        loop {
            let result = page(&m, "planItems", asked.clone()).await.unwrap();
            assert_eq!(result["restartRequired"], false);
            assert!(rows(&result).len() <= 4);
            all.extend(rows(&result).iter().cloned());
            let Some(cursor) = result.get("nextCursor") else { break };
            asked["cursor"] = cursor.clone();
        }
        let of_kind = |kind: &str| -> Vec<Json> { all.iter().filter(|row| row["kind"] == kind).cloned().collect() };
        let items = of_kind("plan-item");
        assert_eq!(items.len(), f.ids.len());
        let waiting = json!({
            "planId": f.plan_id,
            "workItemId": f.ids["auth-ui"],
            "classification": "waiting",
            "workItemIds": [f.ids["auth-api"]],
        });
        assert_includes(row_of(&items, "auth-ui"), waiting);
        let held = json!({ "classification": "held", "riskLevel": "critical" });
        assert_includes(row_of(&items, "auth-crypto"), held);
        assert_eq!(row_of(&items, "auth-metrics")["runId"], "run-metrics");
        let decisions = of_kind("plan-decision");
        assert_eq!(decisions.len(), 1);
        let decision = json!({
            "id": f.decision_id,
            "slug": "datastore",
            "workItemIds": [f.ids["auth-store"]],
        });
        assert_includes(&decisions[0], decision);
        let risks = of_kind("plan-risk");
        let mut keys: Vec<&str> = risks.iter().map(|row| row["slug"].as_str().unwrap()).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["key-leak", "vendor-slip"]);
        // The risk's mitigation is not read out.
        assert!(!stringify(&all).contains("Rotate through the HSM"));
    });
}

#[test]
fn says_what_the_scheduler_holds_and_why_and_for_one_item_its_whole_account() {
    local(async {
        let f = PlanFixture::new().await;
        let m = model(owner(), plans(&f), true);
        let schedule = page(&m, "schedule", json!({ "planId": f.plan_id })).await.unwrap();
        let entries = rows(&schedule);
        let ready = json!({ "kind": "scheduled-item", "classification": "ready" });
        assert_includes(row_of(entries, "auth-api"), ready);
        let waiting = row_of(entries, "auth-ui");
        assert_eq!(waiting["classification"], "waiting");
        let reasons = waiting["reasons"].as_array().unwrap();
        assert_eq!(reasons.len(), 1);
        assert!(reasons[0].as_str().unwrap().contains("auth-api"), "{reasons:?}");
        let held = json!({ "classification": "held", "riskLevel": "critical" });
        assert_includes(row_of(entries, "auth-crypto"), held.clone());
        assert!(entries.iter().all(|row| row["slug"] != "auth-spike"));

        let one = async |item: &str| {
            let asked = json!({ "planId": "sso", "itemId": item });
            let result = page(&m, "schedule", asked).await.unwrap();
            assert_eq!(rows(&result).len(), 1);
            rows(&result)[0].clone()
        };
        let waiting = one("auth-ui").await;
        assert_includes(&waiting, json!({ "id": f.ids["auth-ui"], "classification": "waiting" }));
        assert!(waiting["reasons"].as_array().unwrap().len() > 1);
        assert_eq!(one("auth-spike").await["classification"], "done");
        // The held one keeps its risk beside the account.
        assert_includes(&one("auth-crypto").await, held);
    });
}

#[test]
fn takes_each_filter_only_on_the_collections_it_belongs_to() {
    local(async {
        let f = PlanFixture::new().await;
        let m = model(owner(), plans(&f), true);
        for (collection, more) in [
            ("plans", json!({ "itemId": "i" })),
            ("plans", json!({ "runId": "run-a" })),
            ("schedule", json!({})),
            ("planItems", json!({})),
        ] {
            let refused = page(&m, collection, more).await;
            assert_eq!(code(refused), "PROTOCOL_MESSAGE", "{collection}");
        }
        let off = model(owner(), agents(), false);
        assert_eq!(code(page(&off, "agents", json!({})).await), "NOT_SUPPORTED");
    });
}

/// #366: a plan out of scope gets the not-found of a plan that is not there, by id or by key.
#[test]
fn shows_a_scope_that_names_its_plans_those_plans_and_no_other() {
    local(async {
        let f = PlanFixture::new().await;
        let message = |result: Result<Json>| result.unwrap_err().message().to_owned();
        for named in ["sso", f.plan_id.as_str()] {
            let m = model(of_plans(&[named]), plans(&f), true);
            assert_eq!(ids(&page(&m, "plans", json!({})).await.unwrap()), [f.plan_id.as_str()]);
            let items = page(&m, "planItems", json!({ "planId": "sso" })).await.unwrap();
            assert!(!rows(&items).is_empty());
        }
        let m = model(of_plans(&["another"]), plans(&f), true);
        assert_eq!(ids(&page(&m, "plans", json!({})).await.unwrap()), [""; 0]);
        for collection in ["planItems", "schedule"] {
            for asked in ["sso", f.plan_id.as_str(), "missing"] {
                let refused = page(&m, collection, json!({ "planId": asked })).await;
                assert_eq!(message(refused), format!("plan '{asked}' not found"), "{collection}");
            }
        }
    });
}

/// Which run holds an item is that run's to tell.
#[test]
fn names_an_items_run_only_to_a_caller_that_may_read_it() {
    local(async {
        let f = PlanFixture::new().await;
        let mut blind = owner();
        blind.permissions.swap_remove(&Permission::RunsRead);
        let m = model(blind, plans(&f), true);
        let items = page(&m, "planItems", json!({ "planId": "sso" })).await.unwrap();
        assert!(rows(&items).iter().all(|row| row.get("runId").is_none()));
    });
}

/// A cursor counts agents, not their use: a session that opens between two pages restarts nothing, and
/// an agent that is added does.
#[test]
fn an_agents_cursor_survives_use_and_not_another_agent() {
    use std::cell::RefCell;
    local(async {
        let state = Rc::new(RefCell::new((vec!["a", "b"], 0)));
        let list: ListAgents = {
            let state = state.clone();
            Rc::new(move || {
                let (names, open) = state.borrow().clone();
                let agent = |id: &&str| json!({ "id": id, "hostId": "local", "roles": [], "state": "ok", "consecutiveFailures": 0 });
                let in_use = IndexMap::from([("a", open)]);
                let list = json!({
                    "agents": names.iter().map(agent).collect::<Vec<_>>(),
                    "claims": [],
                    "sessionSlots": {
                        "limits": { "agents": {}, "hosts": {} },
                        "inUse": { "total": open, "agents": in_use, "hosts": {} },
                        "queued": 0,
                    },
                    "asOf": "2026-12-10T00:00:00.000Z",
                });
                Box::pin(async move { from_value(list).map_err(OrreryError::foreign) })
            })
        };
        let m = model(owner(), operator_agent_collections(list), true);
        let first = page(&m, "agents", json!({ "limit": 1 })).await.unwrap();
        assert_eq!(ids(&first), ["a"]);
        let asked = json!({ "limit": 1, "cursor": first["nextCursor"] });
        state.borrow_mut().1 = 1;
        let next = page(&m, "agents", asked.clone()).await.unwrap();
        assert_eq!(ids(&next), ["b"]);
        state.borrow_mut().0 = vec!["new", "a", "b"];
        let restarted = page(&m, "agents", asked).await.unwrap();
        assert_eq!(restarted["restartRequired"], true);
    });
}
