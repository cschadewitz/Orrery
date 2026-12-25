//! Exercise parsed builtin defaults and templates through the real planning service. From
//! packages/engine/test/builtin-node-validation-runtime.test.ts, whose fakes note what a node asked
//! for. Here an orchestrator runs the node, and the tests look at what came of it.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{Json, JsonObject, Promise, Resolver, json};
use orrery_core::plan::SchedulingPolicyOverrides;
use orrery_js::json::{Exotic, from_value, to_value};
use orrery_model::{
    Artifact, ArtifactSpec, OrreryEventPayload, Plan, PlanEvent, PlanEventType, PlanOrigin, PlanOriginKind, Request,
    RunState, RunStatus, StepRun, WorkItem, WorkItemStatus, WorkflowDefinition,
};
use orrery_plan::{
    EnsurePlanInput, PLAN_AWAIT_NODE_SCHEMA, PLAN_DISPATCH_NODE_SCHEMA, PlanScheduleNode, PlanService, RegisterInput,
    ScheduleOptions, WorkItemChanges,
};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_run::step::RecordArtifact;
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::Parse as _;
use orrery_store::Stores;
use orrery_testkit::{assert_includes, local, settle, until};
use pretty_assertions::assert_eq;

use crate::support::{Custom, Engine, completed, definition, executors, starting};

fn system() -> PlanOrigin {
    PlanOrigin::new(PlanOriginKind::System)
}

/// These nodes in a row, between a start and an end.
fn chain(id: &str, steps: Vec<(&str, Json)>) -> WorkflowDefinition {
    let mut nodes = JsonObject::from_iter([("s".to_owned(), json!({ "type": "start" }))]);
    let (mut edges, mut last) = (Vec::new(), "s");
    let end = ("e", json!({ "type": "end", "outcome": "success" }));
    for (name, node) in steps.into_iter().chain([end]) {
        nodes.insert(name.to_owned(), node);
        edges.push(json!({ "from": last, "to": name }));
        last = name;
    }
    definition(json!({
        "id": id, "name": id, "version": "1", "vars": {}, "inputs": {}, "start": "s", "nodes": nodes, "edges": edges,
    }))
}

/// Runs the workflow `flow`: a step that writes artifacts, then the node of the test, `check`.
struct Lab {
    engine: Engine,
    /// How many runs of `chosen-workflow` are at work. They stay so until they are released.
    busy: Rc<Cell<usize>>,
    release: Resolver<()>,
}

impl Lab {
    fn new(node: &Json) -> Self {
        Self::after(node, &[])
    }

    /// `artifacts`: each a name, a kind and its data.
    fn after(node: &Json, artifacts: &[(&str, &str, Json)]) -> Self {
        let artifacts = artifacts.iter().map(|(name, kind, data)| {
            let mut spec = ArtifactSpec::new((*kind).to_owned(), format!("{name}.json"));
            spec.name = Some((*name).to_owned());
            spec.media_type = Some("application/json".to_owned());
            (spec, data.clone())
        });
        let artifacts = Rc::new(Vec::from_iter(artifacts));
        let write = Custom::new("custom:write", move |ctx| {
            let artifacts = artifacts.clone();
            async move {
                for (spec, data) in &*artifacts {
                    let extra = RecordArtifact {
                        json: Some(data.clone()),
                        ..RecordArtifact::default()
                    };
                    ctx.record_artifact(spec, "", extra).await?;
                }
                Ok(completed())
            }
        });
        let (busy, (released, release)) = (Rc::<Cell<usize>>::default(), Promise::with_resolver());
        let count = busy.clone();
        let work = Custom::new("custom:busy", move |_| {
            let (count, released) = (count.clone(), released.clone());
            async move {
                count.set(count.get() + 1);
                released.await;
                count.set(count.get() - 1);
                Ok(completed())
            }
        });
        let flows = [
            chain(
                "flow",
                vec![("write", json!({ "type": "custom:write" })), ("check", node.clone())],
            ),
            chain("chosen-workflow", vec![("work", json!({ "type": "custom:busy" }))]),
        ];
        let engine = Engine::with(flows, |options| {
            options.executors = Some(executors([write, work]));
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
        });
        Lab { engine, busy, release }
    }

