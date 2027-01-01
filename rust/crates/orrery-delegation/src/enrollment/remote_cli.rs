//! What enrollment has the remote's own Orrery CLI do, over the verified tunnel: issue a credential, list
//! them, and revoke those no longer in use.

use orrery_base::{ErrorCode, OrreryError, Result, iso_from_ms, json, node_path};
use orrery_core::features::feature_turn_on;
use orrery_js::json::parse;
use orrery_js::{date, regexp};
use orrery_model::RemoteDaemonSpec;
use orrery_protocol::LEGACY_SERVER_COMMAND;
use orrery_protocol::remote_access::{
    RemoteResult, RemoteTunnel, TunnelRefusal, listed_json, with_legacy_server_command,
};
use orrery_sys::fs::{RmOptions, sync as fs};

use super::journal::{PendingRevoke, pending_revoke_file, write_pending_revokes};
use super::{EnrolledRoute, credential_id_of};
use crate::generated::delegation_enrollment::{
    ISSUED_SCHEMA, Issued, REMOTE_CREDENTIALS_SCHEMA, RemoteCredentialsItem,
};
use crate::purposes::{DEFAULT_PURPOSE, EnrollmentPurpose, IssuedGrants, purpose_spec, purpose_token_file_name};
use crate::receipts::{DelegationReceipts, ParentActive};

/// Attached to the refusal of an issue that the remote's CLI itself gave: it ran to its end and exited
/// non-zero. Only then can its credential list, read afterwards, show that nothing was issued.
#[derive(Clone, Copy)]
pub struct AnsweredRefusal;

/// The grants a credential record may carry outside `permissions` (credentials.ts).
const EXTRA_GRANT_KEYS: &[&str] = &[
    "planPermissions",
    "memoryPermissions",
    "filePermissions",
    "secrets",
    "capabilities",
    "disclosures",
];

/// A configured remote's CLI on its server. An omitted `serverCommand` keeps its meaning from before 0.8.1
/// (#1207): the config is the user's file, enrollments and bindings record the field as written, and the
/// server need not have been upgraded with this machine. The docs name `orrery` explicitly; nothing falls
/// back from one name to the other.
pub fn remote_cli_command(remote: &RemoteDaemonSpec, args: &[&str]) -> Vec<String> {
    let mut command = vec![
        remote
            .server_command
            .clone()
            .unwrap_or_else(|| LEGACY_SERVER_COMMAND.to_owned()),
    ];
    command.extend(args.iter().map(|&arg| arg.to_owned()));
    if let Some(config) = remote.server_config.as_ref().filter(|config| !config.is_empty()) {
        command.extend(["--config".to_owned(), config.clone()]);
    }
    command
}

/// Run the remote's CLI; one installed before the rename has the default CLI only under its old name.
async fn exec_cli(tunnel: &dyn RemoteTunnel, command: &[String]) -> Result<RemoteResult> {
    with_legacy_server_command(command, async |argv: Vec<String>| tunnel.exec(&argv, 60_000).await).await
}

pub struct CredentialRequest<'a> {
    pub principal: &'a str,
    pub workflows: &'a [String],
    pub label: &'a str,
    /// When it is to expire, in milliseconds.
    pub expires_at: Option<i64>,
}

pub struct NewCredential {
    pub token: String,
    pub credential_id: String,
    pub expires_at: Option<String>,
}

