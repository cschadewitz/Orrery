//! Every answer against what the npm `yaml` package gave. See rust/vectors/yaml/generate.mjs.
use orrery_js::buffer;
use orrery_js::json::{self, Map, Value as Json, json};
use orrery_yaml::{
    Document, Error, Format, Key, Node, Object, Pair, ParseError, ParseOptions, ScalarType, Value, WriteOptions,
};
use std::path::PathBuf;

fn check(name: &str, answer: impl Fn(&Json) -> Json) {
    let directory = std::env::var_os("ORRERY_YAML_VECTORS").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../vectors/yaml"),
        PathBuf::from,
    );
    let text = std::fs::read_to_string(directory.join(format!("{name}.jsonl"))).unwrap();
    let mut wrong = Vec::new();
    let mut total = 0;
    for line in text.lines() {
        total += 1;
        let case = json::parse(line).unwrap();
        let actual = answer(&case[0]);
        if json::stringify(&actual) != json::stringify(&case[1]) {
            let mut shown = String::new();
            difference(&case[1], &actual, "", &mut shown);
            let input = json::stringify(&case[0]);
            wrong.push((input.len(), format!("--- {input}\n{shown}")));
        }
    }
    assert!(total > 0);
    // The shortest are the easiest to understand.
    wrong.sort();
    let shown = wrong
        .iter()
        .take(8)
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(wrong.is_empty(), "{name}: {} of {total} differ\n{shown}", wrong.len());
}

fn difference(expected: &Json, actual: &Json, path: &str, out: &mut String) {
    match (expected, actual) {
        (Json::Object(a), Json::Object(b)) if a.keys().eq(b.keys()) => {
            for (key, value) in a {
                difference(value, &b[key], &format!("{path}.{key}"), out);
            }
        }
        (Json::Array(a), Json::Array(b)) if a.len() == b.len() => {
            for (i, (a, b)) in a.iter().zip(b).enumerate() {
                difference(a, b, &format!("{path}[{i}]"), out);
            }
        }
        _ if json::stringify(expected) == json::stringify(actual) => {}
        _ => {
            out.push_str(&format!(
                "  {path}\n    expected {}\n    actual   {}\n",
                json::stringify(expected),
                json::stringify(actual)
            ));
        }
    }
}

fn encode(value: &Value) -> Json {
    match value {
        Value::Undefined => json!({ "$u": 1 }),
        Value::MergeKey => json!({ "$y": 1 }),
        Value::Null => Json::Null,
        Value::Bool(b) => json!(b),
        Value::Number(n) if *n == 0.0 && n.is_sign_negative() => json!({ "$n": "-0" }),
        Value::Number(n) if !n.is_finite() => json!({ "$n": orrery_js::number::to_string(*n) }),
        Value::Number(n) => json::number(*n),
        Value::String(s) => json!(s),
        Value::Array(items) => items.iter().map(encode).collect(),
        Value::Object(o) => json!({ "$o": o.iter().map(|(k, v)| json!([k, encode(v)])).collect::<Vec<_>>() }),
        Value::Date(ms) => json!({ "$d": json::number(*ms) }),
        Value::Bytes(bytes) => json!({ "$b": buffer::to_base64(bytes) }),
        Value::Set(items) => json!({ "$s": items.iter().map(encode).collect::<Vec<_>>() }),
        Value::Map(entries) => {
            json!({ "$m": entries.iter().map(|(k, v)| json!([encode(k), encode(v)])).collect::<Vec<_>>() })
        }
    }
}

fn decode(value: &Json) -> Value {
    match value {
        Json::Object(o) => match o.iter().next().map(|(key, value)| (key.as_str(), value)) {
            Some(("$u", _)) => Value::Undefined,
            Some(("$n", n)) => match n.as_str().unwrap() {
                "-0" => Value::Number(-0.0),
                "NaN" => Value::Number(f64::NAN),
                "Infinity" => Value::Number(f64::INFINITY),
                _ => Value::Number(f64::NEG_INFINITY),
            },
            Some(("$o", entries)) => {
                let entries = entries.as_array().unwrap().iter();
                Value::Object(
                    entries
                        .map(|entry| (entry[0].as_str().unwrap(), decode(&entry[1])))
                        .collect::<Object>(),
                )
            }
            other => panic!("{other:?}"),
        },
        Json::Array(items) => Value::Array(items.iter().map(decode).collect()),
        value => Value::from(value),
    }
}

