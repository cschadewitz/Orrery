//! The phone's reads (#472): packages/daemon/test/mobile-facade.test.ts.
//!
//! What is held here: every reply is a packet that the contract's strict decoder accepts unchanged and
//! has the shape of the shared fixtures; a device sees its scope and nothing else; an artifact of another
//! run is refused; planted secrets never appear in any reply; a failure is a fixed code; authority is
//! rechecked while a read is in progress; and a device holding `mobile.read` still reaches nothing but the
//! five reads, on every transport, with nothing changed.
//!
//! The cases of a facade over sources and authority files of the test's own are in orrery-dashboard's
//! mobile_facade_test.rs.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::devices::{ArtifactBodies, DeviceFile, DevicePolicyRecord, DeviceRecord};
use orrery_auth::principal::{MobilePermission, RunScope};
use orrery_base::{Clock, Json, LocalBoxFuture, Result, SystemClock, Work, iso_from_ms, json};
use orrery_core::features::only_features;
use orrery_core::util::hash::sha256;
use orrery_js::date;
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_protocol::PROTOCOL_VERSION;
use orrery_protocol::generated::artifacts::ArtifactsGetResult;
use orrery_protocol::generated::mobile_push::MOBILE_PUSH_METHODS;
use orrery_protocol::mobile::*;
use orrery_protocol::mobile_files::MOBILE_FILE_METHODS;
use orrery_reads::operator_read_model::ArtifactReads;
use orrery_run::orchestrator::StartRunOptions;
use orrery_store::{ExecutionSensitivity, Lease, LeaseRequest, LeaseStore};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use super::{Device, Enrolling, World, assert_fixed_error, read_only, scope};
use crate::auth_device_fence::{
    Listener, WORKSPACE, assert_code, assert_forbidden, device, hello_params, inventory, journals, listed, post,
    unparseable,
};
use crate::phone::text;
use crate::support::{Client, run};

// ------------------------------------------------------------------ reads, held to the contract

/// A successful read, held to the contract: the strict decoder returns exactly what was sent.
async fn read(world: &World, device: &Device, method: &str, params: Json, kind: MobilePacketKind) -> Json {
    let reply = world.call(device, method, params).await;
    assert_eq!(reply["ok"], json!(true), "{method}: {reply}");
    packet_of(world, device, &reply["result"], kind)
}

#[track_caller]
fn packet_of(world: &World, device: &Device, sent: &Json, kind: MobilePacketKind) -> Json {
    assert!(stringify(sent).len() as i64 <= MOBILE_PACKET_BYTES);
    assert_eq!(parse_mobile_packet(sent, Some(kind)).as_ref(), Ok(sent));
    assert_includes(
        sent,
        json!({
            "schema": { "major": 1, "minor": MOBILE_SCHEMA_MINOR },
            "context": {
                "workspaceId": WORKSPACE,
                "enrollmentId": device.enrollment_id,
                "policyRevision": record_of(world, device).policy_revision,
            },
        }),
    );
    sent.clone()
}

fn record_of(world: &World, device: &Device) -> DeviceRecord {
    let devices = world.registry.read().unwrap().devices;
    let mut named = devices
        .into_iter()
        .filter(|record| record.enrollment_id == device.enrollment_id);
    named.next().unwrap()
}

async fn session(world: &World, device: &Device) -> Json {
    read(world, device, "mobile.session", json!({}), MobilePacketKind::Session).await
}

async fn runs(world: &World, device: &Device, params: Json) -> Json {
    read(world, device, "mobile.runs", params, MobilePacketKind::Runs).await
}

/// The one item of `mobile.run`.
async fn one_run(world: &World, device: &Device, run_id: &str) -> Json {
    let item = one_run_with_files(world, device, run_id).await;
    assert!(item.get("files").is_none(), "{item}");
    item
}

/// The same, on a daemon that may name the run's files in it.
async fn one_run_with_files(world: &World, device: &Device, run_id: &str) -> Json {
    let params = json!({ "runId": run_id });
    let packet = read(world, device, "mobile.run", params, MobilePacketKind::Runs).await;
    // The shared fixture of this packet has no files: theirs is files.json.
    let mut without_files = packet.clone();
    without_files["data"]["items"][0]
        .as_object_mut()
        .unwrap()
        .remove("files");
    assert_fixture_shape(&without_files);
    let [item] = &items(&packet)[..] else {
        panic!("one run: {packet}");
    };
    item.clone()
}

async fn attention(world: &World, device: &Device, params: Json) -> Json {
    read(world, device, "mobile.attention", params, MobilePacketKind::Attention).await
}

async fn artifact(world: &World, device: &Device, run_id: &str, artifact_id: &str) -> Json {
    let params = json!({ "runId": run_id, "artifactId": artifact_id });
    read(world, device, "mobile.artifact", params, MobilePacketKind::Artifact).await
}

#[track_caller]
fn items(packet: &Json) -> Vec<Json> {
    let items = packet["data"]["items"].as_array();
    items.unwrap_or_else(|| panic!("no items: {packet}")).clone()
}

/// The `field` of each item, in order.
#[track_caller]
fn each(packet: &Json, field: &str) -> Vec<String> {
    items(packet).iter().map(|item| text(&item[field]).to_owned()).collect()
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort_unstable();
    ids
}

/// The harness's three runs, or their gates.
fn three(of: &crate::security_harness::PerRun) -> Vec<String> {
    sorted(vec![of.alice.clone(), of.bob.clone(), of.legacy.clone()])
}

/// A timestamp as the facade writes it: UTC, exactly three fraction digits.
#[track_caller]
fn instant(value: &Json) -> i64 {
    let at = date::parse(text(value)).unwrap_or_else(|| panic!("not a time: {value}"));
    assert_eq!(iso_from_ms(at), text(value));
    at
}

/// Every member path of a value, with array positions folded together.
fn shape(value: &Json, path: &str, out: &mut BTreeSet<String>) {
    match value {
        Json::Array(list) => {
            for item in list {
                shape(item, &format!("{path}[]"), out);
            }
        }
        Json::Object(object) => {
            for (key, member) in object {
                let path = format!("{path}.{key}");
                shape(member, &path, out);
                out.insert(path);
            }
        }
        _ => {}
    }
}

/// A produced packet names no member that the canonical fixture of its kind does not.
#[track_caller]
fn assert_fixture_shape(packet: &Json) {
    let fixtures = include_str!("../../../../../../packages/protocol/fixtures/mobile-v1/packets.json");
    let fixtures = parse(fixtures).unwrap();
    let (mut canonical, mut sent) = (BTreeSet::new(), BTreeSet::new());
    shape(&fixtures[text(&packet["kind"])], "", &mut canonical);
    shape(packet, "", &mut sent);
    let unnamed: Vec<_> = sent.difference(&canonical).collect();
    assert_eq!(unnamed, [""; 0], "{}", packet["kind"]);
}

// ------------------------------------------------------------------ what the cases read

fn owned_by(principal: &'static str) -> Enrolling {
    Enrolling {
        principal,
        scope: scope(None, RunScope::Owned),
        ..Enrolling::default()
    }
}

