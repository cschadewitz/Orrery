//! Generated from packages/protocol/src/devices.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::mobile_push::DevicePushHealth;

pub const DEVICES_PAIR_BEGIN_METHOD: &str = "devices.pairBegin";

pub const DEVICES_PAIR_CLAIM_METHOD: &str = "devices.pairClaim";

pub const DEVICES_PAIR_CONFIRM_METHOD: &str = "devices.pairConfirm";

pub const DEVICES_PAIR_STATUS_METHOD: &str = "devices.pairStatus";

pub const DEVICES_LIST_METHOD: &str = "devices.list";

pub const DEVICES_RENAME_METHOD: &str = "devices.rename";

pub const DEVICES_REVOKE_METHOD: &str = "devices.revoke";

pub const DEVICES_SET_POLICY_METHOD: &str = "devices.setPolicy";

pub const DEVICES_SET_MODE_METHOD: &str = "devices.setMode";

/// The methods a desktop calls, each under `devices.manage`.
pub const DEVICE_OWNER_METHODS: &[&str] = &[
    "devices.pairBegin",
    "devices.pairConfirm",
    "devices.list",
    "devices.rename",
    "devices.revoke",
    "devices.setPolicy",
    "devices.setMode",
];

/// The methods a phone calls with its pairing credential (`mobile.pair`).
pub const DEVICE_PAIRING_METHODS: &[&str] = &["devices.pairClaim", "devices.pairStatus"];

pub const DEVICE_METHODS: &[&str] = &[
    "devices.pairBegin",
    "devices.pairConfirm",
    "devices.list",
    "devices.rename",
    "devices.revoke",
    "devices.setPolicy",
    "devices.setMode",
    "devices.pairClaim",
    "devices.pairStatus",
];

/// A pairing lives at most this long, and so does its credential.
pub const PAIRING_MAX_TTL_SECONDS: i64 = 600;

pub const PAIRING_MIN_TTL_SECONDS: i64 = 30;

/// Pairings that are neither finished, voided nor expired. `devices.pairBegin` refuses a sixth.
pub const PAIRING_MAX_OPEN: i64 = 5;

/// Claims that fail their proof, confirmations with the wrong code, and delivery proofs that fail,
/// each counted on its own, before a pairing is voided.
pub const PAIRING_MAX_FAILED_ATTEMPTS: i64 = 3;

/// How long a delivery challenge's nonce can be answered. It never outlives the pairing.
pub const PAIRING_DELIVERY_NONCE_TTL_SECONDS: i64 = 60;

/// How long a device credential lasts from the moment it is delivered.
pub const DEVICE_CREDENTIAL_TTL_DAYS: i64 = 30;

/// How both sides derive the code they show: SHA-256 over the device key's SPKI DER bytes, then
/// the one byte `|`, then the pairing id as UTF-8; the first four bytes of the digest as a
/// big-endian unsigned integer, modulo 1,000,000, written as six decimal digits with leading zeros.
pub const PAIRING_CODE_DERIVATION: &str = "sha256(spki | '|' | pairingId)[0..4] as uint32be mod 1e6";

/// Most workflows one enrollment's launch catalog may list.
pub const DEVICE_LAUNCH_CATALOG_MAX: i64 = 20;

/// What artifact body text an enrollment may be sent. See {@link DevicePolicySchema}.
pub const DEVICE_ARTIFACT_BODIES: &[&str] = &["none", "allowlisted"];

/// Which runs and workflows a device may be shown. Never a plan list: a device holds no plan grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceScope {
    pub workflows: DeviceScopeWorkflows,
    pub runs: DeviceScopeRuns,
}

/// Reserved: one workflow a device would start (`mobile.commandSubmit` kind `launch`), pinned to
/// the revision the owner reviewed. No daemon serves `launch` yet, so `devices.setPolicy` refuses
/// a non-empty list (`NOT_SUPPORTED`, `reason: "launch-not-available"`) rather than store a grant
/// that would start to mean something later without the owner being asked again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLaunchEntry {
    pub workflow_id: String,
    pub workflow_revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
}