/// Have the remote's Orrery CLI issue this daemon a credential for `purpose`, from that purpose's preset
/// (delegation: a client credential for exactly `workflows`; another purpose: its own preset, with an
/// expiry), under a label no other credential has, over the verified tunnel. Its output is parsed, never
/// shown or logged; an answer that is not exactly what was asked for is not trusted for anything, and the
/// journal entry's label is what finds the credential later.
pub async fn issue_over(
    tunnel: &dyn RemoteTunnel,
    remote: &RemoteDaemonSpec,
    purpose: EnrollmentPurpose,
    request: CredentialRequest<'_>,
) -> Result<NewCredential> {
    let spec = purpose_spec(purpose);
    let CredentialRequest { principal, label, .. } = request;
    let fail = |why: &str| {
        let mut details = json!({ "reason": "credential-missing", "profile": remote.id });
        if purpose != DEFAULT_PURPOSE {
            details["purpose"] = json!(purpose);
        }
        let message = format!("Remote {} did not issue a credential: {why}.", remote.id);
        OrreryError::new(ErrorCode::DelegationRefused, message).with_details(details)
    };
    let expires_at = request.expires_at.map(iso_from_ms);
    let issue_args = spec.issue_args();
    let mut args = vec!["auth", "issue", principal, "--preset", spec.preset.as_str()];
    if spec.scoped_to_workflows {
        for workflow in request.workflows {
            args.extend(["--workflow-scope", workflow]);
        }
    }
    args.extend(issue_args.iter().map(String::as_str));
    if let Some(expires_at) = &expires_at {
        args.extend(["--expires-at", expires_at]);
    }
    args.extend(["--label", label, "--json"]);
    let command = remote_cli_command(remote, &args);
    let result = exec_cli(tunnel, &command).await.map_err(|error| {
        fail(&match error.downcast_ref::<TunnelRefusal>() {
            Some(refusal) => format!("ssh {}", refusal.0.as_str()),
            None => "its command could not be run".to_owned(),
        })
    })?;
    if result.code != 0 {
        let why = issue_refusal(purpose, &command[0], &result);
        let refusal = fail(&why);
        // 255 is ssh's own: the connection may be lost, and the command still issue.
        return Err(if result.code == 255 {
            refusal
        } else {
            refusal.attach(AnsweredRefusal)
        });
    }
    let answer = parse(&result.stdout)
        .ok()
        .and_then(|answer| ISSUED_SCHEMA.read::<Issued>(&answer).ok());
    let Some(Issued { token, credential }) = answer else {
        return Err(fail("its answer was not a credential"));
    };
    let expiry = credential.expires_at.as_deref().and_then(date::parse);
    if credential.principal != principal
        || credential.label.as_deref() != Some(label)
        || credential_id_of(&token) != credential.id
        // An expiry was asked for: the credential must carry exactly it.
        || (request.expires_at.is_some() && expiry != request.expires_at)
    {
        return Err(fail("it answered with a credential other than the one asked for"));
    }
    let extra: Vec<String> = EXTRA_GRANT_KEYS
        .iter()
        .filter(|&&key| credential.extra.get(key).is_some_and(holds_grant))
        .map(|&key| key.to_owned())
        .collect();
    let unfit = (spec.issued)(&IssuedGrants {
        permissions: credential.permissions.as_deref(),
        expires_at: credential.expires_at.as_deref(),
        extra: &extra,
    });
    if let Some(unfit) = unfit {
        return Err(fail(&format!("{unfit}, so it was not kept")));
    }
    Ok(NewCredential {
        token,
        credential_id: credential.id,
        expires_at,
    })
}

/// Whether a record's optional grant key holds anything: an empty list grants nothing.
fn holds_grant(value: &orrery_base::Json) -> bool {
    !value.is_null() && !value.as_array().is_some_and(Vec::is_empty)
}