    fn stores(&self) -> &Stores {
        self.engine.orchestrator.stores()
    }

    fn plan(&self) -> &PlanService {
        &self.engine.orchestrator.plan
    }

    /// `plan.ensurePlan({ key: "roadmap", policy })`.
    async fn ensure(&self, policy: Json) -> Plan {
        let input = EnsurePlanInput {
            key: Some("roadmap".to_owned()),
            policy: Some(from_value(policy).unwrap()),
            ..EnsurePlanInput::default()
        };
        self.plan().ensure_plan(input, &system()).await.unwrap()
    }

    /// Put work items of the request `req_1` in the plan.
    async fn register(&self, plan: &Plan, items: Vec<Json>) -> Vec<WorkItem> {
        let request = json!({
            "id": "req_1",
            "title": "Sessions",
            "body": "Add sessions.",
            "createdAt": "2026-01-01T00:00:00.000Z",
            "updatedAt": "2026-01-01T00:00:00.000Z",
        });
        let request = Request::parse(&request).unwrap();
        self.stores().requests.put(request).await.unwrap();
        let input = RegisterInput {
            request_id: "req_1".to_owned(),
            items,
            risks: Vec::new(),
            decisions: Vec::new(),
        };
        let origin = PlanOrigin::new(PlanOriginKind::Decomposition);
        let registered = self.plan().register_work_items(&plan.id, input, &origin).await;
        registered.unwrap().items
    }

    async fn drive(&self, options: StartRunOptions) -> Ran {
        let orchestrator = &self.engine.orchestrator;
        let run_id = orchestrator.start_run(options, None).await.unwrap();
        Ran(orchestrator.run(&run_id).await.unwrap())
    }

    async fn run(&self) -> Ran {
        self.drive(launch(json!({}))).await
    }
}

/// `flow` with the vars of every test, and `more`.
fn launch(more: Json) -> StartRunOptions {
    let mut vars = json!({ "plan": "roadmap", "title": "Roadmap", "decision": "database" });
    for (name, value) in more.as_object().expect("vars") {
        vars[name] = value.clone();
    }
    starting("flow", vars)
}

/// The run once it ended.
struct Ran(RunState);

impl Ran {
    fn check(&self) -> &StepRun {
        let step = self.0.steps.values().find(|step| step.node_id == "check");
        step.expect("the node ran")
    }

    /// The result of the node, which completed.
    #[track_caller]
    fn result(&self) -> Json {
        assert_eq!(self.0.run.status, RunStatus::Completed, "{:?}", self.0.run.error);
        to_value(self.check().result.as_ref().unwrap())
    }

    fn vars(&self) -> Json {
        to_value(&self.0.run.vars)
    }

    /// The names of the artifacts that the node read.
    fn read(&self) -> Vec<&str> {
        let ids = self.check().input_artifact_ids.iter();
        ids.map(|id| &*self.0.artifacts[id].name).collect()
    }

    /// The artifacts that the node wrote.
    fn wrote(&self) -> Vec<&Artifact> {
        let own = |artifact: &&Artifact| artifact.produced_by.step_run_id.as_ref() == Some(&self.check().id);
        self.0.artifacts.values().filter(own).collect()
    }
}

#[test]
fn uses_the_omitted_decomposition_artifact() {
    local(async {
        for node_type in ["custom:plan-register", "custom:materialize-work-items"] {
            let node = json!({ "type": node_type, "plan": "{{ vars.plan }}", "planName": "{{ vars.title }}" });
            let split = json!({ "items": [{ "slug": "api", "title": "API" }] });
            // Of another kind, so only its name can lead to it.
            let lab = Lab::after(&node, &[("decomposition", "notes", split)]);
            let ran = lab.run().await;
            ran.result();
            assert_eq!(ran.read(), ["decomposition"], "{node_type}");
            let items = lab.stores().work_items.list().await.unwrap();
            assert_includes(&items, json!([{ "slug": "api", "title": "API" }]));
            if node_type == "custom:plan-register" {
                assert_eq!(lab.plan().require_plan("roadmap").await.unwrap().name, "Roadmap");
            }
        }
    });
}

