//! The admission index: its records outlive a service, and one reconcile runs at a time for each admission.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::OrreryError;
use orrery_js::json::{self, json};
use orrery_plan::{Admission, AdmissionStore, FileAdmissionStore, MemoryAdmissionStore, with_admission_lock};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use tokio::time::sleep;

fn admission(id: &str) -> Admission {
    json::from_value(json!({
        "id": id,
        "requestId": "req_1",
        "workspaceId": "w",
        "principalId": "p",
        "workflowId": "wf",
        "workflowVersion": "1",
        "workflowRevision": "r",
        "generationId": "g",
        "createdAt": "2026-01-01T00:00:00.000Z",
        "correlationVersion": 2,
        "state": "prepared",
    }))
    .expect("an admission")
}

/// Two reconciles of one admission through `a` and `b`, and one of another in between.
async fn takes_turns(a: Rc<dyn AdmissionStore>, b: Rc<dyn AdmissionStore>) {
    let log = Rc::new(RefCell::new(Vec::new()));
    let busy = Rc::new(Cell::new(false));
    let work = |store: Rc<dyn AdmissionStore>, id: &'static str, name: &'static str| {
        let (log, busy) = (log.clone(), busy.clone());
        async move {
            with_admission_lock(&*store, id, async || {
                if id == "one/../1" {
                    assert!(!busy.replace(true), "two at once");
                    sleep(Duration::from_millis(20)).await;
                    busy.set(false);
                }
                log.borrow_mut().push(name);
                Ok(name.len())
            })
            .await
        }
    };
    let (first, second, other) = futures_util::join!(
        work(a.clone(), "one/../1", "first"),
        work(b, "one/../1", "second"),
        work(a.clone(), "2", "other"),
    );
    assert_eq!((first.unwrap(), second.unwrap(), other.unwrap()), (5, 6, 5));
    assert_eq!(log.borrow()[0], "other");
    // What the work says went wrong is what the caller hears, and the lock is free again.
    let failed: Result<(), OrreryError> =
        with_admission_lock(&*a, "one/../1", async || Err(OrreryError::plain("no such workflow"))).await;
    assert_eq!(failed.unwrap_err().message(), "no such workflow");
    with_admission_lock(&*a, "one/../1", async || Ok(())).await.unwrap();
}

#[test]
fn two_services_take_turns_over_one_admission_and_keep_its_record() {
    local(async {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path().to_str().expect("a path that is text");
        let store = || Rc::new(FileAdmissionStore::new(dir));
        takes_turns(store(), store()).await;
        store().records().put(admission("adm_1")).await.unwrap();
        assert_eq!(store().records().list().await.unwrap(), [admission("adm_1")]);
        // A damaged record is refused, never read as something else.
        let file = folder.path().join("request-admissions.json");
        let text = std::fs::read_to_string(&file).unwrap().replace("prepared", "lost");
        std::fs::write(&file, text).unwrap();
        store().records().list().await.unwrap_err();
    });
}

#[test]
fn a_lock_that_cannot_be_taken_says_so_and_nothing_of_the_store() {
    local(async {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("request-admission-locks"), "in the way").unwrap();
        let store = FileAdmissionStore::new(folder.path().to_str().expect("a path that is text"));
        let ran = Cell::new(false);
        let refused = with_admission_lock(&store, "1", async || {
            ran.set(true);
            Ok(())
        });
        let error = refused.await.unwrap_err();
        assert_eq!(error.code().as_str(), "STORE_WRITE");
        assert_eq!(error.message(), "Request admission lock is unavailable");
        assert!(!ran.get());
    });
}

#[test]
fn the_memory_store_takes_turns_too() {
    local(async {
        let store = Rc::new(MemoryAdmissionStore::default());
        takes_turns(store.clone(), store.clone()).await;
        store.records().put(admission("adm_1")).await.unwrap();
        assert_eq!(store.records().get("adm_1").await.unwrap(), Some(admission("adm_1")));
    });
}
