//! Peer collaboration's runtime for one daemon (#373, #375; experimental flag `peer-collaboration`):
//! the one `JournalPeerService` over the store's mailbox journal, the orchestrator's step seam and
//! the sweeper, wired together, with live presence (`live_peer_presence`, #2254) unless a test
//! passes its own. `orrery serve` builds it only with the flag on and a store that keeps a mailbox
//! durably; the daemon's operator methods and the peer tools take `service`.

use std::cell::OnceCell;
use std::rc::{Rc, Weak};

use orrery_base::{Clock, Result, system_clock};
use orrery_core::features::feature_enabled;
use orrery_model::{PEER_COLLABORATION_FLAG, PeerCollaborationConfig};
use orrery_run::orchestrator::Orchestrator;
use orrery_store::{MailboxJournal, require_durable_mailbox};

use crate::lifecycle::{PeerStepSeam, PeerStepSeamOptions};
use crate::presence::{LivePeerPresenceOptions, live_peer_presence};
use crate::service::{JournalPeerService, JournalPeerServiceOptions};
use crate::sweeper::{PeerRecoveryReport, PeerSweeper, PeerSweeperOptions, SweepErrorReport};

/// The orchestrator with the place it keeps its peer seam. orrery-engine's implements it.
pub trait PeerOrchestrator: Orchestrator {
    fn peers(&self) -> Option<Rc<PeerStepSeam>>;
    fn set_peers(&self, peers: Option<Rc<PeerStepSeam>>);
}

pub struct PeerRuntimeOptions {
    pub orchestrator: Rc<dyn PeerOrchestrator>,
    /// The workspace's live `collaboration` configuration.
    pub collaboration: Rc<dyn Fn() -> Option<PeerCollaborationConfig>>,
    /// Refuse a store that cannot keep a mailbox durably; tests pass `true` for the memory store.
    pub allow_memory: bool,
    pub clock: Option<Rc<dyn Clock>>,
    /// The rest of the service's options. The runtime sets `limits`, `guard` and, when it is
    /// `None`, `presence`.
    pub service: Box<dyn FnOnce(&mut JournalPeerServiceOptions)>,
    /// The rest of the seam's options: `servers`, `delivery_mode`, `refusal` and `shim`.
    pub seam: Box<dyn FnOnce(&mut PeerStepSeamOptions)>,
    pub on_error: Option<SweepErrorReport>,
}

impl PeerRuntimeOptions {
    pub fn new(
        orchestrator: Rc<dyn PeerOrchestrator>,
        collaboration: Rc<dyn Fn() -> Option<PeerCollaborationConfig>>,
    ) -> Self {
        PeerRuntimeOptions {
            orchestrator,
            collaboration,
            allow_memory: false,
            clock: None,
            service: Box::new(|_| {}),
            seam: Box::new(|_| {}),
            on_error: None,
        }
    }
}

pub struct PeerRuntime {
    pub service: JournalPeerService,
    pub seam: Rc<PeerStepSeam>,
    pub sweeper: PeerSweeper,
    orchestrator: Rc<dyn PeerOrchestrator>,
}

/// The runtime over the orchestrator's stores, or `None` with the flag off. Fails with
/// `PEER_UNAVAILABLE` on a store without a durable mailbox.
pub fn create_peer_runtime(options: PeerRuntimeOptions) -> Result<Option<PeerRuntime>> {
    if !feature_enabled(PEER_COLLABORATION_FLAG) {
        return Ok(None);
    }
    let PeerRuntimeOptions {
        orchestrator,
        collaboration,
        ..
    } = options;
    let journal: Rc<dyn MailboxJournal> = require_durable_mailbox(orchestrator.stores(), options.allow_memory)?;
    let clock = options.clock.unwrap_or_else(system_clock);

    let held: Rc<OnceCell<Weak<PeerStepSeam>>> = Rc::default();
    let mut service = JournalPeerServiceOptions::new(journal.clone());
    service.clock = clock.clone();
    (options.service)(&mut service);
    service.limits = collaboration().and_then(|config| config.limits);
    let runs = orchestrator.clone();
    service.guard = Some(Rc::new(move |run_id| runs.peer_write_fence(run_id)));
    if service.presence.is_none() {
        // Live presence (#2254) from the run's lease and what this daemon's steps hold; a test may
        // pass its own.
        let (runs, held) = (orchestrator.clone(), held.clone());
        service.presence = Some(live_peer_presence(LivePeerPresenceOptions {
            holder: Rc::new(move |run_id| {
                let runs = runs.clone();
                Box::pin(async move { runs.peer_run_holder(&run_id).await })
            }),
            held: Rc::new(move |participant| held.get()?.upgrade()?.held_presence(participant)),
        }));
    }
    let service = JournalPeerService::new(service);

    let mut seam = PeerStepSeamOptions::new(Rc::new(service.clone()));
    // A turn or session of a step moved its participant's presence: the service tells it, coalesced.
    let tells = service.clone();
    seam.presence_changed = Some(Rc::new(move |scope_id| tells.presence_changed(scope_id)));
    seam.collaboration = Some(collaboration);
    let now = clock.clone();
    seam.now = Some(Rc::new(move || now.now()));
    (options.seam)(&mut seam);
    let seam = Rc::new(PeerStepSeam::new(seam));
    let _ = held.set(Rc::downgrade(&seam));

    let mut sweeper = PeerSweeperOptions::new(service.clone(), journal);
    sweeper.clock = clock;
    let runs = orchestrator.clone();
    sweeper.run_status = Some(Rc::new(move |run_id| {
        let runs = runs.clone();
        Box::pin(async move { runs.peer_run_status(&run_id).await })
    }));
    sweeper.on_error = options.on_error;
    Ok(Some(PeerRuntime {
        service,
        seam,
        sweeper: PeerSweeper::new(sweeper),
        orchestrator,
    }))
}

impl PeerRuntime {
    /// Recover, then sweep on time, and give the orchestrator its seam.
    pub async fn start(&self) -> Result<PeerRecoveryReport> {
        let report = self.sweeper.start().await?;
        self.orchestrator.set_peers(Some(self.seam.clone()));
        Ok(report)
    }

    pub async fn stop(&self) {
        if self
            .orchestrator
            .peers()
            .is_some_and(|peers| Rc::ptr_eq(&peers, &self.seam))
        {
            self.orchestrator.set_peers(None);
        }
        self.sweeper.stop().await;
    }
}
