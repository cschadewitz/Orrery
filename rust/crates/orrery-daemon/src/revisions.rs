//! Corrections of pending input: a person sends work back from a gate, and the step they name gets the
//! text. From packages/cli/src/commands/index.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::revision::delivery::RevisionDeliveryAuthority;
use orrery_admission::revision::input::{RevisionInputServices, RevisionServiceOptions};
use orrery_admission::revision::runtime::{RevisionRuntime, RevisionRuntimeOptions};
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_control::execution_runtime::DaemonExecutionRuntime;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_server::RevisionSources;

use crate::bootstrap::App;

struct Execution(Rc<DaemonExecutionRuntime>);

#[async_trait(?Send)]
impl RevisionDeliveryAuthority for Execution {
    async fn authorize(&self, run_id: &str) -> Result<()> {
        self.0.authorize_execution(run_id).await
    }
}

/// Give the engine the protected journal of corrections, and the server what it offers them through.
/// Called before anything drives a run: a step that starts without the journal is offered no correction.
pub fn revision_sources(app: &App, live: &Rc<DaemonExecutionRuntime>) -> Result<RevisionSources> {
    let runtime = RevisionRuntime::new(RevisionRuntimeOptions {
        stores: app.orchestrator.stores().clone(),
        authorize_execution: Rc::new(Execution(live.clone())),
        clock: None,
        stale: None,
    })?;
    app.orchestrator.revision_runtime.set(Some(Rc::new(runtime.clone())));
    let services = RevisionInputServices::new(
        RevisionServiceOptions {
            journal: runtime.journal(),
            read_journal: Some(runtime.read_journal()),
            assert_retry_fence: Some(runtime.assert_retry_fence()),
            stale: Rc::new(|| {
                OrreryError::new(ErrorCode::RevisionStale, "Revision destination is no longer available")
            }),
            now: None,
        },
        runtime.fence_retries(app.retries.clone()),
    );
    services.register(&app.retries)?;
    Ok(RevisionSources {
        services: Rc::new(services),
        read_boundaries: Rc::new(move |run_id| {
            let runtime = runtime.clone();
            Box::pin(async move { runtime.read_boundaries(&run_id).await })
        }),
    })
}
