//! Delegation receipts on disk, from the receipt cases of packages/cli/test/delegation-883.test.ts.

use std::process::Command;
use std::rc::Rc;

use orrery_base::json;
use orrery_delegation::receipts::*;
use orrery_js::json::{parse, stringify};
use orrery_sys::fs::sync as fs;
use orrery_sys::os::hostname;
use orrery_testkit::{TempWorkspace, local};

fn binding() -> DelegationBinding {
    DelegationBinding {
        workspace_id: "workspace".to_owned(),
        principal_id: "principal".to_owned(),
        credential_id: "credential".to_owned(),
        workflow_id: "remote-task".to_owned(),
        config_generation: "gen_1".to_owned(),
        enrollment: "enrollment".to_owned(),
        target: "target".to_owned(),
    }
}

fn receipt(parent_run_id: &str, state: DelegationReceiptState) -> DelegationReceipt {
    let delegation_id = format!("{parent_run_id}_step1");
    DelegationReceipt::new(
        0,
        "direct".to_owned(),
        binding(),
        parent_run_id.to_owned(),
        delegation_id.clone(),
        0,
        delegation_key(parent_run_id, &delegation_id, 0),
        state,
        String::new(),
    )
}

fn in_use(
    receipts: &DelegationReceipts,
    profile: &str,
    parent_active: Option<&ParentActive>,
    credential_id: Option<&str>,
) -> usize {
    local(async { receipts.in_use(profile, parent_active, credential_id).await.unwrap() })
}

fn setup() -> (TempWorkspace, DelegationReceipts) {
    let work = TempWorkspace::new();
    let receipts = DelegationReceipts::new(format!("{}/delegations", work.path().display()));
    (work, receipts)
}

fn conflicts<T: std::fmt::Debug>(result: orrery_base::Result<T>) {
    let error = result.unwrap_err();
    assert!(ReceiptConflict::is(&error), "{error}");
}

fn files(receipts: &DelegationReceipts) -> Vec<String> {
    fs::readdir(&receipts.dir).unwrap()
}

#[test]
fn commits_a_receipt_transition_only_over_the_revision_it_read() {
    let (_work, receipts) = setup();
    let base = receipt("run_cas", DelegationReceiptState::CancelPending);
    let first = receipts.create(base.clone()).unwrap();
    conflicts(receipts.create(base));
    // Two sessions read revision 0; the first decision wins, the stale one is refused.
    let newer = receipts
        .write(DelegationReceipt {
            state: DelegationReceiptState::Settled,
            outcome: Some(DelegationReceiptOutcome::NeverAdmitted),
            ..first.clone()
        })
        .unwrap();
    assert_eq!((newer.revision, &newer.instance), (1, &first.instance));
    conflicts(receipts.write(DelegationReceipt {
        remote_run_id: Some("run_x".to_owned()),
        ..first
    }));
    assert_eq!(receipts.read("run_cas", "run_cas_step1").unwrap(), Some(newer));
    // Nothing is left beside the receipt.
    assert_eq!(files(&receipts).len(), 1);
}

#[test]
fn breaks_a_receipt_lock_only_when_its_owner_is_provably_gone() {
    let (_work, receipts) = setup();
    let first = receipts
        .create(receipt("run_lock", DelegationReceiptState::Submitting))
        .unwrap();
    let admitted = DelegationReceipt {
        state: DelegationReceiptState::Admitted,
        remote_run_id: Some("run_a".to_owned()),
        ..first
    };
    let lock = format!("{}/{}.lock", receipts.dir, files(&receipts)[0]);
    // A lock held by a live process is never broken: the writer gives up. So is one of another host.
    let waiting: &[&str] = if cfg!(windows) {
        &["ping", "-n", "60", "127.0.0.1"]
    } else {
        &["sleep", "60"]
    };
    let mut live = Command::new(waiting[0])
        .args(&waiting[1..])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    for owner in [
        json!({ "token": "other", "pid": live.id(), "host": hostname() }),
        json!({ "token": "other", "pid": 999_999_999, "host": "another-host" }),
    ] {
        fs::write_file(&lock, stringify(&owner)).unwrap();
        conflicts(receipts.write(admitted.clone()));
        assert_eq!(parse(&fs::read_text(&lock).unwrap()).unwrap(), owner);
    }
    // One whose process is gone is set aside, and the write goes through.
    live.kill().unwrap();
    live.wait().unwrap();
    let gone = json!({ "token": "gone", "pid": live.id(), "host": hostname() });
    fs::write_file(&lock, stringify(&gone)).unwrap();
    assert_eq!(receipts.write(admitted).unwrap().revision, 1);
    assert_eq!(files(&receipts).len(), 1);
}

