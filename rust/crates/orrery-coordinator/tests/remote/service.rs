//! What a coordinator's daemon offers over the wire, and to whom: "the relay over the wire" of
//! packages/daemon/test/coordinator-relay-1903.test.ts, and "coordinator.daemons.list and list_daemons"
//! of packages/daemon/test/coordinator-linked-daemons-1898.test.ts.

use std::rc::Rc;

use futures_util::{SinkExt, StreamExt};
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::principal::PresetName;
use orrery_base::{Json, json};
use orrery_coordinator::linked_daemons::{LinkedDaemonsConfig, LinkedDaemonsOptions};
use orrery_js::json::{parse, stringify};
use orrery_model::features::only_features;
use orrery_protocol::{OperatorTarget, PROTOCOL_VERSION};
use orrery_server::{CoordinatorSection, CoordinatorServiceSource, CoordinatorSource, DaemonHandle};
use orrery_store::InMemoryCoordinatorJournal;
use orrery_sys::crypto::random_uuid;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::app::{OWNER, WORKSPACE};
use crate::daemon::{Answer, Served, answer_of, code, post, random_target, request, serve};
use crate::remote_on;
use crate::support::service_config;

/// The coordinator's daemon, with the coordinator service and no dialled link.
struct Coordinator {
    daemon: DaemonHandle,
    owner: String,
    viewer: String,
}

async fn coordinator() -> Coordinator {
    let credentials = Rc::new(CredentialStore::in_memory().unwrap());
    let issue = async |principal: &str, preset| {
        let options = IssueOptions {
            principal: principal.to_owned(),
            preset: Some(preset),
            ..IssueOptions::default()
        };
        credentials.issue(options).await.unwrap().token
    };
    let owner = issue(OWNER, PresetName::Owner).await;
    let viewer = issue("viewer", PresetName::Viewer).await;
    let linked = LinkedDaemonsOptions::new(
        "/nonexistent",
        Rc::new(LinkedDaemonsConfig::default),
        Rc::new(|| Box::pin(async { Ok(WORKSPACE.to_owned()) })),
    );
    let section = || {
        Some(CoordinatorSection {
            service: service_config(),
            approvals: None,
        })
    };
    let journal = Rc::new(InMemoryCoordinatorJournal::in_memory(Default::default()));
    let service = CoordinatorServiceSource {
        linked_daemons: Some(linked),
        ..CoordinatorServiceSource::new(journal, Rc::new(section))
    };
    let daemon = serve(Served {
        version: "test",
        capabilities: Vec::new(),
        identity: OperatorTarget {
            workspace_id: WORKSPACE.to_owned(),
            instance_id: random_uuid(),
        },
        credentials: &credentials,
        coordinator: Some(CoordinatorSource::Service(Box::new(service))),
    })
    .await;
    Coordinator { daemon, owner, viewer }
}

impl Coordinator {
    async fn call(&self, token: &str, method: &str, params: Json) -> Answer {
        answer_of(post(&self.daemon, token, &request(method, params)).await.1)
    }

    /// Whether `hello` lists each method to the owner.
    async fn offers<const N: usize>(&self, methods: [&str; N]) -> [bool; N] {
        let params = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
        let hello = self.call(&self.owner, "hello", params).await.unwrap();
        let offered = hello["methods"].as_array().unwrap();
        methods.map(|method| offered.contains(&json!(method)))
    }
}

/// One request on a socket of its own.
async fn ask(daemon: &DaemonHandle, token: &str, method: &str, params: Json) -> Answer {
    let mut upgrade = daemon.socket_url.clone().unwrap().into_client_request().unwrap();
    let headers = upgrade.headers_mut();
    headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
    headers.insert("sec-websocket-protocol", "orrery.v1".parse().unwrap());
    let stream = TcpStream::connect((daemon.host.as_str(), daemon.port)).await.unwrap();
    let (mut socket, _) = tokio_tungstenite::client_async(upgrade, stream).await.unwrap();
    let frame = Message::text(stringify(&request(method, params)));
    socket.send(frame).await.unwrap();
    let answer = socket.next().await.unwrap().unwrap();
    answer_of(parse(answer.to_text().unwrap()).unwrap())
}

const REMOTE: [&str; 3] = [
    "coordinator.relay.offer",
    "coordinator.relay.result",
    "coordinator.daemons.list",
];

#[test]
fn an_offer_is_refused_to_a_credential_without_coordinator_use() {
    local(async {
        let _on = remote_on();
        let d = coordinator().await;
        assert_eq!(d.offers(REMOTE).await, [true, true, true]);
        let offer = json!({ "target": random_target(), "name": "Laptop" });
        let refused = ask(&d.daemon, &d.viewer, "coordinator.relay.offer", offer).await;
        assert!(code(&refused).starts_with("AUTH_"), "{refused:?}");
    });
}

#[test]
fn relays_and_the_list_of_daemons_are_not_offered_with_the_flag_off() {
    local(async {
        let _off = only_features(&[]);
        let d = coordinator().await;
        assert_eq!(d.offers(REMOTE).await, [false, false, false]);
        let listed = d.call(&d.owner, "coordinator.daemons.list", json!({})).await;
        assert!(listed.is_err());
    });
}
