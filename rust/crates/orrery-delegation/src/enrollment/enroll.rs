//! One enrollment, from the checks before anything is sent to the credentials it retires.

use std::rc::Rc;

use orrery_auth::link_proof::LinkProofOutcome;
use orrery_base::{Clock, ErrorCode, Json, OrreryError, Result, SystemClock, finish, json, node_path};
use orrery_core::features::{feature_enabled, feature_turn_on};
use orrery_js::date;
use orrery_js::json::{stringify_indent, to_value};
use orrery_model::RemoteDaemonSpec;
use orrery_protocol::remote_access::{
    ConnectionProfile, PinState, RemoteTunnel, SshTunnel, SshTunnelOptions, TunnelRefusal, mark_pin_enrolled, pin_state,
};
use orrery_protocol::{CLIENT_PROTOCOL_WINDOW, HelloResult, OperatorDiscovery, hello_offer};
use orrery_schema::Parse;
use orrery_sys::crypto;
use orrery_sys::fs::{RmOptions, sync as fs};

use super::files::write_atomic;
use super::journal::{PendingRevoke, pending_revoke_file, read_pending_revokes, write_pending_revokes};
use super::lock::EnrollmentLock;
use super::remote_cli::{AnsweredRefusal, CredentialRequest, Reached, Settling, issue_over};
use super::{
    EnrolledRoute, Enrollment, credential_id_of, durable_enrollment, normalize_fingerprint, pin_fingerprints,
    read_enrollment, read_issued_token, route_of, tailnet_dial,
};
use crate::purposes::{
    DEFAULT_PURPOSE, EnrollmentPurpose, PurposeProof, PurposeSpec, purpose_flag_off, purpose_record_name, purpose_spec,
    purpose_token_file_name,
};
use crate::receipts::{DelegationReceipts, ParentActive};
use crate::remote_client::{CallOptions, RemoteClientOptions, RemoteDaemonClient, RemoteFault};

/// Issue the credential on the remote rather than read one the person saved (#883 part 4).
#[derive(Clone, Debug, Default)]
pub struct IssueRequest {
    /// The principal the remote issues it to: this daemon's own, one per delegating workspace.
    pub principal: String,
    /// Issue a new credential even when the one an earlier enrollment issued still serves.
    pub rotate: bool,
    /// When the credential is to expire, in milliseconds, for a purpose whose credentials do (#2011).
    /// `None`: the purpose's own lifetime from now. Naming a date always issues a new credential.
    pub expires_at: Option<i64>,
    /// The coordinator purpose only (#1899): the principal on this daemon enrolling the link, as the caller
    /// authenticated it (the `remotes.enroll` call's principal). Recorded as `enrolled_by`. A credential an
    /// earlier enrollment issued is never reused for another enrolling principal.
    pub enrolled_by: Option<String>,
}

/// Where the credential comes from.
pub enum EnrollCredential {
    /// A credential the person saved.
    Saved { token: String },
    /// A new credential, not yet on file (#1206, pasted in the app). Once it is proved, under the enrollment
    /// lock, it is saved in its own generation file, which the new record names; nothing the current record
    /// uses is touched unless this enrollment commits.
    Pasted { token: String },
    /// The credential already on file (#1206), chosen under the enrollment lock, never by the caller before
    /// it: the one an earlier pasted enrollment saved in its own generation file (what the current record
    /// names), else what this reads from the remote's configured credential file. With neither, enrollment
    /// refuses and changes nothing.
    Stored {
        configured: Box<dyn Fn() -> Result<Option<String>>>,
    },
    /// The remote issues one.
    Issue(IssueRequest),
}

type Step = Box<dyn Fn() -> Result<()>>;
/// Makes the tunnel over a pin file, given whether every hop must already be pinned there.
type MakeTunnel = Rc<dyn Fn(&str, bool) -> Rc<dyn RemoteTunnel>>;

pub struct EnrollOptions {
    pub remote: RemoteDaemonSpec,
    pub profile: ConnectionProfile,
    pub known_hosts_file: String,
    /// What the credential is for (#2011). Any purpose but delegation is enrolled only with
    /// [`EnrollCredential::Issue`].
    pub purpose: EnrollmentPurpose,
    /// The purpose's record: [`enrollment_file`](super::enrollment_file).
    pub file: String,
    /// The workflows this config's agents delegate to the remote. An issued credential must be scoped to
    /// exactly these; a saved one must at least cover them.
    pub workflows: Vec<String>,
    /// This daemon's delegation receipts (the store's `delegations/`): what still depends on the current
    /// enrollment. Read only for the delegation purpose.
    pub receipts_dir: String,
    /// Whether a parent run is still going on. With it, only the delegations of such runs hold back an
    /// enrollment or a revocation (#2606); without it, every receipt that is not settled does.
    pub parent_active: Option<ParentActive>,
    pub credential: EnrollCredential,
    /// Told about anything left to tidy by hand (a stale credential that could not be revoked).
    pub warn: Rc<dyn Fn(&str)>,
    /// Fingerprints the server's key may have, from the remote itself (`ssh-keygen -l` there).
    pub host_keys: Vec<String>,
    /// The same for the jump host, when the profile has one.
    pub jump_host_keys: Vec<String>,
    /// Runs first once the enrollment lock is held, before anything is read, sent or issued: the caller's
    /// check that what it decided on before the lock still holds (#1229). A failure refuses there, with
    /// nothing changed.
    pub locked: Option<Step>,
    /// Test seam. `None` is an ssh tunnel.
    pub tunnel: Option<MakeTunnel>,
    /// Test seam: runs just before the new generation commits; a failure interrupts enrollment there.
    pub before_commit: Option<Step>,
    /// Test seam: runs just after it commits, before anything is retired; a failure interrupts there.
    pub after_commit: Option<Step>,
}

