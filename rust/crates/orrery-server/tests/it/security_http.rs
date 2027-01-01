//! `packages/daemon/test/security-http.test.ts`: #328 over `/rpc`. Authentication refusals, the
//! permission matrix at work, resource isolation between principals, gate decisions and the audit trail.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use http::Method;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::principal::{PresetName, RunScope};
use orrery_base::{Clock, FakeClock, Json, Result, Subscription, json};
use orrery_js::json::{parse, stringify, to_value};
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_model::{OrreryEvent, OrreryEventInput, OrreryEventType, RunStatus};
use orrery_protocol::PROTOCOL_VERSION;
use orrery_store::{EventFilter, EventJournal, EventListener, EventObservations, EventRange, EventStore, EventSync};
use orrery_testkit::until;
use pretty_assertions::assert_eq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::security_harness::{Extra, Harness, deployment, gate_of, harness, harness_with, issue};
use crate::support::{fetch, fetch_over, get, request, run};

fn invalid() -> Json {
    refused("AUTH_INVALID", "invalid credentials")
}

/// The envelope of a request that is refused before its body is read.
fn refused(code: &str, message: &str) -> Json {
    json!({ "kind": "response", "id": 0, "ok": false, "error": { "code": code, "message": message } })
}

fn forbidden() -> Json {
    json!({ "code": "AUTH_FORBIDDEN", "message": "not permitted" })
}

/// Two refusals that differ in the id they were asked for and in nothing else.
#[track_caller]
fn assert_same_but_for_the_id(one: (&Json, &str), other: (&Json, &str)) {
    let without = |(answer, id): (&Json, &str)| {
        assert_eq!(answer["ok"], json!(false));
        stringify(&answer["error"]).replace(id, "ID")
    };
    assert_eq!(without(one), without(other));
}

mod authentication_on_rpc {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn asks_for_a_credential_when_none_is_sent_before_reading_the_body() {
        run(async {
            let h = harness().await;
            let answered = h.send(None, "runs.list", json!({}), &[]).await;
            assert_eq!(answered.status, 401);
            assert_eq!(answered.headers["www-authenticate"], "Bearer realm=\"orrery\"");
            assert_eq!(answered.json(), refused("AUTH_REQUIRED", "authentication required"));
            h.close().await;
        });
    }

    #[test]
    fn answers_malformed_unknown_wrong_expired_and_revoked_credentials_identically() {
        run(async {
            let h = harness().await;
            let mut parts = h.tokens.alice.split('.').skip(1);
            let (id, secret) = (parts.next().unwrap(), parts.next().unwrap());
            let late = IssueOptions {
                principal: "late".to_owned(),
                preset: Some(PresetName::Viewer),
                ttl_ms: Some(-1),
                ..IssueOptions::default()
            };
            let expired = h.credentials.issue(late).await.unwrap().token;
            let revoked = issue(&h.credentials, "gone", PresetName::Viewer).await;
            h.credentials.revoke(&revoked.credential.id).await.unwrap();
            let presented = [
                "not-a-token".to_owned(),
                format!("orca1.{}.{secret}", "A".repeat(12)),
                format!("orca1.{id}.{}", "B".repeat(43)),
                expired,
                revoked.token,
            ];
            for token in presented {
                let answered = h.send(Some(&token), "runs.list", json!({}), &[]).await;
                assert_eq!(answered.status, 401);
                assert_eq!(answered.json(), invalid());
            }
            let basic = format!("Basic {}", h.tokens.alice);
            let headers = [("authorization", basic.as_str())];
            let answered = h.send(None, "runs.list", json!({}), &headers).await;
            assert_eq!(answered.json(), invalid());
            // The reasons differ in the audit log, and only there.
            let audited = h.audited();
            let denied = audited.iter().filter(|record| record["event"] == json!("authn.denied"));
            let reasons: Vec<&str> = denied.map(|record| record["reason"].as_str().unwrap()).collect();
            assert_eq!(
                reasons,
                ["malformed", "unknown", "mismatch", "expired", "revoked", "malformed"]
            );
            h.close().await;
        });
    }

    #[test]
    fn has_no_side_effects_for_a_refused_call() {
        run(async {
            let h = harness().await;
            let revoked = issue(&h.credentials, "alice", PresetName::Client).await;
            h.credentials.revoke(&revoked.credential.id).await.unwrap();
            let params = json!({ "runId": h.runs.alice });
            assert_eq!(h.rpc(&revoked.token, "runs.cancel", params).await, invalid());
            assert_eq!(h.status_of(&h.runs.alice).await, RunStatus::Paused);
            h.close().await;
        });
    }

    /// The credential store's clock, which tells whether a credential was checked against it.
    struct Watched {
        time: FakeClock,
        asked: Cell<bool>,
    }

    impl Clock for Watched {
        fn now(&self) -> i64 {
            self.asked.set(true);
            self.time.now()
        }
    }

    enum Change {
        Revoked,
        Expired,
        ReducedGrants,
    }

