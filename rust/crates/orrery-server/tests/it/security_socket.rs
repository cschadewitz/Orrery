//! `packages/daemon/test/security-socket.test.ts`: #328 on `/socket`. The upgrade is authenticated,
//! every notification is authorized for the principal it is about to reach, and a credential that is
//! revoked or expires while a connection is open ends that connection's authority.

use orrery_auth::principal::{Permission, PresetName, RunScope};
use orrery_auth::transport::{
    LEGACY_SOCKET_BEARER_PREFIX, LEGACY_SOCKET_PROTOCOL, SOCKET_BEARER_PREFIX, SOCKET_PROTOCOL,
};
use orrery_base::{Json, json};
use orrery_js::json::stringify;
use orrery_protocol::PROTOCOL_VERSION;
use orrery_protocol::generated::subscriptions::STEP_CHANGED;

use crate::security_harness::{Harness, assert_gate_metadata_withheld, harness, issue, issue_only};
use crate::support::{Client, refused_upgrade, run};

/// A connection of the credential `token`, which offers the protocol as every client does.
async fn connect(h: &Harness, token: &str) -> Client {
    let bearer = format!("Bearer {token}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("sec-websocket-protocol", SOCKET_PROTOCOL),
    ];
    Client::open_with(&h.daemon, &headers).await
}

/// The protocol that the daemon selects of those offered.
async fn select(h: &Harness, protocols: &[&str]) -> Option<String> {
    let offered = protocols.join(", ");
    Client::open_with(&h.daemon, &[("sec-websocket-protocol", &offered)])
        .await
        .protocol
}

/// Appends a `step.scheduled` event.
async fn schedule(h: &Harness, run_id: &str, step_run_id: &str) {
    let payload = json!({ "stepRunId": step_run_id, "nodeId": "n", "nodeType": "agent", "attempt": 1 });
    h.append("step.scheduled", run_id, payload).await;
}

fn is_step(step_run_id: &str) -> impl Fn(&Json) -> bool {
    move |message| message["params"]["stepRunId"] == json!(step_run_id)
}

fn mentions(text: &str) -> impl Fn(&Json) -> bool {
    move |message| stringify(message).contains(text)
}

/// The runs that the notifications so far are about.
fn runs_of(client: &Client) -> Vec<&str> {
    let notified = client.notifications.iter();
    notified
        .map(|message| message["params"]["runId"].as_str().unwrap())
        .collect()
}

fn all(messages: &[Json]) -> String {
    messages.iter().map(stringify).collect()
}

fn refusal(code: &str, message: &str) -> Json {
    json!({ "kind": "response", "id": 0, "ok": false, "error": { "code": code, "message": message } })
}

fn forbidden() -> Json {
    json!({ "code": "AUTH_FORBIDDEN", "message": "not permitted" })
}

mod socket_authentication {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn refuses_an_upgrade_with_no_credential_or_a_bad_one_with_the_rpc_envelope() {
        run(async {
            let h = harness().await;
            let offer = ("sec-websocket-protocol", SOCKET_PROTOCOL);
            let required = refusal("AUTH_REQUIRED", "authentication required");
            assert_eq!(refused_upgrade(&h.daemon, &[offer]).await, (401, required));
            let revoked = issue(&h.credentials, "x", PresetName::Viewer).await;
            h.credentials.revoke(&revoked.credential.id).await.unwrap();
            let invalid = (401, refusal("AUTH_INVALID", "invalid credentials"));
            for token in [revoked.token.as_str(), "orca1.nope"] {
                let bearer = format!("Bearer {token}");
                let headers = [offer, ("authorization", bearer.as_str())];
                assert_eq!(refused_upgrade(&h.daemon, &headers).await, invalid);
            }
            let offered = format!("{SOCKET_PROTOCOL}, {SOCKET_BEARER_PREFIX}{}", revoked.token);
            let headers = [("sec-websocket-protocol", offered.as_str())];
            assert_eq!(refused_upgrade(&h.daemon, &headers).await, invalid);
            let bearer = format!("Bearer {}", h.tokens.owner);
            let headers = [
                offer,
                ("authorization", bearer.as_str()),
                ("origin", "https://evil.example"),
            ];
            assert_eq!(refused_upgrade(&h.daemon, &headers).await.0, 403);
            h.close().await;
        });
    }

