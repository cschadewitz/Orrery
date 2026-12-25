//! The configuration schema as the settings form gets it.

use std::collections::BTreeMap;

use orrery_base::{Json, json};
use orrery_config::config_form_defaults::{AUDITED_CONFIG_DEFAULTS, audited_config_default};
use orrery_config::config_form_schema::{describe_config_form_schema, describe_form_node};
use orrery_config::config_form_visibility::config_field_visibility;
use orrery_config::config_schema::describe_config_schema;
use orrery_js::json::{stringify, to_value};
use orrery_js::regexp::RegExp;
use orrery_model::ORRERY_CONFIG_SCHEMA;
use orrery_protocol::ConfigFieldShapeScalarVisibility as Visibility;
use orrery_schema::{Keys, Kind, Node, Object, Rest, Rule, Schema};
use orrery_vectors::{Answer, load};
use pretty_assertions::assert_eq;

#[test]
fn the_flat_description_is_typescripts() {
    load("config/schema.flat").check(|_| Answer::json(&describe_config_schema()));
}

#[test]
fn the_form_schema_is_typescripts() {
    load("config/schema.form").check(|_| Answer::json(&describe_config_form_schema()));
}

fn schema(kind: Kind) -> Schema {
    Schema::build(Node::new(kind))
}

fn string() -> Schema {
    schema(Kind::String)
}

fn optional(of: Schema) -> Schema {
    schema(Kind::Optional(of))
}

fn nullable(of: Schema) -> Schema {
    schema(Kind::Nullable(of))
}

fn default(of: Schema, value: Json) -> Schema {
    schema(Kind::Default { of, value })
}

fn object(shape: Vec<(&str, Schema)>) -> Schema {
    let shape = shape.into_iter().map(|(key, of)| (key.to_owned(), of)).collect();
    schema(Kind::Object(Object::new(shape, Rest::Dropped)))
}

fn record(key: Schema, value: Schema) -> Schema {
    let keys = Keys::Any;
    schema(Kind::Record { key, value, keys })
}

fn pattern(source: &str, flags: &str) -> Rule {
    Rule::Pattern {
        format: "regex".to_owned(),
        regexp: RegExp::new(source, flags).unwrap(),
    }
}

fn checked(rules: impl IntoIterator<Item = Rule>) -> Schema {
    Schema::build(Node::new(Kind::String).with_checks(rules))
}

fn described(schema: &Schema, path: &str) -> Json {
    to_value(&describe_form_node(schema, path))
}

#[test]
fn distinguishes_required_nullable_optional_nonnullable_and_defaulted_values() {
    let shape = described(&nullable(string()), "");
    assert_eq!(shape["acceptsAbsent"], false);
    assert_eq!(shape["acceptsNull"], true);
    assert_eq!(shape["default"], json!({ "state": "none" }));
    let shape = described(&optional(string()), "");
    assert_eq!(shape["acceptsAbsent"], true);
    assert_eq!(shape["acceptsNull"], false);
    for defaulted in [
        default(schema(Kind::Boolean), json!(false)),
        default(schema(Kind::Number), json!(0)),
        default(string(), json!("")),
        default(nullable(string()), json!(null)),
    ] {
        let shape = described(&defaulted, "");
        assert_eq!(shape["acceptsAbsent"], true);
        assert_eq!(shape["default"], json!({ "state": "withheld" }));
    }
    let shape = described(&default(nullable(string()), json!(null)), "");
    assert_eq!(shape["acceptsNull"], true);
}

