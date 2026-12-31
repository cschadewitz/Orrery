//! The mobile command surface (#476, protocol 2.124; experimental flag `mobile-companion`): the
//! daemon's side of `mobile.catalog`, `mobile.commandPrepare`, `mobile.commandSubmit` and
//! `mobile.commandGet` (orrery-protocol's mobile.rs is the contract).
//!
//! A phone never borrows a desktop method. It asks for a presentation of one command, the person
//! confirms it, and the phone's confirmation key signs exactly those bytes and the daemon's nonce.
//! Only then does the command reach the shared, retry-safe services the desktop uses: #474's keyed
//! `operator.answer` and `operator.cancel` internals. `launch` is not served: a run executes under
//! a credential that holds launch authority while it runs, a device credential holds none, and a
//! phone must never borrow its person's. It stays unavailable until there is an explicit
//! least-privilege runtime authority bound to the enrollment and the workflow. The rules, in the
//! order a submission meets them:
//!
//! 1. **Who is asking and how often**: the read facade's own gate (`MobileFacade::admit_device`),
//!    then a submission allowance of its own.
//! 2. **Whether this enrollment may command at all**: its policy, as the owner set it with
//!    `devices.setPolicy` or `devices.setMode`, is `commands`, and it enrolled a confirmation key.
//!    A read-only enrollment is refused `AUTH_FORBIDDEN`, exactly like a method it may not call.
//! 3. **Which command**: a kind this daemon serves (an unknown or reserved one, or `launch`, is
//!    refused before its fields are read), with exactly that kind's target and payload.
//! 4. **Exactly this command, confirmed now**: a nonce from a live presentation of the same
//!    revision, spent by this submission whatever happens next, and the confirmation key's
//!    signature over `mobile_command_signing_message`. Then the presentation is made again and must
//!    still have the same revision, so a target that changed since the person looked is refused.
//! 5. **Once**: the `commandId` is recorded with what was signed. A resubmission of the same id
//!    with the same signed command returns the original receipt through the shared retry journal;
//!    a different command under it is refused. The journal key is derived from the `commandId`
//!    and the enrollment, so two devices of one person never share a key with each other or with
//!    the desktop.
//! 6. **As whom**: the device's own credential, and no other. Its permission and its resource
//!    scope come from that one live credential together (`device_command_principal`): the owner's
//!    `commands` policy gives it the `mobile.command` grant, which stands for exactly the one
//!    permission the kind needs, within the scope the device was paired with. No other credential
//!    of the person is consulted, so none can lend a permission or a scope. It is checked at every
//!    step and again at the effect boundary, under the run's lease. The signature and the person's
//!    confirmation are a separate condition and never widen that grant. The run's log records the
//!    human principal and the device's credential; the audit log and every receipt record
//!    `{ principalId, enrollmentId, via: "mobile" }`.
//!
//! Gate answers stay on the desktop, except a phone gate (#476, protocol 2.172): a gate its workflow
//! marked `phone: continue-or-stop` whose two options the daemon verified, on the definition the run
//! pinned, as one that continues the run and one that stops it (`phone_safe_gate`; `phone_gate_of` in
//! orrery-core). Its preparation shows Orrery's fixed words for that gate (`ANSWER_CONTINUE`,
//! `ANSWER_STOP`) with the marker's ids and step name, never the question or a label, and the marker is
//! part of the presentation revision, so a gate that changed between preparation and submission is
//! refused. Every other gate's preparation, whatever option it names, is `not-available`, with no
//! option ids and no nonce, and nothing is recorded for it. An `answer` recorded by a build from
//! before phone gates (an upgrade) is never submitted again: its retry reads its receipt from the
//! journal, read-only, and one that never settled is refused `not-available` with no effect, its
//! record kept for `mobile.commandGet`. `cancel` is served as before.
//!
//! Every failure leaves as a fixed error: `MOBILE_COMMAND_REFUSED` with a fixed reason, or one of
//! the read facade's codes. Nothing a run, a workflow or a service wrote is forwarded.

#[cfg(test)]
#[path = "mobile_commands_test.rs"]
mod tests;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::audit::{AuditActor, AuditEvent, AuditOutcome, AuditRecord, AuditSink, AuditTarget, AuditTransport};
use orrery_auth::devices::{
    DEVICE_COMMANDS_KEPT, DeviceCommandRecord, DeviceMode, DeviceRegistry, parse_device_key, verify_device_signature,
};
use orrery_auth::errors::{auth_forbidden, code_of};
use orrery_auth::guard::Authorizer;
use orrery_auth::method::{OperatorDecisionKind, OperatorDecisionTarget, RunListScope};
use orrery_auth::principal::{MobilePermission, Permission, Principal, PrincipalKind, holds_mobile};
use orrery_auth::resources::RunAccessKind;
use orrery_base::{Clock, ErrorCode, Json, OrreryError, Result, iso_from_ms, json};
use orrery_control::control::{AnswerCall, ControlModel};
use orrery_control::operator_commands::{
    OperatorAnswerCommand, OperatorCancelCommand, OperatorCommandEffects, OperatorCommandKind, OperatorCommandModel,
};
use orrery_js::json::{stringify, to_value};
use orrery_js::{buffer, string};
use orrery_model::admission_retry::{RetryAuthority, RetryLookup, RetryOptions, RetryResult};
use orrery_model::{MutationActor, RunStatus};
use orrery_protocol::mobile::*;
use orrery_protocol::{
    InputKind, InputsAnswerParams, InputsListParams, OpenInputView, OpenInputViewPhoneGate, OperatorCommandOutcome,
    RunsCancelParams,
};
use orrery_reads::ReadModel;
use orrery_run::orchestrator::{AnswerGuard, CancelGuard};
use orrery_schema::Parse as _;
use orrery_sys::crypto;
use sha2::{Digest as _, Sha256};

use crate::mobile_facade::{
    MobileBucket, MobileFacade, MobileReadAuthority, MobileViewer, mobile_error, mobile_phone_gate,
};

// ------------------------------------------------------------------ refusals

/// Why a command was refused: `MOBILE_COMMAND_REFUSALS`.
pub type MobileCommandRefusal = MobileCommandPresentationBlocked;
use MobileCommandRefusal as Refusal;

/// The one refusal a command answers with for `reason`.
pub fn mobile_command_refused(reason: MobileCommandRefusal) -> OrreryError {
    OrreryError::new(ErrorCode::MobileCommandRefused, MOBILE_COMMAND_REFUSED_MESSAGE)
        .with_details(json!({ "retryable": false, "reason": reason }))
}

/// What a refusal from a shared service means to a phone. Anything else is not a refusal.
fn service_refusal(code: &str) -> Option<MobileCommandRefusal> {
    Some(match code {
        "INPUT_STALE" => Refusal::Stale,
        "RETRY_CONFLICT" => Refusal::Conflict,
        "INPUT_ANSWERED" => Refusal::NotAvailable,
        "INPUT_OPTION_UNKNOWN" => Refusal::NotAvailable,
        "RUN_NOT_WAITING" => Refusal::NotAvailable,
        "RUN_STATE" => Refusal::NotAvailable,
        "WORKFLOW_NOT_FOUND" => Refusal::NotAvailable,
        "WORKFLOW_REVISION_MISMATCH" => Refusal::Stale,
        _ => return None,
    })
}

