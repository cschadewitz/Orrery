//! From "no writer beside a switch" in packages/store/test/store-backend.test.ts. What needs a whole
//! switch is tested in orrery-store-format.

use std::fs;
use std::process::Command;

use orrery_base::{ErrorCode, OrreryError, json};
use orrery_store::{
    STORE_SWITCH_FILE, STORE_WRITERS_DIR, active_store_switch, begin_store_switch, clear_dead_store_switch,
    hold_store_writer, live_store_writers,
};
use orrery_sys::os::hostname;
use tempfile::TempDir;

fn directory() -> (TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap().to_owned();
    (dir, path)
}

/// A pid no process has any more: a child that has already exited.
fn dead_pid() -> u32 {
    let mut child = Command::new("true").spawn().unwrap();
    child.wait().unwrap();
    child.id()
}

fn entry(pid: u32, host: &str) -> String {
    json!({ "pid": pid, "host": host, "appVersion": "0.8.0", "purpose": "orrery", "since": "x" }).to_string()
}

fn registrations(store: &str) -> usize {
    fs::read_dir(format!("{store}/{STORE_WRITERS_DIR}")).unwrap().count()
}

fn assert_switching(error: &OrreryError) {
    assert!(error.is(ErrorCode::StoreFormat), "{error}");
    assert_eq!(error.detail("reason"), Some(&json!("SWITCHING")));
}

#[test]
fn a_writer_is_registered_until_it_lets_go() {
    let (_dir, store) = directory();
    let hold = hold_store_writer(&store, "0.8.0", "orrery serve").unwrap();
    let live = live_store_writers(&store).unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].pid, json!(std::process::id()));
    assert_eq!(live[0].purpose, "orrery serve");
    hold.release().unwrap();
    hold.release().unwrap();
    assert!(live_store_writers(&store).unwrap().is_empty());
}

#[test]
fn a_writer_it_cannot_check_counts_and_one_whose_process_is_gone_does_not() {
    let (_dir, store) = directory();
    let dir = format!("{store}/{STORE_WRITERS_DIR}");
    fs::create_dir(&dir).unwrap();
    fs::write(format!("{dir}/1.remote.json"), entry(1, "another-host")).unwrap();
    fs::write(format!("{dir}/dead.json"), entry(dead_pid(), &hostname())).unwrap();
    fs::write(format!("{dir}/torn.json"), "{").unwrap();
    fs::write(format!("{dir}/2.json.unpublished.tmp"), entry(1, "another-host")).unwrap();
    let live = live_store_writers(&store).unwrap();
    let found: Vec<_> = live
        .iter()
        .map(|writer| (writer.host.as_str(), writer.purpose.as_str()))
        .collect();
    assert_eq!(found, [("another-host", "orrery"), ("unknown", "torn.json")]);
    assert!(!fs::exists(format!("{dir}/dead.json")).unwrap());
}

#[test]
fn a_live_switch_is_honoured_and_a_dead_one_ignored() {
    let (_dir, store) = directory();
    let switch = begin_store_switch(&store, "0.8.0").unwrap();
    assert_switching(&hold_store_writer(&store, "0.8.0", "orrery").unwrap_err());
    assert_eq!(registrations(&store), 0);
    clear_dead_store_switch(&store).unwrap();
    assert!(active_store_switch(&store).is_some());
    switch.end().unwrap();

    let file = format!("{store}/{STORE_SWITCH_FILE}");
    fs::write(&file, "not JSON").unwrap();
    let error = hold_store_writer(&store, "0.8.0", "orrery").unwrap_err();
    assert_eq!(
        error.message(),
        format!("{store} is being switched to SQLite metadata by process -1 on unknown; start again once it is done.")
    );

    fs::write(&file, entry(dead_pid(), &hostname())).unwrap();
    hold_store_writer(&store, "0.8.0", "orrery").unwrap().release().unwrap();
    clear_dead_store_switch(&store).unwrap();
    assert!(!fs::exists(file).unwrap());
}

/// A program that ends takes its registrations with it.
#[test]
fn the_end_of_the_process_withdraws_its_registrations() {
    const STORE: &str = "ORRERY_TEST_STORE";
    if let Ok(store) = std::env::var(STORE) {
        let _first = hold_store_writer(&store, "0.8.0", "orrery").unwrap();
        let _second = hold_store_writer(&store, "0.8.0", "orrery").unwrap();
        assert_eq!(registrations(&store), 2);
        orrery_sys::process::exit(0);
    }
    let (_dir, store) = directory();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "store_writers::the_end_of_the_process_withdraws_its_registrations",
        ])
        .env(STORE, &store)
        .status();
    assert!(status.unwrap().success());
    assert_eq!(registrations(&store), 0);
}