impl EnrollOptions {
    fn issue(&self) -> Option<&IssueRequest> {
        match &self.credential {
            EnrollCredential::Issue(request) => Some(request),
            _ => None,
        }
    }

    /// The remote's one enrollment lock, whatever the purpose (#2011): beside the delegation record, where
    /// it was before purposes. Every purpose's enrollment may pin a host key, and the pins are shared, so
    /// two never run at once.
    fn lock_base(&self) -> String {
        if self.purpose == DEFAULT_PURPOSE {
            return self.file.clone();
        }
        let name = purpose_record_name(&self.remote.id, DEFAULT_PURPOSE);
        node_path::join(&[node_path::dirname(&self.file), &name])
    }

    fn refuse(&self, message: impl AsRef<str>) -> OrreryError {
        self.refuse_with(message, json!({}))
    }

    fn refuse_with(&self, message: impl AsRef<str>, more: Json) -> OrreryError {
        let mut details = json!({ "reason": "not-enrolled", "profile": self.remote.id });
        if self.purpose != DEFAULT_PURPOSE {
            details["purpose"] = json!(self.purpose);
        }
        if let (Some(details), Json::Object(more)) = (details.as_object_mut(), more) {
            details.extend(more);
        }
        OrreryError::new(ErrorCode::DelegationRefused, message).with_details(details)
    }

    /// A refusal that says only why, and for which remote.
    fn refused(&self, reason: &str, message: impl AsRef<str>) -> OrreryError {
        let details = json!({ "reason": reason, "profile": self.remote.id });
        OrreryError::new(ErrorCode::DelegationRefused, message).with_details(details)
    }
}

/// Verify the hops' keys, then prove the credential and record what was proven. The person asks for this;
/// it is the only place a delegating daemon pins a host key, and only one it was given the fingerprint of.
///
/// The record is the commit point. Everything a new credential generation needs (its token file, any newly
/// pinned key) is written before it, and nothing the previous generation uses is touched until it has been
/// replaced, so an enrollment that fails or is cut off at any step leaves the previous one working. Every
/// issued credential that is not the active one is in the revocation journal from before the step that
/// could orphan it. An enrollment once begun runs to its end, whoever still waits for it.
pub async fn enroll_remote(options: EnrollOptions) -> Result<Enrollment> {
    finish(async move { enroll(&options).await }).await
}

async fn enroll(options: &EnrollOptions) -> Result<Enrollment> {
    let id = &options.remote.id;
    let spec = purpose_spec(options.purpose);
    // Checked here, not only by the caller: no credential for a purpose behind a flag is asked for with the
    // flag off.
    if let Some(off) = purpose_flag_off(options.purpose, feature_enabled) {
        let needs = feature_turn_on(off);
        return Err(options.refuse(format!("Enrolling remote {id} for {} needs {needs}.", spec.noun)));
    }
    let issue = options.issue();
    // A purpose that takes no saved credential holds only what the remote issued for it.
    if !spec.takes_saved && issue.is_none() {
        return Err(options.refuse(format!(
            "The credential for {} on remote {id} is issued by the remote during enrollment; one saved or pasted here is not taken. Nothing was sent.",
            spec.noun
        )));
    }
    if let Some(expires_at) = issue.and_then(|issue| issue.expires_at) {
        if spec.lifetime_ms.is_none() {
            return Err(OrreryError::new(
                ErrorCode::Internal,
                format!("a credential for {} does not expire", spec.noun),
            ));
        }
        if expires_at <= SystemClock.now() {
            return Err(OrreryError::new(
                ErrorCode::ConfigInvalid,
                "The credential's expiry must be a future date and time.",
            ));
        }
    }
    if issue.is_some() && spec.scoped_to_workflows && options.workflows.is_empty() {
        return Err(options.refuse(format!(
            "No agent delegates to remote {id}, so there is no workflow to issue a credential for."
        )));
    }
    if issue.is_some() && !durable_enrollment() {
        return Err(options.refuse(if spec.takes_saved {
            format!(
                "Issuing the credential for remote {id} during enrollment is not available on this platform yet: it cannot order the files it writes across a power loss. On the remote run `orrery auth issue <name> --preset {} --json`, save the token beside this config, then enroll again.",
                spec.preset.as_str()
            )
        } else {
            format!(
                "Enrolling remote {id} for {0} is not available on this platform yet: it cannot order the files it writes across a power loss, and the credential for {0} is only ever issued during enrollment.",
                spec.noun
            )
        }));
    }
    let _lock = EnrollmentLock::take(&options.lock_base(), id, issue.is_some())?;
    if let Some(locked) = &options.locked {
        locked()?;
    }
    enroll_locked(options).await
}