fn refusal_of(error: &OrreryError) -> Option<MobileCommandRefusal> {
    if !error.is(ErrorCode::MobileCommandRefused) {
        return None;
    }
    Refusal::parse(error.detail("reason")?.as_str()?)
}

/// Replace whatever was thrown by a fixed error. A refusal keeps its reason, a shared service's
/// typed refusal becomes the matching one, the read facade's codes pass as their fixed form, and
/// everything else is `MOBILE_UNAVAILABLE`.
pub fn sanitize_mobile_command_error(error: &OrreryError) -> OrreryError {
    let code = code_of(error);
    if let Some(refusal) = refusal_of(error).or_else(|| service_refusal(&code)) {
        return mobile_command_refused(refusal);
    }
    let passed = [
        MobileErrorCode::AuthRequired,
        MobileErrorCode::AuthInvalid,
        MobileErrorCode::AuthForbidden,
        MobileErrorCode::ProtocolMessage,
        MobileErrorCode::RunNotFound,
        MobileErrorCode::MobileRateLimited,
        MobileErrorCode::MobileUnavailable,
    ];
    let known = passed.into_iter().find(|candidate| candidate.as_str() == code);
    mobile_error(known.unwrap_or(MobileErrorCode::MobileUnavailable))
}

/// Whether an error says the command had no effect: its record can be let go.
fn refused_before_effect(error: &OrreryError) -> bool {
    error.is(ErrorCode::MobileCommandRefused) || code_of(error).starts_with("AUTH_")
}

fn invalid() -> OrreryError {
    mobile_error(MobileErrorCode::ProtocolMessage)
}

fn unavailable() -> OrreryError {
    mobile_error(MobileErrorCode::MobileUnavailable)
}

// ------------------------------------------------------------------ the seam

orrery_schema::string_enum! {
    /// A command kind this build knows: `MOBILE_COMMAND_KINDS`.
    pub enum MobileCommandKind {
        Answer = "answer",
        Cancel = "cancel",
        Launch = "launch",
    }
}

/// A command's target or its payload: exactly the members its kind has.
pub type MobileCommandFields = IndexMap<String, String>;

pub type MobileCommandReceiptOutcome = MobileCommandReceiptResolvedOutcome;

/// Gives the principal a command acts as, for one permission, or the `AUTH_FORBIDDEN` refusal.
pub type MobileActing = Rc<dyn Fn(&MobileViewer, Permission) -> Result<Principal>>;

/// Who a command acts for, as it is now.
pub struct MobileCommandActor {
    pub viewer: MobileViewer,
    pub attribution: MobileCommandAttribution,
    /// The verified actor the run's log records: the human principal and the device's credential.
    pub mutation_actor: MutationActor,
    authority: Rc<dyn MobileReadAuthority>,
    acting: MobileActing,
}

impl MobileCommandActor {
    /// The principal the command acts as: the device's own live credential, holding exactly
    /// `permission` within that credential's scope (`device_command_principal`). Fails with
    /// `AUTH_FORBIDDEN` unless the device may still send commands unchanged and its credential still
    /// holds the command grant for that permission.
    pub fn acting(&self, permission: Permission) -> Result<Principal> {
        (self.acting)(&recheck(&*self.authority, &self.viewer)?, permission)
    }
}

/// What a handler reports for a presentation. The surface turns it into the wire shape.
#[derive(Clone, Debug, PartialEq)]
pub struct MobilePresented {
    pub consequence: MobileConsequence,
    pub values: IndexMap<String, String>,
    pub evidence: MobileCommandPresentationEvidence,
    pub options: Option<Vec<String>>,
    /// The phone gate an `answer` confirms (2.172). Part of the revision; sent only when actionable.
    pub phone_gate: Option<MobilePhoneGate>,
    /// Why it cannot be submitted now. Absent: it can.
    pub blocked: Option<MobileCommandRefusal>,
    /// What the presentation rests on, opaque to the phone: it goes into the presentation revision,
    /// and is handed back to `submit` (an answer's #474 presentation revision, say).
    pub basis: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MobileHandlerOutcome {
    InProgress,
    Resolved {
        replayed: bool,
        outcome: MobileCommandReceiptOutcome,
        run_id: Option<String>,
        status: Option<String>,
    },
}

/// One command kind (seam 1 of the design, `MobileCommandHandler`). A coordinator agent or another
/// service registers its own without a wire change; the surface alone decides who may call it.
#[async_trait(?Send)]
pub trait MobileCommandHandler {
    fn kind(&self) -> MobileCommandKind;

    /// Read-only: what the command would do now. May fail with a fixed refusal.
    async fn present(
        &self,
        target: &MobileCommandFields,
        payload: &MobileCommandFields,
        actor: &MobileCommandActor,
    ) -> Result<MobilePresented>;

    /// Apply the command once under `idempotency_key`, or answer the receipt it already earned.
    async fn submit(
        &self,
        target: &MobileCommandFields,
        payload: &MobileCommandFields,
        basis: &str,
        idempotency_key: &str,
        actor: &Rc<MobileCommandActor>,
    ) -> Result<MobileHandlerOutcome>;

    /// The receipt under `idempotency_key`, never claiming, applying or recovering anything. `None`
    /// when there is none.
    async fn status(
        &self,
        target: &MobileCommandFields,
        idempotency_key: &str,
        actor: &Rc<MobileCommandActor>,
    ) -> Result<Option<MobileHandlerOutcome>>;
}

/// Who is asking, and one token from each bucket: the part of the read facade commands go through.
pub trait MobileDeviceGate {
    fn admit_device(&self, authority: &dyn MobileReadAuthority, buckets: &[MobileBucket]) -> Result<MobileViewer>;
}

impl MobileDeviceGate for MobileFacade {
    fn admit_device(&self, authority: &dyn MobileReadAuthority, buckets: &[MobileBucket]) -> Result<MobileViewer> {
        MobileFacade::admit_device(self, authority, buckets)
    }
}

// ------------------------------------------------------------------ the surface

pub struct MobileCommandsOptions {
    pub facade: Rc<dyn MobileDeviceGate>,
    pub registry: Rc<DeviceRegistry>,
    pub workspace_id: String,
    /// The kinds this daemon serves.
    pub handlers: Vec<Rc<dyn MobileCommandHandler>>,
    /// The device's own credential acting with one permission within its own scope, or the
    /// `AUTH_FORBIDDEN` refusal. Defaults to `device_command_principal`; never another credential.
    pub acting: Option<MobileActing>,
    pub audit: Option<Rc<dyn AuditSink>>,
    pub clock: Rc<dyn Clock>,
}

struct Prepared {
    nonce: String,
    expires_at: i64,
    policy_revision: String,
}

/// Live presentations kept per enrollment; the oldest is dropped first.
const PREPARED_KEPT: usize = 16;

pub struct MobileCommands {
    facade: Rc<dyn MobileDeviceGate>,
    registry: Rc<DeviceRegistry>,
    workspace_id: String,
    handlers: IndexMap<MobileCommandKind, Rc<dyn MobileCommandHandler>>,
    acting: MobileActing,
    audit: Option<Rc<dyn AuditSink>>,
    clock: Rc<dyn Clock>,
    /// Live nonces by enrollment and presentation revision. Memory only: a restart prepares again.
    prepared: RefCell<HashMap<String, IndexMap<String, Prepared>>>,
}

/// What the audit log says of a submission, as far as it was read.
struct Audited {
    viewer: MobileViewer,
    command_id: String,
    kind: String,
    run_id: Option<String>,
}

/// `raw ?? {}`
fn given(raw: &Json) -> Json {
    if raw.is_null() { json!({}) } else { raw.clone() }
}

impl MobileCommands {
    pub fn new(options: MobileCommandsOptions) -> Self {
        let handlers = options.handlers.into_iter().map(|handler| (handler.kind(), handler));
        MobileCommands {
            facade: options.facade,
            registry: options.registry,
            workspace_id: options.workspace_id,
            handlers: handlers.collect(),
            acting: options.acting.unwrap_or_else(|| Rc::new(device_command_principal)),
            audit: options.audit,
            clock: options.clock,
            prepared: RefCell::default(),
        }
    }

