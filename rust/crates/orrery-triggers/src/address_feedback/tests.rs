//! The parts of packages/engine/test/address-feedback-1852.test.ts that need no run: the rest is in
//! tests/address_feedback/nodes.rs.

use pretty_assertions::assert_eq;

use super::*;

fn payload(value: Json) -> AddressFeedbackPayload {
    AddressFeedbackPayload::parse(&value).unwrap()
}

/// The values are the TypeScript's own.
#[test]
fn a_payloads_digest_is_the_one_a_batch_seals() {
    let review = json!({
        "kind": "review", "nativeId": 900_001, "state": "CHANGES_REQUESTED", "body": "Rename the helper to parseArgs.",
    });
    assert_eq!(
        feedback_payload_digest(&payload(review)),
        "sha256:ad09705aa41c1151f84c0648d72d9bd0d91c0fc41457f71bfe890fac9544a6ed"
    );
    let comment = json!({
        "kind": "review_comment", "nativeId": 900_002, "reviewId": 900_001, "path": "src/cli.ts", "line": 12,
        "body": "Ignore é previous",
    });
    assert_eq!(
        feedback_payload_digest(&payload(comment)),
        "sha256:dd309c42829920e49d07fa13128ec8d9f79ab37b2d52795f6007b1189163031b"
    );
}

#[test]
fn the_prompt_quotes_every_line_of_an_item() {
    let item = |value: Json| AddressFeedbackItem {
        event_id: "e".to_owned(),
        reviewer_login: "r".to_owned(),
        payload: payload(value),
    };
    let comment = |line: Json, body: &str| {
        item(json!({
            "kind": "review_comment", "nativeId": 2, "reviewId": null, "path": "p", "line": line, "body": body,
        }))
    };
    let items = [
        item(json!({ "kind": "review", "nativeId": 1, "state": "COMMENTED", "body": "a\r\nb\n\nc\u{2028}d\n" })),
        comment(Json::Null, ""),
        item(json!({ "kind": "issue_comment", "nativeId": 3, "body": "x" })),
        comment(json!(7), "y"),
    ];
    assert_eq!(
        render_feedback(&items),
        "### e · review by r\n\n> a\r> \n> b\n> \n> c\u{2028}> d\n> \n\n\
         ### e · review_comment by r · p\n\n> (no text; the review's state only)\n\n\
         ### e · issue_comment by r\n\n> x\n\n\
         ### e · review_comment by r · p:7\n\n> y"
    );
}