struct Hop<'a> {
    name: &'static str,
    file: String,
    /// Where this enrollment's tunnel looks for its pin.
    pinned_in: String,
    supplied: Vec<String>,
    flag: &'a str,
    state: PinState,
}

/// The machines ssh authenticates, with what vouches for each. Refuses one that nothing vouches for.
fn hops_of<'a>(options: &EnrollOptions) -> Result<Vec<Hop<'a>>> {
    let id = &options.remote.id;
    let hop = |name, file: String, keys: &[String], flag| {
        Ok::<_, OrreryError>(Hop {
            name,
            state: pin_state(&file),
            pinned_in: file.clone(),
            file,
            supplied: keys
                .iter()
                .map(|key| normalize_fingerprint(key))
                .collect::<Result<_>>()?,
            flag,
        })
    };
    let server = options.known_hosts_file.clone();
    let mut hops = vec![hop("server", server, &options.host_keys, "--host-key")?];
    if options.profile.jump.is_some() {
        let file = format!("{}.jump", options.known_hosts_file);
        hops.push(hop("jump host", file, &options.jump_host_keys, "--jump-host-key")?);
    } else if !options.jump_host_keys.is_empty() {
        return Err(options.refuse(format!("Remote {id} has no jump host; drop --jump-host-key.")));
    }
    for hop in &hops {
        let name = hop.name;
        if hop.state == PinState::Broken {
            return Err(options.refuse(format!(
                "The {name} pin for remote {id} ({}) is damaged. Remove it, then enroll again.",
                hop.file
            )));
        }
        if hop.state == PinState::None && hop.supplied.is_empty() {
            return Err(options.refuse(format!(
                "The {name} of remote {id} has no pinned host key, so this daemon cannot tell it is the right machine. On that machine, run `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub` and pass its SHA256:… fingerprint with {}.",
                hop.flag
            )));
        }
        // A pin already on file must still be the key the person says it is.
        if hop.state == PinState::Pinned
            && !hop.supplied.is_empty()
            && !pin_fingerprints(&hop.file).iter().any(|key| hop.supplied.contains(key))
        {
            return Err(options.refuse(format!(
                "The {name} key pinned for remote {id} is not the one given; nothing was sent."
            )));
        }
    }
    Ok(hops)
}

/// An enrollment under its lock.
struct Enrolling<'a> {
    options: &'a EnrollOptions,
    spec: &'static PurposeSpec,
    route: EnrolledRoute,
    receipts: Option<DelegationReceipts>,
    previous: Option<Enrollment>,
    previous_token: Option<String>,
    /// The journal, as it is on disk after each step.
    pending: Vec<PendingRevoke>,
    hops: Vec<Hop<'a>>,
    tunnel: Rc<dyn RemoteTunnel>,
    /// The keys the hops proved to hold. Commands and the bearer cross only once this is set.
    keys: Option<String>,
    workspace_id: Option<String>,
    /// The label of the credential this enrollment asked the remote for.
    issuing: Option<String>,
    /// A pasted credential's generation file this enrollment wrote, taken back unless it commits.
    staged: Option<String>,
    /// Once the record's publication has begun, whether it is the active one is not known until it is read
    /// back: what it names is never revoked on that doubt.
    publishing: bool,
    committed: bool,
}

/// A credential the daemon accepted, and what it answers for.
struct Proven {
    token: String,
    discovery: OperatorDiscovery,
    token_file: Option<String>,
    label: Option<String>,
    expires_at: Option<String>,
}

