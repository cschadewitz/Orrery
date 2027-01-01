//! The experiment journal (#2466): what an interrupted experiment reopens to, and who may write it.

use std::process::{Command, Stdio};
use std::rc::Rc;

use futures_util::future::join_all;
use orrery_base::{ErrorCode, FakeClock, OrreryError, Result};
use orrery_core::evals::{EvalEventInput, ExperimentRefusal, experiment_refusal, reduce_experiment};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_model::EvalEvent;
use orrery_store::{
    EXPERIMENT_JOURNAL_DIR, ExperimentAppend, ExperimentJournal, ExperimentJournalOptions, JsonlExperimentJournal,
};
use pretty_assertions::assert_eq;

use crate::experiments::{EXPERIMENT, TRIALS, created, evals_on, finished, graded, started};
use crate::support::{TempDir, append, names_in, read, write};

const ONE: &str = TRIALS[0];
const TWO: &str = TRIALS[1];

fn open(dir: &str) -> JsonlExperimentJournal {
    let options = ExperimentJournalOptions {
        clock: Some(Rc::new(FakeClock::default())),
        env: Some(evals_on()),
        ..Default::default()
    };
    JsonlExperimentJournal::new(dir, options)
}

fn file(dir: &TempDir, id: &str) -> String {
    dir.join(&format!("{EXPERIMENT_JOURNAL_DIR}/{id}.jsonl"))
}

fn refusal<T: std::fmt::Debug>(result: Result<T>) -> Option<ExperimentRefusal> {
    experiment_refusal(&result.unwrap_err())
}

async fn write_all(journal: &JsonlExperimentJournal, events: impl IntoIterator<Item = EvalEventInput>) {
    for event in events {
        journal.append(EXPERIMENT, event).await.unwrap();
    }
}

