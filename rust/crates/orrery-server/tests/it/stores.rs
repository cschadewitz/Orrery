//! A daemon on loopback over the stores of the TypeScript's own tests, asked what they ask and more:
//! `rust/vectors/server/stores.rec.mjs`.

use std::rc::Rc;

use orrery_auth::MethodContext;
use orrery_base::{FakeClock, Json, json};
use orrery_core::features::feature_enabled;
use orrery_js::json::{stringify, to_value};
use orrery_protocol::generated::agent_ui::UI_CATALOG_METHODS;
use orrery_protocol::generated::file_list::FILES_LIST_METHOD;
use orrery_protocol::generated::files::FILE_METHODS;
use orrery_protocol::generated::handshake::READ_METHODS;
use orrery_reads::read_model::ReadModel;
use orrery_server::{MethodSources, dispatch, methods_for};
use orrery_store::memory_stores;
use orrery_vectors::{Answer, load};
use pretty_assertions::assert_eq;
use serde::Deserialize;

use crate::moves::{Happening, happen};
use crate::support::{hello, loopback, request, run, sources};
use crate::world::{Opening, World, bare_engine, open};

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

async fn asked(sources: MethodSources, request: &Json) -> Json {
    let table = methods_for(&Rc::new(sources));
    to_value(&dispatch(&stringify(request), &table, MethodContext::default(), None).await)
}

/// `config.get` is a read too, but it needs a folder and not a store: what a daemon will not answer, it does
/// not say it does.
#[test]
fn a_store_alone_serves_every_read_but_the_configuration() {
    run(async {
        let clock = Rc::new(FakeClock::new());
        let engine = bare_engine(memory_stores(Some(clock.clone())), clock);
        let sources = MethodSources {
            reads: Some(Rc::new(ReadModel::new(engine, None))),
            store_dir: Some("/work/orrery/.orrery".to_owned()),
            ..sources()
        };
        let told = asked(sources, &hello(1)).await["result"].clone();
        // The catalog reads of the agent's views read no store. They and the file reads come with their flags.
        let with = |flag, methods: &'static [&str]| if feature_enabled(flag) { methods } else { &[] };
        let ui = with("agent-ui", UI_CATALOG_METHODS);
        let files = with("remote-files", FILE_METHODS);
        let list = with("remote-files", &[FILES_LIST_METHOD]);
        let reads = READ_METHODS.iter().filter(|method| **method != "config.get");
        let expected = ["hello"].iter().chain(reads).chain(files).chain(list).chain(ui);
        let expected: Vec<&str> = expected.copied().collect();
        assert_eq!(told["methods"], json!(expected));
        assert_eq!(told["capabilities"], json!(["runs.read"]));
        assert_eq!(told["storeDir"], json!("/work/orrery/.orrery"));
    });
}

/// The TypeScript's test asks its table of every method, which answers `NOT_SUPPORTED` without a store. A
/// daemon of either language is given only the methods it has the parts for, so to it this one is unknown.
#[test]
fn no_store_serves_hello_alone() {
    run(async {
        assert_eq!(asked(sources(), &hello(1)).await["result"]["methods"], json!(["hello"]));
        let refused = asked(sources(), &request(2, "runs.list", json!({}))).await;
        assert_eq!(refused["ok"], json!(false));
        assert_eq!(refused["error"]["code"], json!("PROTOCOL_METHOD"));
    });
}
