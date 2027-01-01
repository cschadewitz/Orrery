//! The experiment journal (#2466, incubating flag `evals`; ADR 0017): one append-only log per
//! experiment, `<store>/evals/<experimentId>.jsonl`, from which an experiment that was interrupted
//! goes on without running, or paying for, a trial twice.
//!
//! An append reads the log, checks the event against it (`ExperimentFold`), writes it and syncs it,
//! all under the log's lock. So of two writers starting one trial, in this process or another, the
//! second is checked against the first one's event and refused, and nothing is acknowledged that a
//! power cut could take back.
//!
//! A final line with no newline is an append that was never acknowledged: reads leave it out and the
//! next append removes it. Any other line that is not the next valid event means the file is damaged.
//! It is refused as `EXPERIMENT_INVALID`, reason `damaged`, and never skipped or repaired, because a
//! skipped `trial.started` would run that trial again. Other experiments are other files.
//!
//! Files on every backend, in a directory an older Orrery never opens, so no store format or SQLite
//! schema changes. With the flag off every call is refused before any I/O; a read never creates the
//! directory.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, Json, Logger, OrreryError, Result, finish, json, node_path, system_clock};
use orrery_core::evals::{EvalEventInput, ExperimentFold, ExperimentRefusal};
use orrery_js::json as js;
use orrery_model::evals::ExperimentState;
use orrery_model::features::{FeatureContext, feature_enabled_in};
use orrery_model::{EVALS_FLAG, EXPERIMENT_ID_SCHEMA, EvalEvent};
use orrery_schema::{Parse as _, ZodError};
use orrery_sys::SysResultExt as _;
use orrery_sys::fs::{self, OpenFlags};

use crate::coordinator_store::ReadEnv;
use crate::files;
use crate::jsonl_log::{JsonlLogDir, LockedJsonlLog, line_of};

/// The directory under a store root that holds experiment journals.
pub const EXPERIMENT_JOURNAL_DIR: &str = "evals";

#[derive(Clone, Default)]
pub struct ExperimentJournalOptions {
    pub clock: Option<Rc<dyn Clock>>,
    pub logger: Option<Rc<dyn Logger>>,
    /// Where the `evals` flag is read from; the process's environment by default.
    pub env: Option<ReadEnv>,
}

/// What an append came to: the state after it, and whether this call recorded the event.
#[derive(Clone, Debug, PartialEq)]
pub struct ExperimentAppend {
    pub state: ExperimentState,
    /// False when the journal already held the event: nothing was written, it was synced. Only a
    /// fresh `trial.started` is leave to launch the trial's run. After one that is not, the run may
    /// exist already, so its writer looks for the run with that id and goes on from what it finds.
    pub fresh: bool,
}

#[async_trait(?Send)]
pub trait ExperimentJournal {
    /// Check `input` against the experiment, append it, and answer once it is on disk. An event that
    /// does not apply is refused with `EXPERIMENT_INVALID` (`experiment_refusal` says why) and nothing
    /// is written. An event the journal already holds is not written again (`fresh: false`), so an
    /// append that failed in doubt can be repeated.
    async fn append(&self, experiment_id: &str, input: EvalEventInput) -> Result<ExperimentAppend>;
    /// Every event in order; none for an experiment never created.
    async fn read(&self, experiment_id: &str) -> Result<Vec<EvalEvent>>;
    /// The journal folded; `None` for an experiment never created.
    async fn state(&self, experiment_id: &str) -> Result<Option<ExperimentState>>;
    /// The ids of the experiments in this store, oldest first, damaged ones included.
    async fn list(&self) -> Result<Vec<String>>;
}

fn refused(experiment_id: &str, reason: ExperimentRefusal, message: &str) -> OrreryError {
    refused_with(experiment_id, reason, message, json!({}))
}

fn refused_with(experiment_id: &str, reason: ExperimentRefusal, message: &str, more: Json) -> OrreryError {
    let mut details = json!({ "reason": reason, "experimentId": experiment_id });
    if let (Some(details), Json::Object(more)) = (details.as_object_mut(), more) {
        details.extend(more);
    }
    let message = format!("experiment {experiment_id}: {message}");
    OrreryError::new(ErrorCode::ExperimentInvalid, message).with_details(details)
}