/// Why the remote's `auth issue` exited non-zero, as far as its error lines classify it. The lines
/// themselves are never shown. A purpose with a preset of its own is refused by a release that predates
/// the preset, and by a CLI running without the purpose's flag.
fn issue_refusal(purpose: EnrollmentPurpose, cli: &str, result: &RemoteResult) -> String {
    let spec = purpose_spec(purpose);
    let code = result.code;
    let preset = spec.preset.as_str();
    match purpose {
        EnrollmentPurpose::Delegation => {
            return format!("`{cli} auth issue` exited {code} (is Orrery installed there, and serverConfig right?)");
        }
        EnrollmentPurpose::Coordinator => {
            return format!(
                "`{cli} auth issue --preset coordinator` exited {code} (is a release with the coordinator preset installed there, with the incubating coordinator-remote flag on for its ssh commands, and serverConfig right?)"
            );
        }
        EnrollmentPurpose::Dashboard => {}
    }
    let ran = format!("`{cli} auth issue --preset {preset}` exited {code} there");
    if result
        .server_lines
        .iter()
        .any(|line| regexp!("--preset must be one of").test(line))
    {
        return format!(
            "{ran}: its Orrery release has no `{preset}` preset. Update Orrery on that machine, then enroll again. Nothing was saved here"
        );
    }
    let Some(flag) = spec.flag else {
        return format!(
            "{ran}. Its Orrery may predate the `{preset}` preset (or serverConfig is wrong). Nothing was saved here"
        );
    };
    if result
        .server_lines
        .iter()
        .any(|line| line.contains(&format!("'{flag}' flag")))
    {
        return format!(
            "{ran}: its CLI runs without the '{flag}' flag, so it does not issue the `{preset}` preset. Orrery on that machine needs {}. Then enroll again. Nothing was saved here",
            feature_turn_on(flag)
        );
    }
    format!(
        "{ran}. Its Orrery may predate the `{preset}` preset, or run without the '{flag}' flag (or serverConfig is wrong). Nothing was saved here"
    )
}

async fn revoke_over(tunnel: &dyn RemoteTunnel, remote: &RemoteDaemonSpec, credential_id: &str) -> bool {
    // After `--`, an id starting with `-` is never read as an option.
    let mut command = remote_cli_command(remote, &["auth", "revoke", "--json"]);
    command.extend(["--".to_owned(), credential_id.to_owned()]);
    exec_cli(tunnel, &command).await.is_ok_and(|result| result.code == 0)
}

async fn list_over(tunnel: &dyn RemoteTunnel, remote: &RemoteDaemonSpec) -> Option<Vec<RemoteCredentialsItem>> {
    let command = remote_cli_command(remote, &["auth", "list", "--json"]);
    let result = exec_cli(tunnel, &command).await.ok()?;
    if result.code != 0 {
        return None;
    }
    // Also when the ssh user's shell printed lines before it: the issuing whose answer could not be read for
    // the same reason is taken back here.
    REMOTE_CREDENTIALS_SCHEMA.read(&listed_json(&result.stdout)?).ok()
}

/// What an enrollment reached, which a journaled credential must have been issued by.
pub struct Reached<'a> {
    pub route: &'a EnrolledRoute,
    pub keys: &'a str,
    pub workspace_id: Option<&'a str>,
    /// The active credential, which is never pending.
    pub credential_id: Option<&'a str>,
    /// Settle only the entry with this label.
    pub only: Option<&'a str>,
    /// The label of an issuing request the remote's CLI ran to its end and refused. When the remote's own
    /// list then holds nothing under it, nothing was issued and the entry goes.
    pub refused: Option<&'a str>,
}

/// Where the journaled credentials are, and who is told about those that stay.
pub struct Settling<'a> {
    pub tunnel: &'a dyn RemoteTunnel,
    pub remote: &'a RemoteDaemonSpec,
    /// The purpose's record, which the journal is beside.
    pub file: &'a str,
    pub purpose: EnrollmentPurpose,
    pub receipts: Option<&'a DelegationReceipts>,
    pub parent_active: Option<&'a ParentActive>,
    pub warn: &'a dyn Fn(&str),
}