    /// `mobile.catalog`: the kinds served and the enrollment's pinned launch list.
    pub async fn catalog(&self, raw: &Json, authority: &Rc<dyn MobileReadAuthority>) -> Result<MobileCatalogResult> {
        let catalog = || {
            let viewer = self.commanding(&**authority, &[MobileBucket::Reads])?;
            MobileCatalogParams::parse(&given(raw)).map_err(|_| invalid())?;
            let served = MobileCommandKind::ALL
                .iter()
                .filter(|kind| self.handlers.contains_key(*kind));
            let catalog = MobileCatalogResult {
                policy_revision: viewer.policy_revision,
                commands: served
                    .map(|kind| MobileCatalogResultCommands { kind: kind.to_string() })
                    .collect(),
                // Reserved: no daemon serves `launch`, so no workflow is ever listed.
                launch: vec![],
                as_of: self.clock.iso_now(),
            };
            Ok(MobileCatalogResult::parse(&to_value(&catalog))?)
        };
        catalog().map_err(|error: OrreryError| sanitize_mobile_command_error(&error))
    }

    /// `mobile.commandPrepare`: the presentation, and a nonce when it can be confirmed. Changes no run.
    pub async fn prepare(
        &self,
        raw: &Json,
        authority: &Rc<dyn MobileReadAuthority>,
    ) -> Result<MobileCommandPresentation> {
        let presentation = self.presentation(raw, authority).await;
        presentation.map_err(|error| sanitize_mobile_command_error(&error))
    }

    async fn presentation(
        &self,
        raw: &Json,
        authority: &Rc<dyn MobileReadAuthority>,
    ) -> Result<MobileCommandPresentation> {
        let viewer = self.commanding(&**authority, &[MobileBucket::Reads, MobileBucket::Prepares])?;
        let params = MobileCommandPrepareParams::parse(&given(raw)).map_err(|_| invalid())?;
        let handler = self.handler(&params.kind)?;
        let kind = handler.kind();
        let (target, payload) = shaped(kind, &params.target, &params.payload)?;
        let actor = self.actor(authority, &viewer);
        let presented = handler.present(&target, &payload, &actor).await?;
        recheck(&**authority, &viewer)?;
        let revision = self.revision(&viewer, kind, &target, &payload, &presented);
        let at = self.clock.now();
        let (mut nonce, mut expires_at) = (None, None);
        if presented.blocked.is_none() {
            let prepared = Prepared {
                nonce: buffer::to_base64url(&crypto::random_bytes::<32>()),
                expires_at: at + MOBILE_COMMAND_NONCE_TTL_SECONDS * 1000,
                policy_revision: viewer.policy_revision.clone(),
            };
            nonce = Some(prepared.nonce.clone());
            expires_at = Some(iso_from_ms(prepared.expires_at));
            self.keep(&viewer.enrollment_id, &revision, prepared, at);
        }
        let page = |mut ids: Vec<String>| {
            ids.truncate(MOBILE_MAX_PAGE_SIZE as usize);
            ids
        };
        let presentation = MobileCommandPresentation {
            kind: kind.to_string(),
            target,
            payload,
            consequence: MobileCommandPresentationConsequence {
                key: presented.consequence.key().to_owned(),
                text: presented.consequence.text(&presented.values),
            },
            evidence: MobileCommandPresentationEvidence {
                completeness: presented.evidence.completeness,
                artifact_ids: page(presented.evidence.artifact_ids),
            },
            // Option ids go only with a presentation that can be confirmed: a refused one names none.
            options: presented.options.filter(|_| nonce.is_some()).map(page),
            // Likewise the phone gate: only a presentation the person can confirm carries it.
            phone_gate: presented.phone_gate.filter(|_| nonce.is_some()),
            actionable: nonce.is_some(),
            blocked: presented.blocked,
            presentation_revision: revision,
            nonce,
            expires_at,
            policy_revision: viewer.policy_revision,
            as_of: iso_from_ms(at),
        };
        Ok(MobileCommandPresentation::parse(&to_value(&presentation))?)
    }

    /// `mobile.commandSubmit`: see the file header for the order of the checks.
    pub async fn submit(&self, raw: &Json, authority: &Rc<dyn MobileReadAuthority>) -> Result<MobileCommandReceipt> {
        let mut audited = None;
        let submitted = self.submission(raw, authority, &mut audited).await;
        let submitted = submitted.map_err(|error| sanitize_mobile_command_error(&error));
        let Some(audited) = audited else { return submitted };
        match &submitted {
            Ok(MobileCommandReceipt::Resolved(receipt)) => {
                let run_id = receipt.run_id.as_ref();
                self.audit(&audited, AuditOutcome::Succeeded, receipt.outcome.as_str(), run_id);
            }
            Ok(receipt) => self.audit(&audited, AuditOutcome::Succeeded, receipt.state(), None),
            Err(fixed) => {
                let code = code_of(fixed);
                let reason = refusal_of(fixed).map_or(code, |refusal| refusal.to_string());
                self.audit(&audited, AuditOutcome::Failed, &reason, None);
            }
        }
        submitted
    }

