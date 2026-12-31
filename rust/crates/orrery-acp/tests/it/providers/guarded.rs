//! Whole sessions of agents that say they are Cline, Copilot CLI or OpenCode, under their provider guards, against
//! the TypeScript's: rust/vectors/acp/guarded.rec.mjs has what is launched, asked and set. The agent is the one of
//! the scenario `acp-random`, which says what a number makes up, so these need Node.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::future::join_all;
use orrery_acp::open_acp_session;
use orrery_acp::providers::cline::{CLINE_CLI_VERIFIED_IMAGES, ClineGuard, ClineImageCheck};
use orrery_acp::providers::copilot_cli::{COPILOT_CLI_VERIFIED_BUILDS, CopilotCliGuard};
use orrery_acp::providers::open_code::{OPENCODE_IMAGES, OpenCodeGuard};
use orrery_acp::providers::{FileDigest, ProviderGuard, with_guards};
use orrery_base::{OrreryError, Result};
use orrery_contracts::agents::model::{AgentSpec, LocalHost as LocalSpec};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, ConfigOptionValue, HostLayer, OpenSession, OpenSessionOptions,
    PromptOptions, SessionUpdateEvent, SpawnAgentOptions,
};
use orrery_hosts::LocalHost;
use orrery_js::json::{parse, stringify};
use orrery_testkit::{TempWorkspace, local, repository};
use orrery_vectors::{Answer, Oracle};
use serde_json::{Value, json};

use super::{digest, environment, text};
use crate::common::{agent, json_of};

const PLATFORM: &str = "linux-x64";

/// This machine, which starts the agent of `acp-random` in place of the program it is told to start.
struct Playing {
    here: Rc<dyn AgentHost>,
    args: Vec<String>,
}

#[async_trait(?Send)]
impl HostLayer for Playing {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.here
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        let mut agent = agent.clone();
        agent.command = "node".to_owned();
        agent.args.clone_from(&self.args);
        self.here.spawn_agent(&agent, options).await
    }
}

/// The guard of a product, which takes any program for the one it knows.
fn guard(product: &str, home: String) -> Rc<dyn ProviderGuard> {
    let known = |sum: &str| -> FileDigest { digest(sum).0 };
    match product {
        "cline" => {
            let (_, images) = CLINE_CLI_VERIFIED_IMAGES[0];
            let (_, sum) = images.iter().find(|(platform, _)| *platform == PLATFORM).unwrap();
            Rc::new(ClineGuard {
                home: Rc::new(move || Ok(home.clone())),
                image: ClineImageCheck {
                    platform: Some(PLATFORM.to_owned()),
                    digest: Some(known(sum)),
                },
                environment: environment([]),
            })
        }
        "copilot" => {
            let mut builds = COPILOT_CLI_VERIFIED_BUILDS.iter();
            Rc::new(CopilotCliGuard {
                digest: known(builds.find(|build| build.platform == PLATFORM).unwrap().sha256),
                platform: PLATFORM.to_owned(),
                environment: environment([]),
            })
        }
        _ => {
            let mut images = OPENCODE_IMAGES.iter();
            Rc::new(OpenCodeGuard {
                digest: known(images.find(|image| image.platform == PLATFORM).unwrap().sha256),
                platform: "linux".to_owned(),
                arch: "x64".to_owned(),
                managed_config: Rc::new(|_| Box::pin(async { Vec::new() })),
                environment: environment([]),
            })
        }
    }
}

fn failure(error: &OrreryError) -> Value {
    let foreign = error.details().is_none() && error.code().as_str() == "INTERNAL";
    json!({
        "code": (!foreign).then(|| error.code().as_str()),
        "message": error.message(),
        "details": error.details(),
    })
}

async fn step(session: &Rc<dyn AgentSession>, step: &Value) -> Result<Value> {
    if let Some(prompt) = step["prompt"].as_str() {
        let result = session.prompt(prompt.into(), PromptOptions::default()).await?;
        assert_eq!(
            (result.cancel, result.fork_point, result.final_answer),
            (None, None, None)
        );
        return Ok(json!({ "stopReason": json_of(&result.stop_reason) }));
    }
    let value = match &step["set"][1] {
        Value::Bool(on) => ConfigOptionValue::Switch(*on),
        choice => ConfigOptionValue::Choice(choice.as_str().unwrap().to_owned()),
    };
    let options = session
        .set_config_option(step["set"][0].as_str().unwrap(), value)
        .await?;
    Ok(json_of(&options))
}

