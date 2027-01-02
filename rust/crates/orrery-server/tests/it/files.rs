//! `files.stat` and `files.read` (#2534, protocol 2.193, incubating flag `remote-files`) for artifact
//! refs, over real HTTP and the socket: the bytes, whose they are, what a protected value does to
//! them, and the refusals. Synthetic credentials and values only. From
//! packages/daemon/test/files-2534.test.ts.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json, system_clock};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_core::util::hash::{sha256, sha256_bytes};
use orrery_js::buffer::{from_base64, to_base64};
use orrery_js::json::{from_value, stringify};
use orrery_model::{AgentMedia, Artifact};
use orrery_protocol::{
    DaemonCapability, FILE_MAX_BYTES, FILE_METHODS, FILE_PIECE_MAX_BYTES, FILES_READ_RESULT_SCHEMA,
    FILES_STAT_RESULT_SCHEMA, PROTOCOL_VERSION,
};
use orrery_reads::ReadModel;
use orrery_server::{MethodSources, methods_for};
use orrery_store::{
    ArtifactQuery, ArtifactStore, ExecutionInputs, ExecutionSensitivity, ExecutionStore, Stores, file_stores,
    memory_stores,
};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::security_harness::{Extra, Harness, empty_engine, harness_with};
use crate::support::{Answered, Client, run};
use crate::watched_stores::{Watch, Watched, watch};

pub const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const SECRET: &str = "sëcret-hunter2-value";
const PIECE: usize = FILE_PIECE_MAX_BYTES as usize;

/// `length` bytes that look like nothing.
pub fn noise(length: usize) -> Vec<u8> {
    let mut seed = 2534_u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 24) as u8
    };
    (0..length).map(|_| next()).collect()
}

pub fn picture(length: usize) -> Vec<u8> {
    [PNG, &noise(length)].concat()
}

/// What a test does where the records and the bodies of artifacts are read.
#[derive(Clone, Default)]
pub struct Bodies {
    /// How many records were looked up, and what goes before and after that.
    pub looked: Rc<Cell<usize>>,
    pub asked: Watch,
    pub found: Watch,
    /// The same of the bodies.
    pub read: Rc<Cell<usize>>,
    pub before: Watch,
    pub after: Watch,
}

pub struct Artifacts {
    pub own: Rc<dyn ArtifactStore>,
    pub bodies: Bodies,
}

#[async_trait(?Send)]
impl ArtifactStore for Artifacts {
    async fn put(&self, artifact: Artifact, content: Vec<u8>) -> Result<()> {
        self.own.put(artifact, content).await
    }
    async fn get(&self, id: &str) -> Result<Option<Artifact>> {
        self.bodies.looked.set(self.bodies.looked.get() + 1);
        self.bodies.asked.called().await?;
        let artifact = self.own.get(id).await?;
        self.bodies.found.called().await?;
        Ok(artifact)
    }
    async fn content(&self, id: &str) -> Result<String> {
        self.own.content(id).await
    }
    async fn bytes(&self, id: &str) -> Result<Vec<u8>> {
        self.bodies.read.set(self.bodies.read.get() + 1);
        self.bodies.before.called().await?;
        let bytes = self.own.bytes(id).await?;
        self.bodies.after.called().await?;
        Ok(bytes)
    }
    async fn body_identity(&self, artifact: &Artifact) -> Result<Option<String>> {
        self.own.body_identity(artifact).await
    }
    async fn list(&self, query: ArtifactQuery) -> Result<Vec<Artifact>> {
        self.own.list(query).await
    }
}

struct Files {
    h: Harness,
    bodies: Bodies,
    watched: Watched,
    _flags: OnlyFeatures,
}

/// What `execution` protects for `run_id`, and these too.
pub async fn protect(execution: &dyn ExecutionStore, run_id: &str, secret: &str) -> Result<()> {
    let secrets = vec![json!(secret)];
    if execution.get_inputs(run_id).await?.is_some() {
        let sensitive_names = Vec::new();
        let more = ExecutionSensitivity {
            sensitive_names,
            secrets,
        };
        return execution.add_sensitivity(run_id, more).await;
    }
    let inputs = json!({
        "runId": run_id, "workflowId": "gated", "workflowVersion": "1", "vars": {}, "sensitiveNames": [], "secrets": secrets,
    });
    execution
        .put_inputs(from_value::<ExecutionInputs>(inputs).unwrap())
        .await
}

impl Files {
    async fn new() -> Self {
        Self::over(memory_stores(None), &["remote-files"]).await
    }