async fn enroll_locked(options: &EnrollOptions) -> Result<Enrollment> {
    let id = &options.remote.id;
    let purpose = options.purpose;
    let spec = purpose_spec(purpose);
    // Only delegation's enrollment is bound by running delegations; another purpose reads none.
    let receipts = spec
        .binds_delegations
        .then(|| DelegationReceipts::new(options.receipts_dir.clone()));
    // Read before anything is sent: an unreadable record or journal refuses here.
    let previous = read_enrollment(&options.file, purpose)?;
    // The active generation's credential is never pending, whatever a cut-off run left listed: this is how
    // a run cut off just before or after its commit is reconciled. For a purpose other than delegation, an
    // entry whose id was never learned is no generation's: it stays, even while no record is on file, so a
    // credential issued by a first enrollment that was cut off is still found by its label. Delegation's
    // journal is read exactly as it was before purposes.
    let active = previous.as_ref().map(|record| &record.credential_id);
    let mut pending = read_pending_revokes(&options.file, purpose)?;
    pending.retain(|entry| {
        (purpose != DEFAULT_PURPOSE && entry.credential_id.is_none()) || entry.credential_id.as_ref() != active
    });
    let previous_token = previous
        .as_ref()
        .and_then(|record| read_issued_token(&options.file, record));
    // The stored credential, resolved only now that this process holds the lock: another enrollment that
    // finished while this one waited has already replaced what was on file then.
    let saved = match &options.credential {
        EnrollCredential::Saved { token } | EnrollCredential::Pasted { token } => Some(token.clone()),
        EnrollCredential::Issue(_) => None,
        EnrollCredential::Stored { configured } => {
            let pasted = previous
                .as_ref()
                .is_some_and(|record| record.token_file.is_some() && !record.issued);
            let stored = match previous_token.clone().filter(|_| pasted) {
                Some(token) => Some(token),
                None => configured()?,
            };
            Some(stored.ok_or_else(|| {
                options.refuse(format!(
                    "No credential for remote {id} is on file now: a pasted one or one saved at its configured credential path. Nothing was changed. Paste the credential, or have the remote issue one, and enroll again."
                ))
            })?)
        }
    };
    // A re-enrollment is a new binding: delegations still running under the current one would be stranded
    // (and lose their credential on a rotation). They finish first.
    if let (Some(_), Some(receipts)) = (&previous, &receipts) {
        // Reservations were never sent under; backed out here, a session re-reserves them under whatever
        // this enrollment leaves active (it checks this lock before promoting one).
        receipts.unreserve_all(id);
        let busy = receipts.in_use(id, options.parent_active.as_ref(), None).await?;
        if busy > 0 {
            let (are, them) = if busy == 1 { (" is", "it") } else { ("s are", "them") };
            let message = format!(
                "{busy} delegation{are} still running on remote {id} under its current enrollment. Re-enrolling now would strand {them}; wait for {them} to finish (or cancel {them}), then enroll again."
            );
            let details = json!({ "reason": "enrollment-in-use", "profile": id, "delegations": busy });
            return Err(OrreryError::new(ErrorCode::DelegationRefused, message).with_details(details));
        }
    }
    let mut hops = hops_of(options)?;

    // Unpinned hops are pinned into a staging copy first, and checked against the supplied fingerprints
    // before anything else crosses the tunnel; only then do they become the pins. A pin already on file is
    // never rewritten, so the previous generation's pins stay as they were.
    let known_hosts = &options.known_hosts_file;
    let staging = hops.iter().any(|hop| hop.state == PinState::None).then(|| {
        let name = format!(".enroll-{}", crypto::random_uuid());
        node_path::join(&[node_path::dirname(known_hosts), &name])
    });
    let mut pin_file = known_hosts.clone();
    if let Some(staging) = &staging {
        pin_file = node_path::join(&[staging, "known_hosts"]);
        fs::mkdir_all_mode(staging, 0o700)?;
        for hop in &mut hops {
            hop.pinned_in = if hop.file == *known_hosts {
                pin_file.clone()
            } else {
                format!("{pin_file}.jump")
            };
            if hop.state == PinState::Pinned {
                fs::copy_file(&hop.file, &hop.pinned_in, false)?;
            }
        }
    }
    let tunnel = match &options.tunnel {
        Some(make) => make(&pin_file, staging.is_none()),
        None => {
            let mut tunnel = SshTunnelOptions::new(options.profile.clone(), pin_file);
            if staging.is_some() {
                tunnel.mark_enrolled = Some(Rc::new(|_| Ok(())));
            } else {
                tunnel.pinned_only = true;
            }
            tailnet_dial(&mut tunnel);
            Rc::new(SshTunnel::new(tunnel))
        }
    };
    let mut enrolling = Enrolling {
        options,
        spec,
        route: route_of(&options.profile),
        receipts,
        previous,
        previous_token,
        pending,
        hops,
        tunnel,
        keys: None,
        workspace_id: None,
        issuing: None,
        staged: None,
        publishing: false,
        committed: false,
    };
    let enrolled = enrolling.run(saved).await;
    enrolling.end(enrolled.as_ref().err()).await;
    if let Some(staging) = staging {
        fs::rm(staging, RmOptions::all())?;
    }
    if let Some(staged) = enrolling.staged.take()
        && !enrolling.committed
        && !enrolling.publishing
    {
        // Refused or cut off before the record was published: the pasted credential's file goes.
        fs::rm(enrolling.beside(&staged), RmOptions::force())?;
    }
    enrolled
}

