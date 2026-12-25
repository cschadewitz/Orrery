//! packages/protocol/src/mobile-push.ts: the functions beside the generated types.

use orrery_base::{OrreryError, Result};
use orrery_js::regexp;

use crate::generated::mobile_push::{
    MobilePushFailedPayload, MobilePushFailedPayloadAps, MobilePushFailedPayloadApsAlert, MobilePushFcmData,
    MobilePushFcmFailedData, MobilePushFcmWaitingData, MobilePushPayload, MobilePushWaitingPayload,
    MobilePushWaitingPayloadAps, MobilePushWaitingPayloadApsAlert,
};

/// What an alert says, before it is rendered: `attention-waiting` with a count of one or more, or
/// `attention-failed` with none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MobilePushTemplate {
    AttentionWaiting { waiting: i64, hint: String },
    AttentionFailed { hint: String },
}

fn check(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(OrreryError::plain("invalid push payload"))
    }
}

/// `MobilePushHintSchema`: 128 random bits, base64url.
fn hint(value: &str) -> Result<String> {
    check(regexp!(r"^[A-Za-z0-9_-]{22}$").test(value))?;
    Ok(value.to_owned())
}

/// The fixed payload for `template`. A waiting count below one is refused: an alert with nothing
/// waiting is `attention-failed` or is not sent.
pub fn mobile_push_payload(template: &MobilePushTemplate) -> Result<MobilePushPayload> {
    match template {
        MobilePushTemplate::AttentionFailed { hint: id } => Ok(MobilePushFailedPayload {
            aps: MobilePushFailedPayloadAps {
                alert: MobilePushFailedPayloadApsAlert {},
            },
            h: hint(id)?,
        }
        .into()),
        MobilePushTemplate::AttentionWaiting { waiting, hint: id } => {
            let n = (*waiting).min(999_999);
            check(n >= 1)?;
            Ok(MobilePushWaitingPayload {
                aps: MobilePushWaitingPayloadAps {
                    alert: MobilePushWaitingPayloadApsAlert {
                        loc_args: (n.to_string(),),
                    },
                    badge: n,
                },
                h: hint(id)?,
            }
            .into())
        }
    }
}

impl MobilePushPayload {
    /// `payload.aps.badge`
    pub fn badge(&self) -> i64 {
        match self {
            Self::MobilePushWaitingPayload(payload) => payload.aps.badge,
            Self::MobilePushFailedPayload(_) => MobilePushFailedPayloadAps::BADGE,
        }
    }

    /// `payload.h`, the alert's random hint id.
    pub fn into_hint(self) -> String {
        match self {
            Self::MobilePushWaitingPayload(payload) => payload.h,
            Self::MobilePushFailedPayload(payload) => payload.h,
        }
    }
}

/// The FCM data for a fixed payload: the same fields, as strings.
pub fn mobile_push_fcm_data(payload: &MobilePushPayload) -> Result<MobilePushFcmData> {
    Ok(match payload {
        MobilePushPayload::MobilePushWaitingPayload(payload) => {
            let count = payload.aps.alert.loc_args.0.clone();
            let badge = payload.aps.badge.to_string();
            check([&count, &badge].iter().all(|n| regexp!(r"^[1-9][0-9]{0,5}$").test(n)))?;
            MobilePushFcmWaitingData {
                count,
                badge,
                h: hint(&payload.h)?,
            }
            .into()
        }
        MobilePushPayload::MobilePushFailedPayload(payload) => MobilePushFcmFailedData { h: hint(&payload.h)? }.into(),
    })
}