impl Settling<'_> {
    /// Revoke journaled credentials, but only on the daemon that issued them. That daemon is the one
    /// reached over the entry's route and keys (and at its workspace, when known) whose own credential list
    /// holds the entry's unique label for the entry's principal (and id, when known): only then is the id
    /// it lists revoked. Anything that cannot be proven, is still used by a running delegation, or cannot be
    /// revoked stays in the journal, with a warning saying why. Gives what is left there.
    pub async fn settle(&self, pending: &[PendingRevoke], here: Reached<'_>) -> Result<Vec<PendingRevoke>> {
        let id = &self.remote.id;
        let mut left = Vec::new();
        let mut listed = None;
        for entry in pending {
            if entry.credential_id.is_some() && entry.credential_id.as_deref() == here.credential_id {
                continue;
            }
            if here.only.is_some_and(|only| entry.label != only) {
                left.push(entry.clone());
                continue;
            }
            let Some(why) = self.settle_one(entry, &here, &mut listed).await? else {
                continue;
            };
            let named = match &entry.credential_id {
                Some(id) => id.clone(),
                None => format!("labelled {}", entry.label),
            };
            (self.warn)(&format!(
                "The credential {named} for remote {id} is not revoked yet: {why}. It stays in {}; the next enrollment retries, or run `orrery auth revoke <id>` on the daemon that issued it and remove the entry.",
                pending_revoke_file(self.file)
            ));
            left.push(PendingRevoke {
                unresolved: Some(why),
                ..entry.clone()
            });
        }
        write_pending_revokes(self.file, &left)?;
        Ok(left)
    }

    /// Why the entry stays, or `None` once nothing of it is left on the remote. `listed` is the remote's
    /// credential list, read once.
    async fn settle_one(
        &self,
        entry: &PendingRevoke,
        here: &Reached<'_>,
        listed: &mut Option<Option<Vec<RemoteCredentialsItem>>>,
    ) -> Result<Option<String>> {
        let stays = |why: &str| Ok(Some(why.to_owned()));
        let id = &self.remote.id;
        if entry.route != *here.route || entry.keys != here.keys {
            return stays("it was issued over another address or host key than this enrollment reached");
        }
        match (&entry.workspace_id, here.workspace_id) {
            (Some(issued_at), Some(here)) if issued_at != here => {
                return stays("it was issued by a daemon at another workspace");
            }
            (Some(_), None) => return stays("this daemon's workspace could not be confirmed"),
            _ => {}
        }
        if let (Some(credential_id), Some(receipts)) = (&entry.credential_id, self.receipts) {
            let busy = receipts.in_use(id, self.parent_active, Some(credential_id)).await?;
            if busy > 0 {
                let uses = if busy == 1 { " still uses" } else { "s still use" };
                return Ok(Some(format!("{busy} delegation{uses} it")));
            }
        }
        if listed.is_none() {
            *listed = Some(list_over(self.tunnel, self.remote).await);
        }
        let Some(Some(credentials)) = listed else {
            return stays("the daemon's credential list could not be read over ssh");
        };
        let matches: Vec<_> = credentials
            .iter()
            .filter(|credential| {
                credential.label.as_ref() == Some(&entry.label)
                    && credential.principal == entry.principal
                    && entry.credential_id.as_ref().is_none_or(|id| credential.id == *id)
            })
            .collect();
        if matches.is_empty() {
            // The remote's CLI ran, refused to issue and exited; its own list, read after that, holds
            // nothing under the label. Nothing exists to revoke, so nothing is left behind (#2011).
            if here.refused == Some(entry.label.as_str()) && entry.credential_id.is_none() {
                return Ok(None);
            }
            return stays(if entry.credential_id.is_some() {
                "this daemon does not hold it"
            } else {
                "this daemon holds nothing under its label (its issuing request may never have arrived)"
            });
        }
        let mut revoked = true;
        for credential in matches {
            if credential.revoked_at.as_ref().is_none_or(String::is_empty) {
                revoked &= revoke_over(self.tunnel, self.remote, &credential.id).await;
            }
        }
        if !revoked {
            return stays("the daemon refused to revoke it");
        }
        // Only the exact generation file of this remote and this credential is ever removed.
        if let (Some(token_file), Some(credential_id)) = (&entry.token_file, &entry.credential_id)
            && *token_file == purpose_token_file_name(id, credential_id, self.purpose)
        {
            let file = node_path::join(&[node_path::dirname(self.file), token_file]);
            fs::rm(file, RmOptions::force())?;
        }
        Ok(None)
    }
}
