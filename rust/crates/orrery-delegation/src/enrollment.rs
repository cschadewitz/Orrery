//! Enrolling a remote daemon (#883): the one deliberate step after which this daemon may send that
//! remote a bearer credential unattended. From packages/daemon/src/delegation/enrollment.ts.
//!
//! [`enroll_remote`] connects once and trusts nothing it has not verified first. Each hop's host key must
//! be either already pinned beside the config (`auth/remotes/<id>.known_hosts` and `.jump`, placed there
//! by the person) or match a fingerprint the person supplies. A hop that is neither is refused before
//! ssh starts; a presented key that matches no supplied fingerprint is refused before any byte reaches
//! the daemon, so the bearer is never sent to an unverified host. Then the credential is checked: the
//! daemon there must name one workspace, and the principal it answers for is recorded with it in
//! `auth/remotes/<id>.json`.
//!
//! Every later delegation session then:
//!
//! - opens its tunnel with `pinned_only` and `expect_keys` set to the recorded keys, so no ssh carries a
//!   byte to a host whose key is not the enrolled one;
//! - sends the bearer only if its credential id is the enrolled one;
//! - refuses before any mutation unless the daemon names the enrolled workspace and principal, and binds
//!   every admission to them with `expectedScope`.
//!
//! Enrollment can also issue the credential itself (#883 part 4): once the hops are verified, it runs the
//! remote's Orrery CLI over the same pinned ssh (`auth issue … --preset client --workflow-scope …`),
//! checks the credential it got back like any other, and saves it (0600) in its own generation file
//! beside the config. The record is the commit point: until it is replaced the previous generation stays
//! in use. Credentials enrollment issued and no longer uses are revoked only on the daemon that issued
//! them, and listed as pending until they are.
//!
//! An enrollment has a purpose (#2011, [`crate::purposes`]). Each purpose has its own record, credential
//! generation file and pending-revoke journal, so one is renewed or revoked without touching another.
//! The host-key pins and the enrollment lock are per remote and shared: every purpose verifies the same
//! hops the same way. A coordinator's credential (#1897) is always issued over the pinned ssh, with the
//! remote's `coordinator` preset narrowed by name to its reads, for the principal
//! `coordinator-<this workspace id>`, and it is proven to be exactly that before it is saved: a credential
//! the remote reads as anything broader, or that may call a method the preset does not cover, is refused
//! and revoked. Neither purpose's names can be read as another's: a remote id has no dot, and a
//! delegation record or token file never has the purpose in its name.

mod enroll;
mod files;
mod journal;
mod lock;
mod remote_cli;

use std::sync::LazyLock;

use orrery_base::{ErrorCode, Json, OrreryError, Result, json, node_path};
use orrery_js::json::parse;
use orrery_js::regexp::RegExp;
use orrery_js::{buffer, regexp, string};
use orrery_protocol::REMOTES_ENROLL_PARAMS_SCHEMA;
use orrery_protocol::remote_access::{ConnectionProfile, SshTunnelOptions};
use orrery_protocol::tailnet::{TailscaleClient, tailnet_host_resolver, tailnet_login_origins};
use orrery_schema::{Function, Kind, Node, Rule, Schema, ZodError};
use orrery_sys::crypto;
use orrery_sys::fs::sync as fs;
use orrery_sys::os::PLATFORM;
use serde::{Deserialize, Serialize, Serializer, ser::SerializeMap};

use crate::generated::ENROLLMENT_SCHEMA;
use crate::purposes::{DEFAULT_PURPOSE, EnrollmentPurpose, purpose_record_name, purpose_token_file_name};

pub use crate::generated::{EnrolledRoute, EnrolledRouteJump};
pub use crate::purposes::check_coordinator_authority;
pub(crate) use enroll::hello_params;
pub use enroll::{EnrollCredential, EnrollOptions, IssueRequest, enroll_remote};
pub use journal::{PendingRevoke, pending_revoke_file, read_pending_revokes};
pub use lock::enrollment_in_progress;
pub use remote_cli::remote_cli_command;

