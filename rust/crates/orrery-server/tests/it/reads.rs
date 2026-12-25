//! Every read method, asked by every kind of caller, against what the TypeScript daemon answered, wrote
//! to its audit log and read from its store: `rust/vectors/server/reads.rec.mjs`.

use std::collections::HashMap;

use orrery_base::{Json, JsonObject, json};
use orrery_js::json::stringify;
use orrery_vectors::{Answer, load, recorded_here};
use serde::Deserialize;

use crate::support::run;
use crate::world::{Opening, World, open};

#[derive(Deserialize)]
struct Asked {
    caller: String,
    topic: String,
    /// With the owner's case alone.
    calls: Option<Vec<(String, Json)>>,
}

type Calls = Vec<(String, Json)>;

/// The two schemas of `config.get` are compared by the vectors of `config/schema`.
pub fn shorten(method: &str, mut step: Json) -> Json {
    if method == "config.get"
        && let Some(result) = step.get_mut("result").and_then(Json::as_object_mut)
    {
        let kind = |schema: Option<Json>| match schema {
            Some(Json::Object(_)) => "object",
            Some(_) => "something else",
            None => "undefined",
        };
        let schemas = [
            kind(result.shift_remove("schema")),
            kind(result.shift_remove("formSchema")),
        ];
        result.insert("schemas".to_owned(), json!(schemas));
    }
    step
}

async fn play(world: &World, caller: &str, topic: &str, calls: &Calls) -> Vec<Json> {
    let opening = Opening {
        control: topic == "sessions",
        ..Opening::default()
    };
    let opened = open(world, caller, opening).await;
    let mut steps = Vec::new();
    for (method, params) in calls {
        steps.push(shorten(method, opened.call(method, params).await));
    }
    opened.close().await;
    steps
}

#[test]
fn every_read_answers_every_caller_as_the_typescript_does() {
    if !recorded_here("server/reads") {
        return;
    }
    let world = World::recorded();
    let vectors = load("server/reads.answers");
    let mut calls: HashMap<String, Calls> = HashMap::new();
    for case in vectors.cases() {
        let asked: Asked = case.input();
        if let Some(of_topic) = asked.calls {
            calls.insert(asked.topic, of_topic);
        }
    }
    // The owner's answers are recorded whole, and anyone else's where they are not the owner's.
    let mut owners: HashMap<String, Vec<Json>> = HashMap::new();
    let mut differences = Vec::new();
    for case in vectors.cases() {
        let Asked { caller, topic, .. } = case.input();
        let calls = &calls[&topic];
        let steps = run(play(&world, &caller, &topic, calls));
        let recorded: Vec<Json> = case.answer.output();
        assert_eq!(steps.len(), recorded.len());
        for (index, (mut step, recorded)) in steps.iter().cloned().zip(recorded).enumerate() {
            if caller != "owner" && step.get("result").is_some() {
                let owners = &owners[&topic][index];
                if step.get("result") == owners.get("result") {
                    step["result"] = json!("the owner's");
                }
            }
            if step != recorded {
                let (method, params) = &calls[index];
                let asked = format!("{caller}: {method} {}", stringify(params));
                differences.push(format!("{asked}\n{}", difference(&recorded, &step)));
            }
        }
        if caller == "owner" {
            owners.insert(topic, steps);
        }
    }
    report(&differences);
}

pub fn report(differences: &[String]) {
    let shown = differences.iter().take(12).cloned().collect::<Vec<_>>().join("\n\n");
    assert!(
        differences.is_empty(),
        "{} answers differ from the TypeScript's:\n\n{shown}",
        differences.len()
    );
}

/// The parts of two answers that are not the same.
pub fn difference(recorded: &Json, answered: &Json) -> String {
    match (recorded, answered) {
        (Json::Object(recorded), Json::Object(answered)) => {
            let absent = json!("(absent)");
            let mut keys: Vec<&String> = recorded.keys().collect();
            keys.extend(answered.keys().filter(|key| !recorded.contains_key(*key)));
            let differ = |key: &&String| recorded.get(*key) != answered.get(*key);
            let keys = keys.into_iter().filter(differ).map(|key| {
                let recorded = recorded.get(key).unwrap_or(&absent);
                format!("{key}: {}", difference(recorded, answered.get(key).unwrap_or(&absent)))
            });
            keys.collect::<Vec<_>>().join("\n")
        }
        (Json::Array(recorded), Json::Array(answered)) if recorded.len() == answered.len() => {
            let pairs = recorded.iter().zip(answered).enumerate();
            let differ = pairs.filter(|(_, (recorded, answered))| recorded != answered);
            let parts =
                differ.map(|(index, (recorded, answered))| format!("[{index}] {}", difference(recorded, answered)));
            parts.collect::<Vec<_>>().join("\n")
        }
        _ => {
            let clipped = |value: &Json| stringify(value).chars().take(700).collect::<String>();
            format!(
                "\n  TypeScript: {}\n  Rust:       {}",
                clipped(recorded),
                clipped(answered)
            )
        }
    }
}

#[derive(Deserialize)]
struct Asker {
    caller: String,
    control: bool,
}

/// Which methods there are, who may call each of them, and what is checked first.
#[test]
fn every_method_lets_in_and_refuses_the_same_callers() {
    let world = World::recorded();
    load("server/reads.matrix").check_values(|case| {
        let Asker { caller, control } = case.input();
        let opening = Opening {
            control,
            ..Opening::default()
        };
        run(async {
            let opened = open(&world, &caller, opening).await;
            let mut answers = JsonObject::new();
            for method in &world.methods {
                let answer = opened.call(method, &json!({ "not a param": true })).await;
                let mut said = vec![match answer.get("error") {
                    Some(error) => format!(
                        "{} {}",
                        error["code"].as_str().unwrap(),
                        error["message"].as_str().unwrap()
                    ),
                    None => "answered".to_owned(),
                }];
                let audited = answer.get("audited").and_then(Json::as_array);
                said.extend(
                    audited
                        .into_iter()
                        .flatten()
                        .map(|line| line.as_str().unwrap().to_owned()),
                );
                said.extend(answer.get("status").map(|status| format!("status {status}")));
                if let Some(details) = answer.get("error").and_then(|error| error.get("details")) {
                    let keys: Vec<&str> = details.as_object().unwrap().keys().map(String::as_str).collect();
                    said.push(format!("details {}", keys.join(",")));
                }
                said.extend(answer.get("read").map(|read| format!("read {}", stringify(read))));
                let say = said.join("; ").replace(&format!("'{method}'"), "'<method>'");
                let methods = answers.entry(say).or_insert_with(|| json!([]));
                methods.as_array_mut().unwrap().push(json!(method));
            }
            opened.close().await;
            Answer::Output(stringify(&Json::Object(answers)))
        })
    });
}
