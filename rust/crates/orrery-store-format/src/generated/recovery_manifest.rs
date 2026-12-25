//! Generated from packages/store/src/recovery-manifest.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

orrery_schema::string_enum! {
    pub enum Classification {
        Present = "present",
        Absent = "absent",
        NotApplicable = "not-applicable",
        ExternalUnverified = "external-unverified",
        Unknown = "unknown",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryComponent {
    pub id: String,
    pub state: Classification,
    pub paths: Vec<String>,
    pub candidate_ref: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryReference {
    pub root_id: String,
    pub path: String,
    pub candidate_ref: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Access {
    pub mode: i64,
    pub uid: i64,
    pub gid: i64,
    pub acl: AccessAcl,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileIdentity {
    pub device: String,
    pub inode: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryEntry {
    pub path: String,
    pub kind: RecoveryEntryKind,
    pub size: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub identity: FileIdentity,
    pub access: Access,
    pub candidate_ref: String,
}

impl RecoveryEntry {
    /// The fields without a default. The others have theirs.
    pub fn new(
        path: String,
        kind: RecoveryEntryKind,
        size: i64,
        identity: FileIdentity,
        access: Access,
        candidate_ref: String,
    ) -> Self {
        Self {
            path,
            kind,
            size,
            sha256: None,
            identity,
            access,
            candidate_ref,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryRoot {
    pub id: String,
    pub role: RecoveryRootRole,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_identity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_identity: Option<String>,
    pub components: Vec<RecoveryComponent>,
    pub entries: Vec<RecoveryEntry>,
    pub access: Access,
}

impl RecoveryRoot {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        role: RecoveryRootRole,
        components: Vec<RecoveryComponent>,
        entries: Vec<RecoveryEntry>,
        access: Access,
    ) -> Self {
        Self {
            id,
            role,
            expected_identity: None,
            observed_identity: None,
            components,
            entries,
            access,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryManifest {
    /// 2 since the inventory covers every durable store location (#2429); 1 is still read.
    pub version: i64,
    pub candidate_ref: String,
    pub roots: Vec<RecoveryRoot>,
    pub references: Vec<RecoveryReference>,
    pub external: Vec<RecoveryManifestExternal>,
    pub enumeration: RecoveryManifestEnumeration,
    pub observation: RecoveryManifestObservation,
    pub reasons: Vec<RecoveryManifestReasons>,
}

orrery_schema::string_enum! {
    pub enum AccessAcl {
        PosixMode = "posix-mode",
        Unverified = "unverified",
    }
}

orrery_schema::string_enum! {
    pub enum RecoveryEntryKind {
        File = "file",
        Directory = "directory",
    }
}

orrery_schema::string_enum! {
    pub enum RecoveryRootRole {
        Store = "store",
        App = "app",
        Configuration = "configuration",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryManifestExternal {
    pub id: String,
    pub kind: RecoveryManifestExternalKind,
    pub state: Classification,
}

orrery_schema::string_enum! {
    pub enum RecoveryManifestExternalKind {
        Workspace = "workspace",
        Credential = "credential",
    }
}

orrery_schema::string_enum! {
    pub enum RecoveryManifestEnumeration {
        Complete = "complete",
        Incomplete = "incomplete",
    }
}

orrery_schema::string_enum! {
    pub enum RecoveryManifestObservation {
        Unchanged = "unchanged",
        Failed = "failed",
    }
}

orrery_schema::string_enum! {
    pub enum RecoveryManifestReasons {
        ManifestInvalid = "MANIFEST_INVALID",
        ResourceLimit = "RESOURCE_LIMIT",
        RootInvalid = "ROOT_INVALID",
        RootOverlap = "ROOT_OVERLAP",
        PathUnsafe = "PATH_UNSAFE",
        PathCollision = "PATH_COLLISION",
        SymlinkRefused = "SYMLINK_REFUSED",
        SpecialFileRefused = "SPECIAL_FILE_REFUSED",
        AccessUnsafe = "ACCESS_UNSAFE",
        AclUnverified = "ACL_UNVERIFIED",
        ReadFailed = "READ_FAILED",
        ObservationChanged = "OBSERVATION_CHANGED",
        ComponentMissing = "COMPONENT_MISSING",
        ComponentUnknown = "COMPONENT_UNKNOWN",
        EntryUnclassified = "ENTRY_UNCLASSIFIED",
        ExternalUnverified = "EXTERNAL_UNVERIFIED",
        IdentityMissing = "IDENTITY_MISSING",
        IdentityMismatch = "IDENTITY_MISMATCH",
        KeyMissing = "KEY_MISSING",
        KeyInvalid = "KEY_INVALID",
        ReferenceMissing = "REFERENCE_MISSING",
        CandidateMismatch = "CANDIDATE_MISMATCH",
        IntegrityUnverified = "INTEGRITY_UNVERIFIED",
        DigestMismatch = "DIGEST_MISMATCH",
        SemanticUnverified = "SEMANTIC_UNVERIFIED",
        SemanticUnreadable = "SEMANTIC_UNREADABLE",
        WriterCoverageUnknown = "WRITER_COVERAGE_UNKNOWN",
        RecoveryDisabled = "RECOVERY_DISABLED",
    }
}

/// `token`
pub static TOKEN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1);
/// `candidate`
pub static CANDIDATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2);
/// `relativePath`
pub static RELATIVE_PATH_SCHEMA: Schema = Schema::at(&super::GRAPH, 3);
/// `classification`
pub static CLASSIFICATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 4);
/// `RecoveryComponentSchema`
pub static RECOVERY_COMPONENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 6);
/// `RecoveryReferenceSchema`
pub static RECOVERY_REFERENCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 7);
/// `access`
pub static ACCESS_SCHEMA: Schema = Schema::at(&super::GRAPH, 11);
/// `fileIdentity`
pub static FILE_IDENTITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 13);
/// `RecoveryEntrySchema`
pub static RECOVERY_ENTRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 18);
/// `identity`
pub static IDENTITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 20);
/// `RecoveryRootSchema`
pub static RECOVERY_ROOT_SCHEMA: Schema = Schema::at(&super::GRAPH, 24);
/// `RecoveryManifestSchema`
pub static RECOVERY_MANIFEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 37);
orrery_schema::parsed!(RecoveryComponent, RECOVERY_COMPONENT_SCHEMA);
orrery_schema::parsed!(RecoveryReference, RECOVERY_REFERENCE_SCHEMA);
orrery_schema::parsed!(Access, ACCESS_SCHEMA);
orrery_schema::parsed!(FileIdentity, FILE_IDENTITY_SCHEMA);
orrery_schema::parsed!(RecoveryEntry, RECOVERY_ENTRY_SCHEMA);
orrery_schema::parsed!(RecoveryRoot, RECOVERY_ROOT_SCHEMA);
orrery_schema::parsed!(RecoveryManifest, RECOVERY_MANIFEST_SCHEMA);
