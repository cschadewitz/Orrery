//! The configuration a daemon starts with. From packages/cli/test/bootstrap.test.ts, its cases about
//! `loadConfig` and those about `findConfig` that go on to load what was found.

use orrery_base::{ErrorCode, json};
use orrery_daemon::config_file::{find_config, parse_config, read_config};
use orrery_js::json::stringify;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::{load, text};

#[test]
fn reads_yaml_and_json_and_reports_the_config_directory() {
    local(async {
        let yaml = TempWorkspace::with_config("version: 1\nstoreDir: .state\n");
        let loaded = load(yaml.path(), None).await.unwrap();
        assert_eq!(loaded.config.store_dir, ".state");
        assert_eq!(loaded.config_dir, text(yaml.path()));
        assert_eq!(loaded.config_file, Some(text(yaml.join("orrery.config.yaml"))));

        let dir = TempWorkspace::new();
        let config = json!({ "version": 1, "storeDir": ".json-store" });
        let file = text(dir.write("orrery.config.json", &stringify(&config)));
        let loaded = load(dir.path(), Some(&file)).await.unwrap();
        assert_eq!(loaded.config.store_dir, ".json-store");
        assert_eq!(loaded.config_dir, text(dir.path()));
        assert_eq!(loaded.config_file, Some(file));
    });
}

#[test]
fn falls_back_to_the_defaults_when_there_is_no_config_at_all() {
    local(async {
        let dir = TempWorkspace::new();
        // What is above the temporary directory is not known.
        if find_config(&text(dir.path())).await.unwrap().is_some() {
            return;
        }
        let loaded = load(dir.path(), None).await.unwrap();
        assert_eq!(loaded.config, parse_config(&json!({})).unwrap());
        assert_eq!(loaded.config_dir, text(dir.path()));
        assert_eq!(loaded.config_file, None);
    });
}

#[test]
fn names_the_offending_file_when_the_config_does_not_parse() {
    local(async {
        let dir = TempWorkspace::with_config("version: 9\n");
        let error = load(dir.path(), None).await.unwrap_err();
        assert!(error.is(ErrorCode::ConfigInvalid), "{error:?}");
        let file = text(dir.join("orrery.config.yaml"));
        assert!(error.message().starts_with(&format!("{file}: [\n")), "{error}");
        assert_eq!(
            error.detail("issues"),
            Some(&json!([{ "path": "version", "message": "Invalid input" }]))
        );
    });
}

// rename-keep-start: workspaces from before the rename
#[test]
fn opens_a_config_under_its_name_from_before_the_rename_only_when_it_is_named() {
    local(async {
        let dir = TempWorkspace::new();
        let legacy = text(dir.write("orca.config.yaml", "version: 1\n"));
        dir.write("sub/file", "");
        for from in [dir.path().to_owned(), dir.join("sub")] {
            let error = load(&from, None).await.unwrap_err();
            assert!(error.is(ErrorCode::ConfigInvalid), "{error:?}");
            assert!(
                error
                    .message()
                    .ends_with("rename it to orrery.config.yaml, or name it with --config"),
                "{error}"
            );
        }
        // Named explicitly, it opens: a server set up on 0.8 starts its daemon this way.
        let named = load(dir.path(), Some(&legacy)).await.unwrap();
        assert_eq!(named.config_file, Some(legacy));
        let current = text(dir.write("orrery.config.yaml", "version: 1\n"));
        assert_eq!(load(dir.path(), None).await.unwrap().config_file, Some(current));
    });
}

#[test]
fn opens_a_store_kept_under_its_name_from_before_the_rename_moved_to_the_current_one_when_it_can_be() {
    local(async {
        let dir = TempWorkspace::with_config("version: 1\n");
        dir.write(".orca/runs/run_old.jsonl", "");
        let loaded = load(dir.path(), None).await.unwrap();
        let runs = std::fs::read_dir(orrery_base::node_path::join(&[&loaded.store_dir(), "runs"])).unwrap();
        let runs: Vec<_> = runs.map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(runs, ["run_old.jsonl"]);
    });
}
// rename-keep-end

/// What a running daemon reads again (#2626). An old store under its name from before the rename stays where
/// it is: only a start moves it.
#[test]
fn reads_the_configuration_again_without_moving_an_old_store() {
    local(async {
        let dir = TempWorkspace::with_config("version: 1\n");
        dir.write(".orca/runs/run_old.jsonl", ""); // rename-keep: the store's name from before the rename
        let names = || {
            let entries = std::fs::read_dir(dir.path()).unwrap();
            let mut names: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
            names.sort();
            names
        };
        let before = names();
        let read = read_config(&text(dir.path()), None).await.unwrap();
        assert_eq!((read.config.store_dir.as_str(), names()), (".orrery", before.clone()));
        load(dir.path(), None).await.unwrap();
        assert_ne!(names(), before);
    });
}
