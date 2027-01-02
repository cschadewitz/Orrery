//! Bearer credentials: the smallest mechanism that gives a client a verified identity.
//!
//! A token is `orca1.<id>.<secret>`. The id is public - it names the credential in the audit
//! log, in `orrery auth list` and in a revocation - and the secret is 256 random bits. The daemon
//! keeps only the SHA-256 of the secret, so the credentials file is not itself a credential: a
//! person who can read it cannot call the daemon with it. A fast hash is enough because the
//! secret is random rather than chosen; there is nothing to brute-force from a dictionary.
//!
//! The file is the source of truth and the daemon re-reads it when it changes, so a credential
//! issued or revoked by another process (the CLI) takes effect without a restart - on the next
//! request, and on an open socket within its revalidation interval (orrery-server's socket). An
//! unreadable or malformed file fails closed: every credential is refused until it is fixed.
//!
//! Lifecycle: `issue` (with an optional expiry), `rotate` (a new secret for the same principal
//! and grants, the old one revoked), `revoke` (kept in the file, marked, so the audit trail
//! can still name it). Expired and revoked credentials are refused exactly like an unknown
//! one; the reason is recorded internally and never sent.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use indexmap::IndexSet;
use orrery_base::{Clock, OrreryError, Result, json, system_clock};
use orrery_schema::Schema;
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;

use crate::generated::auth_credentials::CREDENTIAL_FILE_SCHEMA;
use crate::generated::{
    CAPABILITY_GRANT_SCHEMA, DEVICE_BINDING_SCHEMA, DISCLOSURE_GRANT_SCHEMA, FEEDBACK_SECRET_GRANT_SCHEMA,
    RESOURCE_SCOPE_SCHEMA, SECRET_GRANT_SCHEMA,
};
use crate::link_proof::{LinkProofInput, LinkProver, link_proof};
use crate::parse::present;
use crate::principal::{
    COORDINATOR_PERMISSIONS, CapabilityGrant, DEVICE_ADMIN_PERMISSIONS, DeviceBinding, DisclosureGrant,
    FILE_PERMISSIONS, FeedbackSecretGrant, HOOK_PERMISSIONS, MEMORY_PERMISSIONS, MobilePermission,
    PEER_PARTICIPATE_PERMISSIONS, PEER_PERMISSIONS, PLAN_PERMISSIONS, Permission, PresetName, Principal, PrincipalKind,
    REMOTE_FILES_FLAG, ResourceScope, SecretGrant, TRIGGER_PERMISSIONS, True, UI_PERMISSIONS, WORKSPACE_PERMISSIONS,
    is_unrestricted, peer_participation_enabled, plans_restricted, preset_permissions,
};
use crate::private_file;
use orrery_core::features::{feature_enabled, feature_turn_on};

pub use crate::private_file::write_private_file;

pub const TOKEN_PREFIX: &str = "orca1";

const PEER_COLLABORATION_FLAG: &str = "peer-collaboration";

