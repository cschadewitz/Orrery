//! What the approval card of a one-off workflow refuses (#2445): the whole graph, or no card.
//!
//! From packages/protocol/test/one-off-card-2445.test.ts, without what a card says: the clients draw it, and they stay
//! TypeScript. Then made-up arguments against TypeScript (rust/vectors/protocol/one-off-card.rec.mjs).

use orrery_js::json::{Value, from_value, json, parse};
use orrery_protocol::one_off::ONE_OFF_ACTION_EXAMPLE;
use orrery_protocol::one_off_card::one_off_card_refusal;
use orrery_vectors::{Answer, load};

fn example() -> Value {
    parse(ONE_OFF_ACTION_EXAMPLE).unwrap()
}

fn list<'a>(value: &'a mut Value, name: &str) -> &'a mut Vec<Value> {
    value["checked"][name].as_array_mut().unwrap()
}

#[test]
fn shows_the_example_and_a_gate_that_answers_itself_with_its_first_choice() {
    assert_eq!(one_off_card_refusal(&example()), None);
    let mut first = example();
    let publish = first["graph"]["nodes"]["publish"].as_object_mut().unwrap();
    publish.remove("autoOption");
    publish.insert("options".to_owned(), json!(["no", "yes"]));
    list(&mut first, "questions")[1]["automatic"]["option"] = json!("no");
    assert_eq!(one_off_card_refusal(&first), None);
}

#[test]
fn writes_out_what_would_not_show() {
    let mut odd = example();
    let id = parse(r#""x\ud800\u202e\udb40\udc01\ud83d\ude00""#).unwrap();
    odd["graph"]["nodes"]["docs"]["workflow"] = id;
    let shown = "Orrery did not check the published workflow x[U+D800][U+202E][U+E0001]\u{1f600}";
    assert_eq!(one_off_card_refusal(&odd).as_deref(), Some(shown));
}

#[test]
fn refuses_what_it_cannot_show_whole() {
    type Edit = fn(&mut Value);
    let chosen = json!({ "type": "parallel", "forEach": { "items": "[1]", "workflow": "vars.pick" } });
    let edits: [(&str, Edit); 16] = [
        ("an argument it does not know", |a| a["more"] = json!(1)),
        ("a field it does not know", |a| {
            a["graph"]["nodes"]["keep"]["surprise"] = json!("x");
        }),
        ("a nested field it does not know", |a| {
            let code = &mut a["graph"]["nodes"]["build"]["body"]["graph"]["nodes"]["code"];
            code["produces"][0]["x"] = json!(1);
        }),
        ("a plugin step", |a| {
            a["graph"]["nodes"]["setup"] = json!({ "type": "custom:shell", "run": "rm -rf ." });
        }),
        ("an arrow to nowhere", |a| {
            let edges = a["graph"]["edges"].as_array_mut().unwrap();
            edges.push(json!({ "from": "done", "to": "gone" }));
        }),
        ("another turn limit", |a| a["maxTurns"] = json!(5)),
        ("an unchecked prompt", |a| drop(list(a, "agents").pop())),
        ("a checked prompt that is not in the graph", |a| {
            list(a, "agents")[0]["path"] = json!("graph.nodes.other");
        }),
        ("a step checked twice", |a| {
            let agents = list(a, "agents");
            agents.push(agents[0].clone());
        }),
        ("another template", |a| {
            list(a, "agents")[1]["template"]["id"] = json!("sdlc/other");
        }),
        ("a template nobody asked for", |a| {
            list(a, "agents")[0]["template"] = json!({ "id": "x", "text": "y" });
        }),
        ("another published workflow", |a| {
            list(a, "runs")[1]["id"] = json!("test-suite");
        }),
        ("an unchecked published workflow", |a| drop(list(a, "runs").pop())),
        ("a gate nobody checked", |a| drop(list(a, "questions").pop())),
        ("an automatic gate checked as a person's", |a| {
            list(a, "questions")[1]["automatic"] = Value::Null;
        }),
        ("a gate that answers itself differently", |a| {
            list(a, "questions")[1]["automatic"]["option"] = json!("no");
        }),
    ];
    for (what, edit) in edits {
        let mut args = example();
        edit(&mut args);
        assert!(one_off_card_refusal(&args).is_some(), "{what}");
    }
    let mut args = example();
    args["graph"]["nodes"]["setup"] = chosen;
    let refused = one_off_card_refusal(&args);
    assert_eq!(refused.as_deref(), Some("it chooses a workflow while it runs"));
}

#[test]
fn refuses_arguments_that_are_not_a_one_offs() {
    let mut unchecked = example();
    unchecked.as_object_mut().unwrap().remove("checked");
    for args in [Value::Null, json!({}), unchecked] {
        assert!(one_off_card_refusal(&args).is_some(), "{args}");
    }
}

/// `example` with the value at each path replaced, or removed where an edit has none (vectors/core/edits.mjs).
fn edited(edits: Vec<Vec<Value>>) -> Value {
    let mut args = example();
    for edit in edits {
        let mut path: Vec<Value> = from_value(edit[0].clone()).unwrap();
        let last = path.pop().unwrap();
        let at = path.iter().try_fold(&mut args, |at, key| match key {
            Value::String(key) => at.get_mut(key),
            index => at.get_mut(index.as_u64()? as usize),
        });
        match (at, edit.get(1)) {
            (Some(Value::Object(at)), Some(value)) => {
                at.insert(last.as_str().unwrap().to_owned(), value.clone());
            }
            (Some(Value::Object(at)), None) => drop(at.shift_remove(last.as_str().unwrap())),
            (Some(Value::Array(at)), value) => {
                let index = last.as_u64().unwrap() as usize;
                match value {
                    Some(value) if index < at.len() => at[index] = value.clone(),
                    Some(value) => at.push(value.clone()),
                    None => drop(at.remove(index)),
                }
            }
            _ => {}
        }
    }
    args
}

#[test]
fn refuses_what_typescript_refuses_with_the_same_words() {
    load("protocol/one-off-card.refusal").check(|case| {
        let edits = from_value(parse(&case.input).unwrap()).unwrap();
        let answer = match one_off_card_refusal(&edited(edits)) {
            None => json!({ "ok": true }),
            Some(reason) => json!({ "ok": false, "reason": reason }),
        };
        Answer::Output(orrery_js::json::stringify(&answer))
    });
}
