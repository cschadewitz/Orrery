//! packages/protocol/src/devices.ts: what a device signs, and the checks of its schemas.

use std::collections::HashSet;

use orrery_js::json::Value;
use orrery_js::uri::Url;
use orrery_schema::Function;

pub use crate::generated::devices::*;

pub struct PairingProof<'a> {
    pub pairing_id: &'a str,
    pub workspace_id: &'a str,
    pub endpoint: &'a str,
    /// The confirmation key the claim registers (protocol 2.124), when it registers one. It is then
    /// a fifth line, so the device key's signature vouches for it and nobody can add, drop or swap
    /// it on the way. Without one the message is the four lines it always was.
    pub confirm_key: Option<&'a str>,
}

/// The exact text a device signs in `devices.pairClaim`. The lines are fixed and none of the three
/// values can contain a newline, so one signature cannot be read as another pairing's.
pub fn pairing_proof_message(pairing: &PairingProof<'_>) -> String {
    let PairingProof {
        pairing_id,
        workspace_id,
        endpoint,
        confirm_key,
    } = pairing;
    let mut message = ["orrery-pairing-v1", pairing_id, workspace_id, endpoint].join("\n");
    if let Some(key) = confirm_key {
        message.push_str("\nconfirm-key ");
        message.push_str(key);
    }
    message
}

pub struct PairingDelivery<'a> {
    pub pairing_id: &'a str,
    pub enrollment_id: &'a str,
    pub workspace_id: &'a str,
    pub nonce: &'a str,
}

/// The exact text a device signs to be given its credential (`devices.pairStatus` with `proof`).
/// The first line differs from the claim's, so a claim's signature is never a delivery proof. The
/// nonce is the daemon's, fresh for each challenge; the enrollment id is the one the confirmed
/// pairing becomes, so a proof made for one enrollment is not a proof for another.
pub fn pairing_delivery_proof_message(delivery: &PairingDelivery<'_>) -> String {
    [
        "orrery-pairing-delivery-v1",
        delivery.pairing_id,
        delivery.enrollment_id,
        delivery.workspace_id,
        delivery.nonce,
    ]
    .join("\n")
}

/// An origin and nothing more: https, or http on a loopback address.
fn is_pairing_endpoint(value: &Value) -> bool {
    let Some((text, url)) = value.as_str().and_then(|text| Some((text, Url::parse(text).ok()?))) else {
        return false;
    };
    if url.origin().ascii_serialization() != text {
        return false;
    }
    match url.scheme() {
        "https" => true,
        "http" => matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
        _ => false,
    }
}

pub(crate) static FUNCTIONS: &[Function] = &[
    Function::is(
        "protocol/src/devices.ts#PairingEndpointSchema",
        "4d452ef8dea5a065",
        is_pairing_endpoint,
    ),
    Function::is(
        "protocol/src/devices.ts#DevicePolicySchema",
        "cde12f84a4e9936c",
        |policy| {
            let mut workflows = HashSet::new();
            let launch = policy.get("launch").and_then(Value::as_array);
            launch.is_none_or(|launch| launch.iter().all(|entry| workflows.insert(&entry["workflowId"])))
        },
    ),
    Function::is(
        "protocol/src/devices.ts#DevicePolicySchema.2",
        "ee7d4e5f5ae31722",
        |policy| policy["mode"] == "commands" || policy.get("launch").is_none(),
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PAIRING_ENDPOINT_SCHEMA;
    use serde_json::json;

    #[test]
    fn the_messages_a_device_signs_are_fixed_lines() {
        let mut proof = PairingProof {
            pairing_id: "pairing-1",
            workspace_id: "workspace-1",
            endpoint: "https://daemon.example",
            confirm_key: None,
        };
        let claim = "orrery-pairing-v1\npairing-1\nworkspace-1\nhttps://daemon.example";
        assert_eq!(pairing_proof_message(&proof), claim);
        proof.confirm_key = Some("KEY");
        assert_eq!(pairing_proof_message(&proof), format!("{claim}\nconfirm-key KEY"));
        let delivery = PairingDelivery {
            pairing_id: "pairing-1",
            enrollment_id: "enrollment-1",
            workspace_id: "workspace-1",
            nonce: "nonce-1",
        };
        assert_eq!(
            pairing_delivery_proof_message(&delivery),
            "orrery-pairing-delivery-v1\npairing-1\nenrollment-1\nworkspace-1\nnonce-1"
        );
    }

    #[test]
    fn an_endpoint_is_an_https_origin_or_a_loopback_one_and_nothing_more() {
        for (endpoint, taken) in [
            ("https://daemon.example", true),
            ("https://daemon.example:8443", true),
            ("http://127.0.0.1:6723", true),
            ("http://localhost:6723", true),
            ("http://[::1]:6723", true),
            ("http://daemon.example", false),
            ("https://daemon.example/", false),
            ("https://daemon.example:443", false),
            ("https://user@daemon.example", false),
            ("https://daemon.example/path", false),
            ("https://DAEMON.example", false),
            ("ws://127.0.0.1", false),
            ("daemon.example", false),
        ] {
            assert_eq!(PAIRING_ENDPOINT_SCHEMA.accepts(&json!(endpoint)), taken, "{endpoint}");
        }
    }
}