    /// Sends a cancel whose body stops after ten bytes, changes the credential once the daemon has
    /// authenticated the headers with it, and sends the rest.
    async fn refreshes_authority_after_a_pending_body(change: Change) {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("credentials.json");
        let clock = Rc::new(Watched {
            time: FakeClock::new(),
            asked: Cell::new(false),
        });
        let credentials = CredentialStore::with(Some(file.clone()), clock.clone()).unwrap();
        let h = harness_with(Extra {
            credentials: Some(credentials),
            ..Extra::default()
        })
        .await;
        let brief = IssueOptions {
            principal: "alice".to_owned(),
            preset: Some(PresetName::Client),
            ttl_ms: Some(60_000),
            ..IssueOptions::default()
        };
        let issued = h.credentials.issue(brief).await.unwrap();
        let id = &issued.credential.id;

        let body = stringify(&request(9, "runs.cancel", json!({ "runId": h.runs.alice })));
        let (first, rest) = body.split_at(10);
        let head = format!(
            "POST /rpc HTTP/1.1\r\nhost: {}:{}\r\nauthorization: Bearer {}\r\ncontent-length: {}\r\nconnection: \
             close\r\n\r\n",
            h.daemon.host,
            h.daemon.port,
            issued.token,
            body.len()
        );
        let mut stream = TcpStream::connect((h.daemon.host.as_str(), h.daemon.port))
            .await
            .unwrap();
        clock.asked.set(false);
        stream.write_all(format!("{head}{first}").as_bytes()).await.unwrap();
        until(|| clock.asked.get()).await;
        match change {
            Change::Revoked => {
                h.credentials.revoke(id).await.unwrap();
            }
            Change::Expired => clock.time.advance(120_000),
            Change::ReducedGrants => {
                let mut stored = parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
                let records = stored["credentials"].as_array_mut().unwrap();
                let record = records.iter_mut().find(|record| record["id"] == json!(id)).unwrap();
                record["permissions"] = json!(["runs.read"]);
                std::fs::write(&file, stringify(&stored)).unwrap();
            }
        }
        stream.write_all(rest.as_bytes()).await.unwrap();
        let mut answered = String::new();
        stream.read_to_string(&mut answered).await.unwrap();
        let (head, answer) = answered.split_once("\r\n\r\n").unwrap();
        let answer = parse(answer).unwrap();
        match change {
            Change::ReducedGrants => {
                assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
                assert_eq!(answer["id"], json!(9));
                assert_eq!(answer["error"]["code"], json!("AUTH_FORBIDDEN"));
            }
            Change::Revoked | Change::Expired => {
                assert!(head.starts_with("HTTP/1.1 401 "), "{head}");
                assert_eq!(answer, invalid());
            }
        }
        assert_eq!(h.status_of(&h.runs.alice).await, RunStatus::Paused);
        h.close().await;
    }

    #[test]
    fn refreshes_revoked_authority_after_a_pending_body() {
        run(refreshes_authority_after_a_pending_body(Change::Revoked));
    }

    #[test]
    fn refreshes_expired_authority_after_a_pending_body() {
        run(refreshes_authority_after_a_pending_body(Change::Expired));
    }

    #[test]
    fn refreshes_reduced_grants_authority_after_a_pending_body() {
        run(refreshes_authority_after_a_pending_body(Change::ReducedGrants));
    }

    #[test]
    fn refuses_a_credential_in_the_url_and_never_records_it() {
        run(async {
            let h = harness().await;
            let path = format!("/rpc?access_token={}", h.tokens.alice);
            let body = stringify(&request(1, "runs.list", json!({})));
            let answered = fetch(&h.daemon, Method::POST, &path, &[], &body).await;
            assert_eq!(answered.status, 401);
            assert_eq!(answered.json(), invalid());
            let secret = h.tokens.alice.split('.').nth(2).unwrap();
            assert!(!stringify(&h.audited()).contains(secret));
            h.close().await;
        });
    }

    #[test]
    fn refuses_a_browser_origin_and_a_non_loopback_host() {
        run(async {
            let h = harness().await;
            let origin = [("origin", "https://evil.example")];
            let answered = h.send(Some(&h.tokens.owner), "runs.list", json!({}), &origin).await;
            assert_eq!(answered.status, 403);
            assert_eq!(answered.json()["error"], forbidden());
            let address = (h.daemon.host.as_str(), h.daemon.port);
            let stream = TcpStream::connect(address).await.unwrap();
            let bearer = format!("Bearer {}", h.tokens.owner);
            let headers = [("host", "evil.example"), ("authorization", bearer.as_str())];
            let body = stringify(&request(1, "hello", json!({})));
            let rebound = fetch_over(stream, Method::POST, "/rpc", &headers, &body).await;
            assert_eq!(rebound.status, 403);
            h.close().await;
        });
    }

    #[test]
    fn leaves_health_open_and_it_says_nothing() {
        run(async {
            let h = harness().await;
            let answered = get(&h.daemon, "/health").await;
            assert_eq!(answered.status, 200);
            assert_eq!(answered.json(), json!({ "ok": true }));
            h.close().await;
        });
    }
}

