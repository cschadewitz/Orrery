//! A workspace marked for managed typed permissions is refused by everything that would open it, before
//! anything is written. From packages/cli/test/typed-workspace-compatibility.test.ts.

use orrery_base::{Json, OrreryError, Result, json};
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::launch::Launch;
use orrery_daemon::update_bootstrap::UpdateBootstrap;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::program::{program, refusal};
use crate::{load, settle, text};

const MARKER: &str = ".orrery-typed-workspace";
const REFUSAL: &str = "trusted Linux inspection bridge";

fn marked() -> TempWorkspace {
    let root = TempWorkspace::with_config("storeDir: .orrery\n");
    root.write(MARKER, "synthetic refusal evidence\n");
    root
}

fn configured(config: Json, dir: &TempWorkspace) -> LoadedConfig {
    LoadedConfig {
        config: parse_config(&config).unwrap(),
        config_dir: text(dir.path()),
        config_file: None,
    }
}

#[track_caller]
fn assert_refused<T>(result: Result<T>) {
    let error: OrreryError = result.err().expect("a refusal");
    assert!(error.message().contains(REFUSAL), "{error:?}");
}

#[test]
fn every_way_in_refuses_before_stores_or_plugins() {
    local(async {
        let root = marked();
        let before = root.list(".");
        assert_refused(load(root.path(), None).await);
        // A plugin is loaded after the store is settled.
        let configured = configured(json!({ "plugins": ["never-load-this-plugin"] }), &root);
        assert_refused(settle(&configured).await);
        let update = UpdateBootstrap::new(&Launch::default());
        assert_refused(update.enter(&text(root.path()), &text(root.join(".orrery"))).await);
        assert_eq!(root.list("."), before);
    });
}

#[test]
fn a_store_in_a_marked_directory_cannot_evade_the_guard_by_a_config_elsewhere() {
    local(async {
        let (root, outside) = (marked(), TempWorkspace::new());
        let before = root.list(".");
        let store_dir = text(root.path());
        assert_refused(settle(&configured(json!({ "storeDir": store_dir }), &outside)).await);
        assert_eq!(outside.list("."), [""; 0]);
        let config = orrery_js::json::stringify(&json!({ "storeDir": store_dir }));
        outside.write("orrery.config.json", &config);
        assert_refused(load(outside.path(), None).await);
        assert_eq!(outside.list("."), ["orrery.config.json"]);
        assert_eq!(root.list("."), before);
    });
}

#[test]
fn the_program_refuses_to_serve_it_while_help_and_version_stay_usable() {
    let (root, home) = (marked(), TempWorkspace::new());
    let (before, evidence) = (root.list("."), root.read(MARKER));
    let dir = text(root.path());
    let error = refusal(&mut program(&home, &["serve", "--cwd", &dir]));
    assert!(error.contains(REFUSAL), "{error}");
    let said = |option: &str| {
        let output = program(&home, &[option, "--cwd", &dir]).output().unwrap();
        assert_eq!(output.status.code(), Some(0));
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(said("--help").contains("usage:"));
    assert_eq!(said("--version"), format!("{}\n", Launch::default().version()));
    assert_eq!(root.list("."), before);
    assert_eq!(root.read(MARKER), evidence);
}
