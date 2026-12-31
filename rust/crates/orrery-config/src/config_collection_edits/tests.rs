use orrery_base::{Json, json};
use orrery_protocol::ConfigEditIntent;
use orrery_yaml::parse;
use pretty_assertions::assert_eq;

const SOURCE: &str = "# header unchanged
hosts:
  - id: a # end a
    type: local
    extension: 'untouched a'
  # before b
  - id: b # end b
    type: local
  # before c
  - id: c
    type: local

# unrelated
roles: { builder: a }
";

fn lower(text: &str, edits: Json) -> Result<String, String> {
    let edits: Vec<ConfigEditIntent> = orrery_js::json::from_value(edits).map_err(|error| error.to_string())?;
    super::lower_config_edits(text, &edits).map_err(|error| error.message().to_owned())
}

fn lowered(text: &str, edits: Json) -> String {
    lower(text, edits).unwrap()
}

fn host_ids(text: &str) -> Vec<String> {
    let config = parse(text).unwrap();
    let hosts = config["hosts"].as_array().unwrap();
    hosts
        .iter()
        .map(|host| host["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn keeps_separate_eof_list_items_during_moves_and_appends() {
    for comment in ["", " # retained comment"] {
        let source = format!("workflows:\n  - a\n  - b{comment}");
        let moved = lowered(
            &source,
            json!([{ "kind": "move", "path": ["workflows"], "from": 1, "to": 0 }]),
        );
        let appended = lowered(
            &source,
            json!([{ "kind": "insert", "path": ["workflows"], "index": 2, "value": "c" }]),
        );
        assert_eq!(parse(&moved).unwrap(), json!({ "workflows": ["b", "a"] }));
        assert_eq!(parse(&appended).unwrap(), json!({ "workflows": ["a", "b", "c"] }));
        assert!(!moved.ends_with('\n'));
        assert!(!appended.ends_with('\n'));
        assert!(moved.contains(comment));
        assert!(appended.contains(comment));
    }
}

#[test]
fn retains_an_explicit_empty_record_and_collection_and_sibling_comments() {
    for ending in ["", "\n"] {
        let source = format!(
            "roles: # collection header\n  # collection lead\n  builder: a\n# sibling\nstoreDir: custom{ending}"
        );
        let edited = lowered(&source, json!([{ "kind": "remove", "path": ["roles", "builder"] }]));
        assert_eq!(parse(&edited).unwrap(), json!({ "roles": {}, "storeDir": "custom" }));
        assert!(edited.starts_with("roles: # collection header\n  # collection lead\n"));
        assert_eq!(
            edited[edited.find("# sibling").unwrap()..],
            source[source.find("# sibling").unwrap()..]
        );
        assert_eq!(edited.ends_with('\n'), !ending.is_empty());
    }
}

#[test]
fn keeps_a_sole_eof_mapping_present() {
    for ending in ["", "\n"] {
        let edited = lowered(
            &format!("roles:\n  builder: a{ending}"),
            json!([{ "kind": "remove", "path": ["roles", "builder"] }]),
        );
        assert_eq!(parse(&edited).unwrap(), json!({ "roles": {} }));
        assert_eq!(edited.ends_with('\n'), !ending.is_empty());
    }
}

#[test]
fn moves_original_element_bytes_and_their_comments_without_replacing_the_parent_array() {
    let moved = lowered(
        SOURCE,
        json!([{ "kind": "move", "path": ["hosts"], "from": 1, "to": 0 }]),
    );
    let a = "  - id: a # end a\n    type: local\n    extension: 'untouched a'\n";
    let b = "  # before b\n  - id: b # end b\n    type: local\n";
    assert_eq!(moved, SOURCE.replacen(&format!("{a}{b}"), &format!("{b}{a}"), 1));
    assert_eq!(host_ids(&moved), ["b", "a", "c"]);
}

#[test]
fn inserts_at_a_pre_operation_index_and_preserves_subsequent_operation_identity() {
    let text = lowered(
        SOURCE,
        json!([
            { "kind": "insert", "path": ["hosts"], "index": 1, "value": { "id": "new", "type": "local" } },
            { "kind": "remove", "path": ["hosts", 2] },
        ]),
    );
    assert_eq!(host_ids(&text), ["a", "new", "c"]);
    assert!(text.contains("extension: 'untouched a'"));
    assert!(!text.contains("before b"));
    assert!(text.contains("# before c"));
    assert_eq!(
        text[text.find("\n# unrelated").unwrap()..],
        SOURCE[SOURCE.find("\n# unrelated").unwrap()..]
    );
}

#[test]
fn preserves_scalar_comments_and_literal_dotted_bracketed_and_numeric_mapping_keys() {
    let text = "roles:\n  \"a.b\": old # keep\n  \"a[0]\": other\n  \"0\": numeric\n";
    assert_eq!(
        lowered(
            text,
            json!([{ "kind": "set", "path": ["roles", "a.b"], "value": "new" }])
        ),
        text.replacen("old", "\"new\"", 1)
    );
    let edited = lowered(
        text,
        json!([{ "kind": "set", "path": ["roles", "0"], "value": "changed" }]),
    );
    assert_eq!(parse(&edited).unwrap()["roles"]["0"], "changed");
    assert!(edited.contains("\"a[0]\": other"));
}

#[test]
fn creates_an_empty_config_using_only_explicit_edits_without_schema_defaults() {
    let text = lowered(
        "",
        json!([
            { "kind": "insert", "path": ["hosts"], "index": 0, "value": { "id": "local", "type": "local" } },
            { "kind": "insert", "path": ["agents"], "index": 0, "value": { "id": "builder", "command": "example" } },
            { "kind": "set", "path": ["roles"], "value": { "builder": "builder" } },
        ]),
    );
    assert_eq!(
        parse(&text).unwrap(),
        json!({
            "hosts": [{ "id": "local", "type": "local" }],
            "agents": [{ "id": "builder", "command": "example" }],
            "roles": { "builder": "builder" },
        })
    );
    assert!(!text.contains("storeDir"));
}

#[test]
fn keeps_null_false_zero_and_empty_string_as_explicit_values() {
    for value in [json!(null), json!(false), json!(0), json!("")] {
        let text = lowered(
            "value: original # comment\n",
            json!([{ "kind": "set", "path": ["value"], "value": value }]),
        );
        assert_eq!(parse(&text).unwrap()["value"], value);
        assert!(text.contains("# comment"));
    }
}

#[test]
fn grows_empty_lists_and_flow_record_entries_without_a_one_row_dead_end() {
    let text = lowered(
        "hosts: [] # collection\nroles: {}\n",
        json!([
            { "kind": "insert", "path": ["hosts"], "index": 0, "value": { "id": "a", "type": "local" } },
            { "kind": "insert", "path": ["hosts"], "index": 1, "value": { "id": "b", "type": "local" } },
            { "kind": "set", "path": ["roles", "a.b"], "value": "a" },
            { "kind": "set", "path": ["roles", "0"], "value": "b" },
        ]),
    );
    assert_eq!(
        parse(&text).unwrap(),
        json!({
            "hosts": [{ "id": "a", "type": "local" }, { "id": "b", "type": "local" }],
            "roles": { "a.b": "a", "0": "b" },
        })
    );
    assert!(text.contains("# collection"));
}

#[test]
fn refuses_ambiguous_unsafe_and_unsupported_edits_without_a_lossy_fallback() {
    let refused = |text: &str, edit: Json| {
        assert_eq!(
            lower(text, json!([edit])).unwrap_err(),
            "This structured edit cannot preserve the document safely; retain the draft and use the raw editor."
        );
    };
    refused(
        SOURCE,
        json!({ "kind": "move", "path": ["hosts"], "from": 99, "to": 0 }),
    );
    refused(
        "roles: {x: a}\n",
        json!({ "kind": "set", "path": ["roles", "__proto__"], "value": "x" }),
    );
    refused(
        "x: &a {value: 1}\ny: *a\n",
        json!({ "kind": "set", "path": ["y", "value"], "value": 2 }),
    );
    refused(
        "hosts: [a, b]\n",
        json!({ "kind": "move", "path": ["hosts"], "from": 0, "to": 1 }),
    );
    refused("x: 1\nx: 2\n", json!({ "kind": "set", "path": ["x"], "value": 3 }));
}

#[test]
fn starts_a_list_in_an_empty_document_at_its_first_entry_only() {
    let first = json!([{ "kind": "set", "path": ["hosts", 0], "value": "a" }]);
    assert_eq!(lowered("", first), "hosts:\n  - a\n");
    for path in [
        json!(["hosts", 4_000_000_000_u32]),
        json!(["hosts", 1]),
        json!(["hosts", 0, "roles", 2]),
    ] {
        let refused = lower("", json!([{ "kind": "set", "path": path, "value": "a" }])).unwrap_err();
        assert!(refused.contains("cannot preserve"), "{path}: {refused}");
    }
}
