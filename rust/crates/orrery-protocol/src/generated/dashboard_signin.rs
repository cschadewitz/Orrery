//! Generated from packages/protocol/src/dashboard-signin.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::dashboard_sessions::DashboardListenerName;

pub const DASHBOARD_SIGNIN_PENDING_METHOD: &str = "dashboard.signin.pending";

pub const DASHBOARD_SIGNIN_APPROVE_METHOD: &str = "dashboard.signin.approve";

pub const DASHBOARD_SIGNIN_DENY_METHOD: &str = "dashboard.signin.deny";

/// The owner's sign-in methods (2.99). Not packet reads, and never a browser session's.
pub const DASHBOARD_SIGNIN_METHODS: &[&str] = &[
    "dashboard.signin.pending",
    "dashboard.signin.approve",
    "dashboard.signin.deny",
];

/// `dashboard.signin.changed` (2.106): the waiting sign-in requests changed; re-read
/// `dashboard.signin.pending`. Sent on a store-wide `subscribe` only, only to a subscriber holding
/// `config.read` (what `pending` needs), and only by a daemon that answers `pending` (the
/// `daemon-dashboard` flag on, token authentication, not `--read-only`). Never on a browser
/// session's event stream.
pub const DASHBOARD_SIGNIN_CHANGED: &str = "dashboard.signin.changed";

/// The browser asks to sign in here (`POST`).
pub const DASHBOARD_SIGNIN_PATH: &str = "/dashboard/api/signin";

/// The browser waits for the owner's answer here (`POST`).
pub const DASHBOARD_SIGNIN_WAIT_PATH: &str = "/dashboard/api/signin/wait";

/// The characters a code is drawn from: digits and capitals without `0`, `O`, `1`, `I` or `L`.
pub const DASHBOARD_SIGNIN_CODE_ALPHABET: &str = "23456789ABCDEFGHJKMNPQRSTUVWXYZ";

pub const DASHBOARD_SIGNIN_CODE_LENGTH: i64 = 8;

/// The type of [`DASHBOARD_SIGNIN_LIMITS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DashboardSigninLimits {
    pub ttl_ms: i64,
    pub max_waiting: i64,
    pub max_wrong_answers: i64,
    pub starts_per_address: i64,
    pub starts_per_daemon: i64,
    pub poll_ms: i64,
}

pub const DASHBOARD_SIGNIN_LIMITS: DashboardSigninLimits = DashboardSigninLimits {
    ttl_ms: 300_000,
    max_waiting: 5,
    max_wrong_answers: 3,
    starts_per_address: 3,
    starts_per_daemon: 12,
    poll_ms: 2_000,
};

/// The read-only presets an approval may issue from; `dashboard` when none is named.
pub const DASHBOARD_SIGNIN_PRESETS: &[&str] = &["dashboard", "viewer"];

/// An approved credential lasts this long unless the owner names an end.
pub const DASHBOARD_SIGNIN_CREDENTIAL_TTL_MS: i64 = 604_800_000;

/// The latest end an owner may name for one.
pub const DASHBOARD_SIGNIN_CREDENTIAL_MAX_TTL_MS: i64 = 2_592_000_000;

/// The frame names nothing about any request. A code is the one secret a waiting browser shares with
/// the owner, so it stays behind the read (`config.read`, rate-limited like every `dashboard.*`
/// method) rather than going out on every subscriber's stream; a client that wants the codes asks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSignInChangedParams {
    pub subscription_id: String,
    /// When the daemon saw the change, by its own clock. Not a cursor.
    pub at: String,
}

