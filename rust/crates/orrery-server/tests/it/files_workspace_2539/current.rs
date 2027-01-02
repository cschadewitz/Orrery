//! A workspace file that is asked about again and again while an agent writes it (#2545): the
//! `knownHash` of `files.stat` (protocol 2.199, incubating flag `remote-files`), and what is kept of the
//! versions. On the daemon's own host, and on an SSH host through its helper. From
//! packages/daemon/test/files-current-2545.test.ts.

use std::cell::{Cell, RefCell};

use futures_util::future::join_all;
use orrery_contracts::agents::{WorkspaceChanges, WorkspaceChangesRequest, WorkspaceLook, WorkspaceLookRequest};
use orrery_core::util::hash::sha256_bytes;
use orrery_protocol::{FILES_STAT_PARAMS_SCHEMA, HELLO_RESULT_SCHEMA, PROTOCOL_VERSION};
use orrery_testkit::until;
use pretty_assertions::assert_eq;

use super::contained::{PIECE, Place, SECRET, on_either_host};
use super::*;

/// A host that is asked for files, and what came of it.
pub struct Asked {
    host: Rc<dyn AgentHost>,
    /// Copies being made now, and the most at once.
    now: Cell<usize>,
    most: Cell<usize>,
    looks: Cell<usize>,
    pub pieces: Cell<usize>,
    /// Runs while a file is copied, once a piece of it was given.
    during: RefCell<Option<Box<dyn Fn()>>>,
}

struct AskedPieces<'a>(&'a Asked, &'a dyn WorkspacePieces);

