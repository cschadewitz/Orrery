//! `peers.bridge.*` (2.102): the delegation bridge's remote end (#376). A parent daemon's bridge mirrors a
//! delegated run's participants on its side and its own here; every call is a control of the delegated run,
//! and the model lets the caller act only as one of the mirrors it registered itself.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::principal::local_principal;
use orrery_auth::{MethodContext, MethodTable, SubscriptionSource};
use orrery_base::Result;
use orrery_core::features::feature_enabled;
use orrery_core::peers::PeerService;
use orrery_delegation::peer_bridge_remote::{BridgedRuns, PeerBridgeModel};
use orrery_model::{OrreryEventPayload, PEER_COLLABORATION_FLAG, RunCollaboration, RunCreated};
use orrery_protocol::generated::peers::{
    PEERS_BRIDGE_CLAIM_PARAMS_SCHEMA, PEERS_BRIDGE_CLOSE_MIRROR_PARAMS_SCHEMA, PEERS_BRIDGE_CONFIRM_PARAMS_SCHEMA,
    PEERS_BRIDGE_COUNTERPARTS_PARAMS_SCHEMA, PEERS_BRIDGE_MIRROR_PARAMS_SCHEMA,
    PEERS_BRIDGE_PARTICIPANTS_PARAMS_SCHEMA, PEERS_BRIDGE_RELEASE_PARAMS_SCHEMA, PEERS_BRIDGE_SEND_PARAMS_SCHEMA,
};

use super::row;

/// How far up a run's tree its root is looked for: a corrupt log must not loop.
const MAX_DEPTH: usize = 64;

/// The bridge's remote end over the daemon's peer service and the runs of the engine's log, if it has one, in
/// the workspace `workspace_id`; `None` with the feature off.
pub fn peer_bridge(
    service: Rc<dyn PeerService>,
    workspace_id: &str,
    runs: Option<Rc<dyn SubscriptionSource>>,
) -> Option<Rc<PeerBridgeModel>> {
    feature_enabled(PEER_COLLABORATION_FLAG).then(|| {
        Rc::new(PeerBridgeModel {
            service,
            workspace_id: workspace_id.to_owned(),
            runs: Rc::new(LoggedRuns(runs)),
        })
    })
}

/// Whom the bridge acts for. Loopback compatibility speaks for the local principal, as every other control
/// method does with no authenticated actor.
fn caller(ctx: &MethodContext) -> String {
    match &ctx.mutation_actor {
        Some(actor) => actor.principal_id.clone(),
        None => local_principal().id,
    }
}

pub fn add(table: &mut MethodTable, model: &Rc<PeerBridgeModel>) {
    macro_rules! bridge {
        ($schema:ident, $name:literal, $method:ident) => {
            row!(table, with & $schema, model, $name, |bridge, params, ctx| {
                bridge.$method(params, &caller(&ctx)).await
            });
        };
    }
    bridge!(
        PEERS_BRIDGE_PARTICIPANTS_PARAMS_SCHEMA,
        "peers.bridge.participants",
        participants
    );
    bridge!(PEERS_BRIDGE_MIRROR_PARAMS_SCHEMA, "peers.bridge.mirror", mirror);
    bridge!(
        PEERS_BRIDGE_CLOSE_MIRROR_PARAMS_SCHEMA,
        "peers.bridge.closeMirror",
        close_mirror
    );
    bridge!(PEERS_BRIDGE_CLAIM_PARAMS_SCHEMA, "peers.bridge.claim", claim);
    bridge!(PEERS_BRIDGE_CONFIRM_PARAMS_SCHEMA, "peers.bridge.confirm", confirm);
    bridge!(PEERS_BRIDGE_RELEASE_PARAMS_SCHEMA, "peers.bridge.release", release);
    bridge!(PEERS_BRIDGE_SEND_PARAMS_SCHEMA, "peers.bridge.send", send);
    bridge!(
        PEERS_BRIDGE_COUNTERPARTS_PARAMS_SCHEMA,
        "peers.bridge.counterparts",
        counterparts
    );
}

/// This daemon's runs, as their logs say they were created. A daemon without the engine's log knows none.
pub struct LoggedRuns(pub Option<Rc<dyn SubscriptionSource>>);

impl LoggedRuns {
    pub(crate) async fn created(&self, run_id: &str) -> Result<Option<RunCreated>> {
        let Some(log) = &self.0 else { return Ok(None) };
        let first = log.events_range(run_id, None, Some(1)).await?.into_iter().next();
        Ok(first.and_then(|event| match event.payload {
            OrreryEventPayload::RunCreated(created) => Some(created),
            _ => None,
        }))
    }
}

#[async_trait(?Send)]
impl BridgedRuns for LoggedRuns {
    async fn root_of(&self, run_id: &str) -> Result<Option<String>> {
        let mut current = run_id.to_owned();
        for depth in 0..MAX_DEPTH {
            let Some(created) = self.created(&current).await? else {
                return Ok((depth > 0).then_some(current));
            };
            match created.parent_run_id.filter(|parent| !parent.is_empty()) {
                Some(parent) => current = parent,
                None => return Ok(Some(current)),
            }
        }
        Ok(None)
    }

    async fn collaboration_of(&self, root_run_id: &str) -> Result<Option<RunCollaboration>> {
        let created = self.created(root_run_id).await?;
        Ok(created.and_then(|created| created.collaboration))
    }
}
