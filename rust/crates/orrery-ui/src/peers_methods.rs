//! The method table's `peers.*` (#377, #1854 and #1890), from daemon/src/methods.ts. The delegation
//! bridge's remote end (`peers.bridge.*`, #376) is not here: its methods come after these in the table.

use std::rc::Rc;

use orrery_auth::method::{Method, MethodContext, MethodTable};
use orrery_auth::principal::local_principal;
use orrery_base::{LocalBoxFuture, Result};
use orrery_model::ActorVia;
use orrery_protocol::generated::peers::{
    PEERS_ACK_METHOD, PEERS_ACK_PARAMS_SCHEMA, PEERS_INBOX_METHOD, PEERS_INBOX_PARAMS_SCHEMA, PEERS_JOIN_METHOD,
    PEERS_JOIN_PARAMS_SCHEMA, PEERS_MESSAGES_CANCEL_METHOD, PEERS_MESSAGES_CANCEL_PARAMS_SCHEMA,
    PEERS_MESSAGES_GET_METHOD, PEERS_MESSAGES_GET_PARAMS_SCHEMA, PEERS_MESSAGES_LIST_METHOD,
    PEERS_MESSAGES_LIST_PARAMS_SCHEMA, PEERS_PARTICIPANTS_LIST_METHOD, PEERS_PARTICIPANTS_LIST_PARAMS_SCHEMA,
    PEERS_SEND_METHOD, PEERS_SEND_PARAMS_SCHEMA, PEERS_STEER_METHOD, PEERS_STEER_PARAMS_SCHEMA,
};
use orrery_protocol::{PeersSteerParams, PeersSteerResult};

use crate::peers_model::PeersModel;
use crate::peers_principal::{PrincipalPeersCaller, PrincipalPeersModel};

/// An operator's guidance into a step's running turn (`peers.steer`, #1854), as the principal named.
pub type PeerSteer = Rc<dyn Fn(PeersSteerParams, String) -> LocalBoxFuture<'static, Result<PeersSteerResult>>>;

/// What the `peers.*` methods answer from.
#[derive(Clone)]
pub struct PeersMethodSources {
    pub peers: PeersModel,
    /// The daemon takes control calls. Without it only the reads are in the table.
    pub control: bool,
    pub steer: Option<PeerSteer>,
    /// A coordinator thread as a principal participant (#1890).
    pub principals: Option<PrincipalPeersModel>,
}

/// Loopback compatibility speaks for the local principal, as every other control method does with no
/// authenticated actor.
fn principal_of(call: &MethodContext) -> String {
    (call.mutation_actor.as_ref()).map_or_else(|| local_principal().id, |actor| actor.principal_id.clone())
}

fn principal_caller(call: &MethodContext) -> PrincipalPeersCaller {
    let actor = call.mutation_actor.as_ref();
    PrincipalPeersCaller {
        principal_id: actor.map(|actor| actor.principal_id.clone()),
        // A hook's `via` (2.135) is never a coordinator thread's: it names no participant.
        via: actor.and_then(|actor| match &actor.via {
            Some(ActorVia::CoordinatorVia(via)) => Some(via.clone()),
            Some(ActorVia::HookVia(_)) | None => None,
        }),
        thread: call.coordinator_thread.clone(),
    }
}

pub fn peers_methods(sources: PeersMethodSources) -> MethodTable {
    let mut table = MethodTable::new();
    /// `call` on the model, which needs nothing of who calls.
    macro_rules! read {
        ($params:expr, $call:ident) => {{
            let peers = sources.peers.clone();
            Method::new(&$params, move |params, _call| {
                let peers = peers.clone();
                async move { peers.$call(params).await }
            })
        }};
    }
    table.insert(
        PEERS_PARTICIPANTS_LIST_METHOD.to_owned(),
        read!(PEERS_PARTICIPANTS_LIST_PARAMS_SCHEMA, participants),
    );
    table.insert(
        PEERS_MESSAGES_LIST_METHOD.to_owned(),
        read!(PEERS_MESSAGES_LIST_PARAMS_SCHEMA, messages),
    );
    table.insert(
        PEERS_MESSAGES_GET_METHOD.to_owned(),
        read!(PEERS_MESSAGES_GET_PARAMS_SCHEMA, message),
    );
    if !sources.control {
        return table;
    }
    // 2.101: an operator's cancel, audited as a mutation, and a write, so a `--read-only` daemon
    // has no such method.
    let peers = sources.peers.clone();
    table.insert(
        PEERS_MESSAGES_CANCEL_METHOD.to_owned(),
        Method::new(&PEERS_MESSAGES_CANCEL_PARAMS_SCHEMA, move |params, call| {
            let peers = peers.clone();
            async move { peers.cancel(params, principal_of(&call)).await }
        }),
    );
    // 2.103: an operator's guidance into a step's running turn, audited as a mutation here and
    // by the engine's live delivery audit as the attempt it was (#1854).
    if let Some(steer) = sources.steer {
        table.insert(
            PEERS_STEER_METHOD.to_owned(),
            Method::new(&PEERS_STEER_PARAMS_SCHEMA, move |params, call| {
                steer(params, principal_of(&call))
            }),
        );
    }
    // 2.104: a coordinator thread as a principal participant (#1890). The caller is the guard's,
    // the thread the daemon's own coordinator path named (an approved action's `via`, or the read
    // it makes for a thread); nothing in the params says who participates.
    if let Some(principals) = sources.principals {
        macro_rules! participate {
            ($params:expr, $call:ident) => {{
                let principals = principals.clone();
                Method::new(&$params, move |params, call| {
                    let principals = principals.clone();
                    async move { principals.$call(params, &principal_caller(&call)).await }
                })
            }};
        }
        table.insert(
            PEERS_JOIN_METHOD.to_owned(),
            participate!(PEERS_JOIN_PARAMS_SCHEMA, join),
        );
        table.insert(
            PEERS_SEND_METHOD.to_owned(),
            participate!(PEERS_SEND_PARAMS_SCHEMA, send),
        );
        table.insert(
            PEERS_INBOX_METHOD.to_owned(),
            participate!(PEERS_INBOX_PARAMS_SCHEMA, inbox),
        );
        table.insert(PEERS_ACK_METHOD.to_owned(), participate!(PEERS_ACK_PARAMS_SCHEMA, ack));
    }
    table
}