fn base64url(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// 1-64 letters, digits and `. _ @ -`, starting with a letter or digit.
fn principal_name(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && text.len() <= 64
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'@' | b'-'))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialRecord {
    pub id: String,
    pub principal: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Hex SHA-256 of the secret half of the token.
    pub secret_sha256: String,
    pub permissions: Vec<Permission>,
    pub scope: ResourceScope,
    /// The plan grants of a scope that names its plans (#366), kept apart from `permissions` on
    /// purpose: a reader from before #366 drops both this and `scope.plans`, and so reads the
    /// record as holding no plan grant at all rather than every plan. Honoured only beside a
    /// `scope.plans` list.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub plan_permissions: Option<Vec<Permission>>,
    /// Project memory's grants (#1395), kept apart from `permissions` like `plan_permissions`: a
    /// reader from before them drops this key and reads the record as holding no memory grant,
    /// instead of refusing the whole file over a permission it does not know. Honoured only on an
    /// unrestricted scope, as every workspace-wide grant is.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub memory_permissions: Option<Vec<Permission>>,
    /// Device administration's grant (#472), kept apart from `permissions` like the two above: a
    /// reader from before it drops this key and reads the record as unable to manage devices,
    /// instead of refusing the whole file. Honoured only on an unrestricted scope.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub device_permissions: Option<Vec<Permission>>,
    /// The enrollment a device credential is bound to (#472). A record with it is a device's: it
    /// holds no `permissions` (the list is empty), only `mobile_permissions`, and the guard lets it
    /// call nothing outside the mobile operations. A reader from before it drops this key and
    /// `mobilePermissions`, and so reads a record that grants nothing.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceBinding>,
    /// A device credential's grants (#472). Honoured only beside `device`.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub mobile_permissions: Option<Vec<MobilePermission>>,
    /// Peer collaboration's grant (#373, `peers.use`), kept apart from `permissions` like
    /// `memory_permissions`, so a release from before it reads the record as holding none instead of
    /// refusing the file. Honoured on any scope: it covers the principal's own runs.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub peer_permissions: Option<Vec<Permission>>,
    /// Principal participation's grant (#1890, `peers.participate`), kept apart from `permissions`
    /// and from `peer_permissions` (whose older readers know only `peers.use`), so a release from
    /// before it reads the record as holding none instead of refusing the file. Counts only while both
    /// `peer-collaboration` and `coordinator` are on. Honoured on any scope: every call is still
    /// checked against the run it names.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub participate_permissions: Option<Vec<Permission>>,
    /// The coordinator's grant (#1880), kept apart from `permissions` like `memory_permissions`, for
    /// the same reason: a release from before it reads the record as holding no coordinator grant
    /// rather than refusing the file. Honoured only on an unrestricted scope.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub coordinator_permissions: Option<Vec<Permission>>,
    /// Feedback triggers' grants (#1852), kept apart like `memory_permissions` and for the same
    /// reason: a reader from before them drops this key and grants neither. Honoured only on an
    /// unrestricted scope.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub trigger_permissions: Option<Vec<Permission>>,
    /// Agent-designed UI's grants (#1965), kept apart from `permissions` for the same reason: a
    /// reader from before them reads the record as holding none. Honoured on any scope, because
    /// they cover only the principal's own views (`UI_PERMISSIONS`).
    ///
    /// A name this build does not know grants nothing and does not refuse the file. The grants
    /// are incubating and have been renamed once (a build before #1967's review wrote `ui.write`
    /// for what is now `ui.propose`, `ui.manage` and `ui.data.read`). Dropping it fails closed: a
    /// record that held the old write grant holds no way to change a view until it is issued again.
    #[serde(
        default,
        deserialize_with = "known_ui_permissions",
        skip_serializing_if = "Option::is_none"
    )]
    pub ui_permissions: Option<Vec<Permission>>,
    /// The hooks grant (#1934, experimental flag `hooks`), kept apart from `permissions` like
    /// `memory_permissions` so a release from before it still reads the file and sees no grant.
    /// Honoured only on an unrestricted scope.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub hook_permissions: Option<Vec<Permission>>,
    /// The workspace file grant (#2539, `files.read`), kept apart from `permissions` like
    /// `peer_permissions`, so a release from before it reads the record as holding none instead of
    /// refusing the file. Counts only while `remote-files` is on. Honoured on any scope: every call
    /// is still checked against the run it names.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub file_permissions: Option<Vec<Permission>>,
    /// The secret references this credential's principal may use (#336). Absent: none.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub secrets: Option<SecretGrant>,
    /// The catalog capabilities this credential's principal's runs may be given (#337). Absent: none.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<CapabilityGrant>,
    /// What this credential's principal's runs may disclose to a plain-rule review judge (#701). Absent: nothing.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub disclosures: Option<DisclosureGrant>,
    /// The feedback-trigger tokens Orrery may read for this credential's principal (#1852). Absent:
    /// none. A reader from before it drops the key and reads the record as granting none.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub feedback_secrets: Option<FeedbackSecretGrant>,
    pub created_at: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    /// Issued by the daemon for local clients at startup, and revoked at the next startup.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub bootstrap: Option<True>,
    /// The bootstrap credential that took this one's place when the daemon started again (#2675). Written
    /// with `revoked_at`, by `bootstrap` alone and only on a record nobody had revoked: a credential a
    /// person revoked or rotated names none. It gives this record no authority back; what was granted
    /// under it may carry on as its successor (`carried_on`). A reader from before it drops the key, and
    /// nothing carries on.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub succeeded_by: Option<String>,
}

fn known_ui_permissions<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<Permission>>, D::Error> {
    let names = Vec::<String>::deserialize(deserializer)?;
    let known = |name: &String| Permission::parse(name).filter(|p| UI_PERMISSIONS.contains(p));
    Ok(Some(names.iter().filter_map(known).collect()))
}

impl CredentialRecord {
    /// `!!record.revokedAt`: an empty one is a live record's, wherever it is asked.
    fn revoked(&self) -> bool {
        self.revoked_at.as_ref().is_some_and(|at| !at.is_empty())
    }

    fn info(&self) -> CredentialInfo {
        let CredentialRecord {
            id,
            principal,
            label,
            secret_sha256: _,
            permissions,
            scope,
            plan_permissions,
            memory_permissions,
            device_permissions,
            device,
            mobile_permissions,
            peer_permissions,
            participate_permissions,
            coordinator_permissions,
            trigger_permissions,
            ui_permissions,
            hook_permissions,
            file_permissions,
            secrets,
            capabilities,
            disclosures,
            feedback_secrets,
            created_at,
            expires_at,
            revoked_at,
            bootstrap,
            succeeded_by,
        } = self.clone();
        CredentialInfo {
            id,
            principal,
            label,
            permissions,
            scope,
            plan_permissions,
            memory_permissions,
            device_permissions,
            device,
            mobile_permissions,
            peer_permissions,
            participate_permissions,
            coordinator_permissions,
            trigger_permissions,
            ui_permissions,
            hook_permissions,
            file_permissions,
            secrets,
            capabilities,
            disclosures,
            feedback_secrets,
            created_at,
            expires_at,
            revoked_at,
            bootstrap,
            succeeded_by,
        }
    }
}

/// A record as it may be shown: everything but the hash.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialInfo {
    pub id: String,
    pub principal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub permissions: Vec<Permission>,
    pub scope: ResourceScope,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_permissions: Option<Vec<Permission>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_permissions: Option<Vec<Permission>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_permissions: Option<Vec<Permission>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceBinding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mobile_permissions: Option<Vec<MobilePermission>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_permissions: Option<Vec<Permission>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub participate_permissions: Option<Vec<Permission>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator_permissions: Option<Vec<Permission>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_permissions: Option<Vec<Permission>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ui_permissions: Option<Vec<Permission>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hook_permissions: Option<Vec<Permission>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_permissions: Option<Vec<Permission>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secrets: Option<SecretGrant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<CapabilityGrant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disclosures: Option<DisclosureGrant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feedback_secrets: Option<FeedbackSecretGrant>,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bootstrap: Option<True>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub succeeded_by: Option<String>,
}

