//! packages/daemon/test/devices-pairing.test.ts: device pairing, inventory and revocation (#472)
//! against the model itself, with a clock the test moves: every way a claim can be refused, what voids
//! a pairing, that a different key changes the code, and that the registry and the credential store
//! stay in step.

use std::collections::HashSet;
use std::fmt::Debug;

use futures_util::future::join;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialFailure, CredentialInfo};
use orrery_auth::errors::{auth_forbidden, auth_invalid};
use orrery_auth::principal::{Principal, holds_mobile};
use orrery_base::{FakeClock, Json};
use orrery_js::json as js;
use orrery_js::regexp;
use orrery_schema::Schema;
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::*;
use crate::device_fixture::{TestPhone, pairing_of};

const WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";
const ELSEWHERE: &str = "99999999-9999-4999-8999-999999999999";
const ENDPOINT: &str = "https://daemon.example.test";
/// 2026-12-10T10:00:00.000Z
const T0: i64 = 1_796_896_800_000;
const DAY: i64 = 86_400_000;

struct Fixture {
    model: DevicesModel,
    credentials: Rc<CredentialStore>,
    registry: Rc<DeviceRegistry>,
    audit: Rc<MemoryAuditSink>,
    owner: DeviceAdminAuthority,
    clock: FakeClock,
    dir: Rc<TempWorkspace>,
}

fn always() -> WriteCheck {
    Rc::new(|| Ok(()))
}

/// What the wire would carry of `value`, read back through its schema.
#[track_caller]
fn wired<T: Serialize + DeserializeOwned>(schema: &Schema, value: &T) -> T {
    schema.read(&js::to_value(value)).unwrap()
}

/// The refusal in `answered`: a `DEVICE_PAIRING` with this reason.
#[track_caller]
fn refused_as<T: Debug>(answered: Result<T>, reason: &str) {
    let error = answered.expect_err("a refusal");
    assert!(error.is(ErrorCode::DevicePairing), "{error:?}");
    assert_eq!(error.detail("reason"), Some(&json!(reason)));
}

/// What a phone is told.
#[track_caller]
fn refused<T: Debug>(answered: Result<T>) {
    refused_as(answered, "refused");
}

#[track_caller]
fn fails_with<T: Debug>(answered: Result<T>, code: ErrorCode) {
    let error = answered.expect_err("a refusal");
    assert!(error.is(code), "{error:?}");
}

/// What the transport would bind for a bearer: the credential behind `token`, as it is now.
fn pairing_principal(credentials: &CredentialStore, token: &str) -> Result<Principal> {
    let principal = credentials.authenticate(token).map_err(|_| auth_invalid())?;
    if !holds_mobile(&principal, MobilePermission::Pair) {
        return Err(auth_forbidden());
    }
    Ok(principal)
}

fn delivery_of(status: &DevicesPairStatusResult) -> &DeviceCredential {
    match status {
        DevicesPairStatusResult::Paired(paired) => &paired.credential,
        other => panic!("expected the credential, got {other:?}"),
    }
}

impl Fixture {
    fn new() -> Self {
        Self::over(Rc::new(TempWorkspace::new()))
    }

    /// A model of its own, with a clock of its own, over the files in `dir`.
    fn over(dir: Rc<TempWorkspace>) -> Self {
        let clock = FakeClock::at(T0);
        let shared: Rc<dyn Clock> = Rc::new(clock.clone());
        let file = Some(dir.join("credentials.json"));
        let credentials = Rc::new(CredentialStore::with(file, shared.clone()).unwrap());
        let registry = Rc::new(DeviceRegistry::open(dir.join("devices.json")).unwrap());
        let audit = Rc::new(MemoryAuditSink::default());
        let model = DevicesModel::new(DevicesModelOptions {
            workspace_id: Some(WORKSPACE.to_owned()),
            push_file: Some(dir.join("device-push.json")),
            audit: Some(audit.clone()),
            clock: shared,
            ..DevicesModelOptions::new(registry.clone(), credentials.clone())
        });
        Fixture {
            model,
            credentials,
            registry,
            audit,
            owner: DeviceAdminAuthority {
                principal_id: "local-owner".to_owned(),
                credential_id: Some("owner-cred".to_owned()),
                recheck: always(),
            },
            clock,
            dir,
        }
    }

    fn bound(&self, token: &str) -> Result<DevicePairingAuthority> {
        let credential_id = pairing_principal(&self.credentials, token)?.credential_id.unwrap();
        let (credentials, token) = (self.credentials.clone(), token.to_owned());
        Ok(DevicePairingAuthority {
            credential_id,
            recheck: Rc::new(move || pairing_principal(&credentials, &token).map(drop)),
        })
    }
    #[track_caller]
    fn phone(&self, payload: &PairingPayload) -> DevicePairingAuthority {
        self.bound(&payload.pairing_token).unwrap()
    }
    /// The same credential, past the transport's own check of it.
    #[track_caller]
    fn unchecked(&self, payload: &PairingPayload) -> DevicePairingAuthority {
        DevicePairingAuthority {
            recheck: always(),
            ..self.phone(payload)
        }
    }

    async fn pair_begin(&self, label: &str, ttl_seconds: Option<i64>) -> Result<DevicesPairBeginResult> {
        let params = DevicesPairBeginParams {
            ttl_seconds,
            ..DevicesPairBeginParams::new(label.to_owned(), ENDPOINT.to_owned())
        };
        self.model.pair_begin(&params, &self.owner).await
    }
    async fn begin_as(&self, label: &str) -> PairingPayload {
        let begun = self.pair_begin(label, None).await.unwrap();
        wired(&PAIRING_PAYLOAD_SCHEMA, &begun.payload)
    }
    async fn begin(&self) -> PairingPayload {
        self.begin_as("Casey's iPhone").await
    }
    async fn claim(&self, payload: &PairingPayload, claim: DevicesPairClaimParams) -> Result<DevicesPairClaimResult> {
        self.model.pair_claim(&claim, &self.phone(payload)).await
    }
    /// The status, and what it says is a valid answer. The transport lets the phone in as it is
    /// called, not when it is first waited for: of two calls at once, the first may end the token.
    fn status(
        &self,
        payload: &PairingPayload,
        proof: Option<String>,
    ) -> impl Future<Output = Result<DevicesPairStatusResult>> {
        let params = DevicesPairStatusParams {
            proof,
            ..DevicesPairStatusParams::new(payload.pairing_id.clone())
        };
        let phone = self.phone(payload);
        async move {
            let status = self.model.pair_status(&params, &phone).await?;
            Ok(wired(&DEVICES_PAIR_STATUS_RESULT_SCHEMA, &status))
        }
    }
    /// `status` with a proof, by a caller the transport let through earlier.
    async fn late_proof(
        &self,
        payload: &PairingPayload,
        proof: String,
        phone: &DevicePairingAuthority,
    ) -> Result<DevicesPairStatusResult> {
        let params = DevicesPairStatusParams {
            proof: Some(proof),
            ..DevicesPairStatusParams::new(payload.pairing_id.clone())
        };
        self.model.pair_status(&params, phone).await
    }
    async fn confirm(&self, payload: &PairingPayload, code: &str) -> Result<DevicesPairConfirmResult> {
        let params = DevicesPairConfirmParams {
            pairing_id: payload.pairing_id.clone(),
            code: code.to_owned(),
        };
        self.model.pair_confirm(&params, &self.owner).await
    }
    async fn list(&self) -> DevicesListResult {
        let listed = self.model.list(&self.owner).await.unwrap();
        wired(&DEVICES_LIST_RESULT_SCHEMA, &listed)
    }
    async fn view(&self, enrollment_id: &str) -> DeviceView {
        let mut devices = self.list().await.devices.into_iter();
        devices.find(|device| device.enrollment_id == enrollment_id).unwrap()
    }
    async fn revoke(&self, enrollment_id: &str) -> Result<DevicesRevokeResult> {
        let params = DevicesRevokeParams {
            enrollment_id: enrollment_id.to_owned(),
        };
        self.model.revoke(&params, &self.owner).await
    }
    async fn rename(&self, enrollment_id: &str, label: &str) -> Result<DevicesRenameResult> {
        let params = DevicesRenameParams {
            enrollment_id: enrollment_id.to_owned(),
            label: label.to_owned(),
        };
        self.model.rename(&params, &self.owner).await
    }
    async fn set_policy(&self, enrollment_id: &str, policy: Json) -> Result<DevicesSetPolicyResult> {
        let params = json!({ "enrollmentId": enrollment_id, "policy": policy });
        let params = DEVICES_SET_POLICY_PARAMS_SCHEMA.read(&params).unwrap();
        self.model.set_policy(&params, &self.owner).await
    }
    async fn set_mode(&self, enrollment_id: &str, mode: DevicesSetModeParamsMode) -> Result<DevicesSetModeResult> {
        let params = DevicesSetModeParams {
            enrollment_id: enrollment_id.to_owned(),
            mode,
        };
        self.model.set_mode(&params, &self.owner).await
    }