/// An object without the entries that JavaScript would leave out.
fn object<const N: usize>(entries: [(&str, Option<Json>); N]) -> Json {
    let entries = entries
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_owned(), value?)));
    Json::Object(entries.collect::<Map<_, _>>())
}

fn style(style: ScalarType) -> &'static str {
    match style {
        ScalarType::BlockFolded => "BLOCK_FOLDED",
        ScalarType::BlockLiteral => "BLOCK_LITERAL",
        ScalarType::Plain => "PLAIN",
        ScalarType::QuoteDouble => "QUOTE_DOUBLE",
        ScalarType::QuoteSingle => "QUOTE_SINGLE",
    }
}

fn format(format: Format) -> &'static str {
    match format {
        Format::Bin => "BIN",
        Format::Exp => "EXP",
        Format::Hex => "HEX",
        Format::Oct => "OCT",
        Format::Time => "TIME",
    }
}

fn describe_pair(pair: &Pair) -> Json {
    json!({ "k": describe(&pair.key), "v": describe(&pair.value) })
}

fn describe(node: &Node) -> Json {
    let mut out = match node {
        Node::Pair(pair) => return describe_pair(pair),
        Node::Raw(value) => return json!({ "raw": encode(value) }),
        Node::Scalar(scalar) => {
            let scalar = scalar.borrow();
            object([
                ("s", Some(encode(&scalar.value))),
                ("style", scalar.style.map(|s| json!(style(s)))),
                ("source", scalar.source.as_ref().map(|s| json!(s))),
                ("format", scalar.format.map(|f| json!(format(f)))),
                ("digits", scalar.min_fraction_digits.map(|n| json!(n))),
            ])
        }
        Node::Alias(alias) => json!({ "alias": alias.borrow().source }),
        Node::Map(map) => {
            let map = map.borrow();
            object([
                ("map", Some(map.items.iter().map(describe_pair).collect())),
                ("flow", map.flow.map(|flow| json!(flow))),
            ])
        }
        Node::Seq(seq) => {
            let seq = seq.borrow();
            object([
                ("seq", Some(seq.items.iter().map(describe).collect())),
                ("flow", seq.flow.map(|flow| json!(flow))),
            ])
        }
    };
    let meta = node.meta().unwrap();
    let text = |text: &Option<String>| text.as_ref().filter(|text| !text.is_empty()).map(|text| json!(text));
    let more = object([
        ("comment", text(&meta.comment)),
        ("before", text(&meta.comment_before)),
        ("space", meta.space_before.then_some(Json::Bool(true))),
        ("anchor", meta.anchor.as_ref().map(|anchor| json!(anchor))),
        ("tag", meta.tag.as_ref().map(|tag| json!(tag))),
        ("range", meta.range.map(|range| json!(range))),
        (
            "token",
            meta.src_token
                .as_ref()
                .map(|token| json!([token.kind().as_str(), token.offset(), token.item_count()])),
        ),
    ]);
    if let (Json::Object(out), Json::Object(more)) = (&mut out, more) {
        out.extend(more);
    }
    out
}

fn attempt(result: Result<Json, Error>) -> Json {
    match result {
        Ok(value) => json!({ "ok": value }),
        Err(error) => json!({ "error": error.message() }),
    }
}

fn problems(list: &[ParseError]) -> Json {
    list.iter()
        .map(|error| {
            let (line, col) = error.line_pos.unwrap();
            json!([error.code.as_str(), error.message, error.pos.start, line, col])
        })
        .collect()
}

fn written(document: &Document, line_width: usize) -> Json {
    json!({
        "text": attempt(document.write_with(WriteOptions { line_width }).map(Json::from)),
        "js": attempt(document.to_js().map(|value| encode(&value))),
    })
}

