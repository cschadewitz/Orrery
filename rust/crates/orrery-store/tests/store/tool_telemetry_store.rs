//! Tool-call telemetry records (#1000): per run and session, beside the store's other data, with export,
//! deletion and expiry, and no change to the store's format.

use orrery_base::{ErrorCode, Json, Result, json};
use orrery_model::DiagnosticsRecord;
use orrery_store::{
    FileToolTelemetryStore, InMemoryToolTelemetryStore, TOOL_TELEMETRY_UNSUPPORTED, ToolTelemetryScope,
    ToolTelemetryStore,
};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, assert_code, names_in, time, typed};

fn record(run_id: &str, session_id: &str, seq: i64) -> DiagnosticsRecord {
    record_until(run_id, session_id, seq, "2030-01-01T00:00:00.000Z")
}

fn record_until(run_id: &str, session_id: &str, seq: i64, expires_at: &str) -> DiagnosticsRecord {
    typed(record_json(run_id, session_id, seq, expires_at))
}

fn record_json(run_id: &str, session_id: &str, seq: i64, expires_at: &str) -> Json {
    json!({
        "v": 1,
        "id": format!("{session_id}:{seq}"),
        "runId": run_id,
        "sessionId": session_id,
        "stepRunId": "step_1",
        "agentId": "claude",
        "seq": seq,
        "source": "hook-reported",
        "receivedAt": "2026-11-23T10:00:00.000Z",
        "expiresAt": expires_at,
        "reportedAt": "2026-11-23T10:00:00.000Z",
        "tool": { "text": "Bash", "length": 4 },
        "title": { "text": "npm test", "length": 8 },
        "decision": "allow",
        "latencyMs": 3,
    })
}

fn run(run_id: &str) -> ToolTelemetryScope {
    ToolTelemetryScope::run(run_id)
}

fn session(run_id: &str, session_id: &str) -> ToolTelemetryScope {
    ToolTelemetryScope::session(run_id, session_id)
}

/// The ids of what `list` answers for `scope`.
async fn ids(store: &dyn ToolTelemetryStore, scope: ToolTelemetryScope, now: Option<i64>) -> Vec<String> {
    let records = store.list(&scope, now).await.unwrap();
    records.iter().map(|record| record.id().to_owned()).collect()
}

fn none() -> Vec<String> {
    Vec::new()
}

/// Run `test` on every backend that this system has.
async fn each_backend(test: impl AsyncFn(&dyn ToolTelemetryStore)) {
    test(&InMemoryToolTelemetryStore::new()).await;
    // The file store is POSIX only; on Windows it refuses, below.
    if !cfg!(windows) {
        let dir = TempDir::new();
        test(&FileToolTelemetryStore::new(dir.path())).await;
    }
}