fn bodies(artifact_bodies: ArtifactBodies) -> DevicePolicyRecord {
    DevicePolicyRecord {
        artifact_bodies: Some(artifact_bodies),
        ..read_only()
    }
}

/// An enrollment whose owner granted it the text of allowlisted artifact types.
fn granted(enrolling: Enrolling) -> Enrolling {
    Enrolling {
        policy: bodies(ArtifactBodies::Allowlisted),
        ..enrolling
    }
}

/// An artifact to put in the store and in the log of the run that made it.
struct Recorded<'a> {
    run_id: &'a str,
    step_run_id: &'a str,
    media_type: &'a str,
    /// Members in place of the usual ones.
    extra: Json,
}

impl<'a> Recorded<'a> {
    fn markdown(run_id: &'a str, step_run_id: &'a str) -> Self {
        Recorded {
            run_id,
            step_run_id,
            media_type: "text/markdown",
            extra: json!({}),
        }
    }

    fn of_type(self, media_type: &'a str) -> Self {
        Recorded { media_type, ..self }
    }

    async fn put(self, world: &World, id: &str, body: &str) {
        let mut artifact = json!({
            "id": id,
            "kind": "spec",
            "name": "spec",
            "path": format!("/tmp/{id}.md"),
            "mediaType": self.media_type,
            "contentHash": sha256(body),
            "size": body.len(),
            "version": 1,
            "producedBy": { "runId": self.run_id, "stepRunId": self.step_run_id, "agentId": "claude" },
            "parents": [],
            "data": {},
            "createdAt": "1970-01-01T00:00:00.000Z",
        });
        for (name, value) in self.extra.as_object().unwrap() {
            artifact[name] = value.clone();
        }
        let stored = from_value(artifact.clone()).unwrap();
        let content = body.as_bytes().to_vec();
        world.h.stores.artifacts.put(stored, content).await.unwrap();
        let recorded = json!({ "stepRunId": self.step_run_id, "artifact": artifact });
        world.h.append("artifact.recorded", self.run_id, recorded).await;
    }
}

/// The step at which `run_id` waits.
async fn gate_step(world: &World, run_id: &str) -> String {
    let pending = world.h.orchestrator.pending_inputs(Some(run_id), None).await.unwrap();
    pending[0].step_run_id.clone()
}

/// What `inputs.list` counts for the owner's desktop.
async fn desktop_waiting(world: &World) -> Json {
    let listed = world.h.rpc(&world.h.tokens.owner, "inputs.list", json!({})).await;
    assert!(listed["result"]["waiting"].is_i64(), "{listed}");
    listed["result"]["waiting"].clone()
}

// ------------------------------------------------------------------ mobile.session

