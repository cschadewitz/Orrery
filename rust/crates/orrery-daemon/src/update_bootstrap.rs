//! Lifetime ownership of the configured directories, taken before any bootstrap, migration or auth
//! writer, from packages/cli/src/update-bootstrap.ts.

use std::cell::RefCell;
use std::path::Path;

use indexmap::IndexMap;
use orrery_base::{Json, OrreryError, Result, json, node_path as path};

use crate::args::Flags;
use crate::launch::Launch;
use crate::typed_workspace::assert_no_unowned_typed_workspace;
use crate::update_window::{
    UpdateLaunch, UpdateWriterLease, configured_update_writer_roots, enroll_update_window_roots, enter_update_writer,
    update_admission_open, update_existing_work_allowed,
};

/// Source-supported file-store compatibility identifier, independent of downloaded
/// declarations. Changing supported store semantics requires changing this identifier.
const CLOSED_UPDATE_STORE_EPOCH: &str = "orrery-file-stores-v1";

/// Where the app keeps the window that new workspaces are enrolled into.
#[derive(Clone, Debug, Default)]
struct Managed {
    control: Option<String>,
    addon: Option<String>,
}

pub struct UpdateBootstrap {
    launch: Option<UpdateLaunch>,
    /// Half of a launch was given.
    invalid: bool,
    managed: Managed,
    owners: RefCell<IndexMap<String, UpdateWriterLease>>,
}

/// What a closed replacement found in the store that it may not run yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservedWork {
    Empty,
    Parked,
    UnsupportedGeneration,
}

impl UpdateBootstrap {
    pub fn new(launch: &Launch) -> UpdateBootstrap {
        let (attempt, token) = (launch.update_attempt.clone(), launch.update_launch.clone());
        UpdateBootstrap {
            invalid: attempt.is_some() != token.is_some(),
            launch: attempt
                .zip(token)
                .map(|(attempt, token)| UpdateLaunch { attempt, token }),
            managed: Managed {
                control: launch.managed_update_control.clone(),
                addon: launch.managed_update_addon.clone(),
            },
            owners: RefCell::default(),
        }
    }

    /// Live dispatch must observe durable closure before the runtime-drain RPC arrives.
    pub fn admission_open(&self) -> bool {
        self.launch.is_none()
            && !self.invalid
            && self
                .owners
                .borrow()
                .iter()
                .all(|(root, lease)| lease.check() && update_admission_open(root))
    }

    pub fn existing_work_open(&self) -> bool {
        let owners = self.owners.borrow();
        let replacement = self.launch.is_some();
        !self.invalid
            && !(replacement && owners.is_empty())
            && owners
                .iter()
                .all(|(root, lease)| lease.check() && (replacement || update_existing_work_allowed(root)))
    }

    /// Whether this is a replacement daemon that the app starts to validate a migrated store.
    pub fn is_closed(&self) -> bool {
        self.launch.is_some()
    }

    pub fn assert_closed_command(&self, command: &str, flags: &Flags) -> Result<()> {
        let validates = command == "serve"
            && flags.on("read-only")
            && flags.on("no-resume")
            && !flags.on("unauthenticated-loopback");
        if self.invalid || (self.is_closed() && !validates) {
            return Err(OrreryError::plain(
                "Closed replacement bootstrap requires authenticated read-only validation",
            ));
        }
        Ok(())
    }

    pub async fn enter(&self, config_dir: &str, store_dir: &str) -> Result<()> {
        let (config, store) = (path::resolve(&[config_dir]), path::resolve(&[store_dir]));
        assert_no_unowned_typed_workspace(&[&config, &store])?;
        if self.managed.control.is_some() || self.managed.addon.is_some() {
            self.enroll(&config, &store).await?;
        }
        self.enter_command(&[&config, &store]).await
    }

    /// The app names a fixed place in its own package, and a daemon of another launcher cannot enroll
    /// roots by leaving it out. The flush that the addon adds for Node is what `File::sync` does here.
    async fn enroll(&self, config: &str, store: &str) -> Result<()> {
        let normal = |at: &&String| path::is_absolute(at) && path::resolve(&[at]) == **at;
        let control = self.managed.control.as_ref().filter(normal);
        let addon = self.managed.addon.as_ref().filter(|addon| {
            path::is_absolute(addon) && path::basename(addon) == "diagnostics_storage.node" && Path::new(addon).exists()
        });
        match control.zip(addon) {
            Some((control, _)) if cfg!(target_os = "macos") && !self.is_closed() => {
                enroll_update_window_roots(control, &[config, store]).await?;
                Ok(())
            }
            _ => Err(OrreryError::plain("Managed update enrollment unavailable")),
        }
    }

    /// Hold a slot of every enrolled root around `paths` until this process exits.
    pub async fn enter_command(&self, paths: &[&str]) -> Result<()> {
        assert_no_unowned_typed_workspace(paths)?;
        if self.invalid {
            return Err(OrreryError::plain("Closed replacement bootstrap unavailable"));
        }
        let unavailable = || OrreryError::plain("Protected replacement writer unavailable");
        let roots = configured_update_writer_roots(paths)?;
        if self.is_closed() && roots.is_empty() {
            return Err(unavailable());
        }
        for root in roots {
            // A slot is taken once. One that no longer holds is not taken again: the window it was for
            // is not the one that is there now.
            let held = self.owners.borrow().get(&root).map(UpdateWriterLease::check);
            match held {
                Some(true) => continue,
                Some(false) => return Err(unavailable()),
                None => {}
            }
            let lease = enter_update_writer(&root, self.launch.as_ref())
                .await?
                .filter(UpdateWriterLease::check)
                .ok_or_else(unavailable)?;
            self.owners.borrow_mut().insert(root, lease);
        }
        Ok(())
    }

