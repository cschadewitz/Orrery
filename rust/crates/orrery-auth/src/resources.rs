//! Resource authorization: may this principal see this run, workflow, artifact or gate?
//!
//! Every rule reduces to two questions about a run's *root* - the run at the top of its
//! parent chain. Is the root's workflow in the principal's workflow scope, and (for an
//! `owned` principal) did this principal start the root? A child run, its steps, its events,
//! its artifacts and its gates are reachable exactly when its root is. That is the
//! inheritance rule. One root lends its readers to another, for reading only: a memory
//! consolidation run Orrery started for a request (#1402) carries that request's record, so it may be
//! read exactly by who may read the request's program run (its audience), never by its own workflow
//! or ownership. Reading it confers nothing else: acting on it (control, answers, releases) is for
//! an unrestricted principal alone, as for any run nobody owns. Nothing else is reachable through a
//! link that its own root would not grant.
//!
//! What a run *is* - its workflow, its parent and who started it - never changes once
//! `run.created` is written, so it is cached; who *owns* a root is read from `OwnershipStore`
//! every time, and must agree with the principal on the root's `run.created.actor` when the
//! log records one (#365). An unrestricted principal is never resolved at all: it can see
//! everything, so the guard passes its calls straight through and the models answer exactly as
//! they always have.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, Result};
use orrery_schema::fields::is_truthy;

use crate::ownership::{OwnerView, OwnershipStore};
use crate::principal::{Principal, RunScope, runs_unrestricted, workflow_allowed};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunFacts {
    pub workflow_id: String,
    pub parent_run_id: Option<String>,
    /// Whether `run.created` marks this run a dry run (#183); restricted artifact listings skip those (#367).
    pub dry_run: bool,
    /// The verified principal on the run's `run.created.actor` (#365); absent on older logs.
    pub started_by: Option<String>,
    /// For a root nobody started by hand that consolidates a request (#1402): the request's program
    /// run, whose readers alone may read this one. Only `run.created` says so, never a list row.
    pub audience_run_id: Option<String>,
}

/// `MEMORY_CONSOLIDATION_VAR` in the engine: the var a consolidation run's launch is in.
const MEMORY_CONSOLIDATION_VAR: &str = "consolidation";

/// The run a root Orrery started borrows its readers from, from its `run.created`; see `RunFacts`.
pub fn audience_of(created: &Json) -> Option<String> {
    let payload = created.get("payload")?;
    if ["parentRunId", "actor", "origin", "coordinator", "collaboration"]
        .iter()
        .any(|key| payload.get(key).is_some())
    {
        return None;
    }
    let audience = payload
        .get("vars")?
        .get(MEMORY_CONSOLIDATION_VAR)?
        .get("runId")?
        .as_str()?;
    (created.get("runId").and_then(Json::as_str) != Some(audience)).then(|| audience.to_owned())
}

impl RunFacts {
    /// The facts in a run's first event; `None` when that is not its `run.created`.
    pub fn of_first_event(event: &Json) -> Option<RunFacts> {
        if event.get("type").and_then(Json::as_str) != Some("run.created") {
            return None;
        }
        let payload = event.get("payload")?;
        let text = |value: Option<&Json>| value.and_then(Json::as_str).map(str::to_owned);
        Some(RunFacts {
            workflow_id: text(payload.get("workflowId"))?,
            parent_run_id: text(payload.get("parentRunId")),
            // What it simulated, on a dry run alone.
            dry_run: is_truthy(payload, "dryRun"),
            started_by: text(payload.get("actor").and_then(|actor| actor.get("principalId"))),
            audience_run_id: audience_of(event).filter(|run_id| !run_id.is_empty()),
        })
    }
}

/// A plan's id and key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanName {
    pub id: String,
    pub key: String,
}

