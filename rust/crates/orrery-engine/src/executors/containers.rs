//! Container executors: loop, parallel and subworkflow, from
//! packages/engine/src/executors/containers.ts.
//!
//! Each iteration or branch is a child run with its own event log; the parent step records
//! `child.spawned` and `child.finished` so the whole tree is traversable.
//!
//! Every child is spawned under a stable `branch` key (iteration index, branch name) so that when an
//! interrupted container step is re-attempted on resume, `ctx.run_child` re-attaches to the children
//! the interrupted attempt already spawned instead of starting them again.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use orrery_base::{ErrorCode, Json, JsonObject, Result, json};
use orrery_core::INLINE_SEP;
use orrery_core::expr::{JsValue, coerce_workflow_string};
use orrery_js::json as js;
use orrery_model::run::succeeded;
use orrery_model::{
    BranchSkipReason, BranchSkipped, LoopIteration, LoopNode, LoopNodeMode, NodeDef, ParallelNode, ParallelNodeForEach,
    ParallelNodeJoin, RunOutcome, RunState, RunStatus, SubworkflowRef,
};
use orrery_run::fan_out::{FanOut, paused_by_children};
use orrery_run::step::{ChildTarget, NodeExecutor, RunChildOptions, StepContext, StepOutcome};
use orrery_store::{WorkItemClaim, owns_claim};

use super::{json_vars, node_vars, wrong_node};

fn target(ctx: &dyn StepContext, reference: &SubworkflowRef, suffix: Option<&str>) -> ChildTarget {
    match reference {
        SubworkflowRef::Workflow(reference) => ChildTarget::Workflow(reference.workflow.clone()),
        SubworkflowRef::Graph(reference) => {
            let parts: Vec<&str> = [ctx.definition().id.as_str(), ctx.node_id()]
                .into_iter()
                .chain(suffix)
                .collect();
            ChildTarget::Inline {
                graph: Rc::new(reference.graph.clone()),
                inline_id: parts.join(INLINE_SEP),
            }
        }
    }
}

fn child_outcome(states: &[RunState]) -> (bool, JsonObject) {
    let children: Vec<Json> = states
        .iter()
        .map(|state| {
            let run = &state.run;
            let mut child = json!({ "runId": run.id, "status": run.status });
            if let Some(outcome) = run.outcome {
                child["outcome"] = json!(outcome);
            }
            child["vars"] = json!(run.vars);
            child
        })
        .collect();
    let data = JsonObject::from_iter([("children".to_owned(), Json::Array(children))]);
    (states.iter().all(succeeded), data)
}

/// The items of an array, or the values of an object; anything else has none.
fn items_of(value: &JsValue) -> Vec<JsValue> {
    match value {
        JsValue::Array(items) => items.to_vec(),
        JsValue::Object(entries) => entries.values().cloned().collect(),
        _ => Vec::new(),
    }
}

fn count(length: usize) -> i64 {
    i64::try_from(length).unwrap_or(i64::MAX)
}

pub struct LoopExecutor;

#[async_trait(?Send)]
impl NodeExecutor for LoopExecutor {
    fn node_type(&self) -> &'static str {
        "loop"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        match &*ctx.node().clone() {
            NodeDef::Loop(node) => run_loop(&*ctx, node).await,
            node => Err(wrong_node(node, "loop")),
        }
    }
}

