//! `packages/daemon/test/socket.test.ts`.

use std::rc::Rc;

use orrery_base::{Json, json};
use orrery_protocol::{DaemonCapability, PROTOCOL_VERSION};
use orrery_server::{DaemonHandle, DaemonOptions, start_daemon};
use pretty_assertions::assert_eq;
use tokio_tungstenite::tungstenite::Message;

use crate::support::{Arrived, Client, Feed, get, hello, loopback, request, rpc, run, sources};

/// A daemon over an empty in-memory store, with the batch window closed by the test.
async fn serve(feed: &Rc<Feed>, batch_ms: Option<u64>) -> DaemonHandle {
    let mut sources = sources();
    sources.capabilities = vec![DaemonCapability::RunsRead, DaemonCapability::RunsSubscribe];
    sources.source = Some(feed.clone());
    let mut options = DaemonOptions::new(sources, loopback());
    options.batch_ms = batch_ms;
    start_daemon(options).await.unwrap()
}

fn scheduled(step_run_id: &str, node_id: &str) -> Json {
    json!({ "stepRunId": step_run_id, "nodeId": node_id, "nodeType": "agent", "attempt": 1 })
}

fn completed(step_run_id: &str) -> Json {
    json!({ "stepRunId": step_run_id, "result": { "artifactIds": [], "data": {} } })
}

fn seqs(params: &[Json]) -> Vec<i64> {
    params.iter().map(|params| params["seq"].as_i64().unwrap()).collect()
}

#[test]
fn fans_one_run_out_to_every_client_subscribed_to_it_in_order() {
    run(async {
        let feed = Feed::new();
        let daemon = serve(&feed, None).await;
        let mut clients = [Client::open(&daemon).await, Client::open(&daemon).await];
        for client in &mut clients {
            client
                .subscribe(json!({ "runId": "run-1", "methods": ["step.changed"] }))
                .await;
        }

        feed.append("step.scheduled", "run-1", scheduled("sr-1", "plan")).await;
        let started = json!({ "stepRunId": "sr-1", "inputArtifactIds": [] });
        feed.append("step.started", "run-1", started).await;
        let waiting = json!({ "stepRunId": "sr-1", "on": "human-input" });
        feed.append("step.waiting", "run-1", waiting).await;
        // Another run, and a run-scoped subscription must not see it.
        feed.append("step.scheduled", "run-2", scheduled("sr-9", "other")).await;

        for client in &mut clients {
            let seen = client.wait_for("step.changed", 3).await;
            let statuses: Vec<_> = seen.iter().map(|params| params["status"].clone()).collect();
            assert_eq!(seqs(&seen), [0, 1, 2]);
            assert_eq!(statuses, [json!("blocked"), json!("running"), json!("waiting")]);
            assert!(seen.iter().all(|params| params["runId"] == json!("run-1")));
            assert_eq!(client.methods(), ["step.changed"; 3]);
        }
        daemon.close().await.unwrap();
    });
}

/// Not in the TypeScript tests, where promises that resolve together go on in order by themselves.
#[test]
fn tells_the_subscriptions_of_one_client_in_the_order_in_which_they_began() {
    run(async {
        let feed = Feed::new();
        let daemon = serve(&feed, None).await;
        let mut client = Client::open(&daemon).await;
        let mut ids = Vec::new();
        for _ in 0..3 {
            ids.push(json!(client.subscribe(json!({ "runId": "run-1" })).await.0));
        }

        for step in ["sr-1", "sr-2"] {
            feed.append("step.scheduled", "run-1", scheduled(step, "plan")).await;
        }

        let seen = client.wait_for("event.appended", 6).await;
        let told: Vec<_> = seen
            .iter()
            .map(|params| (params["seq"].as_i64().unwrap(), params["subscriptionId"].clone()))
            .collect();
        let in_order = [0, 1].map(|seq| ids.iter().map(move |id| (seq, id.clone())));
        assert_eq!(told, in_order.into_iter().flatten().collect::<Vec<_>>());
        daemon.close().await.unwrap();
    });
}

#[test]
fn resumes_from_a_cursor() {
    run(async {
        let feed = Feed::new();
        let daemon = serve(&feed, None).await;
        let mut first = Client::open(&daemon).await;
        first
            .subscribe(json!({ "runId": "run-1", "methods": ["step.changed"] }))
            .await;
        feed.append("step.scheduled", "run-1", scheduled("sr-1", "plan")).await;
        let started = |step: &str| json!({ "stepRunId": step, "inputArtifactIds": [] });
        feed.append("step.started", "run-1", started("sr-1")).await;
        let seen = first.wait_for("step.changed", 2).await;
        assert_eq!(seqs(&seen), [0, 1]);

        // The blip: the socket goes, and the run keeps moving while nobody is listening.
        drop(first);
        feed.append("step.completed", "run-1", completed("sr-1")).await;
        feed.append("step.scheduled", "run-1", scheduled("sr-2", "build")).await;

        let mut resumed = Client::open(&daemon).await;
        let params = json!({ "runId": "run-1", "since": 1, "methods": ["step.changed"] });
        let (_, replayed) = resumed.subscribe(params).await;
        assert_eq!(replayed, 2);
        // The frames came before the answer that counts them.
        assert_eq!(resumed.notifications.len(), 2);
        // Live again from where the replay stopped, with no repeat of seq 2 or 3.
        feed.append("step.started", "run-1", started("sr-2")).await;
        let after = resumed.wait_for("step.changed", 3).await;
        assert_eq!(seqs(&after), [2, 3, 4]);
        daemon.close().await.unwrap();
    });
}

