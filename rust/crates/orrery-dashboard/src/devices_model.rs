//! Device pairing, inventory and revocation (#472, protocol 2.120; experimental flag
//! `mobile-companion`): the daemon's side of `devices.*` (orrery-protocol's devices.rs has the
//! flow as a client sees it).
//!
//! It joins two files and keeps them in step: the credential store, which is the authority, and
//! the device registry, which is the record (orrery-auth's devices.rs). Every operation runs inside
//! one registry transaction, so a claim, a confirmation and a delivery are each decided against the
//! file as it is under the lock, and two callers can never both win. Credentials are issued and
//! revoked inside that transaction; the registry lock is always taken first.
//!
//! What cannot be done in one atomic step across two files is made safe by sweeping, at the start
//! of every transaction:
//!
//! - a pairing past its expiry is removed and its credential revoked;
//! - a device whose credential was revoked some other way (`orrery auth revoke`) is marked
//!   revoked, and its push address deleted;
//! - a live device credential that no enrollment and no pairing names is revoked. That is what a
//!   crash between issuing a credential and recording it leaves, and what rotating a device
//!   credential by hand leaves. It fails closed: the phone pairs again.
//!
//! A device credential is delivered only against possession of the confirmed device key. A
//! confirmed pairing's status is a challenge: a nonce made here, stored with the pairing, good for
//! one answer and a minute. Polls made while it is live get the same one, so a second poll does
//! not undo a proof the device is preparing. The credential is issued by the one call whose `proof`
//! is that key's signature over the nonce, the pairing, the enrollment and the workspace as this
//! registry records them. The pairing token and pairing id alone yield nothing.
//!
//! A device credential is renewed the same way (`mobile.renew`, protocol 2.122): a challenge
//! stored with the enrollment, good for one answer and a minute and returned again to every
//! challenge-only call while it is live, and a new credential only for
//! the enrolled key's signature over it. The old credential is rotated away inside the
//! transaction, so the bearer token alone, copied off the phone, can never renew itself.
//!
//! A caller's authority is rechecked inside the transaction, after the lock is held, the way the
//! configuration methods recheck theirs: a credential revoked while the call waited changes
//! nothing. The owner's methods take the verified principal from the guard, never from params.

#[cfg(test)]
#[path = "devices_model_test.rs"]
mod tests;

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_auth::audit::{AuditActor, AuditEvent, AuditOutcome, AuditRecord, AuditSink, AuditTarget, AuditTransport};
use orrery_auth::credentials::{CredentialStore, Expiry, IssueOptions};
use orrery_auth::devices::{
    ArtifactBodies, Challenge, ClaimedDevice, DeviceFile, DeviceMode, DevicePolicyRecord, DeviceRecord, DeviceRegistry,
    PairingRecord, PairingState, device_key_fingerprint, pairing_code, parse_device_key, remove_push_address,
    same_code, verify_device_signature,
};
use orrery_auth::errors::auth_forbidden;
use orrery_auth::method::WriteCheck;
use orrery_auth::principal::{
    DeviceAudience, DeviceBinding, Grant, MobilePermission, PrincipalKind, ResourceScope, RunScope, unrestricted,
};
use orrery_base::{Clock, ErrorCode, OrreryError, Result, iso_from_ms, json, system_clock};
use orrery_js::{buffer, date, string};
use orrery_protocol::DevicePushHealth;
use orrery_protocol::devices::*;
use orrery_protocol::mobile::{
    MOBILE_RENEW_NONCE_TTL_SECONDS, MobileRenewParams, MobileRenewResult, MobileRenewResultChallenge,
    MobileRenewResultChallengeChallenge, MobileRenewResultRenewed, MobileRenewResultRenewedCredential, MobileRenewal,
    mobile_renew_proof_message,
};
use orrery_sys::crypto;

/// The verified caller of an owner method, and a recheck of its authority as it is now.
#[derive(Clone)]
pub struct DeviceAdminAuthority {
    pub principal_id: String,
    pub credential_id: Option<String>,
    /// Fails unless the caller still holds `devices.manage` under the same credential.
    pub recheck: WriteCheck,
}

/// The verified pairing credential behind a phone's call.
#[derive(Clone)]
pub struct DevicePairingAuthority {
    pub credential_id: String,
    /// Fails unless that credential is still live and still holds `mobile.pair`.
    pub recheck: WriteCheck,
}

/// The verified device credential behind a renewal, and the enrollment it is bound to.
#[derive(Clone)]
pub struct DeviceRenewAuthority {
    pub credential_id: String,
    pub enrollment_id: String,
    /// Fails unless that credential is still live, still this enrollment's and holds `mobile.read`.
    pub recheck: WriteCheck,
}

/// Push health by enrollment id.
pub type PushHealth = IndexMap<String, DevicePushHealth>;

pub struct DevicesModelOptions {
    pub registry: Rc<DeviceRegistry>,
    pub credentials: Rc<CredentialStore>,
    /// The workspace a pairing payload names and a claim must name back. Absent for a caller that
    /// only lists and revokes (`orrery devices`): the pairing methods then refuse.
    pub workspace_id: Option<String>,
    /// The push address file; an enrollment's entry is deleted when it is revoked.
    pub push_file: Option<PathBuf>,
    pub audit: Option<Rc<dyn AuditSink>>,
    pub clock: Rc<dyn Clock>,
    /// Whether this daemon serves the mobile command surface (protocol 2.124). Without it the
    /// `commands` policy is refused, so it is never stored by a daemon that would not honour it.
    pub commands: bool,
    /// Push health per enrollment (#475): whether an address is registered, the last send the
    /// provider accepted and the class of its last error. Read for `devices.list` only.
    pub push_health: Option<Rc<dyn Fn() -> Result<PushHealth>>>,
}