#[tokio::test(flavor = "local")]
async fn answers_the_state_after_each_event_and_a_second_handle_reads_the_same() {
    let dir = TempDir::new();
    let journal = open(dir.path());
    let first = journal.append(EXPERIMENT, created()).await.unwrap();
    assert_eq!(first.state.trials.len(), 2);
    let second = journal.append(EXPERIMENT, started(ONE, "run_1")).await.unwrap();
    assert_eq!(second.state.trials[0].run_id.as_deref(), Some("run_1"));
    write_all(&journal, [finished(ONE), graded(ONE, 1)]).await;
    let last = journal.append(EXPERIMENT, graded(ONE, 2)).await.unwrap().state;
    assert_eq!((last.seq, last.trials[0].round, last.trials[1].round), (4, 2, 0));
    let spent: Vec<_> = last
        .spent
        .iter()
        .map(|cost| (cost.currency.as_str(), cost.amount))
        .collect();
    assert_eq!(spent, [("USD", 0.25)]);

    let again = open(dir.path());
    assert_eq!(again.state(EXPERIMENT).await.unwrap(), Some(last));
    // Grading again kept the first round.
    let types: Vec<_> = again
        .read(EXPERIMENT)
        .await
        .unwrap()
        .iter()
        .map(EvalEvent::r#type)
        .collect();
    assert_eq!(types[types.len() - 2..], ["trial.graded", "trial.graded"]);
    assert_eq!(again.list().await.unwrap(), [EXPERIMENT]);
}

#[tokio::test(flavor = "local")]
async fn refuses_an_event_that_does_not_apply_or_is_not_one_and_writes_nothing() {
    let dir = TempDir::new();
    let journal = open(dir.path());
    write_all(&journal, [created()]).await;
    let before = read(&file(&dir, EXPERIMENT));
    let early = journal.append(EXPERIMENT, finished(ONE)).await;
    assert_eq!(refusal(early), Some(ExperimentRefusal::Trial));
    // An event of the wrong shape cannot be made here, but one can say what the schema refuses.
    let zeroth = EvalEventInput::TrialStarted {
        trial_id: ONE.to_owned(),
        attempt: 0,
        run_id: "run_1".to_owned(),
    };
    let error = journal.append(EXPERIMENT, zeroth).await.unwrap_err();
    assert_eq!(experiment_refusal(&error), Some(ExperimentRefusal::Event));
    assert_eq!(error.detail("issues").unwrap()[0]["path"], "attempt");
    assert_eq!(read(&file(&dir, EXPERIMENT)), before);
}

#[tokio::test(flavor = "local")]
async fn creates_nothing_for_a_read_for_an_experiment_that_does_not_exist_or_for_an_id_that_is_a_path() {
    let dir = TempDir::new();
    let journal = open(dir.path());
    assert_eq!(journal.read(EXPERIMENT).await.unwrap(), []);
    assert_eq!(journal.state(EXPERIMENT).await.unwrap(), None);
    assert_eq!(journal.list().await.unwrap(), [""; 0]);
    let missing = journal.append(EXPERIMENT, started(ONE, "run_1")).await;
    assert_eq!(refusal(missing), Some(ExperimentRefusal::Missing));
    let path = journal.append("../exp", created()).await;
    assert_eq!(refusal(path), Some(ExperimentRefusal::Event));
    assert_eq!(names_in(dir.path()), [""; 0]);
}

#[tokio::test(flavor = "local")]
async fn touches_no_disk_with_the_flag_off() {
    fn off<T>(result: Result<T>) -> bool {
        result.err().is_some_and(|error| error.is(ErrorCode::NotSupported))
    }
    let dir = TempDir::new();
    let options = ExperimentJournalOptions {
        env: Some(Rc::new(|_| None)),
        ..Default::default()
    };
    let journal = JsonlExperimentJournal::new(dir.path(), options);
    assert!(off(journal.append(EXPERIMENT, created()).await));
    assert!(off(journal.read(EXPERIMENT).await));
    assert!(off(journal.state(EXPERIMENT).await));
    assert!(off(journal.list().await));
    assert_eq!(names_in(dir.path()), [""; 0]);
}

#[tokio::test(flavor = "local")]
async fn reopens_cut_off_at_any_byte_to_what_had_been_acknowledged_and_goes_on_from_there() {
    let dir = TempDir::new();
    let journal = open(dir.path());
    write_all(&journal, [created(), started(ONE, "run_1"), finished(ONE)]).await;
    let events = journal.read(EXPERIMENT).await.unwrap();
    let whole = std::fs::read(file(&dir, EXPERIMENT)).unwrap();

    let cut = TempDir::new();
    std::fs::create_dir(cut.join(EXPERIMENT_JOURNAL_DIR)).unwrap();
    let reader = open(cut.path());
    for size in (0..=whole.len()).rev() {
        write(&file(&cut, EXPERIMENT), &whole[..size]);
        let kept = whole[..size].iter().filter(|byte| **byte == b'\n').count();
        let state = reader.state(EXPERIMENT).await.unwrap();
        assert_eq!(state, reduce_experiment(&events[..kept]).unwrap(), "{size} bytes");
    }
    // Created, and never acknowledged.
    assert_eq!(reader.list().await.unwrap(), [""; 0]);

    // Cut inside the last event: the next append takes its place.
    write(&file(&cut, EXPERIMENT), &whole[..whole.len() - 5]);
    write_all(&open(cut.path()), [finished(ONE)]).await;
    assert_eq!(read(&file(&cut, EXPERIMENT)).into_bytes(), whole);
}

#[tokio::test(flavor = "local")]
async fn takes_an_event_again_after_an_append_failed_in_doubt_without_a_second_record() {
    let dir = TempDir::new();
    let journal = open(dir.path());
    write_all(&journal, [created()]).await;
    let first = journal.append(EXPERIMENT, started(ONE, "run_1")).await.unwrap();
    assert!(first.fresh);
    let replayed = ExperimentAppend { fresh: false, ..first };
    let again = journal.append(EXPERIMENT, started(ONE, "run_1")).await.unwrap();
    assert_eq!(again, replayed);
    assert_eq!(journal.append(EXPERIMENT, created()).await.unwrap(), replayed);
    assert_eq!(journal.read(EXPERIMENT).await.unwrap().len(), 2);
}

#[tokio::test(flavor = "local")]
async fn gives_leave_to_launch_a_trials_run_once_however_often_its_start_is_sent() {
    let dir = TempDir::new();
    write_all(&open(dir.path()), [created()]).await;
    // As a runner does: launch on a fresh start, else look for the run by its id.
    let run = async || {
        let sent = open(dir.path())
            .append(EXPERIMENT, started(ONE, "run_1"))
            .await
            .unwrap();
        (sent.state.trials[0].run_id.clone().unwrap(), sent.fresh)
    };
    let mut said = join_all([run(), run(), run()]).await;
    said.push(run().await);
    assert!(said.iter().all(|(id, _)| id == "run_1"));
    assert_eq!(said.iter().filter(|(_, fresh)| *fresh).count(), 1);
}

#[tokio::test(flavor = "local")]
async fn records_every_trial_of_one_process_that_appends_them_at_the_same_time() {
    let dir = TempDir::new();
    let journal = open(dir.path());
    write_all(&journal, [created()]).await;
    let trials = TRIALS.iter().enumerate().map(async |(i, trial)| {
        let events = [started(trial, &format!("run_{i}")), finished(trial), graded(trial, 1)];
        write_all(&journal, events).await;
    });
    join_all(trials).await;
    let state = journal.state(EXPERIMENT).await.unwrap().unwrap();
    let rounds: Vec<_> = state.trials.iter().map(|trial| trial.round).collect();
    assert_eq!((state.seq, rounds), (6, vec![1, 1]));
}

const DIR: &str = "ORRERY_TEST_EXPERIMENT_DIR";
const RUN: &str = "ORRERY_TEST_EXPERIMENT_RUN";

/// A process that starts the first trial and dies: it leaves what it came to beside the store, and
/// the store holds exactly what the append had made durable when it returned.
#[tokio::test(flavor = "local")]
async fn starter() {
    let (Ok(dir), Ok(run)) = (std::env::var(DIR), std::env::var(RUN)) else {
        return;
    };
    let said = match open(&dir).append(EXPERIMENT, started(ONE, &run)).await {
        Ok(_) => "started".to_owned(),
        Err(error) => match experiment_refusal(&error) {
            Some(reason) => reason.as_str().to_owned(),
            None => error.to_string(),
        },
    };
    std::fs::write(format!("{dir}/{run}.said"), said).unwrap();
    std::process::abort();
}

#[tokio::test(flavor = "local")]
async fn lets_one_of_several_processes_start_a_trial_and_keeps_that_start_when_the_process_is_killed() {
    let dir = TempDir::new();
    write_all(&open(dir.path()), [created()]).await;
    let runs = ["run_a", "run_b", "run_c"];
    let starter = format!("{}::starter", module_path!().split_once("::").unwrap().1);
    let children = runs.map(|run| {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", &starter]).env(DIR, dir.path()).env(RUN, run);
        command.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
    });
    for mut child in children {
        let status = child.wait().unwrap();
        // Aborted, not finished: a test that ran to its end exits with 0, and one that failed with 101.
        assert!(!matches!(status.code(), Some(0 | 101)), "{status}");
    }
    let said = runs.map(|run| read(&dir.join(&format!("{run}.said"))));
    let mut sorted = said.clone();
    sorted.sort();
    assert_eq!(sorted, ["started", "trial", "trial"]);
    let state = open(dir.path()).state(EXPERIMENT).await.unwrap().unwrap();
    let winner = runs[said.iter().position(|said| said == "started").unwrap()];
    assert_eq!((state.seq, state.trials[0].attempt), (1, 1));
    assert_eq!(state.trials[0].run_id.as_deref(), Some(winner));
    assert_eq!(state.trials[1].attempt, 0);
}

fn says_nothing_of(error: &OrreryError, text: &str) -> bool {
    !format!("{error:?} {error}").contains(text)
}

#[tokio::test(flavor = "local")]
async fn a_damaged_journal_is_refused_with_its_own_error_unchanged() {
    type Damage = fn(&[&str]) -> String;
    let breakings: [(&str, Damage, &str); 5] = [
        (
            "a line that is not JSON",
            |l| format!("{}\n{{\"v\":hunter2,\n{}\n", l[0], l[2]),
            "not a line of JSON",
        ),
        (
            "an event missing",
            |l| format!("{}\n{}\n", l[0], l[2]),
            "experiment exp_01JF0000000000000000000000, trial.finished: expected seq 1",
        ),
        (
            "an event twice",
            |l| format!("{}\n{}\n{}\n", l[0], l[1], l[1]),
            "experiment exp_01JF0000000000000000000000, trial.started: expected seq 2",
        ),
        (
            "a blank line",
            |l| format!("{}\n\n{}\n", l[0], l[1]),
            "not a line of JSON",
        ),
        (
            "an unknown event",
            |l| format!("{}\n{{\"v\":1,\"type\":\"trial.paused\",\"seq\":1}}\n", l[0]),
            "not an experiment event, at: type",
        ),
    ];
    for (name, damage, problem) in breakings {
        let dir = TempDir::new();
        let journal = open(dir.path());
        let other = new_id(IdPrefix::Experiment);
        journal.append(&other, created()).await.unwrap();
        write_all(&journal, [created(), started(ONE, "run_1"), finished(ONE)]).await;
        let whole = read(&file(&dir, EXPERIMENT));
        let text = damage(&whole.lines().collect::<Vec<_>>());
        write(&file(&dir, EXPERIMENT), &text);

        let error = journal.state(EXPERIMENT).await.unwrap_err();
        assert!(error.is(ErrorCode::ExperimentInvalid), "{name}");
        assert_eq!(experiment_refusal(&error), Some(ExperimentRefusal::Damaged), "{name}");
        assert_eq!(error.detail("experimentId").unwrap(), EXPERIMENT);
        assert_eq!(error.detail("problem").unwrap(), problem, "{name}");
        // Nothing quotes the line, whose text nobody has checked.
        assert!(says_nothing_of(&error, "hunter2"), "{name}");
        let next = journal.append(EXPERIMENT, started(TWO, "run_2")).await;
        assert_eq!(refusal(next), Some(ExperimentRefusal::Damaged), "{name}");
        assert_eq!(read(&file(&dir, EXPERIMENT)), text, "{name}");

        // The other experiment goes on, and both are still listed.
        let goes_on = journal.append(&other, started(ONE, "run_9")).await.unwrap();
        assert_eq!(goes_on.state.seq, 1, "{name}");
        assert_eq!(journal.list().await.unwrap(), [EXPERIMENT, &other], "{name}");
    }
}

#[tokio::test(flavor = "local")]
async fn a_journal_of_another_experiment_and_one_that_is_not_utf_8_are_damaged() {
    let dir = TempDir::new();
    let journal = open(dir.path());
    write_all(&journal, [created()]).await;
    let copy = new_id(IdPrefix::Experiment);
    std::fs::copy(file(&dir, EXPERIMENT), file(&dir, &copy)).unwrap();
    assert_eq!(refusal(journal.state(&copy).await), Some(ExperimentRefusal::Damaged));
    append(&file(&dir, EXPERIMENT), [0x22, 0xff, 0x22, 0x0a]);
    assert_eq!(
        refusal(journal.state(EXPERIMENT).await),
        Some(ExperimentRefusal::Damaged)
    );
}
