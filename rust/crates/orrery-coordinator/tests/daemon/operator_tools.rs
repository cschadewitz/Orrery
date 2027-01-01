//! The daemon's half of the MCP operator adapter's suites over a real daemon: what discovery tells a
//! credential it may be offered, and what its reads are answered. A credential's tools here are those the
//! adapter publishes for that discovery, and a tool's call is the one method the adapter calls for it; the
//! adapter itself is TypeScript's. Synthetic credentials.
//!
//! From packages/integrations/test/mcp-operator-daemon.test.ts and
//! mcp-operator-coordinator-daemon-1882.test.ts (#1882). The cases of mcp-host-resources.test.ts are not here
//! yet, for the daemon does not mount `operator.hostResources`.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::Permission;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::{Grant, PresetName, ResourceScope, RunScope};
use orrery_base::{Clock, Json, Result, json};
use orrery_engine::session_slots::SessionSlots;
use orrery_js::json::{stringify, to_value};
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_model::{PlanOrigin, PlanOriginKind};
use orrery_plan::{EnsurePlanInput, PlanService, PlanServiceOptions, RegisterInput};
use orrery_protocol::generated::artifacts::ArtifactsGetResult;
use orrery_protocol::{
    OperatorBoundaryPageResult, OperatorDiscovery, OperatorOperation, OperatorToolAudience, OperatorToolDefinition,
    discovered_operations, operator_tools_with, tool_collection, tool_collections,
};
use orrery_reads::operator_read_model::ArtifactReads;
use orrery_reads::read_model::ReadModel;
use orrery_reads::{AgentModel, PlanModel};
use orrery_schema::Parse;
use orrery_store::ArtifactStore;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::daemon::{Answer, Daemon, Parts, refused};
use crate::fixture::Fixture;
use crate::scripted::{Factory, ScriptedCoordinator};
use crate::support::{coordinator_on, typed};

/// The daemon as the adapter calls it with one credential.
struct Client<'a> {
    daemon: &'a Daemon,
    token: String,
    /// The adapter's own process has every flag of the tools on.
    every_flag: bool,
}

impl Client<'_> {
    async fn call(&self, method: &str, params: Json) -> Answer {
        self.daemon.call(&self.token, method, params).await
    }

    async fn discover(&self) -> OperatorDiscovery {
        OperatorDiscovery::parse(&self.call("operator.discover", json!({})).await.unwrap()).unwrap()
    }

    async fn collections(&self) -> Vec<String> {
        self.discover().await.collections
    }

    /// The tools the adapter publishes, from what the daemon tells it.
    async fn tools(&self) -> Vec<OperatorToolDefinition> {
        let discovery = self.discover().await;
        let methods = discovered_operations(&discovery);
        let listed = |name: &str| discovery.collections.iter().any(|collection| collection == name);
        let mut tools = operator_tools_with(|_| self.every_flag);
        tools.retain(|tool| {
            tool.audience == OperatorToolAudience::All
                && methods.iter().any(|method| method == tool.method())
                && tool_collections(tool).all(|collection| listed(collection.as_str()))
        });
        tools
    }

    async fn names(&self) -> Vec<&'static str> {
        self.tools().await.iter().map(|tool| tool.name).collect()
    }

    /// What the adapter calls for one call of a tool, which it must offer first.
    async fn tool(&self, name: &str, arguments: Json) -> Answer {
        let tools = self.tools().await;
        let tool = tools.iter().find(|tool| tool.name == name);
        let tool = tool.unwrap_or_else(|| panic!("{name} is not offered"));
        let mut params = self.targeted(arguments);
        if tool.operation == OperatorOperation::Page {
            let collection = tool_collection(tool, params.as_object().unwrap()).expect("a collection");
            params["collection"] = json!(collection.as_str());
        }
        self.call(tool.method(), params).await
    }

    fn targeted(&self, mut params: Json) -> Json {
        params["target"] = to_value(&self.daemon.target);
        params
    }

    async fn try_page(&self, params: Json) -> Answer {
        self.call("operator.page", self.targeted(params)).await
    }

    async fn page(&self, params: Json) -> OperatorBoundaryPageResult {
        paged(self.try_page(params).await)
    }
}

#[track_caller]
fn paged(answer: Answer) -> OperatorBoundaryPageResult {
    OperatorBoundaryPageResult::parse(&answer.unwrap()).unwrap()
}

/// What each row of a page has as `field`.
fn each(page: &OperatorBoundaryPageResult, field: &str) -> Vec<Json> {
    let rows = to_value(&page.items);
    rows.as_array().unwrap().iter().map(|row| row[field].clone()).collect()
}

async fn client<'a>(daemon: &'a Daemon, issue: IssueOptions) -> Client<'a> {
    Client {
        daemon,
        token: daemon.credentials.issue(issue).await.unwrap().token,
        every_flag: false,
    }
}