async fn run_loop(ctx: &dyn StepContext, node: &LoopNode) -> Result<StepOutcome> {
    let condition = node.condition.as_deref().unwrap_or_default();
    let list = if node.mode == LoopNodeMode::ForEach {
        let items = ctx.evaluate(node.items.as_deref().unwrap_or_default(), None).await?;
        Some(items_of(&items))
    } else {
        None
    };
    let limit = list
        .as_ref()
        .map_or(node.max_iterations, |list| count(list.len()).min(node.max_iterations));
    let mut results: Vec<RunState> = Vec::new();
    for iteration in 0..limit {
        if ctx.signal().aborted() {
            return Ok(StepOutcome::failed(ErrorCode::Cancelled, "cancelled"));
        }
        let mut scope = JsonObject::new();
        scope.insert("iteration".to_owned(), json!(iteration));
        scope.insert(node.index_var.clone(), json!(iteration));
        let item = usize::try_from(iteration)
            .ok()
            .and_then(|index| list.as_ref()?.get(index));
        if let Some(item) = item {
            // An item that is `undefined` hides an outer var of its name all the same.
            scope.insert(node.item_var.clone(), item.to_value());
        }
        if node.mode == LoopNodeMode::While && !ctx.evaluate(condition, Some(scope.clone())).await?.boolean() {
            break;
        }
        let mut started = LoopIteration::new(ctx.step_id().to_owned(), iteration);
        started.item = item.and_then(JsValue::to_json);
        ctx.emit(started.into()).await?;
        let options = RunChildOptions {
            branch: Some(iteration.to_string()),
            vars: Some(scope.clone()),
            ..RunChildOptions::default()
        };
        let state = ctx.run_child(target(ctx, &node.body, None), options).await?;
        if let Some(parked) = paused_by_children(ctx, std::slice::from_ref(&state)).await? {
            return Ok(parked);
        }
        let failed = !succeeded(&state);
        let run = state.run.clone();
        results.push(state);
        if failed && node.break_on_failure {
            let why = run.outcome.map(|outcome| outcome.as_str().to_owned());
            let why = why.or(run.error.map(|error| error.message)).unwrap_or_default();
            let message = format!("loop iteration {iteration} {} ({why})", run.status);
            return Ok(StepOutcome::failed(ErrorCode::RunState, message).with_details(json!({ "childRunId": run.id })));
        }
        if node.mode == LoopNodeMode::Until {
            scope.extend(results.last().map(|child| ("child".to_owned(), js::to_value(child))));
            if ctx.evaluate(condition, Some(scope)).await?.boolean() {
                break;
            }
        }
    }
    let (ok, mut data) = child_outcome(&results);
    data.insert("iterations".to_owned(), json!(results.len()));
    data.insert("ok".to_owned(), json!(ok));
    Ok(StepOutcome::completed_data(data))
}

/// One branch of a fan-out: a stable key, what it waits for, and how to start it.
struct Branch {
    key: String,
    depends_on: Vec<String>,
    work_item_id: Option<String>,
    target: ChildTarget,
    vars: JsonObject,
}

/// What became of a branch: a child run, or a reason it never started.
enum BranchResult {
    Ran(Box<RunState>),
    Skipped(BranchSkipReason),
}

impl BranchResult {
    fn state(&self) -> Option<&RunState> {
        match self {
            BranchResult::Ran(state) => Some(state),
            BranchResult::Skipped(_) => None,
        }
    }
}

/// `runBranches`: runs `branches` with at most `concurrency` in flight, honouring `dependsOn`. A
/// branch starts only once every key it depends on has succeeded, and is skipped (`dependency`) as
/// soon as one of them cannot: it failed, was itself skipped, or names a key this fan-out does not
/// have. A *parked* prerequisite decides nothing, so its dependants simply stay unstarted until the
/// step is re-attempted on resume.
///
/// When a finished branch already settles the join, the remaining branches are never started
/// (`failFast`) and the ones still running are asked to stop through the signal they were handed.
struct Branches {
    ctx: Rc<dyn StepContext>,
    list: Vec<Rc<Branch>>,
    keys: IndexSet<String>,
    out: RefCell<IndexMap<String, BranchResult>>,
    fan: FanOut,
    join: ParallelNodeJoin,
    fail_fast: bool,
}

impl Branches {
    fn has(&self, key: &str) -> bool {
        self.out.borrow().contains_key(key)
    }

    fn met(&self, branch: &Branch) -> bool {
        let out = self.out.borrow();
        let done = |key: &String| out.get(key).and_then(BranchResult::state).is_some_and(succeeded);
        branch.depends_on.iter().all(done)
    }

