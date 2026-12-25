//! packages/core/test/jsonl.test.ts.

use orrery_base::OrreryError;
use orrery_core::util::jsonl::{
    append_jsonl, parse_jsonl, parse_jsonl_line, read_jsonl, read_jsonl_lines, split_jsonl_lines,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// `z.object({ n: z.number() })`.
fn row(raw: Value) -> Result<f64, OrreryError> {
    raw.get("n")
        .and_then(Value::as_f64)
        .ok_or_else(|| OrreryError::plain("not a row"))
}

#[test]
fn skips_blank_and_whitespace_only_lines_and_tolerates_crlf() {
    let text = "{\"n\":1}\r\n\n   \n{\"n\":2}\r\n";
    assert_eq!(parse_jsonl(text, row, None).unwrap(), [1.0, 2.0]);
    assert_eq!(split_jsonl_lines(text).collect::<Vec<_>>(), ["{\"n\":1}", "{\"n\":2}"]);
}

#[test]
fn runs_every_line_through_the_parser() {
    assert!(parse_jsonl("{\"n\":\"x\"}", row, None).is_err());
    assert_eq!(
        parse_jsonl("{\"a\":1}\n\"s\"\n", Ok, None).unwrap(),
        [json!({ "a": 1 }), json!("s")]
    );
}

#[test]
fn reads_a_missing_file_as_empty_and_round_trips_appends() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rows.jsonl").to_str().unwrap().to_owned();
    assert!(read_jsonl_lines(&file).unwrap().is_empty());
    assert!(read_jsonl(&file, row, None).unwrap().is_empty());
    append_jsonl(&file, &json!({ "n": 1 })).unwrap();
    assert_eq!(read_jsonl_lines(&file).unwrap(), ["{\"n\":1}"]);
    append_jsonl(&file, &json!({ "n": 2 })).unwrap();
    assert_eq!(read_jsonl(&file, row, None).unwrap(), [1.0, 2.0]);
}

#[test]
fn skips_lines_that_are_not_json_only_when_asked_and_never_hides_a_schema_failure() {
    let mut corrupt = Vec::new();
    let mut on_corrupt = |line: &str, _: &OrreryError| corrupt.push(line.to_owned());
    assert!(parse_jsonl("{\"n\":1}\n{\"n\":", row, None).is_err());
    let rows = parse_jsonl("{\"n\":1}\n{\"n\":\n{\"n\":2}\n", row, Some(&mut on_corrupt)).unwrap();
    assert_eq!(rows, [1.0, 2.0]);
    assert_eq!(parse_jsonl_line("nope", row, &mut Some(&mut on_corrupt)).unwrap(), None);
    assert!(parse_jsonl_line("{\"n\":\"x\"}", row, &mut Some(&mut on_corrupt)).is_err());

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rows.jsonl").to_str().unwrap().to_owned();
    std::fs::write(&file, "{\"n\":1}\n{\"n\"").unwrap();
    assert!(read_jsonl(&file, row, None).is_err());
    assert_eq!(read_jsonl(&file, row, Some(&mut on_corrupt)).unwrap(), [1.0]);
    assert_eq!(corrupt, ["{\"n\":", "nope", "{\"n\""]);
}

#[test]
fn still_surfaces_read_errors_other_than_a_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let error = read_jsonl(dir.path().to_str().unwrap(), row, None).unwrap_err();
    assert!(error.errno() == Some("EISDIR") || cfg!(windows), "{error}");
    if cfg!(unix) {
        assert_eq!(error.message(), "EISDIR: illegal operation on a directory, read");
    }
}