    /// Over a store on disk, in a folder of its own.
    async fn on_disk() -> (Self, TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let stores = file_stores(dir.path().to_str().unwrap(), None, None).unwrap();
        (Self::over(stores, &["remote-files"]).await, dir)
    }

    async fn over(mut stores: Stores, features: &[&str]) -> Self {
        let _flags = only_features(features);
        let (bodies, watched) = (Bodies::default(), Watched::default());
        stores.artifacts = Rc::new(Artifacts {
            own: stores.artifacts.clone(),
            bodies: bodies.clone(),
        });
        watch(&mut stores, &watched);
        let extra = Extra {
            stores: Some(stores),
            ..Extra::default()
        };
        Files {
            h: harness_with(extra).await,
            bodies,
            watched,
            _flags,
        }
    }

    /// An artifact of alice's run, unless `more` says otherwise.
    async fn put(&self, id: &str, body: impl AsRef<[u8]>, more: Json) {
        let body = body.as_ref();
        let mut artifact = json!({
            "id": id,
            "kind": "generic",
            "name": id,
            "mediaType": "text/plain",
            "contentHash": sha256_bytes(body),
            "size": body.len(),
            "version": 1,
            "producedBy": { "runId": self.h.runs.alice, "stepRunId": "s-1", "agentId": "claude" },
            "parents": [],
            "data": {},
            "createdAt": "1970-01-01T00:00:00.000Z",
        });
        let fields = artifact.as_object_mut().unwrap();
        fields.extend(more.as_object().unwrap().clone());
        let artifact = from_value(artifact).unwrap();
        self.h.stores.artifacts.put(artifact, body.to_vec()).await.unwrap();
    }

    async fn protect(&self, secret: &str) {
        let execution = &*self.h.stores.execution;
        protect(execution, &self.h.runs.alice, secret).await.unwrap();
    }

    async fn alice(&self, method: &str, params: Json) -> Json {
        self.h.rpc(&self.h.tokens.alice, method, params).await
    }

    async fn stat(&self, id: &str) -> Json {
        let body = self.alice("files.stat", json!({ "ref": artifact(id) })).await;
        assert_eq!(body.get("error"), None, "{body}");
        FILES_STAT_RESULT_SCHEMA.parse(&body["result"]).unwrap()
    }

    async fn described(&self, id: &str) -> Json {
        let answer = self.stat(id).await;
        assert_eq!(answer.get("omitted"), None, "{answer}");
        answer["file"].clone()
    }

    async fn why_omitted(&self, id: &str) -> Json {
        let answer = self.stat(id).await;
        assert_eq!(answer.get("file"), None, "{answer}");
        answer["omitted"].clone()
    }

    async fn send_piece(&self, file: &Json, offset: usize, length: usize) -> Answered {
        let token = Some(self.h.tokens.alice.as_str());
        self.h.send(token, "files.read", asked(file, offset, length), &[]).await
    }

    async fn piece(&self, file: &Json, offset: usize, length: usize) -> Json {
        self.send_piece(file, offset, length).await.json()
    }

    async fn bytes_of(&self, file: &Json, offset: usize, length: usize) -> Vec<u8> {
        let body = self.piece(file, offset, length).await;
        assert_eq!(body.get("error"), None, "{body}");
        let result = FILES_READ_RESULT_SCHEMA.parse(&body["result"]).unwrap();
        from_base64(result["data"].as_str().unwrap())
    }

    /// The pieces of the whole file, as a client reads it.
    async fn download(&self, file: &Json, length: usize) -> Vec<Vec<u8>> {
        let size = file["size"].as_u64().unwrap() as usize;
        let mut pieces = Vec::new();
        let mut offset = 0;
        while offset < size {
            let next = self.bytes_of(file, offset, length).await;
            assert_eq!(next.len(), length.min(size - offset));
            offset += next.len();
            pieces.push(next);
        }
        pieces
    }

    async fn methods_of(&self, token: &str) -> Vec<String> {
        let params = json!({ "client": "t/1", "protocol": PROTOCOL_VERSION });
        let hello = self.h.rpc(token, "hello", params).await;
        from_value(hello["result"]["methods"].clone()).unwrap()
    }
}

fn artifact(id: &str) -> Json {
    json!({ "kind": "artifact", "artifactId": id })
}

fn asked(file: &Json, offset: usize, length: usize) -> Json {
    json!({ "ref": file["ref"], "contentHash": file["contentHash"], "offset": offset, "length": length })
}

