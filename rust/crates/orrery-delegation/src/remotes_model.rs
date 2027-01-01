//! `remotes.list` and `remotes.enroll` (#1206, protocol 2.13): delegation remotes enrolled by the daemon
//! that owns the workspace. From packages/daemon/src/delegation/remotes-model.ts.
//!
//! `orrery remote enroll` writes the enrollment files from a separate CLI process, which a workspace the
//! desktop app set up in first-run refuses ("First-run mutation requires owned daemon admission"): only the
//! daemon the app launched holds that workspace's writer fence. This is the same enrollment run inside that
//! daemon. It takes the same enrollment lock, makes the same host-key and credential checks and writes the
//! same files, so the CLI and the app can never enroll one remote at once, and every later delegation trusts
//! only the record either leaves. Before it writes anything it requires the fence to be still held
//! (`admitted`).
//!
//! `remotes.enroll` takes a purpose (#2011, protocol 2.95). For any purpose but delegation the remote issues
//! the credential, into that purpose's own record and generation file, under the same lock and the same
//! host-key checks; and each row lists those purposes' enrollment states.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Result, finish, json};
use orrery_core::canonical_json_unbounded;
use orrery_core::features::feature_enabled;
use orrery_js::json::to_value;
use orrery_js::{date, string};
use orrery_model::{AgentType, OrreryConfig, RemoteDaemonSpec};
use orrery_protocol::generated::remotes::RemoteTailnet;
use orrery_protocol::remote_access::RemoteTunnel;
use orrery_protocol::{
    RemoteEnrollmentView, RemoteEnrollmentViewEnrolled, RemoteEnrollmentViewNone, RemoteEnrollmentViewUnreadable,
    RemotePurposeEnrollmentView, RemotePurposeEnrollmentViewEnrolled, RemotePurposeEnrollmentViewNone,
    RemotePurposeEnrollmentViewUnreadable, RemoteView, RemotesBindingParams, RemotesBindingResult, RemotesEnrollParams,
    RemotesEnrollResult, RemotesListResult, RemotesTailnetBindingResult,
};
use orrery_sys::crypto;
use orrery_sys::fs::sync as fs;
use serde::Serialize;

use crate::enrollment::{
    EnrollCredential, EnrollOptions, Enrollment, IssueRequest, credential_id_of, durable_enrollment, enroll_remote,
    enrollment_file, pin_fingerprints, read_enrollment, read_issued_token, route_of,
};
use crate::purposes::{DEFAULT_PURPOSE, EnrollmentPurpose, assert_purpose_enabled, purpose_flag_off, purpose_spec};
use crate::receipts::ParentActive;
use crate::remote::{
    RemoteFiles, parse_remote_credential, read_remote_credential, remote_files, remote_profile, tailnet_of,
};

/// The principal a remote issues this workspace's credential to, for a purpose.
pub type IssuingPrincipal = Rc<dyn Fn(Option<EnrollmentPurpose>) -> LocalBoxFuture<'static, Result<String>>>;

/// When the credential an enrollment uses is looked at again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialCheck {
    /// The reviewed binding is verified.
    Verified,
    /// The enrollment lock is held, and the credential is about to be resolved there again.
    Locked,
}

pub struct RemotesSource {
    pub config_dir: String,
    /// The active generation's: its remotes, agents and pools are the ones delegation uses.
    pub config: Rc<dyn Fn() -> Rc<OrreryConfig>>,
    /// This daemon's delegation receipts (the store's `delegations/`).
    pub receipts_dir: String,
    /// Whether a parent run is still going on: only its delegations hold back an enrollment (#2606).
    pub parent_active: Option<ParentActive>,
    /// [`issuing_principal`](crate::purposes::issuing_principal): `delegate-<workspace id>` for delegation,
    /// which is also what a call without a purpose means.
    pub principal: IssuingPrincipal,
    /// Whether this daemon may write the workspace now. For a workspace the desktop app set up in
    /// first-run, whether this process still holds its writer fence; otherwise always true.
    pub admitted: Rc<dyn Fn() -> bool>,
    /// Test seam: the enrolling tunnel.
    pub tunnel: Option<Rc<dyn Fn(&str, bool) -> Rc<dyn RemoteTunnel>>>,
    /// Test seam (#1229).
    pub on_credential_check: Option<Rc<dyn Fn(CredentialCheck)>>,
}