    #[test]
    fn accepts_a_bearer_subprotocol_from_a_header_less_client_and_never_echoes_it() {
        run(async {
            let h = harness().await;
            let bearer = format!("{SOCKET_BEARER_PREFIX}{}", h.tokens.alice);
            let chosen = select(&h, &["orrery.v1", &bearer]).await;
            assert_eq!(chosen.as_deref(), Some("orrery.v1"));
            let mut via_header = connect(&h, &h.tokens.alice).await;
            assert_eq!(via_header.protocol.as_deref(), Some("orrery.v1"));
            assert_eq!(via_header.call("runs.list", json!({})).await["ok"], json!(true));
            h.close().await;
        });
    }

    #[test]
    fn selects_and_reads_the_subprotocols_clients_from_before_the_rename_offer_never_echoing_a_token() {
        run(async {
            let h = harness().await;
            let bearer = format!("{SOCKET_BEARER_PREFIX}{}", h.tokens.alice);
            let legacy_bearer = format!("{LEGACY_SOCKET_BEARER_PREFIX}{}", h.tokens.alice);
            let chosen = select(&h, &[LEGACY_SOCKET_PROTOCOL, &legacy_bearer]).await;
            assert_eq!(chosen.as_deref(), Some(LEGACY_SOCKET_PROTOCOL));
            // A client offering both names for one token, to reach a daemon of either age.
            let both = [SOCKET_PROTOCOL, LEGACY_SOCKET_PROTOCOL, &bearer, &legacy_bearer];
            assert_eq!(select(&h, &both).await.as_deref(), Some(SOCKET_PROTOCOL));
            h.close().await;
        });
    }

    #[test]
    fn checks_the_operation_on_the_socket_too_before_its_params() {
        run(async {
            let h = harness().await;
            let mut viewer = connect(&h, &h.tokens.viewer).await;
            let answer = viewer.call("runs.cancel", json!({ "runId": 1 })).await;
            assert_eq!(answer["error"], forbidden());
            let agents = [Permission::AgentsRead];
            let agents_only = issue_only(&h.credentials, "agents-only", &agents, RunScope::All).await;
            let mut client = connect(&h, &agents_only.token).await;
            let answer = client.call("subscribe", json!({ "runId": h.runs.alice })).await;
            assert_eq!(answer["error"]["code"], json!("AUTH_FORBIDDEN"));
            h.close().await;
        });
    }
}

mod notification_authorization {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn delivers_a_store_wide_subscription_only_the_runs_its_principal_can_see() {
        run(async {
            let h = harness().await;
            let mut alice = connect(&h, &h.tokens.alice).await;
            let mut owner = connect(&h, &h.tokens.owner).await;
            for client in [&mut alice, &mut owner] {
                client.subscribe(json!({ "methods": [STEP_CHANGED] })).await;
            }
            schedule(&h, &h.runs.bob, "sr-bob").await;
            schedule(&h, &h.runs.alice, "sr-alice").await;
            alice.wait_until(is_step("sr-alice")).await;
            owner.wait_until(is_step("sr-alice")).await;
            assert_eq!(runs_of(&alice), [&h.runs.alice]);
            assert_eq!(runs_of(&owner), [&h.runs.bob, &h.runs.alice]);
            h.close().await;
        });
    }

    #[test]
    fn answers_a_subscription_to_an_invisible_run_as_it_answers_one_to_no_run_and_replays_nothing() {
        run(async {
            let h = harness().await;
            let mut alice = connect(&h, &h.tokens.alice).await;
            let (_, theirs) = alice.subscribe(json!({ "runId": h.runs.bob, "since": 0 })).await;
            let (_, nobody) = alice.subscribe(json!({ "runId": "run-guessed", "since": 0 })).await;
            assert_eq!((theirs, nobody), (0, 0));
            assert_eq!(alice.notifications, Vec::<Json>::new());
            // Live events on that run are withheld as well: a marker on alice's own run, on a stream
            // that sees it, proves the earlier event was considered and dropped.
            alice.subscribe(json!({ "runId": h.runs.alice })).await;
            schedule(&h, &h.runs.bob, "sr-bob").await;
            schedule(&h, &h.runs.alice, "sr-alice").await;
            alice.wait_until(is_step("sr-alice")).await;
            let about_bob = |message: &&Json| message["params"]["runId"] == json!(h.runs.bob);
            assert_eq!(alice.notifications.iter().find(about_bob), None);
            // The owner's replay of the same run is real.
            let mut owner = connect(&h, &h.tokens.owner).await;
            let (_, replayed) = owner.subscribe(json!({ "runId": h.runs.bob, "since": 0 })).await;
            assert!(replayed > 0);
            h.close().await;
        });
    }