fn of_preset(principal: &str, preset: PresetName) -> IssueOptions {
    IssueOptions {
        principal: principal.to_owned(),
        preset: Some(preset),
        ..IssueOptions::default()
    }
}

/// The daemon's one read of an artifact, as `orrery serve` makes it.
struct Artifacts {
    stored: Rc<dyn ArtifactStore>,
    reads: Rc<ReadModel>,
}

#[async_trait(?Send)]
impl ArtifactReads for Artifacts {
    async fn run(&self, artifact_id: &str) -> Result<Option<String>> {
        let artifact = self.stored.get(artifact_id).await?;
        Ok(artifact.map(|artifact| artifact.produced_by.run_id))
    }
    async fn get(&self, _run_id: &str, artifact_id: &str, max_bytes: i64) -> Result<ArtifactsGetResult> {
        let params = json!({ "artifactId": artifact_id, "maxBytes": max_bytes });
        self.reads.artifacts_get(&typed(params)).await
    }
}

#[test]
fn inspects_a_pre_existing_run_pages_public_history_reads_final_artifacts_and_refuses_revoked_and_owned_only_callers() {
    local(async {
        let fixture = Fixture::artifacts().await;
        let stored = fixture.stores.artifacts.clone();
        let daemon = Daemon::start(Parts {
            read_only: true,
            with: Some(Box::new(move |options| {
                let reads = options.sources.reads.clone().expect("the daemon reads its store");
                let operator = options.operator.as_mut().expect("the operator reads");
                operator.artifacts = Some(Rc::new(Artifacts { stored, reads }));
            })),
            ..Parts::over(fixture)
        })
        .await;
        // Production discovery with each single grant, not a fixture inventory.
        for permissions in [
            &[Permission::ArtifactsRead][..],
            &[Permission::RunsRead],
            &[Permission::ArtifactsRead, Permission::RunsRead],
        ] {
            let issue = IssueOptions {
                principal: "discovery-test".to_owned(),
                permissions: Some(permissions.to_vec()),
                scope: Some(ResourceScope {
                    workflows: Grant::All,
                    runs: RunScope::All,
                    plans: None,
                }),
                ..IssueOptions::default()
            };
            let caller = client(&daemon, issue).await;
            let expected = permissions.len() == 2;
            let discovery = caller.discover().await;
            let mut operations = discovery.operations.iter();
            let reads = operations.any(|operation| operation.as_str() == "operator.artifact");
            assert_eq!(reads, expected, "{permissions:?}");
            let lists = discovery.collections.iter().any(|name| name == "artifacts");
            assert_eq!(lists, expected, "{permissions:?}");
            assert_eq!(
                caller.names().await.contains(&"get_artifact"),
                expected,
                "{permissions:?}"
            );
        }

        let viewer = daemon.issue("operator", PresetName::Viewer).await;
        let credential = viewer.credential.id;
        let viewer = Client {
            daemon: &daemon,
            token: viewer.token,
            every_flag: false,
        };
        assert!(!viewer.names().await.contains(&"start_workflow"));
        let runs = viewer.page(json!({ "collection": "runs" })).await;
        assert!(each(&runs, "id").contains(&json!("run-art")));
        let events = json!({ "collection": "events", "runId": "run-art", "limit": 2 });
        let first = viewer.page(events.clone()).await;
        let cursor = first.next_cursor.clone().expect("a cursor");
        assert!(!cursor.is_empty());
        let mut events = events;
        events["cursor"] = json!(cursor);
        let second = viewer.page(events).await;
        assert!(!second.restart_required);
        assert_ne!(each(&second, "id")[0], each(&first, "id")[0]);
        let artifacts = viewer
            .page(json!({ "collection": "artifacts", "runId": "run-art" }))
            .await;
        let mut texts = each(&artifacts, "mediaType")
            .into_iter()
            .zip(each(&artifacts, "artifactId"));
        let text = texts.find(|(media, _)| media.as_str().is_some_and(|media| media.starts_with("text/")));
        let read = json!({ "runId": "run-art", "artifactId": text.expect("a text").1 });
        let content = viewer
            .call("operator.artifact", viewer.targeted(read.clone()))
            .await
            .unwrap();
        assert!(
            content["text"].as_str().is_some_and(|text| !text.is_empty()),
            "{content}"
        );
        assert!(!stringify(&content).contains("/work/orrery"), "{content}");

        let denied = client(&daemon, of_preset("limited", PresetName::Client)).await;
        assert_eq!(denied.page(json!({ "collection": "runs" })).await.items, []);
        let refusal = denied.tool("get_artifact", read).await;
        // As a run that does not exist.
        assert_eq!(refused(&refusal).0, "RUN_NOT_FOUND");
        assert!(daemon.credentials.revoke(&credential).await.unwrap());
        let events = viewer.targeted(json!({ "collection": "events", "runId": "run-art" }));
        assert_eq!(refused(&viewer.call("operator.page", events).await).0, "AUTH_INVALID");
        daemon.close().await;
    });
}

