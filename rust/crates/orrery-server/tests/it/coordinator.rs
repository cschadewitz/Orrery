//! The coordinator as `start_daemon` mounts it. What its methods answer is tested with the model.

use std::rc::Rc;

use orrery_auth::principal::PresetName;
use orrery_base::{Json, json};
use orrery_coordinator::coordinator_model::{CoordinatorModel, StubCoordinatorModel};
use orrery_coordinator::linked_daemons::{LinkedDaemonsConfig, LinkedDaemonsOptions};
use orrery_core::features::only_features;
use orrery_model::MutationActor;
use orrery_protocol::CoordinatorThreadsOpenParams;
use orrery_server::{CoordinatorServiceSource, CoordinatorSource, DaemonHandle, DaemonOptions, start_daemon};
use orrery_store::InMemoryCoordinatorJournal;
use pretty_assertions::assert_eq;
use tokio_tungstenite::tungstenite::Message;

use crate::support::{Client, Feed, TokenAuth, hello, request, rpc_as, run, sources};

const WORKSPACE: &str = "6b1f1e0c-3a0e-4f0e-9a53-0d1f5d2f7a01";

fn journal() -> Rc<InMemoryCoordinatorJournal> {
    Rc::new(InMemoryCoordinatorJournal::in_memory(Default::default()))
}

fn stub() -> CoordinatorSource {
    CoordinatorSource::Model(Rc::new(StubCoordinatorModel::new(journal(), None, None)))
}

/// The service with one feature behind the relay: linked daemons.
fn service(config_dir: &str) -> CoordinatorSource {
    let workspace = Rc::new(|| Box::pin(async { Ok(WORKSPACE.to_owned()) }) as orrery_base::LocalBoxFuture<_>);
    let linked = LinkedDaemonsOptions::new(config_dir, Rc::new(LinkedDaemonsConfig::default), workspace);
    CoordinatorSource::Service(Box::new(CoordinatorServiceSource {
        linked_daemons: Some(linked),
        ..CoordinatorServiceSource::new(journal(), Rc::new(|| None))
    }))
}

async fn serve(auth: &TokenAuth, coordinator: Option<CoordinatorSource>) -> DaemonHandle {
    let mut sources = sources();
    sources.source = Some(Feed::new());
    let mut options = DaemonOptions::new(sources, auth.options());
    options.workspace_id = Some(WORKSPACE.to_owned());
    options.coordinator = coordinator;
    start_daemon(options).await.unwrap()
}

fn offered(answer: &Json) -> Vec<&str> {
    let methods = answer["result"]["methods"].as_array().unwrap();
    methods
        .iter()
        .filter_map(Json::as_str)
        .filter(|name| name.starts_with("coordinator."))
        .collect()
}

const READS: [&str; 5] = [
    "coordinator.threads.list",
    "coordinator.threads.get",
    "coordinator.tools.list",
    "coordinator.actions.list",
    "coordinator.mandates.list",
];

#[test]
fn is_mounted_only_while_its_flag_is_on() {
    run(async {
        let auth = TokenAuth::new();
        let token = {
            let _flag = only_features(&["coordinator"]);
            auth.token("casey", PresetName::Owner).await
        };
        let methods = async |features: &[&'static str], source| {
            let _flag = only_features(features);
            let daemon = serve(&auth, source).await;
            let answer = rpc_as(&daemon, &token, &hello(1)).await;
            daemon.close().await.unwrap();
            offered(&answer).into_iter().map(str::to_owned).collect::<Vec<_>>()
        };
        assert_eq!(methods(&[], Some(stub())).await, [""; 0]);
        assert_eq!(methods(&["coordinator"], None).await, [""; 0]);
        // This daemon does not write, so it has the reads alone.
        assert_eq!(methods(&["coordinator"], Some(stub())).await, READS);
    });
}

#[test]
fn answers_as_the_caller() {
    run(async {
        let _flag = only_features(&["coordinator"]);
        let auth = TokenAuth::new();
        let token = auth.token("casey", PresetName::Owner).await;
        let daemon = serve(&auth, Some(stub())).await;
        let list = request(1, "coordinator.threads.list", json!({}));
        let answer = rpc_as(&daemon, &token, &list).await;
        assert_eq!(answer["result"]["threads"], json!([]), "{answer:?}");
        // The grant is asked before the method answers.
        let viewer = auth.token("robin", PresetName::Viewer).await;
        let refused = rpc_as(&daemon, &viewer, &list).await;
        assert_eq!(refused["error"]["code"], json!("AUTH_FORBIDDEN"));
        daemon.close().await.unwrap();
    });
}