impl DeviceLaunchEntry {
    /// The fields without a default. The others have theirs.
    pub fn new(workflow_id: String, workflow_revision: String) -> Self {
        Self {
            workflow_id,
            workflow_revision,
            workflow_version: None,
        }
    }
}

/// What an enrollment may do beyond reading. `commands` (protocol 2.124) lets the device answer
/// durable gates and cancel runs in its own scope, each confirmed with its confirmation key: the
/// daemon gives the device's own credential exactly the grant those two kinds need, and takes it
/// away again with `read-only`. Only the owner sets it (`devices.setPolicy`, `devices.manage`); a
/// device can never call that method, so it can never upgrade itself. A daemon that does not
/// serve commands refuses `commands`, so a stored policy never names something a daemon would
/// later start honouring by itself. `launch` is reserved (see {@link DeviceLaunchEntrySchema}),
/// and allowed only with `commands`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePolicy {
    pub mode: DevicePolicyMode,
    /// Whether a phone may be sent artifact body text (#472). A media type on the mobile allowlist
    /// is a format, not a disclosure decision: a note or a log can hold user data no secret catalog
    /// knows. `none` (the default, and what an absent value means) keeps every body on the desktop
    /// and the phone sees artifact metadata only. `allowlisted` is the owner's explicit grant to
    /// send the text of allowlisted prose types (plain text, Markdown) to this one enrollment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_bodies: Option<DevicePolicyArtifactBodies>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch: Option<Vec<DeviceLaunchEntry>>,
}