#[test]
fn uses_the_omitted_decision_matrix_name_and_kind_rendering_the_decision_key() {
    local(async {
        let node = json!({ "type": "custom:decision-matrix", "decision": "{{ vars.decision }}" });
        let matrix = |chosen: &str| json!({ "title": "Database", "chosen": chosen });
        let by_name = ("decisionMatrix", "notes", matrix("postgres"));
        let by_kind = ("matrix", "decision-matrix", matrix("sqlite"));
        let both = [by_name, by_kind];

        let ran = Lab::after(&node, &both[1..]).run().await;
        assert_includes(
            &ran.result(),
            json!({ "choice": "sqlite", "data": { "decision": "database" } }),
        );
        assert_eq!(ran.read(), ["matrix"]);

        // The name is looked up first.
        let ran = Lab::after(&node, &both).run().await;
        assert_includes(
            &ran.result(),
            json!({ "choice": "postgres", "data": { "decision": "database" } }),
        );
        assert_eq!(ran.read(), ["decisionMatrix"]);

        // Without either, it is the kind that is missing.
        let ran = Lab::new(&node).run().await;
        assert_eq!(ran.0.run.status, RunStatus::Failed);
        assert_eq!(
            ran.check().error.as_ref().unwrap().message,
            r#"required input artifact not found: {"kind":"decision-matrix","required":true}"#
        );
    });
}

#[test]
fn preserves_plan_policy_through_sparse_overrides() {
    local(async {
        let undefined = Exotic::Undefined.into_value();
        let no_age = json!({ "weights": { "age": 0 } });
        for (policy, given) in [
            (json!({}), json!({})),
            (no_age.clone(), no_age),
            // An explicitly undefined override must not erase the plan's existing value.
            (json!({ "strategy": undefined }), json!({})),
        ] {
            let node = json!({ "type": "custom:plan-schedule", "plan": "{{ vars.plan }}", "policy": policy });
            let lab = Lab::new(&node);
            let of_plan = json!({
                "strategy": "fifo",
                "concurrency": 7,
                "holdAboveAppetite": false,
                "riskAppetite": "critical",
            });
            let plan = lab.ensure(of_plan.clone()).await;
            lab.register(&plan, vec![json!({ "slug": "api", "title": "API" })])
                .await;
            lab.engine.clock.advance(24 * 60 * 60 * 1000);
            let ran = lab.run().await;
            ran.result();

            // The node adds no defaults of its own, and the step's schedule is the one that its policy
            // makes of the plan's.
            let parsed = PlanScheduleNode::parse(&node).unwrap().policy;
            assert_eq!(to_value(&parsed), given);
            let overrides: SchedulingPolicyOverrides = from_value(given).unwrap();
            let options = ScheduleOptions {
                policy: Some(&overrides),
                ..ScheduleOptions::default()
            };
            let schedule = lab.plan().schedule(&plan.id, options).await.unwrap();
            assert_includes(&schedule.policy, of_plan);
            let schedule = lab.plan().compact_schedule(&plan.id, options).await.unwrap();
            assert_eq!(ran.vars()["schedule"], to_value(&schedule));

            let [artifact] = ran.wrote()[..] else {
                panic!("one artifact")
            };
            assert_eq!(artifact.path.as_deref(), Some("/tmp/.orrery/plans/roadmap/schedule.md"));
            let text = lab.stores().artifacts.content(&artifact.id).await.unwrap();
            assert!(
                text.contains("with strategy **fifo** (risk appetite: critical)"),
                "{text}"
            );
        }
    });
}