    /// Why `token` is refused now, or nothing when it authenticates.
    fn why_not(&self, token: &str) -> Option<CredentialFailure> {
        self.credentials.authenticate(token).err().map(|refusal| refusal.reason)
    }
    /// The credentials that may read as a device.
    fn readers(&self) -> Vec<CredentialInfo> {
        let mut credentials = self.credentials.list();
        credentials.retain(|credential| {
            let held = credential.mobile_permissions.as_deref().unwrap_or_default();
            held.contains(&MobilePermission::Read)
        });
        credentials
    }
    fn live_readers(&self) -> usize {
        let readers = self.readers();
        readers.iter().filter(|reader| reader.revoked_at.is_none()).count()
    }
    fn audited(&self, reason: &str) -> bool {
        let records = self.audit.records.borrow();
        records.iter().any(|record| record.reason.as_deref() == Some(reason))
    }
    #[track_caller]
    fn pairing(&self) -> PairingRecord {
        self.registry.read().unwrap().pairings.remove(0)
    }
    /// No device credential exists and no enrollment is recorded.
    #[track_caller]
    fn nothing_issued(&self) {
        assert_eq!(self.readers(), []);
        assert_eq!(self.registry.read().unwrap().devices, []);
        assert!(!self.audited("credential-delivered"));
    }
    /// Only its owner may read the file. A mode on Windows does not say who may.
    #[track_caller]
    fn is_private(&self, file: &str) {
        let mode = orrery_sys::fs::sync::stat(self.dir.join(file)).unwrap().mode;
        assert!(cfg!(windows) || mode & 0o777 == 0o600, "{file}: {mode:o}");
    }
}

fn code_of(phone: &TestPhone, payload: &PairingPayload) -> String {
    pairing_code(&phone.der, &payload.pairing_id)
}

#[track_caller]
fn time(text: &str) -> i64 {
    date::parse(text).unwrap()
}

// ---------------------------------------------------------------- pairing a device

#[test]
fn claims_shows_the_same_code_on_both_sides_confirms_and_delivers_the_credential_once() {
    local(async {
        let f = Fixture::new();
        let phone = TestPhone::new();
        let begun = f.pair_begin("Casey's iPhone", None).await.unwrap();
        let payload: PairingPayload = wired(&PAIRING_PAYLOAD_SCHEMA, &begun.payload);
        assert_includes(
            &payload,
            json!({ "v": 1, "endpoint": ENDPOINT, "workspaceId": WORKSPACE, "pairingId": begun.pairing_id }),
        );
        assert_eq!(time(&payload.expires_at) - T0, 600_000);

        // The pairing token is a device credential whose only grant is mobile.pair.
        let pairing = f.credentials.authenticate(&payload.pairing_token).unwrap();
        assert!(pairing.permissions.is_empty());
        assert!(pairing.mobile_permissions.unwrap().iter().eq([&MobilePermission::Pair]));
        assert_eq!(pairing.device, mobile_binding(&begun.enrollment_id));

        assert_eq!(f.status(&payload, None).await.unwrap().state(), "open");
        let claimed = f.claim(&payload, phone.claim(&payload)).await.unwrap();
        assert_includes(&claimed, json!({ "state": "claimed" }));
        // No device credential exists until the owner confirms.
        assert_eq!(f.list().await.devices, []);
        assert_eq!(f.readers(), []);

        let listed = f.list().await;
        let code = listed.pairings[0].device.as_ref().unwrap().code.clone();
        assert_eq!(code, code_of(&phone, &payload));
        assert_includes(
            &listed.pairings[0],
            json!({ "state": "claimed", "device": { "name": "Casey's iPhone", "platform": "ios" } }),
        );
        assert_eq!(f.status(&payload, None).await.unwrap().state(), "claimed");

        let confirmed = f.confirm(&payload, &code).await.unwrap();
        assert_eq!(
            js::to_value(&confirmed),
            json!({ "pairingId": payload.pairing_id, "enrollmentId": begun.enrollment_id, "state": "confirmed" })
        );
        // Confirmed is not delivered: the poll answers with a challenge and issues nothing.
        let challenged = f.status(&payload, None).await.unwrap();
        assert_includes(
            &challenged,
            json!({ "state": "confirmed", "enrollmentId": begun.enrollment_id }),
        );
        assert_eq!(js::to_value(&challenged).get("credential"), None);
        assert_eq!(f.list().await.devices, []);
        assert_eq!(f.readers(), []);
        let proof = phone.answer(&challenged, WORKSPACE);
        let status = f.status(&payload, Some(proof)).await.unwrap();
        let credential = delivery_of(&status);
        assert_includes(
            credential,
            json!({
                "enrollmentId": begun.enrollment_id,
                "workspaceId": WORKSPACE,
                "principalId": "local-owner",
            }),
        );
        assert_eq!(time(&credential.expires_at) - T0, 30 * DAY);

        // Delivered once: the pairing credential is revoked, so the phone cannot ask again.
        assert_eq!(f.why_not(&payload.pairing_token), Some(CredentialFailure::Revoked));
        let refusal = f.bound(&payload.pairing_token).err().unwrap();
        assert_eq!(refusal.message(), "invalid credentials");

        let device = f.credentials.authenticate(&credential.token).unwrap();
        assert!(device.mobile_permissions.unwrap().iter().eq([&MobilePermission::Read]));
        assert!(device.permissions.is_empty());
        assert_eq!(device.id, "local-owner");

        let after = f.list().await;
        assert_eq!(after.pairings, []);
        assert_eq!(after.devices.len(), 1);
        assert_includes(
            &after.devices[0],
            json!({
                "enrollmentId": begun.enrollment_id,
                "label": "Casey's iPhone",
                "state": "active",
                // A new enrollment is sent no artifact body until its owner grants it.
                "policy": { "mode": "read-only", "artifactBodies": "none" },
                "scope": { "workflows": "*", "runs": "all" },
            }),
        );
        assert!(!js::stringify(&after).contains(&credential.token));
        assert!(f.audited("credential-delivered"));

        // The registry is private, and holds no token and no secret hash.
        f.is_private("devices.json");
        let on_disk = f.dir.read("devices.json");
        assert!(!on_disk.contains(credential.token.split('.').nth(2).unwrap()));
        assert!(!on_disk.contains("secretSha256"));
    });
}

