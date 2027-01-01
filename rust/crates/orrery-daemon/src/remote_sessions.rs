//! Sessions on remote daemons (#883): what delegating to one reads of this daemon, and tells it. From
//! `bootstrap` in packages/cli/src/bootstrap.ts.

use std::cell::{OnceCell, RefCell};
use std::rc::{Rc, Weak};

use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_base::{Clock, Logger, Result, SystemClock, node_path as path};
use orrery_core::peers::PeerService;
use orrery_delegation::capacity::RemoteCapacity;
use orrery_delegation::cleanup::{DelegationActivity, DelegationCleanup, DelegationCleanupOptions};
use orrery_delegation::delegated::{DelegatedWorkspacesOptions, delegated_workspaces};
use orrery_delegation::factory::{
    DelegationOptions, RemoteChange, RemoteState, delegating_session_factory, receipt_member, remote_reach,
};
use orrery_delegation::purposes::{DEFAULT_PURPOSE, issuing_principal};
use orrery_delegation::receipts::ParentActive;
use orrery_delegation::remotes_model::{RemotesModel, RemotesSource};
use orrery_hooks::lifecycle::{DaemonLifecycleRecord, LifecycleBus};
use orrery_model::RemoteDaemonSpec;
use orrery_protocol::first_run_fence::FirstRunWriterHold;
use orrery_reads::files::DelegatedWorkspaces;
use orrery_run::orchestrator::SessionFactory;
use orrery_store::workspace_identity;
use orrery_sys::os;

use crate::config_file::LoadedConfig;

/// The parts of the daemon that delegation needs and that are made after its session factory.
#[derive(Default)]
struct Daemon {
    generations: OnceCell<Weak<ConfigurationGenerations>>,
    lifecycle: OnceCell<LifecycleBus>,
    peers: RefCell<Option<Rc<dyn PeerService>>>,
}

pub struct RemoteSessions {
    config_dir: String,
    store_dir: String,
    /// The remotes this process started with.
    remotes: Vec<RemoteDaemonSpec>,
    /// Each remote daemon's session cap, as its hello reports it (#884), for the slot queue.
    pub capacity: Rc<RemoteCapacity>,
    /// The delegated sessions open in this process (#2606).
    activity: Rc<DelegationActivity>,
    daemon: Rc<Daemon>,
}

impl RemoteSessions {
    pub fn new(loaded: &LoadedConfig) -> Self {
        RemoteSessions {
            config_dir: loaded.config_dir.clone(),
            store_dir: loaded.store_dir(),
            remotes: loaded.config.remotes.clone(),
            capacity: Rc::new(RemoteCapacity::new()),
            activity: Rc::default(),
            daemon: Rc::default(),
        }
    }

    fn receipts_dir(&self) -> String {
        path::join(&[&self.store_dir, "delegations"])
    }

    /// `base`, with every `type: orrery-daemon` agent's session opened on its remote daemon instead.
    pub fn over(&self, base: Rc<dyn SessionFactory>) -> Rc<dyn SessionFactory> {
        let (daemon, configured) = (self.daemon.clone(), self.remotes.clone());
        let remotes = move || match daemon.generations.get().and_then(Weak::upgrade) {
            Some(generations) => generations.current().snapshot.config.remotes.clone(),
            None => configured.clone(),
        };
        let (changed, peers, store_dir) = (self.daemon.clone(), self.daemon.clone(), self.store_dir.clone());
        let workspace_id = move || {
            let store_dir = store_dir.clone();
            Box::pin(async move { workspace_identity(&store_dir).await }) as _
        };
        delegating_session_factory(
            base,
            DelegationOptions {
                workspace_id: Some(Rc::new(workspace_id)),
                capacity: Some(self.capacity.clone()),
                activity: Some(self.activity.clone()),
                on_remote_changed: Some(Rc::new(move |change| {
                    if let Some(bus) = changed.lifecycle.get() {
                        bus.publish_daemon(&remote_changed_record(change, SystemClock.iso_now()));
                    }
                    Ok(())
                })),
                peers: Some(Rc::new(move || peers.peers.borrow().clone())),
                ..DelegationOptions::new(Rc::new(remotes), &self.config_dir, self.receipts_dir())
            },
        )
    }

    /// The pool member an earlier attempt of a delegation went to (#1237), from its receipt.
    pub fn delegated_member(&self) -> Rc<dyn Fn(&str, &str) -> Result<Option<String>>> {
        Rc::new(receipt_member(&self.receipts_dir()))
    }

    /// Enrollment of this daemon's remotes by the daemon itself (#1206): the route a workspace the desktop app
    /// set up in first-run admits, since its fence refuses `orrery remote enroll`. For a daemon that may write
    /// its workspace, and only while it holds that workspace's fence.
    pub fn enrolling(
        &self,
        generations: Rc<ConfigurationGenerations>,
        workspace_id: String,
        writer: Option<FirstRunWriterHold>,
        parent_active: ParentActive,
    ) -> RemotesModel {
        RemotesModel::new(RemotesSource {
            config_dir: self.config_dir.clone(),
            config: Rc::new(move || Rc::new(generations.current().snapshot.config.clone())),
            receipts_dir: self.receipts_dir(),
            parent_active: Some(parent_active),
            principal: Rc::new(move |purpose| {
                let principal = issuing_principal(purpose.unwrap_or(DEFAULT_PURPOSE), &workspace_id, &os::hostname());
                Box::pin(async move { Ok(principal) })
            }),
            admitted: Rc::new(move || writer.as_ref().is_none_or(FirstRunWriterHold::check)),
            tunnel: None,
            on_credential_check: None,
        })
    }