    async fn submission(
        &self,
        raw: &Json,
        authority: &Rc<dyn MobileReadAuthority>,
        audited: &mut Option<Audited>,
    ) -> Result<MobileCommandReceipt> {
        let viewer = self.commanding(&**authority, &[MobileBucket::Commands])?;
        let params = MobileCommandSubmitParams::parse(&given(raw)).map_err(|_| invalid())?;
        let audited = audited.insert(Audited {
            viewer: viewer.clone(),
            command_id: params.command_id.clone(),
            kind: params.kind.clone(),
            run_id: None,
        });
        let handler = self.handler(&params.kind)?;
        let kind = handler.kind();
        let (target, payload) = shaped(kind, &params.target, &params.payload)?;
        audited.run_id = target.get("runId").cloned();
        let confirm_key = viewer.confirm_key.as_deref().and_then(parse_device_key);
        let confirm_key = confirm_key.ok_or_else(auth_forbidden)?;
        let digest = command_digest(kind, &target, &payload, &params.presentation_revision);
        let signed = |nonce: &str| {
            let message = mobile_command_signing_message(&MobileSignedCommand {
                workspace_id: &self.workspace_id,
                enrollment_id: &viewer.enrollment_id,
                command_id: &params.command_id,
                kind: kind.as_str(),
                presentation_revision: &params.presentation_revision,
                nonce,
                target: &target,
                payload: &payload,
            });
            verify_device_signature(&confirm_key, &message, &params.signature)
        };
        let actor = Rc::new(self.actor(authority, &viewer));
        let key = idempotency_key(&viewer.enrollment_id, &params.command_id);

        let earlier = self.record(&viewer.enrollment_id, &params.command_id)?;
        let replay = earlier.is_some();
        let basis = match earlier {
            Some(earlier) => {
                // The same id again: only the very command first signed, signed over the same nonce,
                // which a copied bearer without the key cannot produce. It gets the original receipt.
                if earlier.digest != digest {
                    return Err(mobile_command_refused(Refusal::Conflict));
                }
                if !signed(&earlier.nonce) {
                    return Err(mobile_command_refused(Refusal::Signature));
                }
                earlier.basis.unwrap_or_default()
            }
            None => {
                // A nonce is spent by the first submission that names its presentation, whatever follows.
                let prepared = self
                    .take(&viewer.enrollment_id, &params.presentation_revision)
                    .filter(|prepared| {
                        prepared.expires_at > self.clock.now() && prepared.policy_revision == viewer.policy_revision
                    })
                    .ok_or_else(|| mobile_command_refused(Refusal::Nonce))?;
                if !signed(&prepared.nonce) {
                    return Err(mobile_command_refused(Refusal::Signature));
                }
                let now = handler.present(&target, &payload, &actor).await?;
                recheck(&**authority, &viewer)?;
                if self.revision(&viewer, kind, &target, &payload, &now) != params.presentation_revision {
                    return Err(mobile_command_refused(Refusal::Stale));
                }
                if let Some(blocked) = now.blocked {
                    return Err(mobile_command_refused(blocked));
                }
                let command = DeviceCommandRecord {
                    command_id: params.command_id.clone(),
                    kind: kind.to_string(),
                    digest: digest.clone(),
                    nonce: prepared.nonce.clone(),
                    presentation_revision: params.presentation_revision.clone(),
                    basis: Some(now.basis.clone()),
                    target: target.clone(),
                    at: self.clock.iso_now(),
                };
                let recorded = self.remember(&viewer, command).await?;
                // Another submission of the same id won the record first: it is that command or none.
                if recorded.digest != digest || recorded.nonce != prepared.nonce {
                    return Err(mobile_command_refused(Refusal::Conflict));
                }
                now.basis
            }
        };

        let outcome = if kind == MobileCommandKind::Answer && replay && !is_phone_gate_basis(&basis) {
            // An answer recorded by a build from before phone gates is never applied, not even now:
            // such a record only reads its receipt from the journal (as `mobile.commandGet` does),
            // and an answer that never settled is refused with no effect. The record is kept, so the
            // lookup still reads it.
            let status = handler.status(&target, &key, &actor).await?;
            recheck(&**authority, &viewer)?;
            settled(status).ok_or_else(|| mobile_command_refused(Refusal::NotAvailable))?
        } else if kind == MobileCommandKind::Answer && replay {
            // A phone gate answer again: the journal's receipt when it settled. Otherwise the gate is
            // verified once more, exactly as it was confirmed, before the keyed answer runs (which
            // recovers an interrupted one and never records it twice).
            let status = handler.status(&target, &key, &actor).await?;
            recheck(&**authority, &viewer)?;
            match settled(status) {
                Some(status) => status,
                None => {
                    let now = handler.present(&target, &payload, &actor).await?;
                    recheck(&**authority, &viewer)?;
                    if self.revision(&viewer, kind, &target, &payload, &now) != params.presentation_revision {
                        return Err(mobile_command_refused(Refusal::Stale));
                    }
                    if let Some(blocked) = now.blocked {
                        return Err(mobile_command_refused(blocked));
                    }
                    handler.submit(&target, &payload, &basis, &key, &actor).await?
                }
            }
        } else {
            match handler.submit(&target, &payload, &basis, &key, &actor).await {
                Ok(outcome) => outcome,
                Err(error) => {
                    let fixed = sanitize_mobile_command_error(&error);
                    // Refused before any effect: the id is let go, and a resubmission must be confirmed anew.
                    if !replay && refused_before_effect(&fixed) {
                        self.forget(&viewer, &params.command_id).await;
                    }
                    return Err(fixed);
                }
            }
        };
        self.receipt(&params.command_id, kind.as_str(), &actor.attribution, outcome, replay)
    }

    /// `mobile.commandGet`: this enrollment's command by its id. Reads only; never applies anything.
    pub async fn get(&self, raw: &Json, authority: &Rc<dyn MobileReadAuthority>) -> Result<MobileCommandReceipt> {
        let found = self.lookup(raw, authority).await;
        found.map_err(|error| sanitize_mobile_command_error(&error))
    }

    async fn lookup(&self, raw: &Json, authority: &Rc<dyn MobileReadAuthority>) -> Result<MobileCommandReceipt> {
        // A lookup needs only a reading device: a receipt stays readable after commands are disabled.
        let viewer = self.facade.admit_device(&**authority, &[MobileBucket::Reads])?;
        let params = MobileCommandGetParams::parse(&given(raw)).map_err(|_| invalid())?;
        let as_of = self.clock.iso_now();
        let record = self.record(&viewer.enrollment_id, &params.command_id)?;
        let found = record.and_then(|record| {
            let handler = self.handlers.get(&MobileCommandKind::parse(&record.kind)?)?;
            Some((record, handler))
        });
        let Some((record, handler)) = found else {
            let command_id = params.command_id;
            return Ok(MobileCommandReceiptAbsent { command_id, as_of }.into());
        };
        let actor = Rc::new(self.actor(authority, &viewer));
        let key = idempotency_key(&viewer.enrollment_id, &record.command_id);
        let status = handler.status(&record.target, &key, &actor).await?;
        recheck(&**authority, &viewer)?;
        // Recorded, and not yet claimed in the journal: the submission is still on its way.
        let outcome = status.unwrap_or(MobileHandlerOutcome::InProgress);
        self.receipt(&record.command_id, &record.kind, &actor.attribution, outcome, true)
    }

    // ---------------------------------------------------------------- inside

    /// A device that may send commands now: its policy is `commands`, set by the owner.
    fn commanding(&self, authority: &dyn MobileReadAuthority, buckets: &[MobileBucket]) -> Result<MobileViewer> {
        let viewer = self.facade.admit_device(authority, buckets)?;
        if !may_command(&viewer) {
            return Err(auth_forbidden());
        }
        Ok(viewer)
    }

