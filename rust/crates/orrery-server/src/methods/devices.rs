//! `devices.*` (#472): device pairing, inventory and revocation, with the experimental `mobile-companion`
//! flag on. The desktop's methods act under `devices.manage`, and a phone's two under its pairing
//! credential; both are asked of the credential store again at each check of a call.

use std::rc::Rc;

use orrery_auth::{Method, MethodTable};
use orrery_dashboard::devices_model::DevicesModel;
use orrery_protocol::generated::devices::*;

use crate::callers::Callers;

/// The model the methods answer from, and who calls them.
#[derive(Clone)]
pub struct Devices {
    pub model: Rc<DevicesModel>,
    pub callers: Rc<Callers>,
}

pub(super) fn add(table: &mut MethodTable, devices: &Devices) {
    /// Adds the method `$name`: the model's `$answer`, for the caller that `$caller` finds.
    macro_rules! device_row {
        ($name:ident, $schema:ident, $answer:ident, $caller:ident) => {{
            let devices = devices.clone();
            let method = Method::new(&$schema, move |params, ctx| {
                let devices = devices.clone();
                async move { devices.model.$answer(&params, &devices.callers.$caller(&ctx)?).await }
            });
            table.insert($name.to_owned(), method);
        }};
    }
    device_row!(
        DEVICES_PAIR_BEGIN_METHOD,
        DEVICES_PAIR_BEGIN_PARAMS_SCHEMA,
        pair_begin,
        device_admin
    );
    device_row!(
        DEVICES_PAIR_CLAIM_METHOD,
        DEVICES_PAIR_CLAIM_PARAMS_SCHEMA,
        pair_claim,
        device_pairing
    );
    device_row!(
        DEVICES_PAIR_CONFIRM_METHOD,
        DEVICES_PAIR_CONFIRM_PARAMS_SCHEMA,
        pair_confirm,
        device_admin
    );
    device_row!(
        DEVICES_PAIR_STATUS_METHOD,
        DEVICES_PAIR_STATUS_PARAMS_SCHEMA,
        pair_status,
        device_pairing
    );
    let listing = devices.clone();
    let list = Method::new(&DEVICES_LIST_PARAMS_SCHEMA, move |_: DevicesListParams, ctx| {
        let devices = listing.clone();
        async move { devices.model.list(&devices.callers.device_admin(&ctx)?).await }
    });
    table.insert(DEVICES_LIST_METHOD.to_owned(), list);
    device_row!(
        DEVICES_RENAME_METHOD,
        DEVICES_RENAME_PARAMS_SCHEMA,
        rename,
        device_admin
    );
    device_row!(
        DEVICES_REVOKE_METHOD,
        DEVICES_REVOKE_PARAMS_SCHEMA,
        revoke,
        device_admin
    );
    device_row!(
        DEVICES_SET_POLICY_METHOD,
        DEVICES_SET_POLICY_PARAMS_SCHEMA,
        set_policy,
        device_admin
    );
    device_row!(
        DEVICES_SET_MODE_METHOD,
        DEVICES_SET_MODE_PARAMS_SCHEMA,
        set_mode,
        device_admin
    );
}
