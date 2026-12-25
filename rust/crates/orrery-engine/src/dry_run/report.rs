//! What a dry run did, traced from the logs of its tree.

use indexmap::{IndexMap, IndexSet};
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_js::json::from_value;
use orrery_model::{
    DryRunReport, DryRunReportAssumptions, DryRunReportChoices, DryRunReportFailures, DryRunReportRuns,
    DryRunReportUnreachedNodes, DryRunReportUntakenEdges, DryRunReportUntakenOptions, NodeDef, OrreryEventPayload,
    RunState, StepRun, StepStatus, WorkflowDefinition,
};
use orrery_run::orchestrator::{Orchestrator, dry_run_definition_key};

pub const DRY_RUN_LIMITS: &str = "Simulated with fixtures: no agent, tool, integration or person took part. This \
                                  shows how the workflow routes with these fixtures; it is not evidence that a live \
                                  run would produce them.";

/// The most runs of a tree a report follows.
const MAX_RUNS: usize = 10_000;

/// The exact definition a run of a dry run walked, from the snapshot taken before its `run.created`.
/// Never the workflow catalog: a registered child may have changed or gone since.
pub async fn dry_run_definition(
    orchestrator: &(impl Orchestrator + ?Sized),
    state: &RunState,
) -> Result<Option<WorkflowDefinition>> {
    let run = &state.run;
    if run.dry_run.is_none() {
        return Ok(None);
    }
    let kept = orchestrator
        .stores()
        .execution
        .get_generation(&dry_run_definition_key(&run.id))
        .await?;
    let Some(kept) = kept else {
        return Ok(None);
    };
    let named = |field: &str| kept.get(field).and_then(Json::as_str);
    if named("id") != Some(&run.workflow_id) || named("version") != Some(&run.workflow_version) {
        return Ok(None);
    }
    from_value(kept).map(Some).map_err(OrreryError::foreign)
}

/// The assumption a simulated step recorded with its result.
fn assumption(step: &StepRun) -> Option<(String, String)> {
    let dry = step.result.as_ref()?.data.get("dryRun")?;
    let text = |field: &str| dry.get(field).and_then(Json::as_str).map(str::to_owned);
    Some((text("assumption")?, text("detail")?))
}

/// The choices made and by whom, the branches never taken, the assumptions behind them, and what
/// failed. It only reads, and refuses a run that is not a dry run.
pub async fn dry_run_report(orchestrator: &(impl Orchestrator + ?Sized), run_id: &str) -> Result<DryRunReport> {
    let root = orchestrator.get_state(run_id).await?;
    let Some(dry_run) = root.run.dry_run.clone() else {
        return Err(
            OrreryError::new(ErrorCode::RunState, format!("run {run_id} is not a dry run"))
                .with_details(json!({ "runId": run_id })),
        );
    };
    let mut report = DryRunReport {
        run_id: run_id.to_owned(),
        status: root.run.status,
        outcome: root.run.outcome,
        dry_run,
        runs: Vec::new(),
        choices: Vec::new(),
        untaken_options: Vec::new(),
        untaken_edges: Vec::new(),
        unreached_nodes: Vec::new(),
        assumptions: Vec::new(),
        failures: Vec::new(),
        limits: DRY_RUN_LIMITS.to_owned(),
    };
    let mut queue = vec![root];
    let mut at = 0;
    while at < queue.len().min(MAX_RUNS) {
        let children = report_run(orchestrator, &queue[at], &mut report).await?;
        queue.extend(children);
        at += 1;
    }
    Ok(report)
}

/// Add one run of the tree. Gives the runs its steps started.
async fn report_run(
    orchestrator: &(impl Orchestrator + ?Sized),
    state: &RunState,
    report: &mut DryRunReport,
) -> Result<Vec<RunState>> {
    let run = &state.run;
    let run_id = || run.id.clone();
    report.runs.push(DryRunReportRuns {
        run_id: run_id(),
        workflow_id: run.workflow_id.clone(),
        status: run.status,
    });
    let node_of: IndexMap<&str, &str> = state
        .steps
        .values()
        .map(|step| (step.id.as_str(), step.node_id.as_str()))
        .collect();
    let mut chosen: IndexMap<String, IndexSet<String>> = IndexMap::new();
    for event in orchestrator.stores().events.read(&run.id).await? {
        if let OrreryEventPayload::DecisionResolved(resolved) = event.payload {
            let node_id = node_of.get(resolved.step_run_id.as_str()).copied().unwrap_or("?");
            chosen
                .entry(node_id.to_owned())
                .or_default()
                .insert(resolved.choice.clone());
            report.choices.push(DryRunReportChoices {
                run_id: run_id(),
                node_id: node_id.to_owned(),
                choice: resolved.choice,
                source: resolved.source,
            });
        }
    }
    let steps = state.step_order.iter().filter_map(|id| state.steps.get(id));
    let order: Vec<&StepRun> = steps.filter(|step| step.reused_from.is_none()).collect();
    let mut children = Vec::new();
    for step in &order {
        if let Some((assumption, detail)) = assumption(step) {
            report.assumptions.push(DryRunReportAssumptions {
                run_id: run_id(),
                node_id: step.node_id.clone(),
                assumption,
                detail,
            });
        }
        if let (StepStatus::Failed, Some(error)) = (step.status, &step.error) {
            report.failures.push(DryRunReportFailures {
                run_id: run_id(),
                node_id: step.node_id.clone(),
                code: error.code.clone(),
                message: error.message.clone(),
            });
        }
        for child in &step.child_run_ids {
            children.push(orchestrator.get_state(child).await?);
        }
    }
    let Some(definition) = dry_run_definition(orchestrator, state).await? else {
        return Ok(children);
    };
    let visited: IndexSet<&str> = order.iter().map(|step| step.node_id.as_str()).collect();
    let followed: IndexSet<(&str, &str)> = order
        .windows(2)
        .filter_map(|pair| match pair {
            [from, to] => Some((from.node_id.as_str(), to.node_id.as_str())),
            _ => None,
        })
        .collect();
    for (node_id, node) in &definition.nodes {
        let options = match node {
            NodeDef::Gate(gate) => &gate.options,
            NodeDef::Decision(decision) => &decision.options,
            _ => continue,
        };
        if !visited.contains(node_id.as_str()) {
            continue;
        }
        let taken = chosen.get(node_id);
        let ids = options.iter().map(|option| option.id.clone());
        let untaken: Vec<String> = ids
            .filter(|id| !taken.is_some_and(|taken| taken.contains(id)))
            .collect();
        if !untaken.is_empty() {
            report.untaken_options.push(DryRunReportUntakenOptions {
                run_id: run_id(),
                node_id: node_id.clone(),
                options: untaken,
            });
        }
    }
    for edge in &definition.edges {
        let (from, to) = (edge.from.as_str(), edge.to.as_str());
        if visited.contains(from) && !followed.contains(&(from, to)) {
            report.untaken_edges.push(DryRunReportUntakenEdges {
                run_id: run_id(),
                from: edge.from.clone(),
                to: edge.to.clone(),
                label: edge.label.clone().filter(|label| !label.is_empty()),
            });
        }
    }
    let nodes = definition.nodes.keys();
    let node_ids: Vec<String> = nodes.filter(|id| !visited.contains(id.as_str())).cloned().collect();
    if !node_ids.is_empty() {
        report.unreached_nodes.push(DryRunReportUnreachedNodes {
            run_id: run_id(),
            node_ids,
        });
    }
    Ok(children)
}
