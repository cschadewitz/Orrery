//! `mobile.pushRegister` and `mobile.pushUnregister` (#475, protocol 2.123): an enrolled device
//! stores or removes its own push address, and nothing else. The address is an APNs device token
//! or, from #1848, an FCM registration token; a token is where an alert goes, never who may read.
//!
//! The caller is the device the transport verified, re-read now through the read facade's
//! authority (a live credential holding `mobile.read`, an enrollment on record that names it),
//! before the parameters are read and again inside the address file's lock. The only enrollment
//! either method can touch is the caller's own: no parameter names one. Failures are the read
//! facade's fixed errors, so a refusal never repeats a token back.

#[cfg(test)]
#[path = "registration_test.rs"]
mod tests;

use std::rc::Rc;

use orrery_base::{Clock, Json, Result, json};
use orrery_protocol::{
    MOBILE_PUSH_REGISTER_PARAMS_SCHEMA, MOBILE_PUSH_UNREGISTER_PARAMS_SCHEMA, MobileErrorCode,
    MobilePushRegisterParams, MobilePushRegisterResult, MobilePushUnregisterResult,
};

use super::addresses::PushAddressBook;
use super::provider::PushAddress;
use crate::mobile_facade::{MobileReadAuthority, MobileViewer, mobile_error, sanitize_mobile_error};

pub struct MobilePushRegistration {
    addresses: Rc<PushAddressBook>,
    clock: Rc<dyn Clock>,
}

impl MobilePushRegistration {
    pub fn new(addresses: Rc<PushAddressBook>, clock: Rc<dyn Clock>) -> Self {
        MobilePushRegistration { addresses, clock }
    }

    /// `raw` is the call's parameters as they came; `null` is none.
    pub async fn register(&self, raw: &Json, authority: &dyn MobileReadAuthority) -> Result<MobilePushRegisterResult> {
        let registered = self.register_inner(raw, authority).await;
        registered.map_err(|error| sanitize_mobile_error(&error))
    }

    pub async fn unregister(
        &self,
        raw: &Json,
        authority: &dyn MobileReadAuthority,
    ) -> Result<MobilePushUnregisterResult> {
        let unregistered = self.unregister_inner(raw, authority).await;
        unregistered.map_err(|error| sanitize_mobile_error(&error))
    }

    async fn register_inner(
        &self,
        raw: &Json,
        authority: &dyn MobileReadAuthority,
    ) -> Result<MobilePushRegisterResult> {
        let viewer = authority.current()?;
        let Ok(params) = MOBILE_PUSH_REGISTER_PARAMS_SCHEMA.read(&or_empty(raw)) else {
            return Err(mobile_error(MobileErrorCode::ProtocolMessage));
        };
        // An APNs register may leave `provider` out; an FCM one names it (#1848). Either way the
        // address replaces whatever this enrollment had, and is all that is written.
        let address = match params {
            MobilePushRegisterParams::MobilePushFcmRegisterParams(p) => PushAddress::Fcm {
                token: p.token,
                topic: p.topic,
            },
            MobilePushRegisterParams::MobilePushApnsRegisterParams(p) => PushAddress::Apns {
                token: p.token,
                environment: p.environment,
                topic: p.topic,
            },
        };
        let check = || same(&viewer, authority);
        self.addresses
            .register(&viewer.enrollment_id, &address, self.clock.now(), check)
            .await?;
        Ok(MobilePushRegisterResult {})
    }

    async fn unregister_inner(
        &self,
        raw: &Json,
        authority: &dyn MobileReadAuthority,
    ) -> Result<MobilePushUnregisterResult> {
        let viewer = authority.current()?;
        if !MOBILE_PUSH_UNREGISTER_PARAMS_SCHEMA.accepts(&or_empty(raw)) {
            return Err(mobile_error(MobileErrorCode::ProtocolMessage));
        }
        let check = || same(&viewer, authority);
        let unregistered = self.addresses.unregister(&viewer.enrollment_id, check).await?;
        Ok(MobilePushUnregisterResult { unregistered })
    }
}

fn or_empty(raw: &Json) -> Json {
    if raw.is_null() { json!({}) } else { raw.clone() }
}

/// The caller is still the device it was when the call began, or the call is refused.
fn same(viewer: &MobileViewer, authority: &dyn MobileReadAuthority) -> Result<()> {
    let latest = authority.current()?;
    if latest.enrollment_id != viewer.enrollment_id
        || latest.principal.credential_id != viewer.principal.credential_id
        || latest.principal.id != viewer.principal.id
    {
        return Err(mobile_error(MobileErrorCode::AuthForbidden));
    }
    Ok(())
}