mod operation_authorization {
    use orrery_auth::{Method, MethodTable};
    use orrery_protocol::generated::config::CONFIG_GET_PARAMS_SCHEMA;
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn refuses_an_operation_before_validating_its_params() {
        run(async {
            let h = harness().await;
            let params = json!({ "runId": 42 });
            let answered = h.send(Some(&h.tokens.viewer), "runs.cancel", params, &[]).await;
            assert_eq!(answered.status, 200);
            let body = answered.json();
            assert_eq!(body["id"], json!(7));
            assert_eq!(body["ok"], json!(false));
            // Without details.
            assert_eq!(body["error"], forbidden());
            h.close().await;
        });
    }

    #[test]
    fn keeps_workspace_operations_from_a_restricted_principal() {
        run(async {
            let h = harness().await;
            for method in ["config.get", "agents.list", "maintenance"] {
                let answer = h.rpc(&h.tokens.alice, method, json!({})).await;
                assert_eq!(answer["error"]["code"], json!("AUTH_FORBIDDEN"), "{method}");
            }
            h.close().await;

            // The configuration model cannot describe its own schema yet, which `config.get` answers
            // with, so a row stands in for it. The guard in front of it is the daemon's own.
            let get = Method::json(&CONFIG_GET_PARAMS_SCHEMA, |_, _| async {
                Ok(json!({ "exists": false }))
            });
            let h = harness_with(Extra {
                methods: MethodTable::from_iter([("config.get".to_owned(), get)]),
                ..Extra::default()
            })
            .await;
            let owner = h.rpc(&h.tokens.owner, "config.get", json!({})).await;
            assert_eq!(owner["ok"], json!(true), "{owner:?}");
            let alice = h.rpc(&h.tokens.alice, "config.get", json!({})).await;
            assert_eq!(alice["error"], forbidden());
            h.close().await;
        });
    }

    #[test]
    fn tells_hello_only_what_the_principal_may_use() {
        run(async {
            let h = harness().await;
            let hello = json!({ "client": "t/1", "protocol": PROTOCOL_VERSION });
            let names = |answer: &Json, method: &str| {
                let methods = answer["methods"].as_array().unwrap();
                methods.contains(&json!(method))
            };
            let alice = h.rpc(&h.tokens.alice, "hello", hello.clone()).await["result"].clone();
            assert!(names(&alice, "runs.start"));
            assert!(!names(&alice, "config.get"));
            let capabilities = json!(["runs.read", "runs.subscribe", "runs.control"]);
            assert_eq!(alice["capabilities"], capabilities);
            assert_eq!(alice.get("storeDir"), None);
            // Where the server's updater is (#879) is the operator's, like the store's path.
            assert_eq!(alice.get("deployment"), None);
            let viewer = h.rpc(&h.tokens.viewer, "hello", hello.clone()).await["result"].clone();
            assert_eq!(viewer["capabilities"], json!(["runs.read", "runs.subscribe"]));
            assert!(!names(&viewer, "runs.cancel"));
            let owner = h.rpc(&h.tokens.owner, "hello", hello).await["result"].clone();
            assert_eq!(owner["storeDir"], json!("/srv/store"));
            assert_eq!(owner["deployment"], deployment());
            assert_eq!(viewer.get("deployment"), None);
            h.close().await;
        });
    }
}

mod resource_isolation {
    use orrery_auth::principal::Permission;
    use orrery_model::REQUEST_SCHEMA;
    use orrery_model::{PlanOrigin, PlanOriginKind};
    use orrery_plan::{EnsurePlanInput, PlanService, PlanServiceOptions, RegisterInput};
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::security_harness::{assert_gate_metadata_withheld, issue_only};

    /// The runs of a `runs.list` answer, sorted.
    fn ids(answer: &Json) -> Vec<String> {
        let mut ids = in_order(answer);
        ids.sort();
        ids
    }

    fn in_order(answer: &Json) -> Vec<String> {
        let runs = answer["result"]["runs"].as_array().unwrap();
        runs.iter().map(|run| run["id"].as_str().unwrap().to_owned()).collect()
    }

