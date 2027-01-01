//! `${ORRERY_RELEASE}` in a configuration's `workflows:` and `templates:`. From
//! packages/cli/test/release-assets.test.ts.

use orrery_base::ErrorCode;
use orrery_core::release_assets::{ReleaseAssets, release_assets_in};
use orrery_sys::fs::{LinkKind, sync as fs};
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;

use crate::text;

fn list(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

#[test]
fn pins_shipped_assets_to_the_same_concrete_release_as_code_while_preserving_custom_paths() {
    let dir = TempWorkspace::new();
    let [old, next, current] = ["old", "next", "current"].map(|name| dir.join(name));
    std::fs::create_dir(&old).unwrap();
    std::fs::create_dir(&next).unwrap();
    fs::symlink(&old, &current, LinkKind::Junction).unwrap();
    let resolve = || {
        release_assets_in(
            Some(&text(&current)),
            &list(&["${ORRERY_RELEASE}/templates/*.md"]),
            &list(&["${ORRERY_RELEASE}/workflows/*.yaml", "/custom/workflow.yaml"]),
        )
        .unwrap()
    };
    let assets = resolve();
    fs::unlink(&current).unwrap();
    fs::symlink(&next, &current, LinkKind::Junction).unwrap();
    assert_eq!(
        assets.workflows,
        [
            format!("{}/workflows/*.yaml", text(&old)),
            "/custom/workflow.yaml".to_owned()
        ]
    );
    assert_eq!(resolve().templates, [format!("{}/templates/*.md", text(&next))]);
}

#[test]
fn refuses_a_0_8_configs_placeholder_and_names_the_new_one() {
    let old = list(&["${ORCA_RELEASE}/workflows/**/*.yaml"]); // rename-keep: the 0.8 config placeholder under test
    for (templates, workflows) in [(&[][..], &old[..]), (&old[..], &[][..])] {
        let error = release_assets_in(None, templates, workflows).unwrap_err();
        assert!(error.is(ErrorCode::ConfigInvalid), "{error:?}");
        assert!(error.message().contains("write ${ORRERY_RELEASE} instead"), "{error}");
    }
}

#[test]
fn inserts_an_install_directory_literally() {
    let dir = TempWorkspace::new();
    let release = dir.join("srv $& $$ $' ${ORRERY_RELEASE}");
    std::fs::create_dir(&release).unwrap();
    let release = text(&release);
    assert_eq!(
        release_assets_in(Some(&release), &[], &list(&["${ORRERY_RELEASE}/workflows/*.yaml"])).unwrap(),
        ReleaseAssets {
            workflows: vec![format!("{release}/workflows/*.yaml")],
            templates: vec![],
        }
    );
}