#[test]
fn preserves_an_empty_schedule_artifact_path_and_record_false() {
    local(async {
        let lab = Lab::new(&json!({ "type": "custom:plan-schedule", "artifactPath": "", "record": false }));
        let plan = lab.ensure(json!({})).await;
        let ran = lab.run().await;
        ran.result();
        assert!(ran.wrote().is_empty());
        let journal = lab.plan().journal_of(&plan.id).await.unwrap();
        let computed = |event: &PlanEvent| event.event_type() == PlanEventType::ScheduleComputed;
        assert!(!journal.iter().any(computed));
    });
}

#[test]
fn awaits_build_by_default_and_exposes_the_upstream_context() {
    local(async {
        let lab = Lab::new(&json!({ "type": "custom:plan-await" }));
        let plan = lab.ensure(json!({})).await;
        // What a later phase needs is not waited for.
        let items = vec![
            json!({ "slug": "schema", "title": "Schema" }),
            json!({ "slug": "api", "title": "API", "dependsOn": ["schema#build", "external:legal#ship"] }),
        ];
        let items = lab.register(&plan, items).await;
        let done = WorkItemChanges {
            status: Some(WorkItemStatus::Done),
            ..WorkItemChanges::default()
        };
        lab.plan()
            .update_work_item(&items[0].id, done, &system())
            .await
            .unwrap();
        let options = StartRunOptions {
            work_item_id: Some(items[1].id.clone()),
            ..launch(json!({}))
        };
        let ran = lab.drive(options).await;
        assert_includes(
            &ran.result(),
            json!({ "data": { "phase": "build", "satisfied": ["schema is done"] } }),
        );
        let events = lab.stores().events.read(&ran.0.run.id).await.unwrap();
        let set = events.iter().filter_map(|event| match &event.payload {
            OrreryEventPayload::VarsSet(set) => Some(&set.vars),
            _ => None,
        });
        let [vars] = Vec::from_iter(set)[..] else {
            panic!("one vars.set")
        };
        assert_eq!(Vec::from_iter(vars.keys()), ["upstream"]);
        assert_includes(&vars["upstream"], json!([{ "slug": "schema", "status": "done" }]));
    });
}

#[test]
fn keeps_dispatch_selection_and_concurrency_inherited_until_runtime() {
    local(async {
        let node = json!({ "type": "custom:plan-dispatch", "policy": {} });
        let lab = Lab::new(&node);
        let plan = lab.ensure(json!({ "concurrency": 5 })).await;
        let items = (1..=6).map(|n| json!({ "slug": format!("item-{n}"), "title": "Item" }));
        lab.register(&plan, items.collect()).await;
        let options = StartRunOptions {
            request_id: Some("req_1".to_owned()),
            ..launch(json!({ "itemWorkflow": "chosen-workflow" }))
        };
        let watched = async {
            // As many at once as the plan allows, and no more.
            until(|| lab.busy.get() == 5).await;
            settle().await;
            assert_eq!(lab.busy.get(), 5);
            lab.release.resolve(());
        };
        let (ran, ()) = tokio::join!(lab.drive(options), watched);
        assert_includes(
            &ran.result(),
            json!({
                "data": { "itemWorkflow": "chosen-workflow", "itemWorkflowSource": "var", "counts": { "done": 6 } },
            }),
        );

        let parsed = PLAN_DISPATCH_NODE_SCHEMA.parse(&node).unwrap();
        assert_includes(
            &parsed,
            json!({
                "scope": "request",
                "leavesOnly": true,
                "failFast": false,
                "onWaiting": "defer",
                "pollMs": 5_000,
                "waitTimeoutMs": 1_800_000,
            }),
        );
        assert_eq!(parsed.get("concurrency"), None);
        assert_eq!(parsed.get("workflow"), None);
        let parsed = PLAN_AWAIT_NODE_SCHEMA.parse(&json!({ "type": "custom:plan-await" }));
        assert_includes(&parsed.unwrap(), json!({ "pollMs": 2_000, "timeoutMs": 1_800_000 }));
    });
}
