//! Generated from packages/protocol/src/remotes.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

pub const REMOTES_LIST_METHOD: &str = "remotes.list";

pub const REMOTES_ENROLL_METHOD: &str = "remotes.enroll";

/// `remotes.binding` (#1229, `config.read`): one remote as the daemon resolves it now, with an
/// opaque `binding` over everything an enrollment of it would use (the whole `remotes\[]` entry,
/// its credential file and the public id of the credential on file there or in its enrollment,
/// the enrollment record and the pins). `remotes.enroll` with that `expect` refuses, before any
/// host is contacted or credential read, saved or issued, when the remote no longer resolves to
/// the same binding: what the person reviewed is what is enrolled. A new method name in
/// `hello.methods`: the app sends `expect` only to a daemon that lists it.
pub const REMOTES_BINDING_METHOD: &str = "remotes.binding";

/// `remotes.tailnetBinding` (#1229, protocol 2.21, `config.read`): `remotes.binding`'s answer, plus
/// the tailnet node the remote is bound to (`remotes\[].tailnet`), so a client that reads host keys
/// from its own tailnet looks up that node, never the name in `destination`. Listed in
/// `hello.methods` only with the experimental `tailnet-hosts` flag on. A remote bound to a node is
/// reviewed only through this method: `remotes.binding` refuses it (`DELEGATION_REFUSED`, reason
/// `tailnet-bound`), so a client that cannot see the binding never enrolls it, and `remotes.enroll`
/// refuses it without an `expect`.
pub const REMOTES_TAILNET_BINDING_METHOD: &str = "remotes.tailnetBinding";

/// What a remote's credential is for (#2011, protocol 2.95). `delegation` is what enrollment
/// meant before purposes, and what a request that names none means. A further purpose is one
/// more name here: `coordinator` (#1897, #1898, protocol 2.89), this workspace's coordinator
/// reaching the remote as a linked daemon, behind the incubating `coordinator` flag. Its
/// credential is always issued by the remote over the pinned ssh (the `coordinator` preset,
/// narrowed to its reads and proven read-only before it is saved), expires 90 days from issue
/// unless `expiresAt` says otherwise, and lives in its own record, so delegation's is never
/// touched. A daemon without it (before 2.89, or a 2.92-2.99 from before it landed) refuses the name
/// (the enum is closed): a client sends it only for
/// a row whose `purposes` carries `coordinator`.
pub const REMOTE_ENROLLMENT_PURPOSES: &[&str] = &["delegation", "dashboard", "coordinator"];

/// The workspace proof (#2011, protocol 2.95): how a daemon that holds a credential on another
/// daemon learns, before it sends that credential, that the daemon answering is the workspace
/// that issued it.
///
/// `POST /link/proof` on the daemon's own listener, with two headers and no body: the
/// credential's public id and a nonce the asker just drew. The answer is
/// `{ "proof": \<HMAC-SHA256, base64url> }`, keyed with what the daemon keeps of the credential
/// (the SHA-256 of its secret half, which the holder can compute and nobody else has) over
/// `LINK_PROOF_CONTEXT`, the credential id, the nonce and the daemon's own workspace id, joined
/// by newlines. The asker computes the same value for the workspace it enrolled and compares.
///
/// The request carries no credential and the answer says nothing readable: not the workspace id,
/// and not whether the credential exists (an id the daemon does not hold is answered with a
/// value under a key drawn at start-up, which looks the same). A daemon answers it only with the
/// experimental `daemon-dashboard` flag on, in token mode, on its TCP listener; anywhere else the
/// path is not found, as on every daemon before 2.95. Where it is answered, a peer that is not
/// loopback is refused with 403, and past a per-minute bound across every asker the answer is 429
/// (`RATE_LIMITED`, with `Retry-After`); neither reads the daemon's credentials. It is not a method and is in no
/// `hello.methods`: the asker has no credentialed answer to read yet.
pub const LINK_PROOF_PATH: &str = "/link/proof";