impl DevicesModelOptions {
    pub fn new(registry: Rc<DeviceRegistry>, credentials: Rc<CredentialStore>) -> Self {
        DevicesModelOptions {
            registry,
            credentials,
            workspace_id: None,
            push_file: None,
            audit: None,
            clock: system_clock(),
            commands: false,
            push_health: None,
        }
    }
}

/// What a transaction decided. `Ok(Err(_))` is a refusal: the call fails with it, but only after what
/// the transaction changed is written. A plain `Err` writes nothing.
type Decided<T> = Result<Result<T>>;

fn pairing_error(reason: &str, message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::DevicePairing, message).with_details(json!({ "reason": reason }))
}

/// What a phone is told, whatever went wrong: the reason is the audit log's.
fn refused_to_phone() -> OrreryError {
    pairing_error("refused", "the pairing was refused; begin a new one")
}

fn device_not_found(enrollment_id: &str) -> OrreryError {
    let message = format!("no device or pairing {enrollment_id}");
    OrreryError::new(ErrorCode::DeviceNotFound, message).with_details(json!({ "enrollmentId": enrollment_id }))
}

/// Sixteen base64url characters starting with a letter or digit: typed as a CLI argument.
fn new_id() -> String {
    loop {
        let id = buffer::to_base64url(&crypto::random_bytes::<12>());
        if id.starts_with(|first: char| first.is_ascii_alphanumeric()) {
            return id;
        }
    }
}

/// `Date.parse(end) <= now`: an end that names no time never comes.
fn is_past(end: &str, now: i64) -> bool {
    date::parse(end).is_some_and(|end| end <= now)
}

/// An optional text that says something: `""` is no value, as in JavaScript.
fn filled(text: &Option<String>) -> Option<&String> {
    text.as_ref().filter(|text| !text.is_empty())
}

/// The challenge that can be answered at `at`: `held` while it is live, with its first expiry, and
/// otherwise a new one that lasts `ttl_seconds` but never past `end`.
fn live_challenge(held: Option<&Challenge>, at: i64, ttl_seconds: i64, end: &str) -> Result<Challenge> {
    let is_live = |held: &&Challenge| date::parse(&held.expires_at).is_some_and(|end| end > at);
    if let Some(held) = held.filter(is_live) {
        return Ok(held.clone());
    }
    let end = date::parse(end).ok_or_else(|| OrreryError::plain("Invalid time value"))?;
    Ok(Challenge {
        nonce: buffer::to_base64url(&crypto::random_bytes::<32>()),
        expires_at: iso_from_ms(end.min(at + ttl_seconds * 1000)),
    })
}

/// When a device credential issued at `at` ends.
fn device_credential_end(at: i64) -> i64 {
    at + DEVICE_CREDENTIAL_TTL_DAYS * 24 * 60 * 60 * 1000
}

fn mobile_binding(enrollment_id: &str) -> Option<DeviceBinding> {
    Some(DeviceBinding {
        enrollment_id: enrollment_id.to_owned(),
        audience: DeviceAudience::Mobile,
    })
}

pub struct DevicesModel {
    registry: Rc<DeviceRegistry>,
    credentials: Rc<CredentialStore>,
    workspace: Option<String>,
    push_file: Option<PathBuf>,
    audit: Option<Rc<dyn AuditSink>>,
    clock: Rc<dyn Clock>,
    commands: bool,
    push_health: Option<Rc<dyn Fn() -> Result<PushHealth>>>,
}

impl DevicesModel {
    pub fn new(options: DevicesModelOptions) -> Self {
        let DevicesModelOptions {
            registry,
            credentials,
            workspace_id,
            push_file,
            audit,
            clock,
            commands,
            push_health,
        } = options;
        DevicesModel {
            registry,
            credentials,
            workspace: workspace_id,
            push_file,
            audit,
            clock,
            commands,
            push_health,
        }
    }

    fn workspace_id(&self) -> Result<&str> {
        match filled(&self.workspace) {
            Some(workspace) => Ok(workspace),
            None => Err(OrreryError::new(
                ErrorCode::NotSupported,
                "pairing needs a daemon that knows its workspace",
            )),
        }
    }

    // ---------------------------------------------------------------- the owner's

    pub async fn pair_begin(
        &self,
        params: &DevicesPairBeginParams,
        actor: &DeviceAdminAuthority,
    ) -> Result<DevicesPairBeginResult> {
        let workspace_id = self.workspace_id()?;
        let begin = async |draft: &mut DeviceFile| {
            (actor.recheck)()?;
            self.sweep(draft).await?;
            if draft.pairings.len() as i64 >= PAIRING_MAX_OPEN {
                let message = format!("{PAIRING_MAX_OPEN} pairings are already open; finish or revoke one first");
                return Err(pairing_error("limit", message));
            }
            let pairing_id = new_id();
            let enrollment_id = new_id();
            let created_at = self.clock.now();
            let expires_at = created_at + params.ttl_seconds.unwrap_or(PAIRING_MAX_TTL_SECONDS) * 1000;
            let scope = params.scope.as_ref().map_or_else(unrestricted, resource_scope);
            let issued = self
                .credentials
                .issue(IssueOptions {
                    principal: actor.principal_id.clone(),
                    label: Some(format!("pairing: {}", params.label)),
                    scope: Some(scope.clone()),
                    device: mobile_binding(&enrollment_id),
                    mobile_permissions: Some(vec![MobilePermission::Pair]),
                    expires_at: Some(expires_at),
                    ..IssueOptions::default()
                })
                .await?;
            let expires_at = iso_from_ms(expires_at);
            draft.pairings.push(PairingRecord {
                pairing_id: pairing_id.clone(),
                enrollment_id: enrollment_id.clone(),
                principal: actor.principal_id.clone(),
                credential_id: issued.credential.id,
                label: params.label.clone(),
                endpoint: params.endpoint.clone(),
                scope,
                state: PairingState::Open,
                failed_claims: 0,
                failed_confirms: 0,
                failed_deliveries: 0,
                delivery: None,
                created_at: iso_from_ms(created_at),
                expires_at: expires_at.clone(),
                device: None,
            });
            Ok(DevicesPairBeginResult {
                pairing_id: pairing_id.clone(),
                enrollment_id,
                payload: PairingPayload {
                    endpoint: params.endpoint.clone(),
                    workspace_id: workspace_id.to_owned(),
                    pairing_id,
                    pairing_token: issued.token,
                    expires_at: expires_at.clone(),
                },
                expires_at,
            })
        };
        self.registry.transaction(begin).await
    }

