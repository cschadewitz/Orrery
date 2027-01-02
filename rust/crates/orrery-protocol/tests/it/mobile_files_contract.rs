//! The contract for a run's files on a phone (#2548, protocol 2.198) against the shared fixture
//! `files.json`. From packages/protocol/test/mobile-files-contract.test.ts. What its decoders accept and
//! refuse, `file-cases.json` included, is recorded for `tests/projections.rs`.

use orrery_core::util::hash::sha256_bytes;
use orrery_js::buffer::{from_base64, to_base64};
use orrery_js::json::{parse, stringify};
use orrery_protocol::generated::mobile::{MOBILE_METHODS, MOBILE_PACKET_BYTES};
use orrery_protocol::mobile::MobileErrorCode;
use orrery_protocol::mobile_files::*;
use orrery_protocol::{FILE_OMITTED_REASONS, PROTOCOL_VERSION};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn files() -> Value {
    let files = include_str!("../../../../../packages/protocol/fixtures/mobile-v1/files.json");
    parse(files).unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_else(|| panic!("no text: {value}"))
}

/// `value` with `member` set to `to`.
fn with(value: &Value, member: &str, to: Value) -> Value {
    let mut value = value.clone();
    value[member] = to;
    value
}

#[test]
fn the_pieces_of_one_file_join_to_the_bytes_its_hash_names() {
    let files = files();
    let bytes = |id: &str| from_base64(text(&files[id]["data"]));
    let first = bytes("piece");
    assert_eq!(files["piece-last"]["offset"], json!(first.len()));
    let joined = [first, bytes("piece-last")].concat();
    assert_eq!(files["stat"]["file"]["size"], json!(joined.len()));
    assert_eq!(files["stat"]["contentHash"], json!(sha256_bytes(&joined)));
    assert_eq!(files["piece-request"]["contentHash"], files["stat"]["contentHash"]);
    assert_ne!(files["stat-changed"]["contentHash"], files["stat"]["contentHash"]);
}

#[test]
fn a_refused_device_is_told_names_only_and_is_refused_a_piece_with_a_fixed_error() {
    let files = files();
    let capabilities = files["session-refused-device"]["data"]["capabilities"]
        .as_array()
        .unwrap();
    assert!(capabilities.contains(&json!(MOBILE_FILES_CAPABILITY)));
    assert!(!capabilities.contains(&json!(MOBILE_FILE_BODIES_CAPABILITY)));
    assert_eq!(files["stat-withheld"]["file"], files["stat"]["file"]);
    assert_eq!(files["stat-withheld"].get("contentHash"), None);
    for (id, code) in [
        ("piece-refused-device", MobileErrorCode::AuthForbidden),
        ("piece-changed", MobileErrorCode::ArtifactMissing),
    ] {
        let error = &files[id];
        assert_eq!(error["code"], json!(code.as_str()));
        assert_eq!(error["message"], json!(code.message()));
        let retryable = error.pointer("/details/retryable").unwrap_or(&Value::Bool(false));
        assert_eq!(*retryable, json!(code.retryable()));
    }
}

#[test]
fn there_are_two_kinds_of_ref_and_no_other() {
    let files = files();
    let asks = |params: &Value| MOBILE_FILE_STAT_PARAMS_SCHEMA.safe_parse(params).is_ok();
    assert!(asks(&files["stat-request"]));
    assert!(asks(&json!({ "ref": files["stat-omitted"]["ref"] })));
    let piece = MOBILE_FILE_PIECE_PARAMS_SCHEMA.safe_parse(&files["piece-request"]);
    assert_eq!(piece.as_ref(), Ok(&files["piece-request"]));
    for wrong in [
        json!({ "kind": "workspace", "runId": "synthetic-run-waiting", "path": "notes.txt" }),
        json!({ "kind": "artifact", "artifactId": "synthetic-artifact-review", "path": "notes.txt" }),
        json!({ "kind": "media", "runId": "synthetic-run-waiting", "mediaId": "x".repeat(513) }),
        json!({ "path": "notes.txt" }),
    ] {
        assert!(!asks(&json!({ "ref": wrong })), "{wrong}");
    }
}

#[test]
fn a_piece_is_at_most_256_kib_and_fits_its_own_reply_and_not_a_packet() {
    let files = files();
    let asks = |length: i64| {
        let request = with(&files["piece-request"], "length", json!(length));
        MOBILE_FILE_PIECE_PARAMS_SCHEMA.safe_parse(&request).is_ok()
    };
    let most = MOBILE_FILE_PIECE_BYTES;
    assert_eq!([asks(0), asks(most), asks(most + 1)], [false, true, false]);
    // The longest ids a context may carry, four bytes to a character.
    let id = json!("\u{1f5bc}".repeat(256));
    let mut context = files["piece"]["context"].clone();
    for name in ["principalId", "enrollmentId", "policyRevision"] {
        context[name] = id.clone();
    }
    let piece = with(&files["piece"], "context", context);
    let whole = with(&piece, "data", json!(to_base64(&vec![0xff; most as usize])));
    assert!(MOBILE_FILE_PIECE_RESULT_SCHEMA.safe_parse(&whole).is_ok());
    let bytes = stringify(&whole).len() as i64;
    assert!(
        MOBILE_PACKET_BYTES < bytes && bytes <= MOBILE_FILE_PIECE_REPLY_BYTES,
        "{bytes}"
    );
    let longer = json!(to_base64(&vec![0; most as usize + 3]));
    let longer = with(&files["piece"], "data", longer);
    assert!(MOBILE_FILE_PIECE_RESULT_SCHEMA.safe_parse(&longer).is_err());
}

#[test]
fn a_file_of_25_mib_goes_through_in_one_full_allowance() {
    assert_eq!(25 * 1024 * 1024 / MOBILE_FILE_PIECE_BYTES, 100);
    const { assert!(MOBILE_FILE_PIECES_PER_MINUTE >= 100) };
}

#[test]
fn methods_and_states_are_apart_from_the_read_contracts() {
    assert_eq!(MOBILE_FILE_METHODS, ["mobile.fileStat", "mobile.filePiece"]);
    for method in MOBILE_FILE_METHODS {
        assert!(!MOBILE_METHODS.contains(method), "{method}");
    }
    // Every reason `files.stat` has for sending nobody a file is a state a phone can be told.
    for reason in FILE_OMITTED_REASONS {
        assert!(MOBILE_FILE_STATES.contains(reason), "{reason}");
    }
    let plain = |media_type: &&&str| {
        media_type.starts_with("text/")
            || ["svg", "octet-stream", "html"]
                .iter()
                .any(|word| media_type.contains(word))
    };
    assert_eq!(MOBILE_FILE_TYPES.iter().find(plain), None);
    const { assert!(PROTOCOL_VERSION.major == 2 && PROTOCOL_VERSION.minor >= 198) };
}
