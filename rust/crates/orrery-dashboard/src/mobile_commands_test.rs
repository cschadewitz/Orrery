//! packages/daemon/test/mobile-commands.test.ts below the transport: a phone cancels a run over the file
//! retry journal, the file device registry, the file credentials and the file run store, confirmed with
//! its enrolled confirmation key over the daemon's nonce and authorized by the device's own credential
//! alone, and nothing else. Launch is refused. The cases that need the daemon are in orrery-server's
//! tests/it/mobile/commands.rs, with every case below once more through it: `devices.setPolicy`,
//! `devices.setMode`, `mobile.session` and `hello`, the gates whose answers stay on the desktop, and the
//! answers that an earlier build recorded.

use std::cell::Cell;
use std::ops::Deref;

use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::devices::{ArtifactBodies, DevicePolicyRecord, DeviceRecord};
use orrery_auth::principal::{DeviceAudience, DeviceBinding, Grant, ResourceScope, RunScope, unrestricted};
use orrery_base::FakeClock;
use orrery_protocol::errors::{ProtocolFault, ProtocolOnlyErrorCode, wire_error};
use orrery_testkit::local;
use orrery_vectors::Answer;
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::EncodePublicKey as _;
use pretty_assertions::{assert_eq, assert_ne};

use super::*;
use crate::mobile_commands_testing::*;
use crate::mobile_facade::MobileRateLimiter;

const WORKSPACE: &str = "2a1c0f3e-7a53-4a5e-9f27-0c8c1f3b7f10";

/// `MobileFacade::admit_device`, without the rest of the facade.
struct Gate(MobileRateLimiter);

impl MobileDeviceGate for Gate {
    fn admit_device(&self, authority: &dyn MobileReadAuthority, buckets: &[MobileBucket]) -> Result<MobileViewer> {
        let viewer = authority.current()?;
        if !self.0.take(&viewer.enrollment_id, buckets) {
            return Err(mobile_error(MobileErrorCode::MobileRateLimited));
        }
        Ok(viewer)
    }
}

/// The device behind a credential as the credential store and the registry have it at each check, as
/// the facade's own authority reads it.
struct Enrolled {
    workspace: Rc<Workspace>,
    registry: Rc<DeviceRegistry>,
    credential_id: String,
}

#[async_trait(?Send)]
impl MobileReadAuthority for Enrolled {
    fn current(&self) -> Result<MobileViewer> {
        let refused = |code| move || mobile_error(code);
        let current = self.workspace.credentials.current(&self.credential_id);
        let principal = current.map_err(|_| mobile_error(MobileErrorCode::AuthInvalid))?;
        let enrollment_id = principal.device.as_ref().map(|device| device.enrollment_id.clone());
        let enrollment_id = enrollment_id
            .filter(|_| holds_mobile(&principal, MobilePermission::Read))
            .ok_or_else(refused(MobileErrorCode::AuthForbidden))?;
        let mut devices = self.registry.read()?.devices.into_iter();
        let record = devices
            .find(|device| device.enrollment_id == enrollment_id)
            .filter(|device| device.revoked_at.is_none() && device.credential_id == self.credential_id)
            .ok_or_else(refused(MobileErrorCode::AuthForbidden))?;
        Ok(MobileViewer {
            credential_expires_at: principal.expires_at.clone().unwrap_or(record.expires_at),
            principal,
            enrollment_id,
            policy_revision: record.policy_revision,
            artifact_bodies: record.policy.artifact_bodies,
            last_seen_at: record.last_seen_at,
            policy: Some(record.policy),
            confirm_key: record.confirm_key,
        })
    }
}

fn new_key() -> SigningKey {
    SigningKey::from_slice(&crypto::random_bytes::<32>()).unwrap()
}

fn spki(key: &SigningKey) -> String {
    buffer::to_base64(key.verifying_key().to_public_key_der().unwrap().as_bytes())
}

fn new_command_id() -> String {
    crypto::random_uuid().replace('-', "")
}

fn short_id(prefix: &str) -> String {
    format!("{prefix}-{}", &crypto::random_uuid()[..8])
}

struct Phone {
    authority: Rc<dyn MobileReadAuthority>,
    enrollment_id: String,
    credential_id: String,
    confirm: SigningKey,
}

fn policy(mode: DeviceMode) -> DevicePolicyRecord {
    DevicePolicyRecord {
        mode,
        artifact_bodies: None,
        launch: None,
    }
}

/// How a phone is enrolled when it is not the owner's, over every run, with what its policy gives it.
struct Enroll {
    principal: &'static str,
    confirm_key: bool,
    grant: bool,
    scope: ResourceScope,
}

impl Enroll {
    fn of(principal: &'static str) -> Self {
        Enroll {
            principal,
            confirm_key: true,
            grant: true,
            scope: unrestricted(),
        }
    }
}

struct Fixture {
    workspace: Rc<Workspace>,
    registry: Rc<DeviceRegistry>,
    audit: Rc<MemoryAuditSink>,
    clock: FakeClock,
    mobile: MobileCommands,
}

impl Deref for Fixture {
    type Target = Workspace;
    fn deref(&self) -> &Workspace {
        &self.workspace
    }
}

/// What to change of a submission.
#[derive(Default)]
struct Change<'a> {
    command_id: Option<&'a str>,
    nonce: Option<&'a str>,
    key: Option<&'a SigningKey>,
}