/// A daemon over one plan, built the way a real one is, with an item that may run now and some that wait.
struct Planned {
    daemon: Daemon,
    plan: PlanService,
    plan_id: String,
    items: Vec<String>,
    /// The item that may run now.
    auth_api: String,
}

impl Planned {
    async fn start() -> Self {
        let fixture = Fixture::empty();
        let clock: Rc<dyn Clock> = Rc::new(fixture.clock.clone());
        let plan = PlanService::new(PlanServiceOptions {
            clock: Some(clock),
            ..PlanServiceOptions::new(Rc::new(fixture.stores.clone()))
        });
        let origin = PlanOrigin {
            actor: Some("planner".to_owned()),
            ..PlanOrigin::new(PlanOriginKind::Decomposition)
        };
        let of = EnsurePlanInput {
            key: Some("sso".to_owned()),
            request_id: Some("req-1".to_owned()),
            ..EnsurePlanInput::default()
        };
        let plan_id = plan.ensure_plan(of, &origin).await.unwrap().id;
        let items = json!([
            { "slug": "auth-api", "title": "Add the SSO callback", "estimate": "L", "priority": "high" },
            { "slug": "auth-ui", "title": "Wire the login button", "dependsOn": ["auth-api"], "estimate": "M" },
            { "slug": "auth-docs", "title": "Document the rollout", "dependsOn": ["auth-api@spec"] },
            { "slug": "auth-legal", "title": "Legal sign-off", "dependsOn": ["external:legal-review"] },
        ]);
        let input = RegisterInput {
            request_id: "req-1".to_owned(),
            items: items.as_array().unwrap().clone(),
            risks: Vec::new(),
            decisions: Vec::new(),
        };
        let registered = plan.register_work_items(&plan_id, input, &origin).await.unwrap().items;

        let orchestrator = fixture.orchestrator.clone();
        let plans = PlanModel::new(plan.clone(), orchestrator.clone(), None);
        let agents = AgentModel::new(orrery_reads::agent_model::AgentModelOptions {
            orchestrator,
            session_factory: Rc::new(|| Rc::new(Factory(ScriptedCoordinator::playing(Vec::new())))),
            session_slots: SessionSlots::default(),
            logger: None,
            reads: None,
            clock: None,
            pools: None,
            remote_cap: None,
        });
        let daemon = Daemon::start(Parts {
            read_only: true,
            with: Some(Box::new(move |options| {
                let operator = options.operator.as_mut().expect("the operator reads");
                operator.plans = Some(Rc::new(plans));
                operator.agents = Some(Rc::new(agents));
            })),
            ..Parts::over(fixture)
        })
        .await;
        let auth_api = registered
            .iter()
            .find(|item| item.slug == "auth-api")
            .unwrap()
            .id
            .clone();
        Planned {
            daemon,
            plan,
            plan_id,
            items: registered.into_iter().map(|item| item.id).collect(),
            auth_api,
        }
    }

    async fn client(&self, issue: IssueOptions) -> Client<'_> {
        Client {
            every_flag: true,
            ..client(&self.daemon, issue).await
        }
    }

    /// The rows of the page that are the plan's items: each of them once.
    #[track_caller]
    fn assert_every_item(&self, page: &OperatorBoundaryPageResult) {
        let rows = to_value(&page.items);
        let items = rows.as_array().unwrap().iter().filter(|row| row["kind"] == "plan-item");
        // Work item ids are kept.
        let mut ids: Vec<_> = items
            .map(|row| row["workItemId"].as_str().expect("a work item"))
            .collect();
        let mut expected: Vec<_> = self.items.iter().map(String::as_str).collect();
        ids.sort_unstable();
        expected.sort_unstable();
        assert_eq!(ids, expected);
    }
}

fn nothing_on() -> OnlyFeatures {
    only_features(&[])
}

#[test]
fn pages_a_plan_through_get_plan_for_a_viewer_and_offers_a_client_no_plan_or_agent_tool() {
    let _on = coordinator_on();
    local(async {
        let s = Planned::start().await;
        let viewer = s.client(of_preset("viewer", PresetName::Viewer)).await;
        let collections = viewer.collections().await;
        for collection in ["agents", "plans", "planItems", "schedule"] {
            assert!(collections.iter().any(|listed| listed == collection), "{collection}");
        }
        let tools = viewer.names().await;
        for name in ["list_agents", "get_plan", "get_schedule", "list_daemons"] {
            assert!(tools.contains(&name), "{name} in {tools:?}");
        }
        s.assert_every_item(&paged(viewer.tool("get_plan", json!({ "planId": "sso" })).await));

        let client = s.client(of_preset("client", PresetName::Client)).await;
        let collections = client.collections().await;
        for hidden in ["agents", "plans"] {
            assert!(!collections.iter().any(|listed| listed == hidden), "{hidden}");
        }
        let tools = client.names().await;
        for name in ["list_agents", "get_plan", "get_schedule"] {
            assert!(!tools.contains(&name), "{name} in {tools:?}");
        }
        s.daemon.close().await;
    });
}