    pub async fn pair_confirm(
        &self,
        params: &DevicesPairConfirmParams,
        actor: &DeviceAdminAuthority,
    ) -> Result<DevicesPairConfirmResult> {
        let confirm = async |draft: &mut DeviceFile| -> Decided<DevicesPairConfirmResult> {
            (actor.recheck)()?;
            self.sweep(draft).await?;
            // Only the principal that began a pairing confirms it: the device will act as that principal.
            let named = |pairing: &PairingRecord| pairing.pairing_id == params.pairing_id;
            let at = draft.pairings.iter().position(named);
            let Some(at) = at.filter(|at| draft.pairings[*at].principal == actor.principal_id) else {
                let message = "no such pairing; it may have expired or been voided";
                return Err(pairing_error("not-found", message));
            };
            let pairing = &mut draft.pairings[at];
            let device = pairing
                .device
                .as_ref()
                .filter(|_| pairing.state == PairingState::Claimed);
            let Some(device) = device else {
                let message = "that pairing is not waiting for a confirmation";
                return Err(pairing_error("not-claimed", message));
            };
            let key = parse_device_key(&device.key);
            if !key.is_some_and(|key| same_code(&pairing_code(&key.der, &pairing.pairing_id), &params.code)) {
                pairing.failed_confirms += 1;
                if pairing.failed_confirms >= PAIRING_MAX_FAILED_ATTEMPTS {
                    self.void(draft, at, "confirm-attempts", None).await?;
                }
                return Ok(Err(pairing_error("code", "that is not the code for this pairing")));
            }
            pairing.state = PairingState::Confirmed;
            Ok(Ok(DevicesPairConfirmResult {
                pairing_id: pairing.pairing_id.clone(),
                enrollment_id: pairing.enrollment_id.clone(),
            }))
        };
        self.registry.transaction(confirm).await?
    }

    pub async fn list(&self, actor: &DeviceAdminAuthority) -> Result<DevicesListResult> {
        let list = async |draft: &mut DeviceFile| {
            (actor.recheck)()?;
            self.sweep(draft).await?;
            let push = self.read_push_health();
            let mut devices: Vec<&DeviceRecord> = draft.devices.iter().collect();
            devices.sort_by(|a, b| {
                string::locale_compare(&b.created_at, &a.created_at)
                    .then_with(|| string::locale_compare(&a.enrollment_id, &b.enrollment_id))
            });
            Ok(DevicesListResult {
                devices: devices
                    .into_iter()
                    .map(|device| self.device_view(device, push.as_ref()))
                    .collect(),
                pairings: draft.pairings.iter().map(pairing_view).collect(),
                as_of: self.clock.iso_now(),
            })
        };
        self.registry.transaction(list).await
    }

    pub async fn rename(
        &self,
        params: &DevicesRenameParams,
        actor: &DeviceAdminAuthority,
    ) -> Result<DevicesRenameResult> {
        let rename = async |draft: &mut DeviceFile| {
            (actor.recheck)()?;
            self.sweep(draft).await?;
            let mut devices = draft.devices.iter_mut();
            let device = devices
                .find(|device| device.enrollment_id == params.enrollment_id)
                .ok_or_else(|| device_not_found(&params.enrollment_id))?;
            device.label = params.label.clone();
            Ok(DevicesRenameResult {
                device: self.device_view(device, None),
            })
        };
        self.registry.transaction(rename).await
    }

    pub async fn set_policy(
        &self,
        params: &DevicesSetPolicyParams,
        actor: &DeviceAdminAuthority,
    ) -> Result<DevicesSetPolicyResult> {
        let policy = &params.policy;
        let mode = match policy.mode {
            DevicePolicyMode::ReadOnly => DeviceMode::ReadOnly,
            DevicePolicyMode::Commands => DeviceMode::Commands,
        };
        self.serves(mode)?;
        // No daemon serves `launch` yet (#476): a pinned list is refused, not stored for later.
        if policy.launch.as_ref().is_some_and(|launch| !launch.is_empty()) {
            let message = "a phone cannot start runs; list no workflows to launch";
            return Err(OrreryError::new(ErrorCode::NotSupported, message)
                .with_details(json!({ "reason": "launch-not-available" })));
        }
        // The whole policy is replaced: a call that does not name `artifactBodies` withdraws it.
        // `set_mode` is the call that changes the mode alone.
        let bodies = match policy.artifact_bodies {
            None | Some(DevicePolicyArtifactBodies::None) => ArtifactBodies::None,
            Some(DevicePolicyArtifactBodies::Allowlisted) => ArtifactBodies::Allowlisted,
        };
        self.store_policy(&params.enrollment_id, mode, |_| bodies, actor).await
    }