#[test]
fn says_who_the_packet_is_for_what_the_device_may_see_and_what_this_daemon_serves() {
    run(async {
        let world = World::start().await;
        let device = world
            .enroll(Enrolling {
                principal: "alice",
                scope: scope(Some(&["gated"]), RunScope::Owned),
                ..Enrolling::default()
            })
            .await;
        let packet = session(&world, &device).await;
        assert_fixture_shape(&packet);
        assert_eq!(packet["context"]["principalId"], json!("alice"));
        let instance = text(&packet["context"]["instanceId"]);
        assert_eq!(instance.len(), 36);
        assert!(instance.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f' | '-')));
        assert_includes(
            &packet["data"],
            json!({
                "protocol": { "major": MOBILE_PROTOCOL_MAJOR, "minor": PROTOCOL_VERSION.minor },
                "mode": "read-only",
                "policy": { "mode": "read-only" },
                "visibility": { "runs": "owned", "workflows": ["gated"] },
                // No artifact body grant: artifact metadata comes with `mobile.run`, body reads are not
                // offered.
                "capabilities": ["runs", "attention", "watch"],
            }),
        );
        assert_eq!(MOBILE_PROTOCOL_MAJOR, PROTOCOL_VERSION.major);
        let trusted = world.enroll(granted(Enrolling::default())).await;
        assert_eq!(
            session(&world, &trusted).await["data"]["capabilities"],
            json!(["runs", "attention", "artifact", "watch"])
        );
        instant(&packet["asOf"]);
        assert!(instant(&packet["data"]["credentialExpiresAt"]) > SystemClock.now());
        world.close().await;
    });
}

#[test]
fn is_listed_for_nobody_in_hello_and_answered_to_nobody_but_a_device() {
    run(async {
        let world = World::start().await;
        let tokens = &world.h.tokens;
        let greeted = world.h.rpc(&tokens.owner, "hello", hello_params()).await;
        assert!(listed(&greeted).contains("runs.list"));
        assert!(!listed(&greeted).iter().any(|method| method.starts_with("mobile.")));
        for token in [&tokens.owner, &tokens.viewer, &tokens.alice] {
            for method in MOBILE_METHODS {
                assert_code(&world.h.rpc(token, method, json!({})).await, "AUTH_FORBIDDEN", method);
            }
        }
        world.close().await;
    });
}

// ------------------------------------------------------------------ mobile.runs and mobile.run

#[test]
fn lists_the_runs_in_scope_with_their_detail_omitted() {
    run(async {
        let world = World::start().await;
        let everything = world.enroll(Enrolling::default()).await;
        let all = runs(&world, &everything, json!({})).await;
        assert_fixture_shape(&all);
        assert_eq!(sorted(each(&all, "runId")), three(&world.h.runs));
        assert_includes(
            &all["data"],
            json!({ "nextCursor": null, "truncated": false, "restartRequired": false }),
        );
        for item in items(&all) {
            assert_includes(
                &item,
                json!({
                    "status": "waiting",
                    "steps": [],
                    "artifacts": [],
                    "detailCompleteness": { "steps": "omitted", "artifacts": "omitted" },
                }),
            );
            // The title is the workflow's id: nothing a person or an agent wrote.
            assert_eq!(item["title"], item["workflowId"]);
        }
        let of = |workflow| Enrolling {
            scope: scope(Some(workflow), RunScope::All),
            ..Enrolling::default()
        };
        for (enrolling, shown) in [
            (owned_by("alice"), vec![world.h.runs.alice.clone()]),
            (of(&["other"]), vec![world.h.runs.legacy.clone()]),
            (of(&["secret"]), vec![]),
        ] {
            let device = world.enroll(enrolling).await;
            assert_eq!(each(&runs(&world, &device, json!({})).await, "runId"), shown);
        }
        world.close().await;
    });
}

#[test]
fn pages_with_a_cursor_bound_to_the_device_and_the_filter_and_filters_by_status() {
    run(async {
        let world = World::start().await;
        let device = world.enroll(Enrolling::default()).await;
        let mut seen = Vec::new();
        let mut params = json!({ "limit": 1 });
        for _ in 0..5 {
            let packet = runs(&world, &device, params.clone()).await;
            seen.extend(each(&packet, "runId"));
            let next = packet["data"]["nextCursor"].clone();
            assert_eq!(packet["data"]["truncated"], json!(!next.is_null()));
            if next.is_null() {
                break;
            }
            params["cursor"] = next;
        }
        assert_eq!(seen.len(), 3);
        assert_eq!(sorted(seen), three(&world.h.runs));
        let first = runs(&world, &device, json!({ "limit": 1 })).await;
        let cursor = &first["data"]["nextCursor"];
        // Another device's cursor, a cursor under another filter and a forged one continue nothing.
        let other = world.enroll(Enrolling::default()).await;
        for (who, params) in [
            (&other, json!({ "cursor": cursor })),
            (&device, json!({ "cursor": cursor, "status": "waiting" })),
            (&device, json!({ "cursor": "bm90LWEtY3Vyc29y.c2ln" })),
        ] {
            assert_eq!(
                runs(&world, who, params).await["data"],
                json!({ "items": [], "nextCursor": null, "truncated": false, "restartRequired": true })
            );
        }
        let waiting = runs(&world, &device, json!({ "status": "waiting" })).await;
        assert_eq!(items(&waiting).len(), 3);
        let failed = runs(&world, &device, json!({ "status": "failed" })).await;
        assert_eq!(items(&failed), [json!(null); 0]);
        world.close().await;
    });
}

#[test]
fn answers_one_run_with_its_steps_and_artifact_references_as_statuses_and_ids_only() {
    run(async {
        let world = World::start().await;
        let device = world.enroll(Enrolling::default()).await;
        let (h, run_id) = (&world.h, &*world.h.runs.alice);
        let scheduled = json!({ "stepRunId": "sr-build", "nodeId": "build", "nodeType": "agent", "attempt": 1 });
        h.append("step.scheduled", run_id, scheduled).await;
        let started = json!({ "stepRunId": "sr-build", "inputArtifactIds": [] });
        h.append("step.started", run_id, started).await;
        Recorded::markdown(run_id, "sr-build")
            .put(&world, "art-report", "# Report\n")
            .await;
        let failed = json!({
            "stepRunId": "sr-build",
            "error": { "code": "AGENT_TRANSPORT", "message": "boom" },
            "willRetry": false,
        });
        let last = h.append("step.failed", run_id, failed).await;
        let item = one_run(&world, &device, run_id).await;
        assert_includes(
            &item,
            json!({
                "runId": run_id,
                "observedSeq": last,
                "detailCompleteness": { "steps": "complete", "artifacts": "complete" },
            }),
        );
        let steps = item["steps"].as_array().unwrap();
        let build = steps.iter().find(|step| step["stepRunId"] == "sr-build").unwrap();
        instant(&build["updatedAt"]);
        assert_eq!(
            *build,
            json!({
                "stepRunId": "sr-build",
                "nodeId": "build",
                "status": "failed",
                "updatedAt": build["updatedAt"],
            })
        );
        assert!(
            steps
                .iter()
                .any(|step| step["nodeId"] == "gate" && step["status"] == "waiting")
        );
        let revision = text(&item["artifacts"][0]["revision"]);
        assert_eq!(
            item["artifacts"],
            json!([{
                "artifactId": "art-report",
                "stepRunId": "sr-build",
                "mediaType": "text/markdown",
                "revision": revision,
            }])
        );
        // The same revision the artifact read reports, and not the content hash.
        let report = artifact(&world, &device, run_id, "art-report").await;
        assert_eq!(report["data"]["revision"], json!(revision));
        assert!(!revision.contains(&sha256("# Report\n")));
        world.close().await;
    });
}

#[test]
fn answers_a_run_outside_the_scope_exactly_as_a_run_that_does_not_exist() {
    run(async {
        let world = World::start().await;
        let alice = world.enroll(owned_by("alice")).await;
        let absent = json!({ "runId": "run-that-does-not-exist" });
        let hidden = json!({ "runId": world.h.runs.bob });
        let hidden = world.call(&alice, "mobile.run", hidden).await;
        assert_fixed_error(&hidden, MobileErrorCode::RunNotFound);
        assert_eq!(hidden, world.call(&alice, "mobile.run", absent.clone()).await);
        let everything = world.enroll(Enrolling::default()).await;
        let missing = world.call(&everything, "mobile.run", absent).await;
        assert_fixed_error(&missing, MobileErrorCode::RunNotFound);
        world.close().await;
    });
}

// ------------------------------------------------------------------ mobile.attention

#[test]
fn lists_what_waits_in_scope_with_the_inputs_list_count_and_says_nothing_a_gate_asked() {
    run(async {
        let world = World::start().await;
        let device = world.enroll(Enrolling::default()).await;
        let packet = attention(&world, &device, json!({})).await;
        assert_fixture_shape(&packet);
        assert_eq!(packet["data"]["waiting"], desktop_waiting(&world).await);
        assert_eq!(packet["data"]["waiting"], json!(3));
        for item in items(&packet) {
            assert_includes(
                &item,
                json!({
                    "source": "gate",
                    "lifetime": "durable",
                    "state": "pending",
                    "owner": "available",
                    "summary": "A decision is waiting. Review it on desktop.",
                    "evidence": { "completeness": "complete", "artifactIds": [] },
                }),
            );
        }
        assert_eq!(sorted(each(&packet, "requestId")), three(&world.h.gates));
        assert!(!stringify(&packet).contains("Ship it?"));
        let alice = world.enroll(owned_by("alice")).await;
        let owned = attention(&world, &alice, json!({})).await;
        assert_eq!(owned["data"]["waiting"], json!(1));
        assert_eq!(each(&owned, "runId"), [&*world.h.runs.alice]);
        world.close().await;
    });
}

#[test]
fn lists_a_failed_run_without_counting_it_and_sends_an_unknown_source_as_a_generic_row() {
    run(async {
        let world = World::start().await;
        let device = world.enroll(Enrolling::default()).await;
        let (bob, legacy) = (&*world.h.runs.bob, &*world.h.runs.legacy);
        let asked = json!({
            "stepRunId": gate_step(&world, bob).await,
            "requestId": "ask-1",
            "kind": "question",
            "question": "Which one?",
            "options": [],
            "context": {},
        });
        world.h.append("human.requested", bob, asked).await;
        let failed = json!({ "error": { "code": "INTERNAL", "message": "boom" } });
        world.h.append("run.failed", legacy, failed).await;
        let packet = attention(&world, &device, json!({})).await;
        assert_eq!(packet["data"]["waiting"], desktop_waiting(&world).await);
        let rows = items(&packet);
        let question = rows.iter().find(|item| item["source"] == "question").unwrap();
        // A generic row says where it is and whether it still waits, and nothing else.
        assert!(["durable", "live"].contains(&text(&question["lifetime"])));
        instant(&question["openedAt"]);
        assert_eq!(
            *question,
            json!({
                "source": "question",
                "runId": bob,
                "lifetime": question["lifetime"],
                "state": "pending",
                "openedAt": question["openedAt"],
            })
        );
        let failure = rows.last().unwrap();
        assert_includes(
            failure,
            json!({
                "source": "failure",
                "runId": legacy,
                "owner": "unknown",
                "summary": "The run failed. Inspect it on desktop.",
                "evidence": { "completeness": "omitted", "artifactIds": [] },
            }),
        );
        assert_eq!(failure.get("requestId"), None);
        let failed = runs(&world, &device, json!({ "status": "failed" })).await;
        assert_eq!(each(&failed, "runId"), [legacy]);
        world.close().await;
    });
}

#[test]
fn pages_what_waits_and_refuses_a_cursor_it_did_not_issue_to_this_device() {
    run(async {
        let world = World::start().await;
        let device = world.enroll(Enrolling::default()).await;
        let first = attention(&world, &device, json!({ "limit": 2 })).await;
        assert_eq!(items(&first).len(), 2);
        assert_includes(&first["data"], json!({ "truncated": true, "waiting": 3 }));
        let cursor = &first["data"]["nextCursor"];
        let second = attention(&world, &device, json!({ "limit": 2, "cursor": cursor })).await;
        assert_eq!(items(&second).len(), 1);
        assert_includes(
            &second["data"],
            json!({ "truncated": false, "nextCursor": null, "waiting": 3 }),
        );
        let other = world.enroll(Enrolling::default()).await;
        let refused = world
            .call(&other, "mobile.attention", json!({ "cursor": cursor }))
            .await;
        assert_fixed_error(&refused, MobileErrorCode::ProtocolMessage);
        world.close().await;
    });
}

// ------------------------------------------------------------------ mobile.artifact

#[test]
fn serves_allowlisted_text_as_inert_text_and_a_state_without_text_for_everything_else() {
    run(async {
        let world = World::start().await;
        let device = world.enroll(granted(Enrolling::default())).await;
        let run_id = &*world.h.runs.alice;
        let hostile = "# Review\n\n<script>x()</script>\n[link](file:///etc/passwd)\n";
        let cap = MOBILE_TEXT_BYTES as usize;
        for (id, body, media_type) in [
            ("art-md", hostile, "text/markdown"),
            ("art-json", r#"{"k":"v"}"#, "application/json"),
            ("art-png", "\0PNG", "image/png"),
            ("art-big", &"é".repeat(cap), "text/plain"),
            ("art-huge", &"x".repeat(1_000_001), "text/plain"),
        ] {
            let recorded = Recorded::markdown(run_id, "sr-1").of_type(media_type);
            recorded.put(&world, id, body).await;
        }
        let markdown = artifact(&world, &device, run_id, "art-md").await;
        assert_fixture_shape(&markdown);
        assert_eq!(
            markdown["data"],
            json!({
                "runId": run_id,
                "stepRunId": "sr-1",
                "artifactId": "art-md",
                "revision": text(&markdown["data"]["revision"]),
                "mediaType": "text/markdown",
                "state": "available",
                "text": hostile,
                "truncated": false,
            })
        );
        for (id, state) in [
            ("art-json", "redacted"),
            ("art-png", "binary"),
            ("art-huge", "tooLarge"),
        ] {
            let packet = artifact(&world, &device, run_id, id).await;
            assert_includes(&packet["data"], json!({ "state": state, "truncated": false }));
            assert_eq!(packet["data"].get("text"), None, "{id}");
        }
        // Cut at a character boundary, within the byte cap, and said to be cut.
        let big = artifact(&world, &device, run_id, "art-big").await;
        assert_includes(&big["data"], json!({ "state": "available", "truncated": true }));
        assert_eq!(text(&big["data"]["text"]).len(), cap);
        assert_eq!(text(&big["data"]["text"]), "é".repeat(cap / 2));
        world.close().await;
    });
}

#[test]
fn sends_no_body_to_a_device_without_the_owners_grant_even_markdown_with_nothing_redacted() {
    run(async {
        let world = World::start().await;
        // Ordinary notes carry user data no secret catalog knows: nothing here is a protected value.
        let note = "CANARY-NOTE-3d1e";
        let body = format!("# Notes\n\nCall the landlord about {note} on Tuesday.\n");
        let run_id = &*world.h.runs.alice;
        Recorded::markdown(run_id, "sr-note")
            .put(&world, "art-note", &body)
            .await;
        let ordinary = world.enroll(Enrolling::default()).await;
        // Metadata stays available: the reference in the run, and the artifact read without its text.
        let detail = one_run(&world, &ordinary, run_id).await;
        let references = detail["artifacts"].as_array().unwrap();
        let reference = references
            .iter()
            .find(|reference| reference["artifactId"] == "art-note")
            .unwrap();
        let revision = text(&reference["revision"]);
        assert_eq!(
            *reference,
            json!({
                "artifactId": "art-note",
                "stepRunId": "sr-note",
                "mediaType": "text/markdown",
                "revision": revision,
            })
        );
        let capabilities = session(&world, &ordinary).await["data"]["capabilities"].clone();
        assert!(!capabilities.as_array().unwrap().contains(&json!("artifact")));
        assert_eq!(
            artifact(&world, &ordinary, run_id, "art-note").await["data"],
            json!({
                "runId": run_id,
                "stepRunId": "sr-note",
                "artifactId": "art-note",
                "revision": revision,
                "mediaType": "text/markdown",
                "state": "redacted",
                "truncated": false,
            })
        );
        // An explicit `none` is the same as no grant.
        let declined = Enrolling {
            policy: bodies(ArtifactBodies::None),
            ..Enrolling::default()
        };
        let declined = world.enroll(declined).await;
        let read = json!({ "runId": run_id, "artifactId": "art-note" });
        for (device, method, params) in [
            (&ordinary, "mobile.artifact", read.clone()),
            (&declined, "mobile.artifact", read),
            (&ordinary, "mobile.run", json!({ "runId": run_id })),
            (&ordinary, "mobile.session", json!({})),
        ] {
            let reply = world.call(device, method, params).await;
            assert_eq!(reply["ok"], json!(true), "{reply}");
            let reply = stringify(&reply);
            assert!(!reply.contains(note) && !reply.contains("landlord"), "{reply}");
        }
        // The desktop reader still has the body: it is the phone that is not sent it.
        let params = json!({ "artifactId": "art-note" });
        let desktop = world.h.rpc(&world.h.tokens.owner, "artifacts.get", params).await;
        assert_includes(&desktop, json!({ "ok": true, "result": { "text": body } }));
        world.close().await;
    });
}

#[test]
fn sends_allowlisted_text_once_the_owner_grants_it_and_stops_when_the_grant_is_withdrawn() {
    run(async {
        let world = World::start().await;
        let note = "CANARY-NOTE-3d1e";
        let body = format!("# Notes\n\n{note}\n");
        let run_id = &*world.h.runs.alice;
        let recorded = || Recorded::markdown(run_id, "sr-note");
        recorded().put(&world, "art-note", &body).await;
        let device = world.enroll(Enrolling::default()).await;
        let shown = async |id: &str| artifact(&world, &device, run_id, id).await;
        let offered = async || {
            let packet = session(&world, &device).await;
            let capabilities = packet["data"]["capabilities"].as_array().unwrap();
            capabilities.contains(&json!("artifact"))
        };
        // The owner's grant, as `devices.setPolicy` records it: a new policy revision with it.
        let set_bodies = async |granted: ArtifactBodies, revision: &str| {
            change(&world, &device.enrollment_id, |record| {
                record.policy = bodies(granted);
                record.policy_revision = revision.to_owned();
            })
            .await;
        };
        assert_eq!(shown("art-note").await["data"]["state"], json!("redacted"));
        set_bodies(ArtifactBodies::Allowlisted, "policy-0002").await;
        assert!(offered().await);
        let packet = shown("art-note").await;
        assert_eq!(packet["context"]["policyRevision"], json!("policy-0002"));
        assert_includes(
            &packet["data"],
            json!({ "state": "available", "text": body, "truncated": false }),
        );
        // A type that is not allowlisted stays a state without text, grant or not.
        recorded()
            .of_type("application/json")
            .put(&world, "art-log", note)
            .await;
        assert_eq!(shown("art-log").await["data"].get("text"), None);
        set_bodies(ArtifactBodies::None, "policy-0003").await;
        assert!(!offered().await);
        let withheld = shown("art-note").await;
        assert_eq!(withheld["data"]["state"], json!("redacted"));
        assert!(!stringify(&withheld).contains(note));
        world.close().await;
    });
}

/// Changes one enrollment's record.
async fn change(world: &World, enrollment_id: &str, change: impl FnOnce(&mut DeviceRecord)) {
    let changed = world.registry.transaction(async |draft: &mut DeviceFile| {
        let mut devices = draft.devices.iter_mut();
        change(devices.find(|record| record.enrollment_id == enrollment_id).unwrap());
        Ok(())
    });
    changed.await.unwrap();
}

#[test]
fn refuses_an_artifact_of_another_run_in_or_out_of_scope_as_one_that_does_not_exist() {
    run(async {
        let world = World::start().await;
        let (h, runs) = (&world.h, &world.h.runs);
        h.put_artifact("art-alice", &runs.alice, "body of art-alice").await;
        h.put_artifact("art-bob", &runs.bob, "body of art-bob").await;
        let everything = world.enroll(granted(Enrolling::default())).await;
        let alice = world.enroll(granted(owned_by("alice"))).await;
        for (device, run_id, artifact_id) in [(&everything, &runs.bob, "art-bob"), (&alice, &runs.alice, "art-alice")] {
            let packet = artifact(&world, device, run_id, artifact_id).await;
            assert_eq!(packet["data"]["state"], json!("available"));
        }
        let ask = async |device: &Device, run_id: &str, artifact_id: &str| {
            let params = json!({ "runId": run_id, "artifactId": artifact_id });
            world.call(device, "mobile.artifact", params).await
        };
        let absent = ask(&alice, &runs.alice, "art-none").await;
        assert_fixed_error(&absent, MobileErrorCode::ArtifactMissing);
        for (device, run_id) in [
            // Substitution: bob's artifact asked for under a run the device may see.
            (&alice, &*runs.alice),
            (&everything, &*runs.alice),
            // The right run, outside the device's scope.
            (&alice, &*runs.bob),
            // A run that does not exist, naming a real artifact.
            (&everything, "run-that-does-not-exist"),
        ] {
            assert_eq!(ask(device, run_id, "art-bob").await, absent, "{run_id}");
        }
        world.close().await;
    });
}

// ------------------------------------------------------------------ what never leaves

const PROMPT: &str = "CANARY-PROMPT-7f3a";
const VARIABLE: &str = "CANARY-VAR-91bc";
const OUTPUT: &str = "CANARY-OUTPUT-22de";
const TOOL_ARGS: &str = "CANARY-TOOLARGS-5a10";
const PATH: &str = "/home/CANARY-PATH-c4d2/project";
const HOST: &str = "CANARY-HOST-88e1.internal.invalid";
const BODY: &str = "CANARY-BODY-03fa";
const ERROR: &str = "CANARY-ERROR-6b7c";
const OPTION: &str = "CANARY-OPTION-d9e0";
const ANSWER: &str = "CANARY-ANSWER-4c11";
/// A name its run protects: no reply holds it, whatever it may say of a file.
const PROTECTED_NAME: &str = "CANARY-PROTECTED-2e6f";
const NAME: &str = "CANARY-NAME-a7b3";
const CANARIES: [&str; 12] = [
    PROMPT,
    VARIABLE,
    OUTPUT,
    TOOL_ARGS,
    PATH,
    HOST,
    BODY,
    ERROR,
    OPTION,
    ANSWER,
    PROTECTED_NAME,
    NAME,
];

/// Takes the names of files out of a reply. `remote-files` tells a phone them in two places: the files
/// of a run or of what waits, and the one file `mobile.fileStat` describes.
fn without_file_names(mut reply: Json) -> Json {
    let forget = |file: &mut Json| {
        file.as_object_mut().unwrap().remove("name");
    };
    // `one_run` answers the packet's item; every other reply is whole.
    for item in ["", "/result/data/items"] {
        let Some(found) = reply.pointer_mut(item) else { continue };
        let items = match found {
            Json::Array(items) => &mut items[..],
            one => std::slice::from_mut(one),
        };
        for item in items {
            if let Some(Json::Array(files)) = item.pointer_mut("/files/items") {
                files.iter_mut().for_each(forget);
            }
        }
    }
    if let Some(file) = reply.pointer_mut("/result/file") {
        forget(file);
    }
    reply
}

/// A decision that holds a secret in every part of it.
fn hostile_ask(step_run_id: &str, request_id: &str) -> Json {
    json!({
        "stepRunId": step_run_id,
        "requestId": request_id,
        "kind": "decision",
        "question": PROMPT,
        "options": [{ "id": OPTION, "label": OPTION }],
        "context": { "tool": TOOL_ARGS, "path": PATH, "host": HOST },
    })
}

/// A failed run with a secret in its variables, its steps, its asks, its artifacts and its errors.
async fn plant(world: &World) -> String {
    let h = &world.h;
    let vars = json!({ "apiKey": VARIABLE, "prompt": PROMPT });
    let options = StartRunOptions {
        workflow_id: Some("gated".to_owned()),
        vars: Some(from_value(vars).unwrap()),
        ..StartRunOptions::default()
    };
    let run_id = h.orchestrator.start_run(options, None).await.unwrap();
    h.orchestrator.run(&run_id).await.unwrap();
    let step = "sr-canary";
    for (event, payload) in [
        ("vars.set", json!({ "vars": { "more": VARIABLE } })),
        (
            "step.scheduled",
            json!({ "stepRunId": step, "nodeId": "work", "nodeType": "agent", "attempt": 1 }),
        ),
        ("step.started", json!({ "stepRunId": step, "inputArtifactIds": [] })),
        (
            "agent.session.opened",
            json!({
                "stepRunId": step,
                "sessionId": "sess-canary",
                "agentId": "claude",
                "hostId": HOST,
                "cwd": PATH,
            }),
        ),
        (
            "agent.update",
            json!({
                "stepRunId": step,
                "sessionId": "sess-canary",
                "update": {
                    "kind": "text",
                    "text": OUTPUT,
                    "title": PATH,
                    "args": { "text": TOOL_ARGS, "length": TOOL_ARGS.len() },
                },
            }),
        ),
        (
            "step.waiting",
            json!({ "stepRunId": step, "on": "agent-turn", "detail": OUTPUT }),
        ),
        ("human.requested", hostile_ask(step, "ask-canary")),
        (
            "step.failed",
            json!({
                "stepRunId": step,
                "error": {
                    "code": "AGENT_TRANSPORT",
                    "message": ERROR,
                    "details": { "path": PATH, "host": HOST },
                },
                "willRetry": false,
            }),
        ),
        (
            "step.scheduled",
            json!({ "stepRunId": "sr-skip", "nodeId": "skip", "nodeType": "agent", "attempt": 1 }),
        ),
        ("step.skipped", json!({ "stepRunId": "sr-skip", "reason": OUTPUT })),
    ] {
        h.append(event, &run_id, payload).await;
    }
    // Bodies that are not served: structured text, bytes, and prose in a run of its own.
    let recorded = |media_type, extra| Recorded {
        extra,
        ..Recorded::markdown(&run_id, step).of_type(media_type)
    };
    let extra = json!({
        "name": NAME,
        "path": format!("{PATH}/out.json"),
        "data": { "secret": VARIABLE },
    });
    recorded("application/json", extra)
        .put(world, "art-canary-json", &stringify(&json!({ "token": BODY })))
        .await;
    let extra = json!({ "name": NAME, "path": format!("{PATH}/out.bin") });
    recorded("application/octet-stream", extra)
        .put(world, "art-canary-bin", BODY)
        .await;
    recorded("text/x-python", json!({}))
        .put(world, "art-canary-code", &format!("key = \"{BODY}\""))
        .await;
    let failed = json!({ "error": { "code": "INTERNAL", "message": ERROR } });
    h.append("run.failed", &run_id, failed).await;
    run_id
}

#[test]
fn sends_none_of_the_secrets_planted_in_a_run_its_steps_its_asks_its_artifacts_or_its_errors() {
    sends_none_of_the_secrets(false);
}

#[test]
fn sends_none_of_the_planted_secrets_with_remote_files_on_but_for_the_names_of_files() {
    let _flags = only_features(&["mobile-companion", "remote-files"]);
    sends_none_of_the_secrets(true);
}

fn sends_none_of_the_secrets(remote_files: bool) {
    run(async move {
        let world = World::start().await;
        let h = &world.h;
        let (alice, bob) = (&*h.runs.alice, &*h.runs.bob);
        // Granted artifact bodies, so the allowlisted text path is exercised too.
        let device = world.enroll(granted(Enrolling::default())).await;
        let run_id = &*plant(&world).await;
        // The same ask in a run that stays open, so it is in what waits when the phone reads.
        let alice_step = gate_step(&world, alice).await;
        let open = hostile_ask(&alice_step, "ask-canary-open");
        h.append("human.requested", alice, open).await;
        // And a file there whose name that run protects.
        Recorded {
            extra: json!({ "name": format!("{PROTECTED_NAME} plan") }),
            ..Recorded::markdown(alice, &alice_step).of_type("application/octet-stream")
        }
        .put(&world, "art-canary-protected", BODY)
        .await;
        let protected = ExecutionSensitivity {
            sensitive_names: Vec::new(),
            secrets: vec![json!(PROTECTED_NAME)],
        };
        h.stores.execution.add_sensitivity(alice, protected).await.unwrap();
        // An answered gate elsewhere: the answer is not a phone's to read either.
        let answered = json!({
            "stepRunId": gate_step(&world, bob).await,
            "requestId": h.gates.bob,
            "answer": ANSWER,
            "note": OUTPUT,
        });
        h.append("human.answered", bob, answered).await;

        // Planted for real: the logs hold every one of them, and the desktop's attention list shows the
        // question and its option.
        let mut logs = String::new();
        for id in [run_id, alice, bob] {
            logs.push_str(&stringify(&to_value(&h.stores.events.read(id).await.unwrap())));
        }
        for (at, canary) in CANARIES.into_iter().enumerate().filter(|(_, canary)| *canary != BODY) {
            assert!(logs.contains(canary), "the logs lack canary {at}");
        }
        assert!(logs.contains(&format!(r#""apiKey":"{VARIABLE}""#)));
        let desktop = stringify(&h.rpc(&h.tokens.owner, "inputs.list", json!({})).await["result"]);
        assert!(desktop.contains(PROMPT) && desktop.contains(OPTION));

        let mut replies = Vec::new();
        let waiting = world.call(&device, "mobile.attention", json!({})).await;
        assert!(stringify(&waiting).contains("ask-canary-open"));
        replies.push(waiting);
        for (method, params) in [
            ("mobile.session", json!({})),
            ("mobile.runs", json!({})),
            ("mobile.runs", json!({ "status": "failed" })),
            ("mobile.runs", json!({ "status": "waiting" })),
            ("mobile.runs", json!({ "limit": 1 })),
        ] {
            let reply = world.call(&device, method, params).await;
            assert_eq!(reply["ok"], json!(true), "{reply}");
            replies.push(reply);
        }
        let shown = each(&runs(&world, &device, json!({})).await, "runId");
        assert!(shown.iter().any(|id| id == run_id));
        for id in &shown {
            let one = one_run_with_files(&world, &device, id).await;
            assert_eq!(one.get("files").is_some(), remote_files, "{one}");
            for reference in one["artifacts"].as_array().unwrap() {
                let params = json!({ "runId": id, "artifactId": reference["artifactId"] });
                let reply = world.call(&device, "mobile.artifact", params).await;
                assert_eq!(reply["ok"], json!(true), "{reply}");
                replies.push(reply);
            }
            replies.push(one);
        }
        // Each file's description, and its bytes asked for by the hash the desktop knows.
        for id in [
            "art-canary-json",
            "art-canary-bin",
            "art-canary-code",
            "art-canary-protected",
        ] {
            let reference = json!({ "kind": "artifact", "artifactId": id });
            let hash = h.stores.artifacts.get(id).await.unwrap().unwrap().content_hash;
            let params = json!({ "ref": reference });
            let described = world.call(&device, "mobile.fileStat", params).await;
            assert_eq!(described["ok"], json!(remote_files), "{described}");
            let params = json!({ "ref": reference, "contentHash": hash, "offset": 0, "length": 1024 });
            let piece = world.call(&device, "mobile.filePiece", params).await;
            assert_eq!(piece["ok"], json!(false), "{piece}");
            replies.extend([described, piece]);
        }
        // Failures too: wrong ids, wrong shapes, and parameters that carry the secrets back in.
        for (method, params) in [
            ("mobile.run", json!({ "runId": PATH })),
            ("mobile.run", json!({ "runId": 7, "note": PROMPT })),
            ("mobile.artifact", json!({ "runId": run_id, "artifactId": NAME })),
            (
                "mobile.artifact",
                json!({ "runId": alice, "artifactId": "art-canary-json" }),
            ),
            ("mobile.attention", json!({ "cursor": BODY })),
            ("mobile.runs", json!({ "cursor": BODY, "status": PROMPT })),
            (
                "mobile.fileStat",
                json!({ "ref": { "kind": "artifact", "artifactId": NAME } }),
            ),
            (
                "mobile.fileStat",
                json!({ "ref": { "kind": "workspace", "runId": run_id, "path": PATH } }),
            ),
            (
                "mobile.filePiece",
                json!({ "ref": { "kind": "media", "runId": run_id, "mediaId": BODY }, "note": PROMPT }),
            ),
        ] {
            let reply = world.call(&device, method, params).await;
            assert_eq!(reply["ok"], json!(false), "{reply}");
            replies.push(reply);
        }
        let detail = one_run_with_files(&world, &device, run_id).await;
        assert_eq!(detail["status"], json!("failed"));
        let steps = detail["steps"].as_array().unwrap();
        for status in ["failed", "cancelled"] {
            assert!(steps.iter().any(|step| step["status"] == status), "{detail}");
        }
        assert_eq!(detail["artifacts"].as_array().unwrap().len(), 3);
        // An ordinary name is told with the flag on, in a file's own description and nowhere else.
        if remote_files {
            let alices = one_run_with_files(&world, &device, alice).await;
            let names = |run: &Json| {
                let files = run["files"]["items"].as_array().unwrap();
                files
                    .iter()
                    .map(|file| text(&file["name"]).to_owned())
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                names(&detail),
                [format!("{NAME}.json"), format!("{NAME}.bin"), "spec.md".to_owned()]
            );
            assert_eq!(names(&alices), ["[REDACTED] plan.md"]);
        }
        let wire = stringify(&to_value(&replies));
        for (at, canary) in CANARIES.into_iter().enumerate() {
            let told = remote_files && canary == NAME;
            assert_eq!(wire.contains(canary), told, "a reply and canary {at}");
        }
        let elsewhere: Vec<Json> = replies.into_iter().map(without_file_names).collect();
        assert!(!stringify(&to_value(&elsewhere)).contains(NAME));
        // Nor anything else of the host: the store directory and the deployment the harness names.
        for other in ["/srv/store", "/opt/orrery", "/etc/orrery", "Ship it?", "ship", "hold"] {
            assert!(!wire.contains(other), "{other}");
        }
        world.close().await;
    });
}

// ------------------------------------------------------------------ errors

#[test]
fn answers_bad_parameters_with_one_fixed_error_after_it_knows_who_is_asking() {
    run(async {
        let world = World::start().await;
        let phone = world.enroll(Enrolling::default()).await;
        for (method, params) in [
            ("mobile.session", json!({ "extra": true })),
            ("mobile.runs", json!({ "status": "exploded" })),
            ("mobile.runs", json!({ "limit": 101 })),
            ("mobile.run", json!({})),
            ("mobile.attention", json!({ "limit": 0 })),
            ("mobile.artifact", json!({ "runId": world.h.runs.alice })),
            ("mobile.artifact", unparseable()),
        ] {
            let refused = world.call(&phone, method, params).await;
            assert_fixed_error(&refused, MobileErrorCode::ProtocolMessage);
        }
        // A device credential that no enrollment names is refused before its parameters are read.
        let stray = device(&world.h, "stray-enrollment", &[MobilePermission::Read]).await;
        for method in MOBILE_READ_METHODS {
            for params in [json!({}), unparseable()] {
                let refused = world.h.rpc(&stray.token, method, params).await;
                assert_fixed_error(&refused, MobileErrorCode::AuthForbidden);
            }
        }
        world.close().await;
    });
}

// ------------------------------------------------------------------ authority

#[test]
fn refuses_a_revoked_device_with_the_transports_own_error_and_a_revoked_enrollment_as_forbidden() {
    run(async {
        let world = World::start().await;
        let device = world.enroll(Enrolling::default()).await;
        session(&world, &device).await;
        let revoked_at = Some(SystemClock.iso_now());
        change(&world, &device.enrollment_id, |record| record.revoked_at = revoked_at).await;
        for method in MOBILE_READ_METHODS {
            let refused = world.call(&device, method, json!({})).await;
            assert_fixed_error(&refused, MobileErrorCode::AuthForbidden);
        }
        let other = world.enroll(Enrolling::default()).await;
        assert!(world.h.credentials.revoke(&other.credential_id).await.unwrap());
        let refused = world.h.send(Some(&other.token), "mobile.session", json!({}), &[]).await;
        assert_eq!(refused.status, 401);
        assert_fixed_error(&refused.json(), MobileErrorCode::AuthInvalid);
        world.close().await;
    });
}

/// What a test does once, in the middle of the next read of a phone.
#[derive(Clone, Default)]
struct Interruption(Rc<RefCell<Option<LocalBoxFuture<'static, ()>>>>);

impl Interruption {
    async fn happen(&self) {
        let armed = self.0.take();
        if let Some(armed) = armed {
            armed.await;
        }
    }
}

/// The daemon's own stores of leases and artifacts, whose reads a test interrupts: every list of runs
/// asks for a run's lease, the one behind `mobile.attention` included.
struct Interrupted<T: ?Sized>(Rc<T>, Interruption);

#[async_trait(?Send)]
impl LeaseStore for Interrupted<dyn LeaseStore> {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.0.clock()
    }
    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.0.with_ownership(lease, write).await
    }
    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        self.0.acquire(request).await
    }
    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.0.renew(lease).await
    }
    async fn release(&self, lease: &Lease) -> Result<()> {
        self.0.release(lease).await
    }
    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.1.happen().await;
        self.0.get(resource).await
    }
    async fn list(&self) -> Result<Vec<Lease>> {
        self.0.list().await
    }
    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.0.force_release(resource).await
    }
}

