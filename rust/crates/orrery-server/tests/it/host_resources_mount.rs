//! `packages/daemon/test/host-resources-mount.test.ts`: the real collector behind `operator.hostResources`
//! on a token daemon (#490). With it, the daemon's half of
//! `packages/integrations/test/mcp-host-resources.test.ts`: a daemon whose only operator source is its
//! host readings, and what it tells whom.

use std::rc::Rc;

use orrery_auth::DaemonAuthOptions;
use orrery_auth::credentials::{IssueOptions, Issued};
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope};
use orrery_base::{Json, json};
use orrery_dashboard::host_resources::{DaemonHostResourceSource, daemon_host_resource_source};
use orrery_dashboard::operator_host_resources::HostResourceReadSource;
use orrery_protocol::{
    DaemonCapability, HelloResultIdentity, OPERATOR_HOST_RESOURCES_METHOD, OPERATOR_HOST_RESOURCES_RESULT_SCHEMA,
    PROTOCOL_VERSION,
};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_testkit::{TempWorkspace, assert_includes};
use pretty_assertions::assert_eq;

use crate::harness::rpc;
use crate::host_readings::HostReadings;
use crate::support::{Feed, TokenAuth, loopback, run};

const WORKSPACE: &str = "20000000-0000-4000-8000-000000000002";
const DISCOVER: &str = "operator.discover";

/// A daemon whose only source is its machine's readings, if it has any.
struct Mounted {
    daemon: DaemonHandle,
    auth: TokenAuth,
    target: Json,
}

impl Mounted {
    async fn start(
        identity: HelloResultIdentity,
        readings: Option<Rc<dyn HostResourceReadSource>>,
        auth: impl FnOnce(&TokenAuth) -> DaemonAuthOptions,
    ) -> Self {
        let tokens = TokenAuth::new();
        let target = json!({ "workspaceId": identity.workspace_id, "instanceId": identity.instance_id });
        // A capability that is only declared mounts nothing and announces nothing.
        let sources = MethodSources {
            identity: Some(identity),
            source: Some(Feed::new()),
            ..MethodSources::new("fixture", vec![DaemonCapability::OperatorHostResources])
        };
        let options = DaemonOptions {
            host_resources: readings,
            ..DaemonOptions::new(sources, auth(&tokens))
        };
        Mounted {
            daemon: start_daemon(options).await.unwrap(),
            auth: tokens,
            target,
        }
    }

    /// A credential that may read the machine and nothing else.
    async fn watcher(&self) -> Issued {
        let options = IssueOptions {
            principal: "watcher".to_owned(),
            permissions: Some(vec![Permission::HostTelemetryRead]),
            scope: Some(ResourceScope {
                workflows: Grant::All,
                runs: RunScope::Owned,
                plans: None,
            }),
            ..IssueOptions::default()
        };
        self.auth.credentials.issue(options).await.unwrap()
    }

    async fn call(&self, token: &str, method: &str, params: Json) -> Json {
        rpc(&self.daemon, Some(token), method, params).await.json()
    }

    async fn read(&self, token: &str) -> Json {
        let params = json!({ "target": self.target });
        self.call(token, OPERATOR_HOST_RESOURCES_METHOD, params).await
    }

    async fn hello(&self, token: Option<&str>) -> Json {
        let params = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
        rpc(&self.daemon, token, "hello", params).await.json()["result"].clone()
    }

    async fn close(&self) {
        self.daemon.close().await.unwrap();
    }
}

// ---------------------------------------------------------------- this machine

/// A daemon that reads the machine this test runs on.
struct Real {
    mounted: Mounted,
    resources: DaemonHostResourceSource,
    _dir: TempWorkspace,
}

impl Real {
    async fn start() -> Self {
        let dir = TempWorkspace::new();
        let identity = create_daemon_identity(WORKSPACE);
        let (path, temp) = (dir.path(), std::env::temp_dir());
        let resources = daemon_host_resource_source(&identity.instance_id, path, path, &temp).unwrap();
        let readings = Rc::new(resources.clone());
        Real {
            mounted: Mounted::start(identity, Some(readings), TokenAuth::options).await,
            resources,
            _dir: dir,
        }
    }

    async fn close(&self) {
        self.mounted.close().await;
        self.resources.close();
    }
}

#[test]
fn a_granted_credential_is_answered_a_valid_snapshot_of_the_daemons_machine() {
    run(async {
        let real = Real::start().await;
        let h = &real.mounted;
        let token = h.watcher().await.token;
        let capabilities = h.hello(Some(&token)).await["capabilities"].clone();
        assert!(
            capabilities
                .as_array()
                .unwrap()
                .contains(&json!(OPERATOR_HOST_RESOURCES_METHOD))
        );
        let read = h.read(&token).await;
        assert_eq!(read["ok"], true, "{read}");
        let snapshot = &read["result"];
        assert!(OPERATOR_HOST_RESOURCES_RESULT_SCHEMA.accepts(snapshot), "{snapshot}");
        assert_eq!(snapshot["daemonInstanceId"], h.target["instanceId"]);
        let disks = snapshot["storage"].as_array().unwrap();
        let mut roles: Vec<_> = disks.iter().map(|disk| disk["role"].as_str().unwrap()).collect();
        roles.sort_unstable();
        assert_eq!(roles, ["store", "temp", "workspace"]);
        // Without runs.read the summary is denied, never zero active work.
        let denied = json!({ "status": "permission-denied", "reason": "not-authorized" });
        assert_includes(&snapshot["workstreams"], denied);
        // No path the daemon was given is on the wire.
        assert!(!snapshot.to_string().contains(&*std::env::temp_dir().to_string_lossy()));
        real.close().await;
    });
}