    async fn withholds_input_artifact_metadata(runs: RunScope) {
        let h = harness().await;
        h.record_gate_artifact("gate-secret").await;
        let reader = issue_only(&h.credentials, "alice", &[Permission::RunsRead], runs).await;
        let mut restricted = connect(&h, &reader.token).await;
        let allowed = match runs {
            RunScope::Owned => &h.tokens.alice,
            RunScope::All => &h.tokens.owner,
        };
        let mut allowed = connect(&h, allowed).await;
        let positive = allowed.call("inputs.list", json!({})).await;
        let negative = restricted.call("inputs.list", json!({})).await;
        assert_gate_metadata_withheld(&h, runs, &positive, &negative);
        h.close().await;
    }

    #[test]
    fn withholds_input_artifact_metadata_with_owned_run_scope() {
        run(withholds_input_artifact_metadata(RunScope::Owned));
    }

    #[test]
    fn withholds_input_artifact_metadata_with_all_run_scope() {
        run(withholds_input_artifact_metadata(RunScope::All));
    }

    #[test]
    fn withholds_json_artifacts_from_socket_reads_replay_and_live_events() {
        run(async {
            let h = harness().await;
            let alice = &h.runs.alice;
            let seq = h.record_json_artifact("json-replay").await;
            let mut reader = connect(&h, &h.tokens.runs_only).await;
            let mut owner = connect(&h, &h.tokens.owner).await;
            let run = reader.call("runs.get", json!({ "runId": alice })).await;
            assert_eq!(run["result"]["artifacts"], json!([]));
            let page = json!({ "runId": alice, "after": seq - 1 });
            let page = reader.call("runs.events", page).await;
            assert_eq!(page["result"]["events"], json!([]));
            for client in [&mut reader, &mut owner] {
                let params = json!({ "runId": alice, "since": seq - 1, "methods": ["event.appended"] });
                client.call("subscribe", params).await;
            }
            assert_eq!(reader.notifications, Vec::<Json>::new());
            assert!(all(&owner.notifications).contains("json-replay"));
            h.record_json_artifact("json-live").await;
            schedule(&h, alice, "after-artifact").await;
            for client in [&mut reader, &mut owner] {
                client.wait_until(mentions("after-artifact")).await;
            }
            let read = all(&reader.frames);
            assert!(!read.contains("json-replay"));
            assert!(!read.contains("json-live"));
            assert!(!read.contains("private-json-value"));
            assert!(all(&owner.notifications).contains("json-live"));
            h.close().await;
        });
    }

    #[test]
    fn scopes_a_subscription_id_to_its_connection() {
        run(async {
            let h = harness().await;
            let mut first = connect(&h, &h.tokens.alice).await;
            let mut second = connect(&h, &h.tokens.alice).await;
            let mut bob = connect(&h, &h.tokens.bob).await;
            let (id, _) = first.subscribe(json!({ "runId": h.runs.alice })).await;
            for other in [&mut second, &mut bob] {
                let answer = other.call("unsubscribe", json!({ "subscriptionId": id })).await;
                assert_eq!(answer["result"], json!({ "stopped": false }));
            }
            schedule(&h, &h.runs.alice, "sr-still").await;
            first.wait_until(is_step("sr-still")).await;
            h.close().await;
        });
    }
}

