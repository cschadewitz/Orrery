//! Tool-call telemetry on a real Windows host (#1000): the checks it rests on (`O_NOFOLLOW`, POSIX
//! owners and modes) have no equivalent there, so the store must refuse, and nothing may be written.
//!
//! Ported from packages/agents/test/tool-telemetry-windows-1000.test.ts, whose spool half is
//! orrery-guards' (`tests/hook_telemetry_windows.rs`). A store made to refuse as this one does is
//! tested on every system in `tool_telemetry_store.rs`.

use std::path::Path;

use orrery_base::{ErrorCode, Result, json};
use orrery_js::date;
use orrery_model::DiagnosticsRecord;
use orrery_store::{
    FileToolTelemetryStore, ToolTelemetryScope, ToolTelemetryStore as _, file_stores, file_tool_telemetry_store,
    tool_telemetry_supported,
};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, assert_code, typed};

/// Every file and directory under `dir`, relative to it.
fn tree(dir: &str) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            found.push(path.strip_prefix(root).unwrap().to_str().unwrap().to_owned());
            if path.is_dir() {
                walk(root, &path, found);
            }
        }
    }
    let mut found = Vec::new();
    walk(Path::new(dir), Path::new(dir), &mut found);
    found.sort();
    found
}

#[track_caller]
fn refused<T>(result: Result<T>) {
    let error = assert_code(result, ErrorCode::NotSupported);
    assert!(error.message().contains("not supported on Windows"), "{error}");
}

#[tokio::test(flavor = "local")]
async fn keeps_no_store_and_a_file_store_made_anyway_refuses_everything_and_writes_nothing() {
    let dir = TempDir::new();
    assert!(!tool_telemetry_supported());
    assert!(file_tool_telemetry_store(dir.path()).is_none());
    assert!(file_stores(dir.path(), None, None).unwrap().tool_telemetry.is_none());
    let store = FileToolTelemetryStore::new(dir.path());
    let record: DiagnosticsRecord = typed(json!({
        "v": 1,
        "id": "s:0",
        "runId": "run_a",
        "sessionId": "s",
        "agentId": "claude",
        "seq": 0,
        "source": "hook-reported",
        "receivedAt": "2026-11-23T10:00:00.000Z",
        "expiresAt": "2030-01-01T00:00:00.000Z",
        "reportedAt": "2026-11-23T10:00:00.000Z",
        "tool": { "text": "Bash", "length": 4 },
        "decision": "allow",
        "latencyMs": 1,
    }));
    let run = ToolTelemetryScope::run("run_a");
    let before = tree(dir.path());
    refused(store.append(vec![record]).await);
    refused(store.list(&run, None).await);
    refused(store.runs(None).await);
    refused(store.delete(&run).await);
    refused(store.prune(date::now()).await);
    assert_eq!(tree(dir.path()), before);
    assert!(!before.iter().any(|path| path.starts_with("diagnostics")));
}