    fn unmeetable(&self, branch: &Branch) -> bool {
        let out = self.out.borrow();
        branch.depends_on.iter().any(|key| {
            let lost = |result: &BranchResult| {
                let open = |state: &RunState| succeeded(state) || state.run.status == RunStatus::Paused;
                !result.state().is_some_and(open)
            };
            !self.keys.contains(key) || out.get(key).is_some_and(lost)
        })
    }

    /// Whether a dependency can still be met: not yet resolved, or parked and waiting for a human.
    fn held(&self, branch: &Branch) -> bool {
        let out = self.out.borrow();
        branch.depends_on.iter().any(|key| match out.get(key) {
            None => self.keys.contains(key),
            Some(result) => result
                .state()
                .is_some_and(|state| state.run.status == RunStatus::Paused),
        })
    }

    async fn skip(&self, branch: &Branch, reason: BranchSkipReason) -> Result<()> {
        let result = BranchResult::Skipped(reason);
        self.out.borrow_mut().insert(branch.key.clone(), result);
        let mut skipped = BranchSkipped::new(self.ctx.step_id().to_owned(), branch.key.clone(), reason);
        skipped.work_item_id.clone_from(&branch.work_item_id);
        self.ctx.emit(skipped.into()).await?;
        Ok(())
    }

    /// With `failFast` (the default) a branch that already settles the join stops the node:
    /// `join: all` is lost the moment one branch does not succeed, `join: any` is won the moment one
    /// does. A *parked* branch settles nothing (a human may still steer it to success), so it never
    /// triggers the stop.
    fn decided(&self, state: &RunState, branch: &Branch) -> Option<String> {
        if !self.fail_fast || state.run.status == RunStatus::Paused {
            return None;
        }
        let stop = match self.join {
            ParallelNodeJoin::Any => succeeded(state),
            ParallelNodeJoin::All => !succeeded(state),
        };
        stop.then(|| {
            let (node, key, join) = (self.ctx.node_id(), &branch.key, self.join);
            format!("parallel '{node}': branch '{key}' decided join '{join}' (failFast)")
        })
    }

    fn launch(self: &Rc<Self>, branch: &Rc<Branch>) {
        let (all, branch) = (self.clone(), branch.clone());
        self.fan.launch(branch.key.clone(), move |signal| {
            Box::pin(async move {
                // Claimed here rather than up front: a branch that never becomes ready must not take
                // ownership of its work item, or it would block the dispatcher that can run it.
                if !claim_work_item(&*all.ctx, &branch).await? {
                    return all.skip(&branch, BranchSkipReason::Claimed).await;
                }
                let options = RunChildOptions {
                    branch: Some(branch.key.clone()),
                    vars: Some(branch.vars.clone()),
                    work_item_id: branch.work_item_id.clone(),
                    signal: Some(signal),
                    ..RunChildOptions::default()
                };
                let state = all.ctx.run_child(branch.target.clone(), options).await?;
                let reason = all.decided(&state, &branch);
                let result = BranchResult::Ran(Box::new(state));
                all.out.borrow_mut().insert(branch.key.clone(), result);
                if let Some(reason) = reason {
                    all.fan.halt(&reason);
                }
                Ok(())
            })
        });
    }