    fn sorted<'a>(ids: impl IntoIterator<Item = &'a String>) -> Vec<String> {
        let mut ids: Vec<String> = ids.into_iter().cloned().collect();
        ids.sort();
        ids
    }

    #[test]
    fn filters_lists_and_recounts_them() {
        run(async {
            let h = harness().await;
            let alice = h.rpc(&h.tokens.alice, "runs.list", json!({})).await;
            assert_eq!(ids(&alice), [&*h.runs.alice]);
            assert_eq!(alice["result"]["total"], json!(1));
            let bob = h.rpc(&h.tokens.bob, "runs.list", json!({})).await;
            assert_eq!(ids(&bob), [&*h.runs.bob]);
            let owner = h.rpc(&h.tokens.owner, "runs.list", json!({})).await;
            assert_eq!(ids(&owner), sorted([&h.runs.alice, &h.runs.bob, &h.runs.legacy]));
            // Paging applies to what the caller can see, not to the store.
            let page = h.rpc(&h.tokens.alice, "runs.list", json!({ "offset": 1 })).await;
            assert_eq!(page["result"]["runs"], json!([]));
            assert_eq!(page["result"]["total"], json!(1));
            h.close().await;
        });
    }

    /// The daemon's event store, and the runs whose log it was asked to read from the end. What the
    /// protection inside it reads to check a run is not asked for, and does not count.
    struct Tails {
        events: Rc<dyn EventStore>,
        runs: Rc<RefCell<Vec<String>>>,
    }

    #[async_trait(?Send)]
    impl EventStore for Tails {
        fn protects(&self) -> bool {
            self.events.protects()
        }
        fn observations(&self) -> Option<&dyn EventObservations> {
            self.events.observations()
        }
        fn event_sync(&self) -> Option<&dyn EventSync> {
            self.events.event_sync()
        }
        fn journal(&self) -> Option<&dyn EventJournal> {
            self.events.journal()
        }
        async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
            self.events.append(input).await
        }
        async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
            self.events.read(run_id).await
        }
        async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
            self.events.read_types(run_id, types).await
        }
        async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
            if range.before == Some(MAX_SAFE_INTEGER) {
                self.runs.borrow_mut().push(run_id.to_owned());
            }
            self.events.read_range(run_id, range).await
        }
        async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
            self.events.last_seq(run_id).await
        }
        async fn list_runs(&self) -> Result<Vec<String>> {
            self.events.list_runs().await
        }
        fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
            self.events.subscribe(listener, filter)
        }
    }

    #[test]
    fn reads_operations_facts_only_for_the_rows_a_scoped_caller_is_shown() {
        run(async {
            let tails = Rc::<RefCell<Vec<String>>>::default();
            let runs = tails.clone();
            let h = harness_with(Extra {
                events: Some(Box::new(move |events| Rc::new(Tails { events, runs }))),
                ..Extra::default()
            })
            .await;
            tails.take();
            let alice = h.rpc(&h.tokens.alice, "runs.list", json!({ "operations": true })).await;
            assert_eq!(in_order(&alice), [&*h.runs.alice]);
            assert!(alice["result"]["runs"][0]["operations"]["lastSeq"].is_number());
            assert_eq!(*tails.borrow(), [&*h.runs.alice]);
            // `runIds` never widens what a scoped caller sees.
            let params = json!({ "runIds": [h.runs.bob, h.runs.alice] });
            let asked = h.rpc(&h.tokens.alice, "runs.list", params).await;
            assert_eq!(ids(&asked), [&*h.runs.alice]);
            h.close().await;
        });
    }

    async fn start_later(h: &Harness, token: &str) -> String {
        h.clock.advance(1_000);
        let answer = h.rpc(token, "runs.start", json!({ "workflowId": "gated" })).await;
        answer["result"]["runId"].as_str().unwrap().to_owned()
    }

    /// #340.
    #[test]
    fn pages_a_scoped_callers_history_by_cursor_over_the_runs_it_can_see_and_no_others() {
        run(async {
            let h = harness().await;
            let mut mine = vec![h.runs.alice.clone()];
            for _ in 0..4 {
                mine.push(start_later(&h, &h.tokens.alice).await);
                start_later(&h, &h.tokens.bob).await;
            }
            let mut shown = Vec::new();
            let mut cursor = Json::Null;
            for _ in 0..10 {
                let mut params = json!({ "limit": 2 });
                if !cursor.is_null() {
                    params["cursor"] = cursor;
                }
                let page = h.rpc(&h.tokens.alice, "runs.list", params).await;
                // The whole filter as this caller sees it, on every page; never bob's runs.
                assert_eq!(page["result"]["total"], json!(mine.len()));
                shown.extend(in_order(&page));
                cursor = page["result"]["nextCursor"].clone();
                if cursor.is_null() {
                    break;
                }
            }
            assert_eq!(shown, mine.iter().rev().cloned().collect::<Vec<_>>());
            // A cursor made from a run the caller cannot see places it, and still shows only its own.
            let cursor = format!("{}|{}", h.clock.iso_now(), h.runs.bob);
            let theirs = h.rpc(&h.tokens.alice, "runs.list", json!({ "cursor": cursor })).await;
            assert_eq!(ids(&theirs), sorted(&mine));
            h.close().await;
        });
    }

    #[test]
    fn answers_another_principals_run_exactly_as_it_answers_a_run_that_does_not_exist() {
        run(async {
            let h = harness().await;
            for method in ["runs.get", "runs.events", "runs.resume", "runs.cancel"] {
                let theirs = h.rpc(&h.tokens.alice, method, json!({ "runId": h.runs.bob })).await;
                let nobody = json!({ "runId": "run-guessed" });
                let nobody = h.rpc(&h.tokens.alice, method, nobody).await;
                assert_same_but_for_the_id((&theirs, &h.runs.bob), (&nobody, "run-guessed"));
            }
            assert_eq!(h.status_of(&h.runs.bob).await, RunStatus::Paused);
            // The unowned run is the owner's to see, and nobody restricted can reach it.
            let legacy = json!({ "runId": h.runs.legacy });
            let alice = h.rpc(&h.tokens.alice, "runs.get", legacy.clone()).await;
            assert_eq!(alice["ok"], json!(false));
            let owner = h.rpc(&h.tokens.owner, "runs.get", legacy).await;
            assert_eq!(owner["ok"], json!(true));
            h.close().await;
        });
    }

    #[test]
    fn refuses_linked_documents_before_admission_disclosure_or_plan_settlement() {
        run(async {
            let h = harness().await;
            let request = json!({
                "id": "protected-request",
                "title": "confidential request",
                "body": "confidential body",
                "createdAt": h.clock.iso_now(),
                "updatedAt": h.clock.iso_now(),
            });
            let request = REQUEST_SCHEMA.read(&request).unwrap();
            h.stores.requests.put(request).await.unwrap();
            let request_id = "protected-request";
            let plan = PlanService::new(PlanServiceOptions {
                clock: Some(Rc::new(h.clock.clone())),
                ..PlanServiceOptions::new(Rc::new(h.stores.clone()))
            });
            let origin = PlanOrigin {
                actor: Some("owner".to_owned()),
                ..PlanOrigin::new(PlanOriginKind::Human)
            };
            let wanted = EnsurePlanInput {
                key: Some("protected".to_owned()),
                request_id: Some(request_id.to_owned()),
                ..EnsurePlanInput::default()
            };
            let p = plan.ensure_plan(wanted, &origin).await.unwrap();
            let items = RegisterInput {
                request_id: request_id.to_owned(),
                items: vec![json!({ "slug": "secret-item", "title": "confidential item" })],
                ..RegisterInput::default()
            };
            let registered = plan.register_work_items(&p.id, items, &origin).await.unwrap();
            let item = &registered.items[0];
            assert_eq!(item.run_id, None);
            let before = h.stores.work_items.get(&item.id).await.unwrap();
            let runs_before = h.rpc(&h.tokens.owner, "runs.list", json!({})).await["result"].clone();
            for mut links in [
                json!({ "requestId": request_id }),
                json!({ "requestId": "guessed-request" }),
                json!({ "workItemId": item.id }),
                json!({ "workItemId": "guessed-item" }),
                json!({ "requestId": request_id, "workItemId": item.id }),
            ] {
                links["workflowId"] = json!("gated");
                let answer = h.rpc(&h.tokens.alice, "runs.start", links).await;
                assert_eq!(answer["error"], forbidden());
                assert!(!stringify(&answer).contains("confidential"));
            }
            let runs_after = h.rpc(&h.tokens.owner, "runs.list", json!({})).await;
            assert_eq!(runs_after["result"], runs_before);
            assert_eq!(h.stores.work_items.get(&item.id).await.unwrap(), before);
            // Positive control: the same unassigned item really is settled by an authorized run.
            let params = json!({ "workflowId": "gated", "requestId": request_id, "workItemId": item.id });
            let started = h.rpc(&h.tokens.owner, "runs.start", params).await;
            assert_eq!(started["ok"], json!(true), "{started:?}");
            let run_id = started["result"]["runId"].as_str().unwrap();
            let gate = gate_of(&*h.orchestrator, run_id).await;
            let answer = json!({ "requestId": gate, "optionId": "ship" });
            let answered = h.rpc(&h.tokens.owner, "inputs.answer", answer).await;
            assert_eq!(answered["ok"], json!(true), "{answered:?}");
            let settled = h.stores.work_items.get(&item.id).await.unwrap().unwrap();
            assert_eq!(settled.run_id.as_deref(), Some(run_id));
            assert_eq!(to_value(&settled.status), json!("done"));
            h.close().await;
        });
    }

    #[test]
    fn lets_a_child_run_inherit_its_roots_access() {
        run(async {
            let h = harness().await;
            let created = json!({
                "workflowId": "other",
                "workflowVersion": "1",
                "parentRunId": h.runs.alice,
                "workspace": { "hostId": "local", "cwd": "/tmp" },
                "vars": {},
            });
            h.append("run.created", "child-of-alice", created).await;
            let child = json!({ "runId": "child-of-alice" });
            let alice = h.rpc(&h.tokens.alice, "runs.get", child.clone()).await;
            assert_eq!(alice["ok"], json!(true));
            let bob = h.rpc(&h.tokens.bob, "runs.get", child).await;
            assert_eq!(bob["ok"], json!(false));
            let children = json!({ "parentRunId": h.runs.alice });
            let alice = h.rpc(&h.tokens.alice, "runs.list", children.clone()).await;
            assert_eq!(ids(&alice), ["child-of-alice"]);
            let bob = h.rpc(&h.tokens.bob, "runs.list", children).await;
            assert_eq!(ids(&bob), Vec::<String>::new());
            h.close().await;
        });
    }

    #[test]
    fn isolates_artifact_metadata_and_content() {
        run(async {
            let h = harness().await;
            h.put_artifact("art-alice", &h.runs.alice, "alice's plan\n").await;
            let alice = h.rpc(&h.tokens.alice, "artifacts.list", json!({})).await;
            let listed = alice["result"]["artifacts"].as_array().unwrap();
            let listed: Vec<&Json> = listed.iter().map(|artifact| &artifact["id"]).collect();
            assert_eq!(listed, [&json!("art-alice")]);
            for params in [json!({}), json!({ "runId": h.runs.alice })] {
                let bob = h.rpc(&h.tokens.bob, "artifacts.list", params).await;
                assert_eq!(bob["result"]["artifacts"], json!([]));
                assert_eq!(bob["result"]["total"], json!(0));
            }

            let artifact = json!({ "artifactId": "art-alice" });
            let mine = h.rpc(&h.tokens.alice, "artifacts.get", artifact.clone()).await;
            assert_eq!(mine["result"]["text"], json!("alice's plan\n"));
            let theirs = h.rpc(&h.tokens.bob, "artifacts.get", artifact).await;
            let nobody = json!({ "artifactId": "art-nope" });
            let nobody = h.rpc(&h.tokens.bob, "artifacts.get", nobody).await;
            assert_same_but_for_the_id((&theirs, "art-alice"), (&nobody, "art-nope"));
            let address = json!({ "runId": h.runs.alice, "name": "spec" });
            let by_address = h.rpc(&h.tokens.bob, "artifacts.get", address).await;
            assert_eq!(by_address["error"]["code"], json!("ARTIFACT_MISSING"));
            assert!(!stringify(&by_address).contains("alice's plan"));
            h.close().await;
        });
    }

    /// From "filters a store-wide artifacts.list by producing run before paging" of
    /// `restricted-list-cost-367.test.ts`, whose other cases are not ported yet: a restricted caller's
    /// store-wide listing leaves out what its dry runs made, and a listing of the dry run has it (#367).
    #[test]
    fn leaves_a_dry_runs_artifacts_out_of_a_store_wide_listing() {
        run(async {
            let h = harness().await;
            let created = json!({
                "workflowId": "gated",
                "workflowVersion": "1",
                "workspace": { "hostId": "local", "cwd": "/tmp" },
                "vars": {},
                "dryRun": {
                    "definitionRevision": "rev-1",
                    "fixtures": "fixtures-1",
                    "capabilities": "capabilities-1",
                },
            });
            h.append("run.created", "run-dry-of-alice", created).await;
            h.ownership.record("run-dry-of-alice", "alice").unwrap();
            h.put_artifact("art-alice", &h.runs.alice, "# secret\n").await;
            h.put_artifact("art-dry", "run-dry-of-alice", "# secret\n").await;
            for (params, expected) in [
                (json!({}), "art-alice"),
                (json!({ "runId": "run-dry-of-alice" }), "art-dry"),
            ] {
                let listed = h.rpc(&h.tokens.alice, "artifacts.list", params).await;
                let listed = listed["result"]["artifacts"].as_array().unwrap();
                let listed: Vec<&Json> = listed.iter().map(|artifact| &artifact["id"]).collect();
                assert_eq!(listed, [&json!(expected)]);
            }
            h.close().await;
        });
    }

    /// #340. Search is asked run by run, as a scoped caller must ask it (a store-wide search stays the
    /// owner's until there is a bounded, scope-aware run catalog), over every run in the store.
    #[test]
    fn holds_one_boundary_across_the_run_list_snapshots_events_artifact_previews_and_search() {
        run(async {
            let h = harness().await;
            h.put_artifact("art-alice", &h.runs.alice, "zebrafish notes for alice\n")
                .await;
            h.put_artifact("art-bob", &h.runs.bob, "zebrafish notes for bob\n")
                .await;
            let every_run = [&h.runs.alice, &h.runs.bob, &h.runs.legacy];
            for (token, expected) in [
                (&h.tokens.owner, every_run.to_vec()),
                (&h.tokens.alice, vec![&h.runs.alice]),
                (&h.tokens.bob, vec![&h.runs.bob]),
            ] {
                let visible = ids(&h.rpc(token, "runs.list", json!({ "limit": 500 })).await);
                assert_eq!(visible, sorted(expected));
                // A snapshot and its events are reachable exactly for the runs the list shows.
                for run_id in every_run {
                    let params = json!({ "runId": run_id });
                    let snapshot = h.rpc(token, "runs.get", params.clone()).await;
                    let events = h.rpc(token, "runs.events", params).await;
                    let reachable = snapshot["ok"] == json!(true) && events["ok"] == json!(true);
                    assert_eq!(reachable, visible.contains(run_id));
                }
                // Searching any run finds content only in the runs the list shows, and so do previews.
                let hits = searched(&h, token, &every_run).await;
                assert!(!hits.is_empty());
                for hit in &hits {
                    assert!(visible.iter().any(|run_id| hit["runId"] == json!(run_id)), "{hit:?}");
                }
                let mut shown = Vec::new();
                for (id, run_id) in [("art-alice", &h.runs.alice), ("art-bob", &h.runs.bob)] {
                    if visible.contains(run_id) {
                        shown.push(id);
                    }
                }
                assert_eq!(previews(&h, token).await, shown);
            }

            // A scoped caller's store-wide search is refused, not answered from runs it cannot see.
            let wide = h.rpc(&h.tokens.alice, "search", json!({ "query": "zebrafish" })).await;
            assert_eq!(wide["error"]["code"], json!("AUTH_FORBIDDEN"));
            // Without `artifacts.read`, no surface shows artifact content: no preview, no artifact hit.
            assert_eq!(previews(&h, &h.tokens.runs_only).await, Vec::<&str>::new());
            let blind = searched(&h, &h.tokens.runs_only, &every_run).await;
            assert!(blind.iter().all(|hit| hit["kind"] != json!("artifact")), "{blind:?}");
            h.close().await;
        });
    }

    async fn searched(h: &Harness, token: &str, runs: &[&String]) -> Vec<Json> {
        let mut hits = Vec::new();
        for run_id in runs {
            let params = json!({ "query": "zebrafish", "runId": run_id });
            let answer = h.rpc(token, "search", params).await;
            assert_eq!(answer["ok"], json!(true), "{answer:?}");
            hits.extend(answer["result"]["hits"].as_array().unwrap().clone());
        }
        hits
    }

    async fn previews(h: &Harness, token: &str) -> Vec<&'static str> {
        let mut shown = Vec::new();
        for id in ["art-alice", "art-bob"] {
            let answer = h.rpc(token, "artifacts.get", json!({ "artifactId": id })).await;
            if answer["ok"] == json!(true) {
                shown.push(id);
            }
        }
        shown
    }

    async fn withholds_input_artifact_metadata(runs: RunScope) {
        let h = harness().await;
        h.record_gate_artifact("gate-secret").await;
        let reader = issue_only(&h.credentials, "alice", &[Permission::RunsRead], runs).await;
        let allowed = match runs {
            RunScope::Owned => &h.tokens.alice,
            RunScope::All => &h.tokens.owner,
        };
        let positive = h.rpc(allowed, "inputs.list", json!({})).await;
        let negative = h.rpc(&reader.token, "inputs.list", json!({})).await;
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
    fn withholds_artifact_projections_from_runs_read_only_credentials_without_losing_page_cursors() {
        run(async {
            let h = harness().await;
            let seq = h.record_json_artifact("json-secret").await;
            let reader = &h.tokens.runs_only;
            for method in ["artifacts.get", "artifacts.list"] {
                let answer = h.rpc(reader, method, json!({ "artifactId": "json-secret" })).await;
                assert_eq!(answer["error"]["code"], json!("AUTH_FORBIDDEN"), "{method}");
            }
            let run = h.rpc(reader, "runs.get", json!({ "runId": h.runs.alice })).await;
            assert_eq!(run["result"]["artifacts"], json!([]));
            let page = json!({ "runId": h.runs.alice, "after": seq - 1, "limit": 1 });
            let events = h.rpc(reader, "runs.events", page).await;
            assert_eq!(events["result"]["events"], json!([]));
            assert_eq!(events["result"]["nextCursor"], json!(seq));
            assert_eq!(events["result"]["prevCursor"], json!(seq));
            let read = stringify(&json!([run, events]));
            assert!(!read.contains("json-secret"));
            assert!(!read.contains("private-json-value"));
            let page = json!({ "runId": h.runs.alice, "after": seq - 1 });
            let owner = h.rpc(&h.tokens.owner, "runs.events", page).await;
            assert!(stringify(&owner["result"]).contains("private-json-value"));
            h.close().await;
        });
    }

    #[test]
    fn filters_open_inputs_and_claims_to_visible_runs() {
        run(async {
            let h = harness().await;
            let alice = h.rpc(&h.tokens.alice, "inputs.list", json!({})).await;
            let inputs = alice["result"]["inputs"].as_array().unwrap();
            let inputs: Vec<&Json> = inputs.iter().map(|input| &input["id"]).collect();
            assert_eq!(inputs, [&json!(h.gates.alice)]);
            assert_eq!(alice["result"]["waiting"], json!(1));
            let of_bob = json!({ "runId": h.runs.bob });
            let of_bob = h.rpc(&h.tokens.alice, "inputs.list", of_bob).await;
            assert_eq!(of_bob["result"]["inputs"], json!([]));
            assert_eq!(of_bob["result"]["waiting"], json!(0));
            let owner = h.rpc(&h.tokens.owner, "inputs.list", json!({})).await;
            assert_eq!(owner["result"]["waiting"], json!(3));
            h.close().await;
        });
    }

    #[test]
    fn bounds_workflows_by_the_principals_workflow_scope_without_naming_the_rest() {
        run(async {
            let h = harness().await;
            let narrow = &h.tokens.narrow;
            let list = h.rpc(narrow, "workflows.list", json!({})).await;
            let workflows = list["result"]["workflows"].as_array().unwrap();
            let workflows: Vec<&Json> = workflows.iter().map(|workflow| &workflow["id"]).collect();
            assert_eq!(workflows, [&json!("gated")]);
            let hidden = h.rpc(narrow, "workflows.get", json!({ "id": "secret" })).await;
            let absent = h.rpc(narrow, "workflows.get", json!({ "id": "nope" })).await;
            assert_same_but_for_the_id((&hidden, "secret"), (&absent, "nope"));
            assert_eq!(hidden["error"].get("details"), None);
            let start = json!({ "workflowId": "secret" });
            let start = h.rpc(narrow, "runs.start", start).await;
            let start_absent = json!({ "workflowId": "nope" });
            let start_absent = h.rpc(narrow, "runs.start", start_absent).await;
            assert_same_but_for_the_id((&start, "secret"), (&start_absent, "nope"));
            let owner = h.rpc(&h.tokens.owner, "runs.list", json!({})).await;
            assert_eq!(ids(&owner).len(), 3);
            h.close().await;
        });
    }
}

