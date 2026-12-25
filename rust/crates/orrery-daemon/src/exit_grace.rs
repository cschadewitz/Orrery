//! What a daemon that was told to stop still has under way: a step that is about to end, the last lines
//! of the audit log. From `exitWhenDone` in packages/cli/src/main.ts (#2107): the process ends once
//! nothing is left to do, and is ended after 2 s if something is.

use std::cell::OnceCell;
use std::time::Duration;

use orrery_auth::bootstrap::AuthDirectory;
use orrery_control::execution_runtime::DaemonExecutionRuntime;
use tokio::time::{sleep, timeout};

use crate::bootstrap::App;

const EXIT_GRACE: Duration = Duration::from_secs(2);
const LOOK_AGAIN: Duration = Duration::from_millis(10);

/// Lets the runs that are driven here go on until none is, and what was admitted be settled. A run that
/// takes longer is taken up by the next daemon, as after a crash.
pub async fn runs_settled(app: &App, live: Option<&DaemonExecutionRuntime>) {
    let driven = || {
        app.orchestrator.attached_execution_count() > 0
            || app.orchestrator.lease_activity_count() > 0
            || live.is_some_and(|live| live.activity().is_active())
    };
    let settled = async {
        while driven() {
            sleep(LOOK_AGAIN).await;
        }
    };
    _ = timeout(EXIT_GRACE, settled).await;
}

/// Writes what was recorded and is not on disk yet: who did what, and whose run is whose.
pub async fn records_written(auth_dir: &OnceCell<AuthDirectory>) {
    let Some(auth_dir) = auth_dir.get() else { return };
    let written = async {
        auth_dir.audit.flush().await;
        auth_dir.ownership.settle().await;
    };
    _ = timeout(EXIT_GRACE, written).await;
}

#[cfg(test)]
mod tests {
    use orrery_auth::audit::{AuditEvent, AuditOutcome, AuditRecord, AuditSink as _, AuditTransport};
    use orrery_auth::bootstrap::{AUDIT_FILE, OWNERSHIP_FILE, open_auth_directory};
    use orrery_testkit::TempWorkspace;
    use tokio::task::LocalSet;

    use super::*;

    const LINES: usize = 50;

    #[tokio::test]
    async fn what_was_recorded_last_is_on_disk() {
        let workspace = TempWorkspace::with_config("");
        let dir = workspace.path().join("auth");
        let work = async {
            let auth_dir = OnceCell::new();
            records_written(&auth_dir).await;
            let opened = auth_dir.get_or_init(|| open_auth_directory(&dir).unwrap());
            for at in 0..LINES {
                let revoked = AuditRecord::new(
                    at.to_string(),
                    AuditEvent::SessionClosed,
                    AuditTransport::Engine,
                    AuditOutcome::Succeeded,
                );
                opened.audit.record(revoked);
            }
            opened.ownership.record("run", "alice").unwrap();
            records_written(&auth_dir).await;
        };
        LocalSet::new().run_until(work).await;
        let audit = std::fs::read_to_string(dir.join(AUDIT_FILE)).unwrap();
        assert_eq!(audit.lines().count(), LINES);
        assert!(
            std::fs::read_to_string(dir.join(OWNERSHIP_FILE))
                .unwrap()
                .contains("alice")
        );
    }
}