impl Fixture {
    fn new() -> Self {
        let workspace = Rc::new(Workspace::new());
        let registry = Rc::new(DeviceRegistry::open(workspace.dir.join("devices.json")).unwrap());
        let audit = Rc::new(MemoryAuditSink::default());
        let clock = moving_clock();
        let shared: Rc<dyn Clock> = Rc::new(clock.clone());
        let mobile = MobileCommands::new(MobileCommandsOptions {
            facade: Rc::new(Gate(MobileRateLimiter::new(HashMap::new(), shared.clone()))),
            registry: registry.clone(),
            workspace_id: WORKSPACE.to_owned(),
            handlers: operator_mobile_command_handlers(OperatorMobileCommandOptions {
                workspace_id: WORKSPACE.to_owned(),
                authorizer: workspace.authorizer.clone(),
                reads: workspace.reads.clone(),
                control: workspace.control.clone(),
                commands: workspace.commands.clone(),
            }),
            acting: None,
            audit: Some(audit.clone()),
            clock: shared,
        });
        Fixture {
            workspace,
            registry,
            audit,
            clock,
            mobile,
        }
    }

    /// The owner's enrolled phone. Its credential holds the command grant exactly when the policy is
    /// `commands`, as `devices.setPolicy` leaves it.
    async fn enroll(&self, mode: DeviceMode) -> Phone {
        let grant = mode == DeviceMode::Commands;
        self.enroll_as(
            mode,
            Enroll {
                grant,
                ..Enroll::of("owner")
            },
        )
        .await
    }

    async fn enroll_as(&self, mode: DeviceMode, options: Enroll) -> Phone {
        let enrollment_id = short_id("enrollment");
        let mut grants = vec![MobilePermission::Read];
        grants.extend(options.grant.then_some(MobilePermission::Command));
        let issued = self.credentials.issue(IssueOptions {
            principal: options.principal.to_owned(),
            scope: Some(options.scope.clone()),
            device: Some(DeviceBinding {
                enrollment_id: enrollment_id.clone(),
                audience: DeviceAudience::Mobile,
            }),
            mobile_permissions: Some(grants),
            ttl_ms: Some(600_000),
            ..IssueOptions::default()
        });
        let credential_id = issued.await.unwrap().credential.id;
        let confirm = new_key();
        let at = self.clock.now();
        let device = DeviceRecord {
            enrollment_id: enrollment_id.clone(),
            principal: options.principal.to_owned(),
            credential_id: credential_id.clone(),
            device_key: spki(&new_key()),
            confirm_key: options.confirm_key.then(|| spki(&confirm)),
            label: "phone".to_owned(),
            platform: "ios".to_owned(),
            app_version: "1.0.0".to_owned(),
            scope: options.scope,
            policy: policy(mode),
            policy_revision: short_id("policy"),
            created_at: iso_from_ms(at),
            last_seen_at: None,
            expires_at: iso_from_ms(at + 600_000),
            revoked_at: None,
            renewal: None,
            commands: None,
        };
        let enrolled = self.registry.transaction(async |draft| {
            draft.devices.push(device);
            Ok(())
        });
        enrolled.await.unwrap();
        Phone {
            authority: Rc::new(Enrolled {
                workspace: self.workspace.clone(),
                registry: self.registry.clone(),
                credential_id: credential_id.clone(),
            }),
            enrollment_id,
            credential_id,
            confirm,
        }
    }

    /// What `devices.setPolicy` leaves: the policy under a new revision, and the credential's grant.
    async fn set_policy(&self, phone: &Phone, mode: DeviceMode) {
        let set = self.registry.transaction(async |draft| {
            let mut devices = draft.devices.iter_mut();
            let device = devices.find(|device| device.enrollment_id == phone.enrollment_id);
            let device = device.expect("the enrollment");
            device.policy = DevicePolicyRecord {
                artifact_bodies: Some(ArtifactBodies::None),
                ..policy(mode)
            };
            device.policy_revision = short_id("policy");
            Ok(())
        });
        set.await.unwrap();
        self.grant(phone, mode == DeviceMode::Commands).await;
    }

    async fn grant(&self, phone: &Phone, granted: bool) {
        let store = &self.credentials;
        assert!(
            store
                .set_device_command_grant(&phone.credential_id, granted)
                .await
                .unwrap()
        );
    }

    async fn ask(&self, phone: &Phone, kind: &str, target: Json, payload: Json) -> Result<MobileCommandPresentation> {
        let params = json!({ "kind": kind, "target": target, "payload": payload });
        self.mobile.prepare(&params, &phone.authority).await
    }

    #[track_caller]
    fn prepare(
        &self,
        phone: &Phone,
        kind: &str,
        target: Json,
        payload: Json,
    ) -> impl Future<Output = MobileCommandPresentation> {
        let caller = std::panic::Location::caller();
        async move {
            let prepared = self.ask(phone, kind, target, payload).await;
            prepared.unwrap_or_else(|error| panic!("not prepared, at {caller}: {error:?}"))
        }
    }

    async fn submit(&self, phone: &Phone, params: &Json) -> Result<Json> {
        let submitted = self.mobile.submit(params, &phone.authority).await;
        submitted.map(|receipt| to_value(&receipt))
    }

    async fn get(&self, phone: &Phone, command_id: &Json) -> Json {
        let params = json!({ "commandId": command_id });
        to_value(&self.mobile.get(&params, &phone.authority).await.unwrap())
    }

    async fn answers(&self, run: &ParkedRun) -> Vec<Json> {
        self.events_of(&run.run_id, "human.answered").await
    }

    async fn cancels(&self, run: &ParkedRun) -> usize {
        self.events_of(&run.run_id, "run.cancelled").await.len()
    }
}

