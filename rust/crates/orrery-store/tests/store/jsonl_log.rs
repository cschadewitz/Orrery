//! The on-disk sequencing both JSONL stores append through.

use futures_util::future::join_all;
use orrery_base::{ErrorCode, OrreryError, Result, json, system_clock};
use orrery_js::json as js;
use orrery_store::{JsonlLogDir, JsonlLogDirOptions, Sequenced};
use orrery_sys::os::hostname;
use pretty_assertions::assert_eq;
use serde::{Deserialize, Serialize};

use crate::support::{TempDir, assert_code, capture, names_in, parse, read, write};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Row {
    seq: i64,
    n: i64,
}

impl Sequenced for Row {
    fn seq(&self) -> i64 {
        self.seq
    }
}

fn row(n: i64) -> impl FnOnce(i64) -> Result<Row> {
    move |seq| Ok(Row { seq, n })
}

fn logs(dir: &TempDir) -> JsonlLogDir {
    JsonlLogDir::logged(dir.path(), None)
}

async fn rows(log: &JsonlLogDir, key: &str) -> Vec<(i64, i64)> {
    let rows = log.read::<Row>(key, parse).await.unwrap();
    rows.iter().map(|row| (row.seq, row.n)).collect()
}

#[tokio::test(flavor = "local")]
async fn assigns_seq_from_the_file_so_two_instances_over_one_directory_extend_one_log() {
    let d = TempDir::new();
    let (a, b) = (logs(&d), logs(&d));
    a.append("k", row(1)).await.unwrap();
    b.append("k", row(2)).await.unwrap();
    a.append("k", row(3)).await.unwrap();
    assert_eq!(rows(&a, "k").await, [(0, 1), (1, 2), (2, 3)]);
    assert_eq!(rows(&b, "k").await, rows(&a, "k").await);
}

#[tokio::test(flavor = "local")]
async fn keeps_seq_unique_and_gap_free_while_two_instances_append_concurrently() {
    let d = TempDir::new();
    let (a, b) = (logs(&d), logs(&d));
    let appends = (0..10).flat_map(|i| [a.append("k", row(i)), b.append("k", row(100 + i))]);
    for result in join_all(appends).await {
        result.unwrap();
    }
    let seqs: Vec<_> = rows(&a, "k").await.iter().map(|row| row.0).collect();
    assert_eq!(seqs, (0..20).collect::<Vec<_>>());
    // Nothing but the log is left behind: no lock, no scratch files.
    assert_eq!(names_in(d.path()), ["k.jsonl"]);
}

#[tokio::test(flavor = "local")]
async fn appends_from_one_instance_keep_their_order() {
    let d = TempDir::new();
    let log = logs(&d);
    join_all((0..10).map(|n| log.append("k", row(n)))).await;
    assert_eq!(rows(&log, "k").await, (0..10).map(|n| (n, n)).collect::<Vec<_>>());
}

#[tokio::test(flavor = "local")]
async fn continues_after_the_last_records_seq_rather_than_counting_lines() {
    let d = TempDir::new();
    // A log two pre-fix processes numbered 0, 1, 1: the next event must not be a third 1, nor 3.
    write(
        &d.join("k.jsonl"),
        "{\"seq\":0,\"n\":1}\n\n{\"seq\":1,\"n\":2}\n{\"seq\":1,\"n\":3}\n",
    );
    assert_eq!(logs(&d).append("k", row(4)).await.unwrap().seq, 2);
}

#[tokio::test(flavor = "local")]
async fn truncates_a_torn_tail_on_the_next_append_and_skips_it_on_reads_until_then() {
    let d = TempDir::new();
    let (logger, lines) = capture();
    let open = || JsonlLogDir::logged(d.path(), Some(logger.clone()));
    let logged = |text: &str| lines.borrow().iter().any(|line| line.contains(text));
    let log = open();
    log.append("k", row(1)).await.unwrap();
    log.append("k", row(2)).await.unwrap();
    // The process died between writing part of the line and finishing it.
    let file = d.join("k.jsonl");
    write(&file, read(&file) + "{\"seq\":2,\"n");

    assert_eq!(rows(&open(), "k").await, [(0, 1), (1, 2)]);
    assert!(logged("not JSON"));

    // A fresh instance has no cache and repairs before it writes; the cached one sees the size
    // change and does the same.
    assert_eq!(open().append("k", row(3)).await.unwrap().seq, 2);
    assert!(logged("torn tail"));
    assert_eq!(log.append("k", row(4)).await.unwrap().seq, 3);
    assert_eq!(
        read(&file),
        "{\"seq\":0,\"n\":1}\n{\"seq\":1,\"n\":2}\n{\"seq\":2,\"n\":3}\n{\"seq\":3,\"n\":4}\n"
    );
}