    fn actor(&self, authority: &Rc<dyn MobileReadAuthority>, viewer: &MobileViewer) -> MobileCommandActor {
        MobileCommandActor {
            attribution: MobileCommandAttribution {
                principal_id: viewer.principal.id.clone(),
                enrollment_id: viewer.enrollment_id.clone(),
            },
            mutation_actor: viewer.principal.actor(),
            viewer: viewer.clone(),
            authority: authority.clone(),
            acting: self.acting.clone(),
        }
    }

    fn handler(&self, kind: &str) -> Result<&Rc<dyn MobileCommandHandler>> {
        if MOBILE_RESERVED_COMMAND_KINDS.contains(&kind) {
            return Err(mobile_command_refused(Refusal::KindReserved));
        }
        let known = MobileCommandKind::parse(kind).ok_or_else(|| mobile_command_refused(Refusal::KindUnknown))?;
        // A kind this build knows and this daemon does not serve (`launch`): not available here.
        let handler = self.handlers.get(&known);
        handler.ok_or_else(|| mobile_command_refused(Refusal::NotAvailable))
    }

    fn revision(
        &self,
        viewer: &MobileViewer,
        kind: MobileCommandKind,
        target: &MobileCommandFields,
        payload: &MobileCommandFields,
        presented: &MobilePresented,
    ) -> String {
        let digest = digest_of(&json!([
            "mobile-presentation-v1",
            self.workspace_id,
            viewer.enrollment_id,
            viewer.policy_revision,
            kind,
            sorted_entries(target),
            sorted_entries(payload),
            presented.basis,
            presented.consequence.key(),
            presented.evidence.completeness,
            presented.evidence.artifact_ids,
            presented.options,
            presented.blocked,
            // A phone gate's marker as verified now: a gate whose marker, options or effects changed
            // since it was shown is a different presentation.
            presented.phone_gate.as_ref().map(|gate| [
                &gate.shape,
                &gate.workflow_id,
                &gate.step_name,
                &gate.continue_option_id,
                &gate.stop_option_id,
            ]),
        ]));
        format!("mp1_{digest}")
    }

    fn keep(&self, enrollment_id: &str, revision: &str, prepared: Prepared, at: i64) {
        let mut held = self.prepared.borrow_mut();
        let mine = held.entry(enrollment_id.to_owned()).or_default();
        mine.retain(|_, entry| entry.expires_at > at);
        // A presentation prepared again replaces the one before: its old nonce is no longer good.
        mine.shift_remove(revision);
        mine.insert(revision.to_owned(), prepared);
        while mine.len() > PREPARED_KEPT {
            mine.shift_remove_index(0);
        }
    }

    fn take(&self, enrollment_id: &str, revision: &str) -> Option<Prepared> {
        self.prepared
            .borrow_mut()
            .get_mut(enrollment_id)?
            .shift_remove(revision)
    }

    fn record(&self, enrollment_id: &str, command_id: &str) -> Result<Option<DeviceCommandRecord>> {
        let devices = self.registry.read()?.devices;
        let device = devices.into_iter().find(|device| device.enrollment_id == enrollment_id);
        let mut commands = device
            .and_then(|device| device.commands)
            .unwrap_or_default()
            .into_iter();
        Ok(commands.find(|command| command.command_id == command_id))
    }

    /// Record a command under its id, or answer the one already there. Under the registry's lock.
    async fn remember(&self, viewer: &MobileViewer, command: DeviceCommandRecord) -> Result<DeviceCommandRecord> {
        let remember = async |draft: &mut orrery_auth::devices::DeviceFile| {
            let mut devices = draft.devices.iter_mut();
            let device = devices
                .find(|device| device.enrollment_id == viewer.enrollment_id)
                .filter(|device| device.revoked_at.as_ref().is_none_or(String::is_empty))
                .filter(|device| Some(&device.credential_id) == viewer.principal.credential_id.as_ref())
                .ok_or_else(auth_forbidden)?;
            if device.policy_revision != viewer.policy_revision {
                return Err(mobile_command_refused(Refusal::Stale));
            }
            let commands = device.commands.get_or_insert_default();
            if let Some(existing) = commands.iter().find(|held| held.command_id == command.command_id) {
                return Ok(existing.clone());
            }
            commands.push(command.clone());
            commands.drain(..commands.len().saturating_sub(DEVICE_COMMANDS_KEPT));
            Ok(command)
        };
        self.registry.transaction(remember).await
    }

    async fn forget(&self, viewer: &MobileViewer, command_id: &str) {
        let forget = async |draft: &mut orrery_auth::devices::DeviceFile| {
            let mut devices = draft.devices.iter_mut();
            let device = devices.find(|device| device.enrollment_id == viewer.enrollment_id);
            if let Some(commands) = device.and_then(|device| device.commands.as_mut()) {
                commands.retain(|command| command.command_id != command_id);
            }
            Ok(())
        };
        // Kept when that fails: a lookup then reports it in progress, which is the cautious answer.
        let _ = self.registry.transaction(forget).await;
    }

    fn receipt(
        &self,
        command_id: &str,
        kind: &str,
        attribution: &MobileCommandAttribution,
        outcome: MobileHandlerOutcome,
        replay: bool,
    ) -> Result<MobileCommandReceipt> {
        let (command_id, kind) = (command_id.to_owned(), kind.to_owned());
        let (attribution, as_of) = (attribution.clone(), self.clock.iso_now());
        let receipt: MobileCommandReceipt = match outcome {
            MobileHandlerOutcome::InProgress => MobileCommandReceiptInProgress {
                command_id,
                kind,
                attribution,
                as_of,
            }
            .into(),
            MobileHandlerOutcome::Resolved {
                replayed,
                outcome,
                run_id,
                status,
            } => MobileCommandReceiptResolved {
                command_id,
                kind,
                replayed: replayed || replay,
                outcome,
                run_id,
                status,
                attribution,
                as_of,
            }
            .into(),
        };
        MobileCommandReceipt::parse(&to_value(&receipt)).map_err(|_| unavailable())
    }

