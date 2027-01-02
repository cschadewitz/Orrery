//! What is served where a contained read is made: on this machine when it is Linux, and on an SSH host
//! that has the helper.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::os::unix::fs::symlink;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orrery_base::{ChildProcess, FakeClock, SpawnOptions};
use orrery_contracts::agents::WorkspacePieces;
use orrery_core::util::hash::sha256_bytes;
use orrery_hosts::ssh_owned_helper_script::OWNED_FS_HELPER_BOOTSTRAP;
use orrery_js::buffer::from_base64;
use orrery_js::json::{from_value, stringify};
use orrery_model::Workspace;
use orrery_protocol::{FILE_PIECE_MAX_BYTES, FILES_READ_RESULT_SCHEMA};
use orrery_reads::files::REFUSAL_STEP_MS;
use orrery_run::workspace::ProvisionInput;
use pretty_assertions::{assert_eq, assert_ne};

use super::*;
use crate::files::{noise, protect};

pub const SECRET: &str = "sëcret-hunter2-value";
pub const PIECE: usize = FILE_PIECE_MAX_BYTES as usize;

/// The contained read this machine has of its own.
fn own() -> &'static dyn WorkspaceReads {
    static FILES: LocalFileSystem = LocalFileSystem;
    FILES.workspace().unwrap()
}

impl Files {
    /// The file `named`, as `token` is told of it.
    pub async fn file(&self, token: &str, named: &Json) -> Json {
        let answer = described(&self.stat(token, named).await);
        assert_eq!(answer.get("omitted"), None, "{answer}");
        answer["file"].clone()
    }

    pub async fn alices(&self, path: &str) -> Json {
        self.file(&self.h.tokens.alice, &self.at(path)).await
    }

    pub async fn piece(&self, file: &Json, offset: usize, length: usize) -> Json {
        self.send_piece(&self.h.tokens.alice, file, offset, length).await.json()
    }

    pub async fn bytes_of(&self, file: &Json, offset: usize, length: usize) -> Vec<u8> {
        let body = self.piece(file, offset, length).await;
        assert_eq!(body.get("error"), None, "{body}");
        let result = FILES_READ_RESULT_SCHEMA.parse(&body["result"]).unwrap();
        from_base64(result["data"].as_str().unwrap())
    }

    pub async fn download(&self, file: &Json) -> Vec<u8> {
        self.download_with(file, |_| ()).await
    }

    /// The whole file in pieces, with `between` after each, given how many there were.
    async fn download_with(&self, file: &Json, between: impl Fn(usize)) -> Vec<u8> {
        let size = file["size"].as_u64().unwrap() as usize;
        let mut whole = Vec::new();
        let mut pieces = 0;
        while whole.len() < size {
            let next = self.bytes_of(file, whole.len(), PIECE).await;
            assert!(!next.is_empty());
            whole.extend(next);
            pieces += 1;
            between(pieces);
        }
        whole
    }

    pub async fn text(&self, file: &Json) -> String {
        String::from_utf8(self.download(file).await).unwrap()
    }

    pub async fn protect(&self, secret: &str) {
        let execution = &*self.h.stores.execution;
        protect(execution, &self.h.runs.alice, secret).await.unwrap();
    }
}

/// Status and error alone: all a caller has to tell two refusals apart by, besides the time.
fn told(answer: &Answered) -> String {
    stringify(&json!({ "status": answer.status.as_u16(), "error": answer.json()["error"] }))
}

// ---------------------------------------------------------------- on either host

#[derive(Clone, Copy)]
pub enum Place {
    ThisMachine,
    /// An SSH host that is this machine, through its helper.
    OverSsh,
}

impl Place {
    pub fn host(self) -> Rc<dyn AgentHost> {
        match self {
            Place::ThisMachine => Rc::new(this_machine()),
            Place::OverSsh => {
                let args = ["-I", "-u", "-c", OWNED_FS_HELPER_BOOTSTRAP];
                let open = move || ChildProcess::spawn("python3", &args, &SpawnOptions::default());
                ssh_host(SshHostOptions {
                    open_owned_helper: Some(Rc::new(open)),
                    ..SshHostOptions::default()
                })
            }
        }
    }
}