mod gate_decisions {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn refuses_an_answer_to_a_gate_the_caller_cannot_see_with_no_effect() {
        run(async {
            let h = harness().await;
            let answer = |id: &str| json!({ "requestId": id, "optionId": "ship" });
            let theirs = h.rpc(&h.tokens.bob, "inputs.answer", answer(&h.gates.alice)).await;
            let nobody = h.rpc(&h.tokens.bob, "inputs.answer", answer("hi-guessed")).await;
            assert_same_but_for_the_id((&theirs, &h.gates.alice), (&nobody, "hi-guessed"));
            assert_eq!(h.status_of(&h.runs.alice).await, RunStatus::Paused);
            h.close().await;
        });
    }

    #[test]
    fn refuses_a_gate_named_under_the_wrong_run() {
        run(async {
            let h = harness().await;
            let answer = json!({ "requestId": h.gates.alice, "runId": h.runs.bob, "optionId": "ship" });
            let mut recorded_only = answer.clone();
            recorded_only["resume"] = json!(false);
            let owner = h.rpc(&h.tokens.owner, "inputs.answer", recorded_only).await;
            assert_eq!(owner["ok"], json!(false));
            let restricted = h.rpc(&h.tokens.alice, "inputs.answer", answer).await;
            assert_eq!(restricted["error"]["code"], json!("RUN_STATE"));
            assert_eq!(h.status_of(&h.runs.alice).await, RunStatus::Paused);
            h.close().await;
        });
    }