pub struct JsonlExperimentJournal(Rc<Files>);

struct Files {
    logs: JsonlLogDir,
    clock: Rc<dyn Clock>,
    env: Option<ReadEnv>,
}

impl JsonlExperimentJournal {
    /// Constructing touches nothing on disk; only an append makes the directory.
    pub fn new(dir: &str, options: ExperimentJournalOptions) -> Self {
        JsonlExperimentJournal(Rc::new(Files {
            logs: JsonlLogDir::logged(node_path::join(&[dir, EXPERIMENT_JOURNAL_DIR]), options.logger),
            clock: options.clock.unwrap_or_else(system_clock),
            env: options.env,
        }))
    }
}

impl Files {
    fn enabled(&self) -> Result<()> {
        let read = self.env.as_deref();
        let context = FeatureContext {
            env: read.map(|read| read as &dyn Fn(&str) -> Option<String>),
            ..Default::default()
        };
        if feature_enabled_in(EVALS_FLAG, &context) {
            return Ok(());
        }
        Err(OrreryError::new(
            ErrorCode::NotSupported,
            format!("evals are off (incubating flag `{EVALS_FLAG}`)"),
        ))
    }

    fn check(&self, experiment_id: &str) -> Result<()> {
        self.enabled()?;
        // The id is also a file name, so it has one spelling and is never a path.
        if EXPERIMENT_ID_SCHEMA.accepts(&experiment_id.into()) {
            return Ok(());
        }
        Err(refused(experiment_id, ExperimentRefusal::Event, "not an experiment id"))
    }

    /// `body` as the event at `seq`, in the schema's shape.
    fn event_at(&self, experiment_id: &str, body: &Json, seq: i64) -> Result<EvalEvent> {
        let mut event = body.clone();
        if let Some(event) = event.as_object_mut() {
            event.insert("v".to_owned(), json!(1));
            event.insert("experimentId".to_owned(), json!(experiment_id));
            event.insert("seq".to_owned(), json!(seq));
            event.insert("at".to_owned(), json!(self.clock.iso_now()));
        }
        EvalEvent::parse(&event).map_err(|error| {
            let issues: Vec<Json> = error
                .issues
                .iter()
                .map(|issue| json!({ "path": issue.dotted(), "message": issue.message }))
                .collect();
            refused_with(
                experiment_id,
                ExperimentRefusal::Event,
                "not an experiment event",
                json!({ "issues": issues }),
            )
        })
    }

    async fn append_locked(
        &self,
        experiment_id: &str,
        body: &Json,
        log: LockedJsonlLog<'_>,
    ) -> Result<ExperimentAppend> {
        let Replayed { events, mut fold, end } = replay(experiment_id, &log.bytes)?;
        let event = self.event_at(experiment_id, body, fold.next_seq())?;
        let fresh = !holds(&events, &event);
        if fresh {
            // Refused before anything is written.
            fold.apply(&event)?;
            log.still_held().await?;
            if end < log.bytes.len() {
                log.truncate(end).await?;
            }
            log.append(line_of(&event)).await?;
        }
        log.sync().await?;
        let state = fold.into_state().ok_or_else(|| {
            refused(
                experiment_id,
                ExperimentRefusal::Missing,
                "the experiment is not created",
            )
        })?;
        Ok(ExperimentAppend { state, fresh })
    }

    async fn replayed(&self, experiment_id: &str) -> Result<Replayed> {
        self.check(experiment_id)?;
        let bytes = fs::read_file(self.logs.file(experiment_id)).await.unless("ENOENT")?;
        replay(experiment_id, &bytes.unwrap_or_default())
    }
}

#[async_trait(?Send)]
impl ExperimentJournal for JsonlExperimentJournal {
    async fn append(&self, experiment_id: &str, input: EvalEventInput) -> Result<ExperimentAppend> {
        let files = self.0.clone();
        files.check(experiment_id)?;
        let body = js::to_value(&input);
        // Settled before the lock is taken, because taking it creates the directory and the file.
        if files::stat(&files.logs.file(experiment_id)).await?.is_none() {
            ExperimentFold::new(experiment_id).apply(&files.event_at(experiment_id, &body, 0)?)?;
        }
        let id = experiment_id.to_owned();
        finish(async move {
            let append = async |log: LockedJsonlLog<'_>| files.append_locked(&id, &body, log).await;
            files.logs.with_locked_log(&id, append).await
        })
        .await
    }