/// Runs each case over either.
macro_rules! on_either_host {
    ($($case:ident)*) => {
        mod on_this_machine {
            $(#[test] fn $case() { $crate::support::run(super::$case(super::Place::ThisMachine)); })*
        }
        mod on_an_ssh_hosts_helper {
            $(#[test] fn $case() { $crate::support::run(super::$case(super::Place::OverSsh)); })*
        }
    };
}

pub(super) use on_either_host;

on_either_host! {
    arrives_whole_in_pieces_named_and_typed_by_what_it_is
    is_refused_in_one_way_whatever_the_reason_and_whether_or_not_anything_is_there
    is_refused_like_orrerys_own_when_the_configuration_names_it_as_a_secret_from_then_on
    is_refused_as_the_file_a_configured_path_opens_and_not_as_what_its_text_comes_to
    is_gone_for_every_path_once_the_workspace_is_removed
    keeps_to_one_version_while_it_is_rewritten_between_the_pieces_and_shows_the_new_one_after
    is_searched_for_what_the_run_protects_text_without_it_and_anything_else_not_at_all
    is_written_to_the_audit_log_once_for_each_caller_and_version_and_never_what_is_in_it
}

async fn arrives_whole_in_pieces_named_and_typed_by_what_it_is(place: Place) {
    let folder = Folder::new();
    let f = folder.start(place.host()).await;
    let picture = [b"\x89PNG\r\n\x1a\n".as_slice(), &noise(2_500_000)].concat();
    folder.write("ws/shot é.png", &picture);
    let file = f.alices("shot é.png").await;
    let expected = json!({
        "ref": f.at("shot é.png"),
        "name": "shot é.png",
        "mediaType": "image/png",
        "size": picture.len(),
        "contentHash": sha256_bytes(&picture),
    });
    assert_eq!(file, expected);
    assert!(f.download(&file).await == picture);
    for (path, content) in [
        ("src/main.ts", "export {};\n"),
        (&folder.named("ws/src/main.ts"), "export {};\n"),
        (".git/config", "[core]\n"),
    ] {
        let file = f.alices(path).await;
        assert_includes(&file, json!({ "mediaType": "text/plain", "size": content.len() }));
        assert_eq!(f.text(&file).await, content);
    }
    f.h.close().await;
}

async fn is_refused_in_one_way_whatever_the_reason_and_whether_or_not_anything_is_there(place: Place) {
    let folder = Folder::new();
    let f = folder.start(place.host()).await;
    let fifo = Command::new("mkfifo").arg(folder.at("ws/fifo")).status().unwrap();
    assert!(fifo.success());
    for (target, link) in [
        (folder.at("outside/there.txt"), "link"),
        (folder.at("outside/nothing"), "dangling"),
        (folder.at("outside"), "folder-link"),
        (PathBuf::from("/dev/zero"), "device"),
        (PathBuf::from("auth"), "auth-link"),
    ] {
        symlink(target, folder.at(&format!("ws/{link}"))).unwrap();
    }
    let there = folder.named("outside/there.txt");
    let log = format!(".orrery/runs/{}.jsonl", f.h.runs.alice);
    let mut answers = HashSet::new();
    for (path, reasons) in [
        ("nothing.txt", &["missing"][..]),
        ("src/../../outside/there.txt", &["outside"]),
        ("../outside/nothing", &["outside"]),
        (&there, &["outside"]),
        ("/no/such/file", &["outside"]),
        ("link", &["outside"]),
        ("folder-link/there.txt", &["outside"]),
        ("dangling", &["missing", "outside"]),
        ("device", &["outside"]),
        ("fifo", &["not-a-file"]),
        ("src", &["not-a-file"]),
        ("auth/credentials.json", &["protected"]),
        ("auth-link/credentials.json", &["protected"]),
        ("orrery.config.yaml", &["protected"]),
        ("orrery.permissions.json", &["protected"]),
        (&log, &["protected", "missing"]),
        (".orrery/nothing", &["protected", "missing"]),
    ] {
        f.forget_reads();
        let began = Instant::now();
        let answer = f.send_stat(&f.h.tokens.alice, &f.at(path)).await;
        // Not before the first step, so a look that ended at once does not show.
        assert!(began.elapsed() >= Duration::from_millis(REFUSAL_STEP_MS), "{path}");
        assert_eq!(code(&answer.json()), "FILE_NOT_FOUND", "{path}");
        answers.insert(told(&answer));
        let read = f.read();
        assert_includes(
            &read,
            json!({
                "event": "authz.denied",
                "outcome": "denied",
                "target": { "runId": f.h.runs.alice, "path": path },
            }),
        );
        let reason = read["reason"].as_str().unwrap();
        assert!(reasons.contains(&reason), "{path}: {reason}");
    }
    // The same for a piece, of a hash that is the outside file's own.
    for path in ["nothing.txt", "../outside/there.txt", "link", "auth/credentials.json"] {
        let file = json!({ "ref": f.at(path), "contentHash": sha256("SECRET") });
        answers.insert(told(&f.send_piece(&f.h.tokens.alice, &file, 0, PIECE).await));
    }
    // And for a run of another, a run that is not there, and a step that is not there.
    let mut no_step = f.at("src/main.ts");
    no_step["stepRunId"] = json!("nothing");
    answers.insert(told(&f.send_stat(&f.h.tokens.alice, &no_step).await));
    for run_id in [&f.h.runs.bob, "run_nothing", "../runs"] {
        let named = f.of(run_id, "src/main.ts");
        answers.insert(told(&f.send_stat(&f.h.tokens.alice, &named).await));
    }
    for run_id in ["run_nothing", "../runs", &format!("{}\u{200b}", f.h.runs.alice)] {
        let named = f.of(run_id, "src/main.ts");
        answers.insert(told(&f.send_stat(&f.h.tokens.owner, &named).await));
    }
    let error = json!({ "code": "FILE_NOT_FOUND", "message": "no such file in this run's workspace" });
    let only = stringify(&json!({ "status": 200, "error": error }));
    assert_eq!(answers, HashSet::from([only]));
    f.h.close().await;
}

async fn is_refused_like_orrerys_own_when_the_configuration_names_it_as_a_secret_from_then_on(place: Place) {
    let folder = Folder::new();
    let f = folder.start(place.host()).await;
    folder.write("ws/deploy.key", "SECRET");
    symlink("deploy.key", folder.at("ws/other-name")).unwrap();
    f.alices("deploy.key").await;
    folder.secrets.borrow_mut().push(folder.named("ws/deploy.key"));
    for path in ["deploy.key", "other-name"] {
        f.forget_reads();
        assert_eq!(code(&f.alice(path).await), "FILE_NOT_FOUND", "{path}");
        assert_includes(&f.read(), json!({ "outcome": "denied", "reason": "protected" }));
    }
    f.h.close().await;
}

async fn is_refused_as_the_file_a_configured_path_opens_and_not_as_what_its_text_comes_to(place: Place) {
    let folder = Folder::new();
    let f = folder.start(place.host()).await;
    fs::create_dir(folder.at("ws/src/inner")).unwrap();
    symlink("src/inner", folder.at("ws/at")).unwrap();
    folder.write("ws/src/key", "SECRET");
    folder.write("ws/key", "not it");
    let named = folder.named("ws/at/../key");
    assert_eq!(fs::read_to_string(&named).unwrap(), "SECRET");
    folder.secrets.borrow_mut().push(named);
    assert_eq!(code(&f.alice("src/key").await), "FILE_NOT_FOUND");
    f.alices("key").await;
    f.h.close().await;
}

async fn is_gone_for_every_path_once_the_workspace_is_removed(place: Place) {
    let folder = Folder::new();
    fs::create_dir(folder.at("tree")).unwrap();
    folder.write("tree/main.ts", "export {};\n");
    // The store is not in this one, so that it outlives it.
    let start = Start {
        cwd: Some(folder.at("tree")),
        store: Some(folder.at("store")),
        ..Start::default()
    };
    let f = folder.start_with(place.host(), start).await;
    let before = f.alices("main.ts").await;
    fs::remove_dir_all(folder.at("tree")).unwrap();
    let gone = json!({ "reason": "gone", "detail": "the workspace of this run is not there any more" });
    for path in [
        "main.ts",
        "nothing.txt",
        "../outside/there.txt",
        "../ws/auth/credentials.json",
    ] {
        assert_eq!(described(&f.alice(path).await), json!({ "omitted": gone }), "{path}");
    }
    // The rest of a version that was already given still arrives, for the caller that may read the run.
    assert_eq!(f.text(&before).await, "export {};\n");
    let stranger = f.send_piece(&f.h.tokens.bob, &before, 0, 9).await;
    assert_eq!(code(&stranger.json()), "FILE_NOT_FOUND");
    // Another's run does not say even that.
    let bobs = f.of(&f.h.runs.bob, "main.ts");
    assert_eq!(code(&f.stat(&f.h.tokens.alice, &bobs).await), "FILE_NOT_FOUND");
    f.h.close().await;
}

async fn keeps_to_one_version_while_it_is_rewritten_between_the_pieces_and_shows_the_new_one_after(place: Place) {
    let folder = Folder::new();
    let f = folder.start(place.host()).await;
    let first = vec![b'A'; 3 * PIECE];
    folder.write("ws/log.bin", &first);
    let file = f.alices("log.bin").await;
    // In place, and gone.
    let between = |pieces| match pieces {
        1 => folder.write("ws/log.bin", vec![b'B'; first.len()]),
        2 => fs::remove_file(folder.at("ws/log.bin")).unwrap(),
        _ => {}
    };
    assert!(f.download_with(&file, between).await == first);
    let last = vec![b'C'; first.len()];
    folder.write("ws/log.bin", &last);
    let now = f.alices("log.bin").await;
    assert_eq!(now["contentHash"], json!(sha256_bytes(&last)));
    assert!(f.download(&now).await == last);
    // A version this daemon never described is not one it can give.
    let never = json!({ "ref": file["ref"], "contentHash": "0".repeat(64) });
    assert_includes(
        &f.piece(&never, 0, PIECE).await["error"],
        json!({ "code": "FILE_CHANGED", "details": { "contentHash": now["contentHash"] } }),
    );
    assert_includes(
        f.reads().last().unwrap(),
        json!({
            "operation": "files.read",
            "outcome": "failed",
            "reason": "FILE_CHANGED",
            "target": { "path": "log.bin", "contentHash": now["contentHash"] },
        }),
    );
    f.h.close().await;
}

async fn is_searched_for_what_the_run_protects_text_without_it_and_anything_else_not_at_all(place: Place) {
    let folder = Folder::new();
    let f = folder.start(place.host()).await;
    f.protect(SECRET).await;
    folder.write("ws/notes.md", format!("token {SECRET} end\n"));
    folder.write("ws/core.bin", [b"\0\x01\x02", SECRET.as_bytes()].concat());
    let text = f.alices("notes.md").await;
    assert_includes(&text, json!({ "mediaType": "text/markdown", "redacted": true }));
    assert_eq!(f.text(&text).await, "token [REDACTED] end\n");
    let withheld = described(&f.alice("core.bin").await);
    assert_includes(&withheld, json!({ "omitted": { "reason": "protected" } }));

    // Learned after the first piece: the next one is of another version, and is not sent.
    folder.write("ws/later.txt", "password: opensesame\n");
    let before = f.alices("later.txt").await;
    assert_eq!(f.bytes_of(&before, 0, 9).await, b"password:");
    f.protect("opensesame").await;
    assert_eq!(code(&f.piece(&before, 9, PIECE).await), "FILE_CHANGED");
    let after = f.alices("later.txt").await;
    assert_eq!(f.text(&after).await, "password: [REDACTED]\n");
    f.h.close().await;
}

async fn is_written_to_the_audit_log_once_for_each_caller_and_version_and_never_what_is_in_it(place: Place) {
    let folder = Folder::new();
    let f = folder.start(place.host()).await;
    folder.write("ws/busy.txt", vec![b'x'; 2 * PIECE + 1]);
    f.protect(SECRET).await;
    folder.write(&format!("ws/{SECRET}.txt"), "named");
    f.forget_reads();
    let file = f.alices("./busy.txt").await;
    f.download(&file).await;
    f.alices("busy.txt").await;
    f.file(&f.h.tokens.owner, &f.at("busy.txt")).await;
    f.alices(&format!("{SECRET}.txt")).await;
    let entry = |principal: &str, path: &str, content_hash: &Json| {
        json!({
            "event": "operation",
            "transport": "http",
            "actor": { "principal": principal, "kind": "credential" },
            "operation": "files.stat",
            "target": { "runId": f.h.runs.alice, "path": path, "contentHash": content_hash },
            "outcome": "succeeded",
        })
    };
    let mut reads = f.reads();
    for read in &mut reads {
        // When, by which credential and from where: each is there, and is another every time.
        let read = read.as_object_mut().unwrap();
        for field in ["at", "remote"] {
            assert!(
                read.shift_remove(field).is_some_and(|value| value.is_string()),
                "{field}"
            );
        }
        let actor = read["actor"].as_object_mut().unwrap();
        assert!(actor.shift_remove("credential").is_some_and(|value| value.is_string()));
    }
    let hash = &file["contentHash"];
    let expected = [
        entry("alice", "busy.txt", hash),
        entry("owner", "busy.txt", hash),
        entry("alice", "[REDACTED].txt", &json!(sha256("named"))),
    ];
    assert_eq!(reads, expected);
    folder.write("ws/busy.txt", "another version");
    f.alices("busy.txt").await;
    assert_eq!(f.reads().len(), 4);
    let log = stringify(&json!(f.h.audited()));
    for held in ["xxx", "another version", "hunter2"] {
        assert!(!log.contains(held), "{held}");
    }
    f.h.close().await;
}

// ---------------------------------------------------------------- on the daemon's own host

#[test]
fn is_not_reached_through_a_second_name_of_one_of_orrerys_own_files() {
    run(async {
        let folder = Folder::new();
        let f = folder.start(Rc::new(this_machine())).await;
        // The log of a run is a file, or a folder of its parts.
        let runs = folder.at("ws/.orrery/runs");
        let mut log = runs.join(&names(runs.to_str().unwrap())[0]);
        if log.is_dir() {
            log = log.join(&names(log.to_str().unwrap())[0]);
        }
        for (own, name) in [
            (folder.at("ws/auth/credentials.json"), "readme.txt"),
            (folder.at("ws/orrery.config.yaml"), "notes.txt"),
            (log, "log.txt"),
        ] {
            fs::hard_link(own, folder.at(&format!("ws/{name}"))).unwrap();
            f.forget_reads();
            assert_eq!(code(&f.alice(name).await), "FILE_NOT_FOUND", "{name}");
            assert_includes(&f.read(), json!({ "reason": "protected" }));
        }
        f.h.close().await;
    });
}

#[test]
fn swapped_for_a_link_out_while_it_is_opened_is_refused_like_any_other_and_nothing_of_it_is_kept() {
    run(async {
        let folder = Folder::new();
        let swap = Arc::new(Mutex::new(None::<(PathBuf, PathBuf)>));
        let asked = swap.clone();
        let before_lookup = move || {
            if let Some((target, path)) = asked.lock().unwrap().take() {
                fs::remove_file(&path).unwrap();
                symlink(target, path).unwrap();
            }
        };
        let seam = WorkspaceReadSeam {
            before_lookup: Some(Arc::new(before_lookup)),
            ..WorkspaceReadSeam::default()
        };
        let f = folder.start(reading_with(Some(Rc::new(Seamed(seam))))).await;
        folder.write("ws/report.txt", "mine");
        *swap.lock().unwrap() = Some((folder.at("outside/there.txt"), folder.at("ws/report.txt")));
        let swapped = f.alice("report.txt").await;
        assert!(swap.lock().unwrap().is_none());
        assert_eq!(swapped, f.alice("nothing.txt").await);
        assert_eq!(code(&swapped), "FILE_NOT_FOUND");
        let reasons: Vec<Json> = f.reads().iter().map(|read| read["reason"].clone()).collect();
        assert_eq!(reasons, ["outside", "missing"]);
        assert!(names(f.copies.dir()).is_empty());
        f.h.close().await;
    });
}

#[test]
fn is_not_one_of_the_daemons_own_copies_when_their_folder_is_in_the_workspace() {
    run(async {
        let folder = Folder::new();
        let inside = Snapshots::new(folder.named("ws/cache"), SnapshotOptions::default());
        let start = Start {
            copies: Some(Rc::new(inside)),
            ..Start::default()
        };
        let f = folder.start_with(Rc::new(this_machine()), start).await;
        let file = f.alices("src/main.ts").await;
        let hash = file["contentHash"].as_str().unwrap();
        assert_eq!(names(&folder.named("ws/cache")), [hash]);
        f.forget_reads();
        assert_eq!(code(&f.alice(&format!("cache/{hash}")).await), "FILE_NOT_FOUND");
        assert_includes(&f.read(), json!({ "reason": "protected" }));
        f.h.close().await;
    });
}

/// Rewrites the file whenever a piece of it was read, up to `limit` times.
struct Busy {
    path: PathBuf,
    rewrites: Cell<u8>,
    limit: Cell<u8>,
}

struct BusyPieces<'a>(&'a Busy, &'a dyn WorkspacePieces);

#[async_trait(?Send)]
impl WorkspacePieces for BusyPieces<'_> {
    async fn write(&self, piece: &[u8]) -> Result<()> {
        let BusyPieces(busy, pieces) = self;
        if busy.rewrites.get() < busy.limit.get() {
            busy.rewrites.set(busy.rewrites.get() + 1);
            busy.write();
        }
        pieces.write(piece).await
    }
}

impl Busy {
    /// The file as it is after so many rewrites.
    fn content(&self) -> Vec<u8> {
        vec![b'0' + self.rewrites.get() % 10; 3 * PIECE]
    }

    fn write(&self) {
        use std::os::unix::fs::FileExt as _;
        let file = fs::File::options().write(true).open(&self.path).unwrap();
        file.write_all_at(&self.content(), 0).unwrap();
    }
}

#[async_trait(?Send)]
impl WorkspaceReads for Busy {
    async fn copy(&self, request: &WorkspaceCopyRequest, pieces: &dyn WorkspacePieces) -> Result<WorkspaceCopy> {
        own().copy(request, &BusyPieces(self, pieces)).await
    }
}

#[test]
fn rewritten_while_it_is_copied_is_tried_once_more_and_then_said_to_be_changing_never_a_mix() {
    run(async {
        let folder = Folder::new();
        let busy = Rc::new(Busy {
            path: folder.at("ws/busy.bin"),
            rewrites: Cell::new(0),
            limit: Cell::new(1),
        });
        let f = folder.start(reading_with(Some(busy.clone()))).await;
        folder.write("ws/busy.bin", busy.content());
        let file = f.alices("busy.bin").await;
        assert_eq!(busy.rewrites.get(), 1);
        assert!(f.download(&file).await == vec![b'1'; 3 * PIECE]);

        busy.limit.set(u8::MAX);
        busy.write();
        f.forget_reads();
        let error = f.alice("busy.bin").await["error"].clone();
        assert_includes(&f.read(), json!({ "outcome": "failed", "reason": "FILE_CHANGED" }));
        assert_eq!(error["code"], "FILE_CHANGED");
        assert!(error["message"].as_str().unwrap().contains("being written"), "{error}");
        // Nothing is left of what was not a version.
        assert_eq!(names(f.copies.dir()), [file["contentHash"].as_str().unwrap()]);
        f.h.close().await;
    });
}

/// How often this machine was asked for a file, how many pieces it gave and how many copies it made.
#[derive(Default)]
struct Counted {
    asked: Cell<usize>,
    given: Cell<usize>,
    made: Cell<usize>,
}

struct CountedPieces<'a>(&'a Counted, &'a dyn WorkspacePieces);

fn one_more(count: &Cell<usize>) {
    count.set(count.get() + 1);
}

#[async_trait(?Send)]
impl WorkspacePieces for CountedPieces<'_> {
    async fn write(&self, piece: &[u8]) -> Result<()> {
        one_more(&self.0.given);
        self.1.write(piece).await
    }
}