    async fn run(self: &Rc<Self>) -> Result<()> {
        loop {
            // Skipping one branch can make its own dependants unmeetable, so go on until nothing changes.
            let mut changed = true;
            while changed {
                changed = false;
                for branch in &self.list {
                    if self.has(&branch.key) || self.fan.is_running(&branch.key) || !self.unmeetable(branch) {
                        continue;
                    }
                    self.skip(branch, BranchSkipReason::Dependency).await?;
                    changed = true;
                }
            }
            for branch in &self.list {
                if self.fan.slots() == 0 {
                    break;
                }
                if !self.has(&branch.key) && !self.fan.is_running(&branch.key) && self.met(branch) {
                    self.launch(branch);
                }
            }
            if self.fan.in_flight() == 0 {
                break;
            }
            self.fan.settled(None).await;
        }
        self.fan.check()?;
        // Whatever is left never started: because failFast cut the fan-out short, or because a parked
        // prerequisite has not answered yet (those stay unrecorded; resume may still run them).
        // Recording one branch can release the next in a chain, so go on until nothing changes here too.
        let mut changed = true;
        while changed {
            changed = false;
            for branch in &self.list {
                if self.has(&branch.key) || self.held(branch) {
                    continue;
                }
                let reason = if self.unmeetable(branch) {
                    BranchSkipReason::Dependency
                } else {
                    BranchSkipReason::FailFast
                };
                self.skip(branch, reason).await?;
                changed = true;
            }
        }
        Ok(())
    }
}

/// Take ownership of the work item a branch stands for, so that two fan-outs over the same items
/// cannot both launch it (two workspaces, two agent sessions, one work item). A branch without a
/// work item needs no claim; a re-attempted or resumed step re-claims what it already owns, which is
/// what keeps `run_child`'s re-attach path working after a crash.
async fn claim_work_item(ctx: &dyn StepContext, branch: &Branch) -> Result<bool> {
    let Some(work_item_id) = branch.work_item_id.as_ref().filter(|id| !id.is_empty()) else {
        return Ok(true);
    };
    let run = ctx.run();
    let held = run
        .with_ownership(async || {
            let claim = WorkItemClaim {
                work_item_id: work_item_id.clone(),
                run_id: run.id.clone(),
                branch: branch.key.clone(),
                step_run_id: Some(ctx.step_id().to_owned()),
                at: ctx.clock().iso_now(),
            };
            ctx.stores().claims.claim(claim).await
        })
        .await?;
    // Every branch launched with this one claims its item before this one starts a child, which holds
    // the run's lease for as long as its workspace takes to make. The TypeScript queues all the claims
    // on the lease as it launches the branches. Stores in memory never wait here, so without this two
    // dispatchers of the same items would take some each, and a `join: all` be lost in both.
    tokio::task::yield_now().await;
    if owns_claim(&held, &run.id, &branch.key) {
        return Ok(true);
    }
    ctx.logger().warn(
        "work item already claimed",
        json!({
            "branch": branch.key,
            "workItemId": work_item_id,
            "owner": held.run_id,
            "ownerBranch": held.branch,
        }),
    );
    Ok(false)
}

pub struct ParallelExecutor;

#[async_trait(?Send)]
impl NodeExecutor for ParallelExecutor {
    fn node_type(&self) -> &'static str {
        "parallel"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        match &*ctx.node().clone() {
            NodeDef::Parallel(node) => run_parallel(ctx, node).await,
            node => Err(wrong_node(node, "parallel")),
        }
    }
}