impl DevicePolicy {
    /// The fields without a default. The others have theirs.
    pub fn new(mode: DevicePolicyMode) -> Self {
        Self {
            mode,
            artifact_bodies: None,
            launch: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesPairBeginParams {
    /// The device's name in the inventory until the owner renames it.
    pub label: String,
    pub endpoint: String,
    /// Default: every workflow and every run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<DeviceScope>,
    /// Default and most: `PAIRING_MAX_TTL_SECONDS`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<i64>,
}

impl DevicesPairBeginParams {
    /// The fields without a default. The others have theirs.
    pub fn new(label: String, endpoint: String) -> Self {
        Self {
            label,
            endpoint,
            scope: None,
            ttl_seconds: None,
        }
    }
}

/// What the QR code holds. `pairingToken` is a bearer credential: show it, never log or store it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingPayload {
    pub endpoint: String,
    pub workspace_id: String,
    pub pairing_id: String,
    pub pairing_token: String,
    pub expires_at: String,
}

impl Serialize for PairingPayload {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("endpoint", &self.endpoint)?;
        map.serialize_entry("workspaceId", &self.workspace_id)?;
        map.serialize_entry("pairingId", &self.pairing_id)?;
        map.serialize_entry("pairingToken", &self.pairing_token)?;
        map.serialize_entry("expiresAt", &self.expires_at)?;
        map.end()
    }
}

impl PairingPayload {
    pub const V: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesPairBeginResult {
    pub pairing_id: String,
    /// The enrollment this pairing becomes. `devices.revoke` with it cancels the pairing.
    pub enrollment_id: String,
    pub payload: PairingPayload,
    pub expires_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesPairClaimParams {
    pub pairing_id: String,
    /// The workspace the phone read from the payload. Another workspace voids the pairing.
    pub workspace_id: String,
    /// The device's P-256 public key: SubjectPublicKeyInfo, DER, base64.
    pub device_key: String,
    pub device_name: String,
    pub platform: String,
    pub app_version: String,
    /// ECDSA P-256 SHA-256 over `pairingProofMessage`, DER, base64.
    pub proof: String,
    /// A second P-256 public key (SubjectPublicKeyInfo, DER, base64), made with user-presence
    /// access control, that signs mobile commands (protocol 2.124). Optional: a device paired
    /// without one reads, and its owner cannot enable commands for it until it pairs again. It
    /// must differ from `deviceKey`, and `proof` covers it (`pairingProofMessage`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm_key: Option<String>,
}

impl DevicesPairClaimParams {
    /// The fields without a default. The others have theirs.
    pub fn new(
        pairing_id: String,
        workspace_id: String,
        device_key: String,
        device_name: String,
        platform: String,
        app_version: String,
        proof: String,
    ) -> Self {
        Self {
            pairing_id,
            workspace_id,
            device_key,
            device_name,
            platform,
            app_version,
            proof,
            confirm_key: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesPairClaimResult {
    pub pairing_id: String,
    pub expires_at: String,
}

impl Serialize for DevicesPairClaimResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("pairingId", &self.pairing_id)?;
        map.serialize_entry("state", "claimed")?;
        map.serialize_entry("expiresAt", &self.expires_at)?;
        map.end()
    }
}

impl DevicesPairClaimResult {
    pub const STATE: &'static str = "claimed";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesPairConfirmParams {
    pub pairing_id: String,
    /// The code the phone shows too, when its key is the one that claimed.
    pub code: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesPairConfirmResult {
    pub pairing_id: String,
    /// The enrollment this pairing becomes. `devices.revoke` with it cancels the pairing.
    pub enrollment_id: String,
}

impl Serialize for DevicesPairConfirmResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("pairingId", &self.pairing_id)?;
        map.serialize_entry("enrollmentId", &self.enrollment_id)?;
        map.serialize_entry("state", "confirmed")?;
        map.end()
    }
}

impl DevicesPairConfirmResult {
    pub const STATE: &'static str = "confirmed";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesPairStatusParams {
    pub pairing_id: String,
    /// Only in answer to a `confirmed` status: an ECDSA P-256 SHA-256 signature (DER, base64) by
    /// the claimed device key over `pairingDeliveryProofMessage(...)` with that answer's nonce.
    /// Absent, the call is a poll and never returns a credential.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof: Option<String>,
}

impl DevicesPairStatusParams {
    /// The fields without a default. The others have theirs.
    pub fn new(pairing_id: String) -> Self {
        Self {
            pairing_id,
            proof: None,
        }
    }
}

/// The device credential, delivered once. `token` is the bearer the phone keeps in its keychain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCredential {
    pub token: String,
    pub credential_id: String,
    /// The enrollment this pairing becomes. `devices.revoke` with it cancels the pairing.
    pub enrollment_id: String,
    pub workspace_id: String,
    pub principal_id: String,
    pub policy_revision: String,
    pub expires_at: String,
}

/// What a confirmed pairing asks the device to sign. Not a secret: only the key's signature counts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingDeliveryChallenge {
    pub nonce: String,
    /// After this the nonce is refused. Poll again for a new one.
    pub expires_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DevicesPairStatusResult {
    Open(DevicesPairStatusResultOpen),
    Claimed(DevicesPairStatusResultClaimed),
    Confirmed(DevicesPairStatusResultConfirmed),
    Paired(DevicesPairStatusResultPaired),
}

impl<'de> Deserialize<'de> for DevicesPairStatusResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("open") => types::read(value).map(Self::Open),
            Some("claimed") => types::read(value).map(Self::Claimed),
            Some("confirmed") => types::read(value).map(Self::Confirmed),
            Some("paired") => types::read(value).map(Self::Paired),
            _ => Err(types::unknown_tag("DevicesPairStatusResult", "state", &value)),
        }
    }
}

impl DevicesPairStatusResult {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Open(_) => "open",
            Self::Claimed(_) => "claimed",
            Self::Confirmed(_) => "confirmed",
            Self::Paired(_) => "paired",
        }
    }

    pub fn pairing_id(&self) -> &str {
        match self {
            Self::Open(inner) => &inner.pairing_id,
            Self::Claimed(inner) => &inner.pairing_id,
            Self::Confirmed(inner) => &inner.pairing_id,
            Self::Paired(inner) => &inner.pairing_id,
        }
    }
}