#[async_trait(?Send)]
impl ArtifactReads for Interrupted<dyn ArtifactReads> {
    async fn run(&self, artifact_id: &str) -> Result<Option<String>> {
        self.0.run(artifact_id).await
    }
    async fn get(&self, run_id: &str, artifact_id: &str, max_bytes: i64) -> Result<ArtifactsGetResult> {
        self.1.happen().await;
        self.0.get(run_id, artifact_id, max_bytes).await
    }
}

/// What happens to a device in the middle of a read.
#[derive(Clone, Copy, Debug)]
enum Move {
    Nothing,
    CredentialRevoked,
    EnrollmentRevoked,
    PolicyRevised,
    BodiesWithdrawn,
}

impl Move {
    async fn make(self, world: &World, enrollment_id: &str, credential_id: &str) {
        let change = async |edit: fn(&mut DeviceRecord)| change(world, enrollment_id, edit).await;
        match self {
            Move::Nothing => {}
            Move::CredentialRevoked => assert!(world.h.credentials.revoke(credential_id).await.unwrap()),
            Move::EnrollmentRevoked => change(|record| record.revoked_at = Some(SystemClock.iso_now())).await,
            Move::PolicyRevised => change(|record| record.policy_revision = "policy-0002".to_owned()).await,
            Move::BodiesWithdrawn => change(|record| record.policy = bodies(ArtifactBodies::None)).await,
        }
    }
}

