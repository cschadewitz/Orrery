//! The same workflows over stores in files, where each call of a run is made by a process of its own, of
//! this engine or of the TypeScript one: rust/conformance/workflows-handover.mjs has the calls, and this
//! program makes those that fall to Rust.

use std::io::{BufRead as _, Write as _};

use orrery_base::{Json, json};
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::recovery::needs_effect_review;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _};
use orrery_store::{Stores, file_stores, memory_stores};
use orrery_store_format::sqlite::stores::{SqliteStoresOptions, sqlite_stores};
use orrery_testkit::local;

use crate::{Home, Installation, features_of, status};

fn opened(home: &Home, dir: &str, backend: &str) -> Stores {
    let clock = Some(home.clock.clone());
    let mut stores = match backend {
        "sqlite" => {
            let options = SqliteStoresOptions {
                clock: clock.clone(),
                ..SqliteStoresOptions::default()
            };
            sqlite_stores(dir, options).unwrap()
        }
        _ => file_stores(dir, clock.clone(), None).unwrap(),
    };
    // Whoever held a lease has died, or has ended.
    stores.leases = memory_stores(clock).leases;
    stores
}

/// One call, with nothing but the files and what the agents were left with.
async fn answer(request: &Json) -> Json {
    let input = &request["input"];
    let _on = features_of(input);
    let home = Home::of(input);
    if let Some(agents) = &home.agents {
        if let Some(state) = request.get("agents") {
            agents.go_on(state);
        }
        if let Some(run_id) = request["runId"].as_str() {
            agents.main.replace(run_id.to_owned());
        }
    }
    let stores = opened(
        &home,
        request["dir"].as_str().unwrap(),
        request["backend"].as_str().unwrap(),
    );
    let mut here = Installation::new(home, stores, input);
    let call = request["call"].as_array().unwrap();
    let text = |at: usize| call.get(at).and_then(Json::as_str);
    let id = text(1).unwrap_or_default();
    let mut value = Json::Null;
    match text(0).unwrap() {
        "start" => value = json!(here.start(input).await),
        "run" => here.run(id).await,
        "resume" => here.resume(id).await,
        "answer" => here.answer(id, text(2).unwrap().to_owned()).await,
        "review" => here.review(id, text(2).unwrap()).await,
        "recover" => value = json!(here.recover(id, text(2).map(str::to_owned)).await),
        "runs" => value = json!(here.stores.events.list_runs().await.unwrap()),
        "story" => {
            let mut states = Vec::new();
            for id in here.family(id).await {
                states.push(to_value(&here.orchestrator.get_state(&id).await.unwrap()));
            }
            let runs = here.story(id).await;
            let limits = here.limits(id).await;
            value = json!({ "bodies": here.bodies(&runs).await, "limits": limits, "runs": runs, "states": states });
        }
        "look" => value = look(&here, id).await,
        other => panic!("no call '{other}'"),
    }
    let mut told = json!({ "value": value });
    if let Some(said) = here.steps.first() {
        told["said"] = said.clone();
    }
    if let Some(death) = &here.death {
        told["left"] = json!({ "at": death.left.get(), "kept": death.kept });
    }
    if let Some(agents) = &here.home.agents {
        told["agents"] = agents.state();
        told["heard"] = json!(*agents.heard.borrow());
    }
    if let Some(close) = &here.stores.close {
        close();
    }
    told
}

/// What decides how a run goes on.
async fn look(here: &Installation, run_id: &str) -> Json {
    let state = here.orchestrator.get_state(run_id).await.unwrap();
    let asked = here.orchestrator.pending_inputs(None, None).await.unwrap();
    let mut doubts = Vec::new();
    for id in here.family(run_id).await {
        let run = here.orchestrator.get_state(&id).await.unwrap();
        let steps = run.step_order.iter().map(|id| &run.steps[id]);
        doubts.extend(
            steps
                .filter(|step| needs_effect_review(step))
                .map(|step| json!([id, step.id])),
        );
    }
    let asked = asked
        .first()
        .map(|asked| json!({ "id": asked.id, "options": to_value(&asked.options) }));
    let mut look = json!({ "status": status(&state), "stepOrder": state.step_order, "doubts": doubts });
    if let Some(asked) = asked {
        look["asked"] = asked;
    }
    look
}

/// `MADE_UP_RELAY=1` makes a program of this test: a call in each line that it reads, and its answer in a line
/// that begins with `@@`.
#[test]
fn plays_the_calls_it_is_given() {
    if std::env::var_os("MADE_UP_RELAY").is_none() {
        return;
    }
    for line in std::io::stdin().lock().lines() {
        let request = parse(&line.unwrap()).unwrap();
        let told = local(answer(&request));
        let mut out = std::io::stdout().lock();
        writeln!(out, "\n@@{}", stringify(&told)).unwrap();
        out.flush().unwrap();
    }
}