impl From<DevicesPairStatusResultOpen> for DevicesPairStatusResult {
    fn from(value: DevicesPairStatusResultOpen) -> Self {
        Self::Open(value)
    }
}

impl From<DevicesPairStatusResultClaimed> for DevicesPairStatusResult {
    fn from(value: DevicesPairStatusResultClaimed) -> Self {
        Self::Claimed(value)
    }
}

impl From<DevicesPairStatusResultConfirmed> for DevicesPairStatusResult {
    fn from(value: DevicesPairStatusResultConfirmed) -> Self {
        Self::Confirmed(value)
    }
}

impl From<DevicesPairStatusResultPaired> for DevicesPairStatusResult {
    fn from(value: DevicesPairStatusResultPaired) -> Self {
        Self::Paired(value)
    }
}

/// One enrollment. The device key is shown as its SHA-256 fingerprint, never whole.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    /// The enrollment this pairing becomes. `devices.revoke` with it cancels the pairing.
    pub enrollment_id: String,
    /// The human principal the device acts as.
    pub principal: String,
    pub credential_id: String,
    pub label: String,
    pub platform: String,
    pub app_version: String,
    /// `sha256:` and the hex digest of the device key's SPKI DER bytes.
    pub device_key_fingerprint: String,
    /// The confirmation key's fingerprint, when the device registered one at pairing (protocol
    /// 2.124). Without one, `devices.setPolicy` refuses the `commands` mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm_key_fingerprint: Option<String>,
    pub scope: DeviceScope,
    pub policy: DevicePolicy,
    /// Opaque; compared for equality only. Changes whenever the policy is set.
    pub policy_revision: String,
    pub state: DeviceViewState,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    pub expires_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    /// Whether alerts reach this device (#475, protocol 2.123). Absent from a daemon before it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push: Option<DevicePushHealth>,
}

impl DeviceView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        enrollment_id: String,
        principal: String,
        credential_id: String,
        label: String,
        platform: String,
        app_version: String,
        device_key_fingerprint: String,
        scope: DeviceScope,
        policy: DevicePolicy,
        policy_revision: String,
        state: DeviceViewState,
        created_at: String,
        expires_at: String,
    ) -> Self {
        Self {
            enrollment_id,
            principal,
            credential_id,
            label,
            platform,
            app_version,
            device_key_fingerprint,
            confirm_key_fingerprint: None,
            scope,
            policy,
            policy_revision,
            state,
            created_at,
            last_seen_at: None,
            expires_at,
            revoked_at: None,
            push: None,
        }
    }
}

/// A pairing in progress. `device` and its `code` appear once a phone has claimed it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingView {
    pub pairing_id: String,
    /// The enrollment this pairing becomes. `devices.revoke` with it cancels the pairing.
    pub enrollment_id: String,
    pub label: String,
    pub state: PairingViewState,
    pub created_at: String,
    pub expires_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<PairingViewDevice>,
}