/// The submission for `presentation`, signed by the phone's confirmation key.
fn signed(phone: &Phone, presentation: &MobileCommandPresentation) -> Json {
    signed_with(phone, presentation, Change::default())
}

fn signed_with(phone: &Phone, presentation: &MobileCommandPresentation, change: Change<'_>) -> Json {
    let command_id = change.command_id.map_or_else(new_command_id, str::to_owned);
    let payload = &presentation.payload;
    let message = mobile_command_signing_message(&MobileSignedCommand {
        workspace_id: WORKSPACE,
        enrollment_id: &phone.enrollment_id,
        command_id: &command_id,
        kind: &presentation.kind,
        presentation_revision: &presentation.presentation_revision,
        nonce: change.nonce.or(presentation.nonce.as_deref()).expect("a nonce"),
        target: &presentation.target,
        payload,
    });
    let signature: Signature = change.key.unwrap_or(&phone.confirm).sign(message.as_bytes());
    json!({
        "commandId": command_id,
        "kind": presentation.kind,
        "target": presentation.target,
        "presentationRevision": presentation.presentation_revision,
        "payload": payload,
        "signature": buffer::to_base64(signature.to_der().as_bytes()),
    })
}

/// The code of a refusal.
#[track_caller]
fn code<T: std::fmt::Debug>(answer: Result<T>) -> String {
    wire_error(&answer.expect_err("a refusal")).code
}

#[track_caller]
fn refused<T: std::fmt::Debug>(answer: Result<T>, reason: &str) {
    let refusal = wire_error(&answer.expect_err("a refusal"));
    assert_eq!(
        to_value(&refusal),
        json!({
            "code": "MOBILE_COMMAND_REFUSED",
            "message": MOBILE_COMMAND_REFUSED_MESSAGE,
            "details": { "retryable": false, "reason": reason },
        })
    );
}

fn answer_target(run: &ParkedRun) -> Json {
    json!({ "runId": run.run_id, "stepRunId": run.step_run_id, "requestId": run.request_id })
}

fn on_run(run: &ParkedRun) -> Json {
    json!({ "runId": run.run_id })
}

fn approve() -> Json {
    json!({ "optionId": "approve" })
}

/// Every member of `expected` that `actual` must have: `toMatchObject` for one flat object.
#[track_caller]
fn matches(actual: &Json, expected: Json) {
    let expected = expected.as_object().cloned().unwrap();
    let shown: orrery_base::JsonObject = expected
        .keys()
        .filter_map(|name| Some((name.clone(), actual.get(name)?.clone())))
        .collect();
    assert_eq!(Json::Object(shown), Json::Object(expected), "in {actual}");
}

/// The first half of "refuse a read-only enrollment, and only the owner can enable them".
#[test]
fn refuses_a_read_only_enrollment() {
    local(async {
        let f = Fixture::new();
        let phone = f.enroll(DeviceMode::ReadOnly).await;
        let empty = json!({});
        assert_eq!(code(f.mobile.catalog(&empty, &phone.authority).await), "AUTH_FORBIDDEN");
        assert_eq!(code(f.mobile.prepare(&empty, &phone.authority).await), "AUTH_FORBIDDEN");
        assert_eq!(code(f.mobile.submit(&empty, &phone.authority).await), "AUTH_FORBIDDEN");
        // A lookup is only a read: it gets as far as its parameters.
        assert_eq!(code(f.mobile.get(&empty, &phone.authority).await), "PROTOCOL_MESSAGE");
    });
}

#[test]
fn applies_a_confirmed_command_once_replays_the_receipt_and_refuses_a_changed_body_under_the_id() {
    local(async {
        let f = Fixture::new();
        let (run, elsewhere) = (f.parked().await, f.parked().await);
        let phone = f.enroll(DeviceMode::Commands).await;
        let presentation = f.prepare(&phone, "cancel", on_run(&run), json!({})).await;
        assert!(presentation.actionable);
        assert_eq!(presentation.consequence.key, "CANCEL_RUN");
        assert_eq!(presentation.evidence.completeness, MobileCompleteness::Complete);
        assert_eq!(presentation.options, None);
        // Preparing changed nothing.
        assert_eq!(f.cancels(&run).await, 0);
        let params = signed(&phone, &presentation);
        let command_id = &params["commandId"];
        let receipt = f.submit(&phone, &params).await.unwrap();
        matches(
            &receipt,
            json!({
                "state": "resolved",
                "commandId": command_id,
                "outcome": "cancelled",
                "replayed": false,
                "runId": run.run_id,
                "attribution": { "principalId": "owner", "enrollmentId": phone.enrollment_id, "via": "mobile" },
            }),
        );
        let cancels = f.events_of(&run.run_id, "run.cancelled").await;
        assert_eq!(cancels.len(), 1);
        // The engine is told the person and the device's credential; the public log names the person.
        assert_eq!(cancels[0]["payload"]["actor"], json!({ "principalId": "owner" }));
        let protected = f.protected_events_of(&run.run_id, "run.cancelled").await;
        let actor = json!({ "principalId": "owner", "credentialId": phone.credential_id });
        assert_eq!(protected[0]["payload"]["actor"], actor);
        // The same submission again: the original receipt, and still one cancel.
        matches(
            &f.submit(&phone, &params).await.unwrap(),
            json!({ "state": "resolved", "replayed": true, "outcome": "cancelled" }),
        );
        assert_eq!(f.cancels(&run).await, 1);
        // A different command under the same id is refused, whatever it signs.
        let under_it = |presentation: &MobileCommandPresentation, change: Change<'_>| {
            let command_id = command_id.as_str();
            signed_with(&phone, presentation, Change { command_id, ..change })
        };
        let other = f.prepare(&phone, "cancel", on_run(&elsewhere), json!({})).await;
        let changed = under_it(&other, Change::default());
        refused(f.submit(&phone, &changed).await, "conflict");
        assert_eq!(f.cancels(&elsewhere).await, 0);
        // A copied bearer without the confirmation key cannot replay it either.
        let key = new_key();
        let forged = Change {
            key: Some(&key),
            ..Change::default()
        };
        let forged = under_it(&presentation, forged);
        refused(f.submit(&phone, &forged).await, "signature");
        assert_eq!(f.cancels(&run).await, 1);
        // The lookup reads the receipt, for this enrollment only.
        matches(
            &f.get(&phone, command_id).await,
            json!({ "state": "resolved", "outcome": "cancelled" }),
        );
        let other = f.enroll(DeviceMode::Commands).await;
        assert_eq!(f.get(&other, command_id).await["state"], "absent");
        // Audited with its attribution.
        let audited = f.audit.records.borrow();
        assert!(
            audited
                .iter()
                .all(|record| record.operation.as_deref() == Some("mobile.commandSubmit")
                    && record.event == AuditEvent::Operation)
        );
        assert_eq!(
            to_value(&audited[0]),
            json!({
                "at": audited[0].at,
                "event": "operation",
                "transport": "engine",
                "actor": { "principal": "owner", "kind": "credential", "credential": phone.credential_id },
                "operation": "mobile.commandSubmit",
                "target": {
                    "enrollmentId": phone.enrollment_id,
                    "commandId": command_id,
                    "kind": "cancel",
                    "via": "mobile",
                    "runId": run.run_id,
                },
                "outcome": "succeeded",
                "reason": "cancelled",
            })
        );
        let conflict = |record: &AuditRecord| {
            record.outcome == AuditOutcome::Failed && record.reason.as_deref() == Some("conflict")
        };
        assert!(audited.iter().any(conflict));
    });
}