/// A profile's route, as enrollment records and sessions compare it.
pub fn route_of(profile: &ConnectionProfile) -> EnrolledRoute {
    EnrolledRoute {
        destination: profile.destination.clone(),
        ssh_port: profile.ssh_port,
        jump: profile.jump.as_ref().map(|jump| EnrolledRouteJump {
            destination: jump.destination.clone(),
            ssh_port: jump.ssh_port,
        }),
        remote_port: Some(profile.remote_port),
        server_command: profile.server_command.clone(),
        server_config: profile.server_config.clone(),
        tailnet: profile.tailnet.as_ref().map(|tailnet| tailnet.node.clone()),
    }
}

/// How the tunnel to a remote bound to a tailnet node finds it (#1229): the node's current address, read
/// at each connect. For every remote, bound or not, also the control planes whose login approval pages
/// count (a remote may be named by its MagicDNS name only): the daemon has nobody to show one to, so the
/// tunnel refuses such a login as `approval-needed`.
pub fn tailnet_dial(options: &mut SshTunnelOptions) {
    options.resolve_host = options
        .profile
        .tailnet
        .clone()
        .map(|tailnet| tailnet_host_resolver(tailnet, TailscaleClient::on(PLATFORM)));
    let named = std::env::var("ORRERY_TAILNET_LOGIN_ORIGIN").ok();
    options.approval_origins = tailnet_login_origins(named.as_deref());
}

/// A remote's enrollment for a purpose. The delegation record, `<id>.json`, keeps the shape from before
/// purposes: it names no purpose, and is never given a key that release does not know.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Enrollment {
    pub profile: String,
    pub route: EnrolledRoute,
    /// The tunnel's pinned keys after the enrolling connect: the server's (and jump host's) keys.
    pub keys: String,
    pub workspace_id: String,
    pub principal_id: String,
    /// The id half of the enrolled credential (`orca1.<id>.<secret>`). Never the secret.
    pub credential_id: String,
    pub enrolled_at: String,
    /// Enrollment issued this credential (#883 part 4), so a later enrollment may revoke it.
    #[serde(default)]
    pub issued: bool,
    /// The credential's own file beside this record: one enrollment issued, or (without `issued`) one a
    /// person pasted for the app to save (#1206). A generation file of its own, so the previous record's
    /// credential stays where it was until this record replaces it.
    pub token_file: Option<String>,
    /// The unique label it was issued under on the remote: how its issuer finds it to revoke it.
    pub label: Option<String>,
    /// What the credential is for.
    #[serde(default = "delegation")]
    pub purpose: EnrollmentPurpose,
    /// When the issued credential expires on the remote, as the remote stated it.
    pub expires_at: Option<String>,
    /// Coordinator records only (#1899): the principal on this daemon who enrolled the link, as the
    /// enrolling call authenticated it. ADR 0014: only that person's coordinator threads may use the link.
    /// A record without it (one written before #1899) has no verified owner, and no thread may use it
    /// until it is enrolled again.
    pub enrolled_by: Option<String>,
}

fn delegation() -> EnrollmentPurpose {
    DEFAULT_PURPOSE
}

impl Serialize for Enrollment {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("profile", &self.profile)?;
        map.serialize_entry("route", &self.route)?;
        map.serialize_entry("keys", &self.keys)?;
        map.serialize_entry("workspaceId", &self.workspace_id)?;
        map.serialize_entry("principalId", &self.principal_id)?;
        map.serialize_entry("credentialId", &self.credential_id)?;
        map.serialize_entry("enrolledAt", &self.enrolled_at)?;
        if self.issued {
            map.serialize_entry("issued", &true)?;
        }
        if let Some(token_file) = &self.token_file {
            map.serialize_entry("tokenFile", token_file)?;
        }
        if let Some(label) = &self.label {
            map.serialize_entry("label", label)?;
        }
        if self.purpose != DEFAULT_PURPOSE {
            map.serialize_entry("purpose", &self.purpose)?;
        }
        if let Some(expires_at) = &self.expires_at {
            map.serialize_entry("expiresAt", expires_at)?;
        }
        if let Some(enrolled_by) = &self.enrolled_by {
            map.serialize_entry("enrolledBy", enrolled_by)?;
        }
        map.end()
    }
}