#[tokio::test(flavor = "local")]
async fn recovers_a_proven_dead_directory_owner_and_refuses_legacy_or_unreadable_locks() {
    let d = TempDir::new();
    let (logger, lines) = capture();
    let mut options = JsonlLogDirOptions {
        logger: Some(logger),
        ..Default::default()
    };
    options.lock.timeout_ms = Some(0);
    let log = JsonlLogDir::new(d.path(), options);
    let lock = d.join("k.jsonl.lock");
    std::fs::create_dir(&lock).unwrap();
    let owner = json!({ "pid": 2_147_483_647, "at": system_clock().now(), "host": hostname() });
    write(
        &format!("{lock}/owner.2147483647.dead-beef.json"),
        js::stringify(&owner),
    );
    assert_eq!(log.append("k", row(1)).await.unwrap().seq, 0);
    write(&lock, r#"{"pid":2147483647,"at":0}"#);
    assert_code(log.append("k", row(2)).await, ErrorCode::StoreLockTimeout);
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();
    assert_code(log.append("k", row(2)).await, ErrorCode::StoreLockTimeout);
    let broken = lines.borrow().iter().filter(|line| line.contains("stale lock")).count();
    assert_eq!(broken, 1);
}

#[tokio::test(flavor = "local")]
async fn skips_a_corrupt_line_in_the_middle_with_a_warning_but_a_schema_failure_still_fails() {
    let d = TempDir::new();
    let (logger, lines) = capture();
    write(
        &d.join("k.jsonl"),
        "{\"seq\":0,\"n\":1}\nnot json\n{\"seq\":1,\"n\":2}\n",
    );
    let log = JsonlLogDir::logged(d.path(), Some(logger));
    assert_eq!(rows(&log, "k").await, [(0, 1), (1, 2)]);
    assert_eq!(lines.borrow().len(), 1);
    assert_eq!(log.parse_line("k", "still not json", parse::<Row>).unwrap(), None);
    assert!(log.parse_line("k", "{\"seq\":\"x\"}", parse::<Row>).is_err());
    // Without a logger the corrupt line is still skipped, just silently.
    assert_eq!(rows(&logs(&d), "k").await, [(0, 1), (1, 2)]);
    write(&d.join("bad.jsonl"), "{\"seq\":0,\"n\":\"x\"}\n");
    assert!(log.read::<Row>("bad", parse).await.is_err());
}

#[tokio::test(flavor = "local")]
async fn never_creates_its_directory_on_a_read_a_scan_a_list_or_a_rewrite_that_adds_nothing() {
    let root = TempDir::new();
    let log = JsonlLogDir::logged(root.join("logs"), None);
    assert!(log.read::<Row>("k", parse).await.unwrap().is_empty());
    assert!(log.read_committed::<Row>("k", parse).await.unwrap().is_empty());
    assert!(log.lines("k").await.unwrap().is_empty());
    log.scan_lines("k", &mut |_| Ok(true)).await.unwrap();
    log.scan_lines_backward("k", &mut |_| Ok(true)).await.unwrap();
    assert!(log.keys().await.unwrap().is_empty());
    assert!(!log.rewrite::<Row>("k", parse, &mut |_| Ok(None)).await.unwrap());
    assert!(
        !log.rewrite::<Row>("k", parse, &mut |rows| Ok(Some(rows)))
            .await
            .unwrap()
    );
    assert!(names_in(root.path()).is_empty());
    log.append("k", row(1)).await.unwrap();
    assert_eq!(log.keys().await.unwrap(), ["k"]);
}

#[tokio::test(flavor = "local")]
async fn lists_logs_only_not_lock_or_scratch_files() {
    let d = TempDir::new();
    let log = logs(&d);
    log.append("b", row(1)).await.unwrap();
    log.append("a", row(1)).await.unwrap();
    write(&d.join("a.jsonl.lock"), "{}");
    write(&d.join("a.jsonl.lock.1.x.tmp"), "{}");
    assert_eq!(log.keys().await.unwrap(), ["a", "b"]);
    assert!(log.read::<Row>("missing", parse).await.unwrap().is_empty());
    assert!(log.lines("missing").await.unwrap().is_empty());
}

#[tokio::test(flavor = "local")]
async fn scans_forward_and_backward_over_chunk_edges_and_stops_when_told() {
    let d = TempDir::new();
    let log = logs(&d);
    // Lines longer and shorter than a chunk, a blank one, a CR and a torn tail.
    let long = "é".repeat(50_000);
    let mut lines: Vec<String> = (0..9000).map(|n| format!("{{\"seq\":{n}}}")).collect();
    lines.insert(4000, format!("\"{long}\""));
    lines.insert(8000, format!("\"{long}{long}\""));
    let text = lines.join("\n");
    write(
        &d.join("k.jsonl"),
        format!("\n{}\r\n\n{{\"torn", text.replacen('\n', "\r\n", 1)),
    );
    lines.push("{\"torn".to_owned());
    assert_eq!(log.lines("k").await.unwrap(), lines);

    let mut seen = Vec::new();
    log.scan_lines("k", &mut |line| {
        seen.push(line.to_owned());
        Ok(true)
    })
    .await
    .unwrap();
    assert!(seen == lines, "a forward scan saw other lines");
    seen.clear();
    log.scan_lines_backward("k", &mut |line| {
        seen.push(line.to_owned());
        Ok(true)
    })
    .await
    .unwrap();
    seen.reverse();
    assert!(seen == lines, "a backward scan saw other lines");

    let mut count = 0;
    log.scan_lines("k", &mut |_| {
        count += 1;
        Ok(count < 3)
    })
    .await
    .unwrap();
    assert_eq!(count, 3);
    log.scan_lines_backward("k", &mut |_| {
        count += 1;
        Ok(count < 5)
    })
    .await
    .unwrap();
    assert_eq!(count, 5);
    let failed = log.scan_lines("k", &mut |_| Err(OrreryError::plain("enough"))).await;
    assert_eq!(failed.unwrap_err().message(), "enough");
}

#[tokio::test(flavor = "local")]
async fn waits_for_a_live_lock_and_gives_up_with_store_lock_timeout() {
    let d = TempDir::new();
    let (logger, lines) = capture();
    let mut options = JsonlLogDirOptions {
        logger: Some(logger),
        ..Default::default()
    };
    options.lock.timeout_ms = Some(150);
    let log = JsonlLogDir::new(d.path(), options);
    let holder = format!("{{\"pid\":{},\"at\":{}}}", std::process::id(), orrery_js::date::now());
    write(&d.join("k.jsonl.lock"), holder);
    assert_code(log.append("k", row(1)).await, ErrorCode::StoreLockTimeout);
    // A failed append does not wedge the queue for the key.
    std::fs::remove_file(d.join("k.jsonl.lock")).unwrap();
    assert_eq!(log.append("k", row(1)).await.unwrap().seq, 0);
    assert!(lines.borrow().is_empty());
}

mod rewrite {
    //! #1394

    use pretty_assertions::assert_eq;

    use super::*;

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    struct Text {
        seq: i64,
        text: String,
    }

    impl Sequenced for Text {
        fn seq(&self) -> i64 {
            self.seq
        }
    }

    fn text(value: impl Into<String>) -> impl FnOnce(i64) -> Result<Text> {
        let text = value.into();
        move |seq| Ok(Text { seq, text })
    }

    async fn texts(log: &JsonlLogDir, key: &str) -> Vec<(i64, String)> {
        let records = log.read::<Text>(key, parse).await.unwrap();
        records.into_iter().map(|record| (record.seq, record.text)).collect()
    }

    fn owned(records: &[(i64, &str)]) -> Vec<(i64, String)> {
        records.iter().map(|(seq, text)| (*seq, (*text).to_owned())).collect()
    }

    fn blank(mut records: Vec<Text>) -> Result<Option<Vec<Text>>> {
        for record in &mut records {
            record.text = "-".to_owned();
        }
        Ok(Some(records))
    }

    #[tokio::test(flavor = "local")]
    async fn replaces_records_at_their_seq_and_a_writer_whose_tail_cache_describes_the_old_file_recovers() {
        let d = TempDir::new();
        let (a, b) = (logs(&d), logs(&d));
        for value in ["one", "the secret", "three"] {
            a.append("k", text(value)).await.unwrap();
        }
        let purge = &mut |mut records: Vec<Text>| {
            for record in &mut records {
                if record.text == "the secret" {
                    record.text = "-".to_owned();
                }
            }
            Ok(Some(records))
        };
        assert!(b.rewrite("k", parse, purge).await.unwrap());
        // `a` cached the old file's size and inode; its next append must re-read, not trust them.
        a.append("k", text("four")).await.unwrap();
        assert_eq!(
            texts(&b, "k").await,
            owned(&[(0, "one"), (1, "-"), (2, "three"), (3, "four")])
        );
        assert!(!read(&d.join("k.jsonl")).contains("secret"));
        assert_eq!(names_in(d.path()), ["k.jsonl"]);
    }

    #[tokio::test(flavor = "local")]
    async fn leaves_the_log_byte_for_byte_as_it_was_when_the_transform_declines_or_breaks_the_sequence() {
        let d = TempDir::new();
        let log = logs(&d);
        for value in ["one", "two"] {
            log.append("k", text(value)).await.unwrap();
        }
        let before = read(&d.join("k.jsonl"));
        assert!(!log.rewrite::<Text>("k", parse, &mut |_| Ok(None)).await.unwrap());
        let transforms: [fn(Vec<Text>) -> Result<Option<Vec<Text>>>; 3] = [
            |records| Ok(Some(records[1..].to_vec())),
            |mut records| {
                for record in &mut records {
                    record.seq += 1;
                }
                Ok(Some(records))
            },
            |_| Err(OrreryError::plain("transform failed")),
        ];
        for mut transform in transforms {
            assert!(log.rewrite("k", parse, &mut transform).await.is_err());
        }
        assert_eq!(read(&d.join("k.jsonl")), before);
        log.append("k", text("three")).await.unwrap();
        assert_eq!(texts(&log, "k").await, owned(&[(0, "one"), (1, "two"), (2, "three")]));
    }

    #[tokio::test(flavor = "local")]
    async fn refuses_to_change_or_drop_a_complete_line_it_cannot_decode_or_parse_and_leaves_out_a_torn_tail() {
        let d = TempDir::new();
        let log = logs(&d);
        let same = |records: Vec<Text>| Ok(Some(records));
        let bad = "{\"seq\":0,\"text\":\"a\"}\nnot json\n{\"seq\":2,\"text\":\"c\"}\n";
        write(&d.join("bad.jsonl"), bad);
        assert_code(log.rewrite("bad", parse, &mut { same }).await, ErrorCode::StoreWrite);
        assert_eq!(read(&d.join("bad.jsonl")), bad);
        // Invalid UTF-8 inside a string of a complete, otherwise valid line: decoding would replace
        // it and JSON would still parse, so the rewrite would change a record it never touched.
        let malformed = [
            b"{\"seq\":0,\"text\":\"a\"}\n{\"seq\":1,\"text\":\"b".as_slice(),
            &[0xff, 0xfe],
            b"\"}\n",
        ]
        .concat();
        write(&d.join("bytes.jsonl"), &malformed);
        assert_code(log.rewrite("bytes", parse, &mut { blank }).await, ErrorCode::StoreWrite);
        assert_eq!(std::fs::read(d.join("bytes.jsonl")).unwrap(), malformed);
        write(&d.join("torn.jsonl"), "{\"seq\":0,\"text\":\"a\"}\n{\"seq\":1,\"te");
        assert!(log.rewrite("torn", parse, &mut { same }).await.unwrap());
        assert_eq!(read(&d.join("torn.jsonl")), "{\"seq\":0,\"text\":\"a\"}\n");
    }

    #[tokio::test(flavor = "local")]
    async fn is_never_read_from_a_scratch_file_an_interrupted_rewrite_left_and_replaces_it_next_time() {
        let d = TempDir::new();
        let log = logs(&d);
        log.append("k", text("one")).await.unwrap();
        // What a crash between writing the scratch file and the rename leaves: the old log, whole.
        write(&d.join("k.jsonl.rewrite"), "{\"seq\":0,\"te");
        assert_eq!(texts(&log, "k").await, owned(&[(0, "one")]));
        assert_eq!(log.keys().await.unwrap(), ["k"]);
        assert!(log.rewrite("k", parse, &mut { blank }).await.unwrap());
        assert_eq!(texts(&log, "k").await, owned(&[(0, "-")]));
        assert_eq!(names_in(d.path()), ["k.jsonl"]);
    }

    #[tokio::test(flavor = "local")]
    async fn is_atomic_against_appends_from_another_handle() {
        let d = TempDir::new();
        let (a, b) = (logs(&d), logs(&d));
        a.append("k", text("x")).await.unwrap();
        let rewrite = async || assert!(b.rewrite("k", parse, &mut { blank }).await.unwrap());
        futures_util::join!(
            join_all((0..6).map(|i| a.append("k", text(format!("a{i}"))))),
            join_all((0..3).map(|_| rewrite())),
            join_all((0..6).map(|i| b.append("k", text(format!("b{i}"))))),
        );
        let seqs: Vec<_> = texts(&a, "k").await.iter().map(|record| record.0).collect();
        assert_eq!(seqs, (0..13).collect::<Vec<_>>());
    }
}