    fn audit(&self, entry: &Audited, outcome: AuditOutcome, reason: &str, run_id: Option<&String>) {
        let Some(audit) = &self.audit else { return };
        let mut target: AuditTarget = [
            ("enrollmentId", entry.viewer.enrollment_id.clone()),
            ("commandId", entry.command_id.clone()),
            ("kind", string::slice(&entry.kind, 0, Some(80))),
            ("via", MobileCommandAttribution::VIA.to_owned()),
        ]
        .into_iter()
        .map(|(name, id)| (name.to_owned(), id))
        .collect();
        if let Some(run_id) = run_id.or(entry.run_id.as_ref()) {
            target.insert("runId".to_owned(), run_id.clone());
        }
        let at = self.clock.iso_now();
        audit.record(AuditRecord {
            actor: Some(AuditActor {
                principal: entry.viewer.principal.id.clone(),
                kind: PrincipalKind::Credential,
                credential: entry.viewer.principal.credential_id.clone(),
            }),
            operation: Some(MOBILE_COMMAND_SUBMIT_METHOD.to_owned()),
            target: Some(target),
            reason: Some(reason.to_owned()),
            ..AuditRecord::new(at, AuditEvent::Operation, AuditTransport::Engine, outcome)
        });
    }
}

/// The receipt of a command that is no longer on its way.
fn settled(status: Option<MobileHandlerOutcome>) -> Option<MobileHandlerOutcome> {
    status.filter(|status| !matches!(status, MobileHandlerOutcome::InProgress))
}

fn may_command(viewer: &MobileViewer) -> bool {
    let policy = viewer.policy.as_ref();
    policy.is_some_and(|policy| policy.mode == DeviceMode::Commands)
}

/// The device again, unchanged: same credential, enrollment and policy revision.
fn recheck(authority: &dyn MobileReadAuthority, viewer: &MobileViewer) -> Result<MobileViewer> {
    let latest = authority.current()?;
    if latest.enrollment_id != viewer.enrollment_id
        || latest.principal.id != viewer.principal.id
        || latest.principal.credential_id != viewer.principal.credential_id
        || latest.policy_revision != viewer.policy_revision
        || latest.confirm_key != viewer.confirm_key
        || latest.principal.scope != viewer.principal.scope
    {
        return Err(auth_forbidden());
    }
    Ok(latest)
}

/// The retry journal key for a device's command: one per enrollment and `commandId`.
pub fn idempotency_key(enrollment_id: &str, command_id: &str) -> String {
    format!("mobile:{enrollment_id}:{command_id}")
}

/// The members by name. The names are those of a command's shape, all ASCII.
fn sorted_entries(fields: &MobileCommandFields) -> Vec<(&String, &String)> {
    let mut entries: Vec<_> = fields.iter().collect();
    entries.sort_unstable();
    entries
}

fn digest_of(signed: &Json) -> String {
    buffer::to_base64url(&Sha256::digest(stringify(signed).as_bytes()))
}

pub fn command_digest(
    kind: MobileCommandKind,
    target: &MobileCommandFields,
    payload: &MobileCommandFields,
    presentation_revision: &str,
) -> String {
    digest_of(&json!([
        "mobile-command-v1",
        kind,
        sorted_entries(target),
        sorted_entries(payload),
        presentation_revision,
    ]))
}

/// A kind's exact target and payload, or the fixed refusal of malformed parameters.
fn shaped(
    kind: MobileCommandKind,
    target: &MobileCommandFields,
    payload: &MobileCommandFields,
) -> Result<(MobileCommandFields, MobileCommandFields)> {
    let shape = |part: &str, fields: &MobileCommandFields| {
        let schema = MOBILE_COMMAND_SHAPES.get(&format!("{kind}/{part}"))?;
        schema.read::<MobileCommandFields>(&to_value(fields)).ok()
    };
    let target = shape("target", target);
    target.zip(shape("payload", payload)).ok_or_else(invalid)
}

// ------------------------------------------------------------------ the operator handlers

pub struct OperatorMobileCommandOptions {
    pub workspace_id: String,
    /// Which runs a principal may act on and may see.
    pub authorizer: Rc<Authorizer>,
    /// `inputs.list`, filtered through a principal's scope.
    pub reads: Rc<ReadModel>,
    /// The control model's durable answer and cancel, reached only through the keyed #474 path.
    pub control: Rc<ControlModel>,
    pub commands: Rc<OperatorCommandModel>,
}

/// The one permission each served kind needs: what a device's `mobile.command` grant stands for.
pub const MOBILE_COMMAND_PERMISSIONS: &[(MobileCommandKind, Permission)] = &[
    (MobileCommandKind::Answer, Permission::InputsAnswer),
    (MobileCommandKind::Cancel, Permission::RunsControl),
];

/// The principal a device's command acts as (#476): the device's own credential and nothing
/// else. `viewer` is the device as it is now (`MobileReadAuthority::current` re-read its credential
/// and enrollment). It acts only while the owner's policy for the enrollment is `commands` and its
/// own live credential holds the `mobile.command` grant, and then holds exactly `permission`, one
/// of [`MOBILE_COMMAND_PERMISSIONS`], within that same credential's scope. No other credential
/// of the person is read, so a permission held on one and a scope held on another never combine.
pub fn device_command_principal(viewer: &MobileViewer, permission: Permission) -> Result<Principal> {
    let device = &viewer.principal;
    if !may_command(viewer)
        || device.device.is_none()
        || device.credential_id.is_none()
        || !holds_mobile(device, MobilePermission::Command)
        || !MOBILE_COMMAND_PERMISSIONS.iter().any(|(_, held)| *held == permission)
    {
        return Err(auth_forbidden());
    }
    Ok(Principal {
        id: device.id.clone(),
        kind: PrincipalKind::Credential,
        credential_id: device.credential_id.clone(),
        permissions: [permission].into_iter().collect(),
        scope: device.scope.clone(),
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    })
}

/// A phone gate answer's basis: its #474 presentation revision behind this prefix.
const PHONE_GATE_BASIS: &str = "phone-gate-v1:";

/// Whether a recorded answer's basis is a phone gate's: one an earlier build wrote is not.
pub fn is_phone_gate_basis(basis: &str) -> bool {
    basis.starts_with(PHONE_GATE_BASIS)
}

/// Whether a person can answer this gate from a phone and see the same decision they would see on
/// the desktop (#476, protocol 2.172). A gate's question, option ids and labels are its workflow
/// author's text, and an id such as `approve` promises nothing about what the option does, so no
/// gate is phone-safe by its words. A phone gate is: its workflow marked it
/// `phone: continue-or-stop`, and the read model verified on the definition the run pinned
/// (`ReadModel::input_phone_gate`, `phone_gate_of`) which of its exactly two options routes past it
/// and which routes to an `end` that stops the run. The phone shows Orrery's sentence for that,
/// built from the workflow id and the step name, never the author's text. Anything else, and
/// anything that does not hold together here (a live ask, a Request revision, other options), is
/// answered on the desktop: its preparation is `not-available`, lists no options and offers no nonce.
///
/// Gives the marker, and the #474 presentation revision the answer rests on.
pub fn phone_safe_gate(gate: &OpenInputView) -> Option<(&OpenInputViewPhoneGate, &str)> {
    let marker = gate.phone_gate.as_ref()?;
    let revision = gate.presentation_revision.as_deref()?;
    let offered = |id: &str| gate.options.iter().any(|option| option.id == id);
    let safe = marker.shape == "continue-or-stop"
        && gate.kind == InputKind::Decision
        && gate.live.is_none()
        && gate.revision.is_none()
        && gate.revision_action_id.is_none()
        && marker.continue_option_id != marker.stop_option_id
        && gate.options.len() == 2
        && offered(&marker.continue_option_id)
        && offered(&marker.stop_option_id);
    safe.then_some((marker, revision))
}

fn from_operator(response: RetryResult<OperatorCommandOutcome>) -> Result<MobileHandlerOutcome> {
    Ok(match response {
        RetryResult::InProgress { .. } => MobileHandlerOutcome::InProgress,
        RetryResult::Resolved { replayed, result, .. } => MobileHandlerOutcome::Resolved {
            replayed,
            // Every outcome of #474's is one of a receipt's.
            outcome: MobileCommandReceiptOutcome::parse(result.outcome.as_str()).ok_or_else(unavailable)?,
            run_id: Some(result.run_id),
            status: result.status,
        },
    })
}

/// The runs a principal may see, for its `inputs.list`.
struct VisibleRuns {
    authorizer: Rc<Authorizer>,
    principal: Principal,
}

#[async_trait(?Send)]
impl RunListScope for VisibleRuns {
    async fn visible(&self, run_id: &str) -> Result<bool> {
        let runs = &self.authorizer.runs;
        runs.allows(&self.principal, run_id, RunAccessKind::Read).await
    }
    async fn artifacts_visible(&self, run_id: &str) -> Result<bool> {
        self.visible(run_id).await
    }
    fn set_applied(&self) {}
}

impl OperatorMobileCommandOptions {
    /// Whether `principal` may act on `run_id`. To act, not to read: a run that borrows its readers
    /// grants a restricted device nothing.
    async fn allows_run(&self, principal: &Principal, run_id: &str) -> Result<bool> {
        let runs = &self.authorizer.runs;
        runs.allows(principal, run_id, RunAccessKind::Act).await
    }

