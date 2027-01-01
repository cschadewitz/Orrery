//! What a run's log says about files (#2544): the ones it recorded, the paths its agents' file tools
//! wrote, and the folder each step's agent worked in. Kept for the runs asked about last and brought up
//! to date with the new events only, so a page of a long run does not read its log again.
//! From packages/daemon/src/files/list/run-log.ts.
//!
//! A path counts as written when the call that names it is of a kind that writes (`edit`, `create`)
//! and says it completed. That is the agent's word. Whether there is such a file is looked at later.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::Result;
use orrery_model::{OrreryEvent, OrreryEventPayload};
use orrery_run::orchestrator::OrchestratorControl;
use orrery_store::{EventRange, EventTest};
use tokio::sync::Mutex;

use crate::files::run_files::{FoundFile, files_of_event};

/// Where a step's agent worked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkedIn {
    pub host_id: String,
    pub cwd: String,
}

#[derive(Clone, Debug)]
pub struct RunLog {
    /// The last event this knows.
    pub through: i64,
    /// Oldest first.
    pub recorded: Vec<FoundFile>,
    /// By step and path as the tool named it, the last event that said so.
    pub written: IndexMap<(String, String), i64>,
    /// By step.
    pub folders: IndexMap<String, WorkedIn>,
    /// Some files were not kept.
    pub full: bool,
}

impl Default for RunLog {
    fn default() -> Self {
        RunLog {
            through: -1,
            recorded: Vec::new(),
            written: IndexMap::new(),
            folders: IndexMap::new(),
            full: false,
        }
    }
}

/// The step and the id of a tool call.
type Call = (String, String);

/// What is known of a call that is not over.
#[derive(Clone, Default)]
struct ToolUpdate {
    kind: Option<String>,
    status: Option<String>,
    locations: Option<Vec<String>>,
}

/// The most files kept for one run, and the most runs kept.
pub const MAX_FILES: usize = 20_000;
const MAX_RUNS: usize = 8;

#[derive(Default)]
struct Kept {
    log: Rc<RunLog>,
    open: HashMap<Call, ToolUpdate>,
}

pub struct RunLogs {
    orc: Rc<dyn OrchestratorControl>,
    /// The run asked about last is the last.
    kept: RefCell<IndexMap<String, Rc<Mutex<Kept>>>>,
}

impl RunLogs {
    pub fn new(orc: Rc<dyn OrchestratorControl>) -> Self {
        RunLogs {
            orc,
            kept: RefCell::default(),
        }
    }

    /// The log as it is now. What is answered does not change; a later call answers another.
    pub async fn read(&self, run_id: &str) -> Result<Rc<RunLog>> {
        let entry = {
            let mut kept = self.kept.borrow_mut();
            let entry = kept.shift_remove(run_id).unwrap_or_default();
            kept.insert(run_id.to_owned(), entry.clone());
            while kept.len() > MAX_RUNS {
                kept.shift_remove_index(0);
            }
            entry
        };
        // One at a time: two updates from the same place would count events twice.
        let mut entry = entry.lock().await;
        self.update(run_id, &mut entry).await?;
        Ok(entry.log.clone())
    }

    /// Takes in what came since. Nothing changes before the last read is over.
    async fn update(&self, run_id: &str, Kept { log, open }: &mut Kept) -> Result<()> {
        let events = &self.orc.stores().events;
        let through = events.last_seq(run_id).await?.unwrap_or(-1);
        if through <= log.through {
            return Ok(());
        }
        let news = |types: &[&str], holds: Option<&str>, matches: EventTest| EventRange {
            since: Some(log.through),
            before: Some(through + 1),
            types: Some(types.iter().map(|name| (*name).to_owned()).collect()),
            record_holds: holds.map(str::to_owned),
            matches: Some(matches),
            ..EventRange::default()
        };
        let recorded = Taken::default();
        let opened = Taken::default();
        let tools = Taken::default();

        let (files, folders) = (recorded.clone(), opened.clone());
        let take = taking(move |event| match &event.payload {
            OrreryEventPayload::AgentSessionOpened(session) => {
                let worked_in = WorkedIn {
                    host_id: session.host_id.clone(),
                    cwd: session.cwd.clone(),
                };
                folders.put(event.seq, (session.step_run_id.clone(), worked_in));
            }
            _ => files.put_all(event.seq, files_of_event(event)),
        });
        let range = news(&["artifact.recorded", "agent.session.opened"], None, take);
        events.read_range(run_id, range).await?;

        let files = recorded.clone();
        let take = taking(move |event| files.put_all(event.seq, files_of_event(event)));
        let range = news(&["agent.update"], Some("\"media\""), take);
        events.read_range(run_id, range).await?;

        let calls = tools.clone();
        let take = taking(move |event| {
            let OrreryEventPayload::AgentUpdate(told) = &event.payload else {
                return;
            };
            let update = &told.update;
            let Some(call) = &update.tool_call_id else { return };
            let now = ToolUpdate {
                kind: update.tool_kind.clone(),
                status: update.status.clone(),
                locations: update.locations.clone(),
            };
            calls.put(event.seq, ((told.step_run_id.clone(), call.clone()), now));
        });
        let range = news(&["agent.update"], Some("\"toolCallId\""), take);
        events.read_range(run_id, range).await?;

        // A listing that still reads the last one keeps it as it was.
        let log = Rc::make_mut(log);
        log.through = through;
        log.recorded.extend(recorded.in_order().map(|(_, file)| file));
        if log.recorded.len() > MAX_FILES {
            log.recorded.drain(..log.recorded.len() - MAX_FILES);
            log.full = true;
        }
        log.folders.extend(opened.in_order().map(|(_, opened)| opened));
        for (seq, (call, update)) in tools.in_order() {
            let before = open.remove(&call).unwrap_or_default();
            let now = ToolUpdate {
                kind: update.kind.or(before.kind),
                status: update.status.or(before.status),
                locations: update.locations.or(before.locations),
            };
            let completed = now.status.as_deref() == Some("completed");
            if !completed && now.status.as_deref() != Some("failed") {
                open.insert(call, now);
                continue;
            }
            if !completed || !matches!(now.kind.as_deref(), Some("edit" | "create")) {
                continue;
            }
            for path in now.locations.unwrap_or_default() {
                let key = (call.0.clone(), path);
                if log.written.len() >= MAX_FILES && !log.written.contains_key(&key) {
                    log.full = true;
                } else {
                    log.written.insert(key, seq);
                }
            }
        }
        Ok(())
    }
}

/// What was taken from events, with the event each is of.
struct Taken<T>(Rc<RefCell<Vec<(i64, T)>>>);

impl<T> Default for Taken<T> {
    fn default() -> Self {
        Taken(Rc::default())
    }
}

impl<T> Clone for Taken<T> {
    fn clone(&self) -> Self {
        Taken(self.0.clone())
    }
}

impl<T> Taken<T> {
    fn put(&self, seq: i64, one: T) {
        self.0.borrow_mut().push((seq, one));
    }

    fn put_all(&self, seq: i64, all: Vec<T>) {
        self.0.borrow_mut().extend(all.into_iter().map(|one| (seq, one)));
    }

    /// By event: a store may give the newest first.
    fn in_order(&self) -> impl Iterator<Item = (i64, T)> {
        let mut all = self.0.take();
        all.sort_by_key(|(seq, _)| *seq);
        all.into_iter()
    }
}

/// A test that takes what is wanted of an event and keeps none: agent output is the bulk of a log.
fn taking(from: impl Fn(&OrreryEvent) + 'static) -> EventTest {
    Rc::new(move |event| {
        from(event);
        Ok(false)
    })
}