async fn run_parallel(ctx: Rc<dyn StepContext>, node: &ParallelNode) -> Result<StepOutcome> {
    let name = ctx.node_id().to_owned();
    let invalid = |why: String| {
        StepOutcome::failed(ErrorCode::WorkflowInvalid, format!("parallel '{name}': {why}")).with_details(json!({}))
    };
    let list = match (&node.branches, &node.for_each) {
        (Some(branches), _) => branches
            .iter()
            .map(|(key, reference)| Branch {
                key: key.clone(),
                depends_on: Vec::new(),
                work_item_id: None,
                target: target(&*ctx, reference, Some(key)),
                vars: JsonObject::from_iter([("branch".to_owned(), json!(key))]),
            })
            .collect(),
        (None, for_each) => match for_each_branches(&*ctx, for_each.as_ref()).await? {
            Ok(branches) => branches,
            Err(why) => return Ok(invalid(why)),
        },
    };
    let mut keys = IndexSet::new();
    for branch in &list {
        if !keys.insert(branch.key.clone()) {
            let key = &branch.key;
            return Ok(invalid(format!("forEach.key is not unique ('{key}' appears twice)")));
        }
    }
    let branches = Rc::new(Branches {
        ctx: ctx.clone(),
        list: list.into_iter().map(Rc::new).collect(),
        keys,
        out: RefCell::default(),
        fan: FanOut::new(usize::try_from(node.concurrency).unwrap_or_default()),
        join: node.join,
        fail_fast: node.fail_fast,
    });
    branches.run().await?;

    let total = branches.list.len();
    let (states, summary) = summarize(&branches);
    let not_started = total - states.len();
    if let Some(parked) = paused_by_children(&*ctx, &states).await? {
        return Ok(parked);
    }
    let with_status = |status: &str| summary.iter().filter(|branch| branch["status"] == status).count();
    let (blocked, claimed) = (with_status("blocked"), with_status("claimed"));
    let (ok, mut data) = child_outcome(&states);
    data.insert("branches".to_owned(), Json::Array(summary));
    if not_started > 0 {
        data.insert("skipped".to_owned(), json!(not_started));
    }
    let lost = match node.join {
        ParallelNodeJoin::All => !ok || not_started > 0,
        ParallelNodeJoin::Any => !states.iter().any(succeeded),
    };
    if lost {
        let bad = states.iter().filter(|state| !succeeded(state)).count();
        let halted = not_started - blocked - claimed;
        let why: Vec<String> = [
            (blocked, format!("{blocked} blocked by a dependency")),
            (claimed, format!("{claimed} claimed by another run")),
            (halted, format!("{halted} not started: failFast")),
        ]
        .into_iter()
        .filter(|(branches, _)| *branches > 0)
        .map(|(_, why)| why)
        .collect();
        let why = if why.is_empty() {
            String::new()
        } else {
            format!(" ({})", why.join(", "))
        };
        let message = format!("parallel '{name}': {bad} of {total} branches did not succeed{why}");
        return Ok(StepOutcome::failed(ErrorCode::RunState, message).with_details(Json::Object(data)));
    }
    data.insert("ok".to_owned(), json!(ok));
    Ok(StepOutcome::completed_data(data))
}

/// The children that ran, in branch order, and what became of every branch, so a summary step (or a
/// UI) can say what happened to each without reading the log.
fn summarize(branches: &Branches) -> (Vec<RunState>, Vec<Json>) {
    let out = branches.out.borrow();
    let mut states = Vec::new();
    let mut summary = Vec::new();
    for branch in &branches.list {
        let mut entry = json!({ "branch": branch.key });
        if let Some(work_item_id) = &branch.work_item_id {
            entry["workItemId"] = json!(work_item_id);
        }
        let result = out.get(&branch.key);
        if let Some(state) = result.and_then(BranchResult::state) {
            entry["runId"] = json!(state.run.id);
            entry["status"] = json!(state.run.status);
            if let Some(outcome) = state.run.outcome {
                entry["outcome"] = json!(outcome);
            }
            entry["ok"] = json!(succeeded(state));
            states.push(state.clone());
        } else {
            entry["status"] = json!(match result {
                Some(BranchResult::Skipped(BranchSkipReason::Dependency)) => "blocked",
                Some(BranchResult::Skipped(BranchSkipReason::Claimed)) => "claimed",
                _ => "skipped",
            });
            entry["ok"] = json!(false);
        }
        summary.push(entry);
    }
    (states, summary)
}

/// `str` in `forEachBranches`: an item's expression as text; empty is as good as absent.
async fn text_of(ctx: &dyn StepContext, expression: Option<&String>, scope: &JsonObject) -> Result<Option<String>> {
    let Some(expression) = expression.filter(|expression| !expression.is_empty()) else {
        return Ok(None);
    };
    let value = ctx.evaluate(expression, Some(scope.clone())).await?;
    if value.is_nullish() || value.as_str() == Some("") {
        return Ok(None);
    }
    Ok(Some(coerce_workflow_string(&value).to_string()))
}