    async fn visible(&self, principal: &Principal, run_id: &str) -> Result<()> {
        if !self.allows_run(principal, run_id).await? {
            return Err(mobile_error(MobileErrorCode::RunNotFound));
        }
        Ok(())
    }

    /// The status of the command under `key`, or `None` when there is none.
    async fn status(
        self: &Rc<Self>,
        command: OperatorCommandKind,
        key: &str,
        actor: &Rc<MobileCommandActor>,
        permission: Permission,
    ) -> Result<Option<MobileHandlerOutcome>> {
        let authority = self.authority(actor, permission);
        match self.commands.status(command, key, &*authority).await? {
            RetryLookup::Absent => Ok(None),
            RetryLookup::Found(found) => from_operator(found).map(Some),
        }
    }

    fn authority(self: &Rc<Self>, actor: &Rc<MobileCommandActor>, permission: Permission) -> Rc<dyn RetryAuthority> {
        Rc::new(DeviceAuthority {
            options: self.clone(),
            actor: actor.clone(),
            permission,
        })
    }
}

/// The device, asked again at every step of the keyed command and at its effect.
struct DeviceAuthority {
    options: Rc<OperatorMobileCommandOptions>,
    actor: Rc<MobileCommandActor>,
    permission: Permission,
}

#[async_trait(?Send)]
impl RetryAuthority for DeviceAuthority {
    fn principal_id(&self) -> &str {
        &self.actor.attribution.principal_id
    }
    fn workspace_id(&self) -> &str {
        &self.options.workspace_id
    }
    async fn authorize(&self, command: &Json) -> Result<()> {
        let principal = self.actor.acting(self.permission)?;
        match command.get("runId").and_then(Json::as_str) {
            Some(run_id) if self.options.allows_run(&principal, run_id).await? => Ok(()),
            _ => Err(auth_forbidden()),
        }
    }
}

/// A member of a target or payload that its shape requires.
fn field(fields: &MobileCommandFields, name: &str) -> Result<String> {
    fields.get(name).cloned().ok_or_else(invalid)
}

/// The handlers the daemon registers today. `cancel` goes through #474's keyed operator command
/// model, with the control model's cancel under the run's lease; its effect carries #474's guard,
/// so the device's authority is checked again there, immediately before the cancellation is
/// recorded. `answer` goes through #474's keyed answer the same way, and only for a phone gate
/// (`phone_safe_gate`): the answer is recorded, `resume: false`, and the run takes the gate's edge
/// when it is resumed on the desktop. `launch` is not registered.
pub fn operator_mobile_command_handlers(options: OperatorMobileCommandOptions) -> Vec<Rc<dyn MobileCommandHandler>> {
    let options = Rc::new(options);
    vec![Rc::new(AnswerHandler(options.clone())), Rc::new(CancelHandler(options))]
}

struct AnswerHandler(Rc<OperatorMobileCommandOptions>);

struct AnswerEffect {
    control: Rc<ControlModel>,
    actor: MutationActor,
}

#[async_trait(?Send)]
impl OperatorCommandEffects for AnswerEffect {
    async fn answer(&self, command: &OperatorAnswerCommand, guard: AnswerGuard) -> Result<()> {
        let answer = InputsAnswerParams {
            run_id: Some(command.run_id.clone()),
            resume: false,
            ..InputsAnswerParams::new(command.request_id.clone(), command.option_id.clone())
        };
        let call = AnswerCall {
            actor: Some(self.actor.clone()),
            authority: None,
            expected: Some(Rc::new(OperatorDecisionTarget {
                run_id: command.run_id.clone(),
                request_id: command.request_id.clone(),
                step_run_id: command.step_run_id.clone(),
                kind: OperatorDecisionKind::Decision,
                guard: Some(guard),
            })),
        };
        self.control.answer_input(answer, call).await.map(drop)
    }

    async fn cancel(&self, _: &OperatorCancelCommand, _: CancelGuard) -> Result<()> {
        Err(unavailable())
    }
}

#[async_trait(?Send)]
impl MobileCommandHandler for AnswerHandler {
    fn kind(&self) -> MobileCommandKind {
        MobileCommandKind::Answer
    }