fn path(value: &Json) -> Vec<Key> {
    let keys = value.as_array().unwrap().iter();
    keys.map(|key| key.as_str().map_or_else(|| Key::from(key.as_f64().unwrap()), Key::from))
        .collect()
}

fn edit(document: &mut Document, change: &Json) -> Result<Json, Error> {
    let path = path(&change[1]);
    let value = change.get(2);
    let node = document.get_in(&path);
    Ok(match change[0].as_str().unwrap() {
        "set" => {
            document.set_in(&path, decode(value.unwrap()))?;
            Json::Null
        }
        "node" => {
            let node = document.create_node(decode(value.unwrap()));
            document.set_in(&path, node)?;
            Json::Null
        }
        "delete" => json!(document.delete_in(&path)?),
        "push" => {
            let value = decode(value.unwrap());
            match node {
                Some(Node::Map(map)) => map.borrow_mut().items.push(document.create_pair("pushed", value)),
                Some(Node::Seq(seq)) => seq.borrow_mut().items.push(document.create_node(value)),
                _ => return Ok(json!(false)),
            }
            json!(true)
        }
        name => {
            let Some(node) = node.filter(Node::is_node) else {
                return Ok(json!(false));
            };
            let value = value.unwrap();
            let text = value.as_str().map(str::to_owned);
            match (name, &node) {
                ("anchor" | "tag", Node::Alias(_)) => return Ok(json!(false)),
                ("flow", Node::Map(map)) => map.borrow_mut().flow = value.as_bool(),
                ("flow", Node::Seq(seq)) => seq.borrow_mut().flow = value.as_bool(),
                ("type", Node::Scalar(scalar)) => {
                    scalar.borrow_mut().style = Some(match text.as_deref().unwrap() {
                        "PLAIN" => ScalarType::Plain,
                        "QUOTE_DOUBLE" => ScalarType::QuoteDouble,
                        "QUOTE_SINGLE" => ScalarType::QuoteSingle,
                        "BLOCK_LITERAL" => ScalarType::BlockLiteral,
                        _ => ScalarType::BlockFolded,
                    });
                }
                ("flow" | "type", _) => return Ok(json!(false)),
                (name, node) => {
                    let mut meta = node.meta_mut().unwrap();
                    match name {
                        "comment" => meta.comment = text,
                        "commentBefore" => meta.comment_before = text,
                        "spaceBefore" => meta.space_before = value.as_bool().unwrap(),
                        "anchor" => meta.anchor = text,
                        "tag" => meta.tag = text,
                        name => panic!("{name}"),
                    }
                }
            }
            json!(true)
        }
    })
}

fn document(input: &Json) -> Json {
    let mut document = Document::parse(
        input[0].as_str().unwrap(),
        ParseOptions {
            keep_source_tokens: true,
        },
    );
    let line_width = input[1].as_u64().unwrap() as usize;
    let edits = input[2].as_array().unwrap();
    let text = |text: &Option<String>| text.as_ref().map(|text| json!(text));
    let mut answer = object([
        ("errors", Some(problems(&document.errors))),
        ("warnings", Some(problems(&document.warnings))),
        ("contents", Some(describe(&document.contents))),
        ("comment", text(&document.comment)),
        ("before", text(&document.comment_before)),
        ("range", document.range.map(|range| json!(range))),
        ("first", Some(written(&document, line_width))),
    ]);
    if !edits.is_empty() {
        let edits: Vec<Json> = edits
            .iter()
            .map(|change| attempt(edit(&mut document, change)))
            .collect();
        answer["edits"] = edits.into();
        answer["second"] = written(&document, line_width);
    }
    answer
}

#[test]
fn documents() {
    check("document", document);
}

#[test]
fn damaged_documents() {
    check("damaged", document);
}

#[test]
fn character_soup() {
    check("soup", document);
}

#[test]
fn values() {
    check("stringify", |input| {
        let line_width = input[1].as_u64().unwrap() as usize;
        attempt(
            Document::new(decode(&input[0]))
                .write_with(WriteOptions { line_width })
                .map(Json::from),
        )
    });
}