    async fn read(&self, experiment_id: &str) -> Result<Vec<EvalEvent>> {
        Ok(self.0.replayed(experiment_id).await?.events)
    }

    async fn state(&self, experiment_id: &str) -> Result<Option<ExperimentState>> {
        Ok(self.0.replayed(experiment_id).await?.fold.into_state())
    }

    async fn list(&self) -> Result<Vec<String>> {
        self.0.enabled()?;
        let logs = &self.0.logs;
        let mut names = fs::readdir(logs.dir()).await.unless("ENOENT")?.unwrap_or_default();
        names.sort();
        let mut ids = Vec::new();
        for id in names.iter().filter_map(|name| name.strip_suffix(".jsonl")) {
            // A file cut off inside its first event is an experiment that was never created.
            if EXPERIMENT_ID_SCHEMA.accepts(&id.into()) && has_whole_line(&logs.file(id)).await? {
                ids.push(id.to_owned());
            }
        }
        Ok(ids)
    }
}

struct Replayed {
    events: Vec<EvalEvent>,
    fold: ExperimentFold,
    /// Where the acknowledged part of the file ends.
    end: usize,
}

fn replay(experiment_id: &str, bytes: &[u8]) -> Result<Replayed> {
    let end = memchr::memrchr(b'\n', bytes).map_or(0, |last| last + 1);
    let mut events = Vec::new();
    let mut fold = ExperimentFold::new(experiment_id);
    for line in bytes[..end].split_inclusive(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        match next_event(&mut fold, line) {
            Ok(event) => events.push(event),
            Err(problem) => {
                let number = events.len() + 1;
                return Err(refused_with(
                    experiment_id,
                    ExperimentRefusal::Damaged,
                    &format!("line {number} of its journal is not the event that belongs there"),
                    json!({ "line": number, "problem": problem }),
                ));
            }
        }
    }
    Ok(Replayed { events, fold, end })
}

/// The event `line` holds, applied to `fold`; or what was wrong with the line, without its text,
/// which a JSON parser quotes when it cannot read it.
fn next_event(fold: &mut ExperimentFold, line: &[u8]) -> Result<EvalEvent, String> {
    let text = std::str::from_utf8(line).map_err(|_| NOT_JSON)?;
    let stored = js::parse(text).map_err(|_| NOT_JSON)?;
    let event = EvalEvent::parse(&stored).map_err(|error| not_an_event(&error))?;
    fold.apply(&event).map_err(|error| error.message().to_owned())?;
    Ok(event)
}

const NOT_JSON: &str = "not a line of JSON";

fn not_an_event(error: &ZodError) -> String {
    let places: Vec<String> = error
        .issues
        .iter()
        .map(|issue| Some(issue.dotted()).filter(|path| !path.is_empty()))
        .map(|path| path.unwrap_or_else(|| "its top level".to_owned()))
        .collect();
    format!("not an experiment event, at: {}", places.join(", "))
}

/// Whether `event` is one of `events`, whichever `seq` and `at` it has there.
fn holds(events: &[EvalEvent], event: &EvalEvent) -> bool {
    let content = |event: &EvalEvent| {
        let mut content = js::to_value(event);
        if let Some(content) = content.as_object_mut() {
            content.shift_remove("seq");
            content.shift_remove("at");
        }
        content
    };
    let mut same_type = events
        .iter()
        .filter(|stored| stored.r#type() == event.r#type())
        .peekable();
    if same_type.peek().is_none() {
        return false;
    }
    let wanted = content(event);
    same_type.any(|stored| content(stored) == wanted)
}

/// Whether a file has a newline in it, reading no further than the first.
async fn has_whole_line(file: &str) -> Result<bool> {
    let handle = fs::open(file, OpenFlags::R).await?;
    loop {
        let chunk = handle.read(64 * 1024, None).await?;
        if chunk.is_empty() {
            return Ok(false);
        }
        if memchr::memchr(b'\n', &chunk).is_some() {
            return Ok(true);
        }
    }
}
