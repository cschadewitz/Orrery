//! Which runs belong to an eval trial (#2465, incubating flag `evals`). A trial is a real run, and a
//! suite can start a hundred of them, so every store-wide list, count and search leaves them out
//! unless the caller asks (`evalTrials`) or names the run. The run's own `run.created` says which it
//! is, and that never changes. From packages/daemon/src/eval-trials.ts.

use std::cell::RefCell;
use std::collections::HashMap;

use orrery_base::Result;
use orrery_model::OrreryEventPayload;
use orrery_protocol::EvalTrialsFilter;
use orrery_store::{EventRange, EventStore};

/// Reads one event. `None` when it cannot be told: the run has no log yet, or the store refuses
/// to open it (a protected store does, for a run from before the protection).
async fn read_mark(events: &dyn EventStore, run_id: &str) -> Result<Option<bool>> {
    let first = EventRange {
        limit: Some(1),
        ..EventRange::default()
    };
    match events.read_range(run_id, first).await {
        Ok(first) => Ok(first.first().and_then(|first| match &first.payload {
            OrreryEventPayload::RunCreated(created) => Some(created.eval_trial.is_some()),
            _ => None,
        })),
        Err(error) if error.is_orrery() => Ok(None),
        Err(error) => Err(error),
    }
}

/// A run that cannot be told is not taken for a trial. One unreadable log must not fail a list of the
/// whole store, and what reads the run next gives its own answer.
pub async fn is_eval_trial(events: &dyn EventStore, run_id: &str) -> Result<bool> {
    Ok(read_mark(events, run_id).await?.unwrap_or(false))
}

/// [`is_eval_trial`], read once per run. A run that could not be told is read again.
#[derive(Default)]
pub struct EvalTrials {
    known: RefCell<HashMap<String, bool>>,
}

impl EvalTrials {
    /// What a caller that has read the run already found, so its log is not read again for this.
    pub fn learned(&self, run_id: &str, trial: bool) {
        self.known.borrow_mut().insert(run_id.to_owned(), trial);
    }

    pub async fn has(&self, events: &dyn EventStore, run_id: &str) -> Result<bool> {
        let known = self.known.borrow().get(run_id).copied();
        if let Some(known) = known {
            return Ok(known);
        }
        let trial = read_mark(events, run_id).await?;
        if let Some(trial) = trial {
            self.learned(run_id, trial);
        }
        Ok(trial.unwrap_or(false))
    }
}

/// Whether a row passes an `evalTrials` filter.
pub fn passes_trial_filter(filter: EvalTrialsFilter, trial: bool) -> bool {
    match filter {
        EvalTrialsFilter::Include => true,
        EvalTrialsFilter::Only => trial,
        EvalTrialsFilter::Exclude => !trial,
    }
}