/// The refinements of every purpose's record.
pub static FUNCTIONS: &[Function] = &[
    Function::is(
        "daemon/src/delegation/enrollment.ts#coherent.2",
        "412a8f67cda5dd12",
        issued_whole,
    ),
    Function::is_given(
        "daemon/src/delegation/enrollment.ts#coherent",
        "1ef75e687b15e727",
        |record, given| {
            let purpose = given.value("purpose").as_str().and_then(EnrollmentPurpose::parse);
            purpose.is_some_and(|purpose| names_its_own_token(record, purpose))
        },
    ),
];

/// `issued`, `tokenFile` and `label` go together.
fn issued_whole(record: &Json) -> bool {
    let issued = record.get("issued") == Some(&Json::Bool(true));
    issued == record.get("label").is_some() && (!issued || record.get("tokenFile").is_some())
}

fn names_its_own_token(record: &Json, purpose: EnrollmentPurpose) -> bool {
    let text = |name: &str| record[name].as_str().unwrap_or_default();
    record.get("tokenFile").is_none()
        || text("tokenFile") == purpose_token_file_name(text("profile"), text("credentialId"), purpose)
}

/// `z.string().regex(…)`
fn matching(pattern: &str) -> Schema {
    let regexp = match RegExp::new(pattern, "") {
        Ok(regexp) => regexp,
        Err(error) => unreachable!("{error}"),
    };
    let format = "regex".to_owned();
    Schema::build(Node::new(Kind::String).with_checks([Rule::Pattern { format, regexp }]))
}

fn optional(schema: Schema) -> Schema {
    Schema::build(Node::new(Kind::Optional(schema)))
}

/// `z.string().min(least)`
fn text_of(least: u32) -> Schema {
    Schema::build(Node::new(Kind::String).with_checks([Rule::MinLength(least.into())]))
}

/// The label a purpose's issued credential carries on the remote: unique to the issuing request.
fn label_schema(purpose: EnrollmentPurpose) -> Schema {
    matching(&format!("^orrery-{purpose}-[a-z0-9][a-z0-9-]{{0,62}}-[0-9a-f]{{16}}$"))
}

/// What a purpose's token file may be called. Anchored on the purpose, so one never names another's.
fn token_file_schema(purpose: EnrollmentPurpose) -> Schema {
    let named = if purpose == DEFAULT_PURPOSE {
        String::new()
    } else {
        format!(r"\.{purpose}")
    };
    matching(&format!(
        r"^[a-z0-9][a-z0-9-]{{0,62}}{named}\.[A-Za-z0-9_-]{{12}}\.token$"
    ))
}

/// A record of a purpose other than delegation, `<id>.<purpose>.json`: it names its purpose, and may expire. A coordinator record may also name the local principal who enrolled it
/// (`enrolledBy`, #1899).
fn purpose_enrollment_schema(purpose: EnrollmentPurpose) -> Schema {
    let expires_at = REMOTES_ENROLL_PARAMS_SCHEMA.field("expiresAt").cloned();
    let enrolled_by = Node::new(if purpose == EnrollmentPurpose::Coordinator {
        Kind::String
    } else {
        // Never on another purpose's record: no value but absence parses there.
        Kind::Undefined
    });
    let enrolled_by = match purpose {
        EnrollmentPurpose::Coordinator => enrolled_by.with_checks([Rule::MinLength(1.0), Rule::MaxLength(256.0)]),
        _ => enrolled_by,
    };
    ENROLLMENT_SCHEMA
        .extend("tokenFile", optional(token_file_schema(purpose)))
        .extend("label", optional(label_schema(purpose)))
        .extend("purpose", Schema::build(Node::new(Kind::Literal(vec![json!(purpose)]))))
        .extend(
            "expiresAt",
            expires_at.unwrap_or_else(|| unreachable!("remotes.enroll takes an expiry")),
        )
        .extend("enrolledBy", optional(Schema::build(enrolled_by)))
        .refine(&FUNCTIONS[0], &[], "issued, tokenFile and label go together")
        .refine(
            &FUNCTIONS[1],
            &[("purpose", json!(purpose))],
            "tokenFile names another credential",
        )
}

