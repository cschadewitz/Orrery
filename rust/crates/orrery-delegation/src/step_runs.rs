//! Which remote run each attempt of a delegated step followed (#2543, incubating flag `remote-files`): what a
//! file of that attempt is looked for in. From packages/daemon/src/delegation/step-runs.ts.
//!
//! A delegation's receipt ([`crate::receipts`]) says which run it is at now, and a retried step may have started
//! another one since. So every attempt gets a record of its own when it starts to follow a run, beside the
//! receipts in `steps/`, where an older Orrery does not look. It is written once: the same again changes
//! nothing, and another run for the same attempt is refused. It never decides what is sent to run: a record that
//! could not be written costs only the files' view.
//!
//! An attempt from before there were records is found by its receipt, when that has only ever been at one run.
//! When it has been at more, nothing says which one the attempt followed, and none is named.

use orrery_base::{OrreryError, Result, node_path};
use orrery_js::json::{parse, stringify, to_value};
use orrery_schema::Parse as _;
use orrery_sys::crypto;
use orrery_sys::fs::{RmOptions, WriteOptions, sync as fs};

use crate::generated::delegation_step_runs::STEP_RUN_SCHEMA;
pub use crate::generated::delegation_step_runs::StepRun;
use crate::receipts::DelegationReceipts;

/// What is on record of the run a step followed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FoundStepRun {
    Known(StepRun),
    /// The step was delegated, and which run it followed is not recorded.
    Unknown,
}

pub struct StepRuns {
    receipts: DelegationReceipts,
}

impl StepRuns {
    pub fn new(receipts_dir: impl Into<String>) -> Self {
        StepRuns {
            receipts: DelegationReceipts::new(receipts_dir),
        }
    }

    fn folder(&self) -> String {
        node_path::join(&[&self.receipts.dir, "steps"])
    }

    fn file(&self, parent_run_id: &str, step_run_id: &str) -> String {
        let name = crypto::sha256_hex(format!("{parent_run_id}\n{step_run_id}"));
        node_path::join(&[&self.folder(), &format!("{}.json", &name[..40])])
    }

    /// Durable before it returns. An error if this attempt is on record with another run.
    pub fn record(&self, step: &StepRun) -> Result<()> {
        if let Some(known) = self.read(&step.parent_run_id, &step.step_run_id)? {
            if known == *step {
                return Ok(());
            }
            return Err(OrreryError::plain(format!(
                "the attempt is on record with another remote run, {}",
                known.remote_run_id
            )));
        }
        let target = self.file(&step.parent_run_id, &step.step_run_id);
        fs::mkdir_all_mode(self.folder(), 0o700)?;
        let staged = format!("{target}.{}.tmp", crypto::random_uuid());
        let recorded = STEP_RUN_SCHEMA
            .parse(&to_value(step))
            .and_then(|step| {
                let options = WriteOptions {
                    flush: true,
                    ..WriteOptions::new_file(0o600)
                };
                Ok(fs::write_file_with(&staged, stringify(&step), options)?)
            })
            .and_then(|()| Ok(fs::rename(&staged, &target)?));
        if recorded.is_err() {
            fs::rm(&staged, RmOptions::force())?;
        }
        recorded
    }

    fn read(&self, parent_run_id: &str, step_run_id: &str) -> Result<Option<StepRun>> {
        let text = match fs::read_text(self.file(parent_run_id, step_run_id)) {
            Ok(text) => text,
            Err(error) if error.is("ENOENT") => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let step = StepRun::parse(&parse(&text).map_err(OrreryError::foreign)?)?;
        if step.parent_run_id != parent_run_id || step.step_run_id != step_run_id {
            return Err(OrreryError::plain(
                "the record of a delegated step does not match the step",
            ));
        }
        Ok(Some(step))
    }

    /// The run `step_run_id` followed; `None` when it was not delegated. `delegation_id` is the step's first
    /// attempt.
    pub fn find(&self, parent_run_id: &str, step_run_id: &str, delegation_id: &str) -> Result<Option<FoundStepRun>> {
        if let Some(step) = self.read(parent_run_id, step_run_id)? {
            return Ok(Some(FoundStepRun::Known(step)));
        }
        let Some(receipt) = self.receipts.read(parent_run_id, delegation_id)? else {
            return Ok(None);
        };
        let Some(remote_run_id) = receipt.remote_run_id.filter(|_| receipt.generation == 0) else {
            return Ok(Some(FoundStepRun::Unknown));
        };
        Ok(Some(FoundStepRun::Known(StepRun {
            parent_run_id: parent_run_id.to_owned(),
            step_run_id: step_run_id.to_owned(),
            profile: receipt.profile,
            remote_run_id,
            workspace_id: receipt.binding.workspace_id,
            principal_id: receipt.binding.principal_id,
        })))
    }
}
