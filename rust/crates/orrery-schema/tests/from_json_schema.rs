//! Repeats what `z.fromJSONSchema` made of the schemas in `rust/vectors/written-schemas.jsonl`.
//!
//! `node rust/schema-export/json-schema-vectors.mjs rust/vectors/written-schemas.jsonl --digest --count 700 --seed 7`
//! wrote them. For more, write a file without `--digest` somewhere else, and name it in `ORRERY_WRITTEN_SCHEMA_VECTORS`.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use orrery_js::json::{self, Value};
use orrery_schema::from_json_schema;
use serde_json::json;
use sha2::{Digest, Sha256};

fn digest(text: &str) -> String {
    let hash = Sha256::digest(text.as_bytes());
    hash.iter().take(8).map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn a_written_schema_answers_as_in_zod() {
    let file = std::env::var_os("ORRERY_WRITTEN_SCHEMA_VECTORS").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vectors/written-schemas.jsonl"),
        PathBuf::from,
    );
    let mut wrong = Vec::new();
    let mut total = 0;
    for line in std::fs::read_to_string(file).unwrap().lines() {
        let line = json::parse(line).unwrap();
        let schema = &line[0];
        let made = from_json_schema(schema);
        total += 1;
        let mut differs = |input: &Value, zod: &str, rust: &str| {
            if zod != rust && zod != digest(rust) {
                wrong.push(format!(
                    "schema {schema}\n  input {input}\n  Zod   {zod}\n  Rust  {rust}"
                ));
            }
        };
        let made = match (made, line[1].as_str()) {
            // Zod finds this only once it reads a value that goes there.
            (Err(error), None) if error.message() == "Maximum call stack size exceeded" => continue,
            (Err(error), zod) => {
                differs(&Value::Null, zod.unwrap_or("accepted"), error.message());
                continue;
            }
            (Ok(_), Some(zod)) => {
                differs(&Value::Null, zod, "accepted");
                continue;
            }
            (Ok(made), None) => made,
        };
        for value in line[2].as_array().unwrap() {
            total += 1;
            let rust = match made.safe_parse(&value[0]) {
                Ok(value) => json::stringify(&value),
                Err(error) => error.to_string(),
            };
            differs(&value[0], value[2].as_str().unwrap(), &rust);
        }
    }
    assert!(total > 1_000, "only {total} schemas and values");
    wrong.sort_by_key(String::len);
    let shown = wrong.iter().take(8).cloned().collect::<Vec<_>>().join("\n");
    assert!(wrong.is_empty(), "{} of {total} differ\n{shown}", wrong.len());
}

/// What Zod 4.6.7 said of limits that no length can have, and of a property that no object can: each line is a
/// written schema, a value, and the value read or the issues.
const ODD: &str = r##"
[{"type":"string","maxLength":-1},"",[{"origin":"string","code":"too_big","maximum":-1,"inclusive":true,"path":[],"message":"Too big: expected string to have <=-1 characters"}]]
[{"type":"string","maxLength":2.5},"abc",[{"origin":"string","code":"too_big","maximum":2.5,"inclusive":true,"path":[],"message":"Too big: expected string to have <=2.5 characters"}]]
[{"type":"string","maxLength":2.5},"ab","ab"]
[{"type":"string","minLength":2.5},"ab",[{"origin":"string","code":"too_small","minimum":2.5,"inclusive":true,"path":[],"message":"Too small: expected string to have >=2.5 characters"}]]
[{"type":"string","minLength":-3},"",""]
[{"type":"array","items":{"type":"string"},"maxItems":-1},[],[{"origin":"array","code":"too_big","maximum":-1,"inclusive":true,"path":[],"message":"Too big: expected array to have <=-1 items"}]]
[{"type":"array","items":{"type":"string"},"maxItems":1.5},[1,2],[{"origin":"array","code":"too_big","maximum":1.5,"inclusive":true,"path":[],"message":"Too big: expected array to have <=1.5 items"}]]
[{"type":"array","items":{"type":"string"},"minItems":1e+30},["a"],[{"origin":"array","code":"too_small","minimum":1e+30,"inclusive":true,"path":[],"message":"Too small: expected array to have >=1e+30 items"}]]
[{"type":"object","properties":{"__proto__":{"type":"string"},"a":{"type":"string"}},"required":["__proto__","a"],"additionalProperties":false},{"__proto__":5,"a":"x"},{"a":"x"}]
[{"type":"object","properties":{"__proto__":{"type":"string"}},"required":["__proto__"]},{},{}]
"##;

#[test]
fn odd_limits_and_names_answer_as_in_zod() {
    for line in ODD.trim().lines() {
        let line = json::parse(line).unwrap();
        let answer = match from_json_schema(&line[0]).unwrap().safe_parse(&line[1]) {
            Ok(value) => value,
            Err(error) => json::parse(&error.to_string()).unwrap(),
        };
        assert_eq!(answer, line[2], "{line}");
    }
}

#[test]
fn a_schema_can_hold_itself_but_not_be_itself() {
    let tree = json!({
        "type": "object",
        "properties": { "name": { "type": "string" }, "parts": { "type": "array", "items": { "$ref": "#" } } },
        "required": ["name"],
        "additionalProperties": false,
    });
    let tree = from_json_schema(&tree).unwrap();
    assert!(tree.accepts(&json!({ "name": "a", "parts": [{ "name": "b", "parts": [{ "name": "c" }] }] })));
    let error = tree
        .safe_parse(&json!({ "name": "a", "parts": [{ "name": "b", "parts": [{}] }] }))
        .unwrap_err();
    assert_eq!(error.issues[0].dotted(), "parts.0.parts.0.name");

    let itself = json!({ "$ref": "#/$defs/a", "$defs": { "a": { "anyOf": [{ "$ref": "#/$defs/a" }] } } });
    let error = from_json_schema(&itself).unwrap_err();
    assert_eq!(error.message(), "Maximum call stack size exceeded");
}

#[test]
fn the_deepest_schema_fits_on_a_main_threads_stack() {
    let read = || {
        let wrapped =
            |inner: &str, times: usize| format!("{}{inner}{}", r#"{"anyOf":["#.repeat(times), "]}".repeat(times));
        // The deepest that JSON can have, and one that comes back to itself for each level of the value.
        let deep = from_json_schema(&json::parse(&wrapped("{}", json::MAX_DEPTH / 2 - 1)).unwrap()).unwrap();
        assert!(deep.accepts(&json!(1)));
        let items = format!(r##"{{"type":"array","items":{}}}"##, wrapped(r##"{"$ref":"#"}"##, 100));
        let lists = from_json_schema(&json::parse(&items).unwrap()).unwrap();
        let value = format!("{}{}", "[".repeat(json::MAX_DEPTH), "]".repeat(json::MAX_DEPTH));
        assert!(lists.accepts(&json::parse(&value).unwrap()));
    };
    let thread = std::thread::Builder::new().stack_size(8 << 20).spawn(read);
    thread.unwrap().join().unwrap();
}
