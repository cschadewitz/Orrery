//! The corrections that people give a run instead of an answer: the runtime that its steps declare and
//! take them through, and the services that `inputs.revise` and the methods beside it ask.

use std::rc::Rc;

use orrery_admission::revision::input::{RevisionInputServices, RevisionServiceOptions};
use orrery_admission::revision::runtime::{RevisionRuntime, RevisionRuntimeOptions};
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_control::execution_runtime::DaemonExecutionRuntime;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_server::revisions::RevisionSources;

use crate::bootstrap::App;

/// Lets the engine's steps take corrections, delivered for as long as `live` says that the person may
/// act on the run. Before any run is driven.
pub fn revision_sources(app: &App, live: &Rc<DaemonExecutionRuntime>) -> Result<RevisionSources> {
    let runtime = RevisionRuntime::new(RevisionRuntimeOptions {
        stores: app.orchestrator.stores().clone(),
        authorize_execution: live.clone(),
        clock: None,
        stale: None,
    })?;
    app.orchestrator.revision_runtime.set(Some(Rc::new(runtime.clone())));
    let options = RevisionServiceOptions {
        journal: runtime.journal(),
        read_journal: Some(runtime.read_journal()),
        assert_retry_fence: Some(runtime.assert_retry_fence()),
        stale: Rc::new(|| OrreryError::new(ErrorCode::RevisionStale, "Revision destination is no longer available")),
        now: None,
    };
    let services = RevisionInputServices::new(options, runtime.fence_retries(app.retries.clone()));
    services.register(&app.retries)?;
    Ok(RevisionSources {
        services: Rc::new(services),
        read_boundaries: Rc::new(move |run_id| {
            let runtime = runtime.clone();
            Box::pin(async move { runtime.read_boundaries(&run_id).await })
        }),
    })
}