fn read_record(value: &Json, purpose: EnrollmentPurpose) -> std::result::Result<Enrollment, ZodError> {
    static DASHBOARD: LazyLock<Schema> = LazyLock::new(|| purpose_enrollment_schema(EnrollmentPurpose::Dashboard));
    static COORDINATOR: LazyLock<Schema> = LazyLock::new(|| purpose_enrollment_schema(EnrollmentPurpose::Coordinator));
    match purpose {
        EnrollmentPurpose::Delegation => ENROLLMENT_SCHEMA.read(value),
        EnrollmentPurpose::Dashboard => DASHBOARD.read(value),
        EnrollmentPurpose::Coordinator => COORDINATOR.read(value),
    }
}

/// The enrollment record for `purpose`: `<id>.json` for delegation, `<id>.<purpose>.json` for any other.
/// The delegation record's lock (`.lock`) is the remote's one enrollment lock.
pub fn enrollment_file(config_dir: &str, remote_id: &str, purpose: EnrollmentPurpose) -> String {
    let name = purpose_record_name(remote_id, purpose);
    node_path::resolve(&[config_dir, "auth", "remotes", &name])
}

/// The credential id of an Orrery token.
pub fn credential_id_of(token: &str) -> &str {
    token.split('.').nth(1).unwrap_or_default()
}

/// The enrollment record, or `None` when the remote was never enrolled. Unreadable refuses, and so does a
/// record of another purpose than the one asked for: a coordinator record is never read as a delegation
/// one, nor the reverse.
pub fn read_enrollment(file: &str, purpose: EnrollmentPurpose) -> Result<Option<Enrollment>> {
    let text = match fs::read_text(file) {
        Ok(text) => text,
        Err(error) if error.is("ENOENT") => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let record = parse(&text).map_err(OrreryError::foreign)?;
    let named = record.get("purpose");
    if named.map_or(purpose != DEFAULT_PURPOSE, |named| *named != purpose.as_str()) {
        let recorded = named.map_or(DEFAULT_PURPOSE.as_str(), |named| named.as_str().unwrap_or("malformed"));
        return Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            format!("{file} is a {recorded} enrollment, not a {purpose} one"),
        ));
    }
    Ok(Some(read_record(&record, purpose)?))
}

/// The token a record binds through its own generation file, or `None` when it has none or it is
/// unreadable.
pub fn read_issued_token(file: &str, record: &Enrollment) -> Option<String> {
    let token_file = record.token_file.as_ref()?;
    let text = fs::read_text(node_path::join(&[node_path::dirname(file), token_file])).ok()?;
    let token = string::trim(&text);
    (credential_id_of(token) == record.credential_id).then(|| token.to_owned())
}

/// Whether this platform can order enrollment's files across power loss (a flushed directory after each
/// rename). Issuing and rotating credentials depend on it; Windows cannot flush a directory, so there
/// enrollment uses only a credential the person saved.
pub fn durable_enrollment() -> bool {
    PLATFORM != "win32"
}

/// A fingerprint as the person may type it: `SHA256:<base64>`, padding optional.
pub fn normalize_fingerprint(value: &str) -> Result<String> {
    regexp!("^SHA256:([A-Za-z0-9+/]{43})=?$")
        .exec(string::trim(value))
        .and_then(|found| Some(format!("SHA256:{}", found.get(1)?)))
        .ok_or_else(|| {
            OrreryError::new(
                ErrorCode::ConfigInvalid,
                format!("{value} is not a host key fingerprint; give it as ssh-keygen -l prints it, SHA256:…"),
            )
        })
}

/// The fingerprints (`SHA256:…`) of every key a known_hosts file holds.
pub fn pin_fingerprints(known_hosts_file: &str) -> Vec<String> {
    let Ok(text) = fs::read_text(known_hosts_file) else {
        return Vec::new();
    };
    regexp!(r"^[^#\s]\S*\s+\S+\s+([A-Za-z0-9+/]+=*)(?:\s|$)", "gm")
        .match_all(&text)
        .iter()
        .filter_map(|found| {
            let digest = buffer::to_base64(&crypto::sha256(buffer::from_base64(found.get(1)?)));
            Some(format!("SHA256:{}", digest.trim_end_matches('=')))
        })
        .collect()
}
