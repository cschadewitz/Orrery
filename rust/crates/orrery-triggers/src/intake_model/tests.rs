//! What the daemon's suite (orrery-server, tests/it/intake_methods.rs) does not reach: the bound on a
//! payload, counted as JavaScript counts a string.

use pretty_assertions::assert_eq;

use super::*;

fn payload(body: String) -> Option<IntakePayload> {
    Some(IntakePayload {
        content_digest: String::new(),
        body,
        path: None,
        line: None,
    })
}

#[test]
fn a_payload_over_its_bound_is_a_store_fault_and_never_cut() {
    let max = usize::try_from(INTAKE_PAYLOAD_MAX).unwrap();
    // One UTF-16 unit each, two bytes in UTF-8.
    let longest = "é".repeat(max);
    let shown = payload_view(payload(longest.clone())).unwrap();
    let IntakePayloadView::Present(present) = shown else {
        panic!("{shown:?}")
    };
    assert_eq!(present.body, longest);
    // An emoji is two units.
    for body in [longest + "x", "😀".repeat(max / 2) + "x"] {
        let refused = payload_view(payload(body)).unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::StoreFormat);
        assert_eq!(refused.details().unwrap()["reason"], json!("payload-too-large"));
    }
    assert_eq!(payload_view(None).unwrap(), gone());
}