    /// Set an enrollment's mode alone (`devices.setMode`, protocol 2.171). The artifact-body grant is
    /// the one stored now, read in the same registry transaction that sets the mode, never one a
    /// caller listed earlier: a stale list in another client can neither restore a grant the owner
    /// withdrew nor widen one. Every other check is `set_policy`'s.
    pub async fn set_mode(
        &self,
        params: &DevicesSetModeParams,
        actor: &DeviceAdminAuthority,
    ) -> Result<DevicesSetModeResult> {
        let mode = match params.mode {
            DevicesSetModeParamsMode::ReadOnly => DeviceMode::ReadOnly,
            DevicesSetModeParamsMode::Commands => DeviceMode::Commands,
        };
        self.serves(mode)?;
        let held = |policy: &DevicePolicyRecord| policy.artifact_bodies.unwrap_or(ArtifactBodies::None);
        self.store_policy(&params.enrollment_id, mode, held, actor).await
    }

    /// Refused rather than stored by a daemon that does not serve commands: a recorded
    /// `commands` would start to mean something the day it does, without the owner being asked.
    fn serves(&self, mode: DeviceMode) -> Result<()> {
        if mode == DeviceMode::ReadOnly || self.commands {
            return Ok(());
        }
        Err(OrreryError::new(
            ErrorCode::NotSupported,
            "this daemon serves no mobile commands; the policy stays read-only",
        ))
    }

    /// What `set_policy` and `set_mode` write. `bodies` is given the policy held now.
    async fn store_policy(
        &self,
        enrollment_id: &str,
        mode: DeviceMode,
        bodies: impl FnOnce(&DevicePolicyRecord) -> ArtifactBodies,
        actor: &DeviceAdminAuthority,
    ) -> Result<DevicesSetPolicyResult> {
        let store = async |draft: &mut DeviceFile| {
            (actor.recheck)()?;
            self.sweep(draft).await?;
            let mut devices = draft.devices.iter_mut();
            let device = devices
                .find(|device| device.enrollment_id == enrollment_id)
                .filter(|device| filled(&device.revoked_at).is_none())
                .ok_or_else(|| device_not_found(enrollment_id))?;
            // Commands are confirmed with the user-presence key, so a device without one keeps reading.
            if mode == DeviceMode::Commands && filled(&device.confirm_key).is_none() {
                let message = "this device registered no confirmation key; pair it again to enable commands";
                return Err(OrreryError::new(ErrorCode::NotSupported, message)
                    .with_details(json!({ "reason": "no-confirm-key", "enrollmentId": device.enrollment_id })));
            }
            device.policy = DevicePolicyRecord {
                mode,
                artifact_bodies: Some(bodies(&device.policy)),
                launch: None,
            };
            // Every change is a new revision: presentations, cursors and packets made under the old
            // policy no longer match, so nothing prepared before it can be submitted after it.
            device.policy_revision = new_id();
            let result = DevicesSetPolicyResult {
                device: self.device_view(device, None),
            };
            Ok((device.credential_id.clone(), result))
        };
        let (credential_id, result) = self.registry.transaction(store).await?;
        // The device credential's own command grant follows the policy, written after it: a device
        // acts only while both say `commands`, so a failure between the two writes refuses commands
        // (the owner sets the policy again), and `read-only` refuses from its own write on.
        let granted = mode == DeviceMode::Commands;
        self.credentials
            .set_device_command_grant(&credential_id, granted)
            .await?;
        Ok(result)
    }

    /// Revoke an enrollment: mark it, revoke its credential (its open sockets close on their next
    /// check, orrery-server's socket.rs) and delete its push address. The id of a pairing that has not
    /// finished voids that pairing instead.
    pub async fn revoke(
        &self,
        params: &DevicesRevokeParams,
        actor: &DeviceAdminAuthority,
    ) -> Result<DevicesRevokeResult> {
        let revoked = |kind, revoked| DevicesRevokeResult {
            enrollment_id: params.enrollment_id.clone(),
            kind,
            revoked,
        };
        let revoke = async |draft: &mut DeviceFile| {
            (actor.recheck)()?;
            self.sweep(draft).await?;
            let named = |pairing: &PairingRecord| pairing.enrollment_id == params.enrollment_id;
            if let Some(at) = draft.pairings.iter().position(named) {
                self.void(draft, at, "revoked", Some(actor)).await?;
                return Ok(revoked(DevicesRevokeResultKind::Pairing, true));
            }
            let mut devices = draft.devices.iter_mut();
            let device = devices
                .find(|device| device.enrollment_id == params.enrollment_id)
                .ok_or_else(|| device_not_found(&params.enrollment_id))?;
            if filled(&device.revoked_at).is_some() {
                return Ok(revoked(DevicesRevokeResultKind::Device, false));
            }
            // The credential first: if the registry write then fails, the next sweep marks the device.
            self.credentials.revoke(&device.credential_id).await?;
            device.revoked_at = Some(self.clock.iso_now());
            Ok(revoked(DevicesRevokeResultKind::Device, true))
        };
        let result = self.registry.transaction(revoke).await?;
        // Also when it was already marked: an address must never outlive its enrollment.
        if result.kind == DevicesRevokeResultKind::Device
            && let Some(push_file) = &self.push_file
        {
            remove_push_address(push_file, &params.enrollment_id).await?;
        }
        Ok(result)
    }

    // ---------------------------------------------------------------- the phone's

    /// The pairing the phone's credential belongs to, never one it merely names. Without one the
    /// credential is revoked.
    async fn pairing_of(&self, draft: &DeviceFile, phone: &DevicePairingAuthority) -> Result<Option<usize>> {
        let mut pairings = draft.pairings.iter();
        let at = pairings.position(|pairing| pairing.credential_id == phone.credential_id);
        if at.is_none() {
            self.credentials.revoke(&phone.credential_id).await?;
        }
        Ok(at)
    }