/// #357.
mod recovery_events {
    use orrery_js::json::from_value;
    use orrery_model::OrreryEvent;
    use orrery_protocol::RunsEventsResult;
    use orrery_protocol::generated::runs::RUNS_EVENTS_RESULT_SCHEMA;
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn withholds_a_checkpoint_attempts_reused_artifacts_from_a_reader_without_artifacts_read() {
        run(async {
            let h = harness().await;
            let attempt = "run_checkpoint_attempt";
            let at = h.clock_now();
            h.ownership.record(attempt, "alice").unwrap();
            let mut reader = connect(&h, &h.tokens.runs_only).await;
            let mut owner = connect(&h, &h.tokens.owner).await;
            // Live from before the attempt exists, so its seed (seq 0) arrives as a frame.
            for client in [&mut reader, &mut owner] {
                client.call("subscribe", json!({ "methods": ["event.appended"] })).await;
            }
            let source = json!({ "runId": h.runs.alice, "stepRunId": "source-step" });
            let step = json!({
                "stepRunId": "reused-step",
                "from": source,
                "nodeId": "s",
                "nodeType": "start",
                "attempt": 1,
                "result": { "artifactIds": ["ckpt-secret-artifact"], "data": {} },
                "children": [],
                "completedAt": at,
            });
            let artifact = json!({
                "id": "ckpt-secret-artifact",
                "kind": "spec",
                "name": "spec",
                "path": "/tmp/ckpt.md",
                "mediaType": "text/markdown",
                "contentHash": "0".repeat(64),
                "size": 1,
                "version": 1,
                "producedBy": source,
                "parents": [],
                "data": {},
                "createdAt": at,
            });
            let seed = json!({
                "actor": { "principalId": "alice" },
                "workflowId": "gated",
                "workflowVersion": "1",
                "workspace": { "hostId": "local", "cwd": "/tmp" },
                "vars": {},
                "checkpoint": {
                    "runId": h.runs.alice,
                    "stepRunId": "source-step",
                    "steps": [step],
                    "artifacts": [artifact],
                    "vars": {},
                },
            });
            h.append("run.created", attempt, seed).await;
            let page = reader.call("runs.events", json!({ "runId": attempt })).await;
            assert_eq!(page["ok"], json!(true), "{page:?}");
            assert!(!mentions("ckpt-secret-artifact")(&page["result"]));
            let run = reader.call("runs.get", json!({ "runId": attempt })).await;
            assert!(!mentions("ckpt-secret-artifact")(&run["result"]));
            schedule(&h, attempt, "after-seed").await;
            for client in [&mut reader, &mut owner] {
                client.wait_until(mentions("after-seed")).await;
            }
            // The seed reached both; only the artifact reader sees what it reuses.
            assert!(all(&reader.frames).contains("reused-step"));
            assert!(!all(&reader.frames).contains("ckpt-secret-artifact"));
            assert!(all(&owner.frames).contains("ckpt-secret-artifact"));
            h.close().await;
        });
    }

    /// What a 2.0-2.4 client (the released v0.7.0 app) parses: the event union without the review.
    fn read_as_before(event: &Json) {
        assert_ne!(event["type"], json!("step.effect.reviewed"));
        from_value::<OrreryEvent>(event.clone()).unwrap();
    }

    #[test]
    fn sends_a_review_event_only_to_a_client_that_reads_protocol_2_5_events() {
        run(async {
            let h = harness().await;
            let alice = &h.runs.alice;
            let decision = json!({ "stepRunId": "made-up", "decision": "run-again" });
            let review = h.append("step.effect.reviewed", alice, decision).await;
            let mut legacy = connect(&h, &h.tokens.alice).await;
            let mut current = connect(&h, &h.tokens.alice).await;

            // History: withheld by default, cursors intact; present when the client reads 2.5.
            let page = json!({ "runId": alice, "after": review - 1 });
            let old = legacy.call("runs.events", page).await;
            let read: RunsEventsResult = RUNS_EVENTS_RESULT_SCHEMA.read(&old["result"]).unwrap();
            assert_eq!(read.events, []);
            assert_eq!(old["result"]["lastSeq"], json!(review));
            let page = json!({ "runId": alice, "after": review - 1, "protocol": PROTOCOL_VERSION });
            let now = current.call("runs.events", page).await;
            let now: RunsEventsResult = RUNS_EVENTS_RESULT_SCHEMA.read(&now["result"]).unwrap();
            let types: Vec<&str> = now.events.iter().map(|event| event.event_type().as_str()).collect();
            assert_eq!(types, ["step.effect.reviewed"]);

            // Frames: the legacy stream skips it and carries on; the current one receives it.
            let since = json!({ "runId": alice, "since": review - 1, "methods": ["event.appended"] });
            legacy.call("subscribe", since.clone()).await;
            let mut reads_it = since;
            reads_it["protocol"] = json!(PROTOCOL_VERSION);
            current.call("subscribe", reads_it).await;
            schedule(&h, alice, "after-review").await;
            for client in [&mut legacy, &mut current] {
                client.wait_until(mentions("after-review")).await;
            }
            for message in &legacy.notifications {
                if message["method"] == json!("event.appended") {
                    read_as_before(&message["params"]["event"]);
                }
            }
            assert!(!all(&legacy.frames).contains("step.effect.reviewed"));
            assert!(all(&current.frames).contains("step.effect.reviewed"));
            h.close().await;
        });
    }
}