/// All that is told and asked in a session, and all that its agent heard.
async fn session(input: &Value) -> Value {
    let workspace = TempWorkspace::new();
    let root = text(workspace.path());
    for path in ["home/.keep", "work/.keep", "heard.jsonl"] {
        workspace.write(path, "");
    }
    for (path, text) in input["files"].as_object().unwrap() {
        workspace.write(path, text.as_str().unwrap());
    }
    let product = input["product"].as_str().unwrap();
    let program = repository().join("rust/conformance/compare/acp-random-agent.mjs");
    let heard = workspace.join("heard.jsonl");
    let host = Rc::new(Playing {
        here: Rc::new(LocalHost::new(LocalSpec::new("local".to_owned()))),
        args: vec![
            text(program),
            input["seed"].to_string(),
            text(&heard),
            product.to_owned(),
        ],
    });

    let told: Rc<RefCell<Vec<Value>>> = Rc::default();
    let agent = agent(parse(&stringify(&input["agent"]).replace("<dir>", &root)).unwrap());
    let mut options = OpenSessionOptions::new(host, agent, text(workspace.join("work")));
    let (tell, asks) = (told.clone(), RefCell::new(0));
    options.ask_permission = Some(Rc::new(move |request, invocation, _| {
        let mut answers: Vec<Option<String>> = request.options.iter().map(|o| Some(o.option_id.clone())).collect();
        answers.extend([Some("of nobody".to_owned()), None]);
        let chosen = answers[asks.replace_with(|asks| *asks + 1) % answers.len()].clone();
        let ask = json!({ "ask": json_of(&request), "invocation": invocation.is_some(), "chosen": chosen });
        tell.borrow_mut().push(ask);
        Box::pin(async move { Ok(chosen) })
    }));

    let open: OpenSession = Rc::new(|options| Box::pin(open_acp_session(options)));
    let open = with_guards(open, vec![guard(product, text(workspace.join("home")))]);
    match open(options).await {
        Err(error) => told.borrow_mut().push(json!({ "failed": failure(&error) })),
        Ok(opened) => {
            told.borrow_mut()
                .push(json!({ "opened": json_of(&opened.config_options()) }));
            let tell = told.clone();
            let updates = opened.on_update(Box::new(move |event: &SessionUpdateEvent| {
                tell.borrow_mut().push(json!({ "update": json_of(&event.raw) }));
            }));
            for taken in input["steps"].as_array().unwrap() {
                let ended = match step(&opened, taken).await {
                    Ok(result) => json!({ "step": taken, "result": result }),
                    Err(error) => json!({ "step": taken, "failed": failure(&error) }),
                };
                told.borrow_mut().push(ended);
            }
            if let Err(error) = opened.close().await {
                told.borrow_mut().push(json!({ "failed": failure(&error) }));
            }
            drop(updates);
        }
    }
    let heard = std::fs::read_to_string(heard).unwrap();
    let mut heard: Vec<Value> = heard.lines().map(|line| parse(line).unwrap()).collect();
    // A session that is ended for a setting is closed right after its turn is taken back: the agent hears it or not.
    heard.retain(|message| message["method"] != "session/cancel");
    let all = stringify(&json!({ "told": *told.borrow(), "heard": heard })).replace(&root, "<dir>");
    // A write that Orrery asks about by itself has a random id.
    let mut parts = all.split("orrery-fs-");
    let first = parts.next().unwrap().to_owned();
    parse(&parts.fold(first, |all, part| all + "orrery-fs" + &part[36..])).unwrap()
}

/// A field of the protocol that is null says as much as one that is not there, and only the TypeScript passes it
/// on. What a tool was given and gave back stays as it is.
fn without_nulls(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(without_nulls),
        Value::Object(fields) => {
            let tools = |name: &str| ["rawInput", "rawOutput"].contains(&name);
            fields.retain(|name, value| tools(name) || !value.is_null());
            for (name, value) in fields {
                if name != "_meta" && !tools(name) {
                    without_nulls(value);
                }
            }
        }
        _ => {}
    }
}

/// Where two values part first, and what each has there.
fn parting(ours: &Value, theirs: &Value, at: &str) -> Option<String> {
    match (ours, theirs) {
        (Value::Array(o), Value::Array(t)) if o.len() == t.len() => {
            let mut pairs = o.iter().zip(t).enumerate();
            pairs.find_map(|(i, (o, t))| parting(o, t, &format!("{at}[{i}]")))
        }
        (Value::Object(o), Value::Object(t)) if o.len() == t.len() && o.keys().all(|name| t.contains_key(name)) => o
            .iter()
            .find_map(|(name, o)| parting(o, &t[name], &format!("{at}.{name}"))),
        _ => (ours != theirs).then(|| format!("{at}\n  ours   {}\n  theirs {}", stringify(ours), stringify(theirs))),
    }
}

/// What an agent heard, with the answers it got after what it was asked, by the ids of its requests: it has more
/// than one under way at once, and which is answered first is a matter of speed. So it is with the answers to broken
/// messages, which have no id: what is no message is answered where it is read, and what is nearly one a step later.
fn in_order(heard: &mut Value) {
    let heard = heard.as_array_mut().unwrap();
    heard.sort_by_cached_key(|message| match (message.get("method"), &message["id"]) {
        (Some(_), _) => (false, String::new()),
        (None, Value::Null) => (true, stringify(message)),
        (None, id) => (true, stringify(id)),
    });
}

