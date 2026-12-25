//! Schemas that code changes, picks by name or looks into, over a small graph of its own.

#![allow(clippy::unwrap_used)]

use orrery_js::json::{self, Exotic, Value, json};
use orrery_schema::{Function, Graph, Io, Kind, Rest, Rule, Schema, ZodError, path};

static FUNCTIONS: &[Function] = &[
    Function::is("a.ts#Even", "1", |value| value.as_i64().is_some_and(|n| n % 2 == 0)),
    Function::is_given("a.ts#short", "2", |value, given| {
        value.as_str().unwrap_or_default().len() as i64 <= given.value("limit").as_i64().unwrap_or_default()
    }),
    Function::is("a.ts#Changed", "old", |_| true),
];

/// `z.object({ id: z.string().max(3), note: short(4).optional() }).strict().describe("An item.")` and others.
static GRAPH: Graph = Graph::new(
    "test",
    concat!(
        r##"{"names":{"ItemSchema":3,"DeepSchema":4,"EvenSchema":7},"functions":{"a.ts#Even":"1","a.ts#short":"2","a.ts#Changed":"new","a.ts#Lost":"3"}}"##,
        "\n",
        r##"{"k":"string","checks":[{"c":"max","n":3}]}"##,
        "\n",
        r##"{"k":"optional","of":9,"oi":"optional","oo":1}"##,
        "\n",
        r##"{"k":"object","shape":[["id",1],["note",2]],"strict":1,"d":"An item."}"##,
        "\n",
        r##"{"k":"lazy","of":5}"##,
        "\n",
        r##"{"k":"union","of":[6,8]}"##,
        "\n",
        r##"{"k":"array","of":4}"##,
        "\n",
        r##"{"k":"number","checks":[{"c":"is","f":"a.ts#Even","e":"odd"}]}"##,
        "\n",
        r##"{"k":"null"}"##,
        "\n",
        r##"{"k":"string","checks":[{"c":"is","f":"a.ts#short","given":{"limit":{"value":4}},"e":"too long"}]}"##,
        "\n",
        r##"{"k":"string","checks":[{"c":"is","f":"a.ts#Lost"}]}"##,
        "\n",
    ),
    &[],
    &[FUNCTIONS],
);

fn messages(result: Result<Value, ZodError>) -> Vec<String> {
    let error = result.unwrap_err();
    error
        .issues
        .iter()
        .map(|issue| format!("{}: {}", issue.dotted(), issue.message))
        .collect()
}

#[test]
fn an_object_can_lose_and_gain_fields() {
    let item = GRAPH.find("ItemSchema").unwrap();
    assert!(item.has_field("note") && !item.has_field("host"));
    let changed = item.omit(&["note"]).extend("host", item.field("id").unwrap().clone());
    assert_eq!(
        messages(changed.safe_parse(&json!({ "id": "a", "note": "b", "host": "long" }))),
        [
            "host: Too big: expected string to have <=3 characters",
            ": Unrecognized key: \"note\""
        ]
    );
    assert_eq!(item.node().description.as_deref(), Some("An item."));
    let Kind::Object(object) = &item.node().kind else {
        panic!("an object")
    };
    assert!(matches!(object.rest, Rest::Refused));
    assert!(matches!(object.shape[0].1.node().checks[0].rule, Rule::MaxLength(3.0)));
    assert!(item.is(&GRAPH.find("ItemSchema").unwrap()) && !item.is(&changed));
    let described = changed.to_json_schema(Io::Input);
    assert_eq!(described["properties"]["host"], described["properties"]["id"]);
    assert_eq!(described["required"], json!(["id", "host"]));
}

/// `z.object({ title: z.string().max(3).optional() }).required({ title: true })`
#[test]
fn an_optional_field_can_be_required() {
    static REQUIRED: Graph = Graph::new(
        "required",
        concat!(
            r##"{"names":{"ItemSchema":4},"functions":{}}"##,
            "\n",
            r##"{"k":"string","checks":[{"c":"max","n":3}]}"##,
            "\n",
            r##"{"k":"optional","of":1,"oi":"optional","oo":1}"##,
            "\n",
            r##"{"k":"nonoptional","of":2}"##,
            "\n",
            r##"{"k":"object","shape":[["title",3]]}"##,
            "\n",
        ),
        &[],
        &[],
    );
    let item = Schema::at(&REQUIRED, 4);
    assert!(item.accepts(&json!({ "title": "ok" })));
    assert_eq!(
        json::stringify(&item.safe_parse(&json!({})).unwrap_err().issues),
        r#"[{"code":"invalid_type","expected":"nonoptional","path":["title"],"message":"Invalid input: expected nonoptional, received undefined"}]"#
    );
    assert_eq!(
        messages(item.safe_parse(&json!({ "title": "long" }))),
        ["title: Too big: expected string to have <=3 characters"]
    );
    assert_eq!(item.to_json_schema(Io::Output)["required"], json!(["title"]));
}