#[test]
fn rechecks_after_each_await_a_read_in_progress_when_authority_moves_is_refused_whole() {
    run(async {
        let interruption = Interruption::default();
        let inside = interruption.clone();
        let world = World::with(None, move |options| {
            let sources = options.operator.as_mut().unwrap();
            let leases = sources.leases.take().unwrap();
            sources.leases = Some(Rc::new(Interrupted(leases, inside.clone())));
            let artifacts = sources.artifacts.take().unwrap();
            sources.artifacts = Some(Rc::new(Interrupted(artifacts, inside)));
        });
        let world = Rc::new(world.await);
        let run_id = &*world.h.runs.alice;
        Recorded::markdown(run_id, "sr-1").put(&world, "art-1", "x").await;
        let reads = [
            ("mobile.runs", json!({})),
            ("mobile.run", json!({ "runId": run_id })),
            ("mobile.attention", json!({})),
            ("mobile.artifact", json!({ "runId": run_id, "artifactId": "art-1" })),
        ];
        for (code, during) in [
            (Some(MobileErrorCode::AuthInvalid), Move::CredentialRevoked),
            (Some(MobileErrorCode::AuthForbidden), Move::EnrollmentRevoked),
            (Some(MobileErrorCode::AuthForbidden), Move::PolicyRevised),
            // The body grant withdrawn mid-read, even without a new revision, refuses the reply.
            (Some(MobileErrorCode::AuthForbidden), Move::BodiesWithdrawn),
            // Unmoved, the same reads answer.
            (None, Move::Nothing),
        ] {
            for (method, params) in &reads {
                println!("{during:?} during {method}");
                // A fresh device per read: each move is made once, while that one read waits.
                let device = world.enroll(granted(Enrolling::default())).await;
                let (moved, enrollment, credential) = (
                    world.clone(),
                    device.enrollment_id.clone(),
                    device.credential_id.clone(),
                );
                let armed = async move { during.make(&moved, &enrollment, &credential).await };
                interruption.0.replace(Some(Box::pin(armed)));
                let reply = world.call(&device, method, params.clone()).await;
                assert!(interruption.0.borrow().is_none(), "nothing happened during the read");
                match code {
                    Some(code) => assert_fixed_error(&reply, code),
                    None => assert_eq!(reply["ok"], json!(true), "{reply}"),
                }
            }
        }
        world.close().await;
    });
}

