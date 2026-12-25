//! Conformance for the durable inbox base (#450, shared with #375's peer mailboxes): append-unique
//! by key, the per-inbox and per-stream sequence, consumer cursors and fencing, run against every
//! backend. Two `inbox()` handles on one durable root stand in for two processes. A SQLite store
//! keeps its inboxes in the same files.

use std::cell::{Cell, OnceCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use futures_util::future::join_all;
use orrery_base::{ErrorCode, FakeClock, Json, OrreryError, Result, json};
use orrery_store::{
    DurableInbox, INBOX_MAX_LOG_BYTES, INBOX_MAX_RECORD_BYTES, InMemoryDurableInbox, InboxAdvanced, InboxAppend,
    InboxAppended, InboxCursorRecord, InboxFence, InboxFenceOptions, InboxFenceRecord, InboxGuard, InboxItem,
    InboxItemQuery, InboxRecord, InboxSettleOptions, InboxState, InboxWriteOptions, JsonlDurableInbox,
    JsonlDurableInboxOptions, inbox_digest,
};
use pretty_assertions::assert_eq;
use serde::{Deserialize, Serialize};

use crate::refusal::assert_refused;
use crate::support::{TempDir, names_in, parse, read, write};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Body {
    text: String,
    #[serde(default)]
    n: i64,
}

fn body_n(text: &str, n: i64) -> Body {
    Body {
        text: text.to_owned(),
        n,
    }
}

fn body(text: &str) -> Body {
    body_n(text, 0)
}

/// The body's schema: a text of "refused" does not match it.
fn schema(raw: Json) -> Result<Body> {
    let body: Body = parse(raw)?;
    if body.text == "refused" {
        return Err(OrreryError::plain("refused"));
    }
    Ok(body)
}

type Inbox = Rc<dyn DurableInbox<Body>>;

/// One empty store root, opened as often as a test needs.
struct Root {
    clock: FakeClock,
    dir: Option<TempDir>,
    memory: OnceCell<Inbox>,
}

impl Root {
    fn new(dir: Option<TempDir>) -> Self {
        Root {
            clock: FakeClock::new(),
            dir,
            memory: OnceCell::new(),
        }
    }

    fn file() -> Self {
        Self::new(Some(TempDir::new()))
    }

    /// A new handle each call, or the one in-process handle of the memory backend.
    fn inbox(&self) -> Inbox {
        let clock = Rc::new(self.clock.clone());
        match &self.dir {
            Some(dir) => {
                let options = JsonlDurableInboxOptions {
                    clock: Some(clock),
                    ..Default::default()
                };
                Rc::new(JsonlDurableInbox::new(dir.join("inbox"), schema, options))
            }
            None => {
                let memory = || Rc::new(InMemoryDurableInbox::new(schema, Some(clock))) as Inbox;
                self.memory.get_or_init(memory).clone()
            }
        }
    }

    fn path(&self, id: &str) -> String {
        self.dir.as_ref().unwrap().join(&format!("inbox/{id}.jsonl"))
    }

    /// Write inbox `id`'s log as another writer left it.
    fn seed(&self, id: &str, content: &str) {
        std::fs::create_dir_all(self.dir.as_ref().unwrap().join("inbox")).unwrap();
        write(&self.path(id), content);
    }
}

/// Run `test` on every backend.
async fn each(test: impl AsyncFn(&Root)) {
    test(&Root::new(None)).await;
    test(&Root::file()).await;
}

fn append(key: &str, body: Body) -> InboxAppend<Body> {
    InboxAppend::new(key, body)
}

fn item_of(key: &str) -> InboxAppend<Body> {
    append(key, body(key))
}

fn any() -> InboxWriteOptions {
    InboxWriteOptions::default()
}

fn at(seq: i64) -> InboxWriteOptions {
    InboxWriteOptions {
        expected_seq: Some(seq),
        ..any()
    }
}

fn fenced(holder: &str, token: i64) -> InboxWriteOptions {
    InboxWriteOptions {
        fence: Some(fence(holder, token)),
        ..any()
    }
}

fn fence(holder: &str, token: i64) -> InboxFence {
    InboxFence {
        holder: holder.to_owned(),
        token,
    }
}

fn guard(check: impl AsyncFn() -> Result<()> + 'static) -> Option<InboxGuard> {
    let check = Rc::new(check);
    Some(Rc::new(move || {
        let check = check.clone();
        Box::pin(async move { check().await })
    }))
}

fn guarded(check: impl AsyncFn() -> Result<()> + 'static) -> InboxWriteOptions {
    InboxWriteOptions {
        guard: guard(check),
        ..any()
    }
}

fn settling(fence: Option<InboxFence>, guard: Option<InboxGuard>) -> InboxSettleOptions {
    InboxSettleOptions { fence, guard }
}

async fn lease_lost() -> Result<()> {
    // An async refusal counts as much as a sync one (a LeaseStore check is async).
    tokio::time::sleep(Duration::from_millis(1)).await;
    Err(OrreryError::plain("lease lost"))
}

#[track_caller]
fn assert_lease_lost<T: std::fmt::Debug>(result: Result<T>) {
    assert_eq!(result.unwrap_err().to_string(), "lease lost");
}

async fn keys(inbox: &Inbox) -> Vec<String> {
    let items = inbox.items("in", InboxItemQuery::default()).await.unwrap();
    items.into_iter().map(|item| item.key).collect()
}

async fn pending(inbox: &Inbox, consumer: &str) -> Vec<String> {
    let items = inbox.pending("in", consumer, InboxItemQuery::default()).await.unwrap();
    items.into_iter().map(|item| item.key).collect()
}

fn cursors(entries: &[(&str, i64)]) -> InboxState {
    InboxState {
        next_seq: 0,
        cursors: entries
            .iter()
            .map(|(name, after)| ((*name).to_owned(), *after))
            .collect(),
        fence: None,
    }
}

#[tokio::test(flavor = "local")]
async fn appends_once_per_key_the_same_content_replays_the_stored_item_other_content_is_a_conflict() {
    each(async |b| {
        let inbox = b.inbox();
        let first = inbox.append("in", append("k1", body("a")), any()).await.unwrap();
        assert!(first.fresh);
        assert_eq!(
            (first.item.seq, first.item.stream_seq, first.item.key.as_str()),
            (0, 0, "k1")
        );
        assert_eq!(first.item.body, body("a"));
        assert_eq!(first.item.digest, inbox_digest(&json!({ "text": "a", "n": 0 })));
        // From another handle too, and whatever the key order of the body.
        assert_eq!(first.item.digest, inbox_digest(&json!({ "n": 0, "text": "a" })));
        let again = b.inbox().append("in", append("k1", body("a")), any()).await.unwrap();
        assert_eq!((again.fresh, &again.item), (false, &first.item));
        let conflict = b.inbox().append("in", append("k1", body("b")), any()).await;
        let details = json!({ "reason": "key-conflict", "seq": 0 });
        assert_refused(conflict, ErrorCode::RetryConflict, details);
        // A caller digest decides what "the same" means: the original is returned, unchanged.
        let digested = |n| InboxAppend {
            digest: Some("d-1".to_owned()),
            ..append("k2", body_n("x", n))
        };
        inbox.append("in", digested(1), any()).await.unwrap();
        let replay = inbox.append("in", digested(2), any()).await.unwrap();
        assert_eq!((replay.fresh, replay.item.seq, replay.item.body.n), (false, 1, 1));
        let seqs: Vec<_> = inbox.read("in").await.unwrap().iter().map(InboxRecord::seq).collect();
        assert_eq!(seqs, [0, 1]);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn lets_exactly_one_of_several_concurrent_appends_under_one_key_write_across_handles() {
    each(async |b| {
        let handles: Vec<_> = (0..6).map(|_| b.inbox()).collect();
        let writes = handles
            .iter()
            .map(|inbox| inbox.append("in", append("same", body("t")), any()));
        let results: Vec<_> = join_all(writes).await.into_iter().map(Result::unwrap).collect();
        assert_eq!(results.iter().filter(|result| result.fresh).count(), 1);
        assert!(results.iter().all(|result| result.item.seq == 0));
        assert_eq!(b.inbox().read("in").await.unwrap().len(), 1);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn sequences_each_inbox_gap_free_across_handles_and_each_stream_within_it() {
    each(async |b| {
        let handles = [b.inbox(), b.inbox()];
        let writes = (0..8).map(|i| {
            let input = InboxAppend {
                stream: Some(if i % 4 < 2 { "alice" } else { "bob" }.to_owned()),
                ..item_of(&format!("k{i}"))
            };
            let (inbox, id) = (&handles[i % 2], format!("in-{}", i % 2));
            async move { inbox.append(&id, input, any()).await }
        });
        join_all(writes)
            .await
            .into_iter()
            .for_each(|result| assert!(result.unwrap().fresh));
        let inbox = b.inbox();
        let all = InboxItemQuery::default;
        for id in ["in-0", "in-1"] {
            let items = inbox.items(id, all()).await.unwrap();
            assert_eq!(items.iter().map(|item| item.seq).collect::<Vec<_>>(), [0, 1, 2, 3]);
            for stream in ["alice", "bob"] {
                let of = items.iter().filter(|item| item.stream.as_deref() == Some(stream));
                assert_eq!(of.map(|item| item.stream_seq).collect::<Vec<_>>(), [0, 1]);
            }
        }
        let alice = InboxItemQuery {
            stream: Some("alice".to_owned()),
            ..all()
        };
        let items = inbox.items("in-0", alice).await.unwrap();
        assert!(items.len() == 2 && items.iter().all(|item| item.stream.as_deref() == Some("alice")));
        let one = InboxItemQuery {
            after: Some(1),
            limit: Some(1),
            ..all()
        };
        let items = inbox.items("in-0", one).await.unwrap();
        assert_eq!(items.iter().map(|item| item.seq).collect::<Vec<_>>(), [2]);
        let none = InboxItemQuery {
            limit: Some(0),
            ..all()
        };
        let refused = inbox.items("in-0", none).await.unwrap_err();
        assert_eq!(
            refused.to_string(),
            "inbox query limit must be a positive integer, got 0"
        );
        assert_eq!(inbox.list().await.unwrap(), ["in-0", "in-1"]);
        assert_eq!(inbox.read("in-none").await.unwrap(), []);
        assert_eq!(inbox.state("in-none").await.unwrap(), InboxState::default());
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn keeps_a_durable_forward_only_cursor_per_named_consumer() {
    each(async |b| {
        let inbox = b.inbox();
        for key in ["a", "b", "c"] {
            inbox.append("in", item_of(key), any()).await.unwrap();
        }
        let moved = |after, fresh| InboxAdvanced { after, fresh };
        assert_eq!(pending(&inbox, "router").await, ["a", "b", "c"]);
        assert_eq!(inbox.advance("in", "router", 1, any()).await.unwrap(), moved(1, true));
        // Another handle sees it; another consumer is not affected by it.
        assert_eq!(pending(&b.inbox(), "router").await, ["c"]);
        assert_eq!(pending(&b.inbox(), "coordinator").await, ["a", "b", "c"]);
        assert_eq!(
            b.inbox().advance("in", "router", 1, any()).await.unwrap(),
            moved(1, false)
        );
        let behind = inbox.advance("in", "router", 0, any()).await;
        let details = json!({ "reason": "cursor-behind", "current": 1 });
        assert_refused(behind, ErrorCode::RevisionStale, details);
        // The log holds 4 records now (3 items, 1 cursor); a cursor never points past the last.
        let past = inbox.advance("in", "router", 4, any()).await;
        assert_refused(past, ErrorCode::InboxInvalid, json!({ "reason": "cursor-past-end" }));
        assert_eq!(inbox.advance("in", "router", 3, any()).await.unwrap(), moved(3, true));
        assert!(pending(&inbox, "router").await.is_empty());
        let state = InboxState {
            next_seq: 5,
            ..cursors(&[("router", 3)])
        };
        assert_eq!(b.inbox().state("in").await.unwrap(), state);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn fences_writes_once_a_fence_exists_only_its_current_holder_writes_a_replay_included() {
    each(async |b| {
        let inbox = b.inbox();
        let stale = |result: Result<InboxAppended<Body>>, details| {
            assert_refused(result, ErrorCode::RevisionStale, details);
        };
        inbox.append("in", append("early", body("e")), any()).await.unwrap();
        let unknown = inbox.append("in", item_of("x"), fenced("daemon-a", 1)).await;
        stale(unknown, json!({ "reason": "fence-unknown" }));
        let a = inbox
            .acquire_fence("in", "daemon-a", InboxFenceOptions::default())
            .await
            .unwrap();
        assert_eq!(a, fence("daemon-a", 1));
        stale(
            inbox.append("in", item_of("x"), any()).await,
            json!({ "reason": "fence-required" }),
        );
        inbox.append("in", item_of("x"), fenced("daemon-a", 1)).await.unwrap();
        let other = inbox.append("in", item_of("y"), fenced("daemon-b", 1)).await;
        stale(other, json!({ "reason": "fence-stale" }));

        let fence_b = b
            .inbox()
            .acquire_fence("in", "daemon-b", InboxFenceOptions::default())
            .await
            .unwrap();
        assert_eq!(fence_b.token, 2);
        let old = json!({ "reason": "fence-stale", "token": 1, "current": 2 });
        for key in ["y", "x"] {
            stale(
                inbox.append("in", item_of(key), fenced("daemon-a", 1)).await,
                old.clone(),
            );
        }
        let advance = inbox.advance("in", "router", 0, fenced("daemon-a", 1)).await;
        assert_refused(advance, ErrorCode::RevisionStale, old.clone());
        // settle_tail is authorized like a write, whether or not there is anything to settle.
        let settle = inbox.settle_tail("in", settling(Some(a), None)).await;
        assert_refused(settle, ErrorCode::RevisionStale, old);
        // Neither the current fence nor a takeover guard on a fenced inbox: refused (#1874 review).
        let settle = inbox.settle_tail("in", InboxSettleOptions::default()).await;
        let required = json!({ "reason": "fence-required", "current": 2 });
        assert_refused(settle, ErrorCode::RevisionStale, required);
        // A takeover guard stands in for the fence only by passing.
        assert_lease_lost(inbox.settle_tail("in", settling(None, guard(lease_lost))).await);
        let passes = guard(async || Ok(()));
        assert_eq!(inbox.settle_tail("in", settling(None, passes)).await.unwrap(), None);
        let current = settling(Some(fence_b.clone()), None);
        assert_eq!(inbox.settle_tail("in", current).await.unwrap(), None);
        b.inbox()
            .advance("in", "router", 0, fenced("daemon-b", 2))
            .await
            .unwrap();
        let state = inbox.state("in").await.unwrap();
        assert_eq!((state.fence, &state.cursors["router"]), (Some(fence_b), &0));
        // Racing acquisitions each get their own token.
        let (c, d) = (b.inbox(), b.inbox());
        let racing = [("c", &c), ("d", &d)]
            .map(|(holder, inbox)| inbox.acquire_fence("in", holder, InboxFenceOptions::default()));
        let mut tokens: Vec<_> = join_all(racing)
            .await
            .into_iter()
            .map(|fence| fence.unwrap().token)
            .collect();
        tokens.sort_unstable();
        assert_eq!(tokens, [3, 4]);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn awaits_the_guard_under_the_lock_on_every_write_a_replay_included_and_writes_nothing_it_refuses() {
    each(async |b| {
        let inbox = b.inbox();
        let fencing = InboxFenceOptions {
            guard: guard(lease_lost),
            ..Default::default()
        };
        assert_lease_lost(inbox.append("in", item_of("k"), guarded(lease_lost)).await);
        assert_lease_lost(inbox.acquire_fence("in", "a", fencing).await);
        assert_lease_lost(inbox.advance("in", "r", 0, guarded(lease_lost)).await);
        assert_lease_lost(inbox.settle_tail("in", settling(None, guard(lease_lost))).await);
        assert_eq!(inbox.read("in").await.unwrap(), []);
        assert!(inbox.list().await.unwrap().is_empty());
        inbox.append("in", item_of("k"), any()).await.unwrap();
        let calls = Rc::new(Cell::new(0));
        let counted = calls.clone();
        let counting = guarded(async move || {
            counted.set(counted.get() + 1);
            Ok(())
        });
        let replay = inbox.append("in", item_of("k"), counting).await.unwrap();
        assert_eq!((replay.fresh, calls.get()), (false, 1));
        // A writer that lost its lease is not told its item is stored, either.
        assert_lease_lost(inbox.append("in", item_of("k"), guarded(lease_lost)).await);
        assert_eq!(inbox.read("in").await.unwrap().len(), 1);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn keeps_one_gap_free_sequence_while_async_guards_hold_writes_open() {
    each(async |b| {
        let writes = (0..6).map(|i| {
            let inbox = b.inbox();
            async move {
                let slow = guarded(async || {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                    Ok(())
                });
                inbox.append("in", item_of(&format!("k{}", i % 3)), slow).await
            }
        });
        join_all(writes)
            .await
            .into_iter()
            .for_each(|result| assert!(result.is_ok()));
        let records = b.inbox().read("in").await.unwrap();
        assert_eq!(records.iter().map(InboxRecord::seq).collect::<Vec<_>>(), [0, 1, 2]);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn makes_the_stream_part_of_an_items_identity() {
    each(async |b| {
        let inbox = b.inbox();
        let to = |stream: Option<&str>| InboxAppend {
            stream: stream.map(str::to_owned),
            ..item_of("k")
        };
        inbox.append("in", to(Some("alice")), any()).await.unwrap();
        for stream in [Some("bob"), None] {
            let other = inbox.append("in", to(stream), any()).await;
            assert_refused(
                other,
                ErrorCode::RetryConflict,
                json!({ "reason": "key-conflict", "seq": 0 }),
            );
        }
        assert!(!inbox.append("in", to(Some("alice")), any()).await.unwrap().fresh);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn stores_a_body_as_given_and_parses_it_once_per_read_so_a_write_returns_what_a_read_does() {
    fn shout(raw: Json) -> Result<String> {
        Ok(format!("{}!", parse::<String>(raw)?))
    }
    let dir = TempDir::new();
    let file = || JsonlDurableInbox::new(dir.join("shout"), shout, JsonlDurableInboxOptions::default());
    let backends: [Rc<dyn DurableInbox<String>>; 2] =
        [Rc::new(InMemoryDurableInbox::new(shout, None)), Rc::new(file())];
    for inbox in backends {
        let a = || InboxAppend::new("k", "a".to_owned());
        let InboxAppended { item, .. } = inbox.append("in", a(), any()).await.unwrap();
        assert_eq!(item.body, "a!");
        assert_eq!(inbox.get("in", "k").await.unwrap().unwrap().body, "a!");
        let again = inbox.append("in", a(), any()).await.unwrap();
        assert_eq!((again.fresh, &again.item), (false, &item));
        assert_eq!(item.digest, inbox_digest("a"));
    }
    assert_eq!(file().get("in", "k").await.unwrap().unwrap().body, "a!");
}

#[tokio::test(flavor = "local")]
async fn writes_only_at_the_callers_expected_seq_so_a_check_and_its_write_cannot_be_split() {
    each(async |b| {
        let inbox = b.inbox();
        inbox.append("in", item_of("a"), at(0)).await.unwrap();
        let moved = inbox.append("in", item_of("b"), at(0)).await;
        assert_refused(
            moved,
            ErrorCode::RevisionStale,
            json!({ "reason": "moved", "nextSeq": 1 }),
        );
        // A replay writes nothing, so it does not need the boundary.
        assert!(!inbox.append("in", item_of("a"), at(7)).await.unwrap().fresh);
        assert_eq!(inbox.read("in").await.unwrap().len(), 1);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn refuses_ids_names_bodies_and_sizes_it_does_not_accept_writing_nothing() {
    each(async |b| {
        let inbox = b.inbox();
        for id in ["../in", "a/b", "", "In", "con", "-in"] {
            let refused = inbox.append(id, item_of("k"), any()).await;
            assert_refused(refused, ErrorCode::InboxInvalid, json!({ "reason": "inbox-id" }));
        }
        let slashed = InboxAppend {
            stream: Some("a/b".to_owned()),
            ..item_of("k")
        };
        let long = append("k", body(&"x".repeat(INBOX_MAX_RECORD_BYTES)));
        let undigested = InboxAppend {
            digest: Some(String::new()),
            ..item_of("k")
        };
        for (input, reason) in [
            (append("", body("k")), "key"),
            (append("k", body("refused")), "body"),
            (slashed, "stream"),
            (undigested, "digest"),
            (long, "too-large"),
        ] {
            let refused = inbox.append("in", input, any()).await;
            assert_refused(refused, ErrorCode::InboxInvalid, json!({ "reason": reason }));
        }
        for (consumer, after, reason) in [("../r", 0, "consumer"), ("r", -1, "cursor")] {
            let refused = inbox.advance("in", consumer, after, any()).await;
            assert_refused(refused, ErrorCode::InboxInvalid, json!({ "reason": reason }));
        }
        let refused = inbox.acquire_fence("in", "", InboxFenceOptions::default()).await;
        assert_refused(refused, ErrorCode::InboxInvalid, json!({ "reason": "holder" }));
        assert!(inbox.list().await.unwrap().is_empty());
    })
    .await;
}

// ------------------------------------------------------------- the files

fn line(record: &InboxRecord<Body>) -> String {
    open(record) + "\n"
}

/// A record without its newline.
fn open(record: &InboxRecord<Body>) -> String {
    text(&record.to_json())
}

fn text(json: &Json) -> String {
    orrery_js::json::stringify(json)
}

fn item(seq: i64, key: &str) -> InboxItem<Body> {
    InboxItem {
        seq,
        at: "2026-12-10T00:00:00.000Z".to_owned(),
        key: key.to_owned(),
        digest: inbox_digest(&body(key)),
        stream: None,
        stream_seq: seq,
        body: body(key),
    }
}

fn stored(seq: i64, key: &str) -> InboxRecord<Body> {
    InboxRecord::Item(item(seq, key))
}

/// Another writer's item at `seq`, first in its stream after `stream_seq` others.
fn other(seq: i64, key: &str, stream_seq: i64) -> InboxRecord<Body> {
    InboxRecord::Item(InboxItem {
        stream_seq,
        digest: "other".to_owned(),
        body: body("other"),
        ..item(seq, key)
    })
}

fn fence_record(seq: i64, holder: &str, token: i64) -> InboxRecord<Body> {
    InboxRecord::Fence(InboxFenceRecord {
        seq,
        at: "t".to_owned(),
        holder: holder.to_owned(),
        token,
    })
}

fn cursor_record(seq: i64, after: i64) -> InboxRecord<Body> {
    InboxRecord::Cursor(InboxCursorRecord {
        seq,
        at: "t".to_owned(),
        consumer: "r".to_owned(),
        after,
    })
}

fn others_append(key: &str) -> InboxAppend<Body> {
    InboxAppend {
        digest: Some("other".to_owned()),
        ..append(key, body("other"))
    }
}

#[track_caller]
fn assert_unsettled<T: std::fmt::Debug>(result: Result<T>, seq: i64) {
    let details = json!({ "reason": "tail-unsettled", "seq": seq });
    assert_refused(result, ErrorCode::RevisionStale, details);
}

/// Everything a reader sees, and the file's bytes.
async fn visible(b: &Root) -> (Vec<InboxRecord<Body>>, InboxState, String) {
    let inbox = b.inbox();
    (
        inbox.read("in").await.unwrap(),
        inbox.state("in").await.unwrap(),
        read(&b.path("in")),
    )
}

#[tokio::test(flavor = "local")]
async fn stores_records_in_the_typescript_field_order() {
    let b = Root::file();
    let inbox = b.inbox();
    let input = InboxAppend {
        stream: Some("s".to_owned()),
        ..item_of("k")
    };
    let digest = inbox.append("in", input, any()).await.unwrap().item.digest;
    inbox.advance("in", "r", 0, any()).await.unwrap();
    inbox
        .acquire_fence("in", "h", InboxFenceOptions::default())
        .await
        .unwrap();
    let at = "2026-01-01T00:00:00.000Z";
    let expected = [
        format!(
            r#"{{"type":"inbox.item","v":1,"seq":0,"at":"{at}","key":"k","digest":"{digest}","stream":"s","streamSeq":0,"body":{{"text":"k","n":0}}}}"#
        ),
        format!(r#"{{"type":"inbox.cursor","v":1,"seq":1,"at":"{at}","consumer":"r","after":0}}"#),
        format!(r#"{{"type":"inbox.fence","v":1,"seq":2,"at":"{at}","holder":"h","token":1}}"#),
    ];
    assert_eq!(read(&b.path("in")).lines().collect::<Vec<_>>(), expected);
}

#[tokio::test(flavor = "local")]
async fn reads_without_writing_no_directory_lock_or_repair_comes_from_a_read() {
    let b = Root::file();
    let inbox = b.inbox();
    assert_eq!(inbox.read("in").await.unwrap(), []);
    assert_eq!(inbox.state("in").await.unwrap(), InboxState::default());
    assert!(inbox.list().await.unwrap().is_empty());
    assert!(names_in(b.dir.as_ref().unwrap().path()).is_empty());
    inbox.append("in", item_of("a"), any()).await.unwrap();
    let torn = read(&b.path("in")) + "{\"type\":\"inbox.item\",\"se";
    b.seed("in", &torn);
    assert_eq!(keys(&inbox).await, ["a"]);
    assert_eq!(read(&b.path("in")), torn);
    // The next write drops the torn tail and continues the sequence.
    assert_eq!(inbox.append("in", item_of("b"), any()).await.unwrap().item.seq, 1);
    let log = read(&b.path("in"));
    assert!(log.ends_with("}\n") && log.lines().count() == 2);
}

// Another writer wrote a whole record and lost its newline (and acknowledgement) before it could
// finish. Committed means newline-terminated for readers and writers alike: no write publishes such
// a record; only `settle_tail`, authorized on its own, does.

#[tokio::test(flavor = "local")]
async fn publishes_another_writers_unterminated_record_only_through_settle_tail_never_from_a_refused_write() {
    let b = Root::file();
    let inbox = b.inbox();
    let content = line(&stored(0, "a")) + &open(&other(1, "k", 1));
    b.seed("in", &content);
    let before = visible(&b).await;
    let one = InboxState {
        next_seq: 1,
        ..Default::default()
    };
    assert_eq!(before, (vec![stored(0, "a")], one, content.clone()));
    // Every write that would append is refused, the conflicting one under the tail's own key
    // included, and readers see exactly what they saw before.
    for (input, options) in [
        (item_of("k"), any()),
        (others_append("k"), any()),
        (item_of("z"), at(1)),
    ] {
        assert_unsettled(b.inbox().append("in", input, options).await, 1);
        assert_eq!(visible(&b).await, before);
    }
    assert_unsettled(inbox.advance("in", "r", 0, any()).await, 1);
    assert_unsettled(inbox.acquire_fence("in", "h", InboxFenceOptions::default()).await, 1);
    assert_eq!(visible(&b).await, before);
    // A replay of a committed record appends nothing, so it is answered.
    assert!(!inbox.append("in", item_of("a"), any()).await.unwrap().fresh);
    assert_eq!(visible(&b).await, before);

    // Settling is the operation that publishes it, and says so.
    let settled = inbox.settle_tail("in", InboxSettleOptions::default()).await.unwrap();
    assert_eq!(settled, Some(other(1, "k", 1)));
    let after = visible(&b).await;
    assert_eq!(after.0, [stored(0, "a"), other(1, "k", 1)]);
    assert_eq!(after.2, content + "\n");
    // From then on it is committed like any record: other content conflicts, the same replays.
    let conflict = inbox.append("in", item_of("k"), any()).await;
    let details = json!({ "reason": "key-conflict", "seq": 1 });
    assert_refused(conflict, ErrorCode::RetryConflict, details);
    assert_eq!(visible(&b).await, after);
    let replay = inbox.append("in", others_append("k"), any()).await.unwrap();
    assert_eq!(
        (replay.fresh, replay.item.seq, replay.item.digest.as_str()),
        (false, 1, "other")
    );
    // Nothing left to settle: nothing changes.
    let nothing = inbox.settle_tail("in", InboxSettleOptions::default()).await.unwrap();
    assert_eq!(nothing, None);
    assert_eq!(visible(&b).await, after);
}

#[tokio::test(flavor = "local")]
async fn returns_an_item_a_lost_acknowledgement_left_on_disk_once_its_writer_settles_it() {
    let b = Root::file();
    let inbox = b.inbox();
    b.seed("in", &(line(&stored(0, "a")) + &open(&stored(1, "b"))));
    assert_unsettled(inbox.append("in", item_of("b"), any()).await, 1);
    let settled = inbox.settle_tail("in", InboxSettleOptions::default()).await.unwrap();
    assert_eq!(settled, Some(stored(1, "b")));
    let replay = inbox.append("in", item_of("b"), any()).await.unwrap();
    assert_eq!((replay.fresh, replay.item), (false, item(1, "b")));
    assert_eq!(inbox.append("in", item_of("c"), any()).await.unwrap().item.seq, 2);
}

#[tokio::test(flavor = "local")]
async fn never_wedges_a_positional_key_behind_another_writers_tail_settle_then_retry() {
    let b = Root::file();
    b.seed("in", &(line(&stored(0, "seq:0")) + &open(&other(1, "seq:1", 1))));
    // A mailbox journal's writer: the next position, at the seq its own read saw.
    let append_next = async || {
        let next = b.inbox().state("in").await?.next_seq;
        b.inbox()
            .append("in", append(&format!("seq:{next}"), body("mine")), at(next))
            .await
    };
    assert_unsettled(append_next().await, 1);
    let settled = b
        .inbox()
        .settle_tail("in", InboxSettleOptions::default())
        .await
        .unwrap();
    assert_eq!(settled, Some(other(1, "seq:1", 1)));
    let next = append_next().await.unwrap();
    assert_eq!((next.fresh, next.item.seq, next.item.key.as_str()), (true, 2, "seq:2"));
    assert_eq!(keys(&b.inbox()).await, ["seq:0", "seq:1", "seq:2"]);
}

/// A fenced inbox whose current holder (b, token 2) crashed after writing a whole item and before
/// its newline: only its fence, or a takeover that passes its guard, may publish it.
fn crashed(b: &Root) -> String {
    let content = line(&fence_record(0, "a", 1)) + &line(&fence_record(1, "b", 2)) + &open(&other(2, "k", 0));
    b.seed("in", &content);
    content
}

#[tokio::test(flavor = "local")]
async fn authorizes_settle_tail_like_a_write_a_refused_settle_changes_no_byte_and_nothing_a_reader_sees() {
    let b = Root::file();
    crashed(&b);
    let before = visible(&b).await;
    let stale = |options, reason: &'static str| {
        let inbox = b.inbox();
        async move {
            let refused = inbox.settle_tail("in", options).await;
            assert_refused(
                refused,
                ErrorCode::RevisionStale,
                json!({ "reason": reason, "current": 2 }),
            );
        }
    };
    stale(settling(None, None), "fence-required").await;
    stale(settling(Some(fence("a", 1)), None), "fence-stale").await;
    stale(settling(Some(fence("a", 2)), None), "fence-stale").await;
    for fence in [Some(fence("b", 2)), None] {
        assert_lease_lost(b.inbox().settle_tail("in", settling(fence, guard(lease_lost))).await);
    }
    assert_eq!(visible(&b).await, before);
    // The current holder settles it, its guard awaited under the lock.
    let calls = Rc::new(Cell::new(0));
    let counted = calls.clone();
    let counting = guard(async move || {
        counted.set(counted.get() + 1);
        Ok(())
    });
    let settled = b
        .inbox()
        .settle_tail("in", settling(Some(fence("b", 2)), counting))
        .await
        .unwrap();
    assert_eq!((settled, calls.get()), (Some(other(2, "k", 0)), 1));
}

#[tokio::test(flavor = "local")]
async fn refuses_a_default_options_settle_on_a_fenced_inbox_a_takeover_guard_then_settles_it() {
    let b = Root::file();
    let inbox = b.inbox();
    let content = crashed(&b);
    let before = visible(&b).await;
    let fences = vec![fence_record(0, "a", 1), fence_record(1, "b", 2)];
    let state = InboxState {
        next_seq: 2,
        fence: Some(fence("b", 2)),
        ..Default::default()
    };
    assert_eq!(before, (fences, state, content.clone()));
    assert_eq!(inbox.get("in", "k").await.unwrap(), None);
    assert!(pending(&inbox, "router").await.is_empty());
    let refused = inbox.settle_tail("in", InboxSettleOptions::default()).await;
    let required = json!({ "reason": "fence-required", "current": 2 });
    assert_refused(refused, ErrorCode::RevisionStale, required);
    // The refused settle published nothing a later write could build on either.
    assert_unsettled(inbox.append("in", item_of("z"), fenced("b", 2)).await, 2);
    assert_eq!(visible(&b).await, before);

    // The approved takeover: no fence, a guard that passes (awaited once, under the lock).
    let passes = || guard(async || Ok(()));
    let settled = inbox.settle_tail("in", settling(None, passes())).await.unwrap();
    assert_eq!(settled, Some(other(2, "k", 0)));
    assert_eq!(read(&b.path("in")), content + "\n");
    assert_eq!(keys(&inbox).await, ["k"]);
    let taking = InboxFenceOptions {
        guard: passes(),
        ..Default::default()
    };
    assert_eq!(inbox.acquire_fence("in", "c", taking).await.unwrap(), fence("c", 3));

    // Unfenced recovery is unchanged: a default settle publishes the tail.
    b.seed("in", &(line(&stored(0, "a")) + &open(&other(1, "k", 1))));
    let settled = inbox.settle_tail("in", InboxSettleOptions::default()).await.unwrap();
    assert_eq!(settled, Some(other(1, "k", 1)));
}

#[tokio::test(flavor = "local")]
async fn lets_a_caller_taking_a_fenced_inbox_over_settle_with_its_guard_alone_then_acquire() {
    let b = Root::file();
    let inbox = b.inbox();
    b.seed("in", &(line(&fence_record(0, "a", 1)) + &open(&other(1, "k", 0))));
    let passes = || guard(async || Ok(()));
    let taking = || InboxFenceOptions {
        guard: passes(),
        ..Default::default()
    };
    assert_unsettled(inbox.acquire_fence("in", "c", taking()).await, 1);
    let settled = inbox.settle_tail("in", settling(None, passes())).await.unwrap();
    assert_eq!(settled.unwrap().seq(), 1);
    assert_eq!(inbox.acquire_fence("in", "c", taking()).await.unwrap(), fence("c", 2));

    // A fence whose acquirer crashed before its newline: settled, it is the current fence.
    b.seed(
        "in",
        &(line(&fence_record(0, "a", 1)) + &open(&fence_record(1, "b", 2))),
    );
    // Its old holder is still current for the committed log, so it is told to settle, not stale.
    assert_unsettled(inbox.append("in", item_of("z"), fenced("a", 1)).await, 1);
    let settled = inbox
        .settle_tail("in", settling(Some(fence("a", 1)), None))
        .await
        .unwrap();
    assert_eq!(settled, Some(fence_record(1, "b", 2)));
    let refused = inbox.append("in", item_of("z"), fenced("a", 1)).await;
    let details = json!({ "reason": "fence-stale", "current": 2 });
    assert_refused(refused, ErrorCode::RevisionStale, details);
    assert_eq!(inbox.state("in").await.unwrap().fence, Some(fence("b", 2)));

    // A cursor move: settled, then other consumers and appends go on, and the move is kept.
    b.seed("in", &(line(&stored(0, "a")) + &open(&cursor_record(1, 0))));
    inbox.settle_tail("in", InboxSettleOptions::default()).await.unwrap();
    assert_eq!(inbox.append("in", item_of("z"), any()).await.unwrap().item.seq, 2);
    assert!(inbox.advance("in", "q", 2, any()).await.unwrap().fresh);
    let state = inbox.state("in").await.unwrap();
    assert_eq!(state.cursors, cursors(&[("r", 0), ("q", 2)]).cursors);
}

#[tokio::test(flavor = "local")]
async fn refuses_changing_nothing_to_settle_an_unterminated_record_that_could_not_follow_the_log() {
    let b = Root::file();
    let inbox = b.inbox();
    let mut bodied = stored(1, "k").to_json();
    bodied["body"] = json!({ "text": 5 });
    for tail in [
        stored(5, "k").to_json(),
        bodied,
        fence_record(1, "b", 3).to_json(),
        json!({ "hello": "world" }),
    ] {
        let content = line(&stored(0, "a")) + &text(&tail);
        b.seed("in", &content);
        let settle = inbox.settle_tail("in", InboxSettleOptions::default()).await;
        assert_refused(settle, ErrorCode::InboxInvalid, json!({ "reason": "unreadable" }));
        assert_unsettled(inbox.append("in", item_of("z"), any()).await, 1);
        assert_unsettled(inbox.acquire_fence("in", "c", InboxFenceOptions::default()).await, 1);
        assert_eq!(read(&b.path("in")), content);
        assert_eq!(keys(&inbox).await, ["a"]);
    }
}

#[tokio::test(flavor = "local")]
async fn leaves_a_torn_tail_to_the_next_append_settle_tail_does_not_touch_it() {
    let b = Root::file();
    let inbox = b.inbox();
    let content = line(&stored(0, "a")) + "{\"type\":\"inbox.item\",\"se";
    b.seed("in", &content);
    let settled = inbox.settle_tail("in", InboxSettleOptions::default()).await.unwrap();
    assert_eq!(settled, None);
    assert_eq!(read(&b.path("in")), content);
    assert_eq!(inbox.append("in", item_of("b"), any()).await.unwrap().item.seq, 1);
}

#[tokio::test(flavor = "local")]
async fn bounds_the_log_a_write_that_would_take_it_past_its_bound_is_refused() {
    let b = Root::file();
    let big = InboxItem {
        body: body(&"x".repeat(INBOX_MAX_LOG_BYTES)),
        ..item(0, "big")
    };
    let content = line(&InboxRecord::Item(big));
    b.seed("in", &content);
    let refused = b.inbox().append("in", item_of("z"), any()).await;
    assert_refused(refused, ErrorCode::InboxInvalid, json!({ "reason": "too-large-log" }));
    assert_eq!(std::fs::metadata(b.path("in")).unwrap().len(), content.len() as u64);
}

#[tokio::test(flavor = "local")]
async fn lists_only_inboxes_holding_a_committed_record() {
    let b = Root::file();
    b.seed("torn", "{\"type\":\"inbox.item\",\"se");
    b.seed("empty", "");
    b.seed("kept", &line(&stored(0, "a")));
    b.seed("Not-An-Id", &line(&stored(0, "a")));
    assert_eq!(b.inbox().list().await.unwrap(), ["kept"]);
}

#[tokio::test(flavor = "local")]
async fn fails_closed_on_a_stored_log_that_does_not_replay() {
    let b = Root::file();
    let first = line(&stored(0, "a"));
    let twice = InboxItem {
        stream_seq: 1,
        ..item(1, "a")
    };
    let mut bodied = stored(0, "a").to_json();
    bodied["body"] = json!({ "text": 5 });
    let mut unversioned = stored(0, "a").to_json();
    unversioned.as_object_mut().unwrap().shift_remove("v");
    let cases = BTreeMap::from([
        ("garbage", format!("{first}not json\n")),
        ("gap", first.clone() + &line(&stored(2, "b"))),
        ("duplicate-key", first.clone() + &line(&InboxRecord::Item(twice))),
        ("body", text(&bodied) + "\n"),
        (
            "cursor-back",
            first + &line(&cursor_record(1, 0)) + &line(&cursor_record(2, 0)),
        ),
        ("no-version", text(&unversioned) + "\n"),
        ("fence-skip", line(&fence_record(0, "a", 2))),
    ]);
    for (id, content) in cases {
        b.seed(id, &content);
        let unreadable = json!({ "reason": "unreadable", "inboxId": id });
        assert_refused(b.inbox().read(id).await, ErrorCode::InboxInvalid, unreadable.clone());
        let refused = b.inbox().append(id, item_of("z"), any()).await;
        assert_refused(refused, ErrorCode::InboxInvalid, unreadable);
        assert_eq!(read(&b.path(id)), content);
    }
}