#[test]
fn requires_the_confirmation_keys_signature_over_this_nonce_and_this_revision() {
    local(async {
        let f = Fixture::new();
        let run = f.parked().await;
        let phone = f.enroll(DeviceMode::Commands).await;
        let shown = || f.prepare(&phone, "cancel", on_run(&run), json!({}));
        // Another key.
        let presentation = shown().await;
        let other_key = Change {
            key: Some(&new_key()),
            ..Change::default()
        };
        refused(
            f.submit(&phone, &signed_with(&phone, &presentation, other_key)).await,
            "signature",
        );
        // The nonce was spent by that attempt: the right key over it is now refused too.
        refused(f.submit(&phone, &signed(&phone, &presentation)).await, "nonce");
        // Another nonce.
        let presentation = shown().await;
        let another = "a".repeat(43);
        let other_nonce = Change {
            nonce: Some(&another),
            ..Change::default()
        };
        refused(
            f.submit(&phone, &signed_with(&phone, &presentation, other_nonce)).await,
            "signature",
        );
        // A revision that was never presented has no nonce.
        let presentation = shown().await;
        let unpresented = MobileCommandPresentation {
            presentation_revision: "mp1_never-presented".to_owned(),
            ..presentation.clone()
        };
        refused(f.submit(&phone, &signed(&phone, &unpresented)).await, "nonce");
        // A signature without the field is not a submission at all.
        let mut unsigned = signed(&phone, &presentation);
        unsigned.as_object_mut().unwrap().shift_remove("signature");
        assert_eq!(code(f.submit(&phone, &unsigned).await), "PROTOCOL_MESSAGE");
        assert_eq!(f.cancels(&run).await, 0);
        assert_eq!(f.status(&run.run_id).await, RunStatus::Paused);
    });
}

#[test]
fn refuses_a_presentation_that_went_stale_and_one_made_before_the_policy_changed() {
    local(async {
        let f = Fixture::new();
        let run = f.parked().await;
        let phone = f.enroll(DeviceMode::Commands).await;
        let cancel = |run: &ParkedRun| f.prepare(&phone, "cancel", on_run(run), json!({}));
        let presentation = cancel(&run).await;
        // Cancelled on the desktop meanwhile: the phone's presentation no longer holds.
        let desktop = RunsCancelParams::new(run.run_id.clone());
        f.control.cancel_run(desktop, None, None).await.unwrap();
        refused(f.submit(&phone, &signed(&phone, &presentation)).await, "stale");
        assert_eq!(f.cancels(&run).await, 1);
        // Now there is nothing to confirm.
        let nothing = cancel(&run).await;
        assert!(!nothing.actionable);
        assert_eq!(nothing.blocked, Some(Refusal::NotAvailable));
        // A policy change after a presentation spends its standing: the nonce is refused.
        let next = f.parked().await;
        let before = cancel(&next).await;
        f.set_policy(&phone, DeviceMode::Commands).await;
        refused(f.submit(&phone, &signed(&phone, &before)).await, "nonce");
        // Disabled again: the phone is refused outright.
        f.set_policy(&phone, DeviceMode::ReadOnly).await;
        let cancel = f.ask(&phone, "cancel", json!({ "runId": next.run_id }), json!({}));
        assert_eq!(code(cancel.await), "AUTH_FORBIDDEN");
        assert_eq!(f.cancels(&next).await, 0);
        // And its credential no longer holds the command grant.
        let withdrawn = f.credentials.current(&phone.credential_id).unwrap();
        let held = Vec::from_iter(withdrawn.mobile_permissions.unwrap());
        assert_eq!(held, [MobilePermission::Read]);
    });
}