// ------------------------------------------------------------------ a device holding mobile.read over every operation

/// One way in: a call at a time on a listener, or a socket that stays open.
enum Way {
    Http(Listener),
    Socket(Box<Client>),
}

impl Way {
    async fn call(&mut self, world: &World, device: &Device, method: &str, params: Json) -> Json {
        match self {
            Way::Http(on) => post(&world.h.daemon, *on, &device.token, method, params).await.json(),
            Way::Socket(client) => client.call(method, params).await,
        }
    }
}

/// Everything a call could have moved. `last_seen_at` is the one thing a read may write.
async fn everything(world: &World) -> (Json, Vec<String>, DeviceFile, Vec<Option<String>>) {
    let h = &world.h;
    let inputs = h.rpc(&h.tokens.owner, "inputs.list", json!({})).await;
    let inputs = inputs["result"]["inputs"].as_array().unwrap().iter();
    let mut registry = world.registry.read().unwrap();
    for record in &mut registry.devices {
        record.last_seen_at = None;
    }
    let owners = [&h.runs.alice, &h.runs.bob, &h.runs.legacy].map(|id| h.ownership.owner(id).unwrap());
    (
        journals(h).await,
        inputs.map(|input| text(&input["id"]).to_owned()).collect(),
        registry,
        owners.to_vec(),
    )
}