    pub async fn pair_claim(
        &self,
        params: &DevicesPairClaimParams,
        phone: &DevicePairingAuthority,
    ) -> Result<DevicesPairClaimResult> {
        let workspace_id = self.workspace_id()?;
        let claim = async |draft: &mut DeviceFile| -> Decided<DevicesPairClaimResult> {
            (phone.recheck)()?;
            self.sweep(draft).await?;
            let Some(at) = self.pairing_of(draft, phone).await? else {
                return Ok(Err(refused_to_phone()));
            };
            let pairing = &mut draft.pairings[at];
            let refused = if params.pairing_id != pairing.pairing_id {
                Some("claim-other-pairing")
            } else if is_past(&pairing.expires_at, self.clock.now()) {
                Some("claim-expired")
            } else if params.workspace_id != workspace_id {
                Some("claim-wrong-workspace")
            } else if pairing.state != PairingState::Open {
                // A second claim, whoever makes it, means two parties hold the token: neither is trusted.
                Some("claim-reused")
            } else {
                None
            };
            if let Some(reason) = refused {
                self.void(draft, at, reason, None).await?;
                return Ok(Err(refused_to_phone()));
            }
            let key = parse_device_key(&params.device_key);
            // A confirmation key must be a P-256 key of its own: one key cannot be both the bearer's
            // proof of possession and the person's confirmation.
            let confirms = params
                .confirm_key
                .as_ref()
                .is_none_or(|confirm| parse_device_key(confirm).is_some() && *confirm != params.device_key);
            let message = pairing_proof_message(&PairingProof {
                pairing_id: &pairing.pairing_id,
                workspace_id,
                endpoint: &pairing.endpoint,
                confirm_key: params.confirm_key.as_deref(),
            });
            let proven = key.is_some_and(|key| confirms && verify_device_signature(&key, &message, &params.proof));
            if !proven {
                pairing.failed_claims += 1;
                if pairing.failed_claims >= PAIRING_MAX_FAILED_ATTEMPTS {
                    self.void(draft, at, "claim-attempts", None).await?;
                } else {
                    let failed = AuditOutcome::Failed;
                    self.record("devices.pairClaim", pairing, failed, "claim-proof", None);
                }
                return Ok(Err(refused_to_phone()));
            }
            pairing.state = PairingState::Claimed;
            pairing.device = Some(ClaimedDevice {
                key: params.device_key.clone(),
                name: params.device_name.clone(),
                platform: params.platform.clone(),
                app_version: params.app_version.clone(),
                confirm_key: params.confirm_key.clone(),
            });
            Ok(Ok(DevicesPairClaimResult {
                pairing_id: pairing.pairing_id.clone(),
                expires_at: pairing.expires_at.clone(),
            }))
        };
        self.registry.transaction(claim).await?
    }

    /// A proof that does not earn the credential: counted, and the third voids the pairing. The
    /// challenge it named, if any, is already spent.
    async fn refuse_proof(&self, draft: &mut DeviceFile, at: usize, reason: &str) -> Result<OrreryError> {
        let pairing = &mut draft.pairings[at];
        pairing.failed_deliveries += 1;
        if pairing.failed_deliveries >= PAIRING_MAX_FAILED_ATTEMPTS {
            self.void(draft, at, "delivery-attempts", None).await?;
        } else {
            self.record("devices.pairStatus", pairing, AuditOutcome::Failed, reason, None);
        }
        Ok(refused_to_phone())
    }