#[test]
fn serves_only_the_catalog_and_refuses_launch_unknown_and_reserved_kinds_and_options_it_does_not_offer() {
    local(async {
        let f = Fixture::new();
        let run = f.parked().await;
        let phone = f.enroll(DeviceMode::Commands).await;
        let catalog = f.mobile.catalog(&json!({}), &phone.authority).await.unwrap();
        let kinds: Vec<_> = catalog.commands.iter().map(|command| command.kind.as_str()).collect();
        assert_eq!(kinds, ["answer", "cancel"]);
        assert!(catalog.launch.is_empty());
        let on_run = || json!({ "runId": run.run_id });
        let ask = |kind, target| f.ask(&phone, kind, target, json!({}));
        refused(ask("coordinator.ask", on_run()).await, "kind-reserved");
        refused(ask("runs.revise", on_run()).await, "kind-unknown");
        // Launch keeps its name and is not served: no runtime authority a phone may hold exists yet.
        refused(ask("launch", json!({ "workflowId": "review" })).await, "not-available");
        // Free text and extra members are not commands.
        let extra = f
            .ask(&phone, "cancel", on_run(), json!({ "reason": "free text" }))
            .await;
        assert_eq!(code(extra), "PROTOCOL_MESSAGE");
        let not_offered = json!({ "optionId": "not-offered" });
        let not_offered = f.prepare(&phone, "answer", answer_target(&run), not_offered).await;
        assert!(!not_offered.actionable);
        assert_eq!(not_offered.blocked, Some(Refusal::NotAvailable));
        // A submission of a reserved or unserved kind is refused before anything is read.
        let submit = async |kind: &str, target: Json| {
            let params = json!({
                "commandId": new_command_id(), "kind": kind, "target": target, "payload": {},
                "presentationRevision": "mp1_x", "signature": "AAAA",
            });
            f.submit(&phone, &params).await
        };
        refused(submit("coordinator.ask", on_run()).await, "kind-reserved");
        refused(
            submit("launch", json!({ "workflowId": "review" })).await,
            "not-available",
        );
    });
}

#[test]
fn cancels_a_run_in_scope_once_and_reports_what_the_log_says() {
    local(async {
        let f = Fixture::new();
        let run = f.parked().await;
        let phone = f.enroll(DeviceMode::Commands).await;
        let cancel = || f.prepare(&phone, "cancel", json!({ "runId": run.run_id }), json!({}));
        let presentation = cancel().await;
        assert!(presentation.actionable);
        assert_eq!(presentation.consequence.key, "CANCEL_RUN");
        let params = signed(&phone, &presentation);
        matches(
            &f.submit(&phone, &params).await.unwrap(),
            json!({ "state": "resolved", "outcome": "cancelled", "status": "cancelled" }),
        );
        matches(
            &f.get(&phone, &params["commandId"]).await,
            json!({ "state": "resolved", "outcome": "cancelled" }),
        );
        assert_eq!(f.cancels(&run).await, 1);
        let ended = cancel().await;
        assert!(!ended.actionable);
        assert_eq!(ended.blocked, Some(Refusal::NotAvailable));
    });
}

#[test]
fn acts_with_the_device_credentials_own_grant_and_scope_never_combining_another_credentials() {
    local(async {
        let f = Fixture::new();
        let run = f.parked().await;
        // Synthetic fake authority: alice's desktop credential holds both permissions and covers the run.
        let desktop = f.credentials.issue(IssueOptions {
            principal: "alice".to_owned(),
            permissions: Some(vec![
                Permission::RunsRead,
                Permission::RunsControl,
                Permission::InputsAnswer,
            ]),
            scope: Some(unrestricted()),
            ..IssueOptions::default()
        });
        desktop.await.unwrap();
        let on_run = || json!({ "runId": run.run_id });
        let cancel_of = async |phone: &Phone| code(f.ask(phone, "cancel", on_run(), json!({})).await);
        let answer_of = async |phone: &Phone| code(f.ask(phone, "answer", answer_target(&run), approve()).await);
        // The scope is on the phone, the permission only on the desktop credential: refused.
        let ungranted = Enroll {
            grant: false,
            ..Enroll::of("alice")
        };
        let ungranted = f.enroll_as(DeviceMode::Commands, ungranted).await;
        assert_eq!(cancel_of(&ungranted).await, "AUTH_FORBIDDEN");
        assert_eq!(answer_of(&ungranted).await, "AUTH_FORBIDDEN");
        // The permission is on the phone, the scope only on the desktop credential: refused.
        let narrow = Enroll {
            scope: ResourceScope {
                workflows: Grant::Only(vec!["synthetic-other-workflow".to_owned()]),
                runs: RunScope::All,
                plans: None,
            },
            ..Enroll::of("alice")
        };
        let narrow = f.enroll_as(DeviceMode::Commands, narrow).await;
        assert_eq!(cancel_of(&narrow).await, "RUN_NOT_FOUND");
        assert_eq!(answer_of(&narrow).await, "RUN_NOT_FOUND");
        // Without that desktop credential, a phone whose own credential holds both acts by itself.
        let own = f.enroll_as(DeviceMode::Commands, Enroll::of("nobody")).await;
        let presentation = f.prepare(&own, "cancel", on_run(), json!({})).await;
        assert_eq!(f.cancels(&run).await, 0);
        matches(
            &f.submit(&own, &signed(&own, &presentation)).await.unwrap(),
            json!({
                "state": "resolved",
                "outcome": "cancelled",
                "attribution": { "principalId": "nobody", "enrollmentId": own.enrollment_id, "via": "mobile" },
            }),
        );
        assert!(f.answers(&run).await.is_empty());
    });
}

