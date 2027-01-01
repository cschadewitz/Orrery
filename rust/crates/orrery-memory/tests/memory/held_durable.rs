//! packages/engine/test/memory-held-durable-1941.test.ts: a `memory.admitting` hold is a durable fact
//! of the note. It is a `memory.held` record in the memory journal itself, so `auto` admission honours
//! it whether or not a gate is wired, and with nothing kept beside the journal (the usage file gone or
//! rewritten by an older daemon). Only a person admits a held note: the journal refuses a policy's
//! activation of one. Synthetic: a proposal written straight to a file-backed journal, no hooks run.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, SystemClock, json};
use orrery_core::memory::*;
use orrery_hooks::lifecycle::completion_gates::{MemoryAdmittingGate, MemoryAdmittingVerdict};
use orrery_memory::*;
use orrery_model::*;
use orrery_store::*;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::support::*;

const NOTE: &str = "Use pnpm, not npm.";
const CANARY: &str = "held-durable-canary-1941";
const ENTRY: &str = "mem_held";

fn disk(dir: &TempDir) -> Rc<dyn MemoryJournal> {
    Rc::new(JsonlMemoryJournal::new(
        dir.path().to_str().unwrap(),
        Rc::new(SystemClock),
        None,
    ))
}

/// A service over the file-backed journal in `dir`: a fresh one is a daemon restarted on the same store.
fn over(journal: Rc<dyn MemoryJournal>) -> MemoryService {
    let options = MemoryServiceOptions {
        people: people(OWNER, &[OWNER]),
        ..options(&memory_stores(None))
    };
    MemoryService::new(journal, options).unwrap()
}

/// Two actions of the owner that say the note as worded: what `auto` admits.
fn context() -> MemoryAdmissionContext {
    let evidence = ["ev_1", "ev_2"].map(|id| MemoryEvidence {
        id: id.into(),
        kind: "human.answered".into(),
        origin: MemoryEvidenceOrigin::Person,
        at: "2026-12-10T00:00:00.000Z".into(),
        run_id: None,
        actor: Some(OWNER.into()),
        text: NOTE.into(),
        context: None,
    });
    MemoryAdmissionContext {
        place: place(),
        evidence: evidence.into(),
        owner: MemoryRecordOwner {
            person: OWNER.into(),
            principal: OWNER.into(),
        },
    }
}

/// A store with one proposal `auto` would admit, written as a consolidation writes it.
async fn proposed() -> TempDir {
    let dir = TempDir::new().unwrap();
    let origin = json!({ "kind": "agent", "actor": "keeper", "runId": "run_c" });
    let at = "2026-12-10T00:00:00.000Z";
    let entry = json!({
        "id": ENTRY, "kind": "convention", "owner": { "kind": "user", "principal": OWNER },
        "place": { "kind": "project", "workspace": WORKSPACE }, "text": NOTE,
        "sources": [{ "kind": "event", "ref": "ev_1" }, { "kind": "event", "ref": "ev_2" }],
        "trust": "inferred", "level": "L1", "status": "proposed", "visibility": "private", "validFrom": at,
        "supersedes": [], "copies": [], "origin": origin, "createdAt": at, "updatedAt": at,
    });
    let payload = json!({ "key": "req_c", "entries": [entry], "confirmed": [] });
    let event = json!({ "type": "memory.consolidated", "origin": origin, "payload": payload });
    let event = serde_json::from_value(event).unwrap();
    disk(&dir).append_consolidation(WORKSPACE, event, none()).await.unwrap();
    dir
}

fn gate(gate: &'static str, failure: Option<&'static str>) -> MemoryAdmittingGate {
    Rc::new(move |_| {
        Box::pin(async move {
            MemoryAdmittingVerdict::Hold {
                gate: gate.to_owned(),
                failed: failure.is_some(),
                failure: failure.map(str::to_owned),
            }
        })
    })
}

async fn admit(memory: &MemoryService, run_id: &str, gate: Option<MemoryAdmittingGate>) -> MemoryAdmissionResult {
    let options = MemoryAdmitOptions {
        consolidation_run_id: run_id.to_owned(),
        method: MemoryAdmissionMethodName::Auto,
        gate,
        guard: None,
    };
    memory.admit(&[ENTRY.to_owned()], context(), options).await.unwrap()
}

fn held() -> Vec<MemoryAdmissionHeld> {
    vec![MemoryAdmissionHeld {
        entry_id: ENTRY.into(),
        gate: "review".into(),
        failed: false,
        failure: None,
    }]
}

async fn status(dir: &TempDir) -> MemoryStatus {
    disk(dir).state(WORKSPACE).await.unwrap().entries[ENTRY].status
}

#[test]
fn auto_admits_it_when_nothing_holds_it() {
    local(async {
        let dir = proposed().await;
        let result = admit(&over(disk(&dir)), "run_1", None).await;
        assert_eq!(result.admitted, [ENTRY]);
        assert_eq!(status(&dir).await, MemoryStatus::Active);
    });
}

#[test]
fn a_held_note_stays_proposed_under_auto_when_no_gate_is_wired() {
    local(async {
        let dir = proposed().await;
        let first = over(disk(&dir));
        let result = admit(&first, "run_1", Some(gate("review", None))).await;
        assert_eq!((result.admitted, result.held), (Vec::new(), held()));
        // The gate is no longer wired (the hooks flag off, serve not passing it, a replay): still held.
        let again = admit(&first, "run_2", None).await;
        assert_eq!(again.admitted, Vec::<String>::new());
        let waiting = MemoryWaiting {
            entry_id: ENTRY.into(),
            reason: "held by memory.admitting gate review; a person decides".into(),
        };
        assert_eq!(again.waiting, [waiting]);
        assert_eq!(status(&dir).await, MemoryStatus::Proposed);
    });
}

