//! A replacement daemon's look at an existing first-run store, which it may not adopt, from
//! packages/protocol/src/closed-first-run-inspection.ts.

use std::sync::{Arc, OnceLock};

use orrery_base::{Json, OrreryError, Result, node_path as path};
use orrery_js::json;
use orrery_protocol::first_run_fence::{
    FENCE_READ_LIMIT, FenceDirectory, FirstRunAnchor, FirstRunClaim, FirstRunLayout, FirstRunWriter,
    acquire_first_run_fence, fence_boot, fence_directory, fence_hash, fence_read, first_run_attempts, first_run_layout,
    holds_first_run_ownership,
};
use orrery_sys::fs::sync;

fn unavailable() -> OrreryError {
    OrreryError::plain("Closed first-run inspection unavailable")
}

fn exists(path: &str) -> Result<bool> {
    match sync::lstat(path) {
        Ok(_) => Ok(true),
        Err(error) if error.is("ENOENT") => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// The ordinary first-run launch capability still owns ordinary startup. A replacement
/// inspection instead holds BOTH the enrolled update lease and the existing kernel first-run
/// fence before migration/reads. It verifies retained anchor/claim/writer/config/store evidence,
/// never creates a first-run attempt, overwrites writer.json, adopts or signals the old PID,
/// and never obtains run/agent/config control. Unknown or pending recovery evidence refuses.
///
/// There is no way to give the fence up afterwards: it lasts until this inspection child exits.
pub async fn enter_closed_first_run_inspection(
    config_dir: &str,
    store_dir: &str,
    update_owned: impl Fn() -> Result<bool>,
) -> Result<()> {
    if !update_owned()? {
        return Err(unavailable());
    }
    for input in [config_dir, store_dir] {
        let mut at = path::resolve(&[input]);
        for _ in 0..256 {
            if holds_first_run_ownership(&at)? && at != config_dir {
                return Err(unavailable());
            }
            let parent = path::dirname(&at);
            if parent == at {
                break;
            }
            at = parent.to_owned();
        }
    }
    let layout = first_run_layout(config_dir)?;
    if !exists(&layout.journal)? && !exists(&layout.anchor)? {
        return Ok(());
    }
    if store_dir != layout.store {
        return Err(unavailable());
    }
    let workspace = fence_directory(config_dir)?;
    let retained = Arc::new(OnceLock::<String>::new());
    let observed = retained.clone();
    let observation = Box::new(move || observed.get().map(|hash| Json::String(hash.clone())));
    let kernel = acquire_first_run_fence(&workspace, observation).await?;
    let verified = verify(&layout, &workspace, &retained)
        .and_then(|()| update_owned())
        .and_then(|owned| if owned { Ok(()) } else { Err(unavailable()) });
    if let Err(error) = verified {
        let _ = kernel.close().await;
        return Err(error);
    }
    Ok(())
}

fn verify(layout: &FirstRunLayout, workspace: &FenceDirectory, retained: &OnceLock<String>) -> Result<()> {
    let anchor = FirstRunAnchor::parse(&fence_read(&layout.anchor, FENCE_READ_LIMIT)?)?;
    if anchor.workspace != *workspace || anchor.journal != fence_directory(&layout.journal)? {
        return Err(unavailable());
    }
    let names = first_run_attempts(&layout.journal)?.ok_or_else(unavailable)?;
    let attempt = path::join(&[&layout.journal, names.last().ok_or_else(unavailable)?]);
    fence_directory(&attempt)?;
    let mut records = sync::readdir(&attempt)?;
    records.sort();
    if records != ["claim.json", "writer.json"] {
        return Err(unavailable());
    }
    let claim_text = fence_read(&path::join(&[&attempt, "claim.json"]), FENCE_READ_LIMIT)?;
    let claim = FirstRunClaim::parse(&claim_text)?;
    let writer = FirstRunWriter::parse(&fence_read(&path::join(&[&attempt, "writer.json"]), FENCE_READ_LIMIT)?)?;
    let _ = retained.set(fence_hash(&json::stringify(&writer)));
    let same = claim.workspace == *workspace
        && claim.boot == fence_boot()?
        && claim.config_hash == fence_hash(&fence_read(&layout.config, 1024 * 1024)?)
        && writer.claim_hash == fence_hash(&claim_text)
        && writer.reservation_id == claim.reservation_id
        && writer.workspace == *workspace
        && writer.store == fence_directory(&layout.store)?
        && writer.boot_id == claim.boot.boot_id
        && writer.host_hash == claim.boot.host_hash
        && writer.kernel_domain == claim.boot.kernel_domain;
    if same { Ok(()) } else { Err(unavailable()) }
}

#[cfg(all(test, unix))]
mod tests {
    use std::cell::Cell;
    use std::net::{Ipv4Addr, TcpListener};
    use std::os::unix::fs::PermissionsExt;

    use orrery_base::json;
    use orrery_protocol::first_run_fence::{fence_port, observe_first_run_fence};
    use orrery_testkit::{TempWorkspace, local};

    use super::*;

    const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const RESERVATION: &str = "11111111-1111-4111-8111-111111111111";

    /// The fence takes no other kind.
    fn private_directory() -> TempWorkspace {
        let files = TempWorkspace::new();
        std::fs::set_permissions(files.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        files
    }

    struct Workspace {
        files: TempWorkspace,
        root: String,
        store: String,
    }

    impl Workspace {
        /// What the app and a first daemon leave behind. The fence's port is one no other program has: the
        /// kernel gives most of the fence's range to outgoing connections, and one that ended a minute ago
        /// still has its port.
        fn new() -> Self {
            let free = |files: &TempWorkspace| {
                let workspace = fence_directory(&files.path().to_string_lossy()).unwrap();
                TcpListener::bind((Ipv4Addr::LOCALHOST, fence_port(&workspace))).is_ok()
            };
            let files = std::iter::repeat_with(private_directory).find(free).unwrap();
            let root = files.path().to_string_lossy().into_owned();
            let directory = |relative: &str| {
                let path = path::join(&[&root, relative]);
                std::fs::create_dir_all(&path).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
                fence_directory(&path).unwrap()
            };
            let workspace = directory("");
            let store = directory(".orrery");
            let journal = directory(".orrery-first-run-ownership");
            directory(".orrery-first-run-ownership/000001");
            let store_dir = store.path.clone();
            let made = Workspace {
                files,
                root,
                store: store_dir,
            };
            let boot = fence_boot().unwrap();
            made.write("orrery.config.yaml", "version: 1\n");
            made.write(
                ".orrery-first-run-ownership.json",
                &json::stringify(&json!({ "version": 1, "workspace": workspace, "journal": journal })),
            );
            let claim = json::stringify(&json!({
                "version": 2,
                "reservationId": RESERVATION,
                "workspace": workspace,
                "configHash": fence_hash("version: 1\n"),
                "previous": null,
                "launchHash": DIGEST,
                "fence": "kernel-lifetime-v1",
                "boot": boot,
                "store": null,
            }));
            made.write(".orrery-first-run-ownership/000001/claim.json", &claim);
            let writer = json!({
                "version": 1,
                "contract": "kernel-lifetime-v1",
                "reservationId": RESERVATION,
                "claimHash": fence_hash(&claim),
                "workspace": workspace,
                "store": store,
                "processId": 7,
                "generation": RESERVATION,
                "bootId": boot.boot_id,
                "hostHash": boot.host_hash,
                "kernelDomain": boot.kernel_domain,
            });
            made.write(
                ".orrery-first-run-ownership/000001/writer.json",
                &json::stringify(&writer),
            );
            made
        }

        fn write(&self, relative: &str, text: &str) {
            let file = self.files.write(relative, text);
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }

        async fn enter(&self) -> Result<()> {
            enter_closed_first_run_inspection(&self.root, &self.store, || Ok(true)).await
        }

        async fn refused(&self) {
            let error = self.enter().await.unwrap_err();
            assert_eq!(error.message(), "Closed first-run inspection unavailable");
            let workspace = fence_directory(&self.root).unwrap();
            assert_eq!(
                observe_first_run_fence(&workspace).await,
                None,
                "it let go of the fence"
            );
        }
    }

    #[test]
    fn holds_the_fence_and_answers_for_the_writer_that_was() {
        local(async {
            let work = Workspace::new();
            work.enter().await.unwrap();
            let writer = work.files.read(".orrery-first-run-ownership/000001/writer.json");
            let workspace = fence_directory(&work.root).unwrap();
            assert_eq!(
                observe_first_run_fence(&workspace).await,
                Some(json!(fence_hash(&writer)))
            );
            assert!(
                work.enter().await.is_err(),
                "the fence is taken until this process ends"
            );
        });
    }

    #[test]
    fn leaves_a_workspace_the_app_did_not_set_up_alone() {
        local(async {
            let files = TempWorkspace::new();
            let root = files.path().to_string_lossy().into_owned();
            let store = path::join(&[&root, ".orrery"]);
            enter_closed_first_run_inspection(&root, &store, || Ok(true))
                .await
                .unwrap();
            assert_eq!(files.list(""), Vec::<String>::new());
            assert!(
                enter_closed_first_run_inspection(&root, &store, || Ok(false))
                    .await
                    .is_err()
            );
        });
    }

    #[test]
    fn refuses_evidence_that_does_not_fit() {
        local(async {
            let changed = Workspace::new();
            changed.write("orrery.config.yaml", "version: 2\n");
            changed.refused().await;

            let pending = Workspace::new();
            pending.write(".orrery-first-run-ownership/000001/recovery.json", "{}");
            pending.refused().await;

            let elsewhere = Workspace::new();
            let other = path::join(&[&elsewhere.root, "other"]);
            assert!(
                enter_closed_first_run_inspection(&elsewhere.root, &other, || Ok(true))
                    .await
                    .is_err()
            );

            let lost = Workspace::new();
            let asked = Cell::new(0);
            let owned = || {
                asked.set(asked.get() + 1);
                Ok(asked.get() == 1)
            };
            assert!(
                enter_closed_first_run_inspection(&lost.root, &lost.store, owned)
                    .await
                    .is_err()
            );
            assert_eq!(asked.get(), 2);
        });
    }
}