impl PairingView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        pairing_id: String,
        enrollment_id: String,
        label: String,
        state: PairingViewState,
        created_at: String,
        expires_at: String,
    ) -> Self {
        Self {
            pairing_id,
            enrollment_id,
            label,
            state,
            created_at,
            expires_at,
            device: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicesListParams {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesListResult {
    /// Every enrollment, revoked ones included, newest first.
    pub devices: Vec<DeviceView>,
    /// Pairings that can still finish.
    pub pairings: Vec<PairingView>,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesRenameParams {
    /// The enrollment this pairing becomes. `devices.revoke` with it cancels the pairing.
    pub enrollment_id: String,
    /// The device's name in the inventory until the owner renames it.
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicesRenameResult {
    pub device: DeviceView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesRevokeParams {
    /// The enrollment this pairing becomes. `devices.revoke` with it cancels the pairing.
    pub enrollment_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesRevokeResult {
    /// The enrollment this pairing becomes. `devices.revoke` with it cancels the pairing.
    pub enrollment_id: String,
    /// What the id named: an enrolled device, or a pairing that had not finished.
    pub kind: DevicesRevokeResultKind,
    /// False when it was already revoked.
    pub revoked: bool,
}

/// The whole policy is replaced: a call that does not name `artifactBodies` withdraws it. To
/// change the mode alone and keep the grant, call `devices.setMode` (protocol 2.171).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesSetPolicyParams {
    /// The enrollment this pairing becomes. `devices.revoke` with it cancels the pairing.
    pub enrollment_id: String,
    pub policy: DevicePolicy,
}

/// `devices.setMode` (#476, protocol 2.171): set an enrollment's mode alone. The daemon keeps the
/// artifact-body grant it holds, read in the same registry transaction that sets the mode, so a
/// caller switching modes from a list that has gone stale neither restores a withdrawn grant nor
/// widens one. Everything else is as `devices.setPolicy`: `devices.manage`, a new
/// `policyRevision`, `commands` refused without a confirmation key or where commands are not
/// served, and a revoked or unknown enrollment refused. A daemon before 2.171 does not list it in
/// `hello.methods`; a client then refuses rather than read the policy and write it back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesSetModeParams {
    /// The enrollment this pairing becomes. `devices.revoke` with it cancels the pairing.
    pub enrollment_id: String,
    pub mode: DevicesSetModeParamsMode,
}

/// Where the phone reaches the daemon: an origin and nothing more (`https://host` or
/// `https://host:port`). The daemon does not know its own tailnet name, so the desktop states it,
/// and the device's proof signs it. Plain `http` is accepted only for a loopback address.
pub type PairingEndpoint = String;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceScopeWorkflows {
    /// "*"
    All,
    List(Vec<String>),
}

impl Serialize for DeviceScopeWorkflows {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::All => "*".serialize(serializer),
            Self::List(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for DeviceScopeWorkflows {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value == "*" {
            return Ok(Self::All);
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("DeviceScopeWorkflows"))
    }
}

orrery_schema::string_enum! {
    pub enum DeviceScopeRuns {
        All = "all",
        Owned = "owned",
    }
}

orrery_schema::string_enum! {
    pub enum DevicePolicyMode {
        ReadOnly = "read-only",
        Commands = "commands",
    }
}

orrery_schema::string_enum! {
    /// Whether a phone may be sent artifact body text (#472). A media type on the mobile allowlist
    /// is a format, not a disclosure decision: a note or a log can hold user data no secret catalog
    /// knows. `none` (the default, and what an absent value means) keeps every body on the desktop
    /// and the phone sees artifact metadata only. `allowlisted` is the owner's explicit grant to
    /// send the text of allowlisted prose types (plain text, Markdown) to this one enrollment.
    pub enum DevicePolicyArtifactBodies {
        None = "none",
        Allowlisted = "allowlisted",
    }
}

pub type PairingCode = String;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesPairStatusResultOpen {
    pub pairing_id: String,
    pub expires_at: String,
}

impl Serialize for DevicesPairStatusResultOpen {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("pairingId", &self.pairing_id)?;
        map.serialize_entry("state", "open")?;
        map.serialize_entry("expiresAt", &self.expires_at)?;
        map.end()
    }
}

impl DevicesPairStatusResultOpen {
    pub const STATE: &'static str = "open";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesPairStatusResultClaimed {
    pub pairing_id: String,
    pub expires_at: String,
}

impl Serialize for DevicesPairStatusResultClaimed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("pairingId", &self.pairing_id)?;
        map.serialize_entry("state", "claimed")?;
        map.serialize_entry("expiresAt", &self.expires_at)?;
        map.end()
    }
}

impl DevicesPairStatusResultClaimed {
    pub const STATE: &'static str = "claimed";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesPairStatusResultConfirmed {
    pub pairing_id: String,
    /// The enrollment this pairing becomes. `devices.revoke` with it cancels the pairing.
    pub enrollment_id: String,
    pub challenge: PairingDeliveryChallenge,
    pub expires_at: String,
}

impl Serialize for DevicesPairStatusResultConfirmed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("pairingId", &self.pairing_id)?;
        map.serialize_entry("state", "confirmed")?;
        map.serialize_entry("enrollmentId", &self.enrollment_id)?;
        map.serialize_entry("challenge", &self.challenge)?;
        map.serialize_entry("expiresAt", &self.expires_at)?;
        map.end()
    }
}

impl DevicesPairStatusResultConfirmed {
    pub const STATE: &'static str = "confirmed";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesPairStatusResultPaired {
    pub pairing_id: String,
    pub credential: DeviceCredential,
}

impl Serialize for DevicesPairStatusResultPaired {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("pairingId", &self.pairing_id)?;
        map.serialize_entry("state", "paired")?;
        map.serialize_entry("credential", &self.credential)?;
        map.end()
    }
}