#[test]
fn checks_the_devices_own_grant_again_at_the_effect_boundary_under_the_runs_lease() {
    local(async {
        let f = Rc::new(Fixture::new());
        let run = f.parked().await;
        let phone = Rc::new(f.enroll(DeviceMode::Commands).await);
        let presentation = f
            .prepare(&phone, "cancel", json!({ "runId": run.run_id }), json!({}))
            .await;
        // The cancel's own lease: the grant goes while it is taken, after every earlier check.
        let withdrawn = Rc::new(Cell::new(false));
        let withdraw = {
            let (workspace, phone, withdrawn) = (f.workspace.clone(), phone.clone(), withdrawn.clone());
            move || -> orrery_base::LocalBoxFuture<'static, ()> {
                Box::pin(async move {
                    let store = &workspace.credentials;
                    let changed = store.set_device_command_grant(&phone.credential_id, false).await;
                    withdrawn.set(changed.unwrap());
                })
            }
        };
        f.leases.before_cancel.replace(Some(Box::new(withdraw)));
        let submitted = f.submit(&phone, &signed(&phone, &presentation)).await;
        assert_eq!(code(submitted), "AUTH_FORBIDDEN");
        assert!(withdrawn.get());
        assert_eq!(f.cancels(&run).await, 0);
        assert_eq!(f.status(&run.run_id).await, RunStatus::Paused);
    });
}

#[test]
fn holds_submissions_to_their_own_allowance() {
    local(async {
        let f = Fixture::new();
        let phone = f.enroll(DeviceMode::Commands).await;
        let junk = json!({
            "commandId": new_command_id(), "kind": "nope", "target": {}, "payload": {},
            "presentationRevision": "x", "signature": "AAAA",
        });
        let mut limited = 0;
        for _ in 0..12 {
            limited += usize::from(code(f.submit(&phone, &junk).await) == "MOBILE_RATE_LIMITED");
        }
        // Of twelve at once, the ten a minute allows.
        assert_eq!(limited, 2);
    });
}

// What follows has no case in the TypeScript suite: rules of the surface that only its text states.

#[test]
fn a_nonce_ends_after_two_minutes_and_only_the_newest_presentations_are_kept() {
    local(async {
        let f = Fixture::new();
        let run = f.parked().await;
        let phone = f.enroll(DeviceMode::Commands).await;
        let shown = || f.prepare(&phone, "cancel", on_run(&run), json!({}));
        let presentation = shown().await;
        f.clock.advance(MOBILE_COMMAND_NONCE_TTL_SECONDS * 1000);
        refused(f.submit(&phone, &signed(&phone, &presentation)).await, "nonce");
        // Prepared again, the same presentation has another nonce, and the one before is no longer good.
        let (first, second) = (shown().await, shown().await);
        assert_eq!(first.presentation_revision, second.presentation_revision);
        assert_ne!(first.nonce, second.nonce);
        refused(f.submit(&phone, &signed(&phone, &first)).await, "signature");
        // The oldest of seventeen is dropped.
        let oldest = shown().await;
        for _ in 0..PREPARED_KEPT {
            let run = f.parked().await;
            f.prepare(&phone, "cancel", json!({ "runId": run.run_id }), json!({}))
                .await;
        }
        refused(f.submit(&phone, &signed(&phone, &oldest)).await, "nonce");
        assert_eq!(f.cancels(&run).await, 0);
    });
}

#[test]
fn a_command_refused_before_its_effect_leaves_no_record_and_the_newest_two_hundred_are_kept() {
    local(async {
        let f = Fixture::new();
        let run = f.parked().await;
        let phone = f.enroll(DeviceMode::Commands).await;
        let held = || {
            f.registry.read().unwrap().devices[0]
                .commands
                .clone()
                .unwrap_or_default()
        };
        let target = json!({ "runId": run.run_id });
        let presentation = f.prepare(&phone, "cancel", target.clone(), json!({})).await;
        // Recorded, then refused under the run's lease.
        let (workspace, credential_id) = (f.workspace.clone(), phone.credential_id.clone());
        f.leases.before_cancel.replace(Some(Box::new(move || {
            Box::pin(async move {
                let store = &workspace.credentials;
                store.set_device_command_grant(&credential_id, false).await.unwrap();
            })
        })));
        let params = signed(&phone, &presentation);
        assert_eq!(code(f.submit(&phone, &params).await), "AUTH_FORBIDDEN");
        assert!(held().is_empty());
        assert_eq!(f.get(&phone, &params["commandId"]).await["state"], "absent");
        // Confirmed anew it goes through, and takes the place of the oldest record.
        f.grant(&phone, true).await;
        let earlier = |n: usize| DeviceCommandRecord {
            command_id: format!("earlier-command-{n}"),
            kind: "cancel".to_owned(),
            digest: "digest".to_owned(),
            nonce: "nonce".to_owned(),
            presentation_revision: "mp1_earlier".to_owned(),
            basis: None,
            target: [("runId".to_owned(), run.run_id.clone())].into(),
            at: f.clock.iso_now(),
        };
        let fill = f.registry.transaction(async |draft| {
            draft.devices[0].commands = Some((0..DEVICE_COMMANDS_KEPT).map(earlier).collect());
            Ok(())
        });
        fill.await.unwrap();
        // Recorded and never claimed in the journal: still on its way, as far as anyone can tell.
        matches(
            &f.get(&phone, &json!("earlier-command-0")).await,
            json!({ "state": "in-progress", "commandId": "earlier-command-0", "kind": "cancel" }),
        );
        let presentation = f.prepare(&phone, "cancel", target, json!({})).await;
        let params = signed(&phone, &presentation);
        assert_eq!(f.submit(&phone, &params).await.unwrap()["outcome"], "cancelled");
        let held = held();
        assert_eq!(held.len(), DEVICE_COMMANDS_KEPT);
        assert_eq!(held[0].command_id, "earlier-command-1");
        assert_eq!(
            Some(held[DEVICE_COMMANDS_KEPT - 1].command_id.as_str()),
            params["commandId"].as_str()
        );
    });
}