    pub async fn pair_status(
        &self,
        params: &DevicesPairStatusParams,
        phone: &DevicePairingAuthority,
    ) -> Result<DevicesPairStatusResult> {
        let workspace_id = self.workspace_id()?;
        let status = async |draft: &mut DeviceFile| -> Decided<DevicesPairStatusResult> {
            (phone.recheck)()?;
            self.sweep(draft).await?;
            let Some(at) = self.pairing_of(draft, phone).await? else {
                return Ok(Err(refused_to_phone()));
            };
            if params.pairing_id != draft.pairings[at].pairing_id {
                self.void(draft, at, "status-other-pairing", None).await?;
                return Ok(Err(refused_to_phone()));
            }
            let pairing = &mut draft.pairings[at];
            let confirmed = pairing
                .device
                .clone()
                .filter(|_| pairing.state == PairingState::Confirmed);
            let Some(claimed) = confirmed else {
                // No challenge exists before the owner confirms, so a proof here answers nothing.
                if params.proof.is_some() {
                    return Ok(Err(self.refuse_proof(draft, at, "delivery-not-confirmed").await?));
                }
                let pairing_id = pairing.pairing_id.clone();
                let expires_at = pairing.expires_at.clone();
                return Ok(Ok(match pairing.state {
                    PairingState::Open => DevicesPairStatusResultOpen { pairing_id, expires_at }.into(),
                    PairingState::Claimed => DevicesPairStatusResultClaimed { pairing_id, expires_at }.into(),
                    // Only a file changed by hand confirms a pairing that no phone claimed.
                    PairingState::Confirmed => {
                        return Err(OrreryError::plain("the pairing is confirmed but was never claimed"));
                    }
                }));
            };
            let now = self.clock.now();
            let Some(proof) = &params.proof else {
                // A poll. The pairing token alone is never enough for the credential: the answer is the
                // challenge for the confirmed key. While one is live, every poll gets that same one, with
                // its first expiry, so overlapping polls do not end a nonce the device is signing. A new
                // one is made only when none is live: none yet, the last one expired, or a proof spent it.
                let held = pairing.delivery.as_ref();
                let ttl = PAIRING_DELIVERY_NONCE_TTL_SECONDS;
                let challenge = live_challenge(held, now, ttl, &pairing.expires_at)?;
                pairing.delivery = Some(challenge.clone());
                return Ok(Ok(DevicesPairStatusResultConfirmed {
                    pairing_id: pairing.pairing_id.clone(),
                    enrollment_id: pairing.enrollment_id.clone(),
                    challenge: PairingDeliveryChallenge {
                        nonce: challenge.nonce,
                        expires_at: challenge.expires_at,
                    },
                    expires_at: pairing.expires_at.clone(),
                }
                .into()));
            };
            // A proof spends the challenge whether or not it holds: a nonce is answered once. So a
            // failed proof rotates the nonce (the next poll makes a new one) and is still counted.
            let Some(challenge) = pairing.delivery.take() else {
                return Ok(Err(self.refuse_proof(draft, at, "delivery-no-challenge").await?));
            };
            if is_past(&challenge.expires_at, now) {
                return Ok(Err(self.refuse_proof(draft, at, "delivery-challenge-expired").await?));
            }
            // The message is built from this pairing's own record, never from what the caller names, so
            // a signature over another pairing, enrollment or workspace does not verify.
            let message = pairing_delivery_proof_message(&PairingDelivery {
                pairing_id: &pairing.pairing_id,
                enrollment_id: &pairing.enrollment_id,
                workspace_id,
                nonce: &challenge.nonce,
            });
            let key = parse_device_key(&claimed.key);
            if !key.is_some_and(|key| verify_device_signature(&key, &message, proof)) {
                return Ok(Err(self.refuse_proof(draft, at, "delivery-proof").await?));
            }

            // Proven: the caller holds the key the owner confirmed. Issue the device credential now,
            // record the enrollment, and end the pairing. All inside this transaction, so the
            // credential is delivered by exactly one call.
            let created_at = self.clock.now();
            let expires_at = device_credential_end(created_at);
            let issued = self
                .credentials
                .issue(IssueOptions {
                    principal: pairing.principal.clone(),
                    label: Some(format!("device: {}", pairing.label)),
                    scope: Some(pairing.scope.clone()),
                    device: mobile_binding(&pairing.enrollment_id),
                    mobile_permissions: Some(vec![MobilePermission::Read]),
                    expires_at: Some(expires_at),
                    ..IssueOptions::default()
                })
                .await?;
            let pairing = draft.pairings.remove(at);
            let device = DeviceRecord {
                enrollment_id: pairing.enrollment_id.clone(),
                principal: pairing.principal.clone(),
                credential_id: issued.credential.id,
                device_key: claimed.key,
                confirm_key: claimed.confirm_key.filter(|key| !key.is_empty()),
                label: pairing.label.clone(),
                platform: claimed.platform,
                app_version: claimed.app_version,
                scope: pairing.scope.clone(),
                // Bodies stay on the desktop until the owner grants them with `devices.setPolicy`.
                policy: DevicePolicyRecord {
                    mode: DeviceMode::ReadOnly,
                    artifact_bodies: Some(ArtifactBodies::None),
                    launch: None,
                },
                policy_revision: new_id(),
                created_at: iso_from_ms(created_at),
                last_seen_at: Some(iso_from_ms(created_at)),
                expires_at: iso_from_ms(expires_at),
                revoked_at: None,
                renewal: None,
                commands: None,
            };
            let credential = DeviceCredential {
                token: issued.token,
                credential_id: device.credential_id.clone(),
                enrollment_id: device.enrollment_id.clone(),
                workspace_id: workspace_id.to_owned(),
                principal_id: device.principal.clone(),
                policy_revision: device.policy_revision.clone(),
                expires_at: device.expires_at.clone(),
            };
            draft.devices.push(device);
            self.credentials.revoke(&pairing.credential_id).await?;
            let succeeded = AuditOutcome::Succeeded;
            self.record("devices.pairStatus", &pairing, succeeded, "credential-delivered", None);
            Ok(Ok(DevicesPairStatusResultPaired {
                pairing_id: pairing.pairing_id,
                credential,
            }
            .into()))
        };
        self.registry.transaction(status).await?
    }