#[test]
fn gives_a_different_code_for_a_different_key_so_a_substituted_key_is_seen_before_confirmation() {
    local(async {
        let f = Fixture::new();
        let owners = TestPhone::new();
        let attacker = TestPhone::new();
        let payload = f.begin().await;
        // Someone who photographed the QR code claims first, with a key of their own.
        f.claim(&payload, attacker.claim(&payload)).await.unwrap();
        let shown_on_desktop = f.list().await.pairings[0].device.as_ref().unwrap().code.clone();
        let shown_on_owners_phone = code_of(&owners, &payload);
        assert_eq!(shown_on_desktop, code_of(&attacker, &payload));
        assert_ne!(shown_on_desktop, shown_on_owners_phone);
        // Confirming with the code the owner's phone shows is refused, and nothing is issued.
        refused_as(f.confirm(&payload, &shown_on_owners_phone).await, "code");
        assert_eq!(f.status(&payload, None).await.unwrap().state(), "claimed");
        assert_eq!(f.list().await.devices, []);
        // The code also depends on the pairing, so it cannot be replayed into another one.
        let elsewhere = pairing_code(&owners.der, "another-pairing-id");
        assert_ne!(shown_on_owners_phone, elsewhere);
    });
}

#[test]
fn voids_a_pairing_when_it_is_claimed_a_second_time() {
    local(async {
        let f = Fixture::new();
        let payload = f.begin().await;
        let first = TestPhone::new();
        f.claim(&payload, first.claim(&payload)).await.unwrap();
        refused(f.claim(&payload, TestPhone::new().claim(&payload)).await);
        // Voided: the token is dead, the first claim is gone too, and the owner cannot confirm it.
        assert_eq!(f.why_not(&payload.pairing_token), Some(CredentialFailure::Revoked));
        assert_eq!(f.list().await.pairings, []);
        refused_as(f.confirm(&payload, &code_of(&first, &payload)).await, "not-found");
        assert!(f.audited("claim-reused"));
    });
}

#[test]
fn lets_exactly_one_of_two_concurrent_claims_through_then_voids_the_pairing() {
    local(async {
        let f = Fixture::new();
        let payload = f.begin().await;
        let a = TestPhone::named("A");
        let b = TestPhone::named("B");
        let (one, other) = join(
            f.claim(&payload, a.claim(&payload)),
            f.claim(&payload, b.claim(&payload)),
        )
        .await;
        assert_ne!(one.is_ok(), other.is_ok());
        refused(if one.is_ok() { other } else { one });
        assert_eq!(f.list().await.pairings, []);
        assert_eq!(f.list().await.devices, []);
        assert!(f.why_not(&payload.pairing_token).is_some());
    });
}

#[test]
fn refuses_a_claim_after_the_pairing_expired_and_removes_the_pairing() {
    local(async {
        let f = Fixture::new();
        let payload = f.begin().await;
        let authority = f.unchecked(&payload);
        f.clock.advance(600_000);
        // The transport refuses the expired token; a call already past it is refused by the model.
        assert_eq!(f.why_not(&payload.pairing_token), Some(CredentialFailure::Expired));
        let claim = TestPhone::new().claim(&payload);
        refused(f.model.pair_claim(&claim, &authority).await);
        assert_eq!(f.list().await.pairings, []);
        let mut credentials = f.credentials.list().into_iter();
        let held = credentials.find(|credential| credential.id == authority.credential_id);
        assert!(held.unwrap().revoked_at.is_some());
        assert!(f.audited("expired"));
    });
}

#[test]
fn caps_the_time_a_pairing_lives_at_ten_minutes() {
    local(async {
        let f = Fixture::new();
        let begun = f.pair_begin("short", Some(60)).await.unwrap();
        assert_eq!(time(&begun.expires_at) - T0, 60_000);
        let takes = |params: Json| DEVICES_PAIR_BEGIN_PARAMS_SCHEMA.accepts(&params);
        assert!(takes(json!({ "label": "x", "endpoint": ENDPOINT, "ttlSeconds": 600 })));
        assert!(!takes(json!({ "label": "x", "endpoint": ENDPOINT, "ttlSeconds": 601 })));
        assert!(!takes(
            json!({ "label": "x", "endpoint": "http://daemon.example.test" })
        ));
        assert!(!takes(json!({ "label": "x", "endpoint": format!("{ENDPOINT}/path") })));
    });
}

#[test]
fn voids_a_pairing_claimed_for_another_workspace() {
    local(async {
        let f = Fixture::new();
        let payload = f.begin().await;
        let phone = TestPhone::new();
        let elsewhere = PairingPayload {
            workspace_id: ELSEWHERE.to_owned(),
            ..payload.clone()
        };
        refused(f.claim(&payload, phone.claim(&elsewhere)).await);
        assert_eq!(f.why_not(&payload.pairing_token), Some(CredentialFailure::Revoked));
        assert!(f.audited("claim-wrong-workspace"));
    });
}

#[test]
fn refuses_a_proof_for_another_workspace_or_endpoint_even_when_the_claim_names_this_one() {
    local(async {
        let f = Fixture::new();
        let payload = f.begin().await;
        let phone = TestPhone::new();
        let pairing = pairing_of(&payload);
        for proof in [
            phone.proof(&PairingProof {
                workspace_id: ELSEWHERE,
                ..pairing
            }),
            phone.proof(&PairingProof {
                endpoint: "https://other.example.test",
                ..pairing
            }),
        ] {
            let claim = DevicesPairClaimParams {
                proof,
                ..phone.claim(&payload)
            };
            refused(f.claim(&payload, claim).await);
        }
        // Two failures leave it open for the real phone.
        let claimed = f.claim(&payload, phone.claim(&payload)).await.unwrap();
        assert_includes(&claimed, json!({ "state": "claimed" }));
    });
}

#[test]
fn voids_a_pairing_after_three_claims_that_fail_their_proof() {
    local(async {
        let f = Fixture::new();
        let payload = f.begin().await;
        let phone = TestPhone::new();
        let other = TestPhone::new();
        let claim = || phone.claim(&payload);
        let bad = [
            DevicesPairClaimParams {
                proof: other.proof(&pairing_of(&payload)),
                ..claim()
            },
            DevicesPairClaimParams {
                device_key: "AAAA".to_owned(),
                ..claim()
            },
        ];
        for claim in bad {
            refused(f.claim(&payload, claim).await);
        }
        assert_eq!(f.list().await.pairings[0].state, PairingViewState::Open);
        let last = DevicesPairClaimParams {
            proof: "AAAA".to_owned(),
            ..claim()
        };
        refused(f.claim(&payload, last).await);
        assert_eq!(f.list().await.pairings, []);
        assert_eq!(f.why_not(&payload.pairing_token), Some(CredentialFailure::Revoked));
        assert!(f.audited("claim-attempts"));
    });
}

#[test]
fn voids_a_pairing_whose_token_is_used_to_name_another_pairing() {
    local(async {
        let f = Fixture::new();
        let mine = f.begin_as("mine").await;
        let theirs = f.begin_as("theirs").await;
        let phone = TestPhone::new();
        refused(f.claim(&mine, phone.claim(&theirs)).await);
        let params = DevicesPairStatusParams::new(mine.pairing_id.clone());
        refused(f.model.pair_status(&params, &f.phone(&theirs)).await);
        assert_eq!(f.list().await.pairings, []);
    });
}