#[test]
fn a_reservation_backs_out_to_what_it_replaced() {
    let (_work, receipts) = setup();
    // A first generation leaves nothing.
    let reserved = receipts
        .create(receipt("run_1", DelegationReceiptState::Reserved))
        .unwrap();
    receipts.unreserve(&reserved).unwrap();
    assert_eq!(receipts.read("run_1", "run_1_step1").unwrap(), None);
    conflicts(receipts.unreserve(&reserved));

    // A later one leaves the generation before it, settled as it was.
    let failed = receipts
        .create(DelegationReceipt {
            remote_run_id: Some("run_remote".to_owned()),
            outcome: Some(DelegationReceiptOutcome::Failed),
            ..receipt("run_2", DelegationReceiptState::Settled)
        })
        .unwrap();
    let next = DelegationReceipt {
        generation: 1,
        key: delegation_key("run_2", "run_2_step1", 1),
        state: DelegationReceiptState::Reserved,
        remote_run_id: None,
        outcome: None,
        previous: Some(DelegationReceiptPrevious {
            remote_run_id: failed.remote_run_id.clone(),
            ..DelegationReceiptPrevious::new(0, failed.key.clone(), DelegationReceiptPreviousOutcome::Failed)
        }),
        ..failed.clone()
    };
    receipts.write(next).unwrap();
    // One under way is no reservation, and another remote's is not this enrollment's.
    let submitting = receipts
        .create(receipt("run_3", DelegationReceiptState::Submitting))
        .unwrap();
    let elsewhere = DelegationReceipt {
        profile: "other".to_owned(),
        ..receipt("run_4", DelegationReceiptState::Reserved)
    };
    let elsewhere = receipts.create(elsewhere).unwrap();
    receipts.unreserve_all("direct");
    let back = receipts.read("run_2", "run_2_step1").unwrap().unwrap();
    assert_eq!(
        back,
        DelegationReceipt {
            revision: 2,
            updated_at: back.updated_at.clone(),
            ..failed
        }
    );
    conflicts(receipts.unreserve(&submitting));
    assert_eq!(receipts.read("run_3", "run_3_step1").unwrap(), Some(submitting));
    assert_eq!(receipts.read("run_4", "run_4_step1").unwrap(), Some(elsewhere));
}

#[test]
fn reads_and_moves_on_a_receipt_written_before_instances() {
    let (_work, receipts) = setup();
    let legacy = |receipt: DelegationReceipt| {
        let before = if fs::exists(&receipts.dir) {
            files(&receipts)
        } else {
            Vec::new()
        };
        // Through the API, then with `instance` stripped, exactly as the earlier format wrote it.
        receipts.create(receipt.clone()).unwrap();
        let file = files(&receipts)
            .into_iter()
            .find(|file| !before.contains(file))
            .unwrap();
        let file = format!("{}/{file}", receipts.dir);
        let mut old = parse(&fs::read_text(&file).unwrap()).unwrap();
        old.as_object_mut().unwrap().shift_remove("instance").unwrap();
        old["revision"] = json!(3);
        fs::write_file(&file, stringify(&old)).unwrap();
        receipts
            .read(&receipt.parent_run_id, &receipt.delegation_id)
            .unwrap()
            .unwrap()
    };
    let submitting = legacy(receipt("run_old_s", DelegationReceiptState::Submitting));
    let admitted = legacy(DelegationReceipt {
        remote_run_id: Some("run_remote_old".to_owned()),
        ..receipt("run_old_a", DelegationReceiptState::Admitted)
    });
    legacy(DelegationReceipt {
        remote_run_id: Some("run_remote_done".to_owned()),
        outcome: Some(DelegationReceiptOutcome::Succeeded),
        ..receipt("run_old_d", DelegationReceiptState::Settled)
    });
    assert_eq!(submitting.instance, None);
    assert_eq!(in_use(&receipts, "direct", None, None), 2);
    assert_eq!(in_use(&receipts, "direct", None, Some("credential")), 2);
    assert_eq!(in_use(&receipts, "direct", None, Some("another")), 0);
    assert_eq!(in_use(&receipts, "another", None, None), 0);
    let moved = receipts
        .write(DelegationReceipt {
            state: DelegationReceiptState::Settled,
            outcome: Some(DelegationReceiptOutcome::Succeeded),
            ..admitted.clone()
        })
        .unwrap();
    assert_eq!((moved.revision, moved.state), (4, DelegationReceiptState::Settled));
    assert!(moved.instance.is_some());
    let cancel = |receipt: DelegationReceipt| DelegationReceipt {
        state: DelegationReceiptState::CancelPending,
        ..receipt
    };
    conflicts(receipts.write(cancel(admitted)));
    let pending = receipts.write(cancel(submitting)).unwrap();
    assert!(pending.instance.is_some());
    assert_eq!(receipts.cancel_pending(&binding()), [pending]);
    let another = DelegationBinding {
        enrollment: "again".to_owned(),
        ..binding()
    };
    assert_eq!(receipts.cancel_pending(&another), []);
}