#[async_trait(?Send)]
impl WorkspaceReads for Counted {
    async fn copy(&self, request: &WorkspaceCopyRequest, pieces: &dyn WorkspacePieces) -> Result<WorkspaceCopy> {
        one_more(&self.asked);
        let copy = own().copy(request, &CountedPieces(self, pieces)).await?;
        if matches!(copy, WorkspaceCopy::Copied { .. }) {
            one_more(&self.made);
        }
        Ok(copy)
    }
}

impl Folder {
    /// `files.*` over a host that counts the copies it makes.
    async fn counted(&self, options: SnapshotOptions) -> (Files, Rc<Counted>) {
        let counted = Rc::<Counted>::default();
        let start = Start {
            copies: Some(self.copies(options)),
            ..Start::default()
        };
        let host = reading_with(Some(counted.clone()));
        (self.start_with(host, start).await, counted)
    }
}

#[test]
fn is_copied_once_while_it_does_not_change_and_again_when_it_does_or_its_copy_is_lost() {
    run(async {
        let folder = Folder::new();
        let (f, counted) = folder.counted(SnapshotOptions::default()).await;
        let file = f.alices("src/main.ts").await;
        f.download(&file).await;
        f.alices("src/main.ts").await;
        assert_eq!([counted.asked.get(), counted.given.get()], [2, 1]);
        folder.write("ws/src/main.ts", "export {}; \n");
        let second = f.alices("src/main.ts").await;
        assert_ne!(second["contentHash"], file["contentHash"]);
        assert_eq!(counted.given.get(), 2);
        // Changed on the disk: what is read back is checked, so it is copied again rather than sent.
        let copy = Path::new(f.copies.dir()).join(second["contentHash"].as_str().unwrap());
        fs::write(copy, "tampered").unwrap();
        f.protect("something else").await;
        let third = f.alices("src/main.ts").await;
        assert_eq!(f.text(&third).await, "export {}; \n");
        assert_eq!(counted.given.get(), 3);
        f.h.close().await;
    });
}