#[test]
fn accepts_only_a_canonical_p256_key() {
    let phone = TestPhone::new();
    assert!(parse_device_key(&phone.device_key).is_some());
    for (kind, spki) in [
        (
            "secp384r1",
            "MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAEYGbwMQSMpe00wni016vg/kvrzQkGkFOyI4eyAg23Pqit1E5xS7Z1aD9+F74rLuLVLoyxkTbb\
             XRTp3N/8cLlJSsq9/6/ttLmdq3V2rjxB1VvqFvKLnVj2UDkAkshI3kgS",
        ),
        (
            "secp256k1",
            "MFYwEAYHKoZIzj0CAQYFK4EEAAoDQgAEA4Yj84+d9p2k3NNxzOA4EHlGnhY6/WChahlPX+ouS4nVjr8NCIrzoEpYhJ5hfR/71aGKj9v6\
             d2jvmkHaKGbhwA==",
        ),
        (
            "ed25519",
            "MCowBQYDK2VwAyEAQmh/rSWtMH3kwUIxoy63JQJhGlz5V9coxeSUln46XKk=",
        ),
        (
            "rsa",
            "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAxBQrwFxSgyvJ8zXKptsHbpiM5QC6YiAo51n/2x99E4yXazlpIBQvz3Eh7DK5\
             J2ZoN49Bh6jk3TbejQ+wmSzmL80m7Nu67s2h/9lhXOCrhZAkiQ+pHxd8d74DHF6DKRYFoQ9jYbmb18xOM9+Pe7TTS1S5raFz+SfV03NF\
             6YHw2fTwimHNCnzZI8hNXvY4yT0/0a9oCXBvmK4wlt9FtgO06dDkfV2vjhDGCPSh5dffLwxkcUuY6VSxzJqDHKjY0dE2x7sJ9AsnNw73\
             Y0U0o9SXZWc0XKh6hEToGUu5hjqhLoFFqSwcgXNyIvQHvaycEZ56TtQTBOjuqtB3GpwZZeGgjQIDAQAB",
        ),
        ("text", "not base64!"),
        ("trailing bytes", &format!("{}AAAA", phone.device_key)),
    ] {
        assert!(parse_device_key(spki).is_none(), "{kind}");
    }
}

#[test]
fn opens_at_most_five_pairings_and_frees_a_place_when_one_expires_or_is_revoked() {
    local(async {
        let f = Fixture::new();
        let mut begun = Vec::new();
        for i in 0..PAIRING_MAX_OPEN {
            let ttl = if i == 0 { 60 } else { 600 };
            begun.push(f.pair_begin(&format!("phone {i}"), Some(ttl)).await.unwrap());
        }
        refused_as(f.pair_begin("one too many", None).await, "limit");
        let second = &begun[1];
        assert_eq!(
            js::to_value(&f.revoke(&second.enrollment_id).await.unwrap()),
            json!({ "enrollmentId": second.enrollment_id, "kind": "pairing", "revoked": true })
        );
        let token = &second.payload.pairing_token;
        assert_eq!(f.why_not(token), Some(CredentialFailure::Revoked));
        f.pair_begin("sixth", None).await.unwrap();
        refused_as(f.pair_begin("seventh", None).await, "limit");
        f.clock.advance(60_000);
        f.pair_begin("after the first expired", None).await.unwrap();
    });
}

#[test]
fn voids_a_pairing_after_three_wrong_confirmation_codes_and_lets_only_its_own_principal_confirm() {
    local(async {
        let f = Fixture::new();
        let payload = f.begin().await;
        let phone = TestPhone::new();
        refused_as(f.confirm(&payload, "000000").await, "not-claimed");
        f.claim(&payload, phone.claim(&payload)).await.unwrap();
        let code = code_of(&phone, &payload);
        let wrong = if code == "000000" { "000001" } else { "000000" };
        let stranger = DeviceAdminAuthority {
            principal_id: "someone-else".to_owned(),
            credential_id: None,
            recheck: always(),
        };
        let params = DevicesPairConfirmParams {
            pairing_id: payload.pairing_id.clone(),
            code: code.clone(),
        };
        refused_as(f.model.pair_confirm(&params, &stranger).await, "not-found");
        for _ in 0..3 {
            refused_as(f.confirm(&payload, wrong).await, "code");
        }
        refused_as(f.confirm(&payload, &code).await, "not-found");
        assert_eq!(f.why_not(&payload.pairing_token), Some(CredentialFailure::Revoked));
    });
}

#[test]
fn rechecks_the_caller_under_the_lock_and_changes_nothing_when_the_recheck_refuses() {
    local(async {
        let f = Fixture::new();
        let gone = DeviceAdminAuthority {
            principal_id: "local-owner".to_owned(),
            credential_id: None,
            recheck: Rc::new(|| Err(auth_forbidden())),
        };
        let params = DevicesPairBeginParams::new("x".to_owned(), ENDPOINT.to_owned());
        let forbidden = |error: OrreryError| orrery_auth::errors::code_of(&error) == "AUTH_FORBIDDEN";
        assert!(f.model.pair_begin(&params, &gone).await.is_err_and(forbidden));
        assert!(f.model.list(&gone).await.is_err_and(forbidden));
        assert_eq!(f.credentials.list(), []);
        assert_eq!(f.registry.read().unwrap(), DeviceFile::default());
    });
}

// ---------------------------------------------------------------- delivering the credential

/// A pairing the owner has confirmed for `phone`'s key. Nothing has been delivered.
struct Confirmed<'a> {
    f: &'a Fixture,
    phone: &'a TestPhone,
    payload: PairingPayload,
    enrollment_id: String,
}

impl<'a> Confirmed<'a> {
    async fn new(f: &'a Fixture, phone: &'a TestPhone) -> Self {
        let begun = f.pair_begin("Casey's iPhone", None).await.unwrap();
        let payload: PairingPayload = wired(&PAIRING_PAYLOAD_SCHEMA, &begun.payload);
        f.claim(&payload, phone.claim(&payload)).await.unwrap();
        f.confirm(&payload, &code_of(phone, &payload)).await.unwrap();
        Confirmed {
            f,
            phone,
            payload,
            enrollment_id: begun.enrollment_id,
        }
    }

    async fn poll(&self) -> Polled {
        let status = self.f.status(&self.payload, None).await.unwrap();
        let DevicesPairStatusResult::Confirmed(confirmed) = status.clone() else {
            panic!("expected a challenge, got {status:?}");
        };
        Polled { status, confirmed }
    }
    fn prove(&self, proof: String) -> impl Future<Output = Result<DevicesPairStatusResult>> {
        self.f.status(&self.payload, Some(proof))
    }
    /// The right key's answer to `polled`.
    fn answer(&self, polled: &Polled) -> String {
        self.phone.answer(&polled.status, WORKSPACE)
    }
}

/// A `confirmed` status, whole and taken apart.
struct Polled {
    status: DevicesPairStatusResult,
    confirmed: DevicesPairStatusResultConfirmed,
}

impl Polled {
    fn challenge(&self) -> &PairingDeliveryChallenge {
        &self.confirmed.challenge
    }
    fn nonce(&self) -> &str {
        &self.confirmed.challenge.nonce
    }
}

#[test]
fn gives_a_caller_with_the_token_and_pairing_id_but_no_proof_a_challenge_and_never_a_credential() {
    local(async {
        let f = Fixture::new();
        let phone = TestPhone::new();
        let p = Confirmed::new(&f, &phone).await;
        let mut seen = HashSet::new();
        for i in 0..5 {
            // Each poll is a few seconds after the last: the challenge keeps its first expiry.
            if i > 0 {
                f.clock.advance(5_000);
            }
            let polled = p.poll().await;
            assert_includes(
                &polled.status,
                json!({
                    "state": "confirmed",
                    "pairingId": p.payload.pairing_id,
                    "enrollmentId": p.enrollment_id,
                }),
            );
            assert!(!js::stringify(&polled.status).contains("orca1."));
            seen.insert(polled.nonce().to_owned());
            assert_eq!(time(&polled.challenge().expires_at) - T0, 60_000);
        }
        // Overlapping polls get the one live nonce, and polling is not a failed attempt.
        assert_eq!(seen.len(), 1);
        let pairing = f.pairing();
        assert!(seen.contains(&pairing.delivery.unwrap().nonce));
        assert_eq!((pairing.state, pairing.failed_deliveries), (PairingState::Confirmed, 0));
        f.nothing_issued();
    });
}