#[derive(Deserialize)]
struct CredentialFile {
    credentials: Vec<CredentialRecord>,
}

fn parse_file(text: &str) -> Result<Vec<CredentialRecord>> {
    let value = orrery_js::json::parse(text).map_err(OrreryError::foreign)?;
    let value = CREDENTIAL_FILE_SCHEMA.parse(&value)?;
    let file: CredentialFile = orrery_js::json::from_value(value).map_err(OrreryError::foreign)?;
    Ok(file.credentials)
}

/// `Schema.parse(grant)`: what its type does not say of a grant, such as the form of a digest.
fn checked<T: Serialize>(schema: &Schema, grant: Option<&T>) -> Result<()> {
    grant.map_or(Ok(()), |grant| {
        schema.parse(&orrery_js::json::to_value(grant)).map(drop)
    })
}

/// Why a credential was refused - for the audit log only. Every one of these is the same
/// `AUTH_INVALID` on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialFailure {
    Malformed,
    Unknown,
    Mismatch,
    Expired,
    Revoked,
    Unavailable,
}

impl CredentialFailure {
    pub fn as_str(self) -> &'static str {
        match self {
            CredentialFailure::Malformed => "malformed",
            CredentialFailure::Unknown => "unknown",
            CredentialFailure::Mismatch => "mismatch",
            CredentialFailure::Expired => "expired",
            CredentialFailure::Revoked => "revoked",
            CredentialFailure::Unavailable => "unavailable",
        }
    }
}

/// `{ ok: false }`: why, and which credential was named, if one was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialRefusal {
    pub reason: CredentialFailure,
    pub credential_id: Option<String>,
}

pub type CredentialCheck = std::result::Result<Principal, CredentialRefusal>;

fn refused(reason: CredentialFailure, id: &str) -> CredentialCheck {
    Err(CredentialRefusal {
        reason,
        credential_id: Some(id.to_owned()),
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct IssueOptions {
    pub principal: String,
    pub label: Option<String>,
    /// A preset, expanded into the record; or give `permissions` and `scope` explicitly.
    pub preset: Option<PresetName>,
    pub permissions: Option<Vec<Permission>>,
    pub scope: Option<ResourceScope>,
    /// The secret references it may use (#336); a preset's grant when not given.
    pub secrets: Option<SecretGrant>,
    /// The catalog capabilities its runs may be given (#337); a preset's grant when not given.
    pub capabilities: Option<CapabilityGrant>,
    /// What its runs may disclose to a plain-rule review judge (#701). Never from a preset.
    pub disclosures: Option<DisclosureGrant>,
    /// The feedback-trigger tokens it may have read (#1852). Never from a preset.
    pub feedback_secrets: Option<FeedbackSecretGrant>,
    /// An absolute expiry, in milliseconds since the epoch; or `ttl_ms` from now. Neither means it
    /// lasts until revoked.
    pub expires_at: Option<i64>,
    pub ttl_ms: Option<i64>,
    pub bootstrap: bool,
    /// A device credential (#472): bound to this enrollment, holding `mobile_permissions` and no
    /// `permissions`, secrets, capabilities or disclosures. It must expire.
    pub device: Option<DeviceBinding>,
    pub mobile_permissions: Option<Vec<MobilePermission>>,
}

/// `rotate`'s expiry: absolute, or from now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Expiry {
    pub expires_at: Option<i64>,
    pub ttl_ms: Option<i64>,
}

/// A new credential. The token is shown once and is not recoverable afterwards.
#[derive(Clone, PartialEq)]
pub struct Issued {
    pub token: String,
    pub credential: CredentialInfo,
}

impl fmt::Debug for Issued {
    // The token never reaches a log or a failed test's output.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Issued")
            .field("credential", &self.credential)
            .finish_non_exhaustive()
    }
}

/// The credentials as an issuing transaction holds them, after its reload (`CredentialStore::issue_guarded`).
pub struct HeldCredentials<'a>(&'a CredentialStore);

impl HeldCredentials<'_> {
    /// As `CredentialStore::current`, over the transaction's records.
    pub fn current(&self, credential_id: &str) -> CredentialCheck {
        self.0.held(credential_id)
    }
}

/// `CredentialError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialError(pub String);

impl fmt::Display for CredentialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CredentialError {}

fn credential_error(message: impl Into<String>) -> OrreryError {
    OrreryError::foreign(CredentialError(message.into()))
}

fn sha256(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

/// Twelve base64url characters, never starting with `-`: an id is typed as a command-line
/// argument (`orrery auth revoke <id>`), where a leading dash reads as an option.
pub fn new_credential_id() -> Result<String> {
    loop {
        let id = orrery_js::buffer::to_base64url(&private_file::random::<9>()?);
        if !id.starts_with('-') {
            return Ok(id);
        }
    }
}

/// The two halves of a token.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TokenParts<'a> {
    pub id: &'a str,
    pub secret: &'a str,
}

/// Split a token into its parts without judging it; `None` when it is not a token at all.
pub fn parse_token(token: &str) -> Option<TokenParts<'_>> {
    let (id, secret) = token.strip_prefix(TOKEN_PREFIX)?.strip_prefix('.')?.split_once('.')?;
    (base64url(id, 12) && base64url(secret, 43)).then_some(TokenParts { id, secret })
}

