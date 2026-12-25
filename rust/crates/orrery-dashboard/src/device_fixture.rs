//! packages/daemon/test/device-fixture.ts: a phone for tests, with a P-256 key, its SPKI encoding and
//! pairing proofs signed with it.

use orrery_js::buffer::to_base64;
use orrery_protocol::devices::{
    DevicesPairClaimParams, DevicesPairStatusResult, PairingDelivery, PairingPayload, PairingProof,
    pairing_delivery_proof_message, pairing_proof_message,
};
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::EncodePublicKey as _;

pub struct TestPhone {
    pub private_key: SigningKey,
    /// SubjectPublicKeyInfo, DER, base64: what `devices.pairClaim` takes.
    pub device_key: String,
    pub der: Vec<u8>,
    name: String,
}

/// What a claim's proof covers of `payload`. Name a confirmation key by setting `confirm_key`.
pub fn pairing_of(payload: &PairingPayload) -> PairingProof<'_> {
    PairingProof {
        pairing_id: &payload.pairing_id,
        workspace_id: &payload.workspace_id,
        endpoint: &payload.endpoint,
        confirm_key: None,
    }
}

impl TestPhone {
    pub fn new() -> Self {
        Self::named("Casey's iPhone")
    }

    pub fn named(name: &str) -> Self {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).expect("random bytes");
        let private_key = SigningKey::from_slice(&bytes).expect("a key");
        let der = private_key.verifying_key().to_public_key_der().expect("its SPKI");
        let der = der.as_bytes().to_vec();
        TestPhone {
            private_key,
            device_key: to_base64(&der),
            der,
            name: name.to_owned(),
        }
    }

    /// This key's ECDSA P-256 SHA-256 signature over `message`: DER, base64.
    pub fn sign(&self, message: &str) -> String {
        let signature: Signature = self.private_key.sign(message.as_bytes());
        to_base64(signature.to_der().as_bytes())
    }

    pub fn proof(&self, pairing: &PairingProof<'_>) -> String {
        self.sign(&pairing_proof_message(pairing))
    }

    /// The delivery proof: this key's signature over a confirmed pairing's challenge.
    pub fn delivery_proof(&self, delivery: &PairingDelivery<'_>) -> String {
        self.sign(&pairing_delivery_proof_message(delivery))
    }

    /// The delivery proof that answers a `confirmed` status from `workspace_id`'s daemon.
    #[track_caller]
    pub fn answer(&self, status: &DevicesPairStatusResult, workspace_id: &str) -> String {
        let DevicesPairStatusResult::Confirmed(status) = status else {
            panic!("expected a confirmed pairing, got {}", status.state());
        };
        self.delivery_proof(&PairingDelivery {
            pairing_id: &status.pairing_id,
            enrollment_id: &status.enrollment_id,
            workspace_id,
            nonce: &status.challenge.nonce,
        })
    }

    /// A well-formed claim for `payload`. Replace any field with `DevicesPairClaimParams { …,
    /// ..phone.claim(&payload) }`.
    pub fn claim(&self, payload: &PairingPayload) -> DevicesPairClaimParams {
        DevicesPairClaimParams::new(
            payload.pairing_id.clone(),
            payload.workspace_id.clone(),
            self.device_key.clone(),
            self.name.clone(),
            "ios".to_owned(),
            "1.0.0".to_owned(),
            self.proof(&pairing_of(payload)),
        )
    }
}

#[test]
fn what_a_phone_signs_holds_for_the_key_it_claims_with() {
    use orrery_auth::devices::{parse_device_key, verify_device_signature};
    use orrery_protocol::devices::{DevicesPairStatusResultConfirmed, PairingDeliveryChallenge};

    let phone = TestPhone::new();
    let payload = PairingPayload {
        endpoint: "https://daemon.example.test".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        pairing_id: "pairing-1".to_owned(),
        pairing_token: "token".to_owned(),
        expires_at: "2026-12-10T10:10:00.000Z".to_owned(),
    };
    let claim = phone.claim(&payload);
    let key = parse_device_key(&claim.device_key).expect("a device key");
    assert_eq!(key.der, phone.der);
    let signed = pairing_proof_message(&pairing_of(&payload));
    assert!(verify_device_signature(&key, &signed, &claim.proof));

    let nonce = "A".repeat(43);
    let status = DevicesPairStatusResultConfirmed {
        pairing_id: payload.pairing_id.clone(),
        enrollment_id: "enrollment-1".to_owned(),
        challenge: PairingDeliveryChallenge {
            nonce: nonce.clone(),
            expires_at: payload.expires_at.clone(),
        },
        expires_at: payload.expires_at.clone(),
    };
    let signed = pairing_delivery_proof_message(&PairingDelivery {
        pairing_id: &payload.pairing_id,
        enrollment_id: "enrollment-1",
        workspace_id: "workspace-1",
        nonce: &nonce,
    });
    let answer = phone.answer(&status.into(), "workspace-1");
    assert!(verify_device_signature(&key, &signed, &answer));
    assert!(!verify_device_signature(&key, &signed, &claim.proof));
    let other = parse_device_key(&TestPhone::named("Another phone").device_key).expect("a device key");
    assert!(!verify_device_signature(&other, &signed, &answer));
}