fn code(body: &Json) -> &str {
    body["error"]["code"].as_str().unwrap_or_default()
}

// ---------------------------------------------------------------- the bytes

#[test]
fn of_a_png_in_a_store_on_disk_arrive_whole_over_http_in_pieces_and_match_their_hash() {
    run(async {
        let (f, _dir) = Files::on_disk().await;
        let picture = picture(2 * PIECE + 12_345);
        let more = json!({ "mediaType": "image/png", "path": "/work/out/shot.png" });
        f.put("shot", &picture, more).await;

        let file = f.described("shot").await;
        let expected = json!({
            "ref": artifact("shot"),
            "name": "shot.png",
            "mediaType": "image/png",
            "size": picture.len(),
            "contentHash": sha256_bytes(&picture),
        });
        assert_eq!(file, expected);
        let pieces = f.download(&file, PIECE).await;
        let sizes: Vec<usize> = pieces.iter().map(Vec::len).collect();
        assert_eq!(sizes, [PIECE, PIECE, 12_345 + PNG.len()]);
        assert!(pieces.concat() == picture);
        f.h.close().await;
    });
}

#[test]
fn of_a_whole_piece_fit_in_one_answer_on_rpc_and_in_one_frame_on_the_socket() {
    run(async {
        let f = Files::new().await;
        let body = picture(PIECE);
        f.put("shot", &body, json!({ "mediaType": "image/png" })).await;
        let file = f.described("shot").await;
        let first = to_base64(&body[..PIECE]);

        let answered = f.send_piece(&file, 0, PIECE).await;
        assert!(answered.body.len() > 1_398_000);
        assert!(answered.json()["result"]["data"].as_str() == Some(&first));

        let mut client = Client::open_as(&f.h.daemon, &f.h.tokens.alice).await;
        let framed = client.call("files.read", asked(&file, 0, PIECE)).await;
        assert!(stringify(&framed).contains(&first));
        f.h.close().await;
    });
}

#[test]
fn the_caller_has_already_are_not_described_again_and_any_others_are() {
    run(async {
        let f = Files::new().await;
        f.put("shot", picture(1_000), json!({ "mediaType": "image/png" })).await;
        let file = f.described("shot").await;
        let ask = async |known: &str| {
            let params = json!({ "ref": file["ref"], "knownHash": known });
            f.alice("files.stat", params).await["result"].clone()
        };
        let known = file["contentHash"].as_str().unwrap();
        assert_eq!(ask(known).await, json!({ "unchanged": true, "contentHash": known }));
        assert_eq!(ask(&sha256("another")).await, json!({ "file": file }));
        f.h.close().await;
    });
}

#[test]
fn of_text_come_as_stored_and_an_empty_file_is_one_empty_piece() {
    run(async {
        let f = Files::new().await;
        // Not valid UTF-8: decoding and encoding it again would change it.
        let latin = b"caf\xe9\r\n";
        f.put("latin", latin, json!({})).await;
        f.put("empty", "", json!({})).await;
        let file = f.described("latin").await;
        assert_eq!(f.download(&file, PIECE).await.concat(), latin);
        let empty = f.described("empty").await;
        assert_includes(&empty, json!({ "size": 0, "contentHash": sha256("") }));
        assert_eq!(f.bytes_of(&empty, 0, PIECE).await, b"");
        f.h.close().await;
    });
}

#[test]
fn are_not_called_what_they_are_not() {
    run(async {
        let f = Files::new().await;
        let more = json!({ "mediaType": "image/png", "path": "fake.png" });
        f.put("fake", "<script>alert(1)</script>", more).await;
        let svg = "<svg xmlns='http://www.w3.org/2000/svg'/>";
        f.put("drawing", svg, json!({ "mediaType": "image/svg+xml" })).await;
        assert_includes(
            &f.described("fake").await,
            json!({ "mediaType": "application/octet-stream", "name": "fake.png" }),
        );
        assert_includes(
            &f.described("drawing").await,
            json!({ "mediaType": "image/svg+xml", "name": "drawing.svg" }),
        );
        f.h.close().await;
    });
}