#[test]
fn reads_only_the_plans_a_plan_scoped_credential_names_another_plan_is_indistinguishable_from_a_missing_one() {
    let _on = coordinator_on();
    local(async {
        let s = Planned::start().await;
        let other = EnsurePlanInput {
            key: Some("billing".to_owned()),
            request_id: Some("req-2".to_owned()),
            ..EnsurePlanInput::default()
        };
        let person = PlanOrigin {
            actor: Some("t".to_owned()),
            ..PlanOrigin::new(PlanOriginKind::Human)
        };
        let other = s.plan.ensure_plan(other, &person).await.unwrap().id;
        let scoped = s
            .client(IssueOptions {
                principal: "planner".to_owned(),
                permissions: Some(vec![Permission::PlanRead]),
                scope: Some(ResourceScope {
                    workflows: Grant::All,
                    runs: RunScope::Owned,
                    plans: Some(Grant::Only(vec!["sso".to_owned()])),
                }),
                ..IssueOptions::default()
            })
            .await;
        let collections = scoped.collections().await;
        for collection in ["plans", "planItems", "schedule"] {
            assert!(collections.iter().any(|listed| listed == collection), "{collection}");
        }
        for hidden in ["agents", "requests", "items"] {
            assert!(!collections.iter().any(|listed| listed == hidden), "{hidden}");
        }

        // The list: only the plan in scope, and a filter naming the other plan finds nothing.
        let plans = scoped.page(json!({ "collection": "plans" })).await;
        assert_eq!(each(&plans, "slug"), ["sso"]);
        for plan in [other.as_str(), "billing", "no-such-plan"] {
            let found = scoped.page(json!({ "collection": "plans", "planId": plan })).await;
            assert_eq!(found.items, [], "{plan}");
        }

        // Details and schedule: the plan in scope reads in full, with work item ids kept.
        let items = scoped.page(json!({ "collection": "planItems", "planId": "sso" })).await;
        s.assert_every_item(&items);
        let schedule = json!({ "collection": "schedule", "planId": s.plan_id });
        assert!(!scoped.page(schedule).await.items.is_empty());
        let of_item = json!({ "collection": "schedule", "planId": "sso", "itemId": "auth-api" });
        assert_eq!(each(&scoped.page(of_item).await, "workItemId"), [s.auth_api.as_str()]);

        // The other plan, by id or key, fails exactly as a plan that does not exist.
        let failure = async |plan: &str, collection: &str| {
            let answer = scoped
                .try_page(json!({ "collection": collection, "planId": plan }))
                .await;
            let failure = stringify(&to_value(&answer.expect_err(plan)));
            failure.replace(plan, "<id>")
        };
        for collection in ["planItems", "schedule"] {
            let missing = failure("no-such-plan", collection).await;
            assert!(missing.contains("PLAN_NOT_FOUND"), "{missing}");
            assert_eq!(failure(&other, collection).await, missing);
            assert_eq!(failure("billing", collection).await, missing);
        }

        // Through the tools: get_plan and get_schedule are offered, and read only the plan in scope.
        let tools = scoped.names().await;
        for name in ["get_plan", "get_schedule"] {
            assert!(tools.contains(&name), "{name} in {tools:?}");
        }
        let listed = paged(scoped.tool("get_plan", json!({})).await);
        assert_eq!(each(&listed, "slug"), ["sso"]);
        let refusal = scoped.tool("get_plan", json!({ "planId": "billing" })).await;
        assert_eq!(refused(&refusal).0, "PLAN_NOT_FOUND");
        s.daemon.close().await;
    });
}

#[test]
fn lists_none_of_the_new_collections_with_the_flag_off() {
    let _off = nothing_on();
    local(async {
        let s = Planned::start().await;
        let viewer = s.client(of_preset("viewer", PresetName::Viewer)).await;
        let collections = viewer.collections().await;
        for collection in ["agents", "plans", "planItems", "schedule"] {
            assert!(!collections.iter().any(|listed| listed == collection), "{collection}");
        }
        let inputs = viewer.try_page(json!({ "collection": "inputs" })).await;
        assert_eq!(refused(&inputs).0, "PROTOCOL_MESSAGE");
        s.daemon.close().await;
    });
}
