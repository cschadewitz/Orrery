//! Generated from packages/daemon/src/auth/devices.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use super::auth_principal::ResourceScope;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePolicyRecord {
    pub mode: DevicePolicyRecordMode,
    /// Absent is `none`: artifact bodies stay on the desktop unless the owner granted more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_bodies: Option<DevicePolicyRecordArtifactBodies>,
    /// The workflows the device may start (protocol 2.124), each pinned to a reviewed revision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch: Option<Vec<DevicePolicyRecordLaunch>>,
}

impl DevicePolicyRecord {
    /// The fields without a default. The others have theirs.
    pub fn new(mode: DevicePolicyRecordMode) -> Self {
        Self {
            mode,
            artifact_bodies: None,
            launch: None,
        }
    }
}

/// One command a device submitted (protocol 2.124), kept so that a resubmission of the same
/// `commandId` is checked against what was first signed, and so that `mobile.commandGet` answers
/// only for this enrollment. `digest` covers the kind, target, payload and presentation revision;
/// `nonce` is the one the first submission spent, which a resubmission must have signed too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCommandRecord {
    pub command_id: String,
    pub kind: String,
    pub digest: String,
    pub nonce: String,
    pub presentation_revision: String,
    /// What the presentation rested on (an answer's #474 revision), handed back on a resubmission.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub basis: Option<String>,
    pub target: IndexMap<String, String>,
    pub at: String,
}