pub const LINK_PROOF_CREDENTIAL_HEADER: &str = "orrery-link-credential";

pub const LINK_PROOF_NONCE_HEADER: &str = "orrery-link-nonce";

/// The first line of what the proof is computed over. Another use of the key never signs it.
pub const LINK_PROOF_CONTEXT: &str = "orrery-link-proof-v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotesBindingParams {
    pub id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotesListParams {}

/// What a remote's enrollment record says, as far as the daemon could read it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RemoteEnrollmentView {
    None(RemoteEnrollmentViewNone),
    Unreadable(RemoteEnrollmentViewUnreadable),
    Enrolled(RemoteEnrollmentViewEnrolled),
}

impl<'de> Deserialize<'de> for RemoteEnrollmentView {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("none") => types::read(value).map(Self::None),
            Some("unreadable") => types::read(value).map(Self::Unreadable),
            Some("enrolled") => types::read(value).map(Self::Enrolled),
            _ => Err(types::unknown_tag("RemoteEnrollmentView", "state", &value)),
        }
    }
}

impl RemoteEnrollmentView {
    pub fn state(&self) -> &'static str {
        match self {
            Self::None(_) => "none",
            Self::Unreadable(_) => "unreadable",
            Self::Enrolled(_) => "enrolled",
        }
    }
}

impl From<RemoteEnrollmentViewNone> for RemoteEnrollmentView {
    fn from(value: RemoteEnrollmentViewNone) -> Self {
        Self::None(value)
    }
}

impl From<RemoteEnrollmentViewUnreadable> for RemoteEnrollmentView {
    fn from(value: RemoteEnrollmentViewUnreadable) -> Self {
        Self::Unreadable(value)
    }
}

impl From<RemoteEnrollmentViewEnrolled> for RemoteEnrollmentView {
    fn from(value: RemoteEnrollmentViewEnrolled) -> Self {
        Self::Enrolled(value)
    }
}

orrery_schema::string_enum! {
    pub enum RemoteEnrollmentPurpose {
        Delegation = "delegation",
        Dashboard = "dashboard",
        Coordinator = "coordinator",
    }
}

/// What a remote's enrollment for a purpose other than delegation says (#2011): the credential's
/// public id and when it expires, never a token. Not strict, so a later field is dropped by a
/// client that does not know it instead of failing the row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RemotePurposeEnrollmentView {
    None(RemotePurposeEnrollmentViewNone),
    Unreadable(RemotePurposeEnrollmentViewUnreadable),
    Enrolled(RemotePurposeEnrollmentViewEnrolled),
}

impl<'de> Deserialize<'de> for RemotePurposeEnrollmentView {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("none") => types::read(value).map(Self::None),
            Some("unreadable") => types::read(value).map(Self::Unreadable),
            Some("enrolled") => types::read(value).map(Self::Enrolled),
            _ => Err(types::unknown_tag("RemotePurposeEnrollmentView", "state", &value)),
        }
    }
}

impl RemotePurposeEnrollmentView {
    pub fn state(&self) -> &'static str {
        match self {
            Self::None(_) => "none",
            Self::Unreadable(_) => "unreadable",
            Self::Enrolled(_) => "enrolled",
        }
    }
}

impl From<RemotePurposeEnrollmentViewNone> for RemotePurposeEnrollmentView {
    fn from(value: RemotePurposeEnrollmentViewNone) -> Self {
        Self::None(value)
    }
}

impl From<RemotePurposeEnrollmentViewUnreadable> for RemotePurposeEnrollmentView {
    fn from(value: RemotePurposeEnrollmentViewUnreadable) -> Self {
        Self::Unreadable(value)
    }
}

