//! The operator commands (`operator.admitRun` and the rest) and its live sessions, over the models of
//! the daemon's other methods.

use std::rc::Rc;

use orrery_auth::{MethodContext, MethodTable};
use orrery_base::Result;
use orrery_control::operator_mutations::{
    CommandAuthority, OfCaller, OperatorMutationSources, operator_mutation_methods,
};
use orrery_control::operator_sessions::{OperatorSessionSources, operator_session_methods};
use orrery_protocol::OperatorTarget;

use super::MethodSources;

/// None without the daemon's identity and its operator reads, which answer what a command changed.
pub fn mutations(sources: &MethodSources) -> MethodTable {
    operator_mutation_methods(mutation_sources(sources))
}

/// `operator.liveSession` and `operator.controlSession`. They need what the commands need, and a daemon
/// that controls runs.
pub fn sessions(sources: &MethodSources) -> MethodTable {
    operator_session_methods(session_sources(sources))
}

fn session_sources(sources: &MethodSources) -> Option<OperatorSessionSources> {
    sources.operator_reads.as_ref()?;
    Some(OperatorSessionSources {
        composition: sources.operator_mutations.clone()?,
        identity: target(sources)?,
        control: sources.control.clone()?,
    })
}

/// The deployment that every operator call names.
fn target(sources: &MethodSources) -> Option<OperatorTarget> {
    let identity = sources.identity.as_ref()?;
    Some(OperatorTarget {
        workspace_id: identity.workspace_id.clone(),
        instance_id: identity.instance_id.clone(),
    })
}

/// Makes what a model needs of the caller of one invocation, as `make` does.
fn of_caller<T: 'static>(make: impl Fn(&MethodContext) -> Result<T> + 'static) -> OfCaller<T> {
    Rc::new(move |call| {
        let made = make(&call);
        Box::pin(async move { made })
    })
}

fn mutation_sources(sources: &MethodSources) -> Option<OperatorMutationSources> {
    let composition = sources.operator_mutations.clone()?;
    let identity = target(sources)?;
    sources.operator_reads.as_ref()?;
    let callers = sources.submitting();
    let requests = sources.request_submissions.clone().zip(callers.clone());
    let admissions = sources.admission_retries.clone().zip(callers.clone());
    let commands = sources.operator_commands.clone().zip(callers.clone());
    let continuations = sources.continuation_admissions.clone().zip(callers);
    Some(OperatorMutationSources {
        composition,
        identity,
        control: sources.control.is_some(),
        reads: sources.reads.is_some(),
        requests: requests.map(|(model, callers)| (model, of_caller(move |call| callers.submission(call)))),
        admissions: admissions.map(|(model, callers)| (model, of_caller(move |call| callers.admission(call)))),
        commands: commands.map(|(model, callers)| {
            let authority: CommandAuthority = Rc::new(move |call, permission| {
                let authority = callers.command(&call, permission);
                Box::pin(async move { authority })
            });
            (model, authority)
        }),
        continuations: continuations.map(|(model, callers)| (model, of_caller(move |call| callers.continuation(call)))),
        revisions: sources
            .revisions()
            .map(|revisions| of_caller(move |call| revisions.inputs(call))),
        maintenance: sources.maintenance.clone(),
    })
}