#[test]
fn refuses_a_proof_by_any_key_but_the_confirmed_one() {
    local(async {
        let f = Fixture::new();
        let phone = TestPhone::new();
        let p = Confirmed::new(&f, &phone).await;
        let thief = TestPhone::new();
        let polled = p.poll().await;
        refused(p.prove(thief.answer(&polled.status, WORKSPACE)).await);
        f.nothing_issued();
        assert!(f.audited("delivery-proof"));
        // The failed proof spent the challenge: the right key cannot answer it afterwards either.
        refused(p.prove(p.answer(&polled)).await);
        f.nothing_issued();
        // The real phone still finishes with a new challenge.
        let answer = p.answer(&p.poll().await);
        assert_eq!(p.prove(answer).await.unwrap().state(), "paired");
    });
}

#[test]
fn refuses_the_claims_signature_and_a_malformed_proof() {
    local(async {
        let f = Fixture::new();
        let phone = TestPhone::new();
        let p = Confirmed::new(&f, &phone).await;
        p.poll().await;
        refused(p.prove(phone.proof(&pairing_of(&p.payload))).await);
        p.poll().await;
        refused(p.prove("AAAA".to_owned()).await);
        f.nothing_issued();
    });
}

#[test]
fn refuses_a_proof_bound_to_another_enrollment_pairing_or_workspace() {
    local(async {
        let f = Fixture::new();
        let phone = TestPhone::new();
        // The same key is confirmed in two pairings; a proof for one is offered to the other.
        let mine = Confirmed::new(&f, &phone).await;
        let other = Confirmed::new(&f, &phone).await;
        let bound = |nonce| PairingDelivery {
            pairing_id: &mine.payload.pairing_id,
            enrollment_id: &mine.enrollment_id,
            workspace_id: WORKSPACE,
            nonce,
        };
        let polled = mine.poll().await;
        let proof = phone.delivery_proof(&PairingDelivery {
            enrollment_id: &other.enrollment_id,
            ..bound(polled.nonce())
        });
        refused(mine.prove(proof).await);
        let second = mine.poll().await;
        let proof = phone.delivery_proof(&PairingDelivery {
            workspace_id: ELSEWHERE,
            ..bound(second.nonce())
        });
        refused(mine.prove(proof).await);
        // A proof that is valid for the other pairing's challenge earns nothing here.
        let theirs = other.poll().await;
        mine.poll().await;
        refused(mine.prove(other.answer(&theirs)).await);
        f.nothing_issued();
        // Three failed proofs voided this pairing. The other is untouched and still finishes.
        let left = f.registry.read().unwrap().pairings;
        let left: Vec<&str> = left.iter().map(|pairing| pairing.pairing_id.as_str()).collect();
        assert_eq!(left, [&other.payload.pairing_id]);
        let answer = other.answer(&other.poll().await);
        assert_includes(
            &other.prove(answer).await.unwrap(),
            json!({ "state": "paired", "credential": { "enrollmentId": other.enrollment_id } }),
        );
    });
}

#[test]
fn delivers_against_a_proof_made_before_a_second_overlapping_poll() {
    local(async {
        let f = Fixture::new();
        let phone = TestPhone::new();
        let p = Confirmed::new(&f, &phone).await;
        let first = p.poll().await;
        let proof = p.answer(&first);
        f.clock.advance(10_000);
        assert_eq!(p.poll().await.challenge(), first.challenge());
        assert_eq!(p.prove(proof).await.unwrap().state(), "paired");
        assert_eq!(f.registry.read().unwrap().devices.len(), 1);
    });
}

#[test]
fn makes_a_new_nonce_once_the_live_one_has_expired_and_never_past_the_pairings_expiry() {
    local(async {
        let f = Fixture::new();
        let phone = TestPhone::new();
        let p = Confirmed::new(&f, &phone).await;
        let first = p.poll().await;
        f.clock.advance(59_999);
        assert_eq!(p.poll().await.challenge(), first.challenge());
        f.clock.advance(1);
        let second = p.poll().await;
        assert_ne!(second.nonce(), first.nonce());
        let ends = |polled: &Polled| time(&polled.challenge().expires_at);
        assert_eq!(ends(&second) - ends(&first), 60_000);
        // The expired one earns nothing; the attempt spends the new one too, so the next is new again.
        refused(p.prove(p.answer(&first)).await);
        let third = p.poll().await;
        assert_ne!(third.nonce(), second.nonce());
        assert!(ends(&third) <= time(&third.confirmed.expires_at));
        assert_eq!(p.prove(p.answer(&third)).await.unwrap().state(), "paired");
    });
}

#[test]
fn a_challenge_made_in_a_pairings_last_minute_ends_with_the_pairing() {
    local(async {
        let f = Fixture::new();
        let phone = TestPhone::new();
        let p = Confirmed::new(&f, &phone).await;
        f.clock.advance(570_000);
        let polled = p.poll().await;
        assert_eq!(polled.challenge().expires_at, p.payload.expires_at);
    });
}

#[test]
fn answers_a_nonce_once_a_replayed_proof_a_spent_nonce_and_an_expired_one_earn_nothing() {
    local(async {
        let f = Fixture::new();
        let phone = TestPhone::new();
        let p = Confirmed::new(&f, &phone).await;
        // Spent: a failed proof rotates the nonce, so the right key's answer to it is too late.
        let first = p.poll().await;
        refused(p.prove(TestPhone::new().answer(&first.status, WORKSPACE)).await);
        let pairing = f.pairing();
        assert_eq!((pairing.failed_deliveries, pairing.delivery), (1, None));
        refused(p.prove(p.answer(&first)).await);
        assert!(f.audited("delivery-no-challenge"));
        // The next poll never hands the consumed nonce out again.
        let next = p.poll().await;
        assert_ne!(next.nonce(), first.nonce());
        refused(p.prove(p.answer(&first)).await);
        f.nothing_issued();

        // Expired: a correct proof that arrives after the nonce's minute.
        let g = Fixture::over(f.dir.clone());
        let q = Confirmed::new(&g, &phone).await;
        let stale = q.poll().await;
        g.clock.advance(60_000);
        refused(q.prove(q.answer(&stale)).await);
        assert!(g.audited("delivery-challenge-expired"));
        g.nothing_issued();

        // Replayed after a delivery: the proof that worked is refused, and no second credential exists.
        let proof = q.answer(&q.poll().await);
        let authority = g.unchecked(&q.payload);
        assert_eq!(q.prove(proof.clone()).await.unwrap().state(), "paired");
        refused(g.late_proof(&q.payload, proof, &authority).await);
        assert_eq!(g.live_readers(), 1);
    });
}

#[test]
fn refuses_a_proof_before_the_owner_has_confirmed() {
    local(async {
        let f = Fixture::new();
        let phone = TestPhone::new();
        let begun = f.pair_begin("phone", None).await.unwrap();
        let payload: PairingPayload = wired(&PAIRING_PAYLOAD_SCHEMA, &begun.payload);
        f.claim(&payload, phone.claim(&payload)).await.unwrap();
        let guess = phone.delivery_proof(&PairingDelivery {
            pairing_id: &payload.pairing_id,
            enrollment_id: &begun.enrollment_id,
            workspace_id: WORKSPACE,
            nonce: &"A".repeat(43),
        });
        refused(f.status(&payload, Some(guess)).await);
        assert!(f.audited("delivery-not-confirmed"));
        f.nothing_issued();
    });
}

