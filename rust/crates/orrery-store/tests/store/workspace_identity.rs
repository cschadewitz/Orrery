//! From packages/store/test/daemon-connection-identity.test.ts. The daemon never renews an identity,
//! so what the TypeScript tests with `renewWorkspaceIdentity` starts from a new store here.

use std::path::Path;

use orrery_base::OrreryError;
use orrery_store::workspace_identity;
use orrery_testkit::local;
use tempfile::TempDir;

fn directory() -> (TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap().to_owned();
    (dir, path)
}

fn needs_repair(result: Result<String, OrreryError>) {
    let error = result.unwrap_err();
    assert!(error.message().contains("repair"), "{error}");
}

#[test]
fn initializes_one_stable_identity_under_concurrent_startup() {
    let (_dir, store) = directory();
    local(async {
        let starts = (0..8).map(|_| workspace_identity(&store));
        let ids = futures_util::future::join_all(starts).await;
        let first = ids[0].as_ref().unwrap();
        for id in &ids {
            assert_eq!(id.as_ref().unwrap(), first);
        }
        assert_eq!(&workspace_identity(&store).await.unwrap(), first);
    });
}

/// What is in `from`, into `to`, with who may read it.
fn restore_copy(from: &Path, to: &Path) {
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let copy = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir(&copy).unwrap();
            restore_copy(&entry.path(), &copy);
        } else {
            std::fs::copy(entry.path(), &copy).unwrap();
        }
        std::fs::set_permissions(&copy, entry.metadata().unwrap().permissions()).unwrap();
    }
}

#[test]
fn a_backup_put_in_place_keeps_the_identity() {
    let (_dir, store) = directory();
    let (_backup, copy) = directory();
    local(async {
        let id = workspace_identity(&store).await.unwrap();
        restore_copy(store.as_ref(), copy.as_ref());
        assert_eq!(workspace_identity(&copy).await.unwrap(), id);
    });
}

#[test]
fn missing_or_corrupt_existing_metadata_requires_explicit_repair() {
    for damage in [
        |store: &str| std::fs::remove_file(format!("{store}/workspace-identity/id")),
        |store: &str| std::fs::write(format!("{store}/workspace-identity/id"), "broken"),
        |store: &str| std::fs::remove_dir_all(format!("{store}/workspace-identity")),
        |store: &str| std::fs::remove_file(format!("{store}/.workspace-identified")),
    ] {
        let (_dir, store) = directory();
        local(async {
            workspace_identity(&store).await.unwrap();
            damage(&store).unwrap();
            needs_repair(workspace_identity(&store).await);
        });
    }
}

#[test]
#[cfg(unix)]
fn an_identity_that_others_can_read_is_refused() {
    use std::os::unix::fs::PermissionsExt as _;
    for path in [".workspace-identified", "workspace-identity", "workspace-identity/id"] {
        let (_dir, store) = directory();
        local(async {
            workspace_identity(&store).await.unwrap();
            let open = std::fs::Permissions::from_mode(if path == "workspace-identity" { 0o755 } else { 0o644 });
            std::fs::set_permissions(format!("{store}/{path}"), open).unwrap();
            needs_repair(workspace_identity(&store).await);
        });
    }
}