#[test]
fn a_kind_is_one_the_protocol_names() {
    let kinds: Vec<_> = MobileCommandKind::ALL.iter().map(|kind| kind.as_str()).collect();
    assert_eq!(kinds, MOBILE_COMMAND_KINDS);
    let refusals: Vec<_> = Refusal::ALL.iter().map(|reason| reason.as_str()).collect();
    assert_eq!(refusals, MOBILE_COMMAND_REFUSALS);
}

#[derive(serde::Deserialize)]
struct Failure {
    class: String,
    code: String,
    details: Option<Json>,
}

#[test]
fn gives_a_failure_the_fixed_error_typescript_gives_it() {
    orrery_vectors::load("dashboard/mobile-commands.failures").check(|case| {
        let failure: Failure = case.input();
        let details = failure.details.and_then(|details| details.as_object().cloned());
        let error = match failure.class.as_str() {
            "ProtocolFault" => {
                let code = ProtocolOnlyErrorCode::parse(&failure.code).unwrap();
                ProtocolFault::new(code, "words of a run").into()
            }
            "OrreryError" => {
                let error = OrreryError::new(ErrorCode::from(failure.code.as_str()), "words of a run");
                match details {
                    Some(details) => error.with_details(details),
                    None => error,
                }
            }
            _ => OrreryError::plain("words of a run"),
        };
        Answer::json(&wire_error(&sanitize_mobile_command_error(&error)))
    });
}

#[test]
fn takes_a_gate_for_one_that_a_phone_may_answer_where_typescript_does() {
    orrery_vectors::load("dashboard/mobile-commands.safe").check(|case| {
        let gate = OpenInputView::parse(&case.input::<Json>()).unwrap();
        Answer::json(&phone_safe_gate(&gate).is_some())
    });
}

/// A command as the vectors give it, with what its handler says of it.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Described {
    workspace_id: String,
    enrollment_id: String,
    policy_revision: String,
    command_id: String,
    kind: MobileCommandKind,
    target: Json,
    payload: Json,
    presented: DescribedPresentation,
    /// What the handler presents once the phone has the first.
    changed: Option<DescribedPresentation>,
    /// What it presents once the first submission is done.
    later: Option<DescribedPresentation>,
    /// What the journal then says of that one, when it has no receipt.
    unsettled: Option<String>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DescribedPresentation {
    consequence: String,
    values: MobileCommandFields,
    evidence: MobileCommandPresentationEvidence,
    options: Option<Vec<String>>,
    phone_gate: Option<MobilePhoneGate>,
    blocked: Option<Refusal>,
    basis: String,
}

/// A handler that does nothing but remember what was asked of it.
struct Describes {
    kind: MobileCommandKind,
    presented: RefCell<DescribedPresentation>,
    unsettled: Option<String>,
    key: RefCell<Option<String>>,
    calls: RefCell<Vec<String>>,
}

#[async_trait(?Send)]
impl MobileCommandHandler for Describes {
    fn kind(&self) -> MobileCommandKind {
        self.kind
    }
    async fn present(
        &self,
        _: &MobileCommandFields,
        _: &MobileCommandFields,
        _: &MobileCommandActor,
    ) -> Result<MobilePresented> {
        self.calls.borrow_mut().push("present".to_owned());
        let shown = self.presented.borrow().clone();
        let mut consequences = MobileConsequence::ALL.into_iter();
        Ok(MobilePresented {
            consequence: consequences.find(|known| known.key() == shown.consequence).unwrap(),
            values: shown.values,
            evidence: shown.evidence,
            options: shown.options,
            phone_gate: shown.phone_gate,
            blocked: shown.blocked,
            basis: shown.basis,
        })
    }
    async fn submit(
        &self,
        target: &MobileCommandFields,
        _: &MobileCommandFields,
        basis: &str,
        idempotency_key: &str,
        _: &Rc<MobileCommandActor>,
    ) -> Result<MobileHandlerOutcome> {
        self.calls.borrow_mut().push(format!("submit {basis}"));
        Ok(self.settled(target, idempotency_key))
    }
    async fn status(
        &self,
        target: &MobileCommandFields,
        idempotency_key: &str,
        _: &Rc<MobileCommandActor>,
    ) -> Result<Option<MobileHandlerOutcome>> {
        self.calls.borrow_mut().push("status".to_owned());
        Ok(match self.unsettled.as_deref() {
            None => Some(self.settled(target, idempotency_key)),
            Some("absent") => None,
            Some(_) => Some(MobileHandlerOutcome::InProgress),
        })
    }
}

impl Describes {
    fn settled(&self, target: &MobileCommandFields, idempotency_key: &str) -> MobileHandlerOutcome {
        self.key.replace(Some(idempotency_key.to_owned()));
        MobileHandlerOutcome::Resolved {
            replayed: false,
            outcome: MobileCommandReceiptOutcome::Recorded,
            run_id: target.get("runId").cloned(),
            status: None,
        }
    }
}