#[test]
fn voids_the_pairing_after_three_proofs_that_fail_and_the_right_key_is_then_too_late() {
    local(async {
        let f = Fixture::new();
        let phone = TestPhone::new();
        let p = Confirmed::new(&f, &phone).await;
        let thief = TestPhone::new();
        for _ in 0..2 {
            let polled = p.poll().await;
            refused(p.prove(thief.answer(&polled.status, WORKSPACE)).await);
        }
        let pairing = f.pairing();
        assert_eq!((pairing.state, pairing.failed_deliveries), (PairingState::Confirmed, 2));
        let last = p.poll().await;
        let authority = f.unchecked(&p.payload);
        refused(p.prove(thief.answer(&last.status, WORKSPACE)).await);
        assert_eq!(f.registry.read().unwrap().pairings, []);
        assert_eq!(f.why_not(&p.payload.pairing_token), Some(CredentialFailure::Revoked));
        assert!(f.audited("delivery-attempts"));
        refused(f.late_proof(&p.payload, p.answer(&last), &authority).await);
        f.nothing_issued();
    });
}

#[test]
fn delivers_to_exactly_one_of_two_concurrent_calls_with_the_same_valid_proof() {
    local(async {
        let f = Fixture::new();
        let phone = TestPhone::new();
        let p = Confirmed::new(&f, &phone).await;
        let proof = p.answer(&p.poll().await);
        let (one, other) = join(p.prove(proof.clone()), p.prove(proof)).await;
        assert_ne!(one.is_ok(), other.is_ok());
        assert_eq!(f.live_readers(), 1);
        assert_eq!(f.registry.read().unwrap().devices.len(), 1);
    });
}

// ---------------------------------------------------------------- the inventory and revocation

async fn paired(f: &Fixture, label: &str) -> DeviceCredential {
    let phone = TestPhone::named(label);
    let payload = f.begin_as(label).await;
    let claim = phone.claim(&payload);
    delivered(f, &phone, &payload, claim).await
}

/// The credential that `claim` earns `phone`.
async fn delivered(
    f: &Fixture,
    phone: &TestPhone,
    payload: &PairingPayload,
    claim: DevicesPairClaimParams,
) -> DeviceCredential {
    f.claim(payload, claim).await.unwrap();
    f.confirm(payload, &code_of(phone, payload)).await.unwrap();
    let challenged = f.status(payload, None).await.unwrap();
    let status = f.status(payload, Some(phone.answer(&challenged, WORKSPACE))).await;
    delivery_of(&status.unwrap()).clone()
}

#[track_caller]
fn has_policy(device: &DeviceView, policy: Json) {
    assert_eq!(js::to_value(&device.policy), policy);
}

/// The artifact body grant on record.
#[track_caller]
fn bodies_held(f: &Fixture) -> Option<ArtifactBodies> {
    f.registry.read().unwrap().devices[0].policy.artifact_bodies
}

#[test]
fn renames_a_device_and_sets_its_policy_changing_the_policy_revision() {
    local(async {
        let f = Fixture::new();
        let credential = paired(&f, "Casey's iPhone").await;
        let id = &credential.enrollment_id;
        let renamed = f.rename(id, "Work phone").await.unwrap().device;
        assert_eq!(renamed.label, "Work phone");
        assert_eq!(renamed.policy_revision, credential.policy_revision);
        let set = f.set_policy(id, json!({ "mode": "read-only" })).await.unwrap().device;
        assert_ne!(set.policy_revision, credential.policy_revision);
        has_policy(&set, json!({ "mode": "read-only", "artifactBodies": "none" }));
        // The artifact body grant is the owner's to give, and each change is a new revision.
        let allowed = json!({ "mode": "read-only", "artifactBodies": "allowlisted" });
        let grant = f.set_policy(id, allowed.clone()).await.unwrap().device;
        has_policy(&grant, allowed);
        assert_ne!(grant.policy_revision, set.policy_revision);
        assert_eq!(bodies_held(&f), Some(ArtifactBodies::Allowlisted));
        // A policy set without it withdraws it: the call replaces the whole policy.
        let withdrawn = f.set_policy(id, json!({ "mode": "read-only" })).await.unwrap().device;
        has_policy(&withdrawn, json!({ "mode": "read-only", "artifactBodies": "none" }));
        // Commands are not served, so the policy cannot be stored ahead of them.
        let commands = f.set_policy(id, json!({ "mode": "commands" })).await;
        fails_with(commands, ErrorCode::NotSupported);
        let unknown = f.rename("no-such-enrollment", "x").await;
        fails_with(unknown, ErrorCode::DeviceNotFound);
        // Setting a policy never widens the credential.
        let principal = f.credentials.authenticate(&credential.token).unwrap();
        let held = principal.mobile_permissions.unwrap();
        assert!(held.iter().eq([&MobilePermission::Read]));
    });
}

#[test]
fn set_policy_keeps_its_full_replacement_contract_an_older_caller_that_omits_the_grant_still_withdraws_it() {
    local(async {
        let f = Fixture::new();
        let credential = paired(&f, "Casey's iPhone").await;
        let id = &credential.enrollment_id;
        let allowed = json!({ "mode": "read-only", "artifactBodies": "allowlisted" });
        f.set_policy(id, allowed).await.unwrap();
        // A v0.10.0-style caller relies on omission to take artifact bodies away; on this daemon it still does.
        let replaced = f.set_policy(id, json!({ "mode": "read-only" })).await.unwrap();
        has_policy(
            &replaced.device,
            json!({ "mode": "read-only", "artifactBodies": "none" }),
        );
        assert_eq!(bodies_held(&f), Some(ArtifactBodies::None));
    });
}

#[test]
fn set_mode_changes_the_mode_alone_and_keeps_the_grant_held_now_so_a_stale_list_cannot_restore_or_withdraw_it() {
    use DevicesSetModeParamsMode::{Commands, ReadOnly};
    local(async {
        let f = Fixture::new();
        let credential = paired(&f, "Casey's iPhone").await;
        let id = &credential.enrollment_id;
        let allowed = json!({ "mode": "read-only", "artifactBodies": "allowlisted" });
        let none = json!({ "mode": "read-only", "artifactBodies": "none" });
        let granted = f.set_policy(id, allowed.clone()).await.unwrap().device;
        // One client lists the device, with the grant...
        let stale = f.view(id).await;
        let listed = stale.policy.artifact_bodies;
        assert_eq!(listed, Some(DevicePolicyArtifactBodies::Allowlisted));
        // ...another withdraws it afterwards...
        f.set_policy(id, none.clone()).await.unwrap();
        // ...and the first switches the mode with setMode, which reads the grant in its own transaction.
        let toggled = f.set_mode(id, ReadOnly).await.unwrap().device;
        has_policy(&toggled, none);
        assert_ne!(toggled.policy_revision, granted.policy_revision);
        assert_eq!(bodies_held(&f), Some(ArtifactBodies::None));
        // The same the other way: a grant made after the list is not withdrawn by the toggle.
        f.set_policy(id, allowed.clone()).await.unwrap();
        let again = f.set_mode(id, ReadOnly).await.unwrap().device;
        has_policy(&again, allowed);
        // Its other checks are setPolicy's: commands are not served here, an unknown or revoked device is refused.
        fails_with(f.set_mode(id, Commands).await, ErrorCode::NotSupported);
        let unknown = f.set_mode("no-such-enrollment", ReadOnly).await;
        fails_with(unknown, ErrorCode::DeviceNotFound);
        f.revoke(id).await.unwrap();
        fails_with(f.set_mode(id, ReadOnly).await, ErrorCode::DeviceNotFound);
    });
}

