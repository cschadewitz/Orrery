//! `packages/daemon/test/container-deployment-1866.test.ts`.
//!
//! #1866 (protocol 2.160): a daemon in Orrery's server image reports `hello.deployment` as
//! `{ kind: "container", image, digest? }`, still only to a caller holding `config.read`, and leaves it
//! out for a client answered in an older minor, which parses `kind` as `managed` only.

use orrery_auth::principal::PresetName;
use orrery_base::{Json, json};
use orrery_protocol::{Deployment, HELLO_RESULT_SCHEMA, PROTOCOL_VERSION};
use orrery_server::{DaemonHandle, DaemonOptions, start_daemon};
use pretty_assertions::assert_eq;

use crate::support::{TokenAuth, request, rpc_as, run, sources};

fn container() -> Json {
    let digest = format!("sha256:{}", "0f".repeat(32));
    json!({
        "kind": "container",
        "image": format!("ghcr.io/example/orrery-server:0.9.0@{digest}"),
        "digest": digest,
    })
}

/// A daemon that runs from the image, and who may ask it.
async fn daemon(auth: &TokenAuth) -> DaemonHandle {
    let mut sources = sources();
    sources.store_dir = Some("/srv/store".to_owned());
    sources.deployment = Some(orrery_js::json::from_value::<Deployment>(container()).unwrap());
    start_daemon(DaemonOptions::new(sources, auth.options())).await.unwrap()
}

async fn hello(daemon: &DaemonHandle, token: &str, minor: i64) -> Json {
    let params = json!({ "client": "t/1", "protocol": { "major": 2, "minor": minor } });
    let mut answered = rpc_as(daemon, token, &request(7, "hello", params)).await;
    assert_eq!(answered["ok"], json!(true), "{answered}");
    answered["result"].take()
}

#[test]
fn reports_the_image_and_its_digest_to_a_current_client_holding_config_read() {
    run(async {
        let auth = TokenAuth::new();
        let daemon = daemon(&auth).await;
        let owner = auth.token("owner", PresetName::Owner).await;
        let answered = hello(&daemon, &owner, PROTOCOL_VERSION.minor).await;
        assert_eq!(answered["deployment"], container());
        let read = HELLO_RESULT_SCHEMA.safe_parse(&answered).unwrap();
        assert_eq!(read["deployment"], container());
        daemon.close().await.unwrap();
    });
}

#[test]
fn is_the_operators_like_the_stores_path() {
    run(async {
        let auth = TokenAuth::new();
        let daemon = daemon(&auth).await;
        for (principal, preset) in [("alice", PresetName::Client), ("viewer", PresetName::Viewer)] {
            let token = auth.token(principal, preset).await;
            let answered = hello(&daemon, &token, PROTOCOL_VERSION.minor).await;
            assert_eq!(answered.get("deployment"), None, "{principal}");
            assert_eq!(answered.get("storeDir"), None, "{principal}");
        }
        daemon.close().await.unwrap();
    });
}

#[test]
fn is_left_out_for_a_client_older_than_2_160_whose_hello_then_still_parses() {
    run(async {
        let auth = TokenAuth::new();
        let daemon = daemon(&auth).await;
        let owner = auth.token("owner", PresetName::Owner).await;
        // The daemon answers in its own version; the client still parses with its 2.159 schema.
        let older = hello(&daemon, &owner, 159).await;
        assert_eq!(older["protocol"], json!(PROTOCOL_VERSION));
        assert_eq!(older.get("deployment"), None);
        assert_eq!(older["storeDir"], json!("/srv/store"));
        daemon.close().await.unwrap();
    });
}