#[test]
fn puts_wrapper_semantics_on_collection_object_and_union_roots_without_flattening() {
    let tagged = schema(Kind::Tagged {
        tag: "kind".to_owned(),
        of: vec![object(vec![
            ("kind", schema(Kind::Literal(vec![json!("a")]))),
            ("required", string()),
        ])],
        options: vec![(json!("a"), 0)],
    });
    let shapes = [
        optional(schema(Kind::Array(string()))),
        nullable(record(string(), schema(Kind::Number))),
        optional(object(vec![("a", string())])),
        nullable(tagged),
    ]
    .map(|schema| described(&schema, ""));
    let kinds: Vec<_> = shapes.iter().map(|shape| shape["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["array", "record", "object", "union"]);
    assert_eq!(shapes[0]["acceptsAbsent"], true);
    assert_eq!(shapes[1]["acceptsNull"], true);
}

#[test]
fn does_not_echo_sensitive_metadata() {
    let secret = || Node::new(Kind::Enum(vec![json!("secret")])).describe("secret");
    let shape = described(&default(Schema::build(secret()), json!("secret")), "agents[].args[]");
    assert_eq!(shape["default"], json!({ "state": "withheld" }));
    assert_eq!(shape["visibility"], "withheld");
    assert!(!stringify(&shape).contains("secret"), "{shape}");
    // The hook and gate are policy enums, shown so Config can say what absence means (#1109).
    for path in ["agents[].command", "agents[].nativeToolHook", "agents[].codexExecGate"] {
        assert_eq!(described(&string(), path)["visibility"], "non-secret", "{path}");
    }
    let private = Schema::build(Node::new(Kind::String).describe("private"));
    let shape = described(&private, "futureField");
    assert_eq!(shape["visibility"], "metadata-unavailable");
    assert_eq!(shape["field"]["type"], "string");
    assert_eq!(shape["field"].get("help"), None);
    let shape = described(&Schema::build(secret()), "hosts[].sshArgs[]");
    assert_eq!(shape["field"].get("enum"), None);
}

/// What can turn a value into another is refused too: such a schema's own answer is not known here.
/// (`z.catch`, `z.coerce` and `prefault` have no Rust form: the schema export refuses them.)
#[test]
fn reports_unions_transforms_and_records_with_other_key_rules_as_unsupported() {
    let both = schema(Kind::Union(vec![string(), schema(Kind::Number)]));
    for opaque in [
        both,
        schema(Kind::Pipe(string(), string())),
        schema(Kind::Unknown),
        record(schema(Kind::Enum(vec![json!("x")])), string()),
        record(checked([Rule::MinLength(2.0)]), string()),
        record(checked([pattern("^a", ""), pattern("b$", "")]), string()),
        record(checked([pattern("^allowed$", "i")]), string()),
        // A regex the daemon has no name for is never sent for a client to evaluate.
        record(checked([pattern("^allowed$", "")]), string()),
        record(checked([pattern("^a+b$", "")]), string()),
    ] {
        let shape = described(&opaque, "");
        assert_eq!(shape["kind"], "unsupported");
        for key in ["visibility", "acceptsAbsent", "acceptsNull"] {
            assert_eq!(shape[key], "metadata-unavailable", "{key}");
        }
    }
}

#[test]
fn describes_a_record_whose_keys_follow_a_named_rule() {
    let ids = checked([pattern("^[A-Za-z0-9][A-Za-z0-9._-]*$", "")]);
    let shape = described(&record(ids, string()), "");
    assert_eq!(shape["kind"], "record");
    assert_eq!(shape["keyFormat"], "catalog-id");
    assert_eq!(shape.get("keyPattern"), None);
    // Only the audited environment value schema carries the hint.
    let like_env = schema(Kind::Union(vec![string(), object(vec![("secret", string())])]));
    assert_eq!(described(&record(string(), like_env), "").get("valueKind"), None);
}

/// Every default core declares at `path`.
fn core_defaults(schema: &Schema, segments: &[&str]) -> Vec<Json> {
    let mut found = Vec::new();
    let mut current = schema;
    loop {
        current = match &current.node().kind {
            Kind::Default { of, value } => {
                found.push(value.clone());
                of
            }
            Kind::Optional(of) | Kind::Nullable(of) => of,
            _ => break,
        };
    }
    let Some((head, rest)) = segments.split_first() else {
        found.truncate(1);
        return found;
    };
    match &current.node().kind {
        Kind::Union(of) | Kind::Tagged { of, .. } => {
            of.iter().flat_map(|option| core_defaults(option, segments)).collect()
        }
        Kind::Array(item) if *head == "[]" => core_defaults(item, rest),
        Kind::Object(object) => object
            .field(head)
            .map(|field| core_defaults(field, rest))
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// The described default of every field, by the walker's path spelling.
fn described_defaults(shape: &Json, path: &str, out: &mut BTreeMap<String, Json>) {
    let seen = out.get(path);
    if seen.is_none_or(|seen| seen["state"] == "none") {
        out.insert(path.to_owned(), shape["default"].clone());
    }
    let fields = |key: &str| shape[key].as_object().cloned().unwrap_or_default();
    match shape["kind"].as_str().unwrap() {
        "object" => {
            for (key, field) in fields("fields") {
                let path = if path.is_empty() { key } else { format!("{path}.{key}") };
                described_defaults(&field, &path, out);
            }
        }
        "array" => described_defaults(&shape["item"], &format!("{path}[]"), out),
        "record" => described_defaults(&shape["value"], &format!("{path}.<key>"), out),
        "union" => {
            for (_, branch) in fields("branches") {
                described_defaults(&branch, path, out);
            }
        }
        _ => {}
    }
}

#[test]
fn shows_the_audited_defaults_and_each_is_still_cores_own() {
    let mut shown = BTreeMap::new();
    let root = to_value(&describe_config_form_schema().root);
    described_defaults(&root, "", &mut shown);
    for path in AUDITED_CONFIG_DEFAULTS {
        let value = audited_config_default(path).unwrap();
        let spelled = path.replace("[]", ".[]");
        let declared = core_defaults(&ORRERY_CONFIG_SCHEMA, &spelled.split('.').collect::<Vec<_>>());
        assert!(!declared.is_empty(), "{path}");
        for each in declared {
            assert_eq!(stringify(&each), stringify(&value), "{path}");
        }
        assert_eq!(config_field_visibility(path), Visibility::NonSecret, "{path}");
        assert_eq!(shown[*path], json!({ "state": "available", "value": value }), "{path}");
    }
    // Every other default is withheld, including every field that may carry a credential.
    for (path, state) in &shown {
        if !AUDITED_CONFIG_DEFAULTS.contains(&&**path) {
            assert_ne!(state["state"], "available", "{path}");
        }
    }
    for path in ["agents[].args", "hosts[].remoteShell"] {
        assert_eq!(shown[path], json!({ "state": "withheld" }), "{path}");
    }
    // The table is what is shown, and never the schema's own default.
    let other = default(string(), json!("from the schema"));
    assert_eq!(
        described(&other, "storeDir")["default"],
        json!({ "state": "available", "value": ".orrery" })
    );
}
