//! Peer collaboration in the daemon (#373, #377, #1854, #1890; experimental flag `peer-collaboration`):
//! the operator reads and cancel, `peers.steer`, a coordinator thread as a principal participant, and
//! the delegation bridge's remote end, all over the daemon's one peer service.

use std::rc::Rc;

use orrery_auth::principal::peer_participation_enabled;
use orrery_base::Result;
use orrery_core::features::feature_enabled;
use orrery_core::peers::PeerService;
use orrery_delegation::peer_bridge_remote::PeerBridgeModel;
use orrery_model::PEER_COLLABORATION_FLAG;
use orrery_model::coordinator::CoordinatorThreadStatus;
use orrery_store::CoordinatorJournal;
use orrery_ui::peers_methods::PeerSteer;
use orrery_ui::peers_model::{PeerRunFacts, PeerRunLookup, PeersModel, PeersModelOptions, peers_model};
use orrery_ui::peers_principal::{PrincipalPeersModel, PrincipalPeersOptions, principal_peers_model};

use crate::methods::{LoggedRuns, MethodSources};

/// The peer service and what goes with it. Mounted only while the flag is on.
pub struct PeersSource {
    pub service: Rc<dyn PeerService>,
    /// Told when a change cannot be pushed because its scope's root run could not be found.
    pub warn: Option<Rc<dyn Fn(&str)>>,
    /// `peers.steer` (#1854). Absent, the method is not served.
    pub steer: Option<PeerSteer>,
    /// A coordinator thread as a principal participant (#1890): mounted only with both flags on and a
    /// coordinator service.
    pub principals: Option<PeerPrincipalSource>,
}

/// What a principal participant needs of the configuration.
#[derive(Clone, Default)]
pub struct PeerPrincipalSource {
    /// A group's participant bound (`collaboration.groups.<name>.maxParticipants`), when it has one.
    pub group_bound: Option<Rc<dyn Fn(&str) -> Option<i64>>>,
}

/// Put `source` into the method table's sources. `threads` is the coordinator service's journal, when
/// this daemon runs one.
pub(super) fn mount(
    source: Option<PeersSource>,
    sources: &mut MethodSources,
    threads: Option<Rc<dyn CoordinatorJournal>>,
) {
    let Some(source) = source.filter(|_| feature_enabled(PEER_COLLABORATION_FLAG)) else {
        return;
    };
    let runs = sources.source.clone().map(|feed| Rc::new(LoggedRuns(feed)));
    let peers = peers_model(PeersModelOptions {
        warn: source.warn,
        ..PeersModelOptions::new(source.service.clone(), run_lookup(runs.clone()))
    });
    sources.principal_peers = (source.principals.zip(threads))
        .filter(|_| peer_participation_enabled())
        .map(|(principals, threads)| participants(&source.service, &peers, principals, threads));
    sources.peers = Some(peers);
    sources.peer_steer = source.steer;
    if let (Some(identity), Some(runs)) = (&sources.identity, runs) {
        sources.peer_bridge = Some(Rc::new(PeerBridgeModel {
            service: source.service,
            workspace_id: identity.workspace_id.clone(),
            runs,
        }));
    }
}

/// A run's parent, as its log says. A daemon with no run log knows no run.
fn run_lookup(runs: Option<Rc<LoggedRuns>>) -> PeerRunLookup {
    Rc::new(move |run_id| {
        let runs = runs.clone();
        Box::pin(async move {
            let Some(runs) = runs else { return Ok(None) };
            let created = runs.created(&run_id).await?;
            Ok(created.map(|created| PeerRunFacts {
                parent_run_id: created.parent_run_id,
            }))
        })
    })
}

/// 2.104 (#1890): the thread as a principal participant, over the one peer service.
fn participants(
    service: &Rc<dyn PeerService>,
    peers: &PeersModel,
    principals: PeerPrincipalSource,
    threads: Rc<dyn CoordinatorJournal>,
) -> PrincipalPeersModel {
    let peers = peers.clone();
    principal_peers_model(PrincipalPeersOptions {
        service: service.clone(),
        scope_of: Rc::new(move |run_id| {
            let peers = peers.clone();
            Box::pin(async move { peers.scope_of(&run_id).await })
        }),
        thread_owner: Rc::new(move |thread_id| {
            let threads = threads.clone();
            Box::pin(async move { open_thread_owner(&*threads, &thread_id).await })
        }),
        group_bound: principals.group_bound,
    })
}

async fn open_thread_owner(threads: &dyn CoordinatorJournal, thread_id: &str) -> Result<Option<String>> {
    let thread = threads.state(thread_id).await?.thread;
    let open = thread.filter(|thread| {
        thread.status == CoordinatorThreadStatus::Open && thread.purged_at.as_deref().is_none_or(str::is_empty)
    });
    Ok(open.map(|thread| thread.owner))
}