/// What differs first: a session has too much in it to show whole.
fn difference(mut ours: Value, mut theirs: Value) -> Option<String> {
    for side in [&mut ours, &mut theirs] {
        without_nulls(side);
        in_order(&mut side["heard"]);
    }
    ["told", "heard"].into_iter().find_map(|part| {
        let (ours, theirs) = (ours[part].as_array().unwrap(), theirs[part].as_array().unwrap());
        (0..ours.len().max(theirs.len())).find_map(|at| {
            let of = |list: &[Value]| list.get(at).cloned().unwrap_or_default();
            parting(&of(ours), &of(theirs), &format!("{part}[{at}]"))
        })
    })
}

/// Only the order of refusals without an id is left out of the comparison: not how many there are, nor what they say,
/// nor the order of what is asked of the agent, nor which answer is whose.
#[test]
fn a_refusal_that_is_missing_or_changed_is_a_difference() {
    let batch = json!({ "id": null, "error": { "code": -32600, "message": "Invalid request: no batches" } });
    let broken =
        |data: u32| json!({ "id": null, "error": { "code": -32600, "message": "Invalid request", "data": data } });
    let answer = |id: u32, result: &str| json!({ "id": id, "result": result });
    let asked = |method: &str| json!({ "id": 1, "method": method });
    let heard = |heard: &[&Value]| json!({ "told": [], "heard": heard });
    let differs = |ours: &[&Value], theirs: &[&Value]| difference(heard(ours), heard(theirs)).is_some();
    let (one, two) = (broken(1), broken(2));

    assert!(!differs(&[&batch, &one, &one], &[&one, &batch, &one]));
    assert!(differs(&[&batch, &one], &[&one, &batch, &one]), "one is missing");
    assert!(
        differs(&[&batch, &batch, &one], &[&one, &batch, &one]),
        "another came twice"
    );
    assert!(differs(&[&batch, &two], &[&one, &batch]), "one has other data");
    let (yes, no) = (answer(1, "yes"), answer(1, "no"));
    let (yes_to_2, no_to_2) = (answer(2, "yes"), answer(2, "no"));
    assert!(differs(&[&yes, &no_to_2], &[&no, &yes_to_2]), "the answers are swapped");
    let (new, prompt) = (asked("session/new"), asked("session/prompt"));
    assert!(
        differs(&[&prompt, &new], &[&new, &prompt]),
        "it was asked in another order"
    );
}

#[test]
fn a_guarded_session_goes_as_in_the_typescript() {
    if !orrery_vectors::recorded_here("acp/guarded") {
        return;
    }
    let recorded = orrery_vectors::load("acp/guarded.session");
    let sessions = recorded.cases().iter().map(|case| async {
        let input: Value = parse(&case.input).unwrap();
        let Answer::Output(theirs) = &case.answer else {
            panic!("{}: no answer", case.name);
        };
        let differs = difference(session(&input).await, parse(theirs).unwrap());
        differs.map(|differs| format!("{} {}: {differs}", input["product"], input["seed"]))
    });
    let differ: Vec<String> = local(join_all(sessions)).into_iter().flatten().collect();
    assert!(differ.is_empty(), "{}", differ.join("\n\n"));
}

/// Others, played by the TypeScript while the test runs (`ORRERY_ORACLE=1`); `GUARDED_SEEDS`, as `100-140`, names them.
#[test]
fn many_guarded_sessions_go_as_in_the_typescript() {
    let Some(mut oracle) = Oracle::start("acp/guarded") else {
        return;
    };
    let seeds = std::env::var("GUARDED_SEEDS").unwrap_or_else(|_| "3-6".to_owned());
    let (from, to) = seeds.split_once('-').expect("two numbers");
    let seeds: Vec<u32> = (from.parse().unwrap()..=to.parse().unwrap()).collect();
    let mut differ = Vec::new();
    for seeds in seeds.chunks(2) {
        let known: Vec<Value> = seeds
            .iter()
            .flat_map(|seed| {
                ["cline", "copilot", "opencode"].map(|product| json!({ "product": product, "seed": seed }))
            })
            .collect();
        let Answer::Output(told) = oracle.ask("together", &stringify(&Value::from(known))) else {
            panic!("no answer for {seeds:?}");
        };
        let told = parse(&told).unwrap();
        let sessions = told.as_array().unwrap().iter().map(|told| async {
            let input = &told["input"];
            let differs = difference(session(input).await, told["answer"].clone());
            differs.map(|differs| format!("{} {}: {differs}", input["product"], input["seed"]))
        });
        differ.extend(local(join_all(sessions)).into_iter().flatten());
    }
    assert!(differ.is_empty(), "{}", differ.join("\n\n"));
}