#[test]
fn a_viewer_without_the_grant_is_refused_before_the_machine_is_read() {
    run(async {
        let real = Real::start().await;
        let viewer = real.mounted.auth.token("viewer", PresetName::Viewer).await;
        let refused = real.mounted.read(&viewer).await;
        assert_eq!(refused["error"]["code"], "AUTH_FORBIDDEN", "{refused}");
        real.close().await;
    });
}

#[cfg(target_os = "linux")]
#[test]
fn reads_this_linux_machine_through_the_worker() {
    run(async {
        let real = Real::start().await;
        let token = real.mounted.watcher().await.token;
        let snapshot = real.mounted.read(&token).await["result"].clone();
        assert_eq!(snapshot["memory"]["status"], "available", "{snapshot}");
        for disk in snapshot["storage"].as_array().unwrap() {
            assert_eq!(disk["measurement"]["status"], "available", "{disk}");
        }
        // The first CPU sample has no interval yet: never a fabricated zero.
        assert_ne!(snapshot["cpu"]["status"], "available");
        real.close().await;
    });
}

// ---------------------------------------------------------------- host readings alone

/// A daemon that is given fixture readings and no other operator source.
async fn host_only() -> (Mounted, Rc<HostReadings>) {
    let identity = create_daemon_identity(WORKSPACE);
    let readings = HostReadings::of(&identity);
    let mounted = Mounted::start(identity, Some(readings.clone()), TokenAuth::options).await;
    (mounted, readings)
}

#[test]
fn host_readings_alone_are_discovered_only_with_the_grant() {
    run(async {
        let (h, readings) = host_only().await;
        let viewer = h.auth.token("viewer", PresetName::Viewer).await;
        let owner = h.auth.token("owner", PresetName::Owner).await;
        let watcher = h.watcher().await.token;
        for (token, granted) in [
            (&viewer, &[DISCOVER][..]),
            (&owner, &[OPERATOR_HOST_RESOURCES_METHOD, DISCOVER]),
            (&watcher, &[OPERATOR_HOST_RESOURCES_METHOD, DISCOVER]),
        ] {
            let hello = h.hello(Some(token)).await;
            // No command and no other read: only what the readings bring.
            assert_eq!(hello["capabilities"], json!(granted));
            let named = |method: &&Json| method.as_str().unwrap().starts_with("operator.");
            let methods = hello["methods"].as_array().unwrap();
            assert_eq!(methods.iter().filter(named).collect::<Vec<_>>(), granted);
            // Those that take the reader's protocol, as far as the caller may call them (#1819).
            let readings = &granted[..granted.len() - 1];
            assert_eq!(hello["hostReadingMethods"], json!(readings));

            let discovery = h.call(token, DISCOVER, json!({})).await;
            assert_eq!(discovery["ok"], true, "{discovery}");
            let discovery = &discovery["result"];
            assert_eq!(discovery["target"], h.target);
            assert_eq!(discovery["collections"], json!([]));
            let operations = discovery["allOperations"].as_array().unwrap();
            assert_eq!(operations.iter().filter(named).collect::<Vec<_>>(), granted);
            let listed = (!readings.is_empty()).then(|| json!(readings));
            assert_eq!(discovery.get("hostReadingMethods"), listed.as_ref());
            // The pages of a daemon's work need that daemon's sources.
            let page = json!({ "target": h.target, "collection": "runs" });
            let refused = h.call(token, "operator.page", page).await;
            assert_eq!(refused["error"]["code"], "PROTOCOL_METHOD", "{refused}");
        }
        assert_eq!(readings.collected(), 0);
        h.close().await;
    });
}

#[test]
fn nothing_is_mounted_from_a_declaration_alone_or_without_credentials() {
    run(async {
        let declared = Mounted::start(create_daemon_identity(WORKSPACE), None, TokenAuth::options).await;
        let token = declared.watcher().await.token;
        let identity = create_daemon_identity(WORKSPACE);
        let readings = HostReadings::of(&identity);
        let open = Mounted::start(identity, Some(readings.clone()), |_| loopback()).await;
        for hello in [declared.hello(Some(&token)).await, open.hello(None).await] {
            assert!(hello["methods"].is_array(), "{hello}");
            assert!(!hello.to_string().contains("operator."), "{hello}");
        }
        assert_eq!(readings.collected(), 0);
        declared.close().await;
        open.close().await;
    });
}

#[test]
fn a_caller_who_may_not_read_is_refused_before_its_params_are_and_before_the_machine_is_read() {
    run(async {
        let (h, readings) = host_only().await;
        let gone = h.watcher().await;
        h.auth.credentials.revoke(&gone.credential.id).await.unwrap();
        let viewer = h.auth.token("viewer", PresetName::Viewer).await;
        for (token, status, code) in [
            (None, 401, "AUTH_REQUIRED"),
            (Some("bad-token"), 401, "AUTH_INVALID"),
            (Some(&*gone.token), 401, "AUTH_INVALID"),
            (Some(&*viewer), 200, "AUTH_FORBIDDEN"),
        ] {
            let invalid = json!({ "invalid": "SECRET" });
            let refused = rpc(&h.daemon, token, OPERATOR_HOST_RESOURCES_METHOD, invalid).await;
            assert_eq!(refused.status, status);
            let refused = refused.json();
            assert_eq!(refused["error"]["code"], code);
            assert!(!refused.to_string().contains("SECRET"), "{refused}");
        }
        assert_eq!(readings.collected(), 0);
        h.close().await;
    });
}