/// One device, always the same.
struct Fixed(MobileViewer);

impl MobileReadAuthority for Fixed {
    fn current(&self) -> Result<MobileViewer> {
        Ok(self.0.clone())
    }
}

/// Prepare, submit and submit again one described command, as the recorder does.
async fn submitted(described: Described) -> Json {
    const AT: i64 = 1_796_896_800_000;
    const CREDENTIAL: &str = "credential-1";
    const EXPIRES: &str = "2026-12-11T10:00:00.000Z";
    let key = new_key();
    let device = DeviceRecord {
        enrollment_id: described.enrollment_id.clone(),
        principal: "owner".to_owned(),
        credential_id: CREDENTIAL.to_owned(),
        device_key: spki(&key),
        confirm_key: Some(spki(&key)),
        label: "phone".to_owned(),
        platform: "ios".to_owned(),
        app_version: "1.0.0".to_owned(),
        scope: unrestricted(),
        policy: policy(DeviceMode::Commands),
        policy_revision: described.policy_revision.clone(),
        created_at: iso_from_ms(AT),
        last_seen_at: None,
        expires_at: EXPIRES.to_owned(),
        revoked_at: None,
        renewal: None,
        commands: None,
    };
    let viewer = MobileViewer {
        principal: Principal {
            id: "owner".to_owned(),
            kind: PrincipalKind::Credential,
            credential_id: Some(CREDENTIAL.to_owned()),
            permissions: Default::default(),
            scope: unrestricted(),
            secrets: None,
            capabilities: None,
            disclosures: None,
            feedback_secrets: None,
            expires_at: None,
            device: None,
            mobile_permissions: None,
        },
        enrollment_id: described.enrollment_id.clone(),
        policy_revision: described.policy_revision.clone(),
        artifact_bodies: None,
        credential_expires_at: EXPIRES.to_owned(),
        last_seen_at: None,
        policy: Some(policy(DeviceMode::Commands)),
        confirm_key: device.confirm_key.clone(),
    };
    let registry = Rc::new(DeviceRegistry::in_memory());
    let enrolled = registry.transaction(async |draft| {
        draft.devices.push(device);
        Ok(())
    });
    enrolled.await.unwrap();
    let handler = Rc::new(Describes {
        kind: described.kind,
        presented: RefCell::new(described.presented),
        unsettled: described.unsettled,
        key: RefCell::default(),
        calls: RefCell::default(),
    });
    let present = |next: Option<DescribedPresentation>| {
        if let Some(next) = next {
            handler.presented.replace(next);
        }
    };
    let clock: Rc<dyn Clock> = Rc::new(FakeClock::at(AT));
    let mobile = MobileCommands::new(MobileCommandsOptions {
        facade: Rc::new(Gate(MobileRateLimiter::new(HashMap::new(), clock.clone()))),
        registry: registry.clone(),
        workspace_id: described.workspace_id.clone(),
        handlers: vec![handler.clone()],
        acting: None,
        audit: None,
        clock,
    });
    let authority: Rc<dyn MobileReadAuthority> = Rc::new(Fixed(viewer));
    let asked = json!({ "kind": described.kind, "target": described.target, "payload": described.payload });
    let mut shown = mobile.prepare(&asked, &authority).await.unwrap();
    let Some(nonce) = shown.nonce.take() else {
        return json!({ "presentation": shown });
    };
    let message = mobile_command_signing_message(&MobileSignedCommand {
        workspace_id: &described.workspace_id,
        enrollment_id: &described.enrollment_id,
        command_id: &described.command_id,
        kind: described.kind.as_str(),
        presentation_revision: &shown.presentation_revision,
        nonce: &nonce,
        target: &shown.target,
        payload: &shown.payload,
    });
    let signature: Signature = key.sign(message.as_bytes());
    let params = json!({
        "commandId": described.command_id,
        "kind": described.kind,
        "target": described.target,
        "payload": described.payload,
        "presentationRevision": shown.presentation_revision,
        "signature": buffer::to_base64(signature.to_der().as_bytes()),
    });
    let submit = async || match mobile.submit(&params, &authority).await {
        Ok(receipt) => to_value(&receipt),
        Err(refusal) => {
            let refusal = wire_error(&refusal);
            json!({ "code": refusal.code, "details": refusal.details })
        }
    };
    present(described.changed);
    let first = submit().await;
    present(described.later);
    let receipts = [first, submit().await];
    let mut records = registry.read().unwrap().devices[0].commands.clone().unwrap_or_default();
    let more = records.len().saturating_sub(1);
    let mut record = records
        .drain(..)
        .next()
        .map_or_else(|| json!({}), |record| to_value(&record));
    if let Some(kept) = record.as_object_mut().unwrap().shift_remove("nonce") {
        assert_eq!(kept, json!(nonce));
    }
    let mut result = json!({ "presentation": shown, "record": record, "more": more });
    if let Some(key) = handler.key.take() {
        result["key"] = json!(key);
    }
    result["calls"] = json!(handler.calls.take());
    result["receipts"] = json!(receipts);
    result
}

#[test]
fn names_a_command_and_what_it_was_shown_as_typescript_does() {
    local(async {
        for case in orrery_vectors::load("dashboard/mobile-commands.submitted").cases() {
            let expected = match &case.answer {
                Answer::Output(output) => orrery_js::json::parse(output).unwrap(),
                Answer::Error(error) => panic!("{}: {error}", case.name),
            };
            assert_eq!(submitted(case.input()).await, expected, "{}", case.name);
        }
    });
}