/// How a copy goes that a caller was given a piece of.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lost {
    /// By the clock alone: the timer that removes it has not come yet.
    Expired,
    LetGo,
    Removed,
}

#[test]
fn is_not_sent_from_memory_once_its_copy_has_expired_been_let_go_or_been_removed() {
    run(async {
        for why in [Lost::Expired, Lost::LetGo, Lost::Removed] {
            let folder = Folder::new();
            let clock = FakeClock::new();
            let options = SnapshotOptions {
                idle_ms: 60_000,
                max_bytes: if why == Lost::LetGo { 20 } else { 1 << 20 },
                clock: Rc::new(clock.clone()),
                ..SnapshotOptions::default()
            };
            let (f, counted) = folder.counted(options).await;
            folder.write("ws/src/other.ts", "other text\n\n");
            let file = f.alices("src/main.ts").await;
            let hash = file["contentHash"].as_str().unwrap();
            let lose = async || match why {
                Lost::Expired => clock.advance(60_001),
                Lost::LetGo => drop(f.alices("src/other.ts").await),
                Lost::Removed => fs::remove_file(Path::new(f.copies.dir()).join(hash)).unwrap(),
            };
            // Ready in memory, and sent from there.
            assert_eq!(f.bytes_of(&file, 0, PIECE).await, b"export {};\n", "{why:?}");
            let before = counted.made.get();
            lose().await;
            let between = counted.made.get();
            // The file is still that version: it is copied again, and the piece is of the new copy.
            assert_eq!(f.bytes_of(&file, 0, PIECE).await, b"export {};\n", "{why:?}");
            assert!(between - before <= 1, "{why:?}");
            assert_eq!(counted.made.get() - between, 1, "{why:?}");

            lose().await;
            folder.write("ws/src/main.ts", "rewritten\n");
            let error = f.piece(&file, 0, PIECE).await["error"].clone();
            let now = json!({ "contentHash": sha256("rewritten\n") });
            assert_includes(&error, json!({ "code": "FILE_CHANGED", "details": now }));
            f.h.close().await;
        }
    });
}