/// `forEachBranches`: the branches of a `forEach` fan-out, each per-item expression evaluated in the
/// item's scope. The inner error says what is wrong with the node.
async fn for_each_branches(
    ctx: &dyn StepContext,
    for_each: Option<&ParallelNodeForEach>,
) -> Result<Result<Vec<Branch>, String>> {
    // Validation allows no parallel node with neither.
    let Some(for_each) = for_each else {
        return Ok(Ok(Vec::new()));
    };
    let items = items_of(&ctx.evaluate(&for_each.items, None).await?);
    let mut branches = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let mut scope = JsonObject::new();
        scope.insert(for_each.item_var.clone(), item.to_value());
        scope.insert(for_each.index_var.clone(), json!(index));
        let key = text_of(ctx, for_each.key.as_ref(), &scope).await?;
        let key = key.unwrap_or_else(|| index.to_string());
        let depends_on = match for_each.depends_on.as_ref().filter(|expression| !expression.is_empty()) {
            Some(expression) => ctx.evaluate(expression, Some(scope.clone())).await?,
            None => JsValue::Undefined,
        };
        let depends_on = match &depends_on {
            JsValue::Array(keys) => keys.iter().map(|key| key.to_js_string().to_string()).collect(),
            key if key.is_nullish() || key.as_str() == Some("") => Vec::new(),
            key => vec![key.to_js_string().to_string()],
        };
        // A value whose text is empty, such as `[]`, names neither of the two. It is a key, though.
        let named = |text: &String| !text.is_empty();
        let work_item_id = text_of(ctx, for_each.work_item_id.as_ref(), &scope)
            .await?
            .filter(named);
        let workflow = text_of(ctx, for_each.workflow.as_ref(), &scope).await?.filter(named);
        // `body` may be omitted when `workflow` names the target for every item (see program.yaml).
        let target = match (workflow, &for_each.body) {
            (Some(workflow), _) => ChildTarget::Workflow(workflow),
            (None, Some(body)) => target(ctx, body, None),
            (None, None) => {
                return Ok(Err(format!(
                    "forEach.workflow resolved to nothing for item {key} and there is no 'body' to fall back on"
                )));
            }
        };
        branches.push(Branch {
            key,
            depends_on,
            work_item_id,
            target,
            vars: scope,
        });
    }
    Ok(Ok(branches))
}

pub struct SubworkflowExecutor;

#[async_trait(?Send)]
impl NodeExecutor for SubworkflowExecutor {
    fn node_type(&self) -> &'static str {
        "subworkflow"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let node = ctx.node().clone();
        let NodeDef::Subworkflow(node) = &*node else {
            return Err(wrong_node(&node, "subworkflow"));
        };
        let mut vars = node_vars(&*ctx, &node.vars).await?;
        let (_, undefined_vars) = json_vars(&vars);
        for name in &undefined_vars {
            vars.insert(name.as_str().into(), JsValue::Null);
        }
        let options = RunChildOptions {
            vars: Some(json_vars(&vars).0),
            undefined_vars,
            ..RunChildOptions::default()
        };
        let child = ChildTarget::Workflow(node.workflow.clone());
        let state = ctx.run_child(child, options).await?;
        let states = std::slice::from_ref(&state);
        if let Some(parked) = paused_by_children(&*ctx, states).await? {
            return Ok(parked);
        }
        let run = &state.run;
        let (ok, mut data) = child_outcome(states);
        if !ok {
            let error = run.error.as_ref().map(|error| error.message.as_str());
            let why = error.or(run.outcome.map(RunOutcome::as_str)).unwrap_or_default();
            let message = format!("subworkflow '{}' {}: {why}", node.workflow, run.status);
            return Ok(StepOutcome::failed(ErrorCode::RunState, message).with_details(json!({ "childRunId": run.id })));
        }
        data.insert("ok".to_owned(), json!(ok));
        data.insert("childRunId".to_owned(), json!(run.id));
        data.insert("childVars".to_owned(), json!(run.vars));
        Ok(StepOutcome::completed_data(data))
    }
}