    /// Renew a device credential (`mobile.renew`). Without a proof the answer is a challenge. With
    /// one, the challenge is spent, and only the enrolled key's signature over it rotates the
    /// credential: a new secret, 30 days from now, for the same principal, scope and grants. The
    /// old credential is revoked by the same step, so every socket it opened closes.
    ///
    /// A refusal says `AUTH_FORBIDDEN` and nothing more; the reason is the audit log's. It does not
    /// revoke the enrollment: whoever holds a copied token must not be able to end the phone's
    /// access by failing on purpose. How often a device may try is the facade's rate limit.
    pub async fn renew(&self, params: &MobileRenewParams, phone: &DeviceRenewAuthority) -> Result<MobileRenewResult> {
        let workspace_id = self.workspace_id()?;
        let renew = async |draft: &mut DeviceFile| -> Decided<MobileRenewResult> {
            (phone.recheck)()?;
            self.sweep(draft).await?;
            // The enrollment is the one the caller's credential is bound to and speaks for now.
            let mut devices = draft.devices.iter_mut();
            let device = devices
                .find(|device| device.enrollment_id == phone.enrollment_id)
                .filter(|device| filled(&device.revoked_at).is_none() && device.credential_id == phone.credential_id)
                .ok_or_else(auth_forbidden)?;
            let at = self.clock.now();
            if is_past(&device.expires_at, at) {
                return Err(auth_forbidden());
            }
            let refuse = |device: &DeviceRecord, reason: &str| {
                self.record_device("mobile.renew", device, AuditOutcome::Failed, reason);
                Ok(Err(auth_forbidden()))
            };
            let Some(proof) = &params.proof else {
                // The bearer token earns a challenge and nothing else. As with a pairing's delivery
                // challenge, while one is live every challenge-only call gets that same one, with its first
                // expiry, so an overlapping call does not end a nonce the device is signing. A new one is
                // made only when none is live: none yet, the last one expired, or a proof spent it.
                let held = device.renewal.as_ref();
                let ttl = MOBILE_RENEW_NONCE_TTL_SECONDS;
                let challenge = live_challenge(held, at, ttl, &device.expires_at)?;
                device.renewal = Some(challenge.clone());
                return Ok(Ok(MobileRenewResultChallenge {
                    enrollment_id: device.enrollment_id.clone(),
                    credential_id: device.credential_id.clone(),
                    challenge: MobileRenewResultChallengeChallenge {
                        nonce: challenge.nonce,
                        expires_at: challenge.expires_at,
                    },
                }
                .into()));
            };
            // A proof spends the challenge whether or not it holds: a nonce is answered once.
            let Some(challenge) = device.renewal.take() else {
                return refuse(device, "renew-no-challenge");
            };
            if is_past(&challenge.expires_at, at) {
                return refuse(device, "renew-challenge-expired");
            }
            // Built from the registry's own record, never from what the caller names.
            let message = mobile_renew_proof_message(&MobileRenewal {
                enrollment_id: &device.enrollment_id,
                workspace_id,
                credential_id: &device.credential_id,
                nonce: &challenge.nonce,
            });
            let key = parse_device_key(&device.device_key);
            if !key.is_some_and(|key| verify_device_signature(&key, &message, proof)) {
                return refuse(device, "renew-proof");
            }

            // Proven: the caller holds the enrolled key. Rotate, and name the new credential here in
            // the same transaction. A crash between the two leaves what the sweep fails closed on.
            let expires_at = device_credential_end(at);
            let expiry = Expiry {
                expires_at: Some(expires_at),
                ttl_ms: None,
            };
            let issued = self.credentials.rotate(&device.credential_id, expiry).await?;
            device.credential_id = issued.credential.id;
            device.expires_at = iso_from_ms(expires_at);
            device.last_seen_at = Some(iso_from_ms(at));
            self.record_device("mobile.renew", device, AuditOutcome::Succeeded, "credential-renewed");
            Ok(Ok(MobileRenewResultRenewed {
                credential: MobileRenewResultRenewedCredential {
                    token: issued.token,
                    credential_id: device.credential_id.clone(),
                    enrollment_id: device.enrollment_id.clone(),
                    workspace_id: workspace_id.to_owned(),
                    principal_id: device.principal.clone(),
                    policy_revision: device.policy_revision.clone(),
                    expires_at: device.expires_at.clone(),
                },
            }
            .into()))
        };
        self.registry.transaction(renew).await?
    }

    // -------------------------------------------------------------------- inside

    /// Remove the pairing at `at` for good and revoke its credential.
    async fn void(
        &self,
        draft: &mut DeviceFile,
        at: usize,
        reason: &str,
        actor: Option<&DeviceAdminAuthority>,
    ) -> Result<()> {
        let pairing = draft.pairings.remove(at);
        self.credentials.revoke(&pairing.credential_id).await?;
        self.record("devices.pairVoid", &pairing, AuditOutcome::Succeeded, reason, actor);
        Ok(())
    }

    /// Bring the registry and the credential store back in step (see the file header).
    async fn sweep(&self, draft: &mut DeviceFile) -> Result<()> {
        let now = self.clock.now();
        let expired = |pairing: &PairingRecord| is_past(&pairing.expires_at, now);
        while let Some(at) = draft.pairings.iter().position(expired) {
            self.void(draft, at, "expired", None).await?;
        }
        let credentials = self.credentials.list();
        let live: HashSet<&str> = credentials
            .iter()
            .filter(|credential| filled(&credential.revoked_at).is_none())
            .map(|credential| credential.id.as_str())
            .collect();
        // A pairing whose credential is gone can never be claimed or polled.
        let gone = |pairing: &PairingRecord| !live.contains(pairing.credential_id.as_str());
        while let Some(at) = draft.pairings.iter().position(gone) {
            self.void(draft, at, "credential-revoked", None).await?;
        }
        for device in &mut draft.devices {
            if filled(&device.revoked_at).is_some() || live.contains(device.credential_id.as_str()) {
                continue;
            }
            let credential = credentials
                .iter()
                .find(|credential| credential.id == device.credential_id);
            let revoked_at = credential.and_then(|credential| credential.revoked_at.clone());
            device.revoked_at = Some(revoked_at.unwrap_or_else(|| self.clock.iso_now()));
            if let Some(push_file) = &self.push_file {
                remove_push_address(push_file, &device.enrollment_id).await?;
            }
        }
        let enrolled = draft
            .devices
            .iter()
            .filter(|device| filled(&device.revoked_at).is_none())
            .map(|device| &device.credential_id);
        let named: HashSet<&String> = enrolled
            .chain(draft.pairings.iter().map(|pairing| &pairing.credential_id))
            .collect();
        for credential in &credentials {
            if credential.device.is_some() && live.contains(credential.id.as_str()) && !named.contains(&credential.id) {
                self.credentials.revoke(&credential.id).await?;
            }
        }
        Ok(())
    }

    /// Push health, or none when it cannot be read: the inventory never fails over it.
    fn read_push_health(&self) -> Option<PushHealth> {
        self.push_health.as_ref()?().ok()
    }

