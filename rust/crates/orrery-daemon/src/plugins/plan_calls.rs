//! `api.plan` and `ctx.plan` of plugins: each public asynchronous method of `PlanService`
//! (packages/engine/src/plan/service.ts), with its arguments and its value as the TypeScript has them.
//!
//! An argument or a change that the Rust plan service cannot take is refused and named. Leaving it out
//! would do something else than the plugin asked for.

use std::vec;

use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_core::plan::SchedulingPolicyOverrides;
use orrery_hooks::plugin_host::Answer;
use orrery_js::json::{from_value, to_value};
use orrery_model::{
    Artifact, DecisionDecidedBy, DependencyRef, DependencyStatus, PlanOrigin, RiskMatrixInput, Run, RunOutcome,
    RunStatus, SchedulingPolicy, WorkItem, WorkItemStatus, Workspace,
};
use orrery_plan::work_items::{ProjectedChanges, ProjectedWorkItem};
use orrery_plan::{
    DecisionChoice, EnsurePlanInput, PlanChanges, PlanService, RegisterInput, RiskChanges, ScheduleOptions,
    SignalSource, WorkItemChanges, system_origin,
};
use orrery_schema::Parse as _;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Call `method` of `plan`. `params` is `{ method, args }`.
pub async fn plan_call(plan: &PlanService, mut params: Json) -> Answer {
    let method = params["method"].as_str().unwrap_or_default().to_owned();
    let Some(Json::Array(args)) = params.get_mut("args").map(Json::take) else {
        return Err(refused(&method, "its arguments are not a list"));
    };
    let mut args = Args {
        method: &method,
        values: args.into_iter(),
    };
    match method.as_str() {
        "ensurePlan" => {
            let input: EnsurePlan = args.optional("input")?.unwrap_or_default();
            let input = EnsurePlanInput {
                key: input.key,
                name: input.name,
                description: input.description,
                policy: input.policy,
                risk_matrix: input.risk_matrix,
                request_id: input.request_id,
            };
            value(&plan.ensure_plan(input, &args.origin()?).await?)
        }
        "getPlan" => optional(plan.get_plan(&args.text("idOrKey")?).await?),
        "requirePlan" => value(&plan.require_plan(&args.text("idOrKey")?).await?),
        "listPlans" => value(&plan.list_plans().await?),
        "updatePlan" => {
            let id = args.text("planId")?;
            let changes = args.changes(&["name", "description", "status", "policy", "meta", "riskMatrix"])?;
            let changes = PlanChanges {
                name: args.field(&changes, "name")?,
                description: args.field(&changes, "description")?,
                status: args.field(&changes, "status")?,
                policy: changes.get("policy").map(SchedulingPolicy::parse).transpose()?,
                meta: args.field(&changes, "meta")?,
                risk_matrix: args.field(&changes, "riskMatrix")?,
            };
            value(&plan.update_plan(&id, changes, &args.origin()?).await?)
        }
        "linkRequest" => {
            let (id, request) = (args.text("planId")?, args.text("requestId")?);
            value(&plan.link_request(&id, &request, &args.origin()?).await?)
        }
        "planForRun" => optional(plan.plan_for_run(&args.run()?).await?),
        "snapshot" => value(&plan.snapshot(&args.text("planId")?).await?),
        "journalOf" => value(&plan.journal_of(&args.text("planId")?).await?),
        "findItem" => {
            let (id, item) = (args.text("planId")?, args.text("slugOrId")?);
            optional(plan.find_item(&id, &item).await?)
        }
        "requireItem" => {
            let (id, item) = (args.text("planId")?, args.text("slugOrId")?);
            value(&plan.require_item(&id, &item).await?)
        }
        "registerWorkItems" => {
            let id = args.text("planId")?;
            let input: Register = args.required("input")?;
            let input = RegisterInput {
                request_id: input.request_id,
                items: input.items,
                risks: input.risks.unwrap_or_default(),
                decisions: input.decisions.unwrap_or_default(),
            };
            value(&plan.register_work_items(&id, input, &args.required("origin")?).await?)
        }
        "updateWorkItem" => {
            let id = args.text("workItemId")?;
            let changes = args.changes(&["produced", "deferredReason", "status", "runId"])?;
            let changes = WorkItemChanges {
                produced: args.field(&changes, "produced")?,
                deferred_reason: match changes.get("deferredReason") {
                    Some(Json::Null) => Some(None),
                    _ => args.field(&changes, "deferredReason")?.map(Some),
                },
                status: args.field(&changes, "status")?,
                run_id: args.field(&changes, "runId")?,
            };
            value(&plan.update_work_item(&id, changes, &args.origin()?).await?)
        }
        "deferWorkItem" => {
            let (id, reason) = (args.text("workItemId")?, args.text("reason")?);
            let how: Defer = args.optional("opts")?.unwrap_or_default();
            let blocked = how.blocked == Some(true);
            nothing(plan.defer_work_item(&id, &reason, blocked, &args.origin()?).await)
        }
        "clearDeferral" => {
            let id = args.text("workItemId")?;
            nothing(plan.clear_deferral(&id, &args.origin()?).await)
        }
        "recordProduced" => {
            let (id, artifact) = (args.text("workItemId")?, args.required::<Artifact>("artifact")?);
            nothing(plan.record_produced(&id, &artifact, &args.origin()?).await)
        }
        "addDependency" => {
            let (id, from) = (args.text("planId")?, args.text("fromSlugOrId")?);
            let reference: DependencyRef = args.required("ref")?;
            value(&plan.add_dependency(&id, &from, &reference, &args.origin()?).await?)
        }
        "resolveDependency" => {
            let id = args.text("dependencyId")?;
            let status: DependencyStatus = args.required("status")?;
            let resolution: Option<String> = args.optional("resolution")?;
            let origin = args.origin()?;
            value(
                &plan
                    .resolve_dependency(&id, status, resolution.as_deref(), &origin)
                    .await?,
            )
        }
        "evaluateDependenciesOf" => {
            let id = args.text("workItemId")?;
            let phase: Option<String> = args.optional("phase")?;
            value(&plan.evaluate_dependencies_of(&id, phase.as_deref()).await?)
        }
        "reconcile" => {
            let id = args.text("planId")?;
            let settled = plan.reconcile(&id, &args.origin()?).await?;
            Ok(Some(
                json!({ "satisfied": settled.satisfied, "failed": settled.failed }),
            ))
        }
        "upsertRisk" => {
            let (id, raw) = (args.text("planId")?, args.required::<Json>("raw")?);
            let origin: PlanOrigin = args.required("origin")?;
            args.no_options(&["extraAffects"])?;
            value(&plan.upsert_risk(&id, &raw, &origin).await?)
        }
        "updateRisk" => {
            let (id, risk) = (args.text("planId")?, args.text("keyOrId")?);
            let changes = args.changes(&[
                "title",
                "description",
                "likelihood",
                "impact",
                "mitigation",
                "contingency",
                "owner",
                "status",
                "affects",
                "mitigatedBy",
                "triggers",
            ])?;
            let changes = RiskChanges {
                title: args.field(&changes, "title")?,
                description: args.field(&changes, "description")?,
                likelihood: args.field(&changes, "likelihood")?,
                impact: args.field(&changes, "impact")?,
                mitigation: args.field(&changes, "mitigation")?,
                contingency: args.field(&changes, "contingency")?,
                owner: args.field(&changes, "owner")?,
                status: args.field(&changes, "status")?,
                affects: args.field(&changes, "affects")?,
                mitigated_by: args.field(&changes, "mitigatedBy")?,
                triggers: args.field(&changes, "triggers")?,
            };
            value(&plan.update_risk(&id, &risk, changes, &args.origin()?).await?)
        }
        "upsertDecision" => {
            let (id, input) = (args.text("planId")?, args.required::<Json>("input")?);
            value(&plan.upsert_decision(&id, &input, &args.required("origin")?).await?)
        }
        "evaluateDecision" => {
            let (id, decision) = (args.text("planId")?, args.text("keyOrId")?);
            let choice: Choice = args.optional("opts")?.unwrap_or_default();
            let choice = DecisionChoice {
                chosen: choice.chosen,
                decided_by: choice.decided_by,
                rationale: choice.rationale,
            };
            let decided = plan.evaluate_decision(&id, &decision, choice, &args.origin()?).await?;
            let mut out = json!({ "decision": to_value(&decided.decision), "choice": decided.choice });
            if let Some(result) = &decided.result {
                out["result"] = to_value(result);
            }
            Ok(Some(out))
        }
        "reopenDecision" => {
            let (id, decision) = (args.text("planId")?, args.text("keyOrId")?);
            value(&plan.reopen_decision(&id, &decision, &args.origin()?).await?)
        }
        "schedule" => {
            let (id, how) = args.schedule()?;
            value(&plan.schedule(&id, how.options()).await?)
        }
        "compactSchedule" => {
            let (id, how) = args.schedule()?;
            value(&plan.compact_schedule(&id, how.options()).await?)
        }
        "explain" => {
            let (id, item) = (args.text("planId")?, args.text("slugOrId")?);
            value(&plan.explain(&id, &item).await?)
        }
        "agentSlotWaits" => value(&plan.agent_slot_waits(&args.text("runId")?).await),
        "upstreamContext" => value(&plan.upstream_context(&args.text("workItemId")?).await?),
        "ingestArtifact" => {
            let artifact: Artifact = args.required("artifact")?;
            let source: Source = args.required("ctx")?;
            let source = SignalSource {
                plan_id: source.plan_id,
                work_item_id: source.work_item_id,
                run_id: source.run_id,
            };
            let taken = plan.ingest_artifact(&artifact, source).await?;
            Ok(Some(json!({
                "risks": to_value(&taken.risks),
                "decisions": to_value(&taken.decisions),
                "dependencies": to_value(&taken.dependencies),
                "issues": taken.issues,
            })))
        }
        "onArtifactRecorded" => {
            let (run, artifact) = (args.run()?, args.required::<Artifact>("artifact")?);
            value(&plan.on_artifact_recorded(&run, &artifact).await)
        }
        "onRunFinished" => {
            plan.on_run_finished(&args.run()?).await;
            Ok(None)
        }
        "onWorkItemsProjected" => {
            let changes: Vec<Projected> = args.required("changes")?;
            let changes: Vec<ProjectedWorkItem> = changes.into_iter().map(Projected::read).collect();
            let run_id: Option<String> = args.optional("runId")?;
            plan.on_work_items_projected(&changes, run_id.as_deref()).await;
            Ok(None)
        }
        _ => Err(OrreryError::new(
            ErrorCode::NotSupported,
            format!("the plan service has no '{method}' for plugins"),
        )),
    }
}