async fn reaches_the_five_reads_and_nothing_else(open: impl AsyncFnOnce(&World, &Device) -> Way) {
    let world = World::with(None, |options| {
        let beside = options.devices.as_ref().unwrap().push_file.clone().unwrap();
        let socket_path = beside.with_file_name("ingress.sock");
        options.tailnet_ingress = cfg!(target_os = "linux").then(|| orrery_server::TailnetIngressOptions {
            socket_path: socket_path.to_str().unwrap().to_owned(),
            app_capability: None,
        });
    });
    let world = world.await;
    let device = world.enroll(Enrolling::default()).await;
    let way = &mut open(&world, &device).await;
    let before = everything(&world).await;
    let mut forbidden = Vec::new();
    // The two push address methods write the device's own address and are walked in push.rs.
    let walked = inventory()
        .into_iter()
        .filter(|method| !MOBILE_PUSH_METHODS.contains(method));
    for method in walked.chain(["no.such.method"]) {
        // The feed and renewal are the device's too, and are walked in watch.rs: a renewal moves the
        // registry, which is exactly what this sweep holds still.
        if [MOBILE_WATCH_METHOD, MOBILE_RENEW_METHOD].contains(&method) {
            continue;
        }
        // The command methods need the shared keyed services this harness does not run, so they are not
        // registered here at all; commands.rs walks them where they are. The file methods need the
        // `remote-files` flag, which is off here: files.rs.
        if MOBILE_COMMAND_METHODS.contains(&method) || MOBILE_FILE_METHODS.contains(&method) {
            let absent = way.call(&world, &device, method, json!({})).await;
            assert_code(&absent, "PROTOCOL_METHOD", method);
            continue;
        }
        let bad = way.call(&world, &device, method, unparseable()).await;
        let plain = way.call(&world, &device, method, json!({})).await;
        if !MOBILE_READ_METHODS.contains(&method) {
            assert_forbidden(&bad, method);
            assert_forbidden(&plain, method);
            forbidden.extend([method, method]);
            continue;
        }
        // Past the fence, a read answers, or refuses its parameters with the fixed error.
        assert_fixed_error(&bad, MobileErrorCode::ProtocolMessage);
        if [MOBILE_RUN_METHOD, MOBILE_ARTIFACT_METHOD].contains(&method) {
            assert_fixed_error(&plain, MobileErrorCode::ProtocolMessage);
        } else {
            let context = json!({ "enrollmentId": device.enrollment_id });
            assert_includes(&plain, json!({ "ok": true, "result": { "context": context } }));
        }
    }
    // Reads that succeed, with real parameters, move nothing either.
    for (method, params) in [
        ("mobile.run", json!({ "runId": world.h.runs.alice })),
        ("mobile.runs", json!({ "status": "waiting", "limit": 1 })),
        ("mobile.attention", json!({ "limit": 1 })),
    ] {
        let reply = way.call(&world, &device, method, params).await;
        assert_eq!(reply["ok"], json!(true), "{method}: {reply}");
    }
    assert_eq!(everything(&world).await, before);
    // A read is not a mutation: the audit log holds this device's denials and nothing else.
    let audited = world.h.audited().into_iter();
    let mine: Vec<Json> = audited
        .filter(|record| record["actor"]["credential"] == json!(device.credential_id))
        .collect();
    for record in &mine {
        assert_eq!(record["event"], json!("authz.denied"));
    }
    let denied: Vec<&str> = mine.iter().map(|record| text(&record["operation"])).collect();
    assert_eq!(denied, forbidden);
    world.close().await;
}

#[test]
fn a_device_reaches_the_five_reads_and_nothing_else_on_rpc_and_changes_nothing() {
    run(reaches_the_five_reads_and_nothing_else(async |_, _| {
        Way::Http(Listener::Main)
    }));
}

#[test]
fn a_device_reaches_the_five_reads_and_nothing_else_on_the_socket_and_changes_nothing() {
    run(reaches_the_five_reads_and_nothing_else(async |world, device| {
        Way::Socket(Box::new(Client::open_as(&world.h.daemon, &device.token).await))
    }));
}

#[cfg(target_os = "linux")]
#[test]
fn a_device_reaches_the_five_reads_and_nothing_else_on_the_ingress_listener_and_changes_nothing() {
    run(reaches_the_five_reads_and_nothing_else(async |_, _| {
        Way::Http(Listener::Ingress)
    }));
}