#[test]
fn are_read_hashed_and_redacted_once_for_all_the_pieces_while_the_checks_run_for_each() {
    run(async {
        let f = Files::new().await;
        f.protect(SECRET).await;
        f.put("log", format!("{}{SECRET}\n", "line\n".repeat(200)), json!({}))
            .await;
        let file = f.described("log").await;
        f.download(&file, 100).await;
        assert_eq!(f.bodies.read.get(), 1);

        // A protected store withholds a run whose history still needs migration: the held body too.
        f.watched
            .events
            .set(|| async { Err(OrreryError::new(ErrorCode::RunState, "history is withheld")) });
        assert_eq!(code(&f.piece(&file, 0, PIECE).await), "RUN_STATE");
        let stat = f.alice("files.stat", json!({ "ref": file["ref"] })).await;
        assert_eq!(code(&stat), "RUN_STATE");
        f.h.close().await;
    });
}

// ---------------------------------------------------------------- who may read

#[test]
fn answers_a_run_the_caller_cannot_see_exactly_as_an_artifact_that_does_not_exist() {
    run(async {
        let f = Files::new().await;
        f.put("art-alice", PNG, json!({ "mediaType": "image/png" })).await;
        let content_hash = sha256_bytes(PNG);
        let errors = async |token: &str, id: &str| {
            let read = json!({ "ref": artifact(id), "contentHash": content_hash, "offset": 0, "length": 8 });
            let stat = f.h.rpc(token, "files.stat", json!({ "ref": artifact(id) })).await;
            let read = f.h.rpc(token, "files.read", read).await;
            [stat, read].map(|body| stringify(&body).replace(id, "ID"))
        };
        let tokens = &f.h.tokens;
        let theirs = errors(&tokens.bob, "art-alice").await;
        assert_eq!(theirs, errors(&tokens.bob, "art-nope").await);
        // The owner's not-found is the same words, so the guard's and the resolver's cannot drift apart.
        assert_eq!(theirs, errors(&tokens.owner, "art-nope").await);
        assert!(theirs[0].contains("ARTIFACT_MISSING"), "{}", theirs[0]);
        let audited = f.h.audited();
        let denied = audited.iter().filter(|record| {
            record["reason"] == json!("file-not-visible") && record["target"] == json!({ "artifactId": "art-alice" })
        });
        assert_eq!(denied.count(), 2);
        let params = json!({ "ref": artifact("art-alice") });
        let own = f.h.rpc(&tokens.owner, "files.stat", params).await;
        assert_eq!(own["result"]["file"]["contentHash"], json!(content_hash));
        f.h.close().await;
    });
}

#[test]
fn needs_artifacts_read_before_the_params_are_looked_at() {
    run(async {
        let f = Files::new().await;
        f.put("art-alice", PNG, json!({ "mediaType": "image/png" })).await;
        for method in FILE_METHODS {
            for params in [json!({ "ref": artifact("art-alice") }), json!({ "ref": 7 })] {
                let body = f.h.rpc(&f.h.tokens.runs_only, method, params).await;
                let forbidden = json!({ "code": "AUTH_FORBIDDEN", "message": "not permitted" });
                assert_eq!(body["error"], forbidden);
            }
        }
        f.h.close().await;
    });
}

#[test]
fn stops_a_read_at_the_next_piece_when_the_credential_is_revoked_in_between() {
    run(async {
        let f = Files::new().await;
        f.put("shot", picture(64), json!({ "mediaType": "image/png" })).await;
        let file = f.described("shot").await;
        assert_eq!(f.bytes_of(&file, 0, 32).await.len(), 32);
        f.h.credentials.revoke(&f.h.ids.alice).await.unwrap();
        let refused = f.send_piece(&file, 32, 32).await;
        assert_eq!(refused.status, 401);
        assert_eq!(code(&refused.json()), "AUTH_INVALID");
        assert_eq!(refused.json().get("result"), None);
        f.h.close().await;
    });
}

// ---------------------------------------------------------------- a protected value

#[test]
fn is_replaced_in_text_also_across_a_piece_boundary_and_the_size_and_hash_are_of_what_is_sent() {
    run(async {
        let f = Files::new().await;
        f.protect(SECRET).await;
        let (before, between) = ("a".repeat(PIECE - 7), "b".repeat(PIECE));
        let straddling = format!("{before}{SECRET}{between}{SECRET}\n");
        f.put("log", &straddling, json!({ "mediaType": "text/markdown" })).await;
        let sent = straddling.replace(SECRET, "[REDACTED]");

        let file = f.described("log").await;
        let expected = json!({ "size": sent.len(), "contentHash": sha256(&sent), "redacted": true, "name": "log.md" });
        assert_includes(&file, expected);
        let pieces = f.download(&file, PIECE).await;
        assert_eq!(pieces.len(), 3);
        assert!(pieces.concat() == sent.as_bytes());

        f.put("clean", "nothing to hide", json!({})).await;
        assert_eq!(f.described("clean").await.get("redacted"), None);
        f.h.close().await;
    });
}

