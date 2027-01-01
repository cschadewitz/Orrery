//! The wire shape of `files.list` (#2544, protocol 2.196). From packages/protocol/test/file-list-2544.test.ts.

use orrery_protocol::{FILE_METHODS, FILES_LIST_METHOD, FILES_LIST_PARAMS_SCHEMA, FILES_LIST_RESULT_SCHEMA};
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn takes_a_run_and_optionally_a_step_a_cursor_and_at_most_200_entries() {
    let run = json!({ "runId": "r" });
    assert_eq!(FILES_LIST_PARAMS_SCHEMA.parse(&run).unwrap(), run);
    let all = json!({ "runId": "r", "stepRunId": "s", "cursor": "c", "limit": 200 });
    assert_eq!(FILES_LIST_PARAMS_SCHEMA.parse(&all).unwrap(), all);
    for wrong in [
        json!({}),
        json!({ "runId": "" }),
        json!({ "runId": "r", "limit": 0 }),
        json!({ "runId": "r", "limit": 201 }),
        json!({ "runId": "r", "cursor": "" }),
        // A client that asks for more than this build knows is told, and is not answered something else.
        json!({ "runId": "r", "folder": "/etc" }),
    ] {
        assert!(FILES_LIST_PARAMS_SCHEMA.parse(&wrong).is_err(), "{wrong}");
    }
}

#[test]
fn answers_entries_with_refs_files_stat_takes_and_reads_what_a_later_minor_adds() {
    let entry = json!({
        "ref": { "kind": "workspace", "runId": "r", "path": "a/b.txt" },
        "name": "b.txt",
        "dir": "a",
        "mediaType": "text/plain",
        "size": 1,
        "source": "written",
        "stepRunId": "s",
        "at": "2026-01-01T00:00:00.000Z",
    });
    let answer = json!({ "entries": [entry], "nextCursor": "c", "incomplete": "Some are missing.", "withheld": true });
    let mut later = answer.clone();
    later["later"] = json!(1);
    assert_eq!(FILES_LIST_RESULT_SCHEMA.parse(&later).unwrap(), answer);
    let mut guessed = answer;
    guessed["entries"][0]["source"] = json!("guessed");
    assert!(FILES_LIST_RESULT_SCHEMA.parse(&guessed).is_err());
}

#[test]
fn is_not_one_of_the_two_reads_which_a_client_asks_for_by_themselves() {
    assert!(!FILE_METHODS.contains(&FILES_LIST_METHOD));
}
