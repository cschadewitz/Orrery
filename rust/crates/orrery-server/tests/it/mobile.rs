//! What a paired phone reads and does, on a running daemon with a token for every caller. The rules
//! behind it are tested without a daemon in orrery-dashboard.

mod commands;
mod facade;
mod files;
mod push;
mod watch;

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::devices::{DeviceFile, DeviceMode, DevicePolicyRecord, DeviceRecord, DeviceRegistry};
use orrery_auth::principal::{DeviceAudience, DeviceBinding, Grant, MobilePermission, ResourceScope, RunScope};
use orrery_base::{Clock as _, Json, Result, SystemClock, iso_from_ms, json};
use orrery_protocol::generated::artifacts::{ArtifactsGetParams, ArtifactsGetResult};
use orrery_protocol::mobile::MobileErrorCode;
use orrery_reads::operator_read_model::ArtifactReads;
use orrery_reads::read_model::ReadModel;
use orrery_server::{DaemonOptions, DevicePush, DevicesSource, OperatorSources};
use orrery_store::{ArtifactStore, Stores};
use tempfile::TempDir;

use crate::auth_device_fence::WORKSPACE;
use crate::phone::Phone;
use crate::security_harness::{Extra, Harness, harness_with};
use crate::support::run;

/// Every workflow's runs, whoever owns them.
pub fn all() -> ResourceScope {
    scope(None, RunScope::All)
}

/// The runs of `workflows`, or of every workflow.
pub fn scope(workflows: Option<&[&str]>, runs: RunScope) -> ResourceScope {
    ResourceScope {
        workflows: match workflows {
            None => Grant::All,
            Some(named) => Grant::Only(named.iter().map(|&id| id.to_owned()).collect()),
        },
        runs,
        plans: None,
    }
}

pub fn read_only() -> DevicePolicyRecord {
    DevicePolicyRecord {
        mode: DeviceMode::ReadOnly,
        artifact_bodies: None,
        launch: None,
    }
}

/// A device as [`World::enroll`] is to leave it.
pub struct Enrolling {
    pub principal: &'static str,
    pub scope: ResourceScope,
    pub policy: DevicePolicyRecord,
    pub ttl_ms: i64,
}

impl Default for Enrolling {
    fn default() -> Self {
        Enrolling {
            principal: "owner",
            scope: all(),
            policy: read_only(),
            ttl_ms: 600_000,
        }
    }
}

pub struct Device {
    pub token: String,
    pub enrollment_id: String,
    pub credential_id: String,
    pub phone: Phone,
}

/// The daemon of `security-harness.ts` with devices and the operator reads, as the mobile suites start it.
pub struct World {
    pub h: Harness,
    pub registry: Rc<DeviceRegistry>,
    pub dir: TempDir,
    enrolled: Cell<u8>,
}

impl World {
    pub async fn start() -> World {
        World::with(None, |_| {}).await
    }

    /// `change` is given the daemon's options last.
    pub async fn with(push: Option<DevicePush>, change: impl FnOnce(&mut DaemonOptions) + 'static) -> World {
        World::over(None, push, change).await
    }

    /// The same over `stores`, or over empty ones in memory.
    pub async fn over(
        stores: Option<Stores>,
        push: Option<DevicePush>,
        change: impl FnOnce(&mut DaemonOptions) + 'static,
    ) -> World {
        let dir = tempfile::Builder::new().prefix("orrery-mobile-").tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let registry = Rc::new(DeviceRegistry::open(dir.path().join("devices.json")).unwrap());
        let devices = DevicesSource {
            registry: registry.clone(),
            push_file: Some(dir.path().join("device-push.json")),
            outbox_file: None,
            push,
        };
        let extra = Extra {
            stores,
            revalidate_ms: Some(25),
            options: Some(Box::new(move |stores: &Stores, reads: &Rc<ReadModel>, options| {
                options.workspace_id = Some(WORKSPACE.to_owned());
                options.devices = Some(devices);
                options.operator = Some(OperatorSources {
                    leases: Some(stores.leases.clone()),
                    artifacts: Some(Rc::new(Artifacts {
                        store: stores.artifacts.clone(),
                        reads: reads.clone(),
                    })),
                    ..OperatorSources::new(stores.events.clone())
                });
                change(options);
            })),
            ..Extra::default()
        };
        World {
            h: harness_with(extra).await,
            registry,
            dir,
            enrolled: Cell::new(0),
        }
    }