impl RemotesSource {
    fn require_fence(&self) -> Result<()> {
        if (self.admitted)() {
            return Ok(());
        }
        Err(refused(
            "This daemon no longer holds the workspace's writer fence, so it cannot enroll a remote for it. Reconnect from the desktop app and try again.",
        )
        .with_details(json!({ "reason": "not-enrolled" })))
    }

    fn credential_check(&self, stage: CredentialCheck) {
        if let Some(on_credential_check) = &self.on_credential_check {
            on_credential_check(stage);
        }
    }
}

fn refused(message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::DelegationRefused, message)
}

fn invalid(message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::ConfigInvalid, message)
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum CredentialSource {
    Pasted,
    Saved,
    ToIssue,
}

/// Which credential an enrollment would use, from one read (#1229): one a pasted enrollment saved in its
/// own generation file, else the one at the configured credential path, else none, so the remote is to
/// issue one. With each, the file it is in and its public id (or what is there instead). Never the secret.
#[derive(PartialEq, Eq, Serialize)]
struct CredentialResolution {
    source: CredentialSource,
    /// The configured credential path, resolved.
    file: String,
    /// What that file holds: `id:<credential id>`, `none`, `unreadable` or `invalid`.
    saved: String,
    /// The pasted generation's credential: `id:<credential id>` or `none`.
    pasted: String,
}

const NO_CREDENTIAL: &str = "none";

fn resolve_credential(files: &RemoteFiles) -> CredentialResolution {
    let pasted =
        pasted_token(&files.enrollment_file).map_or_else(|| NO_CREDENTIAL.to_owned(), |token| public_id(&token));
    let saved = credential_identity(&files.credential_file);
    CredentialResolution {
        source: if pasted != NO_CREDENTIAL {
            CredentialSource::Pasted
        } else if saved != NO_CREDENTIAL {
            CredentialSource::Saved
        } else {
            CredentialSource::ToIssue
        },
        file: files.credential_file.clone(),
        saved,
        pasted,
    }
}

fn public_id(token: &str) -> String {
    format!("id:{}", credential_id_of(token))
}

/// The public id of the credential a file holds, or what is there instead. Never the secret.
fn credential_identity(file: &str) -> String {
    if !fs::exists(file) {
        return NO_CREDENTIAL.to_owned();
    }
    let Ok(text) = fs::read_text(file) else {
        return "unreadable".to_owned();
    };
    parse_remote_credential(&text).map_or_else(|| "invalid".to_owned(), |token| public_id(&token))
}

/// The credential a pasted enrollment saved in its own generation file, or `None`.
fn pasted_token(file: &str) -> Option<String> {
    let record = read_enrollment(file, DEFAULT_PURPOSE).ok()??;
    if record.issued {
        return None;
    }
    read_issued_token(file, &record)
}

/// The workflows a config's agents delegate to one remote, sorted and once each: those of agents that name
/// it as their `profile:`, and those of agents whose `pool:` lists it (#1237). What an enrollment issues that
/// remote's credential for. From packages/core/src/model/remote-pool-edits.ts.
fn workflows_delegated_to(config: &OrreryConfig, id: &str) -> Vec<String> {
    let listing = config
        .pools
        .iter()
        .filter(|pool| pool.remotes.iter().any(|remote| remote == id));
    let pools: HashSet<&str> = listing.map(|pool| pool.id.as_str()).collect();
    let mut workflows: Vec<String> = config
        .agents
        .iter()
        .filter(|agent| {
            agent.r#type == AgentType::OrreryDaemon
                && (agent.profile.as_deref() == Some(id)
                    || agent.pool.as_deref().is_some_and(|pool| pools.contains(pool)))
        })
        .filter_map(|agent| agent.workflow.clone())
        .collect();
    workflows.sort_by(|a, b| string::compare(a, b));
    workflows.dedup();
    workflows
}

/// What a remote's record for a purpose says.
enum Recorded {
    None,
    Unreadable,
    Enrolled {
        record: Box<Enrollment>,
        /// Whether the configured route is the one it was enrolled over.
        route_current: bool,
    },
}

