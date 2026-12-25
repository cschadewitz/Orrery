//! Everything about a remote that lives beside this daemon's config. From
//! packages/daemon/src/delegation/index.ts.
//!
//! Per remote, beside the config file (all under `auth/`, which Orrery refuses to its agents):
//!
//! - `auth/remotes/<id>.token`: the bearer credential the remote daemon issued for this daemon (`orrery auth
//!   issue <principal> --json` there). Read at every session open, never logged. `credentialFile` moves it.
//!   A credential enrollment issued itself lives in its own generation file instead,
//!   `auth/remotes/<id>.<credential id>.token`, named by the record.
//! - `auth/remotes/<id>.known_hosts`: the remote's SSH host keys (and its jump host's), pinned only by
//!   `orrery remote enroll <id>`.
//! - `auth/remotes/<id>.json`: the enrollment record ([`crate::enrollment`]): the sealed keys, the workspace
//!   and principal the daemon there named, and the enrolled credential's id.
//! - `auth/remotes/<id>.<purpose>.json` and `<id>.<purpose>.<credential id>.token`: the record and
//!   credential of an enrollment for another purpose than delegation (#2011, [`crate::purposes`]), such as
//!   `dashboard`. Delegation never reads them; a reader for that purpose never holds the credential
//!   ([`crate::links`]). The pins above are shared by every purpose.

use orrery_base::{Json, OrreryError, Result, json, node_path};
use orrery_js::json::{parse, stringify, to_value};
use orrery_js::string;
use orrery_model::{AgentSpec, RemoteDaemonSpec};
use orrery_protocol::TailnetBinding;
use orrery_protocol::remote_access::{CONNECTION_PROFILE_SCHEMA, ConnectionProfile};
use orrery_protocol::tailnet::{TAILNET_TURN_ON, tailnet_enabled};
use orrery_schema::Segment;
use orrery_sys::crypto;
use serde::Serialize;

use crate::daemon_session::{DelegationRefusalReason as Reason, delegation_refusal};
use crate::enrollment::{Enrollment, enrollment_file, read_enrollment};
use crate::links::{is_orrery_token, private_text};
use crate::purposes::DEFAULT_PURPOSE;
use crate::receipts::DelegationBinding;

/// The tailnet node a remote is bound to (#1229), named by `tailnet.name` or else `destination`'s host,
/// lowercased as MagicDNS names are; `None` for an unbound remote.
pub fn tailnet_of(remote: &RemoteDaemonSpec) -> Option<TailnetBinding> {
    let tailnet = remote.tailnet.as_ref()?;
    let host = remote.destination.rsplit('@').next().unwrap_or_default();
    Some(TailnetBinding {
        node: tailnet.node.clone(),
        name: tailnet.name.as_deref().unwrap_or(host).to_lowercase(),
    })
}

/// The shared connection profile for a configured remote, or why it is not one.
pub fn remote_profile(remote: &RemoteDaemonSpec) -> Result<ConnectionProfile> {
    let id = &remote.id;
    let invalid = |why: &str| {
        let message = format!("remotes[{id}]: {why}");
        delegation_refusal(id, Reason::ProfileInvalid, message, json!({}))
    };
    // A tailnet binding (#1229) is only dialled with the experimental flag on: never ignored, so a build
    // without it refuses the remote instead of dialling the typed host.
    if remote.tailnet.is_some() && !tailnet_enabled() {
        return Err(invalid(&format!(
            "tailnet: binding a remote to a tailnet node needs the tailnet-hosts feature. {TAILNET_TURN_ON}"
        )));
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Profile<'a> {
        id: &'a str,
        name: &'a str,
        destination: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        ssh_port: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        identity_file: Option<&'a String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        jump: Option<Json>,
        #[serde(skip_serializing_if = "Option::is_none")]
        remote_port: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        server_command: Option<&'a String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        server_config: Option<&'a String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        tailnet: Option<TailnetBinding>,
    }
    let profile = to_value(&Profile {
        id,
        name: remote.name.as_ref().unwrap_or(id),
        destination: &remote.destination,
        ssh_port: remote.ssh_port,
        identity_file: remote.identity_file.as_ref(),
        jump: remote.jump.as_ref().map(to_value),
        remote_port: remote.remote_port,
        server_command: remote.server_command.as_ref(),
        server_config: remote.server_config.as_ref(),
        tailnet: tailnet_of(remote),
    });
    CONNECTION_PROFILE_SCHEMA.read(&profile).map_err(|error| {
        let issues: Vec<_> = error
            .issues
            .iter()
            .map(|issue| format!("{}: {}", dotted(&issue.path), issue.message))
            .collect();
        invalid(&issues.join("; "))
    })
}

/// `path.join(".")`
fn dotted(path: &[Segment]) -> String {
    let path: Vec<_> = path
        .iter()
        .map(|segment| match segment {
            Segment::Index(index) => index.to_string(),
            Segment::Key(key) => key.clone(),
        })
        .collect();
    path.join(".")
}

