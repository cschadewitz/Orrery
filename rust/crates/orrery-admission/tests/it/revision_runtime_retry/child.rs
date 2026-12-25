//! The other process of this suite, over the test's store directory, from
//! packages/engine/test/revision-runtime-retry-child.ts. It is a second writer, a reader or an observer,
//! and tells the test what it reached.

use std::rc::Rc;

use orrery_admission::revision::input::with_run;
use orrery_base::{ErrorCode, Json, json};
use orrery_js::json::{from_value, to_value};
use orrery_testkit::local;

use crate::support::admission::{Parent, Worker, part, path_of, refused, text};
use crate::support::revision::{Composition, Fixture, Party};

const CHILD: &str = "revision_runtime_retry::child::another_process_takes_part";

pub fn start(f: &Fixture, mode: &str) -> Worker {
    let part = json!({ "mode": mode, "dir": path_of(&f.dir), "command": to_value(&f.command) });
    Worker::start(CHILD, part)
}

#[test]
fn another_process_takes_part() {
    let Some((part, parent)) = part() else { return };
    local(async {
        let party = Party::over(text(&part, "/dir"), Composition::Fenced);
        match text(&part, "/mode") {
            "writer" => write(&party, &part, &parent).await,
            "reader" => read(&party, &parent).await,
            "observer" => observe(&party, &parent).await,
            mode => panic!("unknown mode {mode}"),
        }
    });
}

/// A second writer for the same key: it tells when it starts contending for the run's lease, answers its
/// first submit, then submits again once the test says to.
async fn write(party: &Party, part: &Json, parent: &Rc<Parent>) {
    let command = from_value(part["command"].clone()).unwrap();
    let telling = parent.clone();
    party.spies.acquire.before_next(async move |()| {
        telling.tell("contending", Json::Null);
        Ok(())
    });
    let first = match party.submit_as(&command, "submit").await {
        Ok(answer) => to_value(&answer),
        Err(error) => json!({ "state": "refused", "code": error.code().as_str() }),
    };
    let told = json!({ "first": first, "claimCalls": party.spies.claim.calls() });
    parent.gate("submitted", told).await;
    let answer = party.submit_as(&command, "submit").await.unwrap();
    parent.tell("retried", to_value(&answer));
}

/// A writer-owned transaction that has done its reading and holds its lease until released.
async fn read(party: &Party, parent: &Rc<Parent>) {
    let holding = parent.clone();
    party.spies.release.before_next(async move |_| {
        holding.gate("held", Json::Null).await;
        Ok(())
    });
    let read = async |_| party.runtime.read_boundaries("run").await;
    let boundaries = with_run(&*party.runtime.journal(), "run", read).await.unwrap();
    assert_eq!(boundaries.len(), 1);
}

/// An observational transaction that stays open until released; it ends in `RUN_STATE` because the writer
/// that ran meanwhile changed what it was observing.
async fn observe(party: &Party, parent: &Rc<Parent>) {
    let hold = async |_| {
        parent.gate("ready", Json::Null).await;
        Ok(())
    };
    let observed = with_run(&*party.runtime.read_journal(), "run", hold).await;
    refused(observed, ErrorCode::RunState);
}