    #[test]
    fn needs_a_separate_grant_for_a_standing_permission() {
        run(async {
            let h = harness().await;
            let answer = json!({
                "requestId": h.gates.alice,
                "optionId": "ship",
                "always": { "decision": "allow" },
            });
            let answered = h.rpc(&h.tokens.alice, "inputs.answer", answer).await;
            assert_eq!(answered["error"], forbidden());
            assert_eq!(h.status_of(&h.runs.alice).await, RunStatus::Paused);
            h.close().await;
        });
    }

    #[test]
    fn attributes_a_permitted_answer_and_refuses_the_stale_second_one() {
        run(async {
            let h = harness().await;
            let answer = json!({ "requestId": h.gates.alice, "optionId": "ship" });
            let answered = h.rpc(&h.tokens.alice, "inputs.answer", answer).await;
            assert_eq!(answered["ok"], json!(true), "{answered:?}");
            let audited = h.audited();
            let named =
                |record: &&Json| record["event"] == json!("operation") && record["operation"] == json!("inputs.answer");
            let record = audited.iter().find(named).unwrap();
            let actor = json!({ "principal": "alice", "kind": "credential", "credential": h.ids.alice });
            assert_eq!(record["actor"], actor);
            assert_eq!(record["outcome"], json!("succeeded"));
            assert_eq!(record["target"]["requestId"], json!(h.gates.alice));
            assert_eq!(record["transport"], json!("http"));
            assert!(!stringify(record).contains("ship"));
            let again = json!({ "requestId": h.gates.alice, "runId": h.runs.alice, "optionId": "hold" });
            let again = h.rpc(&h.tokens.alice, "inputs.answer", again).await;
            assert_eq!(again["ok"], json!(false));
            let code = again["error"]["code"].as_str().unwrap();
            assert!(["INPUT_ANSWERED", "RUN_NOT_WAITING"].contains(&code), "{code}");
            h.close().await;
        });
    }
}

