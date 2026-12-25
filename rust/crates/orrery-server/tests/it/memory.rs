//! Project memory as `start_daemon` serves it (#1397, protocol 2.15; experimental flag
//! `project-memory`): which rows a caller is told of, and who hears `memory.changed` on a socket. What
//! the methods answer is tested with the model. From packages/daemon/test/memory-methods-1397.test.ts.
//! Synthetic credentials and ids only.

use std::rc::Rc;

use orrery_auth::principal::{Permission, PresetName};
use orrery_base::{Json, json};
use orrery_core::features::only_features;
use orrery_js::json::stringify;
use orrery_memory::{MemoryService, MemoryServiceOptions};
use orrery_protocol::generated::memory::{MEMORY_METHODS, MEMORY_READ_METHODS};
use orrery_protocol::generated::subscriptions::MEMORY_CHANGED;
use orrery_server::DaemonHandle;
use orrery_ui::memory_model::{MemoryModel, MemoryModelOptions, memory_model};
use orrery_ui::memory_people::memory_people;
use pretty_assertions::assert_eq;
use tokio_tungstenite::tungstenite::Message;

use crate::peers::{World, offered, refused, result};
use crate::support::{Client, hello, run};

const FLAG: &str = "project-memory";
const WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";

/// The model over the world's own store, for the people its credentials name.
fn model(world: &World) -> MemoryModel {
    let options = MemoryServiceOptions {
        events: world.stores.events.clone(),
        execution: world.stores.execution.clone(),
        workspace: WORKSPACE.to_owned(),
        repo: None,
        people: memory_people(Some(world.credentials.clone())),
        home: None,
        clock: None,
    };
    let service = MemoryService::new(world.stores.memory.clone().unwrap(), options).unwrap();
    memory_model(MemoryModelOptions::new(service, WORKSPACE, Rc::new(|| None)))
}

async fn serve(world: &World, control: bool, memory: Option<MemoryModel>) -> DaemonHandle {
    world.serve(control, |options| options.sources.memory = memory).await
}

/// "a --read-only daemon offers the reads only" and "without project memory the methods are unknown, as
/// before".
#[test]
fn offers_its_rows_with_the_flag_and_a_model_and_the_writes_only_with_control() {
    run(async {
        let world = World::new();
        let owner = {
            let _flag = only_features(&[FLAG]);
            world.token("laptop", PresetName::Owner).await
        };
        // As in the TypeScript, the server asks for the model and not for the flag: `orrery serve` gives it
        // none with the flag off. An owner credential issued then has no memory grants, so a daemon that
        // was given a model all the same tells it of no row and refuses every one.
        let since = {
            let _off = only_features(&[]);
            world.token("desk", PresetName::Owner).await
        };
        let _flag = only_features(&[FLAG]);
        let model = model(&world);
        let daemon = serve(&world, true, Some(model.clone())).await;
        assert_eq!(offered(&daemon, &owner, "memory.").await, MEMORY_METHODS);
        {
            let _off = only_features(&[]);
            assert_eq!(offered(&daemon, &since, "memory.").await, [""; 0]);
            for method in MEMORY_METHODS {
                assert_eq!(
                    refused(&daemon, &since, method, json!({})).await,
                    "AUTH_FORBIDDEN",
                    "{method}"
                );
            }
        }
        daemon.close().await.unwrap();

        let read_only = serve(&world, false, Some(model)).await;
        assert_eq!(offered(&read_only, &owner, "memory.").await, MEMORY_READ_METHODS);
        for method in MEMORY_METHODS
            .iter()
            .filter(|method| !MEMORY_READ_METHODS.contains(method))
        {
            assert_eq!(
                refused(&read_only, &owner, method, json!({})).await,
                "PROTOCOL_METHOD",
                "{method}"
            );
        }
        read_only.close().await.unwrap();

        let without = serve(&world, true, None).await;
        assert_eq!(offered(&without, &owner, "memory.").await, [""; 0]);
        for method in MEMORY_METHODS {
            assert_eq!(
                refused(&without, &owner, method, json!({})).await,
                "PROTOCOL_METHOD",
                "{method}"
            );
        }
        without.close().await.unwrap();
    });
}

/// The entry that a call answers.
async fn entry(daemon: &DaemonHandle, token: &str, method: &str, params: Json) -> Json {
    result(daemon, token, method, params).await["entry"].clone()
}

async fn listen(daemon: &DaemonHandle, token: &str, params: Json) -> Client {
    let mut client = Client::open_as(daemon, token).await;
    client.subscribe(params).await;
    client
}

fn names(frame: &Json) -> Vec<&str> {
    let mut names: Vec<_> = frame.as_object().unwrap().keys().map(|name| &**name).collect();
    names.sort_unstable();
    names
}

/// Nothing about memory has reached this connection: its next answer comes after all that was queued.
async fn heard_nothing(client: &mut Client) {
    client.call("hello", hello(1)["params"].clone()).await;
    assert!(!client.methods().contains(&MEMORY_CHANGED), "{:?}", client.methods());
}