#[test]
fn withholds_a_file_that_is_not_text_without_quoting_the_value() {
    run(async {
        let f = Files::new().await;
        f.protect(SECRET).await;
        // The second is said to be text, and is not: it cannot be redacted either.
        for (id, media_type) in [("picture", "image/png"), ("latin", "text/plain")] {
            let body = [PNG, b"\xff", SECRET.as_bytes(), &noise(16)].concat();
            f.put(id, &body, json!({ "mediaType": media_type })).await;
            let omitted = f.why_omitted(id).await;
            assert_eq!(omitted["reason"], json!("protected"));
            let file = json!({ "ref": artifact(id), "contentHash": sha256_bytes(&body) });
            let read = f.piece(&file, 0, PIECE).await;
            assert_eq!(code(&read), "FILE_CHANGED");
            assert_eq!(read["error"].get("details"), None);
            for said in [stringify(&omitted), stringify(&read)] {
                assert!(!said.contains("hunter2"), "{said}");
            }
        }
        f.h.close().await;
    });
}

#[test]
fn is_kept_out_of_the_name() {
    run(async {
        let f = Files::new().await;
        f.protect(SECRET).await;
        let more = json!({ "name": format!("report {SECRET}"), "mediaType": "text/markdown" });
        f.put("named", "text", more).await;
        assert_eq!(f.described("named").await["name"], json!("report [REDACTED].md"));
        f.h.close().await;
    });
}

#[test]
fn added_between_two_pieces_changes_the_version_so_an_earlier_body_is_not_sent_again() {
    run(async {
        let f = Files::new().await;
        f.protect("another-value").await;
        f.put("log", format!("start {SECRET} end"), json!({})).await;
        let picture = [PNG, SECRET.as_bytes()].concat();
        f.put("shot", picture, json!({ "mediaType": "image/png" })).await;
        let (log, shot) = (f.described("log").await, f.described("shot").await);
        assert_eq!(f.bytes_of(&log, 0, 6).await, b"start ");
        assert_eq!(f.bytes_of(&shot, 0, 8).await, PNG);

        f.protect(SECRET).await;
        let now = sha256("start [REDACTED] end");
        let refused = f.piece(&log, 6, PIECE).await;
        let changed = json!({ "code": "FILE_CHANGED", "details": { "contentHash": now } });
        assert_includes(&refused["error"], changed);
        assert!(!stringify(&refused).contains("hunter2"));
        assert_includes(
            &f.described("log").await,
            json!({ "contentHash": now, "redacted": true }),
        );
        assert_eq!(code(&f.piece(&shot, 8, PIECE).await), "FILE_CHANGED");
        assert_eq!(f.why_omitted("shot").await["reason"], json!("protected"));
        f.h.close().await;
    });
}

#[test]
fn added_while_a_body_is_being_prepared_is_not_in_what_that_call_answers() {
    run(async {
        let f = Files::new().await;
        f.protect("another-value").await;
        f.put("log", format!("start {SECRET} end"), json!({})).await;
        let (execution, run_id) = (f.h.stores.execution.clone(), f.h.runs.alice.clone());
        f.bodies
            .after
            .once(move || async move { protect(&*execution, &run_id, SECRET).await });
        let expected = json!({ "contentHash": sha256("start [REDACTED] end"), "redacted": true });
        assert_includes(&f.described("log").await, expected);
        f.h.close().await;
    });
}

// ---------------------------------------------------------------- refusals

#[test]
fn name_an_offset_past_the_end_a_wrong_hash_and_a_length_over_one_piece() {
    run(async {
        let f = Files::new().await;
        f.put("note", "0123456789", json!({})).await;
        let file = f.described("note").await;
        let past_the_end = json!({
            "code": "PROTOCOL_MESSAGE",
            "message": "offset 11 is past the end of the file, which is 10 bytes",
            "details": { "offset": 11, "size": 10 },
        });
        assert_eq!(f.piece(&file, 11, PIECE).await["error"], past_the_end);
        assert_eq!(f.bytes_of(&file, 10, PIECE).await, b"");
        assert_eq!(f.bytes_of(&file, 8, 100).await, b"89");

        let other = json!({ "ref": file["ref"], "contentHash": "0".repeat(64) });
        let changed = json!({ "code": "FILE_CHANGED", "details": { "contentHash": file["contentHash"] } });
        assert_includes(&f.piece(&other, 0, PIECE).await["error"], changed);
        let long = f.piece(&file, 0, PIECE + 1).await;
        assert_eq!(code(&long), "PROTOCOL_MESSAGE");
        let issues = long["error"]["details"]["issues"].as_array().unwrap();
        assert_eq!(issues.len(), 1);
        assert_includes(&issues[0], json!({ "path": ["length"], "maximum": PIECE }));
        f.h.close().await;
    });
}

