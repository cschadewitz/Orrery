//! Tool-call telemetry on a real Windows host (#1000): the checks it rests on (`O_NOFOLLOW`, POSIX
//! owners and modes) have no equivalent there, so the hook's spool must refuse, and nothing may be
//! written.
//!
//! Ported from packages/agents/test/tool-telemetry-windows-1000.test.ts, whose store half is
//! orrery-store's.
#![cfg(windows)]

mod common;

use common::{Dir, json, local};
use orrery_base::ErrorCode;
use orrery_contracts::agents::ProtectedPaths;
use orrery_guards::hook_telemetry::*;

#[tokio::test(flavor = "current_thread")]
async fn makes_sweeps_and_writes_no_spool() {
    let root = Dir::new();
    let dir = root.mkdir("private-execution/tool-hooks");
    let protected_paths = ProtectedPaths {
        no_access: vec![root.at("private-execution")],
        ..ProtectedPaths::default()
    };
    let swept = local(sweep_hook_telemetry_spools(&dir, &protected_paths, None)).await;
    let opened = local(open_hook_telemetry_spool(OpenHookTelemetrySpoolOptions {
        dir: dir.clone(),
        protected_paths,
        on_report: None,
    }))
    .await;
    for refused in [opened.err().expect("refused"), swept.expect_err("refused")] {
        assert_eq!(*refused.code(), ErrorCode::NotSupported);
        assert!(refused.message().contains("not supported on Windows"), "{refused}");
    }
    let target = HookTelemetryTarget {
        file: format!("{dir}/tool-calls-1-00000000-0000-4000-8000-000000000000.spool"),
        dev: "0".into(),
        ino: "0".into(),
    };
    let line = json!({
        "v": 1, "at": "2026-11-23T10:00:00.000Z", "tool": "Bash", "decision": "allow", "latencyMs": 1,
    });
    assert!(!record_hook_telemetry(&target, &line));
    assert_eq!(std::fs::read_dir(&dir).expect("a directory").count(), 0);
}