/// "is pushed to a store-wide subscription, naming no entry, and only to a memory reader".
#[test]
fn is_pushed_to_a_store_wide_subscription_naming_no_entry_and_only_to_a_memory_reader() {
    run(async {
        let _flag = only_features(&[FLAG]);
        let world = World::new();
        world.created("run-one", json!({})).await;
        let owner = world.token("laptop", PresetName::Owner).await;
        let viewer = world.token("viewer", PresetName::Viewer).await;
        let daemon = serve(&world, true, Some(model(&world))).await;
        let mut heard = listen(&daemon, &owner, json!({})).await;
        let mut on_a_run = listen(&daemon, &owner, json!({ "runId": "run-one" })).await;
        let mut by_a_viewer = listen(&daemon, &viewer, json!({})).await;

        let learned = json!({ "kind": "lesson", "text": "Learned." });
        entry(&daemon, &owner, "memory.add", learned).await;
        let frames = heard.wait_for(MEMORY_CHANGED, 1).await;
        assert_eq!(names(&frames[0]), ["at", "subscriptionId"]);
        heard_nothing(&mut on_a_run).await;
        heard_nothing(&mut by_a_viewer).await;
        daemon.close().await.unwrap();
    });
}

/// "tells a shared-only reader nothing of a person's own entries, and of a shared one".
#[test]
fn tells_a_shared_only_reader_nothing_of_a_persons_own_entries_and_of_a_shared_one() {
    run(async {
        let _flag = only_features(&[FLAG]);
        let world = World::new();
        let owner = world.token("laptop", PresetName::Owner).await;
        // Holds the memory grants by name, unrestricted, but is not an owner credential: nobody.
        let both = [Permission::MemoryRead, Permission::MemoryWrite];
        let reader = world.granted("reader", &both).await;
        let daemon = serve(&world, true, Some(model(&world))).await;
        let mut by_owner = listen(&daemon, &owner, json!({})).await;
        let mut by_reader = listen(&daemon, &reader, json!({})).await;

        let mine = json!({ "kind": "preference", "text": "Mine.", "owner": "user" });
        let mine = entry(&daemon, &owner, "memory.add", mine).await;
        entry(&daemon, &owner, "memory.pin", json!({ "id": mine["id"] })).await;
        let replaced = json!({ "id": mine["id"], "kind": "preference", "text": "Still mine.", "owner": "user" });
        let replaced = entry(&daemon, &owner, "memory.supersede", replaced).await;
        result(&daemon, &owner, "memory.forget", json!({ "id": replaced["id"] })).await;
        // An add, a pin, a replacement, and a forget with its purge: five changes, all the owner's own.
        assert_eq!(by_owner.wait_for(MEMORY_CHANGED, 5).await.len(), 5);

        let shared = json!({ "kind": "convention", "text": "Shared." });
        entry(&daemon, &owner, "memory.add", shared).await;
        let own_frames = by_owner.wait_for(MEMORY_CHANGED, 6).await;
        assert_eq!(own_frames.len(), 6);
        // Frames on a connection keep their order, so the reader's first frame is the shared add: none of
        // the five before it reached them, not even as a time.
        let frames = by_reader.wait_for(MEMORY_CHANGED, 1).await;
        assert_eq!(frames.len(), 1);
        assert_eq!(names(&frames[0]), ["at", "subscriptionId"]);
        assert_eq!(frames[0]["at"], own_frames[5]["at"]);
        daemon.close().await.unwrap();
    });
}

/// Whose change it is, is asked of the credential as it is when the change lands.
#[test]
fn a_revoked_credential_hears_nothing_more() {
    run(async {
        let _flag = only_features(&[FLAG]);
        let world = World::new();
        let owner = world.token("laptop", PresetName::Owner).await;
        let other = crate::security_harness::issue(&world.credentials, "desk", PresetName::Owner).await;
        let daemon = serve(&world, true, Some(model(&world))).await;
        let mut stays = listen(&daemon, &owner, json!({})).await;
        let mut goes = listen(&daemon, &other.token, json!({})).await;
        let shared = |text: &str| json!({ "kind": "convention", "text": text });
        entry(&daemon, &owner, "memory.add", shared("Both hear of this.")).await;
        stays.wait_for(MEMORY_CHANGED, 1).await;
        goes.wait_for(MEMORY_CHANGED, 1).await;

        world.credentials.revoke(&other.credential.id).await.unwrap();
        entry(&daemon, &owner, "memory.add", shared("One hears of this.")).await;
        stays.wait_for(MEMORY_CHANGED, 2).await;
        goes.send(Message::text(stringify(&hello(1)))).await;
        assert_eq!(goes.closed().await, Some(4401));
        assert_eq!(goes.methods(), [MEMORY_CHANGED]);
        daemon.close().await.unwrap();
    });
}