#[test]
fn refuse_a_kind_of_ref_this_daemon_does_not_know_and_a_path_beside_an_id() {
    run(async {
        let f = Files::new().await;
        for unknown in [
            json!({ "kind": "host", "runId": f.h.runs.alice, "path": "/etc/passwd" }),
            json!({ "kind": "artifact", "artifactId": "note", "path": "/etc/passwd" }),
        ] {
            let params = json!({ "ref": unknown });
            let body = f.h.rpc(&f.h.tokens.owner, "files.stat", params).await;
            assert_eq!(code(&body), "PROTOCOL_MESSAGE");
        }
        f.h.close().await;
    });
}

#[test]
fn say_why_a_file_is_not_sent_too_large_or_gone_from_the_store() {
    run(async {
        let f = Files::new().await;
        f.put("huge", "small in truth", json!({ "size": FILE_MAX_BYTES + 1 }))
            .await;
        f.put("lost", "was here", json!({})).await;
        f.bodies.before.set(|| async {
            Err(OrreryError::new(
                ErrorCode::ArtifactMissing,
                "artifact lost blob is missing",
            ))
        });
        let huge = f.why_omitted("huge").await;
        assert_eq!(huge["reason"], json!("tooLarge"));
        assert!(huge["detail"].as_str().unwrap().contains(&FILE_MAX_BYTES.to_string()));
        // Its bytes are not read to find that out.
        assert_eq!(f.bodies.read.get(), 0);
        assert_eq!(f.why_omitted("lost").await["reason"], json!("gone"));
        // Found again once they are back: that a file is gone is not remembered.
        f.bodies.before.set(|| async { Ok(()) });
        assert_eq!(f.described("lost").await["size"], json!(8));
        f.h.close().await;
    });
}

#[test]
fn send_no_byte_from_memory_once_the_store_has_lost_the_file_and_check_one_that_was_replaced() {
    run(async {
        let (f, dir) = Files::on_disk().await;
        let picture = picture(1000);
        f.put("shot", &picture, json!({ "mediaType": "image/png" })).await;
        let file = f.described("shot").await;
        assert_eq!(f.bytes_of(&file, 0, 100).await.len(), 100);

        let blob = dir.path().join("artifacts/blobs").join(sha256_bytes(&picture));
        std::fs::remove_file(&blob).unwrap();
        let refused = f.piece(&file, 100, 100).await;
        assert_eq!(refused.get("result"), None);
        assert_eq!(code(&refused), "FILE_CHANGED");
        assert_eq!(f.why_omitted("shot").await["reason"], json!("gone"));

        // Another file of that name is not taken for the one that was checked.
        std::fs::write(&blob, noise(picture.len())).unwrap();
        assert_eq!(code(&f.piece(&file, 100, 100).await), "ARTIFACT_INVALID");
        std::fs::write(&blob, &picture).unwrap();
        assert_eq!(f.bytes_of(&file, 100, 100).await, picture[100..200]);
        f.h.close().await;
    });
}

#[test]
fn answer_damaged_contents_as_an_error_that_does_not_name_the_file() {
    run(async {
        let f = Files::new().await;
        f.protect(SECRET).await;
        f.put("damaged", "text", json!({ "name": SECRET })).await;
        f.bodies.before.set(|| async {
            let message = "content does not match its SHA-256 hash";
            Err(OrreryError::new(ErrorCode::ArtifactInvalid, message).with_details(json!({ "name": SECRET })))
        });
        let body = f.alice("files.stat", json!({ "ref": artifact("damaged") })).await;
        let expected = json!({ "code": "ARTIFACT_INVALID", "details": { "artifactId": "damaged" } });
        assert_includes(&body["error"], expected);
        assert!(!stringify(&body).contains("hunter2"));
        f.h.close().await;
    });
}

// ---------------------------------------------------------------- the flag