    fn device_view(&self, device: &DeviceRecord, push: Option<&PushHealth>) -> DeviceView {
        let state = if filled(&device.revoked_at).is_some() {
            DeviceViewState::Revoked
        } else if is_past(&device.expires_at, self.clock.now()) {
            DeviceViewState::Expired
        } else {
            DeviceViewState::Active
        };
        let health = |push: &PushHealth| {
            let health = push.get(&device.enrollment_id).cloned();
            health.unwrap_or_else(|| DevicePushHealth::new(false))
        };
        DeviceView {
            enrollment_id: device.enrollment_id.clone(),
            principal: device.principal.clone(),
            credential_id: device.credential_id.clone(),
            label: device.label.clone(),
            platform: device.platform.clone(),
            app_version: device.app_version.clone(),
            device_key_fingerprint: device_key_fingerprint(&device.device_key),
            confirm_key_fingerprint: filled(&device.confirm_key).map(|key| device_key_fingerprint(key)),
            scope: device_scope(&device.scope),
            policy: device_policy(&device.policy),
            policy_revision: device.policy_revision.clone(),
            state,
            created_at: device.created_at.clone(),
            last_seen_at: filled(&device.last_seen_at).cloned(),
            expires_at: device.expires_at.clone(),
            revoked_at: filled(&device.revoked_at).cloned(),
            push: push.map(health),
        }
    }

    /// What the guard does not record: a pairing's end, and the one delivery of a credential.
    fn record(
        &self,
        operation: &str,
        pairing: &PairingRecord,
        outcome: AuditOutcome,
        reason: &str,
        actor: Option<&DeviceAdminAuthority>,
    ) {
        let principal = actor.map_or(&pairing.principal, |actor| &actor.principal_id);
        let credential = actor.and_then(|actor| actor.credential_id.as_ref());
        let target = [
            ("pairingId", &pairing.pairing_id),
            ("enrollmentId", &pairing.enrollment_id),
        ];
        let credential = credential.unwrap_or(&pairing.credential_id);
        self.audited(operation, principal, credential, &target, outcome, reason);
    }

    /// A renewal's outcome and its reason, which the phone is never told.
    fn record_device(&self, operation: &str, device: &DeviceRecord, outcome: AuditOutcome, reason: &str) {
        let target = [("enrollmentId", &device.enrollment_id)];
        let (principal, credential) = (&device.principal, &device.credential_id);
        self.audited(operation, principal, credential, &target, outcome, reason);
    }

    fn audited(
        &self,
        operation: &str,
        principal: &str,
        credential: &str,
        target: &[(&str, &String)],
        outcome: AuditOutcome,
        reason: &str,
    ) {
        let Some(audit) = &self.audit else { return };
        let target: AuditTarget = target
            .iter()
            .map(|(name, id)| ((*name).to_owned(), (*id).clone()))
            .collect();
        let at = self.clock.iso_now();
        audit.record(AuditRecord {
            actor: Some(AuditActor {
                principal: principal.to_owned(),
                kind: PrincipalKind::Credential,
                credential: Some(credential.to_owned()),
            }),
            operation: Some(operation.to_owned()),
            target: Some(target),
            reason: Some(reason.to_owned()),
            ..AuditRecord::new(at, AuditEvent::Operation, AuditTransport::Engine, outcome)
        });
    }
}

fn resource_scope(scope: &DeviceScope) -> ResourceScope {
    ResourceScope {
        workflows: match &scope.workflows {
            DeviceScopeWorkflows::All => Grant::All,
            DeviceScopeWorkflows::List(ids) => Grant::Only(ids.clone()),
        },
        runs: match scope.runs {
            DeviceScopeRuns::All => RunScope::All,
            DeviceScopeRuns::Owned => RunScope::Owned,
        },
        plans: None,
    }
}

fn device_scope(scope: &ResourceScope) -> DeviceScope {
    DeviceScope {
        workflows: match &scope.workflows {
            Grant::All => DeviceScopeWorkflows::All,
            Grant::Only(ids) => DeviceScopeWorkflows::List(ids.clone()),
        },
        runs: match scope.runs {
            RunScope::All => DeviceScopeRuns::All,
            RunScope::Owned => DeviceScopeRuns::Owned,
        },
    }
}

fn device_policy(policy: &DevicePolicyRecord) -> DevicePolicy {
    let launch = policy.launch.as_ref().map(|launch| {
        let entries = launch.iter().map(|entry| DeviceLaunchEntry {
            workflow_id: entry.workflow_id.clone(),
            workflow_revision: entry.workflow_revision.clone(),
            workflow_version: entry.workflow_version.clone(),
        });
        entries.collect()
    });
    DevicePolicy {
        mode: match policy.mode {
            DeviceMode::ReadOnly => DevicePolicyMode::ReadOnly,
            DeviceMode::Commands => DevicePolicyMode::Commands,
        },
        artifact_bodies: Some(match policy.artifact_bodies {
            None | Some(ArtifactBodies::None) => DevicePolicyArtifactBodies::None,
            Some(ArtifactBodies::Allowlisted) => DevicePolicyArtifactBodies::Allowlisted,
        }),
        launch,
    }
}

fn pairing_view(pairing: &PairingRecord) -> PairingView {
    let claimed = pairing.device.as_ref().and_then(|device| {
        let key = parse_device_key(&device.key)?;
        Some(PairingViewDevice {
            name: device.name.clone(),
            platform: device.platform.clone(),
            app_version: device.app_version.clone(),
            device_key_fingerprint: device_key_fingerprint(&device.key),
            code: pairing_code(&key.der, &pairing.pairing_id),
        })
    });
    PairingView {
        pairing_id: pairing.pairing_id.clone(),
        enrollment_id: pairing.enrollment_id.clone(),
        label: pairing.label.clone(),
        state: match pairing.state {
            PairingState::Open => PairingViewState::Open,
            PairingState::Claimed => PairingViewState::Claimed,
            PairingState::Confirmed => PairingViewState::Confirmed,
        },
        created_at: pairing.created_at.clone(),
        expires_at: pairing.expires_at.clone(),
        device: claimed,
    }
}