    /// A device as pairing leaves it: a `mobile.read` credential and the enrollment that names it.
    pub async fn enroll(&self, enrolling: Enrolling) -> Device {
        self.enrolled.set(self.enrolled.get() + 1);
        let enrollment_id = format!("enrollment-{:04}", self.enrolled.get());
        let phone = Phone::new(self.enrolled.get());
        let Enrolling {
            principal,
            scope,
            policy,
            ttl_ms,
        } = enrolling;
        let options = IssueOptions {
            principal: principal.to_owned(),
            scope: Some(scope.clone()),
            device: Some(DeviceBinding {
                enrollment_id: enrollment_id.clone(),
                audience: DeviceAudience::Mobile,
            }),
            mobile_permissions: Some(vec![MobilePermission::Read]),
            ttl_ms: Some(ttl_ms),
            ..IssueOptions::default()
        };
        let issued = self.h.credentials.issue(options).await.unwrap();
        let now = SystemClock.now();
        let record = DeviceRecord {
            enrollment_id: enrollment_id.clone(),
            principal: principal.to_owned(),
            credential_id: issued.credential.id.clone(),
            device_key: phone.device_key.clone(),
            confirm_key: None,
            label: "phone".to_owned(),
            platform: "ios".to_owned(),
            app_version: "1.0.0".to_owned(),
            scope,
            policy,
            policy_revision: "policy-0001".to_owned(),
            created_at: iso_from_ms(now),
            last_seen_at: Some(iso_from_ms(now)),
            expires_at: iso_from_ms(now + ttl_ms),
            revoked_at: None,
            renewal: None,
            commands: None,
        };
        let added = self.registry.transaction(async |draft: &mut DeviceFile| {
            draft.devices.push(record);
            Ok(())
        });
        added.await.unwrap();
        Device {
            token: issued.token,
            enrollment_id,
            credential_id: issued.credential.id,
            phone,
        }
    }

    /// The envelope that answers `method`, called by `device`.
    pub async fn call(&self, device: &Device, method: &str, params: Json) -> Json {
        self.h.rpc(&device.token, method, params).await
    }

    pub async fn close(&self) {
        self.h.close().await;
    }
}

struct Artifacts {
    store: Rc<dyn ArtifactStore>,
    reads: Rc<ReadModel>,
}

#[async_trait(?Send)]
impl ArtifactReads for Artifacts {
    async fn run(&self, artifact_id: &str) -> Result<Option<String>> {
        let artifact = self.store.get(artifact_id).await?;
        Ok(artifact.map(|artifact| artifact.produced_by.run_id.clone()))
    }

    async fn get(&self, _run_id: &str, artifact_id: &str, max_bytes: i64) -> Result<ArtifactsGetResult> {
        let params = ArtifactsGetParams {
            artifact_id: Some(artifact_id.to_owned()),
            max_bytes,
            run_id: None,
            name: None,
            version: None,
        };
        self.reads.artifacts_get(&params).await
    }
}

/// A failed read, held to the contract: a listed code, its one message, and `{ retryable }`.
#[track_caller]
pub fn assert_fixed_error(reply: &Json, code: MobileErrorCode) {
    let mut error = json!({ "code": code, "message": code.message() });
    if !code.as_str().starts_with("AUTH_") {
        error["details"] = json!({ "retryable": code.retryable() });
    }
    assert_eq!(reply["ok"], json!(false), "{reply}");
    assert_eq!(reply["error"], error);
}

#[test]
fn an_enrolled_phone_reads_its_session_and_a_failed_read_says_only_its_code() {
    run(async {
        let world = World::start().await;
        let device = world.enroll(Enrolling::default()).await;
        let session = world.call(&device, "mobile.session", json!({})).await;
        assert_eq!(
            session["result"]["context"]["enrollmentId"],
            json!(device.enrollment_id),
            "{session}"
        );
        let refused = world.call(&device, "mobile.session", json!({ "secret": 1 })).await;
        assert_fixed_error(&refused, MobileErrorCode::ProtocolMessage);
        assert!(world.h.credentials.revoke(&device.credential_id).await.unwrap());
        let revoked = world.call(&device, "mobile.session", json!({})).await;
        assert_fixed_error(&revoked, MobileErrorCode::AuthInvalid);
        world.close().await;
    });
}