#[test]
fn on_lists_both_methods_to_a_caller_who_may_use_them() {
    run(async {
        let f = Files::new().await;
        let tokens = &f.h.tokens;
        for token in [&tokens.owner, &tokens.alice, &tokens.viewer] {
            let methods = f.methods_of(token).await;
            for method in FILE_METHODS {
                assert!(methods.iter().any(|listed| listed == method), "{method}");
            }
        }
        let methods = f.methods_of(&tokens.runs_only).await;
        for method in FILE_METHODS {
            assert!(!methods.iter().any(|listed| listed == method), "{method}");
        }
        f.h.close().await;
    });
}

#[test]
fn off_leaves_both_out_of_hello_and_answers_them_as_unknown_methods() {
    run(async {
        let f = Files::over(memory_stores(None), &[]).await;
        f.put("note", "text", json!({})).await;
        let owner = &f.h.tokens.owner;
        let methods = f.methods_of(owner).await;
        for method in FILE_METHODS {
            assert!(!methods.iter().any(|listed| listed == method), "{method}");
            let body = f.h.rpc(owner, method, json!({ "ref": artifact("note") })).await;
            let message = format!("unknown method '{method}'");
            assert_eq!(body["error"], json!({ "code": "PROTOCOL_METHOD", "message": message }));
        }
        f.h.close().await;
    });
}

#[test]
fn needs_nothing_that_writes_a_read_only_daemon_has_both() {
    run(async {
        let _flags = only_features(&["remote-files"]);
        let bare = || MethodSources::new("0.0.0", Vec::<DaemonCapability>::new());
        let mut sources = bare();
        let engine = empty_engine(memory_stores(None), system_clock());
        sources.reads = Some(Rc::new(ReadModel::new(engine, None)));
        let (with_reads, without) = (methods_for(&Rc::new(sources)), methods_for(&Rc::new(bare())));
        for method in FILE_METHODS {
            assert!(with_reads.contains_key(*method), "{method}");
            assert!(!without.contains_key(*method), "{method}");
        }
    });
}

// ---------------------------------------------------------------- media an agent returned (#2536)
// From packages/daemon/test/files-media-2536.test.ts.

impl Files {
    /// Keeps `bytes` as media that an update of `run_id` names; the ref of it.
    async fn keep(&self, run_id: &str, bytes: &[u8], name: Option<&str>) -> Json {
        let hash = self.h.stores.media.as_ref().unwrap().put(bytes.to_vec()).await.unwrap();
        let id = new_id(IdPrefix::Media);
        let mut media = AgentMedia::new(id.clone(), "image/png".to_owned(), bytes.len() as i64, hash);
        media.name = name.map(str::to_owned);
        let update = json!({ "kind": "tool_call_update", "media": [media] });
        let payload = json!({ "stepRunId": "s1", "sessionId": "a1", "update": update });
        let event = json!({ "type": "agent.update", "runId": run_id, "payload": payload });
        self.h.stores.events.append(from_value(event).unwrap()).await.unwrap();
        json!({ "kind": "media", "runId": run_id, "mediaId": id })
    }

    /// What `files.stat` and `files.read` answer to this caller.
    async fn asked_as(&self, token: &str, named: &Json, content_hash: &str) -> [Json; 2] {
        let read = json!({ "ref": named, "contentHash": content_hash, "offset": 0, "length": 8 });
        [
            self.h.rpc(token, "files.stat", json!({ "ref": named })).await,
            self.h.rpc(token, "files.read", read).await,
        ]
    }
}

/// `value` with one field changed.
fn with(value: &Json, field: &str, changed: &str) -> Json {
    let mut value = value.clone();
    value[field] = json!(changed);
    value
}

#[test]
fn media_are_described_and_read_back_byte_for_byte() {
    run(async {
        let (f, _dir) = Files::on_disk().await;
        let picture = picture(PIECE + 100);
        let named = f.keep(&f.h.runs.alice, &picture, Some("../shots/plot.png")).await;
        let file = f.alice("files.stat", json!({ "ref": named })).await["result"]["file"].clone();
        let expected = json!({
            "ref": named,
            "name": "plot.png",
            "mediaType": "image/png",
            "size": picture.len(),
            "contentHash": sha256_bytes(&picture),
        });
        assert_eq!(file, expected);
        let pieces = f.download(&file, PIECE).await;
        assert_eq!(pieces.len(), 2);
        assert!(pieces.concat() == picture);
        f.h.close().await;
    });
}