/// Problems with the configured remotes, as `path: message` lines for config validation.
pub fn validate_remotes(remotes: &[RemoteDaemonSpec]) -> Vec<String> {
    remotes
        .iter()
        .filter_map(|remote| remote_profile(remote).err())
        .map(|error| error.message().to_owned())
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteFiles {
    pub credential_file: String,
    pub known_hosts_file: String,
    pub enrollment_file: String,
}

/// Where a remote's credential and pinned host key live, beside the config.
pub fn remote_files(config_dir: &str, remote: &RemoteDaemonSpec) -> RemoteFiles {
    let id = &remote.id;
    let by_default = format!("auth/remotes/{id}.token");
    // An absolute one stands on its own.
    let credential = remote.credential_file.as_ref().unwrap_or(&by_default);
    RemoteFiles {
        credential_file: if node_path::is_absolute(credential) {
            credential.clone()
        } else {
            node_path::resolve(&[config_dir, credential])
        },
        known_hosts_file: node_path::resolve(&[config_dir, "auth", "remotes", &format!("{id}.known_hosts")]),
        enrollment_file: enrollment_file(config_dir, id, DEFAULT_PURPOSE),
    }
}

/// The remote's credential, or a refusal saying how to provide one. Never echoes the file.
pub fn read_remote_credential(remote: &RemoteDaemonSpec, file: &str) -> Result<String> {
    let id = &remote.id;
    let missing = |detail: &str| {
        let message = format!(
            "No usable credential for remote {id} ({detail}). Run `orrery remote enroll {id} --issue` here to have the remote issue one over ssh, or on the remote run `orrery auth issue <name> --preset client --json` and save its token to {file}, readable only by this user."
        );
        delegation_refusal(id, Reason::CredentialMissing, message, json!({}))
    };
    let text = private_text(file).map_err(missing)?;
    parse_remote_credential(&text).ok_or_else(|| missing("it does not hold an Orrery token"))
}

/// The Orrery token in a saved credential: a bare token, or `orrery auth issue --json`'s output saved as is.
/// `None` when there is none. Never echoes the text.
pub fn parse_remote_credential(text: &str) -> Option<String> {
    let mut token = string::trim(text).to_owned();
    if token.starts_with('{') {
        token = parse(&token).ok()?.get("token")?.as_str()?.to_owned();
    }
    is_orrery_token(&token).then_some(token)
}

/// What a session's receipts are bound to: the enrolled scope and credential, the enrollment itself (a
/// re-enrollment is another binding), the workflow, the parent run's configuration generation, and the
/// remote endpoint and prompt variable.
pub fn delegation_binding(
    enrollment: &Enrollment,
    profile: &ConnectionProfile,
    agent: &AgentSpec,
    config_generation: &str,
) -> DelegationBinding {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Target<'a> {
        destination: &'a str,
        ssh_port: Option<i64>,
        jump: Option<Json>,
        remote_port: i64,
        server_command: Option<&'a String>,
        server_config: Option<&'a String>,
        /// Only when bound (#1229), so every other binding keeps its digest.
        #[serde(skip_serializing_if = "Option::is_none")]
        tailnet: Option<&'a String>,
        prompt_var: &'a str,
        /// Only when set, so a binding made before refs existed keeps its digest.
        #[serde(skip_serializing_if = "Option::is_none")]
        git_ref: Option<&'a String>,
    }
    DelegationBinding {
        workspace_id: enrollment.workspace_id.clone(),
        principal_id: enrollment.principal_id.clone(),
        credential_id: enrollment.credential_id.clone(),
        workflow_id: agent.workflow.clone().unwrap_or_default(),
        config_generation: config_generation.to_owned(),
        enrollment: enrollment_digest(enrollment),
        target: crypto::sha256_hex(stringify(&Target {
            destination: &profile.destination,
            ssh_port: profile.ssh_port,
            jump: profile.jump.as_ref().map(to_value),
            remote_port: profile.remote_port,
            server_command: profile.server_command.as_ref(),
            server_config: profile.server_config.as_ref(),
            tailnet: profile.tailnet.as_ref().map(|tailnet| &tailnet.node),
            prompt_var: agent.prompt_var.as_deref().unwrap_or("prompt"),
            git_ref: agent.git_ref.as_ref(),
        })),
    }
}

/// The digest of an enrollment record that a binding holds.
pub(crate) fn enrollment_digest(enrollment: &Enrollment) -> String {
    crypto::sha256_hex(stringify(enrollment))
}

/// The credential file an enrollment binds: an issued generation's own file, else the configured one.
pub fn enrolled_credential_file(files: &RemoteFiles, enrollment: &Enrollment) -> String {
    match &enrollment.token_file {
        Some(token_file) => node_path::resolve(&[node_path::dirname(&files.enrollment_file), token_file]),
        None => files.credential_file.clone(),
    }
}

/// The remote's enrollment record, or a refusal saying how to enroll it.
pub fn enrolled(remote: &RemoteDaemonSpec, files: &RemoteFiles) -> Result<Enrollment> {
    let id = &remote.id;
    let refuse = |message: String| delegation_refusal(id, Reason::NotEnrolled, message, json!({}));
    let record = read_enrollment(&files.enrollment_file, DEFAULT_PURPOSE).map_err(|_: OrreryError| {
        refuse(format!(
            "The enrollment record for remote {id} ({}) cannot be read. Run `orrery remote enroll {id}` again.",
            files.enrollment_file
        ))
    })?;
    record.filter(|record| record.profile == *id).ok_or_else(|| {
        refuse(format!(
            "Remote {id} is not enrolled, so this daemon does not send it a credential. Run `orrery remote enroll {id}` once to pin its host keys and check its credential."
        ))
    })
}