impl DeviceCommandRecord {
    /// The fields without a default. The others have theirs.
    pub fn new(
        command_id: String,
        kind: String,
        digest: String,
        nonce: String,
        presentation_revision: String,
        target: IndexMap<String, String>,
        at: String,
    ) -> Self {
        Self {
            command_id,
            kind,
            digest,
            nonce,
            presentation_revision,
            basis: None,
            target,
            at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRecord {
    /// The enrollment this pairing becomes when it finishes.
    pub enrollment_id: String,
    /// The human principal the device acts as.
    pub principal: String,
    /// The credential that speaks for this enrollment now.
    pub credential_id: String,
    /// The device's P-256 public key: SubjectPublicKeyInfo, DER, base64.
    pub device_key: String,
    /// The user-presence key that signs commands (protocol 2.124): P-256 SPKI, DER, base64, set
    /// only from the claim the owner confirmed. Absent: the owner cannot enable commands.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm_key: Option<String>,
    pub label: String,
    pub platform: String,
    pub app_version: String,
    pub scope: ResourceScope,
    pub policy: DevicePolicyRecord,
    pub policy_revision: String,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    pub expires_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    /// The renewal challenge that can be answered now (`mobile.renew`, protocol 2.122). One at a
    /// time, removed by the first proof that names it, whether or not that proof holds: the same
    /// rule as a pairing's delivery challenge. A daemon from before renewal drops the key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renewal: Option<DeviceRecordRenewal>,
    /// The commands this enrollment submitted, newest last (protocol 2.124).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commands: Option<Vec<DeviceCommandRecord>>,
}

impl DeviceRecord {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        enrollment_id: String,
        principal: String,
        credential_id: String,
        device_key: String,
        label: String,
        platform: String,
        app_version: String,
        scope: ResourceScope,
        policy: DevicePolicyRecord,
        policy_revision: String,
        created_at: String,
        expires_at: String,
    ) -> Self {
        Self {
            enrollment_id,
            principal,
            credential_id,
            device_key,
            confirm_key: None,
            label,
            platform,
            app_version,
            scope,
            policy,
            policy_revision,
            created_at,
            last_seen_at: None,
            expires_at,
            revoked_at: None,
            renewal: None,
            commands: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingRecord {
    pub pairing_id: String,
    /// The enrollment this pairing becomes when it finishes.
    pub enrollment_id: String,
    /// Who began it, and so who the device will act as and who may confirm it.
    pub principal: String,
    /// The single-use pairing credential.
    pub credential_id: String,
    pub label: String,
    pub endpoint: String,
    pub scope: ResourceScope,
    pub state: PairingRecordState,
    /// Claims that failed their proof, and confirmations with the wrong code.
    pub failed_claims: i64,
    pub failed_confirms: i64,
    /// Delivery proofs that failed: a wrong key, a nonce already used or expired, or none issued.
    pub failed_deliveries: i64,
    /// The delivery challenge that can be answered now, once the pairing is confirmed. One at a
    /// time, returned to every poll until it expires, and removed by the first proof that arrives,
    /// whether or not that proof holds. A nonce is
    /// not a secret: only a signature by the claimed key over it earns the credential.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<PairingRecordDelivery>,
    pub created_at: String,
    pub expires_at: String,
    /// What the claiming phone said about itself, once it has claimed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<PairingRecordDevice>,
}

impl PairingRecord {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pairing_id: String,
        enrollment_id: String,
        principal: String,
        credential_id: String,
        label: String,
        endpoint: String,
        scope: ResourceScope,
        state: PairingRecordState,
        failed_claims: i64,
        failed_confirms: i64,
        failed_deliveries: i64,
        created_at: String,
        expires_at: String,
    ) -> Self {
        Self {
            pairing_id,
            enrollment_id,
            principal,
            credential_id,
            label,
            endpoint,
            scope,
            state,
            failed_claims,
            failed_confirms,
            failed_deliveries,
            delivery: None,
            created_at,
            expires_at,
            device: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DeviceFile {
    pub devices: Vec<DeviceRecord>,
    pub pairings: Vec<PairingRecord>,
}

impl Serialize for DeviceFile {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("devices", &self.devices)?;
        map.serialize_entry("pairings", &self.pairings)?;
        map.end()
    }
}

impl DeviceFile {
    pub const VERSION: i64 = 1;
}

orrery_schema::string_enum! {
    pub enum DevicePolicyRecordMode {
        ReadOnly = "read-only",
        Commands = "commands",
    }
}

orrery_schema::string_enum! {
    /// Absent is `none`: artifact bodies stay on the desktop unless the owner granted more.
    pub enum DevicePolicyRecordArtifactBodies {
        None = "none",
        Allowlisted = "allowlisted",
    }
}

/// The workflows the device may start (protocol 2.124), each pinned to a reviewed revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePolicyRecordLaunch {
    pub workflow_id: String,
    pub workflow_revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
}

impl DevicePolicyRecordLaunch {
    /// The fields without a default. The others have theirs.
    pub fn new(workflow_id: String, workflow_revision: String) -> Self {
        Self {
            workflow_id,
            workflow_revision,
            workflow_version: None,
        }
    }
}

/// The renewal challenge that can be answered now (`mobile.renew`, protocol 2.122). One at a
/// time, removed by the first proof that names it, whether or not that proof holds: the same
/// rule as a pairing's delivery challenge. A daemon from before renewal drops the key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRecordRenewal {
    pub nonce: String,
    pub expires_at: String,
}

orrery_schema::string_enum! {
    pub enum PairingRecordState {
        Open = "open",
        Claimed = "claimed",
        Confirmed = "confirmed",
    }
}

/// The delivery challenge that can be answered now, once the pairing is confirmed. One at a
/// time, returned to every poll until it expires, and removed by the first proof that arrives,
/// whether or not that proof holds. A nonce is
/// not a secret: only a signature by the claimed key over it earns the credential.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingRecordDelivery {
    pub nonce: String,
    pub expires_at: String,
}

/// What the claiming phone said about itself, once it has claimed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingRecordDevice {
    pub key: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    /// The confirmation key the claim registered, if any (protocol 2.124).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm_key: Option<String>,
}

impl PairingRecordDevice {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String, name: String, platform: String, app_version: String) -> Self {
        Self {
            key,
            name,
            platform,
            app_version,
            confirm_key: None,
        }
    }
}

/// `Id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 94);
/// `DevicePolicyRecordSchema`
pub static DEVICE_POLICY_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 101);
/// `DeviceCommandRecordSchema`
pub static DEVICE_COMMAND_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 103);
/// `DeviceRecordSchema`
pub static DEVICE_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 108);
/// `PairingRecordSchema`
pub static PAIRING_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 113);
/// `DeviceFileSchema`
pub static DEVICE_FILE_SCHEMA: Schema = Schema::at(&super::GRAPH, 116);
orrery_schema::parsed!(DevicePolicyRecord, DEVICE_POLICY_RECORD_SCHEMA);
orrery_schema::parsed!(DeviceCommandRecord, DEVICE_COMMAND_RECORD_SCHEMA);
orrery_schema::parsed!(DeviceRecord, DEVICE_RECORD_SCHEMA);
orrery_schema::parsed!(PairingRecord, PAIRING_RECORD_SCHEMA);
orrery_schema::parsed!(DeviceFile, DEVICE_FILE_SCHEMA);