impl Enrolling<'_> {
    fn id(&self) -> &str {
        &self.options.remote.id
    }

    fn beside(&self, name: &str) -> String {
        node_path::join(&[node_path::dirname(&self.options.file), name])
    }

    fn journal(&self) -> Result<()> {
        write_pending_revokes(&self.options.file, &self.pending)
    }

    /// Changes the journal's entry of the credential this enrollment asked for, and writes it.
    fn journal_issued(&mut self, change: impl FnOnce(&mut PendingRevoke)) -> Result<()> {
        let label = self.issuing.as_ref();
        if let Some(entry) = self.pending.iter_mut().find(|entry| Some(&entry.label) == label) {
            change(entry);
        }
        self.journal()
    }

    fn settling(&self) -> Settling<'_> {
        Settling {
            tunnel: &*self.tunnel,
            remote: &self.options.remote,
            file: &self.options.file,
            purpose: self.options.purpose,
            receipts: self.receipts.as_ref(),
            parent_active: self.options.parent_active.as_ref(),
            warn: &*self.options.warn,
        }
    }

    async fn run(&mut self, saved: Option<String>) -> Result<Enrollment> {
        let options = self.options;
        let id = &options.remote.id;
        let purpose = options.purpose;
        self.tunnel.open().await.map_err(|error| {
            let mut details = json!({ "reason": "tunnel", "profile": id });
            if let Some(refusal) = error.downcast_ref::<TunnelRefusal>() {
                details["tunnel"] = json!(refusal.0.as_str());
            }
            let message = format!("SSH to {id} failed: {}", error.message());
            OrreryError::new(ErrorCode::DelegationRefused, message).with_details(details)
        })?;
        for hop in self.hops.iter().filter(|hop| hop.state == PinState::None) {
            let presented = pin_fingerprints(&hop.pinned_in);
            if !presented.iter().any(|key| hop.supplied.contains(key)) {
                let keys = if presented.is_empty() {
                    "no key".to_owned()
                } else {
                    presented.join(", ")
                };
                let message = format!(
                    "The {} of remote {id} presented {keys}, which is not a fingerprint you gave. Nothing was sent to it.",
                    hop.name
                );
                return Err(options.refuse_with(message, json!({ "presented": presented })));
            }
        }
        let keys = self
            .tunnel
            .pinned_keys()
            .ok_or_else(|| options.refused("tunnel", format!("The host keys of {id} could not be pinned.")))?;
        self.keys = Some(keys.clone());
        // Verified: commands and the bearer may cross now.

        let proven = match (options.issue(), saved) {
            (Some(issue), _) => match self.reused(issue, &keys).await? {
                Some(proven) => proven,
                None => self.issued(issue, &keys).await?,
            },
            (None, saved) => self.saved(saved.unwrap_or_default()).await?,
        };
        let workspace_id = proven.discovery.target.workspace_id.clone();
        self.workspace_id = Some(workspace_id.clone());
        let credential_id = credential_id_of(&proven.token).to_owned();
        for hop in self.hops.iter().filter(|hop| hop.state == PinState::None) {
            write_atomic(&hop.file, &fs::read_text(&hop.pinned_in)?, false)?;
            mark_pin_enrolled(&hop.file)?;
        }
        let record = Enrollment {
            profile: id.clone(),
            route: self.route.clone(),
            keys: keys.clone(),
            workspace_id: workspace_id.clone(),
            principal_id: proven.discovery.principal_id,
            credential_id: credential_id.clone(),
            enrolled_at: SystemClock.iso_now(),
            issued: proven.token_file.is_some() && proven.label.is_some(),
            label: proven.label.filter(|_| proven.token_file.is_some()),
            token_file: proven.token_file,
            purpose,
            // Only a purpose other than delegation says when it expires: the delegation record keeps the
            // shape a release from before purposes reads.
            expires_at: proven.expires_at.filter(|_| purpose != DEFAULT_PURPOSE),
            // The coordinator link's owner (#1899), as the enrolling call authenticated them.
            enrolled_by: options
                .issue()
                .filter(|_| purpose == EnrollmentPurpose::Coordinator)
                .and_then(|issue| issue.enrolled_by.clone()),
        };
        // The generation being replaced is journaled before the record stops naming it, so a crash right
        // after the commit still finds it; until then the filter on the journal ignores it.
        let replaced = self
            .previous
            .as_ref()
            .filter(|previous| previous.credential_id != credential_id)
            .and_then(|previous| PendingRevoke::of(previous, "replaced by a newer enrollment"));
        if let Some(replaced) = replaced {
            self.pending.retain(|entry| entry.label != replaced.label);
            self.pending.push(replaced);
        }
        self.journal()?;
        if let Some(before_commit) = &options.before_commit {
            before_commit()?;
        }
        // Commit: the one rename that makes this generation the active one. The journal and the generation
        // file above were flushed, directory and all, before it.
        self.publishing = true;
        let was_issued = self.previous.as_ref().is_some_and(|previous| previous.issued);
        write_atomic(
            &options.file,
            &stringify_indent(&record, 2),
            options.issue().is_some() || was_issued,
        )?;
        self.committed = true;
        // A pasted credential the replaced record named in its own file is no longer used by anything.
        if let Some(previous) = self.previous.as_ref().filter(|previous| !previous.issued)
            && let Some(token_file) = &previous.token_file
            && record.token_file.as_ref() != Some(token_file)
        {
            fs::rm(self.beside(token_file), RmOptions::force())?;
        }
        if let Some(after_commit) = &options.after_commit {
            after_commit()?;
        }
        self.pending
            .retain(|entry| entry.credential_id.as_ref() != Some(&credential_id));
        self.journal()?;
        let reached = Reached {
            route: &self.route,
            keys: &keys,
            workspace_id: Some(&workspace_id),
            credential_id: Some(&credential_id),
            only: None,
            refused: None,
        };
        self.pending = self.settling().settle(&self.pending, reached).await?;
        Ok(record)
    }

    fn client(&self, token: &str) -> RemoteDaemonClient {
        let tunnel = self.tunnel.clone();
        RemoteDaemonClient::new(RemoteClientOptions {
            connect: Rc::new(move || tunnel.connect()),
            token: token.to_owned(),
            timeout_ms: None,
        })
    }

    /// Prove a credential against the daemon: its identity, and why the authority it was granted does not
    /// fit the purpose, if it does not.
    async fn prove(&self, token: &str, issued_to: Option<&str>) -> Result<(OperatorDiscovery, Option<String>)> {
        let client = self.client(token);
        let call = async |method, params| client.call(method, params, CallOptions::default()).await;
        self.prove_with(call, issued_to).await
    }

    /// [`prove`](Self::prove) for the credential on file, sent only on a connection on which the daemon first
    /// proved, without it, that it is `workspace_id` and holds that credential's record (#2011,
    /// `link_proof`): another program that answers the next connection never gets it. `None` when the daemon
    /// did not prove that; then nothing was sent.
    async fn prove_enrolled(
        &self,
        token: &str,
        workspace_id: &str,
        issued_to: &str,
    ) -> Result<Option<(OperatorDiscovery, Option<String>)>> {
        let mut proven = false;
        let client = self.client(token);
        let connection = client
            .confirmed_connection(async |ask| {
                proven = ask.link_proof(token, workspace_id).await? == LinkProofOutcome::Proven;
                Ok(())
            })
            .await?;
        if !proven {
            return Ok(None);
        }
        let call = async |method, params| connection.call(method, params).await;
        self.prove_with(call, Some(issued_to)).await.map(Some)
    }

    async fn prove_with(
        &self,
        send: impl AsyncFn(&'static str, Json) -> Result<Json>,
        issued_to: Option<&str>,
    ) -> Result<(OperatorDiscovery, Option<String>)> {
        let id = self.id();
        let call = async |method, params| {
            let answer = send(method, params).await;
            answer.map_err(|error| {
                // The remote refusing the bearer is an answer about the credential, not a fault here.
                match RemoteFault::of(&error).filter(|fault| fault.code.starts_with("AUTH_")) {
                    Some(fault) => self.options.refused(
                        "auth",
                        format!(
                            "The daemon on {id} did not accept the credential ({}); nothing was changed here.",
                            fault.code
                        ),
                    ),
                    None => error,
                }
            })
        };
        let hello = HelloResult::parse(&call("hello", hello_params("orrery-daemon/enroll")).await?)?;
        let discovery = OperatorDiscovery::parse(&call("operator.discover", json!({})).await?)?;
        if hello
            .identity
            .as_ref()
            .is_some_and(|identity| identity.workspace_id != discovery.target.workspace_id)
        {
            return Err(self.options.refused(
                "scope-changed",
                format!("The daemon on {id} named two different workspaces."),
            ));
        }
        let problem = (self.spec.authority)(&PurposeProof {
            hello: &hello,
            discovery: &discovery,
            workflows: &self.options.workflows,
            issued_to,
        });
        Ok((discovery, problem))
    }

    /// The credential an earlier enrollment issued, reused, provenance and all, while it is still bound to
    /// this very route and these keys and still grants exactly what the config delegates; `rotate`, or any
    /// of those changing, issues a new one instead. One that expires is reused only while it is not yet due
    /// for renewal, and never when a date is asked for: enrolling again before the expiry is how it is
    /// renewed (#2011). A renewal is said (#1898), so the person sees why the credential changed.
    async fn reused(&self, issue: &IssueRequest, keys: &str) -> Result<Option<Proven>> {
        let id = self.id();
        let noun = self.spec.noun;
        let warn = &self.options.warn;
        let Some(previous) = self.previous.as_ref().filter(|previous| previous.issued) else {
            return Ok(None);
        };
        let another = issue.rotate || issue.expires_at.is_some();
        let due = renewal_due(previous, self.spec);
        if !another && due {
            let why = match &previous.expires_at {
                None => "has no recorded expiry".to_owned(),
                Some(expires_at) => format!("expires at {expires_at}"),
            };
            warn(&format!(
                "The credential for {noun} issued for remote {id} earlier {why}; issuing a new one."
            ));
        }
        // A link belongs to the person who enrolled it (#1899): its credential is never carried over to
        // another, nor to one whose record named nobody.
        let mut owned = true;
        if self.options.purpose == EnrollmentPurpose::Coordinator {
            owned = previous.enrolled_by.is_some() && previous.enrolled_by == issue.enrolled_by;
            if previous.enrolled_by != issue.enrolled_by {
                let who = match previous.enrolled_by {
                    None => "with no recorded owner",
                    Some(_) => "by another person",
                };
                warn(&format!(
                    "The coordinator credential for remote {id} was enrolled {who}; issuing a new one for this enrollment."
                ));
            }
        }
        let fits = !another && previous.route == self.route && previous.keys == keys && !due && owned;
        let Some(token) = self.previous_token.as_ref().filter(|_| fits) else {
            return Ok(None);
        };
        // For a purpose with `proves_workspace` (the dashboard's) the daemon first proves, without the
        // credential, that it is the workspace enrolled; one that does not is not sent it, and a new one is
        // issued for what answers now. Delegation and the coordinator ask for no proof: their remotes need not
        // answer one (it is served with the `daemon-dashboard` flag only), so the pinned host key says where
        // the credential goes, and the workspace is checked by its answer.
        let proven = if self.spec.proves_workspace {
            self.prove_enrolled(token, &previous.workspace_id, &issue.principal)
                .await?
        } else {
            Some(self.prove(token, Some(&issue.principal)).await?)
        };
        let why = if let Some((discovery, problem)) = proven {
            match problem {
                None if discovery.target.workspace_id == previous.workspace_id => {
                    return Ok(Some(Proven {
                        token: token.clone(),
                        discovery,
                        token_file: previous.token_file.clone(),
                        label: previous.label.clone(),
                        expires_at: previous.expires_at.clone(),
                    }));
                }
                None => "the daemon names another workspace".to_owned(),
                Some(problem) => problem,
            }
        } else {
            "the daemon did not prove it is the workspace that was enrolled, so the credential was not sent to it"
                .to_owned()
        };
        warn(&format!(
            "The credential issued for remote {id} earlier no longer fits ({why}); issuing a new one."
        ));
        Ok(None)
    }

    /// A credential the remote issues now, proven and in its own generation file.
    async fn issued(&mut self, issue: &IssueRequest, keys: &str) -> Result<Proven> {
        let options = self.options;
        let id = &options.remote.id;
        let purpose = options.purpose;
        let unique = crypto::random_uuid().replace('-', "");
        let label = format!("orrery-{purpose}-{id}-{}", &unique[..16]);
        let lifetime = self.spec.lifetime_ms;
        let expires_at = lifetime.map(|ms| issue.expires_at.unwrap_or_else(|| SystemClock.now() + ms));
        // Journaled before the request: whatever becomes of the answer, the label finds it.
        self.issuing = Some(label.clone());
        self.pending.push(PendingRevoke {
            label: label.clone(),
            principal: issue.principal.clone(),
            credential_id: None,
            token_file: None,
            route: self.route.clone(),
            keys: keys.to_owned(),
            workspace_id: None,
            reason: "issued, not yet enrolled".to_owned(),
            since: SystemClock.iso_now(),
            unresolved: None,
        });
        self.journal()?;
        let request = CredentialRequest {
            principal: &issue.principal,
            workflows: &options.workflows,
            label: &label,
            expires_at,
        };
        let got = issue_over(&*self.tunnel, &options.remote, purpose, request).await?;
        let token_file = purpose_token_file_name(id, &got.credential_id, purpose);
        self.journal_issued(|entry| {
            entry.credential_id = Some(got.credential_id.clone());
            entry.token_file = Some(token_file.clone());
        })?;
        let (discovery, problem) = self.prove(&got.token, Some(&issue.principal)).await?;
        if let Some(problem) = problem {
            let noun = self.spec.noun;
            let mut details = json!({ "reason": "credential-missing", "profile": id });
            let message = if purpose == DEFAULT_PURPOSE {
                format!("The daemon on {id} did not grant the credential it issued what delegation needs: {problem}.")
            } else {
                details["purpose"] = json!(purpose);
                format!("The credential remote {id} issued for {noun} is not what {noun} may hold: {problem}.")
            };
            return Err(OrreryError::new(ErrorCode::DelegationRefused, message).with_details(details));
        }
        let workspace_id = discovery.target.workspace_id.clone();
        self.workspace_id = Some(workspace_id.clone());
        self.journal_issued(|entry| entry.workspace_id = Some(workspace_id))?;
        // The new generation's own token file: never the file the previous record names, so the previous
        // generation keeps working until its record is replaced.
        write_atomic(&self.beside(&token_file), &format!("{}\n", got.token), true)?;
        Ok(Proven {
            token: got.token,
            discovery,
            token_file: Some(token_file),
            label: Some(label),
            expires_at: got.expires_at,
        })
    }

    /// A credential the person saved or pasted.
    async fn saved(&mut self, token: String) -> Result<Proven> {
        let options = self.options;
        let id = &options.remote.id;
        let (discovery, problem) = self.prove(&token, None).await?;
        if let Some(problem) = problem {
            let message = format!("The credential saved for remote {id} cannot delegate there: {problem}.");
            return Err(options.refused("auth", message));
        }
        let credential_id = credential_id_of(&token);
        let mut proven = Proven {
            discovery,
            token_file: None,
            label: None,
            expires_at: None,
            token: token.clone(),
        };
        let same = self
            .previous
            .as_ref()
            .filter(|previous| previous.credential_id == credential_id);
        if let Some(previous) = same.filter(|previous| previous.issued || previous.token_file.is_some()) {
            // The exact credential an earlier enrollment issued keeps its provenance, however it was handed
            // back in. The same pasted credential again: its generation file is already the one in use.
            proven.token_file = previous.token_file.clone();
            proven.label = previous.label.clone().filter(|_| previous.issued);
        } else if matches!(options.credential, EnrollCredential::Pasted { .. }) {
            // Proved, under the lock: its own generation file, never the file the current record names, so a
            // refusal from here to the commit leaves the current enrollment working.
            let token_file = purpose_token_file_name(id, credential_id, options.purpose);
            write_atomic(&self.beside(&token_file), &format!("{token}\n"), durable_enrollment())?;
            self.staged = Some(token_file.clone());
            proven.token_file = Some(token_file);
        }
        Ok(proven)
    }

    /// What is left to do however the enrollment went. Cut off before the commit, the credential it issued
    /// must not stay valid; it is taken back only through the journal's proof of its issuer, like any other.
    async fn end(&mut self, error: Option<&OrreryError>) {
        let issuing = self
            .issuing
            .as_ref()
            .filter(|_| !self.committed)
            .and_then(|label| self.pending.iter().find(|entry| entry.label == *label));
        if let Some(issuing) = issuing {
            if self.publishing {
                let id = self.id();
                let purpose = self.options.purpose;
                let flag = if purpose == DEFAULT_PURPOSE {
                    String::new()
                } else {
                    format!(" --{purpose}")
                };
                (self.options.warn)(&format!(
                    "Enrollment of remote {id} stopped while publishing its record, so whether credential {} is now the active one is not known. It was left in {}; the next `orrery remote enroll {id}{flag}` settles it against whichever record is active.",
                    issuing.credential_id.as_ref().unwrap_or(&issuing.label),
                    pending_revoke_file(&self.options.file)
                ));
            } else if let Some(keys) = &self.keys {
                // Delegation and the coordinator keep the entry of a refused issue, as they did before
                // purposes.
                let refused = self.spec.forgets_refused_issue
                    && error.is_some_and(|error| error.attached::<AnsweredRefusal>().is_some());
                let reached = Reached {
                    route: &self.route,
                    keys,
                    workspace_id: self.workspace_id.as_deref(),
                    credential_id: self.previous.as_ref().map(|previous| previous.credential_id.as_str()),
                    only: Some(&issuing.label),
                    refused: refused.then_some(&issuing.label),
                };
                // On a failure the journal entry stays for the next enrollment.
                let _ = self.settling().settle(&self.pending, reached).await;
            }
        }
        self.tunnel.close().await;
    }
}

/// `hello`'s params for a client of this name.
pub(crate) fn hello_params(client: &str) -> Json {
    let mut params = json!({ "client": client });
    if let (Json::Object(params), Json::Object(offer)) = (&mut params, to_value(&hello_offer(&CLIENT_PROTOCOL_WINDOW)))
    {
        params.extend(offer);
    }
    params
}

/// Whether an issued credential that expires is due for renewal: it has no stated expiry, or the expiry is
/// within the purpose's renewal window. Never for a purpose whose credentials last until revoked.
fn renewal_due(previous: &Enrollment, spec: &PurposeSpec) -> bool {
    if spec.lifetime_ms.is_none() {
        return false;
    }
    let expires = previous.expires_at.as_deref().and_then(date::parse);
    expires.is_none_or(|expires| expires - SystemClock.now() <= spec.renew_within_ms.unwrap_or(0))
}
