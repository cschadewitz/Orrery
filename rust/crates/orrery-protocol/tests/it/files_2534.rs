//! The wire shapes of a file's bytes (#2534, protocol 2.193; #2539, 2.195): what a ref names, what `files.stat`
//! answers and what one `files.read` may ask for. What the daemon does with them is tested in
//! crates/orrery-server/tests/it/files.rs. From packages/protocol/test/files-2534.test.ts.

use orrery_protocol::operator_reads::legacy_operations;
use orrery_protocol::{
    FILE_METHODS, FILE_OMITTED_REASONS, FILE_PIECE_MAX_BYTES, FILE_REF_SCHEMA, FILES_READ_PARAMS_SCHEMA,
    FILES_READ_RESULT_SCHEMA, FILES_STAT_PARAMS_SCHEMA, FILES_STAT_RESULT_SCHEMA, PROTOCOL_VERSION, READ_METHODS,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn content_hash() -> String {
    "ab".repeat(32)
}

fn artifact() -> Value {
    json!({ "kind": "artifact", "artifactId": "art-1" })
}

fn file() -> Value {
    json!({ "ref": artifact(), "name": "shot.png", "mediaType": "image/png", "size": 10, "contentHash": content_hash() })
}

/// `value` with one field changed, or taken away when it is `Null`.
fn with(mut value: Value, field: &str, changed: Value) -> Value {
    let fields = value.as_object_mut().unwrap();
    if changed.is_null() {
        fields.remove(field);
    } else {
        fields.insert(field.to_owned(), changed);
    }
    value
}

#[test]
fn are_two_found_by_name_in_no_list_a_daemon_without_the_flag_answers_nor_one_for_earlier_clients() {
    assert_eq!(FILE_METHODS, ["files.stat", "files.read"]);
    for method in FILE_METHODS {
        assert!(!READ_METHODS.contains(method));
    }
    assert_eq!(
        legacy_operations(&["runs.list", "files.stat", "files.read"]),
        ["runs.list"]
    );
    assert_eq!(PROTOCOL_VERSION.major, 2);
    const { assert!(PROTOCOL_VERSION.minor >= 193) };
}

#[test]
fn a_file_ref_names_an_artifact_by_id_and_nothing_else() {
    assert_eq!(FILE_REF_SCHEMA.parse(&artifact()).unwrap(), artifact());
    for refused in [
        json!("art-1"),
        json!({ "artifactId": "art-1" }),
        json!({ "kind": "artifact" }),
        json!({ "kind": "artifact", "artifactId": "" }),
        with(artifact(), "path", json!("/etc/passwd")),
        json!({ "kind": "path", "path": "/etc/passwd" }),
    ] {
        assert!(FILE_REF_SCHEMA.parse(&refused).is_err(), "{refused}");
        let params = json!({ "ref": refused });
        assert!(FILES_STAT_PARAMS_SCHEMA.parse(&params).is_err(), "{refused}");
    }
}

#[test]
fn files_stat_answers_a_file_or_why_it_is_not_sent_never_both_and_never_neither() {
    let accepts = |value: Value| FILES_STAT_RESULT_SCHEMA.parse(&value).is_ok();
    assert!(accepts(json!({ "file": file() })));
    assert!(accepts(json!({ "file": with(file(), "redacted", json!(true)) })));
    assert!(!accepts(json!({ "file": with(file(), "redacted", json!(false)) })));
    for reason in FILE_OMITTED_REASONS {
        assert!(accepts(json!({ "omitted": { "reason": reason, "detail": "why" } })));
    }
    assert!(!accepts(json!({})));
    assert!(!accepts(
        json!({ "file": file(), "omitted": { "reason": "gone", "detail": "why" } })
    ));
}

#[test]
fn files_read_asks_for_1_byte_to_1_mib_of_one_version_from_an_offset() {
    let params =
        json!({ "ref": artifact(), "contentHash": content_hash(), "offset": 0, "length": FILE_PIECE_MAX_BYTES });
    let accepts = |value: &Value| FILES_READ_PARAMS_SCHEMA.parse(value).is_ok();
    assert!(accepts(&params));
    for (field, wrong) in [
        ("length", json!(FILE_PIECE_MAX_BYTES + 1)),
        ("length", json!(0)),
        ("length", json!(1.5)),
        ("offset", json!(-1)),
        ("contentHash", Value::Null),
        ("contentHash", json!(content_hash().to_uppercase())),
        ("contentHash", json!(format!("sha256:{}", content_hash()))),
        ("path", json!("shot.png")),
    ] {
        assert!(
            !accepts(&with(params.clone(), field, wrong.clone())),
            "{field}: {wrong}"
        );
    }
}

#[test]
fn files_read_answers_base64_with_the_whole_files_size_also_for_an_empty_piece() {
    let accepts = |offset: i64, data: &str| {
        let result = json!({ "contentHash": content_hash(), "offset": offset, "size": 10, "data": data });
        FILES_READ_RESULT_SCHEMA.parse(&result).is_ok()
    };
    assert!(accepts(10, ""));
    assert!(accepts(0, "AAAAAAAAAAAAAA=="));
    assert!(!accepts(10, "not base64!"));
}

/// Zod decodes the text, whose own pattern is only of its letters.
#[test]
fn a_piece_is_whole_base64_and_not_only_its_letters() {
    let of = |data: &str| json!({ "contentHash": content_hash(), "offset": 0, "size": 9, "data": data });
    for data in ["", "YQ==", "YR==", "YWI=", "YWJj"] {
        assert!(FILES_READ_RESULT_SCHEMA.parse(&of(data)).is_ok(), "{data:?}");
    }
    for data in [
        "a", "YQ", "YQ=", "Y===", "====", "=", "YQ==YQ==", "YW Jj", "YWJj\n", "YW-_", "YWJjé",
    ] {
        let error = FILES_READ_RESULT_SCHEMA.parse(&of(data)).unwrap_err();
        assert!(
            error.message().contains("Invalid base64-encoded string"),
            "{data:?}: {}",
            error.message()
        );
    }
}

fn workspace() -> Value {
    json!({ "kind": "workspace", "runId": "run_1", "path": "src/main.ts" })
}

#[test]
fn a_ref_to_a_file_in_a_runs_workspace_names_the_run_a_step_when_it_has_a_folder_of_its_own_and_a_path() {
    const { assert!(PROTOCOL_VERSION.minor >= 195) };
    let step = with(workspace(), "stepRunId", json!("step_1"));
    for whole in [workspace(), step] {
        assert_eq!(FILE_REF_SCHEMA.parse(&whole).unwrap(), whole);
    }
    // What a path means is the daemon's to say, so these are refused there and not as a wrong shape.
    let long = "a".repeat(4096);
    for path in [
        "/work/src/main.ts",
        "../other",
        "C:\\work\\a.txt",
        "a b/é\u{1f600}.txt",
        &long,
    ] {
        let named = with(workspace(), "path", json!(path));
        assert!(FILE_REF_SCHEMA.parse(&named).is_ok(), "{path}");
    }
}

#[test]
fn a_ref_to_a_workspace_is_refused_with_a_control_character_half_a_character_no_path_or_anything_else_beside_it() {
    let long = "a".repeat(4097);
    for path in ["", &long, "a\0", "a\nb", "a\tb", "\u{1b}[0m", "a\u{7f}", "a\u{85}"] {
        let named = with(workspace(), "path", json!(path));
        assert!(FILE_REF_SCHEMA.parse(&named).is_err(), "{path:?}");
    }
    for path in [r#""\ud800""#, r#""a\udc00b""#, "1"] {
        let named = with(workspace(), "path", orrery_js::json::parse(path).unwrap());
        assert!(FILE_REF_SCHEMA.parse(&named).is_err(), "{path}");
    }
    for (field, wrong) in [
        ("runId", json!("")),
        ("runId", Value::Null),
        ("stepRunId", json!("")),
        ("hostId", json!("local")),
        ("cwd", json!("/")),
    ] {
        let named = with(workspace(), field, wrong.clone());
        assert!(FILE_REF_SCHEMA.parse(&named).is_err(), "{field}: {wrong}");
    }
}
