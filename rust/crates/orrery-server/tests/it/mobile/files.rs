//! A run's files on a paired phone (#2548, protocol 2.198), over real HTTP: whose they are, what a
//! phone without the owner's grant is told, what changes in the middle of a file, and that with the flag
//! `remote-files` off none of it exists. Synthetic values only. From
//! packages/daemon/test/mobile-files.test.ts; its cases without a daemon are in orrery-dashboard's
//! mobile_files_test.rs, and the one about alerts is in push.rs.

use orrery_auth::devices::{ArtifactBodies, DeviceFile, DevicePolicyRecord, DeviceRecord};
use orrery_auth::principal::{ResourceScope, RunScope};
use orrery_base::{Json, SystemClock, json};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_core::util::hash::sha256_bytes;
use orrery_js::buffer::from_base64;
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::AgentMedia;
use orrery_protocol::mobile::MobileErrorCode;
use orrery_protocol::mobile_files::*;
use orrery_store::{ExecutionSensitivity, file_stores};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use super::{Device, Enrolling, World, all, assert_fixed_error, read_only, scope};
use crate::auth_device_fence::assert_code;
use crate::phone::text;
use crate::support::run;

pub const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const SECRET: &str = "hunter2-synthetic-value";
const PIECE: usize = MOBILE_FILE_PIECE_BYTES as usize;

/// A daemon that serves files to phones.
async fn start() -> (World, OnlyFeatures) {
    let flags = only_features(&["mobile-companion", "remote-files"]);
    (World::start().await, flags)
}

fn granted() -> DevicePolicyRecord {
    DevicePolicyRecord {
        artifact_bodies: Some(ArtifactBodies::Allowlisted),
        ..read_only()
    }
}

impl World {
    async fn phone(&self, policy: DevicePolicyRecord) -> Device {
        self.phone_of("owner", all(), policy).await
    }

    async fn phone_of(&self, principal: &'static str, scope: ResourceScope, policy: DevicePolicyRecord) -> Device {
        let enrolling = Enrolling {
            principal,
            scope,
            policy,
            ..Enrolling::default()
        };
        self.enroll(enrolling).await
    }

    async fn change(&self, device: &Device, change: impl FnOnce(&mut DeviceRecord)) {
        let changed = self.registry.transaction(async |draft: &mut DeviceFile| {
            let mut named = draft.devices.iter_mut();
            change(
                named
                    .find(|record| record.enrollment_id == device.enrollment_id)
                    .unwrap(),
            );
            Ok(())
        });
        changed.await.unwrap();
    }

    async fn protect(&self, run_id: &str, secret: &str) {
        let more = ExecutionSensitivity {
            sensitive_names: Vec::new(),
            secrets: vec![json!(secret)],
        };
        let execution = &self.h.stores.execution;
        execution.add_sensitivity(run_id, more).await.unwrap();
    }

    /// What a successful call answers.
    async fn answer(&self, device: &Device, method: &str, params: Json) -> Json {
        let reply = self.call(device, method, params).await;
        assert_eq!(reply["ok"], json!(true), "{method}: {}", reply["error"]);
        reply["result"].clone()
    }

