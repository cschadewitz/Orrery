//! What the desktop app's daemon does to its own workspace's store at start: the switch of its backend
//! (#339) and the carryover after an update (#897). From
//! packages/app/test/store-carryover/{sqlite-switch,update-handoff}.test.ts, with a fence the test holds.
#![cfg(unix)]

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::rc::Rc;

use orrery_base::{Result, json};
use orrery_daemon::desktop_carryover::enter_daemon_store_format;
use orrery_daemon::desktop_sqlite_switch::{StoreSwitchRequest, desktop_sqlite_switch, parse_store_switch_request};
use orrery_protocol::first_run_fence::FirstRunWriterHold;
use orrery_protocol::generated::first_run_fence::FenceDirectory;
use orrery_protocol::{
    StoreStatusLastSwitch, StoreStatusLastSwitchStatus as Status, StoreStatusLastSwitchTo as Target,
};
use orrery_store::{StoreBackend, recorded_store_backend};
use orrery_store_format::store_format::{
    StoreFormatMode, StoreFormatReason, StoreFormatStatus, store_format_error, store_format_reason,
};
use orrery_store_format::store_format_switch::{SwitchHooks, SwitchOptions};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

const STOPPED: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const ANOTHER: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

struct App {
    dir: TempDir,
    store: String,
    writer: FirstRunWriterHold,
    held: Rc<Cell<bool>>,
}

/// The app's workspace with one run in its store, on files, and this process its writer.
async fn app() -> App {
    let dir = TempDir::new().unwrap();
    let store = dir.path().join(".orrery").to_str().unwrap().to_owned();
    let opened = enter_daemon_store_format(&store, None, "0.8.0", StoreFormatMode::Write)
        .await
        .unwrap();
    assert_eq!(opened.status, StoreFormatStatus::Fresh);
    let runs = Path::new(&store).join("runs");
    fs::create_dir_all(&runs).unwrap();
    let started = json!({
        "id": "evt_1", "seq": 0, "runId": "run_a", "at": "2026-12-01T00:00:00.000Z", "type": "run.started",
        "payload": {},
    });
    fs::write(runs.join("run_a.jsonl"), format!("{started}\n")).unwrap();
    let held = Rc::new(Cell::new(true));
    let holds = held.clone();
    let directory = |path: &str| FenceDirectory {
        path: path.to_owned(),
        dev: "1".to_owned(),
        ino: "1".to_owned(),
        uid: "0".to_owned(),
    };
    App {
        writer: FirstRunWriterHold {
            workspace: directory("/w"),
            store: directory(&store),
            store_dir: store.clone(),
            reservation_id: "r".to_owned(),
            claim_hash: "b".repeat(64),
            previous: Some(STOPPED.to_owned()),
            held: Rc::new(move || holds.get()),
        },
        dir,
        store,
        held,
    }
}

fn request(to: Target, after: &str) -> StoreSwitchRequest {
    StoreSwitchRequest {
        to,
        after: after.to_owned(),
    }
}

impl App {
    async fn switch(&self, to: Target, after: &str, hooks: SwitchHooks) -> Result<StoreStatusLastSwitch> {
        let options = SwitchOptions {
            hooks,
            ..SwitchOptions::new("0.8.0")
        };
        desktop_sqlite_switch(&self.store, Some(&self.writer), &request(to, after), options).await
    }

    fn backend(&self) -> StoreBackend {
        recorded_store_backend(&self.store).unwrap_or(StoreBackend::File)
    }

    /// Every file of the workspace, without what a refused switch may leave: backups, the inert database
    /// and released locks.
    fn contents(&self) -> BTreeMap<String, Vec<u8>> {
        fn walk(dir: &Path, into: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_str().unwrap();
                if name == "format-backups" || name.starts_with("metadata.sqlite") || name.ends_with(".lock") {
                    continue;
                }
                if path.is_dir() {
                    walk(&path, into);
                } else {
                    into.insert(path.to_str().unwrap().to_owned(), fs::read(&path).unwrap());
                }
            }
        }
        let mut contents = BTreeMap::new();
        walk(self.dir.path(), &mut contents);
        contents
    }
}