#[test]
fn sends_the_raw_log_too_minus_the_agent_output_the_batch_already_carries() {
    run(async {
        let feed = Feed::new();
        let daemon = serve(&feed, None).await;
        let mut client = Client::open(&daemon).await;
        client.subscribe(json!({ "runId": "run-1" })).await;
        let options = json!([{ "id": "yes", "label": "yes" }, { "id": "no", "label": "no" }]);
        let asked = json!({
            "stepRunId": "sr-1",
            "requestId": "hi-1",
            "kind": "decision",
            "question": "ship?",
            "options": options,
            "context": {},
        });
        feed.append("human.requested", "run-1", asked).await;
        client.wait_for("event.appended", 1).await;
        let opened = &client.wait_for("input.opened", 1).await[0];
        // The whole `GateOption` travels as of protocol 1.4, not the ids it used to carry.
        assert_eq!(opened["requestId"], json!("hi-1"));
        assert_eq!(opened["kind"], json!("decision"));
        assert_eq!(opened["options"], options);
        assert_eq!(opened["seq"], json!(0));
        // A workflow gate is nobody's agent, so the field is absent rather than empty (#248).
        assert_eq!(opened.get("agent"), None);
        // The folded notification first, the raw one second: a client watching only the folded stream is
        // never behind one watching both.
        assert_eq!(client.methods(), ["input.opened", "event.appended"]);
        daemon.close().await.unwrap();
    });
}

#[test]
fn names_the_agent_a_permission_ask_is_holding_open() {
    run(async {
        let feed = Feed::new();
        let daemon = serve(&feed, None).await;
        let mut client = Client::open(&daemon).await;
        client.subscribe(json!({ "runId": "run-1" })).await;
        let asked = json!({
            "stepRunId": "sr-1",
            "requestId": "hi-perm",
            "kind": "permission",
            "question": "Run `rm -rf build`?",
            "options": [{ "id": "allow", "label": "Allow" }],
            "agent": { "id": "builder", "hostId": "build-box" },
            "context": {},
        });
        feed.append("human.requested", "run-1", asked).await;
        let opened = &client.wait_for("input.opened", 1).await[0];
        assert_eq!(opened["requestId"], json!("hi-perm"));
        // Straight off the event (#248). `hostType` is configuration and is resolved on `inputs.list`,
        // not pushed.
        assert_eq!(opened["agent"], json!({ "id": "builder", "hostId": "build-box" }));
        daemon.close().await.unwrap();
    });
}

fn said(text: &str) -> Json {
    let update = json!({ "kind": "agent_message_chunk", "text": text });
    json!({ "stepRunId": "sr-1", "sessionId": "s-1", "update": update })
}

#[test]
fn coalesces_agent_output_into_one_notification_per_step_per_window() {
    run(async {
        let feed = Feed::new();
        let daemon = serve(&feed, Some(20)).await;
        let mut client = Client::open(&daemon).await;
        client
            .subscribe(json!({ "runId": "run-1", "methods": ["agent.update"] }))
            .await;
        for text in ["one", "two", "three"] {
            feed.append("agent.update", "run-1", said(text)).await;
        }
        let batch = &client.wait_for("agent.update", 1).await[0];
        assert_eq!(batch["stepRunId"], json!("sr-1"));
        assert_eq!(batch["sessionId"], json!("s-1"));
        assert_eq!(batch["fromSeq"], json!(0));
        assert_eq!(batch["seq"], json!(2));
        let updates = batch["updates"].as_array().unwrap();
        let texts: Vec<_> = updates.iter().map(|update| update["text"].as_str().unwrap()).collect();
        assert_eq!(texts, ["one", "two", "three"]);
        daemon.close().await.unwrap();
    });
}

#[test]
fn flushes_a_held_batch_before_the_transition_that_follows_it() {
    run(async {
        let feed = Feed::new();
        // A window long enough that only the flush-on-transition rule can close it in time.
        let daemon = serve(&feed, Some(5_000)).await;
        let mut client = Client::open(&daemon).await;
        client
            .subscribe(json!({ "runId": "run-1", "methods": ["agent.update", "step.changed"] }))
            .await;
        feed.append("agent.update", "run-1", said("working")).await;
        feed.append("step.completed", "run-1", completed("sr-1")).await;
        client.wait_for("step.changed", 1).await;
        assert_eq!(client.methods(), ["agent.update", "step.changed"]);
        daemon.close().await.unwrap();
    });
}