#[test]
fn is_kept_for_as_long_as_its_pieces_are_asked_for_though_they_come_from_memory() {
    run(async {
        let folder = Folder::new();
        let clock = FakeClock::new();
        let options = SnapshotOptions {
            idle_ms: 60_000,
            clock: Rc::new(clock.clone()),
            ..SnapshotOptions::default()
        };
        let (f, counted) = folder.counted(options).await;
        let file = f.alices("src/main.ts").await;
        for _ in 0..3 {
            clock.advance(40_000);
            assert_eq!(f.bytes_of(&file, 0, PIECE).await, b"export {};\n");
            assert!(f.copies.has(file["contentHash"].as_str().unwrap()));
        }
        assert_eq!(counted.made.get(), 1);
        f.h.close().await;
    });
}

/// Gives every run a folder of its own, with one file that says which and one that is always the same.
struct EachItsOwn {
    root: PathBuf,
    made: RefCell<usize>,
}

#[async_trait(?Send)]
impl WorkspaceProvider for EachItsOwn {
    fn name(&self) -> &str {
        "each-its-own"
    }

    async fn provision(&self, _: ProvisionInput) -> Result<Workspace> {
        let made = {
            let mut made = self.made.borrow_mut();
            *made += 1;
            *made
        };
        let cwd = self.root.join(format!("run-{made}"));
        fs::create_dir(&cwd).unwrap();
        fs::write(cwd.join("a.txt"), format!("file of run {made}")).unwrap();
        fs::write(cwd.join("b.txt"), "the same bytes").unwrap();
        let workspace = json!({ "hostId": "local", "cwd": cwd.to_str().unwrap(), "provider": self.name() });
        Ok(from_value(workspace).unwrap())
    }
}