fn recorded(remote: &RemoteDaemonSpec, file: &str, purpose: EnrollmentPurpose) -> Recorded {
    let record = match read_enrollment(file, purpose) {
        Ok(Some(record)) => record,
        Ok(None) => return Recorded::None,
        Err(_) => return Recorded::Unreadable,
    };
    if record.profile != remote.id {
        return Recorded::Unreadable;
    }
    Recorded::Enrolled {
        route_current: remote_profile(remote).is_ok_and(|profile| record.route == route_of(&profile)),
        record: Box::new(record),
    }
}

fn enrollment_view(remote: &RemoteDaemonSpec, file: &str) -> RemoteEnrollmentView {
    match recorded(remote, file, DEFAULT_PURPOSE) {
        Recorded::None => RemoteEnrollmentViewNone {}.into(),
        Recorded::Unreadable => RemoteEnrollmentViewUnreadable {}.into(),
        Recorded::Enrolled { record, route_current } => RemoteEnrollmentViewEnrolled {
            workspace_id: record.workspace_id,
            principal_id: record.principal_id,
            credential_id: record.credential_id,
            enrolled_at: record.enrolled_at,
            issued: record.issued,
            route_current,
        }
        .into(),
    }
}

/// What a remote's record for a purpose other than delegation says (#2011). Never a token.
fn purpose_view(
    config_dir: &str,
    remote: &RemoteDaemonSpec,
    purpose: EnrollmentPurpose,
) -> RemotePurposeEnrollmentView {
    match recorded(remote, &enrollment_file(config_dir, &remote.id, purpose), purpose) {
        Recorded::None => RemotePurposeEnrollmentViewNone {}.into(),
        Recorded::Unreadable => RemotePurposeEnrollmentViewUnreadable {}.into(),
        Recorded::Enrolled { record, route_current } => RemotePurposeEnrollmentViewEnrolled {
            workspace_id: record.workspace_id,
            principal_id: record.principal_id,
            credential_id: record.credential_id,
            enrolled_at: record.enrolled_at,
            expires_at: record.expires_at,
            route_current,
        }
        .into(),
    }
}

/// The purposes other than delegation this daemon can enroll over `remotes.enroll` now: those the protocol
/// names whose flags are on: `dashboard` with `daemon-dashboard`, and `coordinator` (#1898) with
/// `coordinator` and the incubating `coordinator-remote` (#1908).
fn offered_purposes() -> Vec<EnrollmentPurpose> {
    let named = EnrollmentPurpose::ALL.iter().copied();
    named
        .filter(|purpose| *purpose != DEFAULT_PURPOSE && purpose_flag_off(*purpose, feature_enabled).is_none())
        .collect()
}

fn remote_of<'a>(config: &'a OrreryConfig, id: &str) -> Result<&'a RemoteDaemonSpec> {
    config.remotes.iter().find(|remote| remote.id == id).ok_or_else(|| {
        invalid(format!(
            "No remotes[] entry in the active configuration has id {id}. Add it, save and apply, then enroll."
        ))
        .with_details(json!({ "id": id }))
    })
}

fn tailnet_bound(id: &str) -> OrreryError {
    refused(format!(
        "Remote {id} is bound to a machine on your tailnet, and this app cannot read that binding. Nothing was sent to it. Update the app, or enroll it with `orrery remote enroll {id}`."
    ))
    .with_details(json!({ "reason": "tailnet-bound", "id": id }))
}

/// What an enrollment decided on before the lock, and must still find there.
struct Review {
    id: String,
    files: RemoteFiles,
    /// Which credential this enrollment uses, read once (#1229): the binding is verified over exactly this
    /// resolution, the choice between a saved, a pasted and an issued credential is made from it, and it
    /// must still hold before the remote is asked to issue and again under the enrollment lock, before
    /// anything is sent.
    resolved: CredentialResolution,
    /// Whether the person reviewed the remote, and so whether it is held to what they saw.
    reviewed: bool,
}

impl Review {
    fn changed(&self) -> OrreryError {
        let id = &self.id;
        refused(format!(
            "Remote {id} changed since you reviewed it (its entry, credential, enrollment or pinned keys). Nothing was sent to it; review it again and enroll."
        ))
        .with_details(json!({ "reason": "remote-changed", "id": id }))
    }

