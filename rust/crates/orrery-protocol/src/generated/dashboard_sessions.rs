//! Generated from packages/protocol/src/dashboard-sessions.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use super::dashboard::{DashboardMemberLink, DashboardMemberReason, DashboardMemberState};

pub const DASHBOARD_STATUS_METHOD: &str = "dashboard.status";

pub const DASHBOARD_SESSIONS_LIST_METHOD: &str = "dashboard.sessions.list";

pub const DASHBOARD_SESSIONS_REVOKE_METHOD: &str = "dashboard.sessions.revoke";

/// The owner's dashboard methods (2.98). Not packet reads, and never a browser session's.
pub const DASHBOARD_OWNER_METHODS: &[&str] = &[
    "dashboard.status",
    "dashboard.sessions.list",
    "dashboard.sessions.revoke",
];

/// The listeners that can carry the dashboard: the loopback `main` listener, the tailnet ingress
/// (#2006), and the local network listener (`lan`, #2015). A daemon names only the ones it opens.
pub const DASHBOARD_LISTENER_NAMES: &[&str] = &["main", "tailnet-ingress", "lan"];

/// The most sessions one daemon holds, whatever its limits say; so the most one list carries.
pub const DASHBOARD_MAX_SESSIONS: i64 = 1_024;

orrery_schema::string_enum! {
    pub enum DashboardListenerName {
        Main = "main",
        TailnetIngress = "tailnet-ingress",
        Lan = "lan",
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardStatusParams {}

/// One listener that carries the dashboard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardStatusListener {
    pub name: DashboardListenerName,
    /// Where a browser opens the dashboard on it: an absolute URL ending in `/dashboard/`.
    pub url: String,
    /// The certificate the local network listener serves. Only on `lan`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

impl DashboardStatusListener {
    /// The fields without a default. The others have theirs.
    pub fn new(name: DashboardListenerName, url: String) -> Self {
        Self {
            name,
            url,
            fingerprint: None,
        }
    }
}

/// One member of a hub, as `dashboard.status` names it: its state and nothing it read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardStatusMember {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub link: DashboardMemberLink,
    pub state: DashboardMemberState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<DashboardMemberReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_heard_at: Option<String>,
}

impl DashboardStatusMember {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, link: DashboardMemberLink, state: DashboardMemberState) -> Self {
        Self {
            id,
            name: None,
            link,
            state,
            reason: None,
            last_heard_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardStatusResult {
    /// Whether any listener carries the dashboard's routes. `false`: `listeners` is empty.
    pub served: bool,
    pub listeners: Vec<DashboardStatusListener>,
    pub role: DashboardStatusResultRole,
    /// Browser sessions open now, and the most this daemon holds.
    pub sessions: DashboardStatusResultSessions,
    /// A hub's members, in its configuration's order. Empty on a standalone daemon.
    pub members: Vec<DashboardStatusMember>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardSessionsListParams {}

/// One open browser session. Never its cookie, a token, or a hash of either.
///
/// `remote` is the client address the listener saw when it signed in (the peer, or the address a
/// trusted proxy or `tailscale serve` forwarded); absent when the listener had none. `lastSeenAt`
/// is its last request: looking at an event stream does not count. `idleExpiresAt` is when it ends
/// if it is not used again, never after `expiresAt`, which is when it ends however it is used (7
/// days after sign-in by default, never past its credential's own expiry).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSessionRow {
    pub id: String,
    pub credential_id: String,
    pub principal: String,
    pub listener: DashboardListenerName,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    pub created_at: String,
    pub last_seen_at: String,
    pub idle_expires_at: String,
    pub expires_at: String,
    /// Event streams the session holds open now.
    pub streams: i64,
}

impl DashboardSessionRow {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        credential_id: String,
        principal: String,
        listener: DashboardListenerName,
        created_at: String,
        last_seen_at: String,
        idle_expires_at: String,
        expires_at: String,
        streams: i64,
    ) -> Self {
        Self {
            id,
            credential_id,
            principal,
            listener,
            remote: None,
            created_at,
            last_seen_at,
            idle_expires_at,
            expires_at,
            streams,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardSessionsListResult {
    /// Open sessions, the most recently used first.
    pub sessions: Vec<DashboardSessionRow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardSessionsRevokeParams {
    pub id: String,
}

/// `revoked: false` when no open session has that id: it ended already (signed out, idle, expired,
/// its credential revoked) or never was. Asking twice is safe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardSessionsRevokeResult {
    pub id: String,
    pub revoked: bool,
}

/// A session's public id: `ds_` and 16 base64url characters (96 random bits), drawn at sign-in
/// apart from the cookie. It is not derived from the cookie or its hash.
pub type DashboardSessionId = String;

/// A SHA-256 certificate fingerprint, as `openssl x509 -fingerprint -sha256` prints it.
pub type DashboardFingerprint = String;

orrery_schema::string_enum! {
    pub enum DashboardStatusResultRole {
        Standalone = "standalone",
        Hub = "hub",
    }
}

/// Browser sessions open now, and the most this daemon holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardStatusResultSessions {
    pub open: i64,
    pub max: i64,
}

/// `DashboardListenerNameSchema`
pub static DASHBOARD_LISTENER_NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 1066);
/// `DashboardSessionIdSchema`
pub static DASHBOARD_SESSION_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1067);
/// `DashboardFingerprintSchema`
pub static DASHBOARD_FINGERPRINT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1068);
/// `DashboardStatusParamsSchema`
pub static DASHBOARD_STATUS_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1069);
/// `DashboardStatusListenerSchema`
pub static DASHBOARD_STATUS_LISTENER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1072);
/// `DashboardStatusMemberSchema`
pub static DASHBOARD_STATUS_MEMBER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1074);
/// `DashboardStatusResultSchema`
pub static DASHBOARD_STATUS_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1080);
/// `DashboardSessionsListParamsSchema`
pub static DASHBOARD_SESSIONS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1081);
/// `DashboardSessionRowSchema`
pub static DASHBOARD_SESSION_ROW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1083);
/// `DashboardSessionsListResultSchema`
pub static DASHBOARD_SESSIONS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1085);
/// `DashboardSessionsRevokeParamsSchema`
pub static DASHBOARD_SESSIONS_REVOKE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1086);
/// `DashboardSessionsRevokeResultSchema`
pub static DASHBOARD_SESSIONS_REVOKE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1087);
orrery_schema::parsed!(DashboardStatusParams, DASHBOARD_STATUS_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardStatusListener, DASHBOARD_STATUS_LISTENER_SCHEMA);
orrery_schema::parsed!(DashboardStatusMember, DASHBOARD_STATUS_MEMBER_SCHEMA);
orrery_schema::parsed!(DashboardStatusResult, DASHBOARD_STATUS_RESULT_SCHEMA);
orrery_schema::parsed!(DashboardSessionsListParams, DASHBOARD_SESSIONS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardSessionRow, DASHBOARD_SESSION_ROW_SCHEMA);
orrery_schema::parsed!(DashboardSessionsListResult, DASHBOARD_SESSIONS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(DashboardSessionsRevokeParams, DASHBOARD_SESSIONS_REVOKE_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardSessionsRevokeResult, DASHBOARD_SESSIONS_REVOKE_RESULT_SCHEMA);