impl From<RemotePurposeEnrollmentViewEnrolled> for RemotePurposeEnrollmentView {
    fn from(value: RemotePurposeEnrollmentViewEnrolled) -> Self {
        Self::Enrolled(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkProofResult {
    pub proof: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteView {
    pub id: String,
    pub name: String,
    /// `user@host` as configured.
    pub destination: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_port: Option<i64>,
    /// The jump host's destination, when the route has one: its key is pinned too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jump: Option<String>,
    /// The workflows this configuration's agents delegate to the remote, sorted.
    pub workflows: Vec<String>,
    /// The fingerprints pinned for the server and, with a jump host, for it.
    pub pinned: Vec<String>,
    pub jump_pinned: Vec<String>,
    /// Whether a credential file is saved at the configured path (never its contents).
    pub credential_saved: bool,
    pub enrollment: RemoteEnrollmentView,
    /// The remote's enrollment for each purpose other than delegation that this daemon can enroll
    /// (#2011, protocol 2.95), by purpose name: `dashboard` with the experimental `daemon-dashboard`
    /// flag on, and `coordinator` (#1898, protocol 2.89) with the incubating `coordinator` flag on.
    /// Absent when the daemon offers none, which is every daemon with both flags off, so such a row
    /// is what it was before 2.95. A client offers coordinator enrollment only for a row that
    /// carries `coordinator` here, never by the minor. A record keyed by name: a purpose added later
    /// arrives as one more key, which a client that does not know it leaves alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purposes: Option<IndexMap<String, RemotePurposeEnrollmentView>>,
}

impl RemoteView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        name: String,
        destination: String,
        workflows: Vec<String>,
        pinned: Vec<String>,
        jump_pinned: Vec<String>,
        credential_saved: bool,
        enrollment: RemoteEnrollmentView,
    ) -> Self {
        Self {
            id,
            name,
            destination,
            ssh_port: None,
            jump: None,
            workflows,
            pinned,
            jump_pinned,
            credential_saved,
            enrollment,
            purposes: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemotesListResult {
    pub remotes: Vec<RemoteView>,
    /// Whether this daemon can have the remote issue the credential during enrollment. False
    /// on Windows, which cannot order the files it writes across a power loss: there enrollment
    /// takes a credential issued on the remote (`orrery auth issue \<name> --preset client`).
    pub can_issue: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemotesEnrollParams {
    /// The `remotes\[].id` to enroll. Named `id` so the audit record names it.
    pub id: String,
    /// The server's fingerprints, from a source already trusted. Needed while nothing is pinned.
    pub host_keys: Vec<String>,
    /// The same for the jump host.
    pub jump_host_keys: Vec<String>,
    /// A credential the remote issued (`orrery auth issue \<name> --preset client --json`, as the
    /// bare token or that JSON). Saved at the remote's configured credential path, readable only
    /// by this user, then proved. Without one, the remote issues it over the verified ssh.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// Have the remote issue a new credential even when the one issued earlier still serves.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotate: Option<bool>,
    /// The `binding` `remotes.binding` answered for the remote the person reviewed (#1229). When
    /// the remote now resolves to another binding, enrollment refuses (`DELEGATION_REFUSED`,
    /// `details.reason` `remote-changed`) with nothing contacted, saved or issued. Sent only to
    /// a daemon that lists `remotes.binding`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expect: Option<String>,
    /// What the credential is for (#2011, protocol 2.95). Left out: `delegation`. A daemon from
    /// before 2.95 refuses the key (these params are strict), so it never enrolls for delegation
    /// what was asked for another purpose. `dashboard` needs the daemon's experimental
    /// `daemon-dashboard` flag, and its credential is always issued by the remote (the `dashboard`
    /// preset, read-only, with an expiry): `credential` is refused with it. Enrolling again
    /// before the expiry renews it; `rotate` replaces it at once. `coordinator` (#1898, 2.89) is
    /// on the same terms behind the incubating `coordinator` flag, with the `coordinator` preset;
    /// a daemon without it refuses the name, so a client sends it only for a row whose `purposes`
    /// carries `coordinator`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<RemoteEnrollmentPurpose>,
    /// When the issued credential is to expire, for a purpose whose credentials do (`dashboard`,
    /// `coordinator`).
    /// Left out: the purpose's own lifetime from now. Naming one always issues a new credential.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

impl RemotesEnrollParams {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self {
            id,
            host_keys: Vec::new(),
            jump_host_keys: Vec::new(),
            credential: None,
            rotate: None,
            expect: None,
            purpose: None,
            expires_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotesEnrollResult {
    pub remote: RemoteView,
    /// Things left to tidy by hand, such as a stale credential that could not be revoked.
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotesBindingResult {
    pub remote: RemoteView,
    pub binding: String,
}

/// A tailnet node binding as `remotes.tailnetBinding` reports it: the stable node ID and the name
/// that explains a refusal. The same shape as `@orrery/protocol/remote-access`'s `TailnetBinding`,
/// restated here because this module is read by the renderer, which may not load that one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteTailnet {
    pub node: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotesTailnetBindingResult {
    pub remote: RemoteView,
    pub binding: String,
    /// The node the remote is bound to; absent for a remote reached by `destination`'s host.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tailnet: Option<RemoteTailnet>,
}

impl RemotesTailnetBindingResult {
    /// The fields without a default. The others have theirs.
    pub fn new(remote: RemoteView, binding: String) -> Self {
        Self {
            remote,
            binding,
            tailnet: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct RemoteEnrollmentViewNone {}

impl Serialize for RemoteEnrollmentViewNone {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "none")?;
        map.end()
    }
}

impl RemoteEnrollmentViewNone {
    pub const STATE: &'static str = "none";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct RemoteEnrollmentViewUnreadable {}

impl Serialize for RemoteEnrollmentViewUnreadable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unreadable")?;
        map.end()
    }
}

impl RemoteEnrollmentViewUnreadable {
    pub const STATE: &'static str = "unreadable";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteEnrollmentViewEnrolled {
    /// The remote's workspace and the principal its credential answers for.
    pub workspace_id: String,
    pub principal_id: String,
    /// The credential's public id, never its secret.
    pub credential_id: String,
    pub enrolled_at: String,
    /// Whether the remote issued the credential during enrollment.
    pub issued: bool,
    /// Whether the configured route (destination, port, jump host) is the one the record was
    /// enrolled over. A changed route is refused at delegation until it is enrolled again.
    pub route_current: bool,
}

impl Serialize for RemoteEnrollmentViewEnrolled {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "enrolled")?;
        map.serialize_entry("workspaceId", &self.workspace_id)?;
        map.serialize_entry("principalId", &self.principal_id)?;
        map.serialize_entry("credentialId", &self.credential_id)?;
        map.serialize_entry("enrolledAt", &self.enrolled_at)?;
        map.serialize_entry("issued", &self.issued)?;
        map.serialize_entry("routeCurrent", &self.route_current)?;
        map.end()
    }
}

impl RemoteEnrollmentViewEnrolled {
    pub const STATE: &'static str = "enrolled";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct RemotePurposeEnrollmentViewNone {}

impl Serialize for RemotePurposeEnrollmentViewNone {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "none")?;
        map.end()
    }
}

impl RemotePurposeEnrollmentViewNone {
    pub const STATE: &'static str = "none";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct RemotePurposeEnrollmentViewUnreadable {}

impl Serialize for RemotePurposeEnrollmentViewUnreadable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unreadable")?;
        map.end()
    }
}

impl RemotePurposeEnrollmentViewUnreadable {
    pub const STATE: &'static str = "unreadable";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemotePurposeEnrollmentViewEnrolled {
    pub workspace_id: String,
    pub principal_id: String,
    /// The credential's public id, never its secret.
    pub credential_id: String,
    pub enrolled_at: String,
    /// When the credential expires on the remote. Enrolling again before then renews it.
    pub expires_at: Option<String>,
    /// Whether the configured route is the one the record was enrolled over.
    pub route_current: bool,
}

impl Serialize for RemotePurposeEnrollmentViewEnrolled {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "enrolled")?;
        map.serialize_entry("workspaceId", &self.workspace_id)?;
        map.serialize_entry("principalId", &self.principal_id)?;
        map.serialize_entry("credentialId", &self.credential_id)?;
        map.serialize_entry("enrolledAt", &self.enrolled_at)?;
        if let Some(value) = &self.expires_at {
            map.serialize_entry("expiresAt", value)?;
        }
        map.serialize_entry("routeCurrent", &self.route_current)?;
        map.end()
    }
}

impl RemotePurposeEnrollmentViewEnrolled {
    pub const STATE: &'static str = "enrolled";
}

impl RemotePurposeEnrollmentViewEnrolled {
    /// The fields without a default. The others have theirs.
    pub fn new(
        workspace_id: String,
        principal_id: String,
        credential_id: String,
        enrolled_at: String,
        route_current: bool,
    ) -> Self {
        Self {
            workspace_id,
            principal_id,
            credential_id,
            enrolled_at,
            expires_at: None,
            route_current,
        }
    }
}

/// A credential's public id, as the proof request names it.
pub type LinkProofCredentialId = String;

/// 32 random bytes, base64url: the asker's nonce, and the shape of the proof.
pub type LinkProofValue = String;

/// `RemotesBindingParamsSchema`
pub static REMOTES_BINDING_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1932);
/// `Binding`
pub static BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 1933);
/// `RemotesListParamsSchema`
pub static REMOTES_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1934);
/// `Fingerprint`
pub static FINGERPRINT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1935);
/// `RemoteEnrollmentViewSchema`
pub static REMOTE_ENROLLMENT_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1940);
/// `RemoteEnrollmentPurposeSchema`
pub static REMOTE_ENROLLMENT_PURPOSE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1941);
/// `RemotePurposeEnrollmentViewSchema`
pub static REMOTE_PURPOSE_ENROLLMENT_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1945);
/// `LinkProofCredentialIdSchema`
pub static LINK_PROOF_CREDENTIAL_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1946);
/// `LinkProofValueSchema`
pub static LINK_PROOF_VALUE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1947);
/// `LinkProofResultSchema`
pub static LINK_PROOF_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1948);
/// `RemoteViewSchema`
pub static REMOTE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1952);
/// `RemotesListResultSchema`
pub static REMOTES_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1954);
/// `RemotesEnrollParamsSchema`
pub static REMOTES_ENROLL_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1959);
/// `RemotesEnrollResultSchema`
pub static REMOTES_ENROLL_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1960);
/// `RemotesBindingResultSchema`
pub static REMOTES_BINDING_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1961);
/// `RemoteTailnetSchema`
pub static REMOTE_TAILNET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1964);
/// `RemotesTailnetBindingResultSchema`
pub static REMOTES_TAILNET_BINDING_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1966);
orrery_schema::parsed!(RemotesBindingParams, REMOTES_BINDING_PARAMS_SCHEMA);
orrery_schema::parsed!(RemotesListParams, REMOTES_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(RemoteEnrollmentView, REMOTE_ENROLLMENT_VIEW_SCHEMA);
orrery_schema::parsed!(RemotePurposeEnrollmentView, REMOTE_PURPOSE_ENROLLMENT_VIEW_SCHEMA);
orrery_schema::parsed!(LinkProofResult, LINK_PROOF_RESULT_SCHEMA);
orrery_schema::parsed!(RemoteView, REMOTE_VIEW_SCHEMA);
orrery_schema::parsed!(RemotesListResult, REMOTES_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(RemotesEnrollParams, REMOTES_ENROLL_PARAMS_SCHEMA);
orrery_schema::parsed!(RemotesEnrollResult, REMOTES_ENROLL_RESULT_SCHEMA);
orrery_schema::parsed!(RemotesBindingResult, REMOTES_BINDING_RESULT_SCHEMA);
orrery_schema::parsed!(RemoteTailnet, REMOTE_TAILNET_SCHEMA);
orrery_schema::parsed!(RemotesTailnetBindingResult, REMOTES_TAILNET_BINDING_RESULT_SCHEMA);
