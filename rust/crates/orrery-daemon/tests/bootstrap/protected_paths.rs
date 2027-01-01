//! Orrery's own files, which every session refuses to its agent (C4-01). From
//! packages/cli/test/bootstrap.test.ts, its cases about `orreryProtectedPaths`, and the one of
//! packages/cli/test/diagnostics-1000.test.ts about where tool-call records are kept.

use std::collections::BTreeSet;

use orrery_base::node_path::{join, resolve};
use orrery_daemon::config_file::orrery_protected_paths;
use orrery_guards::permissions::{PathAccess, protected_path_for};
use orrery_testkit::{TempWorkspace, repository};
use pretty_assertions::assert_eq;

use crate::text;

/// With no `workspace:` the config directory is the run's workspace, so the files that decide what an agent
/// may do, and the owner token that can answer for a person, are inside it.
#[test]
fn keeps_the_config_the_sidecar_and_the_store_read_only_and_auth_and_the_stores_keys_unreadable() {
    let dir = resolve(&["/srv/project"]);
    let at = |names: &[&str]| -> Vec<String> { names.iter().map(|name| join(&[&dir, name])).collect() };
    let paths = orrery_protected_paths(&dir, ".orrery", None);
    assert_eq!(
        paths.read_only,
        at(&[
            "orrery.config.yaml",
            "orrery.config.yml",
            "orrery.config.json",
            // The app still opens a config under these names, and a workspace's old sidecar is used in place.
            "orca.config.yaml", // rename-keep: pre-rename config name, still protected
            "orca.config.yml",  // rename-keep: pre-rename config name, still protected
            "orca.config.json", // rename-keep: pre-rename config name, still protected
            "orrery.permissions.json",
            "orca.permissions.json", // rename-keep: pre-rename sidecar, still protected
            ".orrery",
        ])
    );
    assert_eq!(
        paths.no_access,
        at(&[
            "auth",
            ".orrery/private-execution",
            ".orrery/private-workflows",
            ".orrery/format-backups",
            ".orrery/diagnostics",
        ])
    );
    // Where the shipped workflows have agents write deliverables, which the store holds when the workspace is
    // the config directory: `.orrery/work/…` (ai-sdlc), `.orrery/program/…` (program).
    assert_eq!(paths.agent_areas, Some(at(&[".orrery/work", ".orrery/program"])));
}

#[test]
fn leaves_every_store_path_the_shipped_workflows_give_an_agent_in_an_agent_area() {
    let dir = resolve(&["/srv/project"]);
    let areas = orrery_protected_paths(&dir, ".orrery", None).agent_areas.unwrap();
    let mut used = BTreeSet::new();
    for file in std::fs::read_dir(repository().join("workflows")).unwrap() {
        let workflow = std::fs::read_to_string(file.unwrap().path()).unwrap();
        // `/["' ]\.orrery\/([^/"']+)\//g`
        for (at, name) in workflow.match_indices(".orrery/") {
            let rest = &workflow[at + name.len()..];
            let area = rest.split(['/', '"', '\'']).next().unwrap();
            let is_directory = !area.is_empty() && rest[area.len()..].starts_with('/');
            if is_directory && workflow[..at].ends_with(['"', '\'', ' ']) {
                used.insert(join(&[&dir, ".orrery", area]));
            }
        }
    }
    assert!(!used.is_empty());
    let elsewhere: Vec<_> = used.iter().filter(|area| !areas.contains(area)).collect();
    assert_eq!(elsewhere, [""; 0]);
}

#[test]
fn follows_a_configured_store_dir_and_a_config_file_loaded_from_somewhere_else() {
    let dir = resolve(&["/srv/project"]);
    let elsewhere = resolve(&["/etc/orrery/team.yaml"]);
    let state = resolve(&[&dir, "../state"]);
    let paths = orrery_protected_paths(&dir, "../state", Some(&elsewhere));
    assert!(paths.read_only.contains(&elsewhere), "{paths:?}");
    assert!(paths.read_only.contains(&state), "{paths:?}");
    assert!(!paths.read_only.contains(&join(&[&dir, ".orrery"])), "{paths:?}");
    assert!(
        paths.no_access.contains(&join(&[&state, "private-execution"])),
        "{paths:?}"
    );
}

#[test]
fn keeps_the_tool_call_records_where_no_agent_tool_may_read_or_write_them() {
    let workspace = TempWorkspace::new();
    let dir = text(workspace.path());
    let paths = orrery_protected_paths(&dir, ".orrery", None);
    let diagnostics = join(&[&dir, ".orrery", "diagnostics"]);
    let file = join(&[&diagnostics, "tool-calls", "run_a", "sess_1.jsonl"]);
    for access in [PathAccess::Read, PathAccess::Write] {
        assert_eq!(
            protected_path_for(&file, access, Some(&paths), None),
            Some(diagnostics.clone())
        );
    }
}