#[async_trait(?Send)]
impl WorkspacePieces for AskedPieces<'_> {
    async fn write(&self, piece: &[u8]) -> Result<()> {
        let AskedPieces(asked, pieces) = self;
        asked.pieces.set(asked.pieces.get() + 1);
        pieces.write(piece).await?;
        if let Some(during) = &*asked.during.borrow() {
            during();
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl WorkspaceReads for Asked {
    async fn copy(&self, request: &WorkspaceCopyRequest, pieces: &dyn WorkspacePieces) -> Result<WorkspaceCopy> {
        self.looks.set(self.looks.get() + 1);
        self.now.set(self.now.get() + 1);
        self.most.set(self.most.get().max(self.now.get()));
        let files = self.host.fs();
        let copied = files
            .workspace()
            .unwrap()
            .copy(request, &AskedPieces(self, pieces))
            .await;
        self.now.set(self.now.get() - 1);
        copied
    }
    async fn look(&self, request: &WorkspaceLookRequest) -> Result<WorkspaceLook> {
        self.host.fs().workspace().unwrap().look(request).await
    }
    async fn changes(
        &self,
        request: &WorkspaceChangesRequest,
        name: &dyn for<'n> Fn(Option<&'n str>),
    ) -> Result<WorkspaceChanges> {
        self.host.fs().workspace().unwrap().changes(request, name).await
    }
}

pub fn asked(host: Rc<dyn AgentHost>) -> Rc<Asked> {
    Rc::new(Asked {
        host,
        now: Cell::new(0),
        most: Cell::new(0),
        looks: Cell::new(0),
        pieces: Cell::new(0),
        during: RefCell::default(),
    })
}

impl Folder {
    async fn asked_at(&self, place: Place, options: SnapshotOptions) -> (Files, Rc<Asked>) {
        let asked = asked(place.host());
        let start = Start {
            copies: Some(self.copies(options)),
            ..Start::default()
        };
        let host = reading_with(Some(asked.clone()));
        (self.start_with(host, start).await, asked)
    }

    async fn asked(&self, place: Place) -> (Files, Rc<Asked>) {
        self.asked_at(place, SnapshotOptions::default()).await
    }

    /// Written beside it and put in its place, as a program that does not want to be read half way does.
    fn replace(&self, path: &str, content: impl AsRef<[u8]>) {
        self.write("next", content);
        fs::rename(self.at("next"), self.at("ws").join(path)).unwrap();
    }
}

impl Files {
    async fn ask_as(&self, token: &str, path: &str, known: &Json) -> Json {
        let params = json!({ "ref": self.at(path), "knownHash": known });
        self.h.send(Some(token), "files.stat", params, &[]).await.json()
    }

    /// What alice is told of a file of which she has the version `known`.
    pub async fn ask(&self, path: &str, known: &str) -> Json {
        described(&self.ask_as(&self.h.tokens.alice, path, &json!(known)).await)
    }

    /// The file, which is not the version `known`.
    pub async fn another(&self, path: &str, known: &str) -> Json {
        let answer = self.ask(path, known).await;
        assert!(answer["file"].is_object(), "{answer}");
        answer["file"].clone()
    }
}

pub fn hash(file: &Json) -> &str {
    file["contentHash"].as_str().unwrap()
}

pub fn unchanged(hash: &str) -> Json {
    json!({ "unchanged": true, "contentHash": hash })
}

// ---------------------------------------------------------------- on either host

on_either_host! {
    is_said_to_be_unchanged_while_it_is_what_the_caller_has_and_is_described_when_it_is_not
    is_not_unchanged_once_a_value_of_it_is_protected_and_then_goes_by_the_text_without_it
    with_a_value_over_the_edge_of_a_piece_sends_no_byte_of_it_in_any_piece
    is_copied_for_one_look_at_a_time_and_each_caller_hears_of_a_look_that_began_after_it_asked
}

async fn is_said_to_be_unchanged_while_it_is_what_the_caller_has_and_is_described_when_it_is_not(place: Place) {
    let folder = Folder::new();
    let (f, asked) = folder.asked(place).await;
    folder.replace("plot.txt", "first");
    let first = f.alices("plot.txt").await;
    let before = asked.pieces.get();
    assert_eq!(f.ask("plot.txt", hash(&first)).await, unchanged(hash(&first)));
    // Without a copy: the host tells it by its identity, size and times.
    assert_eq!(asked.pieces.get(), before);
    // A hash of something else gets what one gets without it.
    assert_eq!(f.another("plot.txt", &sha256("other")).await, first);

    folder.replace("plot.txt", "second");
    let second = f.another("plot.txt", hash(&first)).await;
    assert_eq!(hash(&second), sha256("second"));
    // Back to the bytes of the first, which is another file with them: the caller of the first has them.
    folder.replace("plot.txt", "first");
    assert_eq!(f.ask("plot.txt", hash(&first)).await, unchanged(hash(&first)));
    assert_eq!(hash(&f.another("plot.txt", hash(&second)).await), hash(&first));
    // One line for each caller and version, also of what was only said to be unchanged.
    let reads = f.reads();
    let versions: Vec<&Json> = reads.iter().map(|read| &read["target"]["contentHash"]).collect();
    assert_eq!(versions, [&first["contentHash"], &second["contentHash"]]);
    f.h.close().await;
}

async fn is_not_unchanged_once_a_value_of_it_is_protected_and_then_goes_by_the_text_without_it(place: Place) {
    let folder = Folder::new();
    let (f, _) = folder.asked(place).await;
    f.protect("something else").await;
    folder.replace("notes.md", format!("token {SECRET} end\n"));
    let open = f.alices("notes.md").await;
    f.protect(SECRET).await;
    let without = f.another("notes.md", hash(&open)).await;
    let expected = json!({ "redacted": true, "contentHash": sha256("token [REDACTED] end\n") });
    assert_includes(&without, expected);
    assert_eq!(f.ask("notes.md", hash(&without)).await, unchanged(hash(&without)));
    // The bytes as they are on the host are no version a caller may have, and get no other answer.
    assert_eq!(f.another("notes.md", hash(&open)).await, without);

    let bytes = [b"\0\x01\x02", SECRET.as_bytes()].concat();
    folder.replace("core.bin", &bytes);
    let omitted = described(&f.alice("core.bin").await);
    assert_includes(&omitted, json!({ "omitted": { "reason": "protected" } }));
    assert_eq!(f.ask("core.bin", &sha256_bytes(&bytes)).await, omitted);
    f.h.close().await;
}

async fn with_a_value_over_the_edge_of_a_piece_sends_no_byte_of_it_in_any_piece(place: Place) {
    let folder = Folder::new();
    let (f, _) = folder.asked(place).await;
    f.protect(SECRET).await;
    // Half before the edge of the first piece and half after it, and the same at the second.
    let mut text = vec![b'x'; 3 * PIECE];
    for edge in [PIECE, 2 * PIECE] {
        text[edge - 7..][..SECRET.len()].copy_from_slice(SECRET.as_bytes());
    }
    folder.replace("long.log", &text);
    let file = f.alices("long.log").await;
    let sent = f.text(&file).await;
    let left: Vec<&str> = sent.split('x').filter(|part| !part.is_empty()).collect();
    assert_eq!(left, ["[REDACTED]", "[REDACTED]"]);
    // What is not text is not sent at all: not described, and no piece under the hash it would have.
    let clip = [b"\0\x01\x02\x03".as_slice(), &text].concat();
    folder.replace("clip.mp4", &clip);
    let omitted = described(&f.alice("clip.mp4").await);
    assert_includes(&omitted, json!({ "omitted": { "reason": "protected" } }));
    let wrong = json!({ "ref": f.at("clip.mp4"), "contentHash": sha256_bytes(&clip) });
    let wrong = f.piece(&wrong, 0, PIECE).await;
    assert_eq!(wrong.get("result"), None);
    assert!(wrong["error"].is_object(), "{wrong}");
    f.h.close().await;
}

async fn is_copied_for_one_look_at_a_time_and_each_caller_hears_of_a_look_that_began_after_it_asked(place: Place) {
    let folder = Rc::new(Folder::new());
    let (f, asked) = folder.asked(place).await;
    let version = Rc::new(Cell::new(0));
    folder.replace("busy.txt", "version 0");
    // Another version is put there while each copy is made.
    let next = {
        let (folder, version) = (folder.clone(), version.clone());
        move || {
            version.set(version.get() + 1);
            folder.replace("busy.txt", format!("version {}", version.get()));
        }
    };
    asked.during.replace(Some(Box::new(next)));
    let callers = (0..12).map(async |_| {
        let since = version.get();
        (since, f.alice("busy.txt").await)
    });
    for (since, answer) in join_all(callers).await {
        if answer.get("error").is_some() {
            assert_eq!(code(&answer), "FILE_CHANGED");
            continue;
        }
        let text = f.bytes_of(&described(&answer)["file"], 0, PIECE).await;
        let text = String::from_utf8(text).unwrap();
        let given: i32 = text.strip_prefix("version ").unwrap().parse().unwrap();
        assert!(given >= since, "{given} was given for {since}");
    }
    assert_eq!(asked.most.get(), 1);
    // Those that came together shared a look: far fewer than one for each.
    assert!(asked.looks.get() <= 6, "{}", asked.looks.get());
    asked.during.replace(None);
    f.h.close().await;
}

// ---------------------------------------------------------------- the versions of a file that is written again and again

#[test]
fn do_not_pile_up_and_one_that_is_being_read_is_read_to_its_end() {
    run(async {
        let folder = Folder::new();
        let (f, _) = folder.asked(Place::ThisMachine).await;
        let long = |round: u8| vec![b'0' + round % 10; PIECE + 10];
        folder.replace("busy.bin", long(0));
        let first = f.alices("busy.bin").await;
        f.bytes_of(&first, 0, PIECE).await;
        let mut known = hash(&first).to_owned();
        for round in 1..=9 {
            folder.replace("busy.bin", long(round));
            known = hash(&f.another("busy.bin", &known).await).to_owned();
            // Somebody is slow, and still in the middle of the first.
            assert_eq!(f.bytes_of(&first, PIECE, PIECE).await, b"0".repeat(10));
            // The newest, and four that were read last.
            let kept = names(f.copies.dir());
            assert!(kept.len() <= 5, "{kept:?}");
        }
        let kept = names(f.copies.dir());
        assert!(kept.iter().any(|name| name == hash(&first)));
        assert!(kept.contains(&known));
        assert!(f.copies.held_bytes() <= 5 * (PIECE as u64 + 10));
        f.h.close().await;
    });
}

#[test]
fn go_soon_after_nobody_reads_them_and_the_newest_stays() {
    run(async {
        let folder = Folder::new();
        let options = SnapshotOptions {
            old_idle_ms: 150,
            ..SnapshotOptions::default()
        };
        let (f, _) = folder.asked_at(Place::ThisMachine, options).await;
        folder.replace("plot.txt", "first");
        let first = f.alices("plot.txt").await;
        folder.replace("plot.txt", "second");
        let second = f.another("plot.txt", hash(&first)).await;
        until(|| names(f.copies.dir()) == [hash(&second)]).await;
        assert_eq!(f.ask("plot.txt", hash(&second)).await, unchanged(hash(&second)));
        f.h.close().await;
    });
}

#[test]
fn leave_another_files_copy_of_the_same_bytes_alone() {
    run(async {
        let folder = Folder::new();
        let options = SnapshotOptions {
            old_idle_ms: 50,
            ..SnapshotOptions::default()
        };
        let (f, asked) = folder.asked_at(Place::ThisMachine, options).await;
        folder.replace("b.txt", "the same");
        let other = f.alices("b.txt").await;
        folder.replace("a.txt", "the same");
        f.alices("a.txt").await;
        for next in ["1", "2", "3", "4", "5", "6"] {
            folder.replace("a.txt", next);
            f.alices("a.txt").await;
        }
        until(|| names(f.copies.dir()).len() == 2).await;
        let before = asked.pieces.get();
        // Prepared again under other protected values, so its copy is read and not what is in memory.
        f.protect("something else").await;
        assert_eq!(f.bytes_of(&other, 0, PIECE).await, b"the same");
        assert_eq!(asked.pieces.get(), before);
        f.h.close().await;
    });
}

// ---------------------------------------------------------------- the hash a caller has

#[test]
fn is_not_answered_once_the_credential_is_revoked_not_even_that_nothing_changed() {
    run(async {
        let folder = Folder::new();
        folder.write("ws/log.txt", "one\n");
        let (f, _) = folder.asked(Place::ThisMachine).await;
        let file = f.alices("log.txt").await;
        f.h.credentials.revoke(&f.h.ids.alice).await.unwrap();
        let refused = f.ask_as(&f.h.tokens.alice, "log.txt", &file["contentHash"]).await;
        assert_eq!(code(&refused), "AUTH_INVALID");
        assert_eq!(refused.get("result"), None);
        f.h.close().await;
    });
}

#[test]
fn tells_another_nothing_about_a_run_that_is_not_theirs_nor_that_a_file_is_not_there() {
    run(async {
        let folder = Folder::new();
        let (f, _) = folder.asked(Place::ThisMachine).await;
        folder.replace("mine.txt", "mine");
        f.alices("mine.txt").await;
        let (alice, bob) = (&f.h.tokens.alice, &f.h.tokens.bob);
        let mut answers = Vec::new();
        for (token, path, known) in [
            (bob, "mine.txt", "mine"),
            (bob, "mine.txt", "other"),
            (alice, "nothing.txt", "mine"),
            (alice, "../outside.txt", "mine"),
        ] {
            let answer = f.ask_as(token, path, &json!(sha256(known))).await;
            answers.push(answer["error"].clone());
        }
        assert_includes(&answers[0], json!({ "code": "FILE_NOT_FOUND" }));
        for answer in &answers {
            assert_eq!(answer, &answers[0]);
        }
        f.h.close().await;
    });
}

#[test]
fn is_taken_by_a_daemon_that_lists_it_in_hello_and_only_there() {
    run(async {
        let folder = Folder::new();
        let (f, _) = folder.asked(Place::ThisMachine).await;
        let alice = &f.h.tokens.alice;
        let hello = async || {
            let params = json!({ "client": "t/1", "protocol": PROTOCOL_VERSION });
            let body = f.h.rpc(alice, "hello", params).await;
            HELLO_RESULT_SCHEMA.parse(&body["result"]).unwrap()
        };
        assert_eq!(hello().await["fileFields"], json!(["knownHash"]));
        for known in [json!(""), json!("abc"), json!("A".repeat(64)), json!(1)] {
            assert_eq!(code(&f.ask_as(alice, "a.txt", &known).await), "PROTOCOL_MESSAGE");
        }
        let params = json!({ "ref": f.at("a.txt"), "knownHash": sha256("a") });
        assert_eq!(FILES_STAT_PARAMS_SCHEMA.parse(&params).unwrap(), params);
        let _off = only_features(&[]);
        assert_eq!(hello().await.get("fileFields"), None);
        f.h.close().await;
    });
}

#[test]
fn is_an_answer_of_its_own_and_never_beside_a_file() {
    let known = sha256("x");
    let named = json!({ "kind": "workspace", "runId": "r", "path": "a" });
    let file = json!({ "ref": named, "name": "a", "mediaType": "text/plain", "size": 1, "contentHash": known });
    let parses = |result: &Json| FILES_STAT_RESULT_SCHEMA.parse(result).is_ok();
    assert!(parses(&unchanged(&known)));
    assert!(parses(&json!({ "file": file })));
    for wrong in [
        json!({}),
        json!({ "unchanged": true }),
        json!({ "contentHash": known }),
        json!({ "unchanged": false, "contentHash": known }),
        json!({ "file": file, "contentHash": known }),
        json!({ "file": file, "unchanged": true, "contentHash": known }),
        json!({ "omitted": { "reason": "gone", "detail": "gone" }, "unchanged": true, "contentHash": known }),
    ] {
        assert!(!parses(&wrong), "{wrong}");
    }
}