#[test]
fn media_of_a_run_the_caller_cannot_see_answer_as_a_run_that_does_not_exist() {
    run(async {
        let f = Files::new().await;
        let named = f.keep(&f.h.runs.alice, PNG, None).await;
        let hash = sha256_bytes(PNG);
        // Held in memory from here on: that must not help the next caller.
        for own in f.asked_as(&f.h.tokens.alice, &named, &hash).await {
            assert_eq!(own.get("error"), None, "{own}");
        }
        let hidden = f.asked_as(&f.h.tokens.bob, &named, &hash).await;
        let nowhere = with(&named, "runId", "run_none");
        let missing = f.asked_as(&f.h.tokens.bob, &nowhere, &hash).await;
        for (hidden, missing) in hidden.iter().zip(&missing) {
            assert_eq!(code(hidden), "ARTIFACT_MISSING");
            let hidden = stringify(&hidden["error"]).replace(&f.h.runs.alice, "run_none");
            assert_eq!(hidden, stringify(&missing["error"]));
        }
        let denied = f.h.audited();
        assert!(
            denied
                .iter()
                .any(|record| record["reason"] == json!("file-not-visible"))
        );
        f.h.close().await;
    });
}

#[test]
fn media_are_not_reached_through_another_run_for_the_owner_either() {
    run(async {
        let f = Files::new().await;
        let mine = f.keep(&f.h.runs.alice, PNG, None).await;
        // Both kept the same bytes.
        let theirs = f.keep(&f.h.runs.bob, PNG, None).await;
        let hash = sha256_bytes(PNG);
        let other = with(&mine, "mediaId", theirs["mediaId"].as_str().unwrap());
        for token in [&f.h.tokens.alice, &f.h.tokens.owner] {
            for answer in f.asked_as(token, &other, &hash).await {
                assert_eq!(code(&answer), "ARTIFACT_MISSING");
            }
        }
        for run_id in ["../runs/x", "run_none"] {
            for answer in f
                .asked_as(&f.h.tokens.owner, &with(&mine, "runId", run_id), &hash)
                .await
            {
                assert_eq!(code(&answer), "ARTIFACT_MISSING", "{run_id}");
            }
        }
        f.h.close().await;
    });
}

#[test]
fn media_are_withheld_once_a_value_in_them_is_protected_without_quoting_the_value() {
    run(async {
        let f = Files::new().await;
        let holds = [PNG, SECRET.as_bytes()].concat();
        let named = f.keep(&f.h.runs.alice, &holds, None).await;
        let hash = sha256_bytes(&holds);
        for before in f.asked_as(&f.h.tokens.alice, &named, &hash).await {
            assert_eq!(before.get("error"), None, "{before}");
        }
        f.protect(SECRET).await;
        let [stat, read] = f.asked_as(&f.h.tokens.alice, &named, &hash).await;
        assert_eq!(stat["result"]["omitted"]["reason"], json!("protected"));
        assert_eq!(code(&read), "FILE_CHANGED");
        assert!(!stringify(&json!([stat, read])).contains(SECRET));
        f.h.close().await;
    });
}

#[test]
fn media_are_not_read_on_once_the_credential_is_revoked_though_they_are_held_in_memory() {
    run(async {
        let f = Files::new().await;
        let named = f.keep(&f.h.runs.alice, PNG, None).await;
        let hash = sha256_bytes(PNG);
        for before in f.asked_as(&f.h.tokens.alice, &named, &hash).await {
            assert_eq!(before.get("error"), None, "{before}");
        }
        f.h.credentials.revoke(&f.h.ids.alice).await.unwrap();
        for refused in f.asked_as(&f.h.tokens.alice, &named, &hash).await {
            assert_eq!(code(&refused), "AUTH_INVALID");
            assert_eq!(refused.get("result"), None);
        }
        f.h.close().await;
    });
}

#[test]
fn media_whose_bytes_are_gone_from_the_store_are_said_to_be_gone() {
    run(async {
        let (f, dir) = Files::on_disk().await;
        let named = f.keep(&f.h.runs.alice, PNG, None).await;
        let hash = sha256_bytes(PNG);
        // Held in memory by then, which must not stand in for the file.
        for before in f.asked_as(&f.h.tokens.alice, &named, &hash).await {
            assert_eq!(before.get("error"), None, "{before}");
        }
        std::fs::remove_file(dir.path().join("media").join(&hash)).unwrap();
        let [stat, read] = f.asked_as(&f.h.tokens.alice, &named, &hash).await;
        assert_eq!(code(&read), "FILE_CHANGED");
        assert_eq!(stat["result"]["omitted"]["reason"], json!("gone"));
        f.h.close().await;
    });
}