#[tokio::test(flavor = "local")]
async fn keeps_records_per_run_and_session_in_order_and_exports_them() {
    each_backend(async |store| {
        store
            .append(vec![record("run_a", "sess_1", 0), record("run_a", "sess_1", 1)])
            .await
            .unwrap();
        store.append(vec![record("run_a", "sess_2", 0)]).await.unwrap();
        store.append(vec![record("run_b", "sess_3", 0)]).await.unwrap();
        assert_eq!(
            ids(store, run("run_a"), None).await,
            ["sess_1:0", "sess_1:1", "sess_2:0"]
        );
        assert_eq!(ids(store, session("run_a", "sess_2"), None).await, ["sess_2:0"]);
        assert_eq!(ids(store, run("run_none"), None).await, none());
        assert_eq!(store.runs(None).await.unwrap(), ["run_a", "run_b"]);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn keeps_an_agents_own_reports_beside_its_tool_calls_in_order_1182() {
    each_backend(async |store| {
        let report: DiagnosticsRecord = typed(json!({
            "v": 1,
            "id": "sess_1:report:0",
            "runId": "run_a",
            "sessionId": "sess_1",
            "agentId": "codex",
            "seq": 0,
            "source": "agent-reported",
            "receivedAt": "2026-12-02T10:00:00.000Z",
            "expiresAt": "2030-01-01T00:00:00.000Z",
            "report": {
                "kind": "file-diff",
                "itemId": { "text": "p1", "length": 2 },
                "path": { "text": "/w/a", "length": 4 },
                "change": "add",
                "diff": { "text": "+a", "length": 2 },
            },
        }));
        store.append(vec![record("run_a", "sess_1", 0)]).await.unwrap();
        store.append(vec![report.clone()]).await.unwrap();
        assert_eq!(
            store.list(&run("run_a"), None).await.unwrap(),
            [record("run_a", "sess_1", 0), report]
        );
        assert_eq!(store.delete(&session("run_a", "sess_1")).await.unwrap(), 2);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn refuses_a_batch_that_mixes_runs_or_sessions() {
    each_backend(async |store| {
        let mixed = vec![record("run_a", "sess_1", 0), record("run_a", "sess_2", 0)];
        let error = store.append(mixed).await.unwrap_err();
        assert!(error.message().contains("one run and session"), "{error:?}");
        assert_eq!(ids(store, run("run_a"), None).await, none());
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn deletes_one_sessions_records_or_a_whole_runs() {
    each_backend(async |store| {
        store
            .append(vec![record("run_a", "sess_1", 0), record("run_a", "sess_1", 1)])
            .await
            .unwrap();
        store.append(vec![record("run_a", "sess_2", 0)]).await.unwrap();
        store.append(vec![record("run_b", "sess_3", 0)]).await.unwrap();
        assert_eq!(store.delete(&session("run_a", "sess_1")).await.unwrap(), 2);
        assert_eq!(ids(store, run("run_a"), None).await, ["sess_2:0"]);
        assert_eq!(store.delete(&run("run_a")).await.unwrap(), 1);
        assert_eq!(ids(store, run("run_a"), None).await, none());
        assert_eq!(store.runs(None).await.unwrap(), ["run_b"]);
        assert_eq!(store.delete(&run("run_a")).await.unwrap(), 0);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn refuses_records_that_arrive_for_a_run_or_session_after_it_was_deleted() {
    each_backend(async |store| {
        assert_eq!(store.append(vec![record("run_a", "sess_1", 0)]).await.unwrap(), 1);
        store.delete(&session("run_a", "sess_1")).await.unwrap();
        // A live session's late records do not bring deleted diagnostics back.
        assert_eq!(store.append(vec![record("run_a", "sess_1", 1)]).await.unwrap(), 0);
        assert_eq!(store.append(vec![record("run_a", "sess_2", 0)]).await.unwrap(), 1);
        store.delete(&run("run_a")).await.unwrap();
        assert_eq!(store.append(vec![record("run_a", "sess_3", 0)]).await.unwrap(), 0);
        assert_eq!(ids(store, run("run_a"), None).await, none());
        assert_eq!(store.runs(None).await.unwrap(), none());
    })
    .await;
}

/// Two records of `run_a`, one of them past its time on 23 November, and one of `run_b`, past its time.
async fn append_expiring(store: &dyn ToolTelemetryStore) {
    store
        .append(vec![
            record_until("run_a", "sess_1", 0, "2026-11-01T00:00:00.000Z"),
            record_until("run_a", "sess_1", 1, "2026-12-01T00:00:00.000Z"),
        ])
        .await
        .unwrap();
    store
        .append(vec![record_until("run_b", "sess_2", 0, "2026-11-01T00:00:00.000Z")])
        .await
        .unwrap();
}

#[tokio::test(flavor = "local")]
async fn never_lists_or_exports_an_expired_record_swept_or_not() {
    each_backend(async |store| {
        append_expiring(store).await;
        let now = Some(time("2026-11-23T00:00:00.000Z"));
        assert_eq!(ids(store, run("run_a"), now).await, ["sess_1:1"]);
        assert_eq!(ids(store, run("run_b"), now).await, none());
        assert_eq!(store.runs(now).await.unwrap(), ["run_a"]);
        assert_eq!(
            ids(store, run("run_a"), Some(time("2026-12-02T00:00:00.000Z"))).await,
            none()
        );
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn expires_records_past_their_retention_keeping_the_rest() {
    each_backend(async |store| {
        append_expiring(store).await;
        // Read at the same fixed clock as the prune: a read at today's date would hide the kept record
        // once its fixed expiry has passed.
        let now = time("2026-11-23T00:00:00.000Z");
        assert_eq!(store.prune(now).await.unwrap(), 2);
        assert_eq!(ids(store, run("run_a"), Some(now)).await, ["sess_1:1"]);
        assert_eq!(store.runs(Some(now)).await.unwrap(), ["run_a"]);
        assert_eq!(store.prune(now).await.unwrap(), 0);
        assert_eq!(store.prune(time("2026-12-02T00:00:00.000Z")).await.unwrap(), 1);
        assert_eq!(store.runs(Some(now)).await.unwrap(), none());
    })
    .await;
}

#[cfg(unix)]
mod files {
    use std::fs;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};

    use futures_util::join;
    use orrery_js::json as js;
    use orrery_store::{TOOL_TELEMETRY_DIR, file_stores, file_tool_telemetry_store, tool_telemetry_segment};
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::support::{append, mkfifo, read, write};

    fn chmod(path: &str, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn mode(path: &str) -> u32 {
        fs::metadata(path).unwrap().mode()
    }

    /// A private file, as an interrupted deletion leaves its marker.
    fn private(path: &str, text: &str) {
        write(path, text);
        chmod(path, 0o600);
    }

    fn now() -> i64 {
        orrery_base::system_clock().now()
    }

    #[track_caller]
    fn refused<T>(result: Result<T>, because: &str) {
        let error = result.err().expect("it succeeded");
        assert!(error.message().contains(because), "expected {because:?}, got {error:?}");
    }

    struct Files {
        dir: TempDir,
        store: FileToolTelemetryStore,
    }

    impl Files {
        fn new() -> Self {
            let dir = TempDir::new();
            let store = FileToolTelemetryStore::new(dir.path());
            Files { dir, store }
        }

        /// The path of `name` under the telemetry directory.
        fn at(&self, name: &str) -> String {
            self.dir.join(&format!("{TOOL_TELEMETRY_DIR}/{name}"))
        }

        async fn append(&self, record: DiagnosticsRecord) -> Result<usize> {
            self.store.append(vec![record]).await
        }

        async fn ids(&self, scope: ToolTelemetryScope) -> Vec<String> {
            ids(&self.store, scope, None).await
        }
    }

    #[tokio::test(flavor = "local")]
    async fn live_under_diagnostics_tool_calls_owner_only_and_leave_only_a_marker_once_deleted() {
        let files = Files::new();
        files.append(record("run_a", "sess_1", 0)).await.unwrap();
        let file = files.at("run_a/sess_1.jsonl");
        assert_eq!(js::parse(read(&file).trim()).unwrap()["id"], json!("sess_1:0"));
        assert_eq!(mode(&file) & 0o077, 0);
        assert_eq!(mode(&files.at("run_a")) & 0o077, 0);
        files.store.delete(&session("run_a", "sess_1")).await.unwrap();
        // Only the marker that refuses the session's late records is left.
        assert_eq!(names_in(&files.at("run_a")), ["sess_1.deleted"]);
    }

    #[tokio::test(flavor = "local")]
    async fn skip_a_torn_or_foreign_line_and_keep_reading() {
        let files = Files::new();
        files.append(record("run_a", "sess_1", 0)).await.unwrap();
        let file = files.at("run_a/sess_1.jsonl");
        let mut foreign = record_json("run_a", "sess_1", 1, "2030-01-01T00:00:00.000Z");
        foreign["source"] = json!("orrery-observed");
        append(
            &file,
            format!("{{\"v\":1,\"id\":\"half\nnot json\n{}\n", js::stringify(&foreign)),
        );
        files.append(record("run_a", "sess_1", 2)).await.unwrap();
        assert_eq!(files.ids(run("run_a")).await, ["sess_1:0", "sess_1:2"]);
        // Expiry rewrites the file with only what it can read and keep.
        assert_eq!(files.store.prune(time("2026-11-23T00:00:00.000Z")).await.unwrap(), 0);
        assert_eq!(read(&file).trim().split('\n').count(), 2);
    }

    #[tokio::test(flavor = "local")]
    async fn never_let_an_id_name_a_path_outside_their_directory() {
        let files = Files::new();
        let (run_id, session_id) = ("../../escape", "a/b\\..");
        files.append(record(run_id, session_id, 0)).await.unwrap();
        let segment = tool_telemetry_segment(run_id);
        let hash = segment.strip_prefix("x-").unwrap();
        assert!(
            hash.len() == 40 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "{segment}"
        );
        assert_eq!(names_in(files.dir.path()), ["diagnostics"]);
        assert_eq!(names_in(&files.at("")), [".deleted", ".locks", &segment]);
        let records = files.store.list(&session(run_id, session_id), None).await.unwrap();
        assert_eq!(
            records.iter().map(DiagnosticsRecord::run_id).collect::<Vec<_>>(),
            [run_id]
        );
        assert_eq!(files.store.runs(None).await.unwrap(), [run_id]);
    }

    #[tokio::test(flavor = "local")]
    async fn are_part_of_a_store_and_change_nothing_else_in_it() {
        let dir = TempDir::new();
        let stores = file_stores(dir.path(), None, None).unwrap();
        write(&dir.join("marker"), "");
        let store = stores.tool_telemetry.unwrap();
        store.append(vec![record("run_a", "sess_1", 0)]).await.unwrap();
        assert_eq!(names_in(dir.path()), ["diagnostics", "marker"]);
    }

    #[tokio::test(flavor = "local")]
    async fn keep_run_locks_outside_the_runs_directory_and_deleting_a_run_never_removes_one() {
        let files = Files::new();
        files.append(record("run_a", "sess_1", 0)).await.unwrap();
        assert_eq!(names_in(&files.at("")), [".deleted", ".locks", "run_a"]);
        // Appends, deletes and sweeps of one run take turns.
        let run_a = run("run_a");
        let (one, two, three, four) = join!(
            files.append(record("run_a", "sess_1", 1)),
            files.store.delete(&run_a),
            files.append(record("run_a", "sess_2", 0)),
            files.store.prune(now()),
        );
        one.and(two).and(three).and(four).unwrap();
        assert_eq!(names_in(&files.at(".locks")), none());
        assert_eq!(files.ids(run_a).await, none());
        assert_eq!(names_in(&files.at("")), [".deleted", ".locks"]);
    }

    #[tokio::test(flavor = "local")]
    async fn keep_deletion_markers_for_good_so_a_runs_later_sessions_stay_refused() {
        let files = Files::new();
        files.store.delete(&run("run_a")).await.unwrap();
        files.store.prune(now() + 10 * 365 * 24 * 3600 * 1000).await.unwrap();
        assert_eq!(files.append(record("run_a", "sess_9", 0)).await.unwrap(), 0);
    }

    #[tokio::test(flavor = "local")]
    async fn hide_a_scope_as_soon_as_its_marker_is_down_and_prune_finishes_an_interrupted_deletion() {
        let files = Files::new();
        files.append(record("run_a", "sess_1", 0)).await.unwrap();
        files.append(record("run_a", "sess_2", 0)).await.unwrap();
        files.append(record("run_b", "sess_3", 0)).await.unwrap();
        // Deletions that stopped right after their markers: the records are still on disk.
        private(&files.at("run_a/sess_1.deleted"), "{}\n");
        private(&files.at(".deleted/run_b"), "{}\n");
        assert_eq!(files.ids(run("run_a")).await, ["sess_2:0"]);
        assert_eq!(files.ids(session("run_a", "sess_1")).await, none());
        assert_eq!(files.ids(run("run_b")).await, none());
        assert_eq!(files.store.runs(None).await.unwrap(), ["run_a"]);
        assert_eq!(files.append(record("run_a", "sess_1", 1)).await.unwrap(), 0);
        assert_eq!(files.append(record("run_b", "sess_3", 1)).await.unwrap(), 0);
        files.store.prune(now()).await.unwrap();
        assert_eq!(names_in(&files.at("run_a")), ["sess_1.deleted", "sess_2.jsonl"]);
        assert_eq!(names_in(&files.at("")), [".deleted", ".locks", "run_a"]);
        assert_eq!(names_in(&files.at(".deleted")), ["run_b"]);
    }

    #[tokio::test(flavor = "local")]
    async fn list_runs_without_opening_what_a_marker_hides_so_a_leftover_cannot_block_the_listing() {
        let files = Files::new();
        files.append(record("run_a", "sess_1", 0)).await.unwrap();
        files.append(record("run_a", "sess_2", 0)).await.unwrap();
        files.append(record("run_b", "sess_3", 0)).await.unwrap();
        files.append(record("run_c", "sess_4", 0)).await.unwrap();
        // Interrupted deletions whose leftovers can no longer be read: one shared, one a FIFO.
        private(&files.at(".deleted/run_b"), "{}\n");
        chmod(&files.at("run_b/sess_3.jsonl"), 0o644);
        private(&files.at("run_a/sess_1.deleted"), "{}\n");
        fs::remove_file(files.at("run_a/sess_1.jsonl")).unwrap();
        mkfifo(&files.at("run_a/sess_1.jsonl"));
        assert_eq!(files.store.runs(None).await.unwrap(), ["run_a", "run_c"]);
        // A record filed where it does not belong does not name its run.
        let stray = record_json("run_z", "sess_9", 0, "2030-01-01T00:00:00.000Z");
        private(&files.at("run_c/sess_9.jsonl"), &format!("{}\n", js::stringify(&stray)));
        assert_eq!(files.store.runs(None).await.unwrap(), ["run_a", "run_c"]);
        // prune finishes both and the listing stays the same.
        files.store.prune(now()).await.unwrap();
        assert_eq!(files.store.runs(None).await.unwrap(), ["run_a", "run_c"]);
    }

    #[tokio::test(flavor = "local")]
    async fn refuse_to_read_or_write_through_a_link_a_shared_mode_a_foreign_file_or_a_second_name() {
        let files = Files::new();
        let append = || files.append(record("run_a", "sess_1", 1));
        let run_a = run("run_a");
        let list = || files.store.list(&run_a, None);
        files.append(record("run_a", "sess_1", 0)).await.unwrap();
        let file = files.at("run_a/sess_1.jsonl");

        chmod(&file, 0o644);
        refused(list().await, "open to group or others");
        refused(append().await, "open to group or others");
        chmod(&file, 0o600);

        fs::hard_link(&file, files.dir.join("alias")).unwrap();
        refused(list().await, "another name");
        fs::remove_file(files.dir.join("alias")).unwrap();

        // A session file replaced by a link to somewhere else is not followed, for reads or writes.
        let outside = files.dir.join("outside.jsonl");
        let line = record_json("run_a", "sess_1", 9, "2030-01-01T00:00:00.000Z");
        private(&outside, &format!("{}\n", js::stringify(&line)));
        fs::remove_file(&file).unwrap();
        symlink(&outside, &file).unwrap();
        list().await.unwrap_err();
        append().await.unwrap_err();
        assert_eq!(read(&outside).trim().split('\n').count(), 1);

        // A FIFO in the file's place neither holds a reader or writer nor is used.
        fs::remove_file(&file).unwrap();
        mkfifo(&file);
        refused(list().await, "not a regular file");
        append().await.unwrap_err();
        fs::remove_file(&file).unwrap();

        // The run's directory itself replaced by a link.
        let elsewhere = files.dir.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        chmod(&elsewhere, 0o700);
        fs::remove_dir_all(files.at("run_a")).unwrap();
        symlink(&elsewhere, files.at("run_a")).unwrap();
        refused(append().await, "not a directory");
        assert_eq!(names_in(&elsewhere), none());

        // The diagnostics directory opened up to others.
        chmod(&files.dir.join("diagnostics"), 0o755);
        refused(files.store.runs(None).await, "open to group or others");
    }

    #[test]
    fn a_supported_host_gets_a_file_store() {
        assert!(file_tool_telemetry_store(TempDir::new().path()).is_some());
    }
}

#[tokio::test(flavor = "local")]
async fn a_store_told_to_refuse_refuses_every_operation_and_writes_nothing() {
    #[track_caller]
    fn refused<T>(result: Result<T>) {
        let error = assert_code(result, ErrorCode::NotSupported);
        assert_eq!(error.message(), TOOL_TELEMETRY_UNSUPPORTED);
        assert!(error.message().contains("not supported on Windows"));
    }
    let dir = TempDir::new();
    let store = FileToolTelemetryStore::unsupported(dir.path());
    refused(store.append(vec![record("run_a", "sess_1", 0)]).await);
    refused(store.list(&run("run_a"), None).await);
    refused(store.runs(None).await);
    refused(store.delete(&run("run_a")).await);
    refused(store.prune(0).await);
    assert_eq!(names_in(dir.path()), none());
}
