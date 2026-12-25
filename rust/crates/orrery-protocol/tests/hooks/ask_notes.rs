//! `hooks-ask-notes-2251.test.ts`: 2.163 (#2251), a permission ask's `context.hookNotes`, the notes
//! `permission.request` hooks answered `continue` with. Ids and the hook's own bounded text, nothing
//! else.

use orrery_base::{Json, json};
use orrery_protocol::version::is_compatible;
use orrery_protocol::{HOOK_ASK_NOTE_SCHEMA, HOOK_ASK_NOTES_SCHEMA, PROTOCOL_VERSION, ProtocolVersion};

use super::{accepts, with};

fn entry() -> Json {
    json!({ "hookRef": "daemon/explain", "hookId": "explain", "note": "Prod needs a ticket" })
}

#[test]
fn are_in_this_protocol() {
    assert!(is_compatible(
        &ProtocolVersion { major: 2, minor: 163 },
        &PROTOCOL_VERSION
    ));
}

#[test]
fn take_one_to_eight_notes_of_at_most_500_characters_by_hook_reference_and_id() {
    let takes = |notes: Vec<Json>| accepts(&HOOK_ASK_NOTES_SCHEMA, &json!({ "notes": notes }));
    let noting = |note: &str| vec![with(&entry(), json!({ "note": note }))];
    assert!(takes(vec![entry()]));
    assert!(takes(vec![entry(); 8]));
    assert!(takes(noting(&"n".repeat(500))));
    assert!(!takes(noting(&"n".repeat(501))));
    assert!(!takes(noting("")));
    assert!(!takes(Vec::new()));
    assert!(!takes(vec![entry(); 9]));
    assert!(!takes(vec![with(&entry(), json!({ "reason": "x" }))]));
}

#[test]
fn leave_the_hooks_that_asked_as_2_131_has_them() {
    let hooks = json!({ "hooks": [{ "hookRef": "daemon/a", "hookId": "a", "decision": "ask" }] });
    assert!(accepts(&HOOK_ASK_NOTE_SCHEMA, &hooks));
    let noted = json!({ "hooks": [], "notes": [entry()] });
    assert!(!accepts(&HOOK_ASK_NOTE_SCHEMA, &noted));
}
