//! Repeats what Zod made of the values in `rust/vectors/schema`, over every crate's schemas.
//!
//! `node rust/schema-export/vectors.mjs rust/vectors/schema --stub --digest --each 2` wrote them. Each function
//! that a schema calls is a stand-in here, as it was there. For more values, write a folder without `--digest`
//! and name it in `ORRERY_SCHEMA_VECTORS`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use orrery_js::json::{self, Exotic, Value};
use orrery_schema::{Function, Graph, Io, RefineCtx, Schema, path};
use sha2::{Digest, Sha256};

fn digest(text: &str) -> String {
    let hash = Sha256::digest(text.as_bytes());
    hash.iter().take(8).map(|byte| format!("{byte:02x}")).collect()
}

/// The stand-in for a function: the same draw from the value's text as in `vectors.mjs`.
fn lot(value: &Value) -> usize {
    let text = match Exotic::of(value) {
        Some(Exotic::Undefined) => "undefined".to_owned(),
        _ => json::stringify(value),
    };
    usize::from(Sha256::digest(text.as_bytes())[0])
}

fn is(value: &Value) -> bool {
    !lot(value).is_multiple_of(5)
}

fn issues(value: &Value, ctx: &mut RefineCtx) {
    let drawn = lot(value);
    if drawn.is_multiple_of(5) {
        ctx.add_issue(path!["a", drawn], "stub");
    }
    if drawn.is_multiple_of(7) {
        ctx.add_issue_message_first("stub first", ["b c"]);
    }
    if drawn.is_multiple_of(11) {
        ctx.add_message("stub alone");
    }
}

fn transform(value: Value, ctx: &mut RefineCtx) -> Value {
    if lot(&value).is_multiple_of(5) {
        ctx.add_message("stub");
    }
    value
}

fn error(value: &Value) -> Option<String> {
    let drawn = lot(value);
    drawn.is_multiple_of(2).then(|| format!("stub {drawn}"))
}

/// Every function that a graph names, by how it is called.
fn stand_ins(text: &'static str) -> Vec<Function> {
    let mut out = HashMap::new();
    for line in text.lines().skip(1) {
        let node: Value = json::parse(line).unwrap();
        let checks = node["checks"].as_array().cloned().unwrap_or_default();
        for call in checks.iter().chain([&node]) {
            let mut add = |key: &str, make: fn(&'static str) -> Function| {
                if let Some(name) = call[key].as_str() {
                    let name: &'static str = Box::leak(name.to_owned().into_boxed_str());
                    out.insert(name, make(name));
                }
            };
            add("ef", |name| Function::error(name, "", error));
            match call["c"].as_str() {
                Some("is") => add("f", |name| Function::is(name, "", is)),
                Some("issues") => add("f", |name| Function::issues(name, "", issues)),
                _ => add("f", |name| Function::transform(name, "", transform)),
            }
        }
    }
    out.into_values().collect()
}

fn folder(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(name)
}

fn graph(krate: &str, lower: Vec<&'static Graph>) -> Option<&'static Graph> {
    let file = folder("crates").join(krate).join("src/generated/schemas.jsonl");
    let text: &'static str = Box::leak(std::fs::read_to_string(file).ok()?.into_boxed_str());
    let functions: &'static [Function] = Box::leak(stand_ins(text).into_boxed_slice());
    let functions: &'static [&'static [Function]] = Box::leak(Box::new([functions]));
    let krate: &'static str = Box::leak(krate.to_owned().into_boxed_str());
    let lower: &'static [&'static Graph] = Box::leak(lower.into_boxed_slice());
    Some(Box::leak(Box::new(Graph::new(krate, text, lower, functions))))
}

/// The graphs that a folder has a file for.
fn graphs(vectors: &Path) -> Vec<(String, &'static Graph)> {
    let model = graph("orrery-model", Vec::new()).unwrap();
    let protocol = graph("orrery-protocol", vec![model]).unwrap();
    let files = std::fs::read_dir(vectors).unwrap();
    let crates = files.map(|entry| entry.unwrap().path().file_stem().unwrap().to_str().unwrap().to_owned());
    let found = crates.filter_map(|krate| {
        let graph = match krate.as_str() {
            "orrery-model" => model,
            "orrery-protocol" => protocol,
            // orrery-sys is below the schemas, so it has none.
            other => graph(other, vec![model, protocol])?,
        };
        Some((krate, graph))
    });
    found.collect()
}

#[test]
fn every_schema_answers_as_zod_does() {
    let vectors = std::env::var_os("ORRERY_SCHEMA_VECTORS").map_or_else(|| folder("vectors/schema"), PathBuf::from);
    let mut wrong = Vec::new();
    let mut total = 0;
    for (krate, graph) in graphs(&vectors) {
        let file = vectors.join(format!("{krate}.jsonl"));
        for line in std::fs::read_to_string(&file).unwrap().lines() {
            let Value::Array(line) = json::parse(line).unwrap() else {
                panic!("a line is a list")
            };
            let [node, input, accepted, expected] = line.as_slice() else {
                panic!("a line has four parts")
            };
            let expected = expected.as_str().unwrap();
            total += 1;
            let schema = Schema::at(graph, node.as_u64().unwrap() as u32);
            let result = schema.safe_parse(input);
            let text = match &result {
                Ok(value) => json::stringify(value),
                Err(error) => error.to_string(),
            };
            let same = expected == text || expected == digest(&text);
            if Value::Bool(result.is_ok()) != *accepted || !same {
                wrong.push(format!(
                    "{krate}:{node}\n  input {}\n  Zod   {accepted} {expected}\n  Rust  {text}",
                    json::stringify(input)
                ));
            }
        }
    }
    assert!(total > 1_000, "only {total} values in {}", vectors.display());
    wrong.sort_by_key(String::len);
    let shown = wrong.iter().take(6).cloned().collect::<Vec<_>>().join("\n");
    assert!(wrong.is_empty(), "{} of {total} differ\n{shown}", wrong.len());
}

#[test]
fn every_schema_is_described_as_zod_does() {
    let vectors =
        std::env::var_os("ORRERY_JSON_SCHEMA_VECTORS").map_or_else(|| folder("vectors/json-schema"), PathBuf::from);
    let mut wrong = Vec::new();
    let mut total = 0;
    for (krate, graph) in graphs(&vectors) {
        for line in std::fs::read_to_string(vectors.join(format!("{krate}.jsonl")))
            .unwrap()
            .lines()
        {
            let line = json::parse(line).unwrap();
            let schema = Schema::at(graph, line[0].as_u64().unwrap() as u32);
            for (io, expected) in [(Io::Input, &line[1]), (Io::Output, &line[2])] {
                total += 1;
                let text = json::stringify(&schema.to_json_schema(io));
                if *expected != text && *expected != digest(&text) {
                    wrong.push(format!("{krate}:{} {io:?}\n  Zod  {expected}\n  Rust {text}", line[0]));
                }
            }
        }
    }
    assert!(total > 1_000, "only {total} schemas in {}", vectors.display());
    wrong.sort_by_key(String::len);
    let shown = wrong.iter().take(6).cloned().collect::<Vec<_>>().join("\n");
    assert!(wrong.is_empty(), "{} of {total} differ\n{shown}", wrong.len());
}