#[test]
fn takes_an_app_relay_on_the_connection_that_offers_it() {
    run(async {
        let _flag = only_features(&["coordinator", "coordinator-remote"]);
        let auth = TokenAuth::new();
        let token = auth.token("casey", PresetName::Owner).await;
        let config = tempfile::tempdir().unwrap();
        let daemon = serve(&auth, Some(service(config.path().to_str().unwrap()))).await;
        let answer = rpc_as(&daemon, &token, &hello(1)).await;
        let relayed = ["coordinator.relay.offer", "coordinator.relay.result"];
        let mut expected = [&relayed[..], &READS[..]].concat();
        expected.insert(6, "coordinator.daemons.list");
        assert_eq!(offered(&answer), expected);

        let target = json!({
            "workspaceId": "0b0a1f3a-51f7-4d53-8a38-1a4b7f8e2c02",
            "instanceId": "0b0a1f3a-51f7-4d53-8a38-1a4b7f8e2c03",
        });
        let offer = json!({ "target": target, "name": "Laptop" });
        // It is the connection's, so `/rpc` cannot take it.
        let refused = rpc_as(&daemon, &token, &request(2, "coordinator.relay.offer", offer.clone())).await;
        assert_eq!(refused["error"]["code"], json!("NOT_SUPPORTED"));

        let mut client = Client::open_as(&daemon, &token).await;
        let bad = client.call("coordinator.relay.offer", json!({ "name": 1 })).await;
        assert_eq!(bad["error"]["code"], json!("PROTOCOL_MESSAGE"));
        let taken = client.call("coordinator.relay.offer", offer.clone()).await;
        let relay = &taken["result"]["relay"];
        assert_eq!(relay["principalId"], json!(format!("coordinator-{WORKSPACE}")));
        // No call was sent, so no result is waited for.
        let result = json!({
            "relay": relay["daemon"],
            "call": "0b0a1f3a-51f7-4d53-8a38-1a4b7f8e2c04",
            "outcome": "ok",
            "result": {},
        });
        let result = client.call("coordinator.relay.result", result).await;
        assert_eq!(result["result"], json!({ "accepted": false }), "{result:?}");

        // Another person's connection cannot take the same daemon over until the first one is gone.
        let other = auth.token("robin", PresetName::Owner).await;
        let mut other = Client::open_as(&daemon, &other).await;
        let refused = other.call("coordinator.relay.offer", offer.clone()).await;
        assert_eq!(refused["error"]["code"], json!("COORDINATOR_INVALID"));
        client.send(Message::Close(None)).await;
        client.next().await;
        let taken = other.call("coordinator.relay.offer", offer).await;
        assert_eq!(taken["ok"], json!(true), "{taken:?}");
        daemon.close().await.unwrap();
    });
}

#[test]
fn tells_a_store_wide_subscriber_of_its_own_threads_only() {
    run(async {
        let _flag = only_features(&["coordinator"]);
        let auth = TokenAuth::new();
        let mine = auth.token("casey", PresetName::Owner).await;
        let theirs = auth.token("robin", PresetName::Owner).await;
        let model = Rc::new(StubCoordinatorModel::new(journal(), None, None));
        let daemon = serve(&auth, Some(CoordinatorSource::Model(model.clone()))).await;
        let mut casey = Client::open_as(&daemon, &mine).await;
        let mut robin = Client::open_as(&daemon, &theirs).await;
        casey.subscribe(json!({})).await;
        robin.subscribe(json!({})).await;

        for owner in ["robin", "casey"] {
            let params = CoordinatorThreadsOpenParams::default();
            let actor = MutationActor::new(owner.to_owned());
            model.open(params, Some(&actor)).await.unwrap();
        }
        let heard = casey.wait_for("coordinator.changed", 1).await;
        let threads = casey.call("coordinator.threads.list", json!({})).await["result"]["threads"].clone();
        assert_eq!(threads.as_array().unwrap().len(), 1);
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0]["threadId"], threads[0]["id"]);
        assert_eq!(heard[0]["status"], json!("open"));
        assert_eq!(robin.wait_for("coordinator.changed", 1).await.len(), 1);
        daemon.close().await.unwrap();
    });
}