    async fn present(
        &self,
        target: &MobileCommandFields,
        payload: &MobileCommandFields,
        actor: &MobileCommandActor,
    ) -> Result<MobilePresented> {
        let own = &self.0;
        let (run_id, option_id) = (field(target, "runId")?, field(payload, "optionId")?);
        let (step_run_id, request_id) = (field(target, "stepRunId")?, field(target, "requestId")?);
        let principal = actor.acting(Permission::InputsAnswer)?;
        own.visible(&principal, &run_id).await?;
        let params = InputsListParams {
            run_id: Some(run_id.clone()),
            ..InputsListParams::default()
        };
        let scope: Rc<dyn RunListScope> = Rc::new(VisibleRuns {
            authorizer: own.authorizer.clone(),
            principal,
        });
        let listed = own.reads.inputs_list(&params, Some(&scope)).await?;
        let mut waiting = listed.inputs.into_iter();
        let input = waiting.find(|input| input.id == request_id && input.run_id == run_id);
        let values = [("runId", &run_id), ("optionId", &option_id)];
        let mut values: IndexMap<String, String> = values.map(|(name, id)| (name.to_owned(), id.clone())).into();
        let Some(mut input) = input.filter(|input| input.step_run_id == step_run_id) else {
            return Ok(MobilePresented {
                consequence: MobileConsequence::AnswerRecordOnly,
                values,
                evidence: MobileCommandPresentationEvidence {
                    completeness: MobileCompleteness::Omitted,
                    artifact_ids: vec![],
                },
                options: None,
                phone_gate: None,
                blocked: Some(Refusal::NotAvailable),
                basis: "absent".to_owned(),
            });
        };
        input.phone_gate = own.reads.input_phone_gate(&input).await;
        let artifacts = &input.artifacts;
        let completeness = if artifacts.len() > MOBILE_MAX_PAGE_SIZE as usize {
            MobileCompleteness::Truncated
        } else {
            MobileCompleteness::Complete
        };
        let ids = artifacts.iter().take(MOBILE_MAX_PAGE_SIZE as usize);
        let evidence = MobileCommandPresentationEvidence {
            completeness,
            artifact_ids: ids.map(|artifact| artifact.id.clone()).collect(),
        };
        // Only a verified phone gate, and only one of its two options. A live ask, free text, a gate
        // whose answer would compose a protected Request revision, and every unmarked gate stay on
        // the desktop, and none of their option ids leaves.
        // A phone with no confirmation key could never sign the answer: it is offered nothing.
        let signing = actor.viewer.confirm_key.as_ref().is_some_and(|key| !key.is_empty());
        let Some((marker, revision)) = phone_safe_gate(&input).filter(|_| signing) else {
            return Ok(MobilePresented {
                consequence: MobileConsequence::AnswerRecordOnly,
                values,
                evidence,
                options: None,
                phone_gate: None,
                blocked: Some(Refusal::NotAvailable),
                basis: input.presentation_revision.unwrap_or_else(|| "none".to_owned()),
            });
        };
        let consequence = if option_id == marker.continue_option_id {
            MobileConsequence::AnswerContinue
        } else if option_id == marker.stop_option_id {
            MobileConsequence::AnswerStop
        } else {
            MobileConsequence::AnswerRecordOnly
        };
        let blocked = if consequence == MobileConsequence::AnswerRecordOnly {
            Some(Refusal::NotAvailable)
        } else if completeness != MobileCompleteness::Complete {
            Some(Refusal::EvidenceIncomplete)
        } else {
            None
        };
        values.insert("workflowId".to_owned(), marker.workflow_id.clone());
        values.insert("stepName".to_owned(), marker.step_name.clone());
        Ok(MobilePresented {
            consequence,
            values,
            evidence,
            options: Some(vec![marker.continue_option_id.clone(), marker.stop_option_id.clone()]),
            phone_gate: Some(mobile_phone_gate(marker.clone())),
            blocked,
            basis: format!("{PHONE_GATE_BASIS}{revision}"),
        })
    }

    async fn submit(
        &self,
        target: &MobileCommandFields,
        payload: &MobileCommandFields,
        basis: &str,
        idempotency_key: &str,
        actor: &Rc<MobileCommandActor>,
    ) -> Result<MobileHandlerOutcome> {
        // Only a phone gate's answer is ever applied from a phone. A basis without the prefix was
        // recorded before phone gates and is read-only (the surface never sends one here).
        let revision = basis.strip_prefix(PHONE_GATE_BASIS);
        let revision = revision.ok_or_else(|| mobile_command_refused(Refusal::NotAvailable))?;
        let command = OperatorAnswerCommand {
            presentation_revision: Some(revision.to_owned()),
            ..OperatorAnswerCommand::new(
                field(target, "runId")?,
                field(target, "stepRunId")?,
                field(target, "requestId")?,
                field(payload, "optionId")?,
            )
        };
        let effect = Rc::new(AnswerEffect {
            control: self.0.control.clone(),
            actor: actor.mutation_actor.clone(),
        });
        let authority = self.0.authority(actor, Permission::InputsAnswer);
        let retry = RetryOptions::keyed(idempotency_key);
        from_operator(self.0.commands.answer(&command, retry, authority, effect).await?)
    }

    async fn status(
        &self,
        _target: &MobileCommandFields,
        idempotency_key: &str,
        actor: &Rc<MobileCommandActor>,
    ) -> Result<Option<MobileHandlerOutcome>> {
        let command = OperatorCommandKind::Answer;
        self.0
            .status(command, idempotency_key, actor, Permission::InputsAnswer)
            .await
    }
}

struct CancelHandler(Rc<OperatorMobileCommandOptions>);

/// The guarded cancel, as the device's credential.
struct CancelEffect {
    control: Rc<ControlModel>,
    actor: MutationActor,
}

#[async_trait(?Send)]
impl OperatorCommandEffects for CancelEffect {
    async fn answer(&self, _: &OperatorAnswerCommand, _: AnswerGuard) -> Result<()> {
        Err(unavailable())
    }

    async fn cancel(&self, command: &OperatorCancelCommand, guard: CancelGuard) -> Result<()> {
        let params = RunsCancelParams::new(command.run_id.clone());
        let cancelled = self.control.cancel_run(params, Some(self.actor.clone()), Some(guard));
        cancelled.await.map(drop)
    }
}

#[async_trait(?Send)]
impl MobileCommandHandler for CancelHandler {
    fn kind(&self) -> MobileCommandKind {
        MobileCommandKind::Cancel
    }

    async fn present(
        &self,
        target: &MobileCommandFields,
        _payload: &MobileCommandFields,
        actor: &MobileCommandActor,
    ) -> Result<MobilePresented> {
        let run_id = field(target, "runId")?;
        let principal = actor.acting(Permission::RunsControl)?;
        self.0.visible(&principal, &run_id).await?;
        let state = self.0.control.execution_orchestrator().get_state(&run_id).await;
        let status = state
            .map_err(|_| mobile_error(MobileErrorCode::RunNotFound))?
            .run
            .status;
        let ended = matches!(status, RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled);
        Ok(MobilePresented {
            consequence: MobileConsequence::CancelRun,
            values: [("runId".to_owned(), run_id)].into(),
            evidence: MobileCommandPresentationEvidence {
                completeness: MobileCompleteness::Complete,
                artifact_ids: vec![],
            },
            options: None,
            phone_gate: None,
            blocked: ended.then_some(Refusal::NotAvailable),
            // Open or ended, not the exact status: a run moving between steps is the same cancel.
            basis: if ended { "ended" } else { "open" }.to_owned(),
        })
    }

    async fn submit(
        &self,
        target: &MobileCommandFields,
        _payload: &MobileCommandFields,
        _basis: &str,
        idempotency_key: &str,
        actor: &Rc<MobileCommandActor>,
    ) -> Result<MobileHandlerOutcome> {
        let command = OperatorCancelCommand::new(field(target, "runId")?);
        let effect = Rc::new(CancelEffect {
            control: self.0.control.clone(),
            actor: actor.mutation_actor.clone(),
        });
        let authority = self.0.authority(actor, Permission::RunsControl);
        let retry = RetryOptions::keyed(idempotency_key);
        from_operator(self.0.commands.cancel(&command, retry, authority, effect).await?)
    }

    async fn status(
        &self,
        _target: &MobileCommandFields,
        idempotency_key: &str,
        actor: &Rc<MobileCommandActor>,
    ) -> Result<Option<MobileHandlerOutcome>> {
        let command = OperatorCommandKind::Cancel;
        self.0
            .status(command, idempotency_key, actor, Permission::RunsControl)
            .await
    }
}