#[test]
fn a_receipt_that_cannot_be_read_refuses_and_counts() {
    let (_work, receipts) = setup();
    assert_eq!(in_use(&receipts, "direct", None, None), 0);
    assert_eq!(receipts.read("run_1", "run_1_step1").unwrap(), None);
    receipts
        .create(receipt("run_1", DelegationReceiptState::Settled))
        .unwrap();
    let file = format!("{}/{}", receipts.dir, files(&receipts)[0]);
    let text = fs::read_text(&file).unwrap();
    // Another delegation's receipt under this one's name.
    fs::write_file(&file, text.replace("run_1_step1", "run_1_step2")).unwrap();
    let error = receipts.read("run_1", "run_1_step1").unwrap_err();
    assert_eq!(error.message(), "delegation receipt does not match its delegation");
    for text in ["{", "{}"] {
        fs::write_file(&file, text).unwrap();
        assert!(receipts.read("run_1", "run_1_step1").is_err());
        assert_eq!(in_use(&receipts, "another", None, None), 1);
        assert_eq!(receipts.cancel_pending(&binding()), []);
    }
}

#[test]
fn counts_only_the_delegations_of_parents_that_still_go_on_and_any_it_cannot_read() {
    use DelegationReceiptState as State;
    let (_work, receipts) = setup();
    let admitted = |run: &str, state| {
        let made = DelegationReceipt {
            remote_run_id: Some(format!("remote_{run}")),
            outcome: (state == State::Settled).then_some(DelegationReceiptOutcome::Succeeded),
            ..receipt(run, state)
        };
        receipts.create(made).unwrap()
    };
    admitted("run_a", State::Admitted);
    admitted("run_b", State::CancelPending);
    let settled = admitted("run_c", State::Settled);
    let active: ParentActive = Rc::new(|run| {
        let active = run == "run_a";
        Box::pin(async move { Ok(active) })
    });
    let ended: ParentActive = Rc::new(|_| Box::pin(async { Ok(false) }));
    assert_eq!(in_use(&receipts, "direct", None, None), 2);
    assert_eq!(in_use(&receipts, "direct", Some(&active), None), 1);
    assert_eq!(in_use(&receipts, "direct", Some(&ended), None), 0);
    assert_eq!(in_use(&receipts, "direct", Some(&active), Some("another")), 0);
    assert_eq!(in_use(&receipts, "another", None, None), 0);
    // A settled file that is replaced is read again.
    let again = DelegationReceipt {
        state: State::Admitted,
        outcome: None,
        ..settled
    };
    receipts.write(again).unwrap();
    assert_eq!(in_use(&receipts, "direct", None, None), 3);
    fs::write_file(format!("{}/torn.json", receipts.dir), "{").unwrap();
    assert_eq!(in_use(&receipts, "direct", Some(&ended), None), 1);
}
