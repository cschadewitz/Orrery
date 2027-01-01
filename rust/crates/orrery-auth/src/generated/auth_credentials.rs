//! Generated from packages/daemon/src/auth/credentials.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use super::auth_principal::{
    CapabilityGrant, DeviceBinding, DisclosureGrantItem, FeedbackSecretGrantItem, MobilePermission, Permission,
    ResourceScope, SecretGrant,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialRecord {
    pub id: String,
    pub principal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Hex SHA-256 of the secret half of the token.
    pub secret_sha256: String,
    pub permissions: Vec<Permission>,
    pub scope: ResourceScope,
    /// The plan grants of a scope that names its plans (#366), kept apart from `permissions` on
    /// purpose: a reader from before #366 drops both this and `scope.plans`, and so reads the
    /// record as holding no plan grant at all rather than every plan. Honoured only beside a
    /// `scope.plans` list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_permissions: Option<Vec<CredentialRecordPlanPermissions>>,
    /// Project memory's grants (#1395), kept apart from `permissions` like `planPermissions`: a
    /// reader from before them drops this key and reads the record as holding no memory grant,
    /// instead of refusing the whole file over a permission it does not know. Honoured only on an
    /// unrestricted scope, as every workspace-wide grant is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_permissions: Option<Vec<CredentialRecordMemoryPermissions>>,
    /// Device administration's grant (#472), kept apart from `permissions` like the two above: a
    /// reader from before it drops this key and reads the record as unable to manage devices,
    /// instead of refusing the whole file. Honoured only on an unrestricted scope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_permissions: Option<Vec<CredentialRecordDevicePermissions>>,
    /// The enrollment a device credential is bound to (#472). A record with it is a device's: it
    /// holds no `permissions` (the list is empty), only `mobilePermissions`, and the guard lets it
    /// call nothing outside the mobile operations. A reader from before it drops this key and
    /// `mobilePermissions`, and so reads a record that grants nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceBinding>,
    /// A device credential's grants (#472). Honoured only beside `device`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mobile_permissions: Option<Vec<MobilePermission>>,
    /// Peer collaboration's grant (#373, `peers.use`), kept apart from `permissions` like
    /// `memoryPermissions`, so a release from before it reads the record as holding none instead of
    /// refusing the file. Honoured on any scope: it covers the principal's own runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_permissions: Option<Vec<CredentialRecordPeerPermissions>>,
    /// Principal participation's grant (#1890, `peers.participate`), kept apart from `permissions`
    /// and from `peerPermissions` (whose older readers know only `peers.use`), so a release from before
    /// it reads the record as holding none instead of refusing the file. Counts only while both
    /// `peer-collaboration` and `coordinator` are on. Honoured on any scope: every call is still
    /// checked against the run it names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub participate_permissions: Option<Vec<CredentialRecordParticipatePermissions>>,
    /// The coordinator's grant (#1880), kept apart from `permissions` like `memoryPermissions`, for the
    /// same reason: a release from before it reads the record as holding no coordinator grant rather
    /// than refusing the file. Honoured only on an unrestricted scope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator_permissions: Option<Vec<CredentialRecordCoordinatorPermissions>>,
    /// Feedback triggers' grants (#1852), kept apart like `memoryPermissions` and for the same reason:
    /// a reader from before them drops this key and grants neither. Honoured only on an unrestricted
    /// scope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_permissions: Option<Vec<CredentialRecordTriggerPermissions>>,
    /// Agent-designed UI's grants (#1965), kept apart from `permissions` for the same reason: a
    /// reader from before them reads the record as holding none. Honoured on any scope, because
    /// they cover only the principal's own views (`UI_PERMISSIONS`).
    ///
    /// A name this build does not know grants nothing and does not refuse the file. The grants
    /// are incubating and have been renamed once (a build before #1967's review wrote `ui.write`
    /// for what is now `ui.propose`, `ui.manage` and `ui.data.read`). Dropping it fails closed: a
    /// record that held the old write grant holds no way to change a view until it is issued again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ui_permissions: Option<Vec<String>>,
    /// The hooks grant (#1934, experimental flag `hooks`), kept apart from `permissions` like
    /// `memoryPermissions` so a release from before it still reads the file and sees no grant.
    /// Honoured only on an unrestricted scope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hook_permissions: Option<Vec<CredentialRecordHookPermissions>>,
    /// The workspace file grant (#2539, `files.read`), kept apart from `permissions` like
    /// `peerPermissions`, so a release from before it reads the record as holding none instead of
    /// refusing the file. Counts only while `remote-files` is on. Honoured on any scope: every call
    /// is still checked against the run it names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_permissions: Option<Vec<CredentialRecordFilePermissions>>,
    /// The secret references this credential's principal may use (#336). Absent: none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secrets: Option<SecretGrant>,
    /// The catalog capabilities this credential's principal's runs may be given (#337). Absent: none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<CapabilityGrant>,
    /// What this credential's principal's runs may disclose to a plain-rule review judge (#701). Absent: nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disclosures: Option<Vec<DisclosureGrantItem>>,
    /// The feedback-trigger tokens Orrery may read for this credential's principal (#1852). Absent:
    /// none. A reader from before it drops the key and reads the record as granting none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feedback_secrets: Option<Vec<FeedbackSecretGrantItem>>,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    /// Issued by the daemon for local clients at startup, and revoked at the next startup.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bootstrap: bool,
    /// The bootstrap credential that took this one's place when the daemon started again (#2675). Written
    /// with `revokedAt`, by `bootstrap` alone and only on a record nobody had revoked: a credential a
    /// person revoked or rotated names none, and one revoked by name later stops naming it. It gives this record no authority back; what was granted
    /// under it may carry on as its successor (`carriedOn`). A reader from before it drops the key, and
    /// nothing carries on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub succeeded_by: Option<String>,
}