#[test]
fn a_function_gets_what_was_around_it() {
    let item = GRAPH.find("ItemSchema").unwrap();
    assert!(item.accepts(&json!({ "id": "a", "note": "four" })));
    assert_eq!(
        messages(item.safe_parse(&json!({ "id": "a", "note": "fives" }))),
        ["note: too long"]
    );
}

#[test]
fn a_function_without_rust_lets_nothing_through() {
    let lost = Schema::at(&GRAPH, 10);
    let found = messages(lost.safe_parse(&json!("x")));
    assert!(found[0].contains("a.ts#Lost"), "{found:?}");
    assert_eq!(
        GRAPH.unwritten(),
        [
            "a.ts#Changed (new) has changed since its Rust was written (old)",
            "a.ts#Lost (3) has no Rust"
        ]
    );
}

#[test]
fn the_deepest_text_that_json_reads_fits_on_a_main_threads_stack() {
    // A thread of a test has 2 MB, which is enough for the JSON only in a release build. 8 MB is Linux's for the
    // main one.
    let read = || {
        let deep = GRAPH.find("DeepSchema").unwrap();
        let text = format!("{}{}", "[".repeat(json::MAX_DEPTH), "]".repeat(json::MAX_DEPTH));
        let value = json::parse(&text).unwrap();
        assert_eq!(json::stringify(&deep.safe_parse(&value).unwrap()), text);
    };
    let thread = std::thread::Builder::new().stack_size(8 << 20).spawn(read);
    thread.unwrap().join().unwrap();
}

#[test]
fn a_schema_made_in_rust_takes_refinements() {
    static NAMED: Function = Function::is_given("a.ts#named", "", |item, given| item["id"] == *given.value("id"));
    let item = GRAPH.find("ItemSchema").unwrap();
    let mine = item
        .extend("note", GRAPH.find("EvenSchema").unwrap())
        .refine(&NAMED, &[("id", json!("a"))], "not mine");
    assert!(mine.accepts(&json!({ "id": "a", "note": 2 })));
    assert_eq!(
        messages(mine.safe_parse(&json!({ "id": "b", "note": 2 }))),
        [": not mine"]
    );
    // As in Zod, it still runs after a check that failed, and not after a type that did.
    assert_eq!(
        messages(mine.safe_parse(&json!({ "id": "long", "note": 2 }))),
        ["id: Too big: expected string to have <=3 characters", ": not mine"]
    );
    assert_eq!(
        messages(mine.safe_parse(&json!({ "id": 1, "note": 2 }))),
        ["id: Invalid input: expected string, received number"]
    );
}

#[test]
fn values_that_json_does_not_have_are_named() {
    let even = GRAPH.find("EvenSchema").unwrap();
    let message = |value: Exotic| messages(even.safe_parse(&value.into_value())).remove(0);
    assert_eq!(message(Exotic::NaN), ": Invalid input: expected number, received NaN");
    assert_eq!(
        message(Exotic::Undefined),
        ": Invalid input: expected number, received undefined"
    );
    let date = Exotic::Instance("Date".to_owned());
    assert_eq!(message(date), ": Invalid input: expected number, received Date");
    // A whole number is an integer, however code wrote it.
    assert_eq!(even.safe_parse(&json!(4.0)).unwrap(), json!(4));
    let error = even.safe_parse(&Exotic::NaN.into_value()).unwrap_err();
    assert!(error.to_string().contains("\"received\": \"NaN\""));
}

#[test]
fn an_error_is_written_as_zod_does() {
    let error = ZodError::custom(path!["rules", 2, "a-b"], "no");
    assert_eq!(error.prettify(), "✖ no\n  → at rules[2][\"a-b\"]");
    assert_eq!(error.flatten().1.get("rules"), Some(&vec!["no"]));
    assert_eq!(
        json::stringify(&error.issues),
        r#"[{"code":"custom","path":["rules",2,"a-b"],"message":"no"}]"#
    );
}