    /// Settles what ended runs left going on a remote that could not be reached then (#2606).
    pub fn clean_up(
        &self,
        generations: Rc<ConfigurationGenerations>,
        parent_active: ParentActive,
        logger: Rc<dyn Logger>,
    ) -> DelegationCleanup {
        let remotes = Rc::new(move || generations.current().snapshot.config.remotes.clone());
        DelegationCleanup::start(DelegationCleanupOptions {
            activity: self.activity.clone(),
            logger,
            ..DelegationCleanupOptions::new(remotes, &self.config_dir, self.receipts_dir(), parent_active)
        })
    }

    /// The files of a step another daemon ran are read from that daemon (#2543).
    pub fn files(&self, generations: Rc<ConfigurationGenerations>) -> Rc<dyn DelegatedWorkspaces> {
        let remotes = Rc::new(move || generations.current().snapshot.config.remotes.clone());
        delegated_workspaces(DelegatedWorkspacesOptions {
            reach: remote_reach(remotes, &self.config_dir, None),
            receipts_dir: self.receipts_dir(),
            stall_ms: None,
            call_ms: None,
        })
    }

    /// The remotes are read from the active configuration at each open, once there is one.
    pub fn read_from(&self, generations: &Rc<ConfigurationGenerations>) {
        let _ = self.daemon.generations.set(Rc::downgrade(generations));
    }

    /// A remote's reachability and refused steps are published here as `remote.changed` (#1947).
    pub fn tell(&self, bus: &LifecycleBus) {
        let _ = self.daemon.lifecycle.set(bus.clone());
    }

    /// A delegated step in a collaboration group bridges into this peer service (#376; only with
    /// peer-collaboration on).
    pub fn bridge_into(&self, peers: Rc<dyn PeerService>) {
        self.daemon.peers.replace(Some(peers));
    }
}

/// A remote's change (#1947) as the daemon's `remote.changed` record.
fn remote_changed_record(change: RemoteChange, at: String) -> DaemonLifecycleRecord {
    DaemonLifecycleRecord::RemoteChanged {
        at,
        run_id: change.run_id.filter(|_| change.state == RemoteState::Refused),
        step_run_id: None,
        remote_id: change.remote_id,
        state: change.state.as_str().to_owned(),
        reason_code: change.reason_code,
    }
}

#[cfg(test)]
mod tests {
    use orrery_base::{json, silent_logger};
    use orrery_core::features::only_features;
    use orrery_model::PEER_COLLABORATION_FLAG;
    use orrery_store::StoreBackend;
    use orrery_testkit::{TempWorkspace, local};

    use super::*;
    use crate::bootstrap::bootstrap;
    use crate::config_file::parse_config;
    use crate::launch::Launch;
    use crate::peers::Peers;
    use crate::store_opening::StoreOpening;

    /// The bridge itself is tested with the delegated session (orrery-delegation).
    #[test]
    fn a_daemon_that_serves_peers_bridges_delegated_steps_into_them() {
        let _on = only_features(&[PEER_COLLABORATION_FLAG]);
        local(async {
            let dir = TempWorkspace::new();
            let config = json!({ "storeDir": "store", "workflows": [], "templates": [] });
            let loaded = LoadedConfig {
                config: parse_config(&config).unwrap(),
                config_dir: dir.path().to_str().unwrap().to_owned(),
                config_file: None,
            };
            let store = StoreOpening {
                backend: StoreBackend::File,
                read_only: false,
                writer: None,
                registration: None,
                status: None,
            };
            let app = bootstrap(&loaded, &Launch::default(), &store, silent_logger()).await;
            let app = app.unwrap();
            let bridged = || app.remote_sessions.daemon.peers.borrow().is_some();
            assert!(Peers::start(&app, None, true).await.unwrap().is_none());
            assert!(!bridged(), "a read-only daemon serves no peers");
            let peers = Peers::start(&app, None, false).await.unwrap().unwrap();
            assert!(bridged());
            peers.stop().await;
        });
    }

    fn record(state: RemoteState, reason_code: Option<&str>) -> DaemonLifecycleRecord {
        let change = RemoteChange {
            remote_id: "member".to_owned(),
            state,
            reason_code: reason_code.map(str::to_owned),
            run_id: Some("run_1".to_owned()),
        };
        remote_changed_record(change, "2026-01-01T00:00:00.000Z".to_owned())
    }

    #[test]
    fn a_remotes_change_names_the_run_only_when_it_refused_that_runs_step() {
        let expected =
            |state: &str, reason_code: Option<&str>, run_id: Option<&str>| DaemonLifecycleRecord::RemoteChanged {
                at: "2026-01-01T00:00:00.000Z".to_owned(),
                run_id: run_id.map(str::to_owned),
                step_run_id: None,
                remote_id: "member".to_owned(),
                state: state.to_owned(),
                reason_code: reason_code.map(str::to_owned),
            };
        assert_eq!(
            record(RemoteState::Refused, Some("auth")),
            expected("refused", Some("auth"), Some("run_1"))
        );
        assert_eq!(
            record(RemoteState::Unreachable, Some("timeout")),
            expected("unreachable", Some("timeout"), None)
        );
        assert_eq!(record(RemoteState::Reachable, None), expected("reachable", None, None));
    }
}