impl CredentialRecord {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        principal: String,
        secret_sha256: String,
        permissions: Vec<Permission>,
        scope: ResourceScope,
        created_at: String,
    ) -> Self {
        Self {
            id,
            principal,
            label: None,
            secret_sha256,
            permissions,
            scope,
            plan_permissions: None,
            memory_permissions: None,
            device_permissions: None,
            device: None,
            mobile_permissions: None,
            peer_permissions: None,
            participate_permissions: None,
            coordinator_permissions: None,
            trigger_permissions: None,
            ui_permissions: None,
            hook_permissions: None,
            file_permissions: None,
            secrets: None,
            capabilities: None,
            disclosures: None,
            feedback_secrets: None,
            created_at,
            expires_at: None,
            revoked_at: None,
            bootstrap: false,
            succeeded_by: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CredentialFile {
    pub credentials: Vec<CredentialRecord>,
}

impl Serialize for CredentialFile {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("credentials", &self.credentials)?;
        map.end()
    }
}

impl CredentialFile {
    pub const VERSION: i64 = 1;
}

orrery_schema::string_enum! {
    /// The plan grants of a scope that names its plans (#366), kept apart from `permissions` on
    /// purpose: a reader from before #366 drops both this and `scope.plans`, and so reads the
    /// record as holding no plan grant at all rather than every plan. Honoured only beside a
    /// `scope.plans` list.
    pub enum CredentialRecordPlanPermissions {
        PlanRead = "plan.read",
        PlanWrite = "plan.write",
    }
}

orrery_schema::string_enum! {
    /// Project memory's grants (#1395), kept apart from `permissions` like `planPermissions`: a
    /// reader from before them drops this key and reads the record as holding no memory grant,
    /// instead of refusing the whole file over a permission it does not know. Honoured only on an
    /// unrestricted scope, as every workspace-wide grant is.
    pub enum CredentialRecordMemoryPermissions {
        MemoryRead = "memory.read",
        MemoryWrite = "memory.write",
    }
}

orrery_schema::string_enum! {
    /// Device administration's grant (#472), kept apart from `permissions` like the two above: a
    /// reader from before it drops this key and reads the record as unable to manage devices,
    /// instead of refusing the whole file. Honoured only on an unrestricted scope.
    pub enum CredentialRecordDevicePermissions {
        DevicesManage = "devices.manage",
    }
}

orrery_schema::string_enum! {
    /// Peer collaboration's grant (#373, `peers.use`), kept apart from `permissions` like
    /// `memoryPermissions`, so a release from before it reads the record as holding none instead of
    /// refusing the file. Honoured on any scope: it covers the principal's own runs.
    pub enum CredentialRecordPeerPermissions {
        PeersUse = "peers.use",
    }
}

orrery_schema::string_enum! {
    /// Principal participation's grant (#1890, `peers.participate`), kept apart from `permissions`
    /// and from `peerPermissions` (whose older readers know only `peers.use`), so a release from before
    /// it reads the record as holding none instead of refusing the file. Counts only while both
    /// `peer-collaboration` and `coordinator` are on. Honoured on any scope: every call is still
    /// checked against the run it names.
    pub enum CredentialRecordParticipatePermissions {
        PeersParticipate = "peers.participate",
    }
}

orrery_schema::string_enum! {
    /// The coordinator's grant (#1880), kept apart from `permissions` like `memoryPermissions`, for the
    /// same reason: a release from before it reads the record as holding no coordinator grant rather
    /// than refusing the file. Honoured only on an unrestricted scope.
    pub enum CredentialRecordCoordinatorPermissions {
        CoordinatorUse = "coordinator.use",
    }
}

orrery_schema::string_enum! {
    /// Feedback triggers' grants (#1852), kept apart like `memoryPermissions` and for the same reason:
    /// a reader from before them drops this key and grants neither. Honoured only on an unrestricted
    /// scope.
    pub enum CredentialRecordTriggerPermissions {
        TriggersRead = "triggers.read",
        TriggersManage = "triggers.manage",
    }
}

orrery_schema::string_enum! {
    /// The hooks grant (#1934, experimental flag `hooks`), kept apart from `permissions` like
    /// `memoryPermissions` so a release from before it still reads the file and sees no grant.
    /// Honoured only on an unrestricted scope.
    pub enum CredentialRecordHookPermissions {
        HooksTrust = "hooks.trust",
    }
}

orrery_schema::string_enum! {
    /// The workspace file grant (#2539, `files.read`), kept apart from `permissions` like
    /// `peerPermissions`, so a release from before it reads the record as holding none instead of
    /// refusing the file. Counts only while `remote-files` is on. Honoured on any scope: every call
    /// is still checked against the run it names.
    pub enum CredentialRecordFilePermissions {
        FilesRead = "files.read",
    }
}

/// `CredentialRecordSchema`
pub static CREDENTIAL_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 94);
/// `CredentialFileSchema`
pub static CREDENTIAL_FILE_SCHEMA: Schema = Schema::at(&super::GRAPH, 97);
orrery_schema::parsed!(CredentialRecord, CREDENTIAL_RECORD_SCHEMA);
orrery_schema::parsed!(CredentialFile, CREDENTIAL_FILE_SCHEMA);