mod audit {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn records_mutations_with_their_actor_and_outcome_and_denials_with_an_internal_reason() {
        run(async {
            let h = harness().await;
            let bobs = json!({ "runId": h.runs.bob });
            h.rpc(&h.tokens.alice, "runs.cancel", bobs.clone()).await;
            h.rpc(&h.tokens.viewer, "runs.cancel", bobs).await;
            let reasoned = json!({ "runId": h.runs.bob, "reason": "a private reason" });
            h.rpc(&h.tokens.bob, "runs.cancel", reasoned).await;
            let audited = h.audited();
            let denied = audited.iter().filter(|record| record["event"] == json!("authz.denied"));
            let denied: Vec<Json> = denied
                .map(|record| json!([record["actor"]["principal"], record["reason"]]))
                .collect();
            assert_eq!(
                denied,
                [
                    json!(["alice", "run-not-visible"]),
                    json!(["viewer", "missing-permission:runs.control"]),
                ]
            );
            let named =
                |record: &&Json| record["operation"] == json!("runs.cancel") && record["event"] == json!("operation");
            let cancelled = audited.iter().find(named).unwrap();
            assert_eq!(cancelled["actor"]["principal"], json!("bob"));
            assert_eq!(cancelled["outcome"], json!("succeeded"));
            assert_eq!(cancelled["target"]["runId"], json!(h.runs.bob));
            let log = stringify(&audited);
            assert!(!log.contains("a private reason"));
            for token in h.tokens.all() {
                assert!(!log.contains(token));
            }
            h.close().await;
        });
    }
}