#[test]
fn revokes_the_credential_and_deletes_the_push_address_and_only_that_devices() {
    local(async {
        let f = Fixture::new();
        let lost = paired(&f, "Lost phone").await;
        let kept = paired(&f, "Kept phone").await;
        let (lost_id, kept_id) = (&lost.enrollment_id, &kept.enrollment_id);
        let addresses = json!({ lost_id: { "token": "apns-lost" }, kept_id: { "token": "apns-kept" } });
        let push = json!({ "version": 1, "addresses": addresses });
        f.dir.write("device-push.json", &js::stringify(&push));
        assert_eq!(
            js::to_value(&f.revoke(lost_id).await.unwrap()),
            json!({ "enrollmentId": lost_id, "kind": "device", "revoked": true })
        );
        assert_eq!(f.why_not(&lost.token), Some(CredentialFailure::Revoked));
        assert_eq!(f.why_not(&kept.token), None);
        let push = js::parse(&f.dir.read("device-push.json")).unwrap();
        assert!(push["addresses"].as_object().unwrap().keys().eq([kept_id]));
        f.is_private("device-push.json");
        assert_eq!(f.view(lost_id).await.state, DeviceViewState::Revoked);
        assert_eq!(f.view(kept_id).await.state, DeviceViewState::Active);
        // Again is not an error, and a revoked device takes no new policy.
        assert!(!f.revoke(lost_id).await.unwrap().revoked);
        let policy = f.set_policy(lost_id, json!({ "mode": "read-only" })).await;
        fails_with(policy, ErrorCode::DeviceNotFound);
        fails_with(f.revoke("no-such-enrollment").await, ErrorCode::DeviceNotFound);
    });
}

#[test]
fn marks_a_device_revoked_when_its_credential_was_revoked_another_way() {
    local(async {
        let f = Fixture::new();
        let credential = paired(&f, "Casey's iPhone").await;
        let push = json!({ "version": 1, "addresses": { credential.enrollment_id: {} } });
        f.dir.write("device-push.json", &js::stringify(&push));
        assert!(f.credentials.revoke(&credential.credential_id).await.unwrap());
        assert_eq!(f.list().await.devices[0].state, DeviceViewState::Revoked);
        let push = js::parse(&f.dir.read("device-push.json")).unwrap();
        assert_eq!(push, json!({ "version": 1, "addresses": {} }));
    });
}

#[test]
fn revokes_a_device_credential_that_no_enrollment_names() {
    local(async {
        let f = Fixture::new();
        let credential = paired(&f, "Casey's iPhone").await;
        // What a crash between issuing and recording leaves, and what a rotation by hand leaves.
        let orphan = f.credentials.issue(IssueOptions {
            principal: "local-owner".to_owned(),
            scope: Some(unrestricted()),
            device: mobile_binding("orphan-enrollment"),
            mobile_permissions: Some(vec![MobilePermission::Read]),
            ttl_ms: Some(60_000),
            ..IssueOptions::default()
        });
        let orphan = orphan.await.unwrap();
        let expiry = Expiry {
            expires_at: None,
            ttl_ms: Some(60_000),
        };
        let rotated = f.credentials.rotate(&credential.credential_id, expiry).await.unwrap();
        f.list().await;
        assert_eq!(f.why_not(&orphan.token), Some(CredentialFailure::Revoked));
        assert_eq!(f.why_not(&rotated.token), Some(CredentialFailure::Revoked));
        assert_eq!(f.list().await.devices[0].state, DeviceViewState::Revoked);
    });
}

#[test]
fn shows_an_expired_device_as_expired_and_fails_closed_on_a_registry_it_cannot_read() {
    local(async {
        let f = Fixture::new();
        paired(&f, "Casey's iPhone").await;
        f.clock.advance(30 * DAY);
        assert_eq!(f.list().await.devices[0].state, DeviceViewState::Expired);
        let file = f.dir.write("devices.json", "{ not json");
        let says = |text: &'static str| move |error: OrreryError| error.message().contains(text);
        let listed = f.model.list(&f.owner).await;
        assert!(listed.is_err_and(says("device registry is not valid")));
        assert!(f.pair_begin("x", None).await.is_err_and(says("not valid")));
        assert!(DeviceRegistry::open(file).is_err_and(says("not valid")));
    });
}

// ---------------------------------------------------------------- a confirmation key at pairing (protocol 2.124)

#[test]
fn a_confirmation_key_is_registered_only_as_the_device_keys_proof_covers_it_and_must_be_a_key_of_its_own() {
    local(async {
        let f = Fixture::new();
        let phone = TestPhone::new();
        let confirm = TestPhone::new().device_key;

        // A confirmation key the proof does not cover is refused: nobody can add one in transit.
        let payload = f.begin().await;
        let added = DevicesPairClaimParams {
            confirm_key: Some(confirm.clone()),
            ..phone.claim(&payload)
        };
        refused(f.claim(&payload, added).await);
        // The device key itself is not a confirmation key.
        let payload = f.begin().await;
        refused(f.claim(&payload, claim_with(&phone, &payload, &phone.device_key)).await);

        // Covered by the proof: claimed, confirmed and delivered with the key on the enrollment.
        let payload = f.begin().await;
        f.claim(&payload, claim_with(&phone, &payload, &confirm)).await.unwrap();
        let mut pairings = f.list().await.pairings.into_iter();
        let claimed = pairings.find(|pairing| pairing.pairing_id == payload.pairing_id);
        let code = claimed.unwrap().device.unwrap().code;
        f.confirm(&payload, &code).await.unwrap();
        let challenged = f.status(&payload, None).await.unwrap();
        let status = f.status(&payload, Some(phone.answer(&challenged, WORKSPACE))).await;
        let id = delivery_of(&status.unwrap()).enrollment_id.clone();
        let mut devices = f.registry.read().unwrap().devices.into_iter();
        let device = devices.find(|device| device.enrollment_id == id).unwrap();
        assert_eq!(device.confirm_key, Some(confirm));
        let fingerprint = f.view(&id).await.confirm_key_fingerprint.unwrap();
        assert!(regexp!(r"^sha256:[0-9a-f]{64}$").test(&fingerprint));
        // This daemon serves no commands: the owner cannot store the mode, key or not.
        let commands = f.set_policy(&id, json!({ "mode": "commands" })).await;
        fails_with(commands, ErrorCode::NotSupported);
    });
}

/// A claim that registers `key`, with `phone`'s proof covering it.
fn claim_with(phone: &TestPhone, payload: &PairingPayload, key: &str) -> DevicesPairClaimParams {
    DevicesPairClaimParams {
        confirm_key: Some(key.to_owned()),
        proof: phone.proof(&PairingProof {
            confirm_key: Some(key),
            ..pairing_of(payload)
        }),
        ..phone.claim(payload)
    }
}

// ---------------------------------------------------------------- beyond the suite
//
// What mobile-watch.test.ts, mobile-commands.test.ts and mobile-push.test.ts check through a daemon,
// checked at the model.

/// The device behind `credential`, as the transport binds it for a renewal.
fn renewing(f: &Fixture, credential: &DeviceCredential) -> DeviceRenewAuthority {
    let (credentials, id) = (f.credentials.clone(), credential.credential_id.clone());
    DeviceRenewAuthority {
        credential_id: credential.credential_id.clone(),
        enrollment_id: credential.enrollment_id.clone(),
        recheck: Rc::new(move || credentials.current(&id).map(drop).map_err(|_| auth_invalid())),
    }
}

