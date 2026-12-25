//! The coordinator's methods (#1880), and the app relay's (#1903).

use std::rc::Rc;

use orrery_auth::{MethodTable, principal_of};
use orrery_base::{ErrorCode, OrreryError};
use orrery_coordinator::coordinator_model::CoordinatorModel;
use orrery_coordinator::relay_credential::{RelayCredentialIssuer, RelayCredentialSource, relay_credential};
use orrery_protocol::generated::coordinator::{
    COORDINATOR_ACTIONS_DECIDE_PARAMS_SCHEMA, COORDINATOR_ACTIONS_LIST_PARAMS_SCHEMA,
    COORDINATOR_CANCEL_TURN_PARAMS_SCHEMA, COORDINATOR_MANDATES_LIST_PARAMS_SCHEMA,
    COORDINATOR_MANDATES_REVOKE_PARAMS_SCHEMA, COORDINATOR_SEND_PARAMS_SCHEMA, COORDINATOR_STOP_PARAMS_SCHEMA,
    COORDINATOR_THREADS_CLOSE_PARAMS_SCHEMA, COORDINATOR_THREADS_GET_PARAMS_SCHEMA,
    COORDINATOR_THREADS_LIST_PARAMS_SCHEMA, COORDINATOR_THREADS_OPEN_PARAMS_SCHEMA,
    COORDINATOR_TOOLS_CALL_PARAMS_SCHEMA, COORDINATOR_TOOLS_LIST_PARAMS_SCHEMA,
    COORDINATOR_WATCHES_CANCEL_PARAMS_SCHEMA,
};
use orrery_protocol::generated::coordinator_relay::{
    COORDINATOR_RELAY_CREDENTIAL_PARAMS_SCHEMA, COORDINATOR_RELAY_OFFER_PARAMS_SCHEMA,
    COORDINATOR_RELAY_RESULT_PARAMS_SCHEMA,
};
use orrery_protocol::generated::linked_daemons::COORDINATOR_DAEMONS_LIST_PARAMS_SCHEMA;
use orrery_protocol::{COORDINATOR_RELAY_OFFER_METHOD, COORDINATOR_RELAY_RESULT_METHOD, CoordinatorStopParams};

use super::{row, socket_only};

/// The app relay (#1903, 2.90) is the connection's, like a subscription: the socket answers both
/// methods, and they are in the table so `hello.methods` lists them and `/rpc` says why not.
pub fn add_relay(table: &mut MethodTable) {
    let offer = socket_only(COORDINATOR_RELAY_OFFER_METHOD, &COORDINATOR_RELAY_OFFER_PARAMS_SCHEMA);
    let result = socket_only(COORDINATOR_RELAY_RESULT_METHOD, &COORDINATOR_RELAY_RESULT_PARAMS_SCHEMA);
    table.insert(COORDINATOR_RELAY_OFFER_METHOD.to_owned(), offer);
    table.insert(COORDINATOR_RELAY_RESULT_METHOD.to_owned(), result);
}

/// The relay's credential (#1903): issued with the caller's own credential, which the guard bound.
pub fn add_relay_credential(table: &mut MethodTable, source: &RelayCredentialSource) {
    let schema = &COORDINATOR_RELAY_CREDENTIAL_PARAMS_SCHEMA;
    row!(table, with schema, source, "coordinator.relay.credential", |source, params, ctx| {
        let principal = principal_of(&ctx).map(|bound| &bound.principal);
        let issuer = RelayCredentialIssuer {
            principal_id: principal.map(|principal| principal.id.clone()).unwrap_or_default(),
            credential_id: principal.and_then(|principal| principal.credential_id.clone()),
        };
        relay_credential(&source, &params, &issuer).await
    });
}

/// `writes` is whether this daemon drives runs: a read-only one has the reads alone.
pub fn add(table: &mut MethodTable, coordinator: &Rc<dyn CoordinatorModel>, writes: bool) {
    /// One method whose model takes the params and the caller.
    macro_rules! answer {
        ($name:literal, $schema:ident, $method:ident) => {
            row!(
                table,
                with & $schema,
                coordinator,
                $name,
                |coordinator, params, ctx| { coordinator.$method(params, ctx.mutation_actor.as_ref()).await }
            )
        };
    }
    answer!("coordinator.threads.list", COORDINATOR_THREADS_LIST_PARAMS_SCHEMA, list);
    answer!("coordinator.threads.get", COORDINATOR_THREADS_GET_PARAMS_SCHEMA, get);
    answer!(
        "coordinator.tools.list",
        COORDINATOR_TOOLS_LIST_PARAMS_SCHEMA,
        tools_list
    );
    answer!(
        "coordinator.actions.list",
        COORDINATOR_ACTIONS_LIST_PARAMS_SCHEMA,
        actions_list
    );
    // Linked daemons (#1898, 2.89): a read, answered only by the service.
    if coordinator.daemons().is_some() {
        let schema = &COORDINATOR_DAEMONS_LIST_PARAMS_SCHEMA;
        row!(table, with schema, coordinator, "coordinator.daemons.list", |coordinator, params, ctx| {
            let daemons = coordinator
                .daemons()
                .ok_or_else(|| OrreryError::new(ErrorCode::NotSupported, "this coordinator reaches no other daemon"))?;
            daemons.daemons_list(params, ctx.mutation_actor.as_ref()).await
        });
    }
    answer!(
        "coordinator.mandates.list",
        COORDINATOR_MANDATES_LIST_PARAMS_SCHEMA,
        mandates_list
    );
    if !writes {
        return;
    }
    answer!("coordinator.threads.open", COORDINATOR_THREADS_OPEN_PARAMS_SCHEMA, open);
    answer!(
        "coordinator.threads.close",
        COORDINATOR_THREADS_CLOSE_PARAMS_SCHEMA,
        close
    );
    answer!("coordinator.send", COORDINATOR_SEND_PARAMS_SCHEMA, send);
    answer!(
        "coordinator.cancelTurn",
        COORDINATOR_CANCEL_TURN_PARAMS_SCHEMA,
        cancel_turn
    );
    let schema = &COORDINATOR_STOP_PARAMS_SCHEMA;
    row!(table, with schema, coordinator, "coordinator.stop", |coordinator, CoordinatorStopParams {}, ctx| {
        coordinator.stop(ctx.mutation_actor.as_ref()).await
    });
    answer!(
        "coordinator.tools.call",
        COORDINATOR_TOOLS_CALL_PARAMS_SCHEMA,
        tools_call
    );
    answer!(
        "coordinator.actions.decide",
        COORDINATOR_ACTIONS_DECIDE_PARAMS_SCHEMA,
        actions_decide
    );
    answer!(
        "coordinator.mandates.revoke",
        COORDINATOR_MANDATES_REVOKE_PARAMS_SCHEMA,
        mandates_revoke
    );
    // Watches (#1895, 2.91): the owner's cancel from the thread view.
    answer!(
        "coordinator.watches.cancel",
        COORDINATOR_WATCHES_CANCEL_PARAMS_SCHEMA,
        watches_cancel
    );
}
