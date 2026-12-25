//! A phone, as the pairing and mobile tests need one.

use orrery_base::{Json, json};
use orrery_protocol::devices::{PairingDelivery, PairingProof, pairing_delivery_proof_message, pairing_proof_message};
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::EncodePublicKey as _;

use crate::auth_device_fence::WORKSPACE;

/// A phone: a P-256 key, its SPKI encoding and pairing proofs signed with it. From
/// packages/daemon/test/device-fixture.ts.
pub struct Phone {
    key: SigningKey,
    /// SubjectPublicKeyInfo, DER, base64: what `devices.pairClaim` takes.
    pub device_key: String,
}

impl Phone {
    /// Each `seed` is another phone.
    pub fn new(seed: u8) -> Phone {
        let key = SigningKey::from_slice(&[seed; 32]).unwrap();
        let der = key.verifying_key().to_public_key_der().unwrap();
        Phone {
            device_key: orrery_js::buffer::to_base64(der.as_bytes()),
            key,
        }
    }

    pub fn sign(&self, message: &str) -> String {
        let signature: Signature = self.key.sign(message.as_bytes());
        orrery_js::buffer::to_base64(signature.to_der().as_bytes())
    }

    /// A well-formed claim for `payload`.
    pub fn claim(&self, payload: &Json) -> Json {
        let proof = pairing_proof_message(&PairingProof {
            pairing_id: text(&payload["pairingId"]),
            workspace_id: text(&payload["workspaceId"]),
            endpoint: text(&payload["endpoint"]),
            confirm_key: None,
        });
        json!({
            "pairingId": payload["pairingId"],
            "workspaceId": payload["workspaceId"],
            "deviceKey": self.device_key,
            "deviceName": "Casey's iPhone",
            "platform": "ios",
            "appVersion": "1.0.0",
            "proof": self.sign(&proof),
        })
    }

    /// The delivery proof that answers a `confirmed` status: this key's signature over the confirmed
    /// pairing's challenge.
    pub fn answer(&self, status: &Json) -> String {
        let status = &status["result"];
        assert_eq!(status["state"], json!("confirmed"), "{status}");
        self.sign(&pairing_delivery_proof_message(&PairingDelivery {
            pairing_id: text(&status["pairingId"]),
            enrollment_id: text(&status["enrollmentId"]),
            workspace_id: WORKSPACE,
            nonce: text(&status["challenge"]["nonce"]),
        }))
    }
}

#[track_caller]
pub fn text(value: &Json) -> &str {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}"))
}
