//! packages/core/test/legacy-names.test.ts: the names from before the rename to Orrery are no longer
//! read, and never dropped in silence.

use orrery_core::util::legacy_names::{path_in_place, warn_ignored_legacy_env};
use orrery_model::AGENT_TYPE_SCHEMA;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn are_named_once_unless_the_new_name_is_set_too() {
    let mut warnings = Vec::new();
    // rename-keep-start: the names from before the rename
    let env = ["ORCA_A", "ORCA_B", "ORCA_C", "ORRERY_C", "OTHER"];
    assert_eq!(
        warn_ignored_legacy_env(env, |m| warnings.push(m.to_owned())),
        ["ORCA_A", "ORCA_B"]
    );
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].starts_with("warning: ORCA_A, ORCA_B ignored"));
    // rename-keep-end
    assert!(warn_ignored_legacy_env(["ORRERY_A"], |m| warnings.push(m.to_owned())).is_empty());
    assert_eq!(warnings.len(), 1);
}

#[test]
fn uses_a_workspaces_own_record_where_it_is_and_the_current_name_when_it_has_none_or_both() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let (path, legacy) = (dir.join("new.json"), dir.join("old.json"));
    assert_eq!(path_in_place(dir, "new.json", "old.json"), path);
    std::fs::write(&legacy, "old").unwrap();
    assert_eq!(path_in_place(dir, "new.json", "old.json"), legacy);
    std::fs::write(&path, "new").unwrap();
    assert_eq!(path_in_place(dir, "new.json", "old.json"), path);
}

#[test]
fn refuses_the_remote_daemon_agent_type_from_before_the_rename() {
    assert!(AGENT_TYPE_SCHEMA.accepts(&json!("orrery-daemon")));
    assert!(!AGENT_TYPE_SCHEMA.accepts(&json!("orca-daemon"))); // rename-keep: the type before the rename
}