orrery_schema::string_enum! {
    pub enum DashboardSignInPreset {
        Dashboard = "dashboard",
        Viewer = "viewer",
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardSignInPendingParams {}

/// One waiting request: what the owner compares with the browser in front of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSignInRequest {
    pub code: String,
    pub listener: DashboardListenerName,
    /// The client address the listener saw (the peer, or the address a trusted proxy forwarded).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    pub created_at: String,
    pub expires_at: String,
}

impl DashboardSignInRequest {
    /// The fields without a default. The others have theirs.
    pub fn new(code: String, listener: DashboardListenerName, created_at: String, expires_at: String) -> Self {
        Self {
            code,
            listener,
            remote: None,
            created_at,
            expires_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardSignInPendingResult {
    /// The waiting requests, the newest first. An approved one waiting to be claimed is not listed.
    pub requests: Vec<DashboardSignInRequest>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSignInApproveParams {
    pub code: String,
    /// The read-only preset to issue from; `dashboard` when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<DashboardSignInPreset>,
    /// When the credential ends: in the future, at most 30 days away. 7 days when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

impl DashboardSignInApproveParams {
    /// The fields without a default. The others have theirs.
    pub fn new(code: String) -> Self {
        Self {
            code,
            preset: None,
            expires_at: None,
        }
    }
}

/// `approved: false` when no request waits with that code (it was never made, it was denied,
/// voided, expired, or already approved). That counts as a wrong answer against every waiting
/// request. Never a token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardSignInApproveResult {
    Approved(DashboardSignInApproveResultApproved),
    NotApproved(DashboardSignInApproveResultNotApproved),
}

impl<'de> Deserialize<'de> for DashboardSignInApproveResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("approved").and_then(Value::as_bool) {
            Some(true) => types::read(value).map(Self::Approved),
            Some(false) => types::read(value).map(Self::NotApproved),
            _ => Err(types::unknown_tag("DashboardSignInApproveResult", "approved", &value)),
        }
    }
}

impl From<DashboardSignInApproveResultApproved> for DashboardSignInApproveResult {
    fn from(value: DashboardSignInApproveResultApproved) -> Self {
        Self::Approved(value)
    }
}

impl From<DashboardSignInApproveResultNotApproved> for DashboardSignInApproveResult {
    fn from(value: DashboardSignInApproveResultNotApproved) -> Self {
        Self::NotApproved(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardSignInDenyParams {
    pub code: String,
}

/// `denied: false` when no request waits with that code; that counts as a wrong answer too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardSignInDenyResult {
    pub denied: bool,
}

/// The answer to `POST /dashboard/api/signin`: the code to show, and when the request ends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSignInStart {
    pub code: String,
    pub expires_at: String,
    /// How often the page should ask `signin/wait`.
    pub poll_ms: i64,
}

/// Who the new session is, as `POST /dashboard/api/session` answers it. Never a token.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSignedIn {
    pub principal: String,
    /// The credential issued for the browser: `orrery auth list` shows it, `orrery auth revoke` ends it.
    pub credential_id: String,
    pub listener: DashboardListenerName,
    pub permissions: Vec<String>,
    pub expires_at: String,
    pub idle_expires_at: String,
}

impl Serialize for DashboardSignedIn {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("principal", &self.principal)?;
        map.serialize_entry("credentialId", &self.credential_id)?;
        map.serialize_entry("mode", "read-only")?;
        map.serialize_entry("listener", &self.listener)?;
        map.serialize_entry("permissions", &self.permissions)?;
        map.serialize_entry("expiresAt", &self.expires_at)?;
        map.serialize_entry("idleExpiresAt", &self.idle_expires_at)?;
        map.end()
    }
}

impl DashboardSignedIn {
    pub const MODE: &'static str = "read-only";
}

/// The answer to `POST /dashboard/api/signin/wait` while the request lives: still `waiting`
/// (nothing else about it), or `approved` with who the session is. The session cookie comes with
/// the `approved` answer, once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardSignInWait {
    Waiting(DashboardSignInWaitWaiting),
    Approved(DashboardSignInWaitApproved),
}

impl<'de> Deserialize<'de> for DashboardSignInWait {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("waiting") => types::read(value).map(Self::Waiting),
            Some("approved") => types::read(value).map(Self::Approved),
            _ => Err(types::unknown_tag("DashboardSignInWait", "state", &value)),
        }
    }
}

impl DashboardSignInWait {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Waiting(_) => "waiting",
            Self::Approved(_) => "approved",
        }
    }
}

impl From<DashboardSignInWaitWaiting> for DashboardSignInWait {
    fn from(value: DashboardSignInWaitWaiting) -> Self {
        Self::Waiting(value)
    }
}

impl From<DashboardSignInWaitApproved> for DashboardSignInWait {
    fn from(value: DashboardSignInWaitApproved) -> Self {
        Self::Approved(value)
    }
}

/// A code as an owner may type it.
pub type DashboardSignInCode = String;

/// A code as the daemon shows it.
pub type DashboardSignInShownCode = String;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSignInApproveResultApproved {
    /// The credential issued for the browser: `orrery auth list` shows it, `orrery auth revoke` ends it.
    pub credential_id: String,
    /// The principal it names, which names the browser.
    pub principal: String,
    pub preset: DashboardSignInPreset,
    pub expires_at: String,
}