/// Every permission a record grants: its `permissions`, its plan grants beside a plan list, and
/// its memory and device administration grants on an unrestricted scope. A device's record
/// grants none, whatever it lists.
///
/// A stored peer grant (`peerPermissions`, #373) counts only while `peer-collaboration` is on: with
/// the flag off it is dormant, never live, whatever the record holds. The workspace file grant
/// (`filePermissions`, #2539) likewise, with `remote-files`.
pub fn granted_permissions(record: &CredentialRecord) -> Vec<Permission> {
    if record.device.is_some() {
        return Vec::new();
    }
    // A grant kept apart is not read from `permissions`, where only a hand-edited file has it.
    let apart = |p: &Permission| {
        [
            MEMORY_PERMISSIONS,
            DEVICE_ADMIN_PERMISSIONS,
            COORDINATOR_PERMISSIONS,
            TRIGGER_PERMISSIONS,
            UI_PERMISSIONS,
            HOOK_PERMISSIONS,
            PEER_PERMISSIONS,
            PEER_PARTICIPATE_PERMISSIONS,
            FILE_PERMISSIONS,
        ]
        .iter()
        .any(|group| group.contains(p))
    };
    let whole = is_unrestricted(&record.scope);
    let mut granted: Vec<Permission> = record.permissions.iter().copied().filter(|p| !apart(p)).collect();
    for (counts, held) in [
        (plans_restricted(&record.scope), &record.plan_permissions),
        (whole, &record.memory_permissions),
        (whole, &record.device_permissions),
        (whole, &record.coordinator_permissions),
        (whole, &record.trigger_permissions),
        (true, &record.ui_permissions),
        (whole, &record.hook_permissions),
        (feature_enabled(PEER_COLLABORATION_FLAG), &record.peer_permissions),
        (peer_participation_enabled(), &record.participate_permissions),
        (feature_enabled(REMOTE_FILES_FLAG), &record.file_permissions),
    ] {
        if let (true, Some(held)) = (counts, held) {
            granted.extend(held);
        }
    }
    granted
}

/// A device record's mobile grants; none for any other record.
pub fn granted_mobile_permissions(record: &CredentialRecord) -> Vec<MobilePermission> {
    match (&record.device, &record.mobile_permissions) {
        (Some(_), Some(held)) => unique(held),
        _ => Vec::new(),
    }
}

/// `new Date(at).toISOString()`, which throws for a time no date has: written as text that is not a
/// date, it would be an expiry that never comes.
fn expiry(at: i64) -> Result<String> {
    let reached = -orrery_js::date::MAX_TIME..=orrery_js::date::MAX_TIME;
    if !reached.contains(&at) {
        return Err(OrreryError::plain("Invalid time value"));
    }
    Ok(orrery_js::date::to_iso_string(at))
}

/// `[...new Set(items)]`.
fn unique<T: Copy + Eq + std::hash::Hash>(items: &[T]) -> Vec<T> {
    items.iter().copied().collect::<IndexSet<T>>().into_iter().collect()
}

fn joined(permissions: &[Permission]) -> String {
    permissions.iter().map(|p| p.as_str()).collect::<Vec<_>>().join(", ")
}

/// Rotation's: stored peer and file grants copied verbatim from the credential it replaces, never
/// re-checked against the flag and never newly issued (see `rotate`).
#[derive(Default)]
struct Carried {
    peer_permissions: Option<Vec<Permission>>,
    participate_permissions: Option<Vec<Permission>>,
    file_permissions: Option<Vec<Permission>>,
}

pub struct CredentialStore {
    /// The credentials file. Absent keeps credentials in memory - for tests and embedders.
    file: Option<PathBuf>,
    clock: Rc<dyn Clock>,
    records: RefCell<Vec<CredentialRecord>>,
    /// The file's identity when last read: re-read when it moves.
    seen: RefCell<Option<String>>,
    /// Set when the file could not be read or parsed: everything is refused until it can be.
    broken: Cell<bool>,
    /// Keys the workspace proof of an id this store does not hold (`link_proof`). Never leaves it.
    unheld: [u8; 32],
}

impl CredentialStore {
    /// Credentials kept in memory.
    pub fn in_memory() -> Result<Self> {
        Self::with(None, system_clock())
    }

    pub fn open(file: impl Into<PathBuf>) -> Result<Self> {
        Self::with(Some(file.into()), system_clock())
    }

    pub fn with(file: Option<PathBuf>, clock: Rc<dyn Clock>) -> Result<Self> {
        let store = CredentialStore {
            file,
            clock,
            records: RefCell::default(),
            seen: RefCell::default(),
            broken: Cell::new(false),
            unheld: private_file::random()?,
        };
        // A malformed file at startup is a configuration error, not a quiet empty store.
        store.read_again()?;
        Ok(store)
    }

    /// Issue a credential. The token is returned once and is not recoverable afterwards.
    pub async fn issue(&self, opts: IssueOptions) -> Result<Issued> {
        self.issue_guarded(opts, |_, opts| Ok(opts)).await
    }