/// What resource checks need to know about the store. A trait so tests can drive it with a fixture;
/// the daemon's is made from the engine and its stores.
#[async_trait(?Send)]
pub trait ResourceResolver {
    /// A run's workflow and parent, from its `run.created`; `None` when there is no such run.
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>>;
    /// The run an *open* gate or permission ask belongs to.
    async fn input_run(&self, request_id: &str) -> Result<Option<String>>;
    /// The run an artifact belongs to.
    async fn artifact_run(&self, artifact_id: &str) -> Result<Option<String>>;
    /// The run holding a claim on a work item.
    async fn claim_run(&self, work_item_id: &str) -> Result<Option<String>>;
    /// Whether a workflow id is registered (an inline `parent::node` id is judged by its root).
    fn workflow_exists(&self, workflow_id: &str) -> bool;
    /// A plan's id and key, looked up by either (#366), the way `PlanService.getPlan` does: by id,
    /// then by key. `None` when there is no such plan. A resolver without it places no plan, so a
    /// plan-scoped principal sees none.
    async fn plan(&self, _id_or_key: &str) -> Result<Option<PlanName>> {
        Ok(None)
    }
}

/// How deep a parent chain is followed before it is treated as broken (and so denied).
const MAX_DEPTH: usize = 64;
/// How many runs' facts are held. They are the index a restricted list read is filtered
/// through before any log is read (#367), so the bound is set well above a large store: past
/// it, the oldest entries go first, and a run that was evicted costs one `run.created` line to
/// learn again. A few hundred bytes each.
const MAX_CACHED: usize = 250_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRoot {
    pub root_run_id: String,
    pub workflow_id: String,
    /// The root's `run.created.actor` principal, when its log records one (#365).
    pub started_by: Option<String>,
    /// The run whose readers alone may read this root (`RunFacts::audience_run_id`).
    pub audience_run_id: Option<String>,
}

/// What a check is for: `Read` shows a run (its snapshot, events, artifacts, gates, claims);
/// `Act` changes or answers it. Only a check that names itself a read can reach a run through a
/// borrowed audience.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunAccessKind {
    Read,
    Act,
}

#[derive(Default)]
struct Facts {
    known: HashMap<String, Rc<RunFacts>>,
    /// Every key of `known`, oldest first.
    order: VecDeque<String>,
}

/// Whether a check over runs could be made at all is part of its answer: ownership is a file, and one
/// that cannot be read refuses the call rather than answering for it.
pub struct RunAccess {
    facts: RefCell<Facts>,
    pub resolver: Rc<dyn ResourceResolver>,
    pub ownership: OwnershipStore,
}

impl RunAccess {
    pub fn new(resolver: Rc<dyn ResourceResolver>, ownership: OwnershipStore) -> Self {
        RunAccess {
            facts: RefCell::default(),
            resolver,
            ownership,
        }
    }

    /// Seed the cache from a row the caller already holds (a `runs.list` page carries both facts).
    pub fn learn(&self, run_id: &str, facts: RunFacts) {
        self.keep(run_id, Rc::new(facts));
    }

    fn keep(&self, run_id: &str, facts: Rc<RunFacts>) {
        let mut held = self.facts.borrow_mut();
        if held.known.insert(run_id.to_owned(), facts).is_some() {
            return;
        }
        held.order.push_back(run_id.to_owned());
        if held.known.len() > MAX_CACHED
            && let Some(oldest) = held.order.pop_front()
        {
            held.known.remove(&oldest);
        }
    }

    async fn facts_of(&self, run_id: &str) -> Option<Rc<RunFacts>> {
        let cached = self.facts.borrow().known.get(run_id).cloned();
        if cached.is_some() {
            return cached;
        }
        // A log that cannot be read is a run this check cannot vouch for: deny, never allow. And
        // absence is not cached: the run may be created a moment from now.
        let found = Rc::new(self.resolver.run(run_id).await.ok()??);
        self.keep(run_id, found.clone());
        Some(found)
    }

    /// The run's root and the root's workflow, or `None` when the chain is missing or broken.
    pub async fn root(&self, run_id: &str) -> Option<RunRoot> {
        let mut id = run_id.to_owned();
        for _ in 0..MAX_DEPTH {
            let facts = self.facts_of(&id).await?;
            match &facts.parent_run_id {
                Some(parent) if !parent.is_empty() => id = parent.clone(),
                _ => {
                    return Some(RunRoot {
                        root_run_id: id,
                        workflow_id: facts.workflow_id.clone(),
                        started_by: facts.started_by.clone(),
                        audience_run_id: facts.audience_run_id.clone(),
                    });
                }
            }
        }
        None
    }

