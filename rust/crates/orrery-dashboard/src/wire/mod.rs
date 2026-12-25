//! Stand-ins for what `orrery-protocol` and `orrery-model` will export, under the same names.
//!
//! Each block names the TypeScript file it comes from. When the generated crate has it, delete the
//! block and import the name from there instead.

pub mod dashboard;
pub mod faults;
#[cfg(test)]
pub mod host_resource_fixtures;
pub mod principal;
pub mod transport;

/// packages/protocol/src/mobile-push.ts
pub mod mobile_push {
    use orrery_base::{OrreryError, Result};
    use orrery_js::{number, regexp};
    use serde::{Deserialize, Serialize};

    pub const MOBILE_PUSH_LOC_KEY: &str = "ATTENTION_WAITING";
    pub const MOBILE_PUSH_FAILED_LOC_KEY: &str = "ATTENTION_FAILED";
    pub const MOBILE_PUSH_CATEGORY: &str = "ORRERY_ATTENTION";
    pub const MOBILE_PUSH_THREAD_ID: &str = "attention";
    pub const MOBILE_PUSH_COLLAPSE_KEY: &str = "orrery-attention";

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
    #[serde(rename_all = "kebab-case")]
    pub enum MobilePushEnvironment {
        Sandbox,
        Production,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
    #[serde(rename_all = "kebab-case")]
    pub enum MobilePushProvider {
        Apns,
        Fcm,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "kebab-case")]
    pub enum MobilePushErrorClass {
        RateLimited,
        Server,
        Network,
        Unregistered,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "kebab-case")]
    pub enum MobilePushErrorReason {
        ProviderNotConfigured,
        ProviderRejectedConfig,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum MobilePushTemplate {
        AttentionWaiting { waiting: i64, hint: String },
        AttentionFailed { hint: String },
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct MobilePushPayload {
        pub aps: MobilePushAps,
        pub h: String,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct MobilePushAps {
        pub alert: MobilePushAlert,
        pub badge: i64,
        #[serde(rename = "thread-id")]
        pub thread_id: String,
        pub category: String,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct MobilePushAlert {
        #[serde(rename = "loc-key")]
        pub loc_key: String,
        #[serde(rename = "loc-args", skip_serializing_if = "Option::is_none")]
        pub loc_args: Option<[String; 1]>,
    }

    fn check(ok: bool) -> Result<()> {
        if ok {
            Ok(())
        } else {
            Err(OrreryError::plain("invalid push payload"))
        }
    }

    fn hint(value: &str) -> Result<String> {
        check(regexp!(r"^[A-Za-z0-9_-]{22}$").test(value))?;
        Ok(value.to_owned())
    }

    /// `mobilePushPayload`: a waiting count below one is refused.
    pub fn mobile_push_payload(template: &MobilePushTemplate) -> Result<MobilePushPayload> {
        let (loc_key, args, badge, hint_id) = match template {
            MobilePushTemplate::AttentionFailed { hint } => (MOBILE_PUSH_FAILED_LOC_KEY, None, 0, hint),
            MobilePushTemplate::AttentionWaiting { waiting, hint } => {
                let n = (*waiting).min(999_999);
                check(n >= 1)?;
                (MOBILE_PUSH_LOC_KEY, Some([number::to_string(n as f64)]), n, hint)
            }
        };
        Ok(MobilePushPayload {
            aps: MobilePushAps {
                alert: MobilePushAlert {
                    loc_key: loc_key.to_owned(),
                    loc_args: args,
                },
                badge,
                thread_id: MOBILE_PUSH_THREAD_ID.to_owned(),
                category: MOBILE_PUSH_CATEGORY.to_owned(),
            },
            h: hint(hint_id)?,
        })
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct MobilePushFcmData {
        pub loc_key: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub count: Option<String>,
        pub badge: String,
        pub thread_id: String,
        pub category: String,
        pub h: String,
    }

    pub fn mobile_push_fcm_data(payload: &MobilePushPayload) -> Result<MobilePushFcmData> {
        Ok(MobilePushFcmData {
            loc_key: payload.aps.alert.loc_key.clone(),
            count: payload.aps.alert.loc_args.as_ref().map(|[count]| count.clone()),
            badge: payload.aps.badge.to_string(),
            thread_id: payload.aps.thread_id.clone(),
            category: payload.aps.category.clone(),
            h: payload.h.clone(),
        })
    }
}

/// `MobilePushConfig` in packages/core/src/config.ts
pub mod mobile_push_config {
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum MobilePushConfig {
        None,
        Relay {
            url: String,
            credential_file: String,
        },
        Apns {
            key_file: String,
            key_id: String,
            team_id: String,
            topic: String,
        },
    }
}

pub mod host_resources;