impl Serialize for DashboardSignInApproveResultApproved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("approved", &true)?;
        map.serialize_entry("credentialId", &self.credential_id)?;
        map.serialize_entry("principal", &self.principal)?;
        map.serialize_entry("preset", &self.preset)?;
        map.serialize_entry("expiresAt", &self.expires_at)?;
        map.end()
    }
}

impl DashboardSignInApproveResultApproved {
    pub const APPROVED: bool = true;
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardSignInApproveResultNotApproved {}

impl Serialize for DashboardSignInApproveResultNotApproved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("approved", &false)?;
        map.end()
    }
}

impl DashboardSignInApproveResultNotApproved {
    pub const APPROVED: bool = false;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSignInWaitWaiting {
    pub expires_at: String,
}

impl Serialize for DashboardSignInWaitWaiting {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "waiting")?;
        map.serialize_entry("expiresAt", &self.expires_at)?;
        map.end()
    }
}

impl DashboardSignInWaitWaiting {
    pub const STATE: &'static str = "waiting";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardSignInWaitApproved {
    pub session: DashboardSignedIn,
}

impl Serialize for DashboardSignInWaitApproved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "approved")?;
        map.serialize_entry("session", &self.session)?;
        map.end()
    }
}

impl DashboardSignInWaitApproved {
    pub const STATE: &'static str = "approved";
}

/// `DashboardSignInChangedParamsSchema`
pub static DASHBOARD_SIGN_IN_CHANGED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1088);
/// `DashboardSignInPresetSchema`
pub static DASHBOARD_SIGN_IN_PRESET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1089);
/// `DashboardSignInCodeSchema`
pub static DASHBOARD_SIGN_IN_CODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1090);
/// `DashboardSignInShownCodeSchema`
pub static DASHBOARD_SIGN_IN_SHOWN_CODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1091);
/// `CredentialIdSchema`
pub static CREDENTIAL_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1092);
/// `DashboardSignInPendingParamsSchema`
pub static DASHBOARD_SIGN_IN_PENDING_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1093);
/// `DashboardSignInRequestSchema`
pub static DASHBOARD_SIGN_IN_REQUEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 1094);
/// `DashboardSignInPendingResultSchema`
pub static DASHBOARD_SIGN_IN_PENDING_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1096);
/// `DashboardSignInApproveParamsSchema`
pub static DASHBOARD_SIGN_IN_APPROVE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1098);
/// `DashboardSignInApproveResultSchema`
pub static DASHBOARD_SIGN_IN_APPROVE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1101);
/// `DashboardSignInDenyParamsSchema`
pub static DASHBOARD_SIGN_IN_DENY_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1102);
/// `DashboardSignInDenyResultSchema`
pub static DASHBOARD_SIGN_IN_DENY_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1103);
/// `DashboardSignInStartSchema`
pub static DASHBOARD_SIGN_IN_START_SCHEMA: Schema = Schema::at(&super::GRAPH, 1105);
/// `DashboardSignedInSchema`
pub static DASHBOARD_SIGNED_IN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1107);
/// `DashboardSignInWaitSchema`
pub static DASHBOARD_SIGN_IN_WAIT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1112);
orrery_schema::parsed!(DashboardSignInChangedParams, DASHBOARD_SIGN_IN_CHANGED_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardSignInPendingParams, DASHBOARD_SIGN_IN_PENDING_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardSignInRequest, DASHBOARD_SIGN_IN_REQUEST_SCHEMA);
orrery_schema::parsed!(DashboardSignInPendingResult, DASHBOARD_SIGN_IN_PENDING_RESULT_SCHEMA);
orrery_schema::parsed!(DashboardSignInApproveParams, DASHBOARD_SIGN_IN_APPROVE_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardSignInApproveResult, DASHBOARD_SIGN_IN_APPROVE_RESULT_SCHEMA);
orrery_schema::parsed!(DashboardSignInDenyParams, DASHBOARD_SIGN_IN_DENY_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardSignInDenyResult, DASHBOARD_SIGN_IN_DENY_RESULT_SCHEMA);
orrery_schema::parsed!(DashboardSignInStart, DASHBOARD_SIGN_IN_START_SCHEMA);
orrery_schema::parsed!(DashboardSignedIn, DASHBOARD_SIGNED_IN_SCHEMA);
orrery_schema::parsed!(DashboardSignInWait, DASHBOARD_SIGN_IN_WAIT_SCHEMA);