    /// Whether `principal` may see `run_id`. For a principal whose runs are unrestricted (a plan
    /// list does not narrow runs) this is true without a lookup - including for an id that names
    /// nothing, whose not-found is then the model's.
    pub async fn allows(&self, principal: &Principal, run_id: &str, access: RunAccessKind) -> Result<bool> {
        if runs_unrestricted(&principal.scope) {
            return Ok(true);
        }
        match self.judged(run_id, access).await {
            Some(root) => self.root_allows(principal, &root),
            None => Ok(false),
        }
    }

    /// The root a run's access is judged by: its own, or for a root that borrows its readers
    /// (`audience_run_id`), to read it, that audience's root. One step only: an audience that borrows in
    /// turn, or that cannot be read, grants nobody. To act on such a root, no restricted principal
    /// qualifies.
    async fn judged(&self, run_id: &str, access: RunAccessKind) -> Option<RunRoot> {
        let root = self.root(run_id).await?;
        let Some(audience) = root.audience_run_id.as_ref().filter(|id| !id.is_empty()) else {
            return Some(root);
        };
        if access != RunAccessKind::Read {
            return None;
        }
        self.root(audience)
            .await
            .filter(|audience| audience.audience_run_id.is_none())
    }

    pub fn root_allows(&self, principal: &Principal, root: &RunRoot) -> Result<bool> {
        self.judge(principal, root, None)
    }

    fn judge(&self, principal: &Principal, root: &RunRoot, owners: Option<&OwnerView>) -> Result<bool> {
        if !workflow_allowed(&principal.scope, &root.workflow_id) {
            return Ok(false);
        }
        if principal.scope.runs == RunScope::All {
            return Ok(true);
        }
        Ok(self.owner_in(root, owners)?.is_some_and(|owner| owner == principal.id))
    }

    /// Whether `principal` may see every one of `run_ids`, judged against one read of ownership
    /// (#367). Roots come first, since what a run is never changes; then every root is judged
    /// synchronously against the same `owner_view`, so the answer is one state of ownership.
    pub async fn allows_all(&self, principal: &Principal, run_ids: &[String], access: RunAccessKind) -> Result<bool> {
        if runs_unrestricted(&principal.scope) {
            return Ok(true);
        }
        let mut roots = Vec::with_capacity(run_ids.len());
        for run_id in run_ids {
            let Some(root) = self.judged(run_id, access).await else {
                return Ok(false);
            };
            roots.push(root);
        }
        let owners = self.ownership.owner_view()?;
        for root in &roots {
            if !self.judge(principal, root, Some(&owners))? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Who owns a root for visibility. The durable `ownership.json` record decides, as it always
    /// has: it is written before execution starts, and `OwnershipStore::forget` can correct it,
    /// which an immutable log line cannot. The root's `run.created.actor` (#365) is a second
    /// witness: when it names a different principal, the root is owned by nobody rather than by
    /// either. A log from before actors were recorded names nobody and changes nothing.
    pub fn owner_of(&self, root: &RunRoot) -> Result<Option<String>> {
        self.owner_in(root, None)
    }

    fn owner_in(&self, root: &RunRoot, owners: Option<&OwnerView>) -> Result<Option<String>> {
        let recorded = match owners {
            Some(owners) => owners.owner(&root.root_run_id),
            None => self.ownership.owner(&root.root_run_id)?,
        };
        Ok(recorded.filter(|recorded| root.started_by.as_ref().is_none_or(|by| by == recorded)))
    }

    /// Whether the run is a dry run by its own `run.created`; a run this cannot read is not one.
    pub async fn dry_run(&self, run_id: &str) -> bool {
        self.facts_of(run_id).await.is_some_and(|facts| facts.dry_run)
    }

    /// Whether `ancestor` is `run_id` or one of its ancestors - "this run and its descendants".
    pub async fn within(&self, run_id: &str, ancestor: &str) -> bool {
        let mut id = run_id.to_owned();
        for _ in 0..MAX_DEPTH {
            if id.is_empty() {
                return false;
            }
            if id == ancestor {
                return true;
            }
            match self.facts_of(&id).await.and_then(|facts| facts.parent_run_id.clone()) {
                Some(parent) => id = parent,
                None => return false,
            }
        }
        false
    }
}