#[test]
fn is_not_reached_by_its_hash_through_another_run_though_that_run_has_the_same_bytes_elsewhere() {
    run(async {
        let folder = Folder::new();
        let provider = EachItsOwn {
            root: folder.root.clone(),
            made: RefCell::new(0),
        };
        let start = Start {
            provider: Some(Rc::new(provider)),
            ..Start::default()
        };
        let f = folder.start_with(Rc::new(this_machine()), start).await;
        let owner = &f.h.tokens.owner;
        let bobs = f.of(&f.h.runs.bob, "a.txt");
        let (mine, theirs) = (f.at("a.txt"), bobs);
        let (mine, theirs) = tokio::join!(f.file(owner, &mine), f.file(owner, &theirs));
        assert_eq!(f.text(&mine).await, "file of run 1");
        let crossed = json!({ "ref": mine["ref"], "contentHash": theirs["contentHash"] });
        let crossed = f.send_piece(owner, &crossed, 0, 100).await.json();
        let now = json!({ "contentHash": mine["contentHash"] });
        assert_includes(&crossed["error"], json!({ "code": "FILE_CHANGED", "details": now }));
        // alice's run has these bytes too, in b.txt: not under this path, and not in bob's run.
        let same = f.alices("b.txt").await;
        for wrong in [f.at("a.txt"), f.of(&f.h.runs.bob, "b.txt")] {
            let wrong = json!({ "ref": wrong, "contentHash": same["contentHash"] });
            let answer = f.piece(&wrong, 0, PIECE).await;
            assert!(["FILE_CHANGED", "FILE_NOT_FOUND"].contains(&code(&answer)), "{answer}");
            assert_eq!(answer.get("result"), None);
        }
        f.h.close().await;
    });
}