#[test]
fn reads_only_the_two_requests_the_app_makes() {
    assert_eq!(
        parse_store_switch_request(&format!("sqlite:{STOPPED}")),
        Some(request(Target::Sqlite, STOPPED))
    );
    assert_eq!(
        parse_store_switch_request(&format!("files:{ANOTHER}")),
        Some(request(Target::Files, ANOTHER))
    );
    for other in [
        "",
        "sqlite",
        "sqlite:ab",
        &format!("sql:{STOPPED}"),
        &format!("sqlite:{}", "A".repeat(64)),
    ] {
        assert_eq!(parse_store_switch_request(other), None, "{other}");
    }
}

#[test]
fn switches_the_apps_own_store_there_and_back_while_its_daemon_holds_the_fence() {
    local(async {
        let app = app().await;
        for (to, backend) in [
            (Target::Sqlite, StoreBackend::Sqlite),
            (Target::Files, StoreBackend::File),
        ] {
            for status in [Status::Switched, Status::Current] {
                let outcome = app.switch(to, STOPPED, SwitchHooks::default()).await.unwrap();
                assert_eq!(
                    outcome,
                    StoreStatusLastSwitch {
                        to: Some(to),
                        ..StoreStatusLastSwitch::new(status)
                    }
                );
                assert_eq!(app.backend(), backend);
            }
        }
        let log = Path::new(&app.store).join("runs/run_a.jsonl");
        assert_eq!(fs::read_to_string(log).unwrap().lines().count(), 1);
    });
}

#[test]
fn a_launch_that_lost_the_fence_fails_and_leaves_the_store_as_it_was() {
    local(async {
        // Lost before anything starts, whatever claim the request names.
        let lost = app().await;
        let before = lost.contents();
        lost.held.set(false);
        for after in [STOPPED, ANOTHER] {
            let error = lost
                .switch(Target::Sqlite, after, SwitchHooks::default())
                .await
                .unwrap_err();
            assert_eq!(store_format_reason(&error), Some(StoreFormatReason::FenceLost));
            assert!(error.message().contains("was not started and the store stays on files"));
        }
        assert_eq!(lost.contents(), before);

        // Lost just before the marker, and lost while the switch was being refused.
        for refused in [false, true] {
            let app = app().await;
            let before = app.contents();
            let (held, store) = (app.held.clone(), app.store.clone());
            let hooks = SwitchHooks {
                before_marker: Some(Rc::new(move || {
                    held.set(false);
                    let busy = store_format_error(StoreFormatReason::Busy, "a write landed", &store);
                    Box::pin(async move { if refused { Err(busy) } else { Ok(()) } })
                })),
                ..SwitchHooks::default()
            };
            let error = app.switch(Target::Sqlite, STOPPED, hooks).await.unwrap_err();
            assert_eq!(store_format_reason(&error), Some(StoreFormatReason::FenceLost));
            assert_eq!(app.backend(), StoreBackend::File);
            assert_eq!(app.contents(), before);
        }
    });
}

#[test]
fn goes_on_where_the_store_is_after_a_refusal() {
    local(async {
        let app = app().await;
        let refused = |outcome: StoreStatusLastSwitch| {
            assert_eq!(outcome.status, Status::Refused);
            (outcome.reason.unwrap(), outcome.message.unwrap())
        };
        // A request that outlived the stop it was made for.
        let (reason, message) = refused(
            app.switch(Target::Sqlite, ANOTHER, SwitchHooks::default())
                .await
                .unwrap(),
        );
        assert_eq!(reason, "SWITCH_REFUSED");
        assert!(message.contains("was asked for another start of"), "{message}");
        let store = app.store.clone();
        let hooks = SwitchHooks {
            before_marker: Some(Rc::new(move || {
                let busy = store_format_error(StoreFormatReason::Busy, "a write landed", &store);
                Box::pin(async { Err(busy) })
            })),
            ..SwitchHooks::default()
        };
        assert_eq!(
            refused(app.switch(Target::Sqlite, STOPPED, hooks).await.unwrap()),
            ("BUSY".to_owned(), "a write landed".to_owned())
        );
        // Not the app's own workspace.
        for (to, says) in [
            (Target::Sqlite, "orrery store sqlite convert"),
            (Target::Files, "not switched back to files in place"),
        ] {
            let options = SwitchOptions::new("0.8.0");
            let outcome = desktop_sqlite_switch(&app.store, None, &request(to, STOPPED), options).await;
            let (reason, message) = refused(outcome.unwrap());
            assert_eq!(reason, "SWITCH_REFUSED");
            assert!(message.contains(says), "{message}");
        }
        assert_eq!(app.backend(), StoreBackend::File);
    });
}