#[test]
fn a_held_note_is_never_asked_about_again() {
    local(async {
        let dir = proposed().await;
        let memory = over(disk(&dir));
        admit(&memory, "run_1", Some(gate("review", None))).await;
        // A replay of the admission with a gate that now has no objection: the hold stands, unasked.
        let asked = Rc::new(Cell::new(0));
        let count = asked.clone();
        let agrees: MemoryAdmittingGate = Rc::new(move |_| {
            count.set(count.get() + 1);
            Box::pin(async { MemoryAdmittingVerdict::Admit })
        });
        let replayed = admit(&memory, "run_again", Some(agrees)).await;
        assert_eq!(asked.get(), 0);
        assert_eq!((replayed.admitted, replayed.held), (Vec::new(), held()));
        let records = disk(&dir).read(WORKSPACE).await.unwrap();
        let holds = records
            .iter()
            .filter(|event| event.event_type() == MemoryEventType::MemoryHeld);
        assert_eq!(holds.count(), 1);
        // Someone who is not the note's person is shown neither the note nor its hold.
        let other = memory
            .digest(&actor("someone-else"), MemoryDigestPeriod::default())
            .await
            .unwrap();
        assert_eq!((other.waiting.len(), other.held.len()), (0, 0));
    });
}

#[test]
fn stays_proposed_when_nothing_beside_the_journal_can_be_recovered_after_a_restart() {
    local(async {
        let dir = proposed().await;
        admit(&over(disk(&dir)), "run_1", Some(gate("review", None))).await;
        // Everything kept beside the journal is gone: the usage directory, as an older daemon's
        // rewrite or a lost file would leave it. Then a fresh daemon on the store, with no gate.
        let journals = dir.path().join(MEMORY_JOURNAL_DIR);
        let usage = journals.join(MEMORY_USAGE_DIR);
        let _ = std::fs::remove_dir_all(&usage);
        assert!(!usage.exists());
        let restarted = over(disk(&dir));
        let result = admit(&restarted, "run_3", None).await;
        assert_eq!((result.admitted, result.held), (Vec::new(), held()));
        assert_eq!(status(&dir).await, MemoryStatus::Proposed);
        // The digest still says so, from the journal alone.
        let digest = restarted.digest(&owner(), MemoryDigestPeriod::default()).await.unwrap();
        assert_eq!(digest.held.len(), 1);
        let hold = &digest.held[0].hold;
        assert_eq!(
            (digest.held[0].entry_id.as_str(), hold.gate.as_str(), hold.failed),
            (ENTRY, "review", false)
        );
        assert_eq!(hold.failure, None);
        // The record holds the gate's id and fixed codes only.
        let raw = std::fs::read_to_string(journals.join(format!("{WORKSPACE}.jsonl"))).unwrap();
        let mut records = raw.lines().map(|line| orrery_js::json::parse(line).unwrap());
        let record = records.find(|event| event["type"] == "memory.held").unwrap();
        assert_eq!(
            record["payload"],
            json!({ "entryId": ENTRY, "gate": "review", "failed": false })
        );
    });
}

#[test]
fn a_person_can_still_admit_it_a_policy_cannot_even_writing_to_the_journal_directly() {
    local(async {
        let dir = proposed().await;
        let journal = disk(&dir);
        let memory = over(journal.clone());
        admit(&memory, "run_1", Some(gate("hooks", Some("HOOK_GATE_THREW")))).await;
        let policy = json!({
            "type": "memory.activated",
            "origin": { "kind": "policy", "policy": "admission-v1", "runId": "run_4" },
            "payload": { "entryId": ENTRY },
        });
        let refused = journaled(&journal, policy).await.unwrap_err();
        assert!(refused.is(ErrorCode::MemoryInvalid));
        let said = "held by memory.admitting gate hooks; only a person admits it";
        assert!(refused.message().contains(said), "{}", refused.message());
        let accepted = memory.accept(&owner(), ENTRY, None, none()).await.unwrap();
        assert_eq!((accepted.id.as_str(), accepted.status), (ENTRY, MemoryStatus::Active));
        assert_eq!(accepted.trust, MemoryTrust::Confirmed);
        let digest = memory.digest(&owner(), MemoryDigestPeriod::default()).await.unwrap();
        assert_eq!(digest.held, []);
    });
}

#[test]
fn a_hold_that_cannot_be_written_stops_admission_nothing_after_it_is_admitted_unheld() {
    local(async {
        let dir = proposed().await;
        let journal = Journal::over(disk(&dir));
        *journal.before_append.borrow_mut() = Some(Rc::new(|input| {
            let held = input.payload.event_type() == MemoryEventType::MemoryHeld;
            Box::pin(async move {
                match held {
                    true => Err(OrreryError::plain(CANARY)),
                    false => Ok(()),
                }
            })
        }));
        let result = admit(&over(journal), "run_1", Some(gate("review", None))).await;
        assert_eq!(result.admitted, Vec::<String>::new());
        let stopped = result.stopped.clone().unwrap();
        assert!(
            stopped.ends_with("could not be recorded; admission stopped"),
            "{stopped}"
        );
        assert!(!format!("{result:?}").contains(CANARY));
        assert_eq!(status(&dir).await, MemoryStatus::Proposed);
    });
}
