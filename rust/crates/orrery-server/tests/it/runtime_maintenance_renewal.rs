//! A bounded keeper release is not proof that its owned renewal write has settled. From
//! packages/daemon/test/runtime-maintenance-renewal.test.ts.

use std::rc::Rc;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{Clock, Result, Work, json, node_path};
use orrery_engine::orchestrator::RunLeaseOptions;
use orrery_js::uri;
use orrery_model::{OrreryEventPayload, RunStatus};
use orrery_protocol::RuntimeActivityReason;
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_store::{EventStore, Lease, LeaseRequest, LeaseStore};
use orrery_sys::fs::faults;
use tokio::sync::watch;

use super::runtime_fixture::{Options, runtime_fixture};
use super::support::run;
use super::watched_stores::Held;

/// The leases on disk. The interpreter is held after its last write, outside the mutation lock, and the
/// test hears when the renewal it holds has ended.
struct Leases {
    own: Rc<dyn LeaseStore>,
    events: Rc<dyn EventStore>,
    executed: Held,
    /// Entered by the write of the renewal, and finished by the renewal.
    renewal: Held,
}

#[async_trait(?Send)]
impl LeaseStore for Leases {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.own.clock()
    }
    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.own.with_ownership(lease, write).await?;
        let run_id = lease.resource.strip_prefix("run:").unwrap();
        let log = self.events.read(run_id).await?;
        if matches!(
            log.last().map(|event| &event.payload),
            Some(OrreryEventPayload::RunCompleted(_))
        ) {
            self.executed.entered.release();
            self.executed.finish.passed().await;
        }
        Ok(())
    }
    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        self.own.acquire(request).await
    }
    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        let renewed = self.own.renew(lease).await;
        if self.renewal.entered.is_released() {
            self.renewal.finish.release();
        }
        renewed
    }
    async fn release(&self, lease: &Lease) -> Result<()> {
        self.own.release(lease).await
    }
    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.own.get(resource).await
    }
    async fn list(&self) -> Result<Vec<Lease>> {
        self.own.list().await
    }
    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.own.force_release(resource).await
    }
}

/// Holds the next replacement of `file` on the thread that makes it. Dropping the sender lets it go too, so
/// a failed test does not wait for it.
fn hold_replacement(file: &str) -> (faults::Guard, watch::Receiver<bool>, mpsc::Sender<()>) {
    let (entered, renewing) = watch::channel(false);
    let (finish, finished) = mpsc::channel();
    let finished = Mutex::new(Some(finished));
    let file = file.to_owned();
    let guard = faults::on(move |call| {
        if call.syscall == "rename" && call.dest == Some(&*file) {
            let finished = finished.lock().unwrap().take();
            if let Some(finished) = finished {
                entered.send_replace(true);
                finished.recv().ok();
            }
        }
        None
    });
    (guard, renewing, finish)
}

async fn a_post_ttl_renewal_blocks_until_it_settles(close: bool) {
    let (executed, renewal) = (Held::default(), Held::default());
    let (held, renewed) = (executed.clone(), renewal.clone());
    let f = runtime_fixture(Options {
        // The TypeScript test has fake time and 20 ms. Here the lease must outlive the pauses of a busy
        // machine until the renewal is held.
        lease: RunLeaseOptions {
            ttl_ms: Some(5000),
            renew_ms: Some(20),
            holder: None,
        },
        stores: Some(Box::new(move |stores| {
            stores.leases = Rc::new(Leases {
                own: stores.leases.clone(),
                events: stores.events.clone(),
                executed: held,
                renewal: renewed,
            });
        })),
        ..Options::default()
    })
    .await;
    let flow = StartRunOptions {
        workflow_id: Some("flow".to_owned()),
        ..StartRunOptions::default()
    };
    let run_id = f.engine.start_run(flow, None).await.unwrap();
    let name = uri::encode_component(&format!("run:{run_id}"));
    let file = node_path::join(&[&f.app.store_dir, "leases", &format!("{name}.json")]);
    let lock = format!("{file}.mutation.lock");
    let running = {
        let (engine, run_id) = (f.engine.clone(), run_id.clone());
        orrery_base::spawn(async move { engine.run(&run_id).await })
    };
    // Hold only after real interpreter writes are complete and outside its mutation fence.
    executed.entered.passed().await;
    let (_guard, mut renewing, finish_renewal) = hold_replacement(&file);
    // Without a limit a lease that ran out before would leave the test waiting for ever.
    let held = tokio::time::timeout(Duration::from_secs(30), renewing.wait_for(|held| *held));
    assert!(held.await.expect("a renewal").is_ok());
    renewal.entered.release();
    let before = std::fs::read_to_string(&file).unwrap();
    assert!(std::fs::metadata(&lock).unwrap().is_dir());
    executed.finish.release();
    let ended = running.await.unwrap().unwrap();
    assert_eq!(ended.run.status, RunStatus::Completed);
    assert_eq!(f.app.orchestrator.attached_execution_count(), 0);
    assert_eq!(f.runtime.origin_count(), 0);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    // The original bug returned held and nothing active while this real store mutation was owned.
    let blocked = f.prepare().await;
    assert_eq!(blocked["ok"], json!(true), "{blocked:?}");
    assert_eq!(blocked["result"]["outcome"], json!("blocked"));
    assert_eq!(blocked["result"]["active"], json!(["renewal"]));
    if close {
        f.daemon.close().await.unwrap();
        assert!(std::fs::metadata(&lock).unwrap().is_dir());
        assert!(f.active().contains(&RuntimeActivityReason::Renewal));
    }
    finish_renewal.send(()).unwrap();
    renewal.finish.passed().await;
    orrery_testkit::settle().await;
    assert_ne!(std::fs::read_to_string(&file).unwrap(), before);
    let gone = std::fs::metadata(&lock).unwrap_err();
    assert_eq!(gone.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(f.active(), [] as [RuntimeActivityReason; 0]);
    if !close {
        let held = f.prepare().await;
        assert_eq!(held["ok"], json!(true), "{held:?}");
        assert_eq!(held["result"]["outcome"], json!("held"));
        assert_eq!(held["result"]["active"], json!([]));
        let resumed = f.resume().await;
        assert_eq!(resumed["ok"], json!(true), "{resumed:?}");
        assert_eq!(resumed["result"]["outcome"], json!("released"));
    }
    f.close().await;
}

#[test]
fn keeps_idle_blocked_until_a_post_ttl_renewal_settles() {
    run(a_post_ttl_renewal_blocks_until_it_settles(false));
}

#[test]
fn a_post_ttl_renewal_does_not_extend_shutdown() {
    run(a_post_ttl_renewal_blocks_until_it_settles(true));
}
