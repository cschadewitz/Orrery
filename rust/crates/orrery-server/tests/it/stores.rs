//! A daemon on loopback over the stores of the TypeScript's own tests, asked what they ask and more:
//! `rust/vectors/server/stores.rec.mjs`.

use orrery_base::{Json, json};
use orrery_js::json::stringify;
use orrery_vectors::{Answer, load};
use serde::Deserialize;

use crate::moves::{Happening, happen};
use crate::support::{loopback, run};
use crate::world::{Opening, World, open};

#[derive(Deserialize)]
struct Script {
    store: String,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Step {
    /// A method, with params or without any.
    Call(Vec<Json>),
    Happens(Box<Happening>),
}

#[test]
fn answers_over_the_stores_of_the_typescripts_tests_as_it_does() {
    let worlds = load("server/stores.worlds");
    load("server/stores.scripts").check_values(|case| {
        let script: Script = case.input();
        let world = worlds.cases().iter().find(|world| world.name == script.store);
        let world: World = world.unwrap().answer.output();
        run(async {
            let opening = Opening {
                auth: Some(Box::new(|_| loopback())),
                ..Opening::default()
            };
            let opened = open(&world, "owner", opening).await;
            let mut told = Vec::new();
            for step in script.steps {
                match step {
                    Step::Call(call) => {
                        let method = call[0].as_str().unwrap();
                        told.push(opened.call_as(None, method, call.get(1)).await);
                    }
                    Step::Happens(what) => happen(&opened, *what),
                }
            }
            opened.close().await;
            Answer::Output(stringify(&json!(told)))
        })
    });
}