    /// A description, held to the contract: the schema a consumer reads it with drops nothing.
    async fn stat(&self, device: &Device, r#ref: &Json) -> Json {
        let result = self.answer(device, "mobile.fileStat", json!({ "ref": r#ref })).await;
        assert_eq!(MOBILE_FILE_STAT_RESULT_SCHEMA.safe_parse(&result).as_ref(), Ok(&result));
        let context = json!({ "enrollmentId": device.enrollment_id, "policyRevision": "policy-0001" });
        assert_includes(&result, json!({ "context": context }));
        result
    }

    /// The bytes of a file, fetched piece by piece.
    async fn fetch(&self, device: &Device, r#ref: &Json) -> Vec<u8> {
        let described = self.stat(device, r#ref).await;
        assert_eq!(described["state"], json!("available"));
        let (size, hash) = (&described["file"]["size"], text(&described["contentHash"]));
        let mut whole = Vec::new();
        while json!(whole.len()) != *size {
            let params = piece_of(r#ref, hash, whole.len());
            let piece = self.answer(device, "mobile.filePiece", params).await;
            assert_includes(
                &piece,
                json!({ "offset": whole.len(), "size": size, "contentHash": hash }),
            );
            let bytes = from_base64(text(&piece["data"]));
            assert!(!bytes.is_empty());
            whole.extend(bytes);
        }
        assert_eq!(sha256_bytes(&whole), hash);
        whole
    }

    async fn capabilities(&self, device: &Device) -> Json {
        self.answer(device, "mobile.session", json!({})).await["data"]["capabilities"].clone()
    }

    /// The one item of `mobile.run`.
    async fn run_item(&self, device: &Device, run_id: &str) -> Json {
        self.answer(device, "mobile.run", json!({ "runId": run_id })).await["data"]["items"][0].clone()
    }

    async fn waiting(&self, device: &Device) -> Vec<Json> {
        let packet = self.answer(device, "mobile.attention", json!({})).await;
        packet["data"]["items"].as_array().unwrap().clone()
    }
}

fn piece_of(r#ref: &Json, content_hash: &str, offset: usize) -> Json {
    json!({ "ref": r#ref, "contentHash": content_hash, "offset": offset, "length": MOBILE_FILE_PIECE_BYTES })
}

/// `params` with `member` set to `to`.
fn with(params: &Json, member: &str, to: Json) -> Json {
    let mut params = params.clone();
    params[member] = to;
    params
}

/// A file that a run made.
pub struct Made {
    pub id: String,
    pub r#ref: Json,
    pub hash: String,
}

/// `length` bytes that look like a picture, no two of them the same.
fn picture(length: usize) -> Vec<u8> {
    let noise = (0..).flat_map(|_| sha256_bytes(new_id(IdPrefix::Media).as_bytes()).into_bytes());
    PNG.iter().copied().chain(noise).take(length).collect()
}

/// Bytes an agent returned in one of its updates.
struct Returned<'a> {
    name: Option<&'a str>,
    step_run_id: &'a str,
    media_type: &'a str,
}

impl Default for Returned<'_> {
    fn default() -> Self {
        Returned {
            name: None,
            step_run_id: "s1",
            media_type: "image/png",
        }
    }
}

impl<'a> Returned<'a> {
    fn named(name: &'a str) -> Self {
        Returned {
            name: Some(name),
            ..Returned::default()
        }
    }

    /// Keeps `bytes` as media that an update of `run_id` names.
    async fn keep(self, world: &World, run_id: &str, bytes: &[u8]) -> Made {
        let hash = world
            .h
            .stores
            .media
            .as_ref()
            .unwrap()
            .put(bytes.to_vec())
            .await
            .unwrap();
        let id = new_id(IdPrefix::Media);
        let mut media = AgentMedia::new(id.clone(), self.media_type.to_owned(), bytes.len() as i64, hash.clone());
        media.name = self.name.map(str::to_owned);
        let update = json!({ "kind": "tool_call_update", "media": [to_value(&media)] });
        let payload = json!({ "stepRunId": self.step_run_id, "sessionId": "a1", "update": update });
        world.h.append("agent.update", run_id, payload).await;
        let r#ref = json!({ "kind": "media", "runId": run_id, "mediaId": id });
        Made { id, r#ref, hash }
    }
}

/// Records `bytes` as an artifact of `run_id`, with the members of `more` in place of the usual ones.
pub async fn recorded(world: &World, run_id: &str, bytes: &[u8], more: Json) -> Made {
    let (id, hash) = (new_id(IdPrefix::Artifact), sha256_bytes(bytes));
    let mut artifact = json!({
        "id": id,
        "kind": "generic",
        "name": "shot",
        "mediaType": "image/png",
        "contentHash": hash,
        "size": bytes.len(),
        "version": 1,
        "producedBy": { "runId": run_id, "stepRunId": "s1" },
        "parents": [],
        "data": {},
        "createdAt": "1970-01-01T00:00:00.000Z",
    });
    for (name, value) in more.as_object().unwrap() {
        artifact[name] = value.clone();
    }
    let stored = from_value(artifact.clone()).unwrap();
    world.h.stores.artifacts.put(stored, bytes.to_vec()).await.unwrap();
    let payload = json!({ "stepRunId": "s1", "artifact": artifact });
    world.h.append("artifact.recorded", run_id, payload).await;
    let r#ref = json!({ "kind": "artifact", "artifactId": id });
    Made { id, r#ref, hash }
}

/// A member of a list of files.
fn row(made: &Made, step_run_id: &str, name: &str, media_type: &str, size: usize) -> Json {
    json!({ "ref": made.r#ref, "stepRunId": step_run_id, "name": name, "mediaType": media_type, "size": size })
}

// ------------------------------------------------------------------ a phone the owner granted artifact bodies

#[test]
fn a_granted_phone_fetches_what_an_agent_returned_and_a_step_recorded_byte_for_byte() {
    run(async {
        let (world, _flags) = start().await;
        let device = world.phone(granted()).await;
        assert_eq!(
            world.capabilities(&device).await,
            json!(["runs", "attention", "artifact", "watch", "files", "fileBodies"])
        );
        let (alice, bytes) = (&*world.h.runs.alice, picture(PIECE * 2 + 77));
        let media = Returned::named("../shots/checkout.png")
            .keep(&world, alice, &bytes)
            .await;
        let named = json!({ "name": "page", "path": "/tmp/x/page.png" });
        let artifact = recorded(&world, alice, &bytes, named).await;
        assert_includes(
            &world.stat(&device, &media.r#ref).await,
            json!({
                "state": "available",
                "ref": media.r#ref,
                "file": { "name": "checkout.png", "mediaType": "image/png", "size": bytes.len() },
                "contentHash": media.hash,
            }),
        );
        for made in [&media, &artifact] {
            assert!(world.fetch(&device, &made.r#ref).await == bytes);
        }
        // The end is an empty piece; past it, a longer piece or a stray parameter is refused.
        let end = piece_of(&media.r#ref, &media.hash, bytes.len());
        let end = world.answer(&device, "mobile.filePiece", end).await;
        assert_eq!(MOBILE_FILE_PIECE_RESULT_SCHEMA.safe_parse(&end).as_ref(), Ok(&end));
        assert_eq!(end["data"], json!(""));
        let first = piece_of(&media.r#ref, &media.hash, 0);
        for params in [
            with(&first, "offset", json!(bytes.len() + 1)),
            with(&first, "length", json!(PIECE + 1)),
            with(&first, "path", json!("x")),
        ] {
            let refused = world.call(&device, "mobile.filePiece", params).await;
            assert_fixed_error(&refused, MobileErrorCode::ProtocolMessage);
        }
        world.close().await;
    });
}

#[test]
fn a_phone_is_answered_what_the_shared_fixtures_hold() {
    run(async {
        let _flags = only_features(&["mobile-companion", "remote-files"]);
        let store = tempfile::tempdir().unwrap();
        let stores = file_stores(store.path().to_str().unwrap(), None, None).unwrap();
        let world = World::over(Some(stores), None, |_| {}).await;
        let fixtures = include_str!("../../../../../../packages/protocol/fixtures/mobile-v1/files.json");
        let fixtures = parse(fixtures).unwrap();
        let members = |value: &Json| {
            let members = value.as_object().unwrap_or_else(|| panic!("no members: {value}"));
            let mut members: Vec<String> = members.keys().cloned().collect();
            members.sort_unstable();
            members
        };
        let (device, names_only) = (world.phone(granted()).await, world.phone(read_only()).await);
        let alice = &*world.h.runs.alice;
        let media = Returned::named("checkout.png").keep(&world, alice, &picture(100)).await;
        let first = piece_of(&media.r#ref, &media.hash, 0);
        let described = world.stat(&device, &media.r#ref).await;
        assert_eq!(members(&described), members(&fixtures["stat"]));
        let piece = world.answer(&device, "mobile.filePiece", first.clone()).await;
        assert_eq!(members(&piece), members(&fixtures["piece"]));
        let withheld = world.stat(&names_only, &media.r#ref).await;
        assert_eq!(members(&withheld), members(&fixtures["stat-withheld"]));
        let refused = world.call(&names_only, "mobile.filePiece", first.clone()).await;
        assert_eq!(refused["error"], fixtures["piece-refused-device"]);
        let changed = with(&first, "contentHash", json!("0".repeat(64)));
        let changed = world.call(&device, "mobile.filePiece", changed).await;
        assert_eq!(changed["error"], fixtures["piece-changed"]);
        std::fs::remove_file(store.path().join("media").join(&media.hash)).unwrap();
        let gone = world.stat(&device, &media.r#ref).await;
        assert_eq!(gone["state"], json!("gone"));
        assert_eq!(members(&gone), members(&fixtures["stat-omitted"]));
        let listed = &world.run_item(&device, alice).await["files"];
        let canonical = &fixtures["run"]["data"]["items"][0]["files"];
        assert_eq!(members(listed), members(canonical));
        assert_eq!(members(&listed["items"][0]), members(&canonical["items"][0]));
        world.close().await;
    });
}

#[test]
fn a_phone_gets_no_bytes_of_a_type_phones_are_not_sent_whatever_its_producer_calls_it() {
    run(async {
        let (world, _flags) = start().await;
        let device = world.phone(granted()).await;
        let page = "<html><script>1</script></html>";
        for (bytes, name, called, media_type) in [
            ("# Notes", "notes.md", "text/markdown", "text/markdown"),
            ("<svg/>", "a.svg", "image/svg+xml", "image/svg+xml"),
            (page, "b.png", "image/png", "application/octet-stream"),
        ] {
            let more = json!({ "name": name, "mediaType": called });
            let file = recorded(&world, &world.h.runs.alice, bytes.as_bytes(), more).await;
            let described = world.stat(&device, &file.r#ref).await;
            let shown = json!({ "mediaType": media_type, "size": bytes.len() });
            assert_includes(&described, json!({ "state": "withheld", "file": shown }));
            assert_eq!(described.get("contentHash"), None);
            let piece = piece_of(&file.r#ref, &file.hash, 0);
            let refused = world.call(&device, "mobile.filePiece", piece).await;
            assert_fixed_error(&refused, MobileErrorCode::AuthForbidden);
        }
        world.close().await;
    });
}

// ------------------------------------------------------------------ a phone without that grant

#[test]
fn a_phone_without_the_grant_is_told_names_types_and_sizes_and_gets_no_hash_and_no_bytes() {
    run(async {
        let (world, _flags) = start().await;
        let none = DevicePolicyRecord {
            artifact_bodies: Some(ArtifactBodies::None),
            ..read_only()
        };
        for policy in [read_only(), none] {
            let device = world.phone(policy).await;
            let listed = world.capabilities(&device).await;
            assert_eq!(listed, json!(["runs", "attention", "watch", "files"]));
            let alice = &*world.h.runs.alice;
            let media = Returned::named("checkout.png").keep(&world, alice, &picture(100)).await;
            let described = world.stat(&device, &media.r#ref).await;
            let shown = json!({ "name": "checkout.png", "size": 100 });
            assert_includes(&described, json!({ "state": "withheld", "file": shown }));
            let piece = piece_of(&media.r#ref, &media.hash, 0);
            let refused = world.call(&device, "mobile.filePiece", piece).await;
            assert_fixed_error(&refused, MobileErrorCode::AuthForbidden);
            let listed = world.run_item(&device, alice).await["files"].clone();
            let last = listed["items"].as_array().unwrap().last();
            assert_eq!(last, Some(&row(&media, "s1", "checkout.png", "image/png", 100)));
            assert!(!stringify(&json!([described, refused, listed])).contains(&media.hash));
        }
        world.close().await;
    });
}

#[test]
fn a_phone_without_the_grant_is_not_told_why_nobody_is_sent_a_file() {
    run(async {
        let (world, _flags) = start().await;
        let alice = &*world.h.runs.alice;
        let holds = [PNG, SECRET.as_bytes()].concat();
        let media = Returned::default().keep(&world, alice, &holds).await;
        world.protect(alice, SECRET).await;
        let told = world.stat(&world.phone(read_only()).await, &media.r#ref).await;
        let (context, as_of) = (&told["context"], &told["asOf"]);
        let expected = json!({ "context": context, "asOf": as_of, "ref": media.r#ref, "state": "withheld" });
        assert_eq!(told, expected);
        let told = world.stat(&world.phone(granted()).await, &media.r#ref).await;
        assert_eq!(told["state"], json!("protected"));
        world.close().await;
    });
}

// ------------------------------------------------------------------ which files

#[test]
fn files_are_an_artifact_or_a_media_item_and_no_other_kind() {
    run(async {
        let (world, _flags) = start().await;
        let device = world.phone(granted()).await;
        for r#ref in [
            json!({ "kind": "workspace", "runId": world.h.runs.alice, "path": "notes.txt" }),
            json!({ "kind": "artifact", "artifactId": "a", "path": "/etc/hosts" }),
            json!({ "kind": "media", "mediaId": "m" }),
            json!({ "path": "/etc/hosts" }),
            json!("x"),
        ] {
            let piece = piece_of(&r#ref, &"0".repeat(64), 0);
            for (method, params) in [
                ("mobile.fileStat", json!({ "ref": r#ref })),
                ("mobile.filePiece", piece),
            ] {
                let refused = world.call(&device, method, params).await;
                assert_fixed_error(&refused, MobileErrorCode::ProtocolMessage);
            }
        }
        world.close().await;
    });
}

#[test]
fn a_run_out_of_scope_another_runs_media_no_step_and_nothing_at_all_answer_the_same() {
    run(async {
        let (world, _flags) = start().await;
        let device = world.phone_of("alice", scope(None, RunScope::Owned), granted()).await;
        let (alice, bob) = (&*world.h.runs.alice, &*world.h.runs.bob);
        let mine = Returned::default().keep(&world, alice, &picture(100)).await;
        let theirs = Returned::default().keep(&world, bob, &picture(100)).await;
        let their_artifact = recorded(&world, bob, &picture(100), json!({})).await;
        let of_no_step = json!({ "producedBy": { "runId": alice } });
        let orphan = recorded(&world, alice, &picture(100), of_no_step).await;
        assert_eq!(world.stat(&device, &mine.r#ref).await["state"], json!("available"));
        for (r#ref, hash) in [
            (theirs.r#ref.clone(), &theirs.hash),
            (their_artifact.r#ref, &their_artifact.hash),
            (orphan.r#ref, &orphan.hash),
            (with(&theirs.r#ref, "runId", json!(alice)), &theirs.hash),
            (with(&theirs.r#ref, "runId", json!("../runs/x")), &theirs.hash),
            (json!({ "kind": "artifact", "artifactId": "art_none" }), &theirs.hash),
        ] {
            let piece = piece_of(&r#ref, hash, 0);
            for (method, params) in [
                ("mobile.fileStat", json!({ "ref": r#ref })),
                ("mobile.filePiece", piece),
            ] {
                let refused = world.call(&device, method, params).await;
                assert_fixed_error(&refused, MobileErrorCode::ArtifactMissing);
            }
        }
        // The owner's phone, whose scope is everything, reads the one of the other run.
        let owner = world.phone(granted()).await;
        assert_eq!(world.stat(&owner, &theirs.r#ref).await["state"], json!("available"));
        world.close().await;
    });
}

// ------------------------------------------------------------------ in the middle of a file

/// A phone that described a file and has the first of its two pieces.
struct Begun {
    device: Device,
    media: Made,
    next: Json,
}

async fn begin(world: &World) -> Begun {
    let device = world.phone(granted()).await;
    let bytes = [&picture(PIECE)[..], SECRET.as_bytes()].concat();
    let media = Returned::default().keep(world, &world.h.runs.alice, &bytes).await;
    world.stat(&device, &media.r#ref).await;
    let first = piece_of(&media.r#ref, &media.hash, 0);
    world.answer(&device, "mobile.filePiece", first).await;
    let next = piece_of(&media.r#ref, &media.hash, PIECE);
    Begun { device, media, next }
}

#[test]
fn a_file_that_is_not_sent_any_more_ends_the_download_and_describing_it_again_says_so() {
    run(async {
        let (world, _flags) = start().await;
        let Begun { device, media, next } = begin(&world).await;
        world.protect(&world.h.runs.alice, SECRET).await;
        let refused = world.call(&device, "mobile.filePiece", next).await;
        assert_fixed_error(&refused, MobileErrorCode::ArtifactMissing);
        let again = world.stat(&device, &media.r#ref).await;
        let (context, as_of) = (&again["context"], &again["asOf"]);
        let expected = json!({ "context": context, "asOf": as_of, "ref": media.r#ref, "state": "protected" });
        assert_eq!(again, expected);
        assert!(!stringify(&json!([refused, again])).contains(SECRET));
        world.close().await;
    });
}

#[test]
fn a_revoked_credential_a_revoked_enrollment_and_a_withdrawn_grant_each_end_the_download() {
    run(async {
        let (world, _flags) = start().await;
        let one = begin(&world).await;
        assert!(world.h.credentials.revoke(&one.device.credential_id).await.unwrap());
        let refused = world.call(&one.device, "mobile.filePiece", one.next).await;
        assert_code(&refused, "AUTH_INVALID", "a revoked credential");

        let two = begin(&world).await;
        let revoked_at = orrery_base::Clock::iso_now(&SystemClock);
        let revoke = |record: &mut DeviceRecord| record.revoked_at = Some(revoked_at);
        world.change(&two.device, revoke).await;
        let refused = world.call(&two.device, "mobile.filePiece", two.next).await;
        assert_fixed_error(&refused, MobileErrorCode::AuthForbidden);

        let three = begin(&world).await;
        world.change(&three.device, |record| record.policy = read_only()).await;
        let refused = world.call(&three.device, "mobile.filePiece", three.next).await;
        assert_fixed_error(&refused, MobileErrorCode::AuthForbidden);
        let described = world.stat(&three.device, &three.media.r#ref).await;
        assert_eq!(described["state"], json!("withheld"));
        world.close().await;
    });
}

/// Not in the TypeScript tests, whose case of this stands on a cache without the two kinds of file.
#[test]
fn a_piece_spends_an_artifact_read_each_time_its_file_has_to_be_prepared_again() {
    run(async {
        let (world, _flags) = start().await;
        let (alice, bytes) = (&*world.h.runs.alice, picture(100));
        for made in [
            Returned::default().keep(&world, alice, &bytes).await,
            recorded(&world, alice, &bytes, json!({})).await,
        ] {
            let device = world.phone(granted()).await;
            world.stat(&device, &made.r#ref).await;
            let first = piece_of(&made.r#ref, &made.hash, 0);
            let mut prepared = 0;
            let refused = loop {
                // Another value to look for, so what is held is no longer what is sent.
                world.protect(alice, &format!("{}-{prepared}", made.id)).await;
                let reply = world.call(&device, "mobile.filePiece", first.clone()).await;
                if reply["ok"] != json!(true) {
                    break reply;
                }
                prepared += 1;
                assert!(prepared < 200, "never refused");
            };
            assert_eq!(refused["error"]["code"], json!("MOBILE_RATE_LIMITED"));
            // The description spent one of the 20. They come back over the minute, so a slow machine has more.
            assert!(prepared >= 19, "{prepared}");
        }
        world.close().await;
    });
}

#[test]
fn a_phone_fetches_25_mib_in_one_go_with_the_reads_the_app_makes_beside_it() {
    run(async {
        let (world, _flags) = start().await;
        let device = world.phone(granted()).await;
        let mut bytes = vec![7; 25 * 1024 * 1024];
        bytes[..PNG.len()].copy_from_slice(PNG);
        let media = Returned::default().keep(&world, &world.h.runs.alice, &bytes).await;
        assert!(world.fetch(&device, &media.r#ref).await == bytes);
        world.answer(&device, "mobile.runs", json!({})).await;
        world.close().await;
    });
}

// ------------------------------------------------------------------ the files a phone sees listed

#[test]
fn listed_are_a_runs_own_files_oldest_first_with_their_step_and_no_protected_value_in_a_name() {
    run(async {
        let (world, _flags) = start().await;
        let device = world.phone(granted()).await;
        let (alice, bob) = (&*world.h.runs.alice, &*world.h.runs.bob);
        let named = json!({ "name": format!("{SECRET} plan") });
        let first = recorded(&world, alice, &picture(100), named).await;
        let second = Returned {
            step_run_id: "s2",
            ..Returned::named("a.png")
        };
        let second = second.keep(&world, alice, &picture(100)).await;
        let third = Returned {
            media_type: "audio/mpeg",
            ..Returned::default()
        };
        let third = third.keep(&world, alice, b"x").await;
        Returned::named("not-mine.png").keep(&world, bob, &picture(100)).await;
        world.protect(alice, SECRET).await;
        assert_eq!(
            world.run_item(&device, alice).await["files"],
            json!({
                "completeness": "complete",
                "items": [
                    row(&first, "s1", "[REDACTED] plan.png", "image/png", 100),
                    row(&second, "s2", "a.png", "image/png", 100),
                    row(&third, "s1", "audio.mp3", "audio/mpeg", 1),
                ],
            })
        );
        // The page of runs stays a page of runs.
        let page = world.answer(&device, "mobile.runs", json!({})).await;
        for item in page["data"]["items"].as_array().unwrap() {
            assert_eq!(item.get("files"), None);
        }
        world.close().await;
    });
}

#[test]
fn listed_are_the_latest_hundred_of_a_run_with_more_and_the_list_says_so() {
    run(async {
        let (world, _flags) = start().await;
        let device = world.phone(granted()).await;
        let alice = &*world.h.runs.alice;
        for n in 0..101 {
            Returned::named(&format!("{n}.png")).keep(&world, alice, PNG).await;
        }
        let files = &world.run_item(&device, alice).await["files"];
        assert_eq!(files["completeness"], json!("truncated"));
        let items = files["items"].as_array().unwrap();
        let names = [&items[0]["name"], &items[items.len() - 1]["name"]];
        assert_eq!((items.len(), names), (100, [&json!("1.png"), &json!("100.png")]));
        world.close().await;
    });
}

#[test]
fn listed_are_a_gates_evidence_and_an_asking_steps_own_by_id_and_they_can_be_fetched_from_there() {
    run(async {
        let (world, _flags) = start().await;
        let device = world.phone(granted()).await;
        let (h, alice, bob) = (&world.h, &*world.h.runs.alice, &*world.h.runs.bob);
        let gate = h.orchestrator.pending_inputs(Some(alice), None).await.unwrap()[0].clone();
        let shot = recorded(&world, alice, &picture(100), json!({ "name": "checkout" })).await;
        recorded(&world, alice, &picture(100), json!({ "name": "unrelated" })).await;
        let inputs = json!({ "stepRunId": gate.step_run_id, "artifactIds": [shot.id] });
        h.append("step.inputs", alice, inputs).await;
        for step in ["s1", "ask-step"] {
            let scheduled = json!({ "stepRunId": step, "nodeId": "n", "nodeType": "agent", "attempt": 1 });
            h.append("step.scheduled", bob, scheduled).await;
            let waiting = json!({ "stepRunId": step, "on": "human" });
            h.append("step.waiting", bob, waiting).await;
        }
        let before = Returned::named("other-step.png").keep(&world, bob, &picture(100)).await;
        let asked = Returned {
            step_run_id: "ask-step",
            ..Returned::named("login.png")
        };
        let asked = asked.keep(&world, bob, &picture(100)).await;
        for (step, request, kind) in [("ask-step", "ask-1", "permission"), ("s1", "ask-2", "question")] {
            let ask = json!({
                "stepRunId": step,
                "requestId": request,
                "kind": kind,
                "question": "?",
                "options": [],
                "context": {},
            });
            h.append("human.requested", bob, ask).await;
        }
        let items = world.waiting(&device).await;
        let of = |member: &str, value: &str| {
            let found = items.iter().find(|item| item[member] == json!(value));
            found.unwrap_or_else(|| panic!("no {member} {value}: {items:?}"))
        };
        let listed = |row: Json| json!({ "completeness": "complete", "items": [row] });
        let of_gate = of("requestId", &gate.id);
        assert_includes(
            of_gate,
            json!({
                "evidence": { "completeness": "complete", "artifactIds": [shot.id] },
                "files": listed(row(&shot, "s1", "checkout.png", "image/png", 100)),
            }),
        );
        assert_includes(
            of("requestId", "ask-1"),
            json!({
                "source": "permission",
                "files": listed(row(&asked, "ask-step", "login.png", "image/png", 100)),
            }),
        );
        assert!(!stringify(&json!(items)).contains(&before.id));
        // A source this contract does not know stays a generic row.
        assert_eq!(of("source", "question").get("files"), None);
        let seen = &of_gate["files"]["items"][0]["ref"];
        assert_eq!(sha256_bytes(&world.fetch(&device, seen).await), shot.hash);
        world.close().await;
    });
}

// ------------------------------------------------------------------ with the flag off

#[test]
fn with_the_flag_off_neither_method_exists_no_capability_is_listed_and_no_packet_names_a_file() {
    run(async {
        let _flags = only_features(&["mobile-companion"]);
        let world = World::start().await;
        let device = world.phone(granted()).await;
        let alice = &*world.h.runs.alice;
        Returned::default().keep(&world, alice, &picture(100)).await;
        recorded(&world, alice, &picture(100), json!({})).await;
        for method in MOBILE_FILE_METHODS {
            let reply = world.call(&device, method, json!({})).await;
            assert_code(&reply, "PROTOCOL_METHOD", method);
        }
        assert_eq!(
            world.capabilities(&device).await,
            json!(["runs", "attention", "artifact", "watch"])
        );
        let item = world.run_item(&device, alice).await;
        assert_eq!(item["artifacts"].as_array().map(Vec::len), Some(1));
        assert_eq!(item.get("files"), None);
        for item in world.waiting(&device).await {
            assert_eq!(item.get("files"), None);
        }
        world.close().await;
    });
}