    /// Whether this replacement holds every enrolled root around its configuration and its store.
    pub fn owns_configured_roots(&self, config_dir: &str, store_dir: &str) -> Result<bool> {
        if !self.is_closed() {
            return Ok(false);
        }
        let roots = configured_update_writer_roots(&[config_dir, store_dir])?;
        let owners = self.owners.borrow();
        Ok(!roots.is_empty()
            && roots
                .iter()
                .all(|root| owners.get(root).is_some_and(UpdateWriterLease::check)))
    }

    /// What a replacement tells the app about the store it opened, with proof that it owned the store
    /// before and after it looked.
    pub async fn startup_receipt(
        &self,
        config_dir: &str,
        store_dir: &str,
        target: Json,
        work: impl AsyncFnOnce() -> ObservedWork,
    ) -> Result<Json> {
        let unavailable = || OrreryError::plain("Closed update startup inspection unavailable");
        let launch = self.launch.as_ref().ok_or_else(unavailable)?;
        if !self.owns_configured_roots(config_dir, store_dir)? {
            return Err(unavailable());
        }
        let work = match work().await {
            ObservedWork::Empty => "empty",
            ObservedWork::Parked => "parked",
            ObservedWork::UnsupportedGeneration => "unsupported-generation",
        };
        if !self.owns_configured_roots(config_dir, store_dir)? {
            return Err(unavailable());
        }
        Ok(json!({
            "version": 1,
            "target": target,
            "fenceId": launch.attempt,
            "directory": path::resolve(&[store_dir]),
            "epoch": CLOSED_UPDATE_STORE_EPOCH,
            "work": work,
        }))
    }
}

#[cfg(test)]
mod tests {
    use orrery_testkit::local;

    use super::*;
    use crate::args;

    fn bootstrap(attempt: &str, token: &str) -> UpdateBootstrap {
        let some = |text: &str| (!text.is_empty()).then(|| text.to_owned());
        UpdateBootstrap::new(&Launch {
            update_attempt: some(attempt),
            update_launch: some(token),
            ..Launch::default()
        })
    }

    fn allowed(bootstrap: &UpdateBootstrap, line: &str) -> bool {
        let args = args::parse(line.split(' ').map(str::to_owned)).unwrap();
        bootstrap
            .assert_closed_command(&args.positionals[0], &args.flags)
            .is_ok()
    }

    #[test]
    fn a_replacement_may_only_validate() {
        let closed = bootstrap("attempt", "token");
        assert!(closed.is_closed() && !closed.admission_open() && !closed.existing_work_open());
        assert!(allowed(&closed, "serve --read-only --no-resume"));
        for line in [
            "serve",
            "serve --read-only",
            "serve --no-resume",
            "serve --read-only --no-resume --unauthenticated-loopback",
        ] {
            assert!(!allowed(&closed, line), "{line}");
        }
        let half = bootstrap("attempt", "");
        assert!(!half.is_closed() && !half.admission_open());
        assert!(!allowed(&half, "serve --read-only --no-resume"));
        let ordinary = bootstrap("", "");
        assert!(ordinary.admission_open() && ordinary.existing_work_open() && allowed(&ordinary, "serve"));
    }

    #[test]
    fn a_replacement_needs_an_enrolled_root() {
        local(async {
            let dir = tempfile::tempdir().unwrap();
            let dir = dir.path().canonicalize().unwrap();
            let dir = dir.to_str().unwrap();
            bootstrap("", "").enter(dir, dir).await.unwrap();
            for (closed, message) in [
                (bootstrap("a", "b"), "Protected replacement writer unavailable"),
                (bootstrap("a", ""), "Closed replacement bootstrap unavailable"),
            ] {
                assert_eq!(closed.enter(dir, dir).await.unwrap_err().message(), message);
                assert!(!closed.owns_configured_roots(dir, dir).unwrap());
                let receipt = closed.startup_receipt(dir, dir, Json::Null, async || ObservedWork::Empty);
                assert!(receipt.await.is_err());
            }
        });
    }

    /// The slot was for a window that is no longer the one around the workspace.
    #[cfg(unix)]
    #[test]
    fn a_slot_that_no_longer_holds_is_not_taken_again() {
        use orrery_sys::crypto::random_uuid;

        use crate::update_window::tests::{Fixture, takes_folders};

        if !takes_folders() {
            return;
        }
        local(async {
            let (first, second) = (Fixture::new(1).await, Fixture::new(1).await);
            let update = bootstrap("", "");
            let roots = [first.data[0].as_str(), second.data[0].as_str()];
            update.enter_command(&roots).await.unwrap();
            update.enter_command(&roots).await.unwrap();
            assert!(update.admission_open());
            first.replace(&random_uuid());
            assert!(!update.admission_open());
            assert_eq!(
                update.enter_command(&roots).await.unwrap_err().message(),
                "Protected replacement writer unavailable"
            );
            update.enter_command(&roots[1..]).await.unwrap();
        });
    }
}
