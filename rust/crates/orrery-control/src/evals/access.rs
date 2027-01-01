//! Who may see and run evals (#2474). The guard has already asked for the method's own permission; what
//! is left depends on which workflows an experiment runs and who started it.

use std::rc::Rc;

use orrery_auth::audit::AuditTransport;
use orrery_auth::errors::{auth_forbidden, auth_required};
use orrery_auth::principal::{Grant, RunScope, workflow_allowed};
use orrery_auth::{MethodContext, Permission, Principal, holds, principal_of};
use orrery_base::Result;
use orrery_model::evals::ExperimentState;
use orrery_model::{EvalSuite, EvalTarget, MutationActor};

/// The workflows an experiment or a suite runs. `None`: they cannot be told.
pub type Workflows = Option<Vec<String>>;

/// The principal an actor's credential gives now, or nothing once it has ended.
pub type CurrentPrincipal = Rc<dyn Fn(&MutationActor) -> Option<Principal>>;

/// A suite that tests a prompt template runs a workflow Orrery made for it (#2472). No scope is about that
/// one, so only a credential for every workflow may see or run it.
pub fn experiment_workflows(state: &ExperimentState) -> Workflows {
    if matches!(state.suite.target, EvalTarget::Template(_)) {
        return None;
    }
    let pinned = state.pins.workflows.values();
    Some(pinned.map(|workflow| workflow.id.clone()).collect())
}

/// Whether an experiment's record names the workflow of every variant, the one made for a prompt included.
/// Without that nobody can tell what they would allow, so nothing more of it runs or is graded, whatever
/// the credential. It can still be read and cancelled.
pub fn names_its_workflows(state: &ExperimentState) -> bool {
    let named = |id: &String| state.pins.workflows.get(id).is_some_and(|pinned| !pinned.id.is_empty());
    let variants = &state.suite.variants;
    !variants.is_empty() && variants.iter().all(|variant| named(&variant.id))
}

/// As [`experiment_workflows`], before there is an experiment.
pub fn suite_workflows(suite: &EvalSuite) -> Workflows {
    let EvalTarget::Workflow(target) = &suite.target else {
        return None;
    };
    let own = suite.variants.iter().filter_map(|variant| variant.workflow.as_ref());
    let own = own.map(|workflow| workflow.id.clone());
    Some([target.workflow.clone()].into_iter().chain(own).collect())
}

/// An empty list says no more about what runs than none does, so it allows nobody more.
fn allows(principal: &Principal, workflows: &Workflows) -> bool {
    let each = |ids: &Vec<String>| !ids.is_empty() && ids.iter().all(|id| workflow_allowed(&principal.scope, id));
    matches!(principal.scope.workflows, Grant::All) || workflows.as_ref().is_some_and(each)
}

pub fn may_read_experiment(principal: &Principal, workflows: &Workflows, owner: Option<&str>) -> bool {
    holds(principal, Permission::RunsRead)
        && allows(principal, workflows)
        && (principal.scope.runs == RunScope::All || owner == Some(&principal.id))
}

/// Whether trials may be started for this principal. One that sees only the runs it started is a bot, a
/// trigger or another daemon (the `client` preset), never a person.
pub fn may_run_experiment(principal: &Principal, workflows: &Workflows) -> bool {
    holds(principal, Permission::RunsStart) && principal.scope.runs == RunScope::All && allows(principal, workflows)
}

/// One verified caller of an `evals.*` method, for the length of that call.
#[derive(Clone)]
pub struct EvalsCaller {
    pub actor: MutationActor,
    bound: Principal,
    current: CurrentPrincipal,
    person: bool,
}

impl EvalsCaller {
    /// The caller behind an invocation.
    pub fn of(invocation: &MethodContext, current: CurrentPrincipal) -> Result<Self> {
        let bound = principal_of(invocation).ok_or_else(auth_required)?;
        // A person's own client calls over HTTP or the socket. An approved coordinator action and a hook
        // carry `via`, whichever way they come.
        let theirs = matches!(bound.meta.transport, AuditTransport::Http | AuditTransport::Socket);
        Ok(EvalsCaller {
            actor: bound.principal.actor(),
            person: theirs && bound.meta.via.is_none(),
            bound: bound.principal.clone(),
            current,
        })
    }

    /// Whether `test` holds for the principal the call came with and for its credential as it is now: the
    /// first may be narrower than the credential, and the second may have been narrowed since.
    fn is(&self, test: impl Fn(&Principal) -> bool) -> Result<bool> {
        if !test(&self.bound) {
            return Ok(false);
        }
        let latest = (self.current)(&self.actor).ok_or_else(auth_required)?;
        Ok(test(&latest))
    }

    pub fn holds(&self, permission: Permission) -> Result<bool> {
        self.is(|principal| holds(principal, permission))
    }

    pub fn reads(&self, workflows: &Workflows, owner: Option<&str>) -> Result<bool> {
        self.is(|principal| may_read_experiment(principal, workflows, owner))
    }

    /// Every experiment there is, whatever it runs.
    pub fn reads_all(&self) -> Result<bool> {
        self.reads(&None, None)
    }

    /// Refuse anyone but a person, by the route the call came and by what its credential is for.
    pub fn require_person(&self) -> Result<()> {
        if self.person && self.is(|principal| principal.scope.runs == RunScope::All)? {
            return Ok(());
        }
        Err(auth_forbidden())
    }

    pub fn require_permissions(&self, permissions: &[Permission]) -> Result<()> {
        for permission in permissions {
            if !self.holds(*permission)? {
                return Err(auth_forbidden());
            }
        }
        Ok(())
    }

    pub fn require_run(&self, workflows: &Workflows) -> Result<()> {
        self.require_person()?;
        if self.is(|principal| may_run_experiment(principal, workflows))? {
            return Ok(());
        }
        Err(auth_forbidden())
    }
}
