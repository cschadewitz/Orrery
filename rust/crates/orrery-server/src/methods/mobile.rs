//! `mobile.*` (#472, #475, #476): what a paired phone reads and does, with the experimental
//! `mobile-companion` flag on.
//!
//! The parameters are read by the facade, after it has established who is asking, and a refusal of them
//! is its fixed error: nothing of a caller's input is echoed back.

use std::rc::Rc;

use orrery_auth::{Method, MethodContext, MethodTable, principal_of};
use orrery_base::{Json, Result};
use orrery_dashboard::mobile_commands::MobileCommands;
use orrery_dashboard::mobile_facade::{MobileDeviceAuthority, MobileFacade, MobileReadAuthority, mobile_error};
use orrery_dashboard::mobile_files::MobileFileMethods;
use orrery_dashboard::push::MobilePushRegistration;
use orrery_js::json::to_value;
use orrery_protocol::generated::mobile::*;
use orrery_protocol::generated::mobile_files::{MOBILE_FILE_PIECE_METHOD, MOBILE_FILE_STAT_METHOD};
use orrery_protocol::generated::mobile_push::{MOBILE_PUSH_REGISTER_METHOD, MOBILE_PUSH_UNREGISTER_METHOD};
use orrery_protocol::mobile::MobileErrorCode;

use super::operator_reads::ANY_PARAMS;

/// What the phone's methods answer from.
#[derive(Clone)]
pub struct Mobile {
    pub facade: Rc<MobileFacade>,
    /// The command surface (protocol 2.124): there only where it is served, so on a daemon without the
    /// shared keyed services its methods do not exist.
    pub commands: Option<Rc<MobileCommands>>,
    /// A run's files (#2548, protocol 2.198): only while the `remote-files` flag is on too.
    pub files: Option<Rc<MobileFileMethods>>,
    /// Which device a call is from, read again from the two files that say so each time it is asked.
    pub authority: MobileDeviceAuthority,
    /// `mobile.pushRegister` and `mobile.pushUnregister`: only where addresses are kept.
    pub push: Option<Rc<MobilePushRegistration>>,
}

/// Adds the method `$name`, which gives `$answer` as JSON.
macro_rules! mobile_row {
    ($table:ident, $authority:expr, $model:expr, $name:expr,
     |$own:ident, $params:ident, $device:ident| $answer:expr) => {{
        let (model, devices) = ($model.clone(), $authority.clone());
        let method = Method::json(&ANY_PARAMS, move |$params: Json, ctx: MethodContext| {
            let ($own, $device) = (model.clone(), caller(&devices, &ctx));
            async move { $answer }
        });
        $table.insert($name.to_owned(), method);
    }};
}

fn caller(devices: &MobileDeviceAuthority, ctx: &MethodContext) -> Rc<dyn MobileReadAuthority> {
    devices.bound(principal_of(ctx).map(|bound| bound.principal.clone()))
}

pub(super) fn add(table: &mut MethodTable, mobile: &Mobile) {
    let Mobile {
        facade,
        commands,
        files,
        authority,
        push,
    } = mobile;
    mobile_row!(
        table,
        authority,
        facade,
        MOBILE_SESSION_METHOD,
        |facade, params, device| facade.session(&params, &*device).await
    );
    mobile_row!(
        table,
        authority,
        facade,
        MOBILE_RUNS_METHOD,
        |facade, params, device| facade.runs(&params, &*device).await
    );
    mobile_row!(table, authority, facade, MOBILE_RUN_METHOD, |facade, params, device| {
        facade.one_run(&params, &*device).await
    });
    mobile_row!(
        table,
        authority,
        facade,
        MOBILE_ATTENTION_METHOD,
        |facade, params, device| facade.attention(&params, &*device).await
    );
    mobile_row!(
        table,
        authority,
        facade,
        MOBILE_ARTIFACT_METHOD,
        |facade, params, device| facade.artifact(&params, &*device).await
    );
    mobile_row!(
        table,
        authority,
        facade,
        MOBILE_RENEW_METHOD,
        |facade, params, device| facade.renew(&params, &device).await
    );
    if let Some(commands) = commands {
        mobile_row!(
            table,
            authority,
            commands,
            MOBILE_CATALOG_METHOD,
            |commands, params, device| json_of(commands.catalog(&params, &device).await)
        );
        mobile_row!(
            table,
            authority,
            commands,
            MOBILE_COMMAND_PREPARE_METHOD,
            |commands, params, device| json_of(commands.prepare(&params, &device).await)
        );
        mobile_row!(
            table,
            authority,
            commands,
            MOBILE_COMMAND_SUBMIT_METHOD,
            |commands, params, device| json_of(commands.submit(&params, &device).await)
        );
        mobile_row!(
            table,
            authority,
            commands,
            MOBILE_COMMAND_GET_METHOD,
            |commands, params, device| json_of(commands.get(&params, &device).await)
        );
    }
    if let Some(files) = files {
        mobile_row!(
            table,
            authority,
            files,
            MOBILE_FILE_STAT_METHOD,
            |files, params, device| files.stat(&params, &*device).await
        );
        mobile_row!(
            table,
            authority,
            files,
            MOBILE_FILE_PIECE_METHOD,
            |files, params, device| files.piece(&params, &*device).await
        );
    }
    // The feed's lifetime is a connection's, so the socket answers `mobile.watch` (socket.rs). Anywhere
    // else there is nowhere to push to, and the call is refused with a fixed error.
    mobile_row!(
        table,
        authority,
        (),
        MOBILE_WATCH_METHOD,
        |_nothing, _params, device| {
            device.current()?;
            Err(mobile_error(MobileErrorCode::ProtocolMessage))
        }
    );
    if let Some(push) = push {
        mobile_row!(
            table,
            authority,
            push,
            MOBILE_PUSH_REGISTER_METHOD,
            |push, params, device| json_of(push.register(&params, &*device).await)
        );
        mobile_row!(
            table,
            authority,
            push,
            MOBILE_PUSH_UNREGISTER_METHOD,
            |push, params, device| json_of(push.unregister(&params, &*device).await)
        );
    }
}

fn json_of<T: serde::Serialize>(answer: Result<T>) -> Result<Json> {
    answer.map(|answer| to_value(&answer))
}