    fn still_resolved(&self) -> Result<()> {
        if self.reviewed && resolve_credential(&self.files) != self.resolved {
            return Err(self.changed());
        }
        Ok(())
    }

    /// The credential at the configured path, read under the enrollment lock. With a reviewed binding, what
    /// is there (or not) must be what was resolved: a file that disappeared refuses here like one whose
    /// credential changed, rather than reading as "none on file".
    fn configured(&self, remote: &RemoteDaemonSpec) -> Result<Option<String>> {
        let file = &self.files.credential_file;
        let present = fs::exists(file);
        if self.reviewed && !present && self.resolved.saved != NO_CREDENTIAL {
            return Err(self.changed());
        }
        if !present {
            return Ok(None);
        }
        let token = read_remote_credential(remote, file)?;
        if self.reviewed && public_id(&token) != self.resolved.saved {
            return Err(self.changed());
        }
        Ok(Some(token))
    }
}

#[derive(Clone)]
pub struct RemotesModel(Rc<RemotesSource>);

impl RemotesModel {
    pub fn new(source: RemotesSource) -> Self {
        RemotesModel(Rc::new(source))
    }

    pub fn list(&self) -> RemotesListResult {
        let config = (self.0.config)();
        RemotesListResult {
            remotes: config.remotes.iter().map(|remote| self.view(remote, &config)).collect(),
            can_issue: durable_enrollment(),
        }
    }

    /// One remote as it resolves now, with its binding (#1229).
    pub fn binding(&self, params: &RemotesBindingParams) -> Result<RemotesBindingResult> {
        let config = (self.0.config)();
        let remote = remote_of(&config, &params.id)?;
        // A client that reads only this cannot see the node, so it would pick host keys by the name in
        // `destination`, which may now be another machine (#1229): it does not review it.
        if remote.tailnet.is_some() {
            return Err(tailnet_bound(&remote.id));
        }
        Ok(RemotesBindingResult {
            remote: self.view(remote, &config),
            binding: self.binding_now(remote),
        })
    }

    /// The same, with the tailnet node the remote is bound to (#1229, protocol 2.21). The only read a bound
    /// remote is reviewed through: [`binding`](Self::binding) refuses it.
    pub fn tailnet_binding(&self, params: &RemotesBindingParams) -> Result<RemotesTailnetBindingResult> {
        let config = (self.0.config)();
        let remote = remote_of(&config, &params.id)?;
        Ok(RemotesTailnetBindingResult {
            remote: self.view(remote, &config),
            binding: self.binding_now(remote),
            tailnet: tailnet_of(remote).map(|bound| RemoteTailnet {
                node: bound.node,
                name: bound.name,
            }),
        })
    }

    /// `enrolled_by` is the calling principal, as the guard authenticated it (#1899): a coordinator
    /// enrollment records it as the link's owner, and is refused without one. An enrollment once begun runs
    /// to its end, whoever still waits for it.
    pub async fn enroll(
        &self,
        params: RemotesEnrollParams,
        enrolled_by: Option<String>,
    ) -> Result<RemotesEnrollResult> {
        let model = self.clone();
        finish(async move { model.enroll_now(params, enrolled_by).await }).await
    }

    /// Each offered purpose's state for a remote, or `None` when none is offered.
    fn purposes_of(&self, remote: &RemoteDaemonSpec) -> Option<IndexMap<String, RemotePurposeEnrollmentView>> {
        let offered = offered_purposes();
        if offered.is_empty() {
            return None;
        }
        let view = |purpose| purpose_view(&self.0.config_dir, remote, purpose);
        let named = offered.into_iter().map(|purpose| (purpose.to_string(), view(purpose)));
        Some(named.collect())
    }

    fn view(&self, remote: &RemoteDaemonSpec, config: &OrreryConfig) -> RemoteView {
        let files = remote_files(&self.0.config_dir, remote);
        RemoteView {
            id: remote.id.clone(),
            name: remote.name.as_ref().unwrap_or(&remote.id).clone(),
            destination: remote.destination.clone(),
            ssh_port: remote.ssh_port,
            jump: remote.jump.as_ref().map(|jump| jump.destination.clone()),
            workflows: workflows_delegated_to(config, &remote.id),
            pinned: pin_fingerprints(&files.known_hosts_file),
            jump_pinned: jump_pinned(remote, &files),
            credential_saved: fs::exists(&files.credential_file) || pasted_token(&files.enrollment_file).is_some(),
            enrollment: enrollment_view(remote, &files.enrollment_file),
            // Only with a purpose's flag on: without one a row is what it was before purposes.
            purposes: self.purposes_of(remote),
        }
    }