async fn renew(f: &Fixture, credential: &DeviceCredential, proof: Option<String>) -> Result<MobileRenewResult> {
    let params = MobileRenewParams { proof };
    f.model.renew(&params, &renewing(f, credential)).await
}

async fn renewal_challenge(f: &Fixture, credential: &DeviceCredential) -> MobileRenewResultChallengeChallenge {
    match renew(f, credential, None).await.unwrap() {
        MobileRenewResult::Challenge(given) => given.challenge,
        other => panic!("expected a challenge, got {other:?}"),
    }
}

fn renewal_proof(phone: &TestPhone, credential: &DeviceCredential, nonce: &str) -> Option<String> {
    let message = mobile_renew_proof_message(&MobileRenewal {
        enrollment_id: &credential.enrollment_id,
        workspace_id: WORKSPACE,
        credential_id: &credential.credential_id,
        nonce,
    });
    Some(phone.sign(&message))
}

#[track_caller]
fn auth_error_of<T: Debug>(answered: Result<T>) -> String {
    orrery_auth::errors::code_of(&answered.expect_err("a refusal"))
}

#[test]
fn renews_against_the_enrolled_key_once_per_nonce_and_ends_the_old_credential() {
    local(async {
        let f = Fixture::new();
        let phone = TestPhone::new();
        let payload = f.begin().await;
        let old = delivered(&f, &phone, &payload, phone.claim(&payload)).await;

        f.clock.advance(DAY);
        let first = renewal_challenge(&f, &old).await;
        f.clock.advance(59_999);
        // An overlapping call gets the live challenge, with its first expiry.
        assert_eq!(renewal_challenge(&f, &old).await, first);
        let thief = TestPhone::new();
        for (proof, reason) in [
            (renewal_proof(&thief, &old, &first.nonce), "renew-proof"),
            // The failed proof spent the challenge, so the right key is too late.
            (renewal_proof(&phone, &old, &first.nonce), "renew-no-challenge"),
        ] {
            assert_eq!(auth_error_of(renew(&f, &old, proof).await), "AUTH_FORBIDDEN");
            assert!(f.audited(reason), "{reason}");
        }
        let second = renewal_challenge(&f, &old).await;
        assert_ne!(second.nonce, first.nonce);
        f.clock.advance(60_000);
        let late = renew(&f, &old, renewal_proof(&phone, &old, &second.nonce)).await;
        assert_eq!(auth_error_of(late), "AUTH_FORBIDDEN");
        assert!(f.audited("renew-challenge-expired"));
        // None of it ended the phone's access.
        assert_eq!(f.why_not(&old.token), None);

        let third = renewal_challenge(&f, &old).await;
        let proof = renewal_proof(&phone, &old, &third.nonce);
        let MobileRenewResult::Renewed(renewed) = renew(&f, &old, proof.clone()).await.unwrap() else {
            panic!("expected a new credential");
        };
        let new = renewed.credential;
        // Sliding: 30 days from the renewal, not from the enrollment.
        assert_eq!(time(&new.expires_at) - f.clock.now(), 30 * DAY);
        assert_eq!(f.why_not(&old.token), Some(CredentialFailure::Revoked));
        let principal = f.credentials.authenticate(&new.token).unwrap();
        assert!(
            principal
                .mobile_permissions
                .unwrap()
                .iter()
                .eq([&MobilePermission::Read])
        );
        let device = f.registry.read().unwrap().devices.remove(0);
        assert_eq!((device.credential_id, device.renewal), (new.credential_id, None));
        assert!(f.audited("credential-renewed"));
        // The credential that asked is gone, and what it is bound to does not take its proof again.
        assert_eq!(auth_error_of(renew(&f, &old, proof.clone()).await), "AUTH_INVALID");
        let past = DeviceRenewAuthority {
            recheck: always(),
            ..renewing(&f, &old)
        };
        let replayed = f.model.renew(&MobileRenewParams { proof }, &past).await;
        assert_eq!(auth_error_of(replayed), "AUTH_FORBIDDEN");
    });
}

#[test]
fn renews_no_revoked_enrollment_and_none_past_its_end() {
    local(async {
        let f = Fixture::new();
        let revoked = paired(&f, "Lost phone").await;
        let expired = paired(&f, "Old phone").await;
        let past = |credential| DeviceRenewAuthority {
            recheck: always(),
            ..renewing(&f, credential)
        };
        f.revoke(&revoked.enrollment_id).await.unwrap();
        let params = MobileRenewParams::default();
        let answered = f.model.renew(&params, &past(&revoked)).await;
        assert_eq!(auth_error_of(answered), "AUTH_FORBIDDEN");
        f.clock.advance(30 * DAY);
        let answered = f.model.renew(&params, &past(&expired)).await;
        assert_eq!(auth_error_of(answered), "AUTH_FORBIDDEN");
    });
}

#[test]
fn a_daemon_that_serves_commands_grants_them_with_the_policy_and_only_to_a_device_with_a_confirmation_key() {
    local(async {
        let mut f = Fixture::new();
        f.model.commands = true;
        let phone = TestPhone::new();
        let payload = f.begin().await;
        let claim = claim_with(&phone, &payload, &TestPhone::new().device_key);
        let with_key = delivered(&f, &phone, &payload, claim).await;
        let without = paired(&f, "Keyless phone").await;
        let may_command = |credential: &DeviceCredential| {
            let principal = f.credentials.authenticate(&credential.token).unwrap();
            holds_mobile(&principal, MobilePermission::Command)
        };

        let id = &with_key.enrollment_id;
        let set = f.set_policy(id, json!({ "mode": "commands" })).await.unwrap().device;
        has_policy(&set, json!({ "mode": "commands", "artifactBodies": "none" }));
        assert!(may_command(&with_key));
        f.set_mode(id, DevicesSetModeParamsMode::ReadOnly).await.unwrap();
        assert!(!may_command(&with_key));
        f.set_mode(id, DevicesSetModeParamsMode::Commands).await.unwrap();
        assert!(may_command(&with_key));

        let launch = json!([{ "workflowId": "w", "workflowRevision": "r" }]);
        for (id, policy, reason) in [
            (
                id,
                json!({ "mode": "commands", "launch": launch }),
                "launch-not-available",
            ),
            (&without.enrollment_id, json!({ "mode": "commands" }), "no-confirm-key"),
        ] {
            let error = f.set_policy(id, policy).await.unwrap_err();
            assert!(error.is(ErrorCode::NotSupported), "{error:?}");
            assert_eq!(error.detail("reason"), Some(&json!(reason)));
        }
        assert!(!may_command(&without));
    });
}

#[test]
fn lists_push_health_and_lists_without_it_when_it_cannot_be_read() {
    local(async {
        let mut f = Fixture::new();
        let known = paired(&f, "Known phone").await;
        let unknown = paired(&f, "Unknown phone").await;
        assert_eq!(f.view(&known.enrollment_id).await.push, None);
        let health = DevicePushHealth::new(true);
        let held = PushHealth::from([(known.enrollment_id.clone(), health.clone())]);
        f.model.push_health = Some(Rc::new(move || Ok(held.clone())));
        assert_eq!(f.view(&known.enrollment_id).await.push, Some(health));
        let none = Some(DevicePushHealth::new(false));
        assert_eq!(f.view(&unknown.enrollment_id).await.push, none);
        f.model.push_health = Some(Rc::new(|| Err(OrreryError::plain("unreadable"))));
        assert_eq!(f.view(&known.enrollment_id).await.push, None);
    });
}

#[test]
fn pairs_only_where_the_workspace_is_known() {
    local(async {
        let mut f = Fixture::new();
        f.model.workspace = None;
        fails_with(f.pair_begin("x", None).await, ErrorCode::NotSupported);
        assert_eq!(f.list().await.pairings, []);
    });
}