#[test]
fn is_taken_from_the_folder_of_the_step_that_is_named_when_it_worked_in_one_of_its_own() {
    run(async {
        let folder = Folder::new();
        let f = folder.start(Rc::new(this_machine())).await;
        fs::create_dir(folder.at("fork")).unwrap();
        folder.write("fork/main.ts", "forked");
        let run_id = &f.h.runs.legacy;
        let owner = &f.h.tokens.owner;
        let state = f.h.orchestrator.get_state(run_id).await.unwrap();
        let mut steps = state.steps.keys();
        let (first, second) = (steps.next().unwrap(), steps.next().unwrap());
        for folder in [folder.named("ws"), folder.named("fork")] {
            let payload = json!({
                "stepRunId": first, "sessionId": format!("s-{folder}"), "agentId": "claude", "hostId": "local", "cwd": folder,
            });
            f.h.append("agent.session.opened", run_id, payload).await;
        }
        let at = |path: &str, step: &str| {
            let mut named = f.of(run_id, path);
            named["stepRunId"] = json!(step);
            named
        };
        let forked = f.file(owner, &at("main.ts", first)).await;
        assert_eq!(forked["contentHash"], json!(sha256("forked")));
        let own = f.stat(owner, &f.of(run_id, "main.ts")).await;
        assert_eq!(code(&own), "FILE_NOT_FOUND");
        // A step that opened no session worked in the run's.
        let whole = f.file(owner, &at("src/main.ts", second)).await;
        assert_eq!(whole["contentHash"], json!(sha256("export {};\n")));
        // Its folder was Orrery's to make, so a link in its place is not it.
        fs::remove_dir_all(folder.at("fork")).unwrap();
        symlink(folder.at("outside"), folder.at("fork")).unwrap();
        let linked = described(&f.stat(owner, &at("there.txt", first)).await);
        assert_includes(&linked, json!({ "omitted": { "reason": "gone" } }));
        f.h.close().await;
    });
}

#[test]
fn is_withheld_with_the_rest_of_a_run_whose_history_may_not_be_read_also_a_version_already_given() {
    run(async {
        let folder = Folder::new();
        let f = folder.start(Rc::new(this_machine())).await;
        let file = f.alices("src/main.ts").await;
        f.watched
            .events
            .set(|| async { Err(OrreryError::new(ErrorCode::RunState, "history is withheld")) });
        assert_eq!(code(&f.piece(&file, 0, PIECE).await), "RUN_STATE");
        assert_eq!(code(&f.alice("src/main.ts").await), "RUN_STATE");
        f.watched.events.set(|| async { Ok(()) });
        f.h.close().await;
    });
}
