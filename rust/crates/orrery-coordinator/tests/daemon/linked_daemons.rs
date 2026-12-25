//! coordinator-linked-daemons-1898.test.ts, what needs both daemons: `coordinator.daemons.list` over the
//! wire, with a remote enrolled for the coordinator behind it. What `LinkedDaemons` does by itself is in
//! `tests/remote`, and `remotes.list` and `remotes.enroll` for the coordinator are orrery-delegation's.

use std::rc::Rc;

use orrery_auth::principal::PresetName;
use orrery_base::{Json, json};
use orrery_coordinator::linked_daemons::{LinkedDaemonsConfig, LinkedDaemonsOptions, WorkspaceId};
use orrery_js::json::to_value;
use orrery_model::features::only_features;
use orrery_protocol::PROTOCOL_VERSION;
use orrery_protocol::generated::CoordinatorDaemonsListResult;
use orrery_schema::Parse;
use orrery_server::CoordinatorSection;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::coordinated::{Coordinated, Service};
use crate::daemon::{Answer, Daemon, Parts, hello};
use crate::fixture::Fixture;
use crate::preset::{Here, OWNER, Remote, WORKSPACE, here, remote_on};
use crate::support::service_config;

/// The coordinator's daemon: the coordinator service without an agent, the daemons `linked` names, the
/// person who enrolled them, and a viewer.
pub struct Coordinator {
    pub on: Coordinated,
    pub owner: String,
    pub viewer: String,
}

impl Coordinator {
    pub async fn linking(linked: LinkedDaemonsOptions) -> Self {
        let parts = Parts {
            with: Some(Box::new(|options| {
                options.sources.capabilities = Vec::new();
                options.workspace_id = Some(WORKSPACE.to_owned());
                let identity = options.sources.identity.as_mut().unwrap();
                identity.workspace_id = WORKSPACE.to_owned();
            })),
            ..Parts::over(Fixture::empty())
        };
        let service = Service {
            section: CoordinatorSection {
                service: service_config(),
                approvals: None,
            },
            with: Some(Box::new(|source| {
                source.host = None;
                source.linked_daemons = Some(linked);
            })),
            ..Service::playing(Vec::new())
        };
        let on = Coordinated::over(parts, service).await;
        Coordinator {
            owner: on.daemon.issue(OWNER, PresetName::Owner).await.token,
            viewer: on.daemon.issue("viewer", PresetName::Viewer).await.token,
            on,
        }
    }

    pub fn daemon(&self) -> &Daemon {
        &self.on.daemon
    }

    /// What the owner is answered.
    pub async fn call(&self, method: &str, params: Json) -> Answer {
        self.daemon().call(&self.owner, method, params).await
    }

    /// `coordinator.daemons.list`, as the owner.
    pub async fn daemons(&self) -> CoordinatorDaemonsListResult {
        let listed = self.call("coordinator.daemons.list", json!({})).await;
        CoordinatorDaemonsListResult::parse(&listed.unwrap()).unwrap()
    }
}

/// The daemons listed: their ids, links and whether each was reached.
pub fn rows(listed: &CoordinatorDaemonsListResult) -> Vec<(String, Json, bool)> {
    let daemons = listed.daemons.iter();
    daemons
        .map(|row| (row.id.clone(), to_value(&row.link), row.reachable))
        .collect()
}

/// The row of the coordinator's own daemon.
pub fn own_row() -> (String, Json, bool) {
    ("here".to_owned(), json!("here"), true)
}

pub fn workspace() -> WorkspaceId {
    Rc::new(|| Box::pin(async { Ok(WORKSPACE.to_owned()) }))
}

/// `box` enrolled, and the links that reach it.
async fn linked_box() -> (Rc<Remote>, Here, LinkedDaemonsOptions) {
    let (remote, here) = (Remote::start().await, here());
    here.enroll(&remote).await.unwrap();
    let spec = Rc::new(here.spec.clone());
    let config = Rc::new(move || LinkedDaemonsConfig {
        linked: vec!["box".to_owned()],
        remotes: vec![spec.clone()],
    });
    let mut options = LinkedDaemonsOptions::new(here.config_dir(), config, workspace());
    options.fresh_ms = 0;
    options.tunnel = Some({
        let remote = remote.clone();
        Rc::new(move |_, _| remote.tunnel())
    });
    (remote, here, options)
}

// No credential is issued by an enrollment on Windows (`durable_enrollment`), here and below.
#[cfg(unix)]
#[test]
fn lists_this_daemon_then_the_linked_one_with_freshness_over_the_wire() {
    local(async {
        let _on = remote_on();
        let (remote, _here, options) = linked_box().await;
        let d = Coordinator::linking(options).await;
        let greeted = d.call("hello", hello()).await.unwrap();
        assert_eq!(greeted["protocol"], to_value(&PROTOCOL_VERSION));
        let methods = greeted["methods"].as_array().unwrap();
        assert!(methods.contains(&json!("coordinator.daemons.list")));

        let listed = d.daemons().await;
        assert_eq!(rows(&listed), [own_row(), ("box".to_owned(), json!("dial"), true)]);
        assert!(listed.daemons[0].tools.contains(&"list_daemons".to_owned()));
        let target = listed.daemons[1].target.as_ref().unwrap();
        assert_eq!(target.workspace_id, remote.daemon.target.workspace_id);
        assert!(listed.daemons[1].last_heard_at.is_some());
        // Under `coordinator.use`: a viewer is refused.
        let refused = d
            .daemon()
            .call(&d.viewer, "coordinator.daemons.list", json!({}))
            .await
            .unwrap_err();
        assert!(refused.code.starts_with("AUTH_"), "{refused:?}");
        let named = json!({ "daemon": "box" });
        assert!(d.call("coordinator.daemons.list", named).await.is_err());
    });
}

#[cfg(unix)]
#[test]
fn reaches_this_daemon_alone_with_the_coordinator_on_and_coordinator_remote_off() {
    local(async {
        let (remote, _here, options) = {
            let _on = remote_on();
            linked_box().await
        };
        let _on = only_features(&["coordinator"]);
        let d = Coordinator::linking(options).await;
        let methods = d.daemon().methods(&d.owner).await;
        let offers = |method: &str| methods.iter().any(|name| name == method);
        assert!(offers("coordinator.threads.list"));
        // No relay is offered or issued for: both are remote use.
        assert!(!offers("coordinator.relay.offer"));
        assert!(!offers("coordinator.relay.credential"));
        let opened = remote.opened.get();
        assert_eq!(rows(&d.daemons().await), [own_row()]);
        // Nothing was dialled: the configured link is not read with the flag off.
        assert_eq!(remote.opened.get(), opened);
    });
}