fn value(value: &(impl Serialize + ?Sized)) -> Answer {
    Ok(Some(to_value(value)))
}

fn optional(value: Option<impl Serialize>) -> Answer {
    Ok(value.map(|value| to_value(&value)))
}

fn nothing(done: Result<()>) -> Answer {
    done.map(|()| None)
}

fn refused(method: &str, why: &str) -> OrreryError {
    OrreryError::new(ErrorCode::PlanInvalid, format!("plan.{method}: {why}"))
}

/// The arguments of one call, in order. JSON has no `undefined`: in a list it is written as `null`, so a
/// `null` is an argument that was left out.
struct Args<'a> {
    method: &'a str,
    values: vec::IntoIter<Json>,
}

impl Args<'_> {
    fn read<T: DeserializeOwned>(&self, name: &str, value: Json) -> Result<T> {
        from_value(value).map_err(|error| refused(self.method, &format!("'{name}' is not valid: {error}")))
    }

    fn optional<T: DeserializeOwned>(&mut self, name: &str) -> Result<Option<T>> {
        let given = self.values.next().filter(|value| !value.is_null());
        given.map(|value| self.read(name, value)).transpose()
    }

    fn required<T: DeserializeOwned>(&mut self, name: &str) -> Result<T> {
        self.optional(name)?
            .ok_or_else(|| refused(self.method, &format!("'{name}' is missing")))
    }

    fn text(&mut self, name: &str) -> Result<String> {
        self.required(name)
    }

    /// The last argument of most methods: nobody in particular, unless the plugin says who.
    fn origin(&mut self) -> Result<PlanOrigin> {
        Ok(self.optional("origin")?.unwrap_or_else(system_origin))
    }

    /// An object of changes, which may name only these fields.
    fn changes(&mut self, known: &[&str]) -> Result<Json> {
        let changes: Json = self.required("changes")?;
        let fields = changes
            .as_object()
            .ok_or_else(|| refused(self.method, "'changes' is not an object"))?;
        match fields.keys().find(|field| !known.contains(&field.as_str())) {
            Some(field) => Err(self.unsupported(&format!("a change of '{field}'"))),
            None => Ok(changes),
        }
    }

    fn field<T: DeserializeOwned>(&self, changes: &Json, name: &str) -> Result<Option<T>> {
        let change = changes.get(name).cloned();
        change.map(|change| self.read(name, change)).transpose()
    }

    /// An options object whose options the Rust plan service keeps to itself.
    fn no_options(&mut self, private: &[&str]) -> Result<()> {
        let options: Json = self.optional("opts")?.unwrap_or_default();
        let given = |name: &&&str| options.get(**name).is_some_and(|value| *value != json!([]));
        match private.iter().find(given) {
            Some(option) => Err(self.unsupported(&format!("the option '{option}'"))),
            None => Ok(()),
        }
    }

    fn unsupported(&self, what: &str) -> OrreryError {
        let message = format!("plan.{}: {what} is not supported by the Rust daemon", self.method);
        OrreryError::new(ErrorCode::NotSupported, message)
    }

    fn schedule(&mut self) -> Result<(String, HowToSchedule)> {
        Ok((self.text("planId")?, self.optional("opts")?.unwrap_or_default()))
    }

    /// A run, or the few fields of one that the plan service reads. The rest is filled with nothing.
    fn run(&mut self) -> Result<Run> {
        let picked: PickedRun = self.required("run")?;
        let nowhere = Workspace::new(String::new(), String::new());
        let status = picked.status.unwrap_or(RunStatus::Running);
        let mut run = Run::new(picked.id, String::new(), String::new(), status, nowhere, String::new());
        run.outcome = picked.outcome;
        run.request_id = picked.request_id;
        run.work_item_id = picked.work_item_id;
        run.parent_run_id = picked.parent_run_id;
        Ok(run)
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct EnsurePlan {
    key: Option<String>,
    name: Option<String>,
    description: Option<String>,
    policy: Option<SchedulingPolicyOverrides>,
    risk_matrix: Option<RiskMatrixInput>,
    request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Register {
    request_id: String,
    items: Vec<Json>,
    risks: Option<Vec<Json>>,
    decisions: Option<Vec<Json>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Defer {
    blocked: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Choice {
    chosen: Option<String>,
    decided_by: Option<DecisionDecidedBy>,
    rationale: Option<String>,
}

/// `ScheduleOptions` without `inScope`, a function, which the host refuses.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct HowToSchedule {
    policy: Option<SchedulingPolicyOverrides>,
    running: Vec<String>,
    record: bool,
    run_id: Option<String>,
    origin: Option<PlanOrigin>,
}

impl HowToSchedule {
    fn options(&self) -> ScheduleOptions<'_> {
        ScheduleOptions {
            policy: self.policy.as_ref(),
            in_scope: None,
            running: &self.running,
            record: self.record,
            run_id: self.run_id.as_deref(),
            origin: self.origin.as_ref(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Source {
    plan_id: String,
    work_item_id: Option<String>,
    run_id: Option<String>,
}

/// `planForRun` reads no id, so a plugin may leave it out there.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PickedRun {
    #[serde(default)]
    id: String,
    status: Option<RunStatus>,
    outcome: Option<RunOutcome>,
    request_id: Option<String>,
    work_item_id: Option<String>,
    parent_run_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Projected {
    work_item: WorkItem,
    previous: WorkItemStatus,
    changes: Changed,
}

#[derive(Deserialize)]
struct Changed {
    status: WorkItemStatus,
    /// `runId` and `deferredReason`, where a `null` clears the field and is not the same as nothing.
    #[serde(flatten)]
    rest: JsonObject,
}

impl Projected {
    fn read(self) -> ProjectedWorkItem {
        let changes = self.changes;
        let run_id = changes.rest.get("runId");
        ProjectedWorkItem {
            work_item: self.work_item,
            previous: self.previous,
            changes: ProjectedChanges {
                status: changes.status,
                run_id: run_id.map(|id| id.as_str().map(str::to_owned)),
                clears_deferral: changes.rest.contains_key("deferredReason"),
            },
        }
    }
}