    /// `issue`, with `guard` deciding inside the write's transaction: under the credentials lock,
    /// after the file is reloaded and before anything is persisted. It reads the credentials as
    /// that transaction holds them and returns the options to issue with (narrowed, say an earlier
    /// expiry), or fails to refuse; refused, nothing is written and its error is the call's. A
    /// revocation or narrowing that another writer made while this call waited for the lock is
    /// therefore seen.
    pub async fn issue_guarded(
        &self,
        opts: IssueOptions,
        guard: impl FnOnce(&HeldCredentials<'_>, IssueOptions) -> Result<IssueOptions>,
    ) -> Result<Issued> {
        self.mutate(
            || self.create(guard(&HeldCredentials(self), opts)?, Carried::default()),
            |_| Ok(()),
        )
        .await
    }

    fn create(&self, opts: IssueOptions, carried: Carried) -> Result<Issued> {
        if !principal_name(&opts.principal) {
            return Err(credential_error(
                "a principal is 1-64 letters, digits and . _ @ -, starting with a letter or digit",
            ));
        }
        let permissions = unique(&match (&opts.permissions, opts.preset) {
            (Some(permissions), _) => permissions.clone(),
            (None, Some(preset)) => preset_permissions(preset),
            (None, None) => Vec::new(),
        });
        let scope = opts.scope.or_else(|| opts.preset.map(PresetName::scope));
        let secrets = opts.secrets.or_else(|| opts.preset.and_then(PresetName::secrets));
        let capabilities = opts
            .capabilities
            .or_else(|| opts.preset.and_then(PresetName::capabilities));
        // Never from a preset: a disclosure is granted only by naming it.
        let disclosures = opts.disclosures;
        let feedback_secrets = opts.feedback_secrets;
        let Some(scope) = scope else {
            return Err(credential_error("a credential needs a preset or an explicit scope"));
        };
        let mobile = unique(opts.mobile_permissions.as_deref().unwrap_or_default());
        let device = opts.device;
        if let Some(device) = &device {
            checked(&DEVICE_BINDING_SCHEMA, Some(device))?;
            // A device credential is only ever what the mobile table lets it be.
            if opts.preset.is_some()
                || !permissions.is_empty()
                || secrets.is_some()
                || capabilities.is_some()
                || disclosures.is_some()
            {
                return Err(credential_error("a device credential holds mobile grants only"));
            }
            if mobile.is_empty() {
                return Err(credential_error("a device credential needs at least one mobile grant"));
            }
            if opts.bootstrap {
                return Err(credential_error("a device credential is never a bootstrap credential"));
            }
            if opts.expires_at.is_none() && opts.ttl_ms.is_none() {
                return Err(credential_error("a device credential must expire"));
            }
        } else {
            if !mobile.is_empty() {
                return Err(credential_error("mobile grants belong to a device credential"));
            }
            if permissions.is_empty() {
                return Err(credential_error("a credential needs at least one permission"));
            }
        }
        checked(&RESOURCE_SCOPE_SCHEMA, Some(&scope))?;
        let planned = plans_restricted(&scope);
        if !is_unrestricted(&scope) {
            // A scope that names its plans may hold the plan grants, for those plans only (#366).
            let wide = |p: &Permission| WORKSPACE_PERMISSIONS.contains(p) && !(planned && PLAN_PERMISSIONS.contains(p));
            let wide: Vec<_> = permissions.iter().copied().filter(wide).collect();
            if !wide.is_empty() {
                return Err(credential_error(format!(
                    "{} cover the whole workspace and cannot be granted to a restricted scope",
                    joined(&wide)
                )));
            }
        }
        let expires_at = opts
            .expires_at
            .or_else(|| opts.ttl_ms.map(|ttl| self.clock.now().saturating_add(ttl)));
        let of = |group: &[Permission]| {
            permissions
                .iter()
                .copied()
                .filter(|p| group.contains(p))
                .collect::<Vec<_>>()
        };
        // Stored apart from `permissions` so an older reader fails closed (see `plan_permissions`).
        let plan_grants = if planned { of(PLAN_PERMISSIONS) } else { Vec::new() };
        // Memory grants likewise, so a release from before them still reads the file (#1395).
        let memory_grants = of(MEMORY_PERMISSIONS);
        // And device administration's grant, for the same reason (#472).
        let device_grants = of(DEVICE_ADMIN_PERMISSIONS);
        // And the coordinator's (#1880).
        let coordinator_grants = of(COORDINATOR_PERMISSIONS);
        // And the trigger grants (#1852).
        let trigger_grants = of(TRIGGER_PERMISSIONS);
        // And the view grants (#1965).
        let ui_grants = of(UI_PERMISSIONS);
        // And the hooks grant (#1934).
        let hook_grants = of(HOOK_PERMISSIONS);
        // And the peer grant (#373). A new one is refused while its flag is off, whichever way it was
        // asked for (a preset, `--peers`, `--permission peers.use`, an embedder's `issue`), so no
        // credential acquires a dormant grant that a later enable would make live.
        let mut peer_grants = of(PEER_PERMISSIONS);
        if !peer_grants.is_empty() && !feature_enabled(PEER_COLLABORATION_FLAG) {
            return Err(credential_error(format!(
                "{} is experimental and off here (it needs {}); it cannot be granted",
                joined(&peer_grants),
                feature_turn_on(PEER_COLLABORATION_FLAG)
            )));
        }
        peer_grants.extend(carried.peer_permissions.unwrap_or_default());
        let peer_grants = unique(&peer_grants);
        // And principal participation's (#1890), on the same terms, under both of its flags.
        let mut participate_grants = of(PEER_PARTICIPATE_PERMISSIONS);
        if !participate_grants.is_empty() && !peer_participation_enabled() {
            return Err(credential_error(format!(
                "{} is experimental and off here (it needs the experimental 'peer-collaboration' and 'coordinator' flags both on); it cannot be granted",
                joined(&participate_grants)
            )));
        }
        participate_grants.extend(carried.participate_permissions.unwrap_or_default());
        let participate_grants = unique(&participate_grants);
        // And the workspace file grant (#2539), refused while its flag is off like the peer grant.
        let mut file_grants = of(FILE_PERMISSIONS);
        if !file_grants.is_empty() && !feature_enabled(REMOTE_FILES_FLAG) {
            return Err(credential_error(format!(
                "{} is incubating and off here (it needs {}); it cannot be granted",
                joined(&file_grants),
                feature_turn_on(REMOTE_FILES_FLAG)
            )));
        }
        file_grants.extend(carried.file_permissions.unwrap_or_default());
        let file_grants = unique(&file_grants);
        let apart = [
            &plan_grants,
            &memory_grants,
            &device_grants,
            &coordinator_grants,
            &trigger_grants,
            &ui_grants,
            &hook_grants,
            &peer_grants,
            &participate_grants,
            &file_grants,
        ];
        let stored = permissions
            .iter()
            .copied()
            .filter(|p| !apart.iter().any(|group| group.contains(p)))
            .collect();
        let some = |grants: Vec<Permission>| (!grants.is_empty()).then_some(grants);
        checked(&SECRET_GRANT_SCHEMA, secrets.as_ref())?;
        checked(&CAPABILITY_GRANT_SCHEMA, capabilities.as_ref())?;
        checked(&DISCLOSURE_GRANT_SCHEMA, disclosures.as_ref())?;
        checked(&FEEDBACK_SECRET_GRANT_SCHEMA, feedback_secrets.as_ref())?;

        let id = new_credential_id()?;
        let secret = orrery_js::buffer::to_base64url(&private_file::random::<32>()?);
        let record = CredentialRecord {
            id: id.clone(),
            principal: opts.principal,
            label: opts.label.filter(|label| !label.is_empty()),
            secret_sha256: orrery_js::buffer::to_hex(&sha256(&secret)),
            permissions: stored,
            scope,
            plan_permissions: some(plan_grants),
            memory_permissions: some(memory_grants),
            device_permissions: some(device_grants),
            mobile_permissions: device.is_some().then_some(mobile),
            device,
            peer_permissions: some(peer_grants),
            participate_permissions: some(participate_grants),
            coordinator_permissions: some(coordinator_grants),
            trigger_permissions: some(trigger_grants),
            ui_permissions: some(ui_grants),
            hook_permissions: some(hook_grants),
            file_permissions: some(file_grants),
            secrets,
            capabilities,
            disclosures,
            feedback_secrets,
            created_at: self.clock.iso_now(),
            expires_at: expires_at.map(expiry).transpose()?,
            revoked_at: None,
            bootstrap: opts.bootstrap.then_some(True),
            succeeded_by: None,
        };
        let credential = record.info();
        self.records.borrow_mut().push(record);
        Ok(Issued {
            token: format!("{TOKEN_PREFIX}.{id}.{secret}"),
            credential,
        })
    }

    /// Mark a credential revoked. False when there was no such live credential.
    pub async fn revoke(&self, id: &str) -> Result<bool> {
        self.mutate(|| Ok(self.mark_revoked(id) || self.end_line(id)), |_| Ok(()))
            .await
    }

    /// Nothing granted under `id` carries on from here. False when nothing did.
    fn end_line(&self, id: &str) -> bool {
        let mut records = self.records.borrow_mut();
        let record = records.iter_mut().find(|r| r.id == id);
        record.is_some_and(|record| record.succeeded_by.take().is_some())
    }

    fn mark_revoked(&self, id: &str) -> bool {
        let at = self.clock.iso_now();
        let mut changed = false;
        for record in self.records.borrow_mut().iter_mut() {
            if record.id == id && !record.revoked() {
                record.revoked_at = Some(at.clone());
                changed = true;
            }
        }
        changed
    }

    /// Add or remove a live device credential's `mobile.command` grant (#476), leaving its secret,
    /// scope, expiry and every other grant as they are. Only `devices.setPolicy` and `devices.setMode`
    /// call it, after the enrollment's policy is written. False when there is no such live device credential.
    pub async fn set_device_command_grant(&self, id: &str, granted: bool) -> Result<bool> {
        let change = || {
            let mut changed = false;
            for record in self.records.borrow_mut().iter_mut() {
                if record.id != id || record.revoked() || record.device.is_none() {
                    continue;
                }
                let mut next = granted_mobile_permissions(record);
                next.retain(|p| *p != MobilePermission::Command);
                if granted {
                    next.push(MobilePermission::Command);
                }
                if next.is_empty() {
                    continue;
                }
                record.mobile_permissions = Some(next);
                changed = true;
            }
            Ok(changed)
        };
        self.mutate(change, |_| Ok(())).await
    }

    /// A new secret for the same principal and grants; the old credential is revoked.
    ///
    /// A stored peer grant (`peerPermissions`, and `participatePermissions`, #1890) and file grant
    /// (`filePermissions`, #2539) is copied verbatim, whatever the flags say now: it was authorized
    /// when it was issued, rotation is not a new issuance, and `granted_permissions` keeps it dormant
    /// while the flag is off. A record without one (an older format included) gets none.
    pub async fn rotate(&self, id: &str, expiry: Expiry) -> Result<Issued> {
        let change = || {
            let old = self
                .records
                .borrow()
                .iter()
                .find(|r| r.id == id && !r.revoked())
                .cloned();
            let Some(old) = old else {
                return Err(credential_error(format!("no live credential {id}")));
            };
            let mut permissions = granted_permissions(&old);
            permissions.retain(|p| {
                ![PEER_PERMISSIONS, PEER_PARTICIPATE_PERMISSIONS, FILE_PERMISSIONS]
                    .iter()
                    .any(|group| group.contains(p))
            });
            let issued = self.create(
                IssueOptions {
                    principal: old.principal.clone(),
                    label: old.label.clone(),
                    preset: None,
                    permissions: Some(permissions),
                    scope: Some(old.scope.clone()),
                    secrets: old.secrets.clone(),
                    capabilities: old.capabilities.clone(),
                    disclosures: old.disclosures.clone(),
                    feedback_secrets: old.feedback_secrets.clone(),
                    expires_at: expiry.expires_at,
                    ttl_ms: expiry.ttl_ms,
                    bootstrap: old.bootstrap.is_some(),
                    mobile_permissions: old.device.is_some().then(|| granted_mobile_permissions(&old)),
                    device: old.device.clone(),
                },
                Carried {
                    peer_permissions: old.peer_permissions,
                    participate_permissions: old.participate_permissions,
                    file_permissions: old.file_permissions,
                },
            )?;
            self.mark_revoked(id);
            Ok(issued)
        };
        self.mutate(change, |_| Ok(())).await
    }

    /// Replace all bootstrap credentials and publish the matching token under the same lock. Returns
    /// the new credential's id.
    pub async fn bootstrap(&self, opts: IssueOptions, token_file: &Path) -> Result<String> {
        let change = || {
            let replaced: Vec<String> = self
                .records
                .borrow()
                .iter()
                .filter(|r| r.bootstrap.is_some() && !r.revoked())
                .map(|r| r.id.clone())
                .collect();
            for id in &replaced {
                self.mark_revoked(id);
            }
            let issued = self.create(
                IssueOptions {
                    bootstrap: true,
                    ..opts
                },
                Carried::default(),
            )?;
            for record in self.records.borrow_mut().iter_mut() {
                if replaced.contains(&record.id) && record.principal == issued.credential.principal {
                    record.succeeded_by = Some(issued.credential.id.clone());
                }
            }
            Ok(issued)
        };
        let publish = |issued: &Issued| write_private_file(token_file, &format!("{}\n", issued.token));
        Ok(self.mutate(change, publish).await?.credential.id)
    }

    /// Lock covers reload, mutation, persistence and bootstrap publication across all writers.
    async fn mutate<T>(&self, change: impl FnOnce() -> Result<T>, publish: impl FnOnce(&T) -> Result<()>) -> Result<T> {
        let transaction = || {
            self.seen.take();
            self.reload();
            if self.broken.get() {
                return Err(credential_error(
                    "the credentials file cannot be read; fix or remove it first",
                ));
            }
            let previous = self.records.borrow().clone();
            let result = change().and_then(|result| {
                self.persist()?;
                publish(&result)?;
                Ok(result)
            });
            if result.is_err() {
                // Do not let a failed write become an in-memory authority change.
                self.records.replace(previous);
                self.seen.take();
                self.reload();
            }
            result
        };
        let Some(file) = &self.file else { return transaction() };
        private_file::create_parent(file)?;
        private_file::locked(file, async || transaction()).await
    }

    pub fn list(&self) -> Vec<CredentialInfo> {
        self.reload();
        self.records.borrow().iter().map(CredentialRecord::info).collect()
    }

    /// Verify a presented token. Constant-time on the secret; the reason is for audit only.
    pub fn authenticate(&self, token: &str) -> CredentialCheck {
        let Some(parts) = parse_token(token) else {
            return Err(CredentialRefusal {
                reason: CredentialFailure::Malformed,
                credential_id: None,
            });
        };
        self.reload();
        if self.broken.get() {
            return refused(CredentialFailure::Unavailable, parts.id);
        }
        let records = self.records.borrow();
        let record = records.iter().find(|r| r.id == parts.id);
        // Hash the presented secret either way, so an unknown id costs what a known one does.
        let presented = sha256(parts.secret);
        let expected = record.map_or_else(
            || sha256("").to_vec(),
            |r| orrery_js::buffer::from_hex(&r.secret_sha256),
        );
        let same = bool::from(presented.as_slice().ct_eq(&expected));
        let Some(record) = record else {
            return refused(CredentialFailure::Unknown, parts.id);
        };
        if !same {
            return refused(CredentialFailure::Mismatch, parts.id);
        }
        self.check(record)
    }

    /// Re-check a credential that was verified earlier - an open socket asks this before every
    /// message and notification, so a revocation or expiry ends the connection's authority.
    pub fn current(&self, credential_id: &str) -> CredentialCheck {
        self.reload();
        self.held(credential_id)
    }

    /// The credential that stands for `credential_id` now (#2675): itself, or the last of the bootstrap
    /// credentials that took its place, one at each start of the daemon, for the same principal. A
    /// credential a person revoked ends the line, so the answer is then a revoked one. Only an id: what it
    /// may do is `current`'s to say, and an old token is refused as before.
    pub fn carried_on(&self, credential_id: &str) -> String {
        self.reload();
        let records = self.records.borrow();
        let find = |id: &str| records.iter().find(|r| r.id == id);
        let Some(mut record) = find(credential_id) else {
            return credential_id.to_owned();
        };
        for _ in 0..records.len() {
            let next = record.succeeded_by.as_deref().and_then(find);
            let Some(next) = next.filter(|next| {
                record.bootstrap.is_some() && next.bootstrap.is_some() && next.principal == record.principal
            }) else {
                break;
            };
            record = next;
        }
        record.id.clone()
    }

    /// `current` over the records as last read, without reading the file again: for a transaction's guard.
    fn held(&self, credential_id: &str) -> CredentialCheck {
        if self.broken.get() {
            return refused(CredentialFailure::Unavailable, credential_id);
        }
        match self.records.borrow().iter().find(|r| r.id == credential_id) {
            Some(record) => self.check(record),
            None => refused(CredentialFailure::Unknown, credential_id),
        }
    }

    fn check(&self, record: &CredentialRecord) -> CredentialCheck {
        if record.revoked() {
            return refused(CredentialFailure::Revoked, &record.id);
        }
        // An expiry that is not a date compares false, as `NaN <= now` does.
        let expired = |at: &String| orrery_js::date::parse(at).is_some_and(|at| at <= self.clock.now());
        if record.expires_at.as_ref().is_some_and(expired) {
            return refused(CredentialFailure::Expired, &record.id);
        }
        Ok(Principal {
            id: record.principal.clone(),
            kind: PrincipalKind::Credential,
            credential_id: Some(record.id.clone()),
            permissions: granted_permissions(record).into_iter().collect(),
            scope: record.scope.clone(),
            secrets: record.secrets.clone(),
            capabilities: record.capabilities.clone(),
            disclosures: record.disclosures.clone(),
            feedback_secrets: record.feedback_secrets.clone(),
            expires_at: record.expires_at.clone(),
            device: record.device.clone(),
            mobile_permissions: record
                .device
                .is_some()
                .then(|| granted_mobile_permissions(record).into_iter().collect()),
        })
    }

    /// Every principal record `principal_id` holds right now: its credentials that are neither
    /// revoked nor expired, re-read from the file. Empty when the file cannot be read. A device's
    /// credential is left out: it acts as its human principal on the mobile surface only, and
    /// never lends that principal a scope or a grant anywhere else.
    pub fn current_for_principal(&self, principal_id: &str) -> Vec<Principal> {
        self.reload();
        if self.broken.get() {
            return Vec::new();
        }
        let records = self.records.borrow();
        records
            .iter()
            .filter(|r| r.principal == principal_id && r.device.is_none())
            .filter_map(|r| self.check(r).ok())
            .collect()
    }

    fn reload(&self) {
        // The failure is kept in `broken`, where every reader looks.
        let _ = self.read_again();
    }

    fn read_again(&self) -> Result<()> {
        let Some(file) = &self.file else { return Ok(()) };
        let stamp = match private_file::stat(file) {
            Ok(stat) => private_file::stamp(&stat),
            Err(error) if error.errno() == Some("ENOENT") => {
                // No file is an empty store, not a broken one: nothing has been issued yet.
                self.records.borrow_mut().clear();
                self.seen.replace(Some("absent".to_owned()));
                self.broken.set(false);
                return Ok(());
            }
            Err(error) => {
                self.broken.set(true);
                return Err(credential_error(format!(
                    "cannot read the credentials file: {}",
                    error.message()
                )));
            }
        };
        if self.seen.borrow().as_ref() == Some(&stamp) && !self.broken.get() {
            return Ok(());
        }
        let parsed = private_file::read(file).and_then(|text| parse_file(&text));
        match parsed {
            Ok(records) => {
                self.records.replace(records);
                self.seen.replace(Some(stamp));
                self.broken.set(false);
                Ok(())
            }
            Err(error) => {
                self.broken.set(true);
                self.seen.take();
                // The message names the file and the problem; it can never contain a secret, which the
                // file does not hold.
                Err(credential_error(format!(
                    "the credentials file {} is not valid: {}. Put a good copy of it back. Without one, delete it: the daemon then makes a new token of its own, and every other login and every paired device has to be set up again",
                    file.display(),
                    error.message()
                )))
            }
        }
    }

    fn persist(&self) -> Result<()> {
        let Some(file) = &self.file else { return Ok(()) };
        let text = {
            let records = self.records.borrow();
            let records = orrery_js::json::to_value(&*records);
            orrery_js::json::stringify_indent(&json!({ "version": 1, "credentials": records }), 2)
        };
        write_private_file(file, &format!("{text}\n"))?;
        self.seen.replace(Some(private_file::stamp(&private_file::stat(file)?)));
        Ok(())
    }
}

impl LinkProver for CredentialStore {
    /// The workspace proof for one of this store's credentials (#2011, link_proof.rs): an HMAC over
    /// the id, the asker's nonce and `workspace_id`, keyed with the record's secret hash, which the
    /// credential's holder can compute and compare. The hash itself is never returned. A revoked
    /// or expired record still proves: holding it is what is proven, not that it is usable. An id
    /// this store does not hold, or a file it cannot read, is answered under a key of its own, so
    /// the answer does not say whether a credential exists.
    fn link_proof(&self, credential_id: &str, nonce: &str, workspace_id: &str) -> String {
        self.reload();
        let records = self.records.borrow();
        let record = if self.broken.get() {
            None
        } else {
            records.iter().find(|r| r.id == credential_id)
        };
        let key = record.map_or_else(
            || self.unheld.to_vec(),
            |r| orrery_js::buffer::from_hex(&r.secret_sha256),
        );
        link_proof(
            &key,
            LinkProofInput {
                credential_id,
                nonce,
                workspace_id,
            },
        )
    }
}