#[test]
fn stops_on_unsubscribe_and_unsubscribing_twice_is_not_an_error() {
    run(async {
        let feed = Feed::new();
        let daemon = serve(&feed, None).await;
        let mut client = Client::open(&daemon).await;
        let (id, _) = client
            .subscribe(json!({ "runId": "run-1", "methods": ["run.changed"] }))
            .await;
        feed.append("run.started", "run-1", json!({})).await;
        client.wait_for("run.changed", 1).await;

        let named = json!({ "subscriptionId": id });
        let stopped = client.call("unsubscribe", named.clone()).await;
        assert_eq!(stopped["result"], json!({ "stopped": true }));
        feed.append("run.completed", "run-1", json!({ "outcome": "success" }))
            .await;
        // Round-trip a request so anything the daemon would have pushed has been and gone.
        let hello = json!({ "client": "t/1", "protocol": PROTOCOL_VERSION });
        assert_eq!(client.call("hello", hello).await["ok"], json!(true));
        assert_eq!(client.notifications.len(), 1);
        let again = client.call("unsubscribe", named).await;
        assert_eq!(again["result"], json!({ "stopped": false }));
        daemon.close().await.unwrap();
    });
}

#[test]
fn answers_the_ordinary_methods_over_the_socket_too() {
    run(async {
        let feed = Feed::new();
        let daemon = serve(&feed, None).await;
        let mut client = Client::open(&daemon).await;
        let hello = json!({ "client": "t/1", "protocol": PROTOCOL_VERSION });
        let answer = client.call("hello", hello).await;
        assert_eq!(answer["result"]["capabilities"], json!(["runs.read", "runs.subscribe"]));
        for (method, params, code, message) in [
            (
                "subscribe",
                json!({ "since": 1 }),
                "PROTOCOL_MESSAGE",
                "invalid params for 'subscribe'",
            ),
            (
                "unsubscribe",
                json!({}),
                "PROTOCOL_MESSAGE",
                "invalid params for 'unsubscribe'",
            ),
            ("runs.nope", json!({}), "PROTOCOL_METHOD", "unknown method 'runs.nope'"),
        ] {
            let answer = client.call(method, params).await;
            assert_eq!(answer["error"], json!({ "code": code, "message": message }));
        }
        for (text, message) in [
            ("{", "not a protocol message"),
            (
                r#"{"kind":"notification","method":"x"}"#,
                "expected a request, got a notification",
            ),
        ] {
            client.send(Message::text(text)).await;
            let answer = client.response().await;
            assert_eq!(answer["id"], json!(0));
            assert_eq!(
                answer["error"],
                json!({ "code": "PROTOCOL_MESSAGE", "message": message })
            );
        }
        daemon.close().await.unwrap();
    });
}

#[test]
fn closes_the_connection_of_a_peer_that_breaks_the_protocol() {
    run(async {
        let feed = Feed::new();
        let daemon = serve(&feed, None).await;
        let mut client = Client::open(&daemon).await;
        let frame = tokio_tungstenite::tungstenite::protocol::frame::Frame::message(
            vec![0xff, 0xfe],
            tokio_tungstenite::tungstenite::protocol::frame::coding::OpCode::Data(
                tokio_tungstenite::tungstenite::protocol::frame::coding::Data::Text,
            ),
            true,
        );
        client.send(Message::Frame(frame)).await;
        let Arrived::Closed(Some((code, reason))) = client.next().await else {
            panic!("it was not closed with a reason");
        };
        assert_eq!((code, reason.as_str()), (1007, ""));
        daemon.close().await.unwrap();
    });
}

#[test]
fn http_is_unchanged_by_the_socket() {
    run(async {
        let feed = Feed::new();
        let daemon = serve(&feed, None).await;
        let answer = rpc(&daemon, &hello(1)).await;
        // The subscription methods are advertised: they exist, they just need a connection.
        assert_eq!(
            answer["result"]["methods"],
            json!(["hello", "subscribe", "unsubscribe", "maintenance"])
        );
        assert_eq!(get(&daemon, "/health").await.status, 200);

        // Refused over /rpc with NOT_SUPPORTED rather than "unknown method".
        let answer = rpc(&daemon, &request(1, "subscribe", json!({ "runId": "run-1" }))).await;
        assert_eq!(
            answer["error"],
            json!({
                "code": "NOT_SUPPORTED",
                "message": "'subscribe' needs a connection to push on: call it over the WebSocket endpoint",
                "details": { "method": "subscribe" },
            })
        );
        daemon.close().await.unwrap();
    });
}

#[test]
fn has_no_socket_and_no_subscription_methods_without_a_source() {
    run(async {
        let daemon = start_daemon(DaemonOptions::new(sources(), loopback())).await.unwrap();
        assert_eq!(daemon.socket_url, None);
        let answer = rpc(&daemon, &hello(1)).await;
        assert_eq!(answer["result"]["methods"], json!(["hello", "maintenance"]));
        daemon.close().await.unwrap();
    });
}