impl DevicesPairStatusResultPaired {
    pub const STATE: &'static str = "paired";
}

orrery_schema::string_enum! {
    pub enum DeviceViewState {
        Active = "active",
        Expired = "expired",
        Revoked = "revoked",
    }
}

orrery_schema::string_enum! {
    pub enum PairingViewState {
        Open = "open",
        Claimed = "claimed",
        Confirmed = "confirmed",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingViewDevice {
    pub name: String,
    pub platform: String,
    pub app_version: String,
    pub device_key_fingerprint: String,
    /// The code the phone shows too, when its key is the one that claimed.
    pub code: String,
}

pub type DevicesSetPolicyResult = DevicesRenameResult;

pub type DevicesSetModeResult = DevicesRenameResult;

orrery_schema::string_enum! {
    /// What the id named: an enrolled device, or a pairing that had not finished.
    pub enum DevicesRevokeResultKind {
        Device = "device",
        Pairing = "pairing",
    }
}

orrery_schema::string_enum! {
    pub enum DevicesSetModeParamsMode {
        ReadOnly = "read-only",
        Commands = "commands",
    }
}

/// `Id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1600);
/// `Label`
pub static LABEL_SCHEMA: Schema = Schema::at(&super::GRAPH, 1601);
/// `PairingEndpointSchema`
pub static PAIRING_ENDPOINT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1602);
/// `DeviceScopeSchema`
pub static DEVICE_SCOPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1606);
/// `DeviceLaunchEntrySchema`
pub static DEVICE_LAUNCH_ENTRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1607);
/// `DevicePolicySchema`
pub static DEVICE_POLICY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1613);
/// `DevicesPairBeginParamsSchema`
pub static DEVICES_PAIR_BEGIN_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1617);
/// `PairingPayloadSchema`
pub static PAIRING_PAYLOAD_SCHEMA: Schema = Schema::at(&super::GRAPH, 1618);
/// `DevicesPairBeginResultSchema`
pub static DEVICES_PAIR_BEGIN_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1619);
/// `DevicesPairClaimParamsSchema`
pub static DEVICES_PAIR_CLAIM_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1624);
/// `DevicesPairClaimResultSchema`
pub static DEVICES_PAIR_CLAIM_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1626);
/// `PairingCodeSchema`
pub static PAIRING_CODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1627);
/// `DevicesPairConfirmParamsSchema`
pub static DEVICES_PAIR_CONFIRM_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1628);
/// `DevicesPairConfirmResultSchema`
pub static DEVICES_PAIR_CONFIRM_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1630);
/// `DevicesPairStatusParamsSchema`
pub static DEVICES_PAIR_STATUS_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1631);
/// `DeviceCredentialSchema`
pub static DEVICE_CREDENTIAL_SCHEMA: Schema = Schema::at(&super::GRAPH, 1632);
/// `PairingDeliveryChallengeSchema`
pub static PAIRING_DELIVERY_CHALLENGE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1634);
/// `DevicesPairStatusResultSchema`
pub static DEVICES_PAIR_STATUS_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1641);
/// `DeviceViewSchema`
pub static DEVICE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1646);
/// `PairingViewSchema`
pub static PAIRING_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1650);
/// `DevicesListParamsSchema`
pub static DEVICES_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1651);
/// `DevicesListResultSchema`
pub static DEVICES_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1654);
/// `DevicesRenameParamsSchema`
pub static DEVICES_RENAME_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1655);
/// `DeviceResultSchema`
pub static DEVICE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1656);
/// `DevicesRevokeParamsSchema`
pub static DEVICES_REVOKE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1657);
/// `DevicesRevokeResultSchema`
pub static DEVICES_REVOKE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1659);
/// `DevicesSetPolicyParamsSchema`
pub static DEVICES_SET_POLICY_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1660);
/// `DevicesSetModeParamsSchema`
pub static DEVICES_SET_MODE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1661);
orrery_schema::parsed!(DeviceScope, DEVICE_SCOPE_SCHEMA);
orrery_schema::parsed!(DeviceLaunchEntry, DEVICE_LAUNCH_ENTRY_SCHEMA);
orrery_schema::parsed!(DevicePolicy, DEVICE_POLICY_SCHEMA);
orrery_schema::parsed!(DevicesPairBeginParams, DEVICES_PAIR_BEGIN_PARAMS_SCHEMA);
orrery_schema::parsed!(PairingPayload, PAIRING_PAYLOAD_SCHEMA);
orrery_schema::parsed!(DevicesPairBeginResult, DEVICES_PAIR_BEGIN_RESULT_SCHEMA);
orrery_schema::parsed!(DevicesPairClaimParams, DEVICES_PAIR_CLAIM_PARAMS_SCHEMA);
orrery_schema::parsed!(DevicesPairClaimResult, DEVICES_PAIR_CLAIM_RESULT_SCHEMA);
orrery_schema::parsed!(DevicesPairConfirmParams, DEVICES_PAIR_CONFIRM_PARAMS_SCHEMA);
orrery_schema::parsed!(DevicesPairConfirmResult, DEVICES_PAIR_CONFIRM_RESULT_SCHEMA);
orrery_schema::parsed!(DevicesPairStatusParams, DEVICES_PAIR_STATUS_PARAMS_SCHEMA);
orrery_schema::parsed!(DeviceCredential, DEVICE_CREDENTIAL_SCHEMA);
orrery_schema::parsed!(PairingDeliveryChallenge, PAIRING_DELIVERY_CHALLENGE_SCHEMA);
orrery_schema::parsed!(DevicesPairStatusResult, DEVICES_PAIR_STATUS_RESULT_SCHEMA);
orrery_schema::parsed!(DeviceView, DEVICE_VIEW_SCHEMA);
orrery_schema::parsed!(PairingView, PAIRING_VIEW_SCHEMA);
orrery_schema::parsed!(DevicesListParams, DEVICES_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(DevicesListResult, DEVICES_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(DevicesRenameParams, DEVICES_RENAME_PARAMS_SCHEMA);
orrery_schema::parsed!(DevicesRenameResult, DEVICE_RESULT_SCHEMA);
orrery_schema::parsed!(DevicesRevokeParams, DEVICES_REVOKE_PARAMS_SCHEMA);
orrery_schema::parsed!(DevicesRevokeResult, DEVICES_REVOKE_RESULT_SCHEMA);
orrery_schema::parsed!(DevicesSetPolicyParams, DEVICES_SET_POLICY_PARAMS_SCHEMA);
orrery_schema::parsed!(DevicesSetModeParams, DEVICES_SET_MODE_PARAMS_SCHEMA);