mod credential_lifetime_on_an_open_connection {
    use std::rc::Rc;

    use orrery_auth::credentials::{CredentialStore, Expiry, IssueOptions};
    use orrery_base::FakeClock;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::security_harness::{Extra, harness_with};

    async fn refused_as(h: &Harness, token: &str) -> u16 {
        let bearer = format!("Bearer {token}");
        let headers = [
            ("authorization", bearer.as_str()),
            ("sec-websocket-protocol", SOCKET_PROTOCOL),
        ];
        refused_upgrade(&h.daemon, &headers).await.0
    }

    #[test]
    fn closes_the_connection_on_revocation_before_delivering_anything_else() {
        run(async {
            let h = harness().await;
            let mut alice = connect(&h, &h.tokens.alice).await;
            alice.subscribe(json!({ "runId": h.runs.alice })).await;
            h.credentials.revoke(&h.ids.alice).await.unwrap();
            schedule(&h, &h.runs.alice, "sr-after").await;
            assert_eq!(alice.closed().await, Some(4401));
            assert_eq!(alice.notifications, Vec::<Json>::new());
            let audited = h.audited();
            let closed = audited
                .iter()
                .find(|record| record["event"] == json!("connection.closed"));
            let closed = closed.unwrap();
            assert_eq!(closed["actor"]["principal"], json!("alice"));
            assert_eq!(closed["reason"], json!("revoked"));
            // Reconnecting with the old token is refused; a rotated one re-establishes authority and can
            // resume from a cursor.
            assert_eq!(refused_as(&h, &h.tokens.alice).await, 401);
            h.close().await;
        });
    }

    #[test]
    fn closes_an_idle_connection_when_its_credential_expires() {
        run(async {
            // 2026-10-01T00:00:00Z.
            let clock = FakeClock::at(1_790_812_800_000);
            let credentials = CredentialStore::with(None, Rc::new(clock.clone())).unwrap();
            let h = harness_with(Extra {
                credentials: Some(credentials),
                revalidate_ms: Some(10),
                ..Extra::default()
            })
            .await;
            let brief = IssueOptions {
                principal: "alice".to_owned(),
                preset: Some(PresetName::Client),
                ttl_ms: Some(60_000),
                ..IssueOptions::default()
            };
            let brief = h.credentials.issue(brief).await.unwrap();
            let mut client = connect(&h, &brief.token).await;
            assert_eq!(client.call("runs.list", json!({})).await["ok"], json!(true));
            clock.advance(120_000);
            assert_eq!(client.closed().await, Some(4401));
            h.close().await;
        });
    }

    #[test]
    fn re_establishes_current_authority_on_reconnect_not_the_old_connections() {
        run(async {
            let h = harness().await;
            let rotated = h.credentials.rotate(&h.ids.alice, Expiry::default()).await.unwrap();
            assert_eq!(refused_as(&h, &h.tokens.alice).await, 401);
            let mut again = connect(&h, &rotated.token).await;
            // Same principal, so the same runs: ownership belongs to the principal, not the credential.
            let (_, replayed) = again.subscribe(json!({ "runId": h.runs.alice, "since": 0 })).await;
            assert!(replayed > 0);
            let theirs = again.call("runs.get", json!({ "runId": h.runs.bob })).await;
            assert_eq!(theirs["ok"], json!(false));
            h.close().await;
        });
    }
}