    fn binding_now(&self, remote: &RemoteDaemonSpec) -> String {
        let resolved = resolve_credential(&remote_files(&self.0.config_dir, remote));
        self.binding_of(remote, &resolved)
    }

    /// Everything an enrollment of `remote` would use, hashed (#1229): the whole configured entry (route,
    /// jump host, server command and config, identity file, credential path), where its credential file
    /// resolves and the public id of the credential there, the credential a pasted enrollment saved, what the
    /// enrollment record says, and the pins. Any change gives another.
    fn binding_of(&self, remote: &RemoteDaemonSpec, credential: &CredentialResolution) -> String {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Shape<'a> {
            remote: &'a RemoteDaemonSpec,
            credential: &'a CredentialResolution,
            enrollment: RemoteEnrollmentView,
            pinned: Vec<String>,
            jump_pinned: Vec<String>,
            /// Another purpose's enrollment is part of what was reviewed, when this daemon offers any.
            #[serde(skip_serializing_if = "Option::is_none")]
            purposes: Option<IndexMap<String, RemotePurposeEnrollmentView>>,
        }
        let files = remote_files(&self.0.config_dir, remote);
        let shape = to_value(&Shape {
            remote,
            credential,
            enrollment: enrollment_view(remote, &files.enrollment_file),
            pinned: pin_fingerprints(&files.known_hosts_file),
            jump_pinned: jump_pinned(remote, &files),
            purposes: self.purposes_of(remote),
        });
        // Keys in a fixed order, so the same remote always hashes the same.
        format!("sha256:{}", crypto::sha256_hex(canonical_json_unbounded(&shape)))
    }

    async fn enroll_now(self, params: RemotesEnrollParams, enrolled_by: Option<String>) -> Result<RemotesEnrollResult> {
        let source = &self.0;
        source.require_fence()?;
        // A purpose behind a flag is refused first, by name, before the remote is even looked up.
        let purpose = params.purpose.unwrap_or(DEFAULT_PURPOSE);
        let spec = purpose_spec(purpose);
        assert_purpose_enabled(purpose, feature_enabled)?;
        let config = (source.config)();
        let remote = remote_of(&config, &params.id)?;
        let files = remote_files(&source.config_dir, remote);
        let review = Rc::new(Review {
            id: remote.id.clone(),
            resolved: resolve_credential(&files),
            files,
            reviewed: params.expect.is_some(),
        });
        // A remote bound to a tailnet node is enrolled only as reviewed through `tailnet_binding`, whose
        // node the client's advertised keys came from (#1229).
        if remote.tailnet.is_some() && !review.reviewed {
            return Err(tailnet_bound(&remote.id));
        }
        // The remote the person reviewed: checked before anything is parsed, saved, issued or contacted.
        // Enrollment then uses this resolved entry throughout.
        if let Some(expect) = &params.expect
            && self.binding_of(remote, &review.resolved) != *expect
        {
            return Err(review.changed());
        }
        source.credential_check(CredentialCheck::Verified);
        let rotate = params.rotate == Some(true);
        if params.credential.is_some() && rotate {
            return Err(invalid("A saved credential cannot be combined with issuing a new one."));
        }
        if params.expires_at.is_some() && spec.lifetime_ms.is_none() {
            return Err(invalid(format!("A credential for {} does not expire.", spec.noun)));
        }
        let profile = remote_profile(remote)?;
        let mut workflows = Vec::new();
        // A pasted credential stays in memory: enrollment proves it under its lock and saves it in a
        // generation file of its own only on the way to its commit, so a refusal leaves the current
        // enrollment and its credential exactly as they were.
        let mut token = None;
        let issue = if purpose == DEFAULT_PURPOSE {
            workflows = workflows_delegated_to(&config, &remote.id);
            if let Some(credential) = &params.credential {
                token = Some(parse_remote_credential(credential).ok_or_else(|| {
                    invalid(
                        "That is not an Orrery credential. Paste the token, or the whole output of `orrery auth issue <name> --preset client --json` on the remote (its serverCommand).",
                    )
                })?);
            }
            // As the CLI decides: a credential on file is used as given (one pasted here before, in its
            // generation file, or one saved by hand at the configured path); without one the remote issues
            // it. Which one is on file is only looked at here to choose between using it and issuing; the
            // credential itself is read by enrollment under its lock, so another enrollment that finishes
            // first cannot leave this one proving a generation it replaced. Decided from the one resolution
            // read above, never from another look at the files.
            token.is_none() && (rotate || review.resolved.source == CredentialSource::ToIssue)
        } else {
            // Any other purpose (#2011): the remote issues the credential, from the purpose's own preset,
            // into the purpose's own record and generation file. Nothing a person saved or pasted is taken,
            // and nothing of the delegation enrollment is read or written; the pins, the lock and every
            // host-key check are the same.
            if params.credential.is_some() {
                return Err(invalid(format!(
                    "The credential for {} is issued by the remote during enrollment; one pasted here is not taken.",
                    spec.noun
                )));
            }
            // A coordinator link belongs to the person who enrolled it (#1899, ADR 0014): with no
            // authenticated caller there is nobody to bind it to, so nothing is enrolled.
            if purpose == EnrollmentPurpose::Coordinator && enrolled_by.is_none() {
                return Err(refused(format!(
                    "Enrolling remote {} for the coordinator needs an authenticated caller to own the link. Nothing was sent to it.",
                    remote.id
                ))
                .with_details(json!({ "reason": "not-enrolled", "id": remote.id })));
            }
            true
        };
        source.require_fence()?;
        // Before the issuing principal is asked or the lock is taken: still that resolution.
        review.still_resolved()?;
        let credential = if issue {
            let named = (purpose != DEFAULT_PURPOSE).then_some(purpose);
            EnrollCredential::Issue(IssueRequest {
                principal: (source.principal)(named).await?,
                rotate,
                // One that is no date is no future one either, and is refused as such.
                expires_at: params
                    .expires_at
                    .map(|expires_at| date::parse(&expires_at).unwrap_or(i64::MIN)),
                enrolled_by: enrolled_by.filter(|_| purpose == EnrollmentPurpose::Coordinator),
            })
        } else if let Some(token) = token {
            EnrollCredential::Pasted { token }
        } else {
            let (review, remote) = (review.clone(), remote.clone());
            EnrollCredential::Stored {
                configured: Box::new(move || review.configured(&remote)),
            }
        };
        let warnings = Rc::new(RefCell::new(Vec::new()));
        enroll_remote(EnrollOptions {
            remote: remote.clone(),
            profile,
            known_hosts_file: review.files.known_hosts_file.clone(),
            purpose,
            file: enrollment_file(&source.config_dir, &remote.id, purpose),
            workflows,
            receipts_dir: source.receipts_dir.clone(),
            parent_active: source.parent_active.clone(),
            credential,
            warn: {
                let warnings = warnings.clone();
                Rc::new(move |message| warnings.borrow_mut().push(message.to_owned()))
            },
            host_keys: params.host_keys,
            jump_host_keys: params.jump_host_keys,
            // First under the lock, before any ssh or issuance: the credential resolution is still the
            // reviewed one (source, file and ids, including a file that appeared or went).
            locked: Some({
                let (source, review) = (source.clone(), review.clone());
                Box::new(move || {
                    source.credential_check(CredentialCheck::Locked);
                    review.still_resolved()
                })
            }),
            tunnel: source.tunnel.clone(),
            // The commit itself happens only while this daemon still holds the workspace's fence.
            before_commit: Some({
                let source = source.clone();
                Box::new(move || source.require_fence())
            }),
            after_commit: None,
        })
        .await?;
        Ok(RemotesEnrollResult {
            remote: self.view(remote, &config),
            warnings: warnings.take(),
        })
    }
}

fn jump_pinned(remote: &RemoteDaemonSpec, files: &RemoteFiles) -> Vec<String> {
    match remote.jump {
        Some(_) => pin_fingerprints(&format!("{}.jump", files.known_hosts_file)),
        None => Vec::new(),
    }
}
