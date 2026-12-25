//! packages/daemon/src/read-projections.ts
//!
//! The one projection of a daemon's read models onto the bounded rows other devices read (#2005,
//! tracking #2002; shared with the `mobile.*` facade of #472).
//!
//! `orrery_protocol::read_projections` says what a run row, a step row and an attention item are on
//! the wire. This module is the daemon's half: it turns what a caller's own guarded reads returned
//! (`runs.list`, `runs.get`, `inputs.list`, `agents.list`) into those rows. A read facade makes the
//! reads as its caller and hands the results here; it never builds a row itself, so the dashboard
//! and the mobile companion cannot each grow a copy that drifts. The rows carry the dashboard's
//! fields beside the shared ones; a family that does not name them drops them when it validates a
//! row with its own schema.
//!
//! The coordinator workstream adds operator reads this adapter can take its rows from instead
//! (#1882: a status filter on the `runs` collection, `inputs` without a run id, an agents
//! collection). Until they exist the rows come from the read models named above.
//!
//! It is an allowlist in two steps, and both are closed:
//!
//! 1. **What is read of a source** is one of the `*Facts` types. A field a type does not name is
//!    dropped before any code here sees it: a run's variables, its workspace, an error's message
//!    and details, a gate's question, options and context, an artifact, an agent's command. So
//!    nothing in this module can copy one into a row by mistake.
//! 2. **What a row holds** is built field by field and then held to the wire schema.
//!
//! What a row never holds, whatever the source says: launch variables, prompts, agent output, tool
//! arguments, artifact bodies or references, gate questions, options and answer values, paths,
//! configuration, and error text. A failure is its code when that is a machine word and `UNKNOWN`
//! otherwise. Text a person wrote reaches a row in one place, a run's title, and is cut to length
//! and stripped of characters that could reorder or hide it.
//!
//! It makes no read and no authorization decision: both are the caller's, made before the facts
//! arrive here. It uses nothing that serves a request.
//!
//! It also holds the coalescing the families' invalidations share ([`ChangeCoalescer`], #2007): how
//! often a changed row may be announced. That too decides nothing about who is told.

#[cfg(test)]
#[path = "read_projections_test.rs"]
mod tests;

use std::cmp::Ordering;

use indexmap::IndexMap;
use orrery_base::{OrreryError, Result};
use orrery_js::number::{MAX_SAFE_INTEGER, is_safe_integer};
use orrery_js::{date, json, regexp, string};
use orrery_protocol::dashboard::{
    DASHBOARD_AGENT_SCHEMA, DASHBOARD_ATTENTION_ITEM_SCHEMA, DASHBOARD_LIVE_SESSION_SCHEMA, DASHBOARD_RUN_SCHEMA,
    ListCompleteness,
};
use orrery_protocol::{
    AgentHealthState, DashboardAgent, DashboardAgentRef, DashboardAgentSessions, DashboardAttentionItem,
    DashboardLiveSession, DashboardRun, DashboardRunCurrentStep, DashboardRunDelegatedBy, DashboardRunStep,
    DisplayStatus, InputKind, PROJECTION_ID_LENGTH, PROJECTION_MAX_PAGE_SIZE, PROJECTION_NAME_LENGTH,
    PROJECTION_PACKET_BYTES, PROJECTION_SUMMARY_LENGTH, ProjectionAttentionItemEvidence,
    ProjectionAttentionItemLifetime, ProjectionAttentionItemOwner, ProjectionAttentionItemSource,
    ProjectionAttentionItemState, ProjectionCompleteness, ProjectionFailure, ProjectionRunDetailCompleteness,
};
use orrery_schema::Schema;
use serde::Serialize;

pub use crate::generated::read_projections::{
    AgentFacts, AgentSlotFacts, ErrorFacts, InputFacts, InputFactsLiveState, RunDetailFacts, RunFacts,
    RunFactsOperations, StepFacts,
};

/// Which host each agent the caller may read about runs on, by agent id.
pub type AgentHosts = IndexMap<String, String>;

/// Bytes kept back from a packet for its envelope, its context, a cursor and the parts' own framing.
const PACKET_RESERVE_BYTES: i64 = 16 * 1024;

/// The bytes one packet's rows may take together. A facade draws every list of one packet from one
/// budget, so the packet stays within [`PROJECTION_PACKET_BYTES`] however long its ids are.
#[derive(Debug)]
pub struct RowBudget {
    left: i64,
}

impl Default for RowBudget {
    fn default() -> Self {
        Self::of(PROJECTION_PACKET_BYTES - PACKET_RESERVE_BYTES)
    }
}

impl RowBudget {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn of(bytes: i64) -> Self {
        RowBudget { left: bytes }
    }

    /// Whether `row` still fits, and if so that it is now counted.
    pub fn take(&mut self, row: &impl Serialize) -> bool {
        let cost = json::stringify(row).len() as i64 + 1;
        if cost > self.left {
            return false;
        }
        self.left -= cost;
        true
    }
}

struct HeldEntry<T> {
    value: T,
    due: f64,
}

/// What changed, held until it may be announced: the coalescing every read family's invalidations
/// share (#2007; `mobile.invalidated` of #472 is the other user).
///
/// A change is offered under a key (a run, a collection). The first change of a key is due at once;
/// every later one inside `interval_ms` of the last release is merged into one entry, due when the
/// interval ends. So a key is released at most once per interval however fast it changes, and a
/// burst costs two releases: its first change, and the rest together.
///
/// It is bounded and it has no clock: at most `max_keys` keys are held or remembered at a time
/// (`offer` answers `false` past that, and the caller decides what a dropped change costs), and the
/// caller passes the time and asks when the next entry is due, so a test drives it with a number.
pub struct ChangeCoalescer<T> {
    interval_ms: f64,
    max_keys: usize,
    /// Fold a later change of a key into the one already held.
    merge: fn(&mut T, T),
    held: IndexMap<String, HeldEntry<T>>,
    /// When each key was last released, kept only while that still delays its next release.
    released: IndexMap<String, f64>,
}

impl<T> ChangeCoalescer<T> {
    pub fn new(interval_ms: f64, max_keys: usize, merge: fn(&mut T, T)) -> Self {
        ChangeCoalescer {
            interval_ms,
            max_keys,
            merge,
            held: IndexMap::new(),
            released: IndexMap::new(),
        }
    }

    /// Keys held and not yet released.
    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// What is held under `key` and not yet released, if anything.
    pub fn get(&self, key: &str) -> Option<&T> {
        self.held.get(key).map(|entry| &entry.value)
    }

    /// Hold `value` under `key`. `false`: the coalescer is full and the change was not taken.
    pub fn offer(&mut self, key: &str, value: T, now: f64) -> bool {
        if let Some(entry) = self.held.get_mut(key) {
            (self.merge)(&mut entry.value, value);
            return true;
        }
        self.forget(now);
        let last = self.released.get(key).copied();
        if last.is_none() && self.held.len() + self.released.len() >= self.max_keys {
            return false;
        }
        let due = last.map_or(now, |last| now.max(last + self.interval_ms));
        self.held.insert(key.to_owned(), HeldEntry { value, due });
        true
    }

    /// Remove and answer every entry due at `now`, oldest key first. Each key's interval starts again.
    pub fn take(&mut self, now: f64) -> Vec<(String, T)> {
        let mut out = Vec::new();
        for (key, entry) in std::mem::take(&mut self.held) {
            if entry.due > now {
                self.held.insert(key, entry);
                continue;
            }
            // A `Map` keeps the place of a key it already has.
            self.released.insert(key.clone(), now);
            out.push((key, entry.value));
        }
        self.forget(now);
        out
    }

    /// When the earliest held entry is due, or `None` when nothing is held.
    pub fn next_due(&self) -> Option<f64> {
        self.held.values().map(|entry| entry.due).reduce(f64::min)
    }

    /// Drop everything held and remembered.
    pub fn clear(&mut self) {
        self.held.clear();
        self.released.clear();
    }

    /// A release older than the interval delays nothing any more.
    fn forget(&mut self, now: f64) {
        self.released.retain(|_, at| now - *at < self.interval_ms);
    }
}

/// `row` once its wire schema has taken it. One that does not fit is the error of the part that it stands
/// in, not of the whole packet.
fn fits<T: Serialize>(row: T, schema: &Schema) -> Result<T> {
    schema.parse(&json::to_value(&row))?;
    Ok(row)
}

/// An instant as the wire carries it: UTC, from a timestamp a read model wrote.
fn instant(text: &str) -> Result<String> {
    let at = date::parse(text).ok_or_else(|| OrreryError::plain("a read model's timestamp is not an instant"))?;
    Ok(date::to_iso_string(at))
}

fn instant_or_none(text: Option<&str>) -> Result<Option<String>> {
    text.map(instant).transpose()
}

/// A count as the wire carries it: `ProjectionCountSchema`.
fn count(number: f64) -> Result<i64> {
    if is_safe_integer(number) && (0.0..=MAX_SAFE_INTEGER as f64).contains(&number) {
        Ok(number as i64)
    } else {
        Err(OrreryError::plain("a read model's count is not one"))
    }
}

/// Characters that are not part of a title a person can read: C0 and C1 controls, the bidirectional
/// embeddings, overrides and isolates, zero-width characters and the byte-order mark. A title is
/// shown beside other people's rows, so none of these may reorder or hide what follows it.
fn unprintable(char: char) -> bool {
    matches!(char,
        '\u{0000}'..='\u{001f}'
        | '\u{007f}'..='\u{009f}'
        | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{2069}'
        | '\u{feff}')
}

/// A run's public title: one line, without characters that hide or reorder it, cut to length.
pub fn public_title(name: &str) -> String {
    let words = name.split(|char| unprintable(char) || string::is_space(char));
    let clean = words.filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    let mut units = string::units(&clean);
    let length = PROJECTION_SUMMARY_LENGTH as usize;
    if units.len() <= length {
        return clean;
    }
    units.truncate(length);
    // Never half of a surrogate pair at the cut.
    if units.last().is_some_and(|unit| (0xd800..0xdc00).contains(unit)) {
        units.pop();
    }
    string::from_units(&units)
}

/// A failure as a row carries it: the code when it is a machine word, and nothing else of the error.
pub fn failure_of(error: Option<&ErrorFacts>) -> Option<ProjectionFailure> {
    error.map(|error| ProjectionFailure {
        code: if regexp!(r"^[A-Z][A-Z0-9_]{0,79}$").test(&error.code) {
            error.code.clone()
        } else {
            "UNKNOWN".to_owned()
        },
    })
}

/// A short machine word the engine or a workflow wrote (`human-input`, `agent`), or `other`.
fn word(text: &str) -> String {
    let fits = string::len(text) as i64 <= PROJECTION_NAME_LENGTH;
    if fits && regexp!(r"^[a-z][a-zA-Z0-9]*(?:[-.][a-zA-Z0-9]+)*$").test(text) {
        text.to_owned()
    } else {
        "other".to_owned()
    }
}

fn agent_ref(agent_id: &str, hosts: &AgentHosts) -> DashboardAgentRef {
    DashboardAgentRef {
        agent_id: agent_id.to_owned(),
        host_id: hosts.get(agent_id).cloned(),
    }
}

fn step_row(step: &StepFacts, hosts: &AgentHosts) -> Result<DashboardRunStep> {
    let latest = step.finished_at.as_ref().or(step.started_at.as_ref());
    Ok(DashboardRunStep {
        step_run_id: step.id.clone(),
        node_id: step.node_id.clone(),
        status: step.status,
        updated_at: instant(latest.unwrap_or(&step.scheduled_at))?,
        node_type: word(&step.node_type),
        attempt: count(step.attempt)?,
        iteration: step.iteration.map(count).transpose()?,
        agent: step.agent_id.as_deref().map(|id| agent_ref(id, hosts)),
        scheduled_at: instant(&step.scheduled_at)?,
        started_at: instant_or_none(step.started_at.as_deref())?,
        finished_at: instant_or_none(step.finished_at.as_deref())?,
        waiting_on: step.waiting_on.as_deref().map(word),
        failure: failure_of(step.error.as_ref()),
    })
}

/// A step that has not finished: where a run that is still going is now.
fn in_progress(step: &StepFacts) -> bool {
    matches!(
        step.status,
        DisplayStatus::Running | DisplayStatus::Waiting | DisplayStatus::Blocked
    )
}
fn finished(run: &RunFacts) -> bool {
    matches!(
        run.status,
        DisplayStatus::Succeeded | DisplayStatus::Failed | DisplayStatus::Cancelled
    )
}

struct RowParts {
    steps: Vec<DashboardRunStep>,
    completeness: ProjectionCompleteness,
    current_step: Option<DashboardRunCurrentStep>,
}

fn row(run: &RunFacts, position: &RunFactsOperations, parts: RowParts) -> Result<DashboardRun> {
    let row = DashboardRun {
        run_id: run.id.clone(),
        workflow_id: run.workflow_id.clone(),
        status: run.status,
        title: public_title(&run.name),
        updated_at: instant(&position.last_activity_at)?,
        observed_seq: count(position.last_seq)?,
        steps: parts.steps,
        artifacts: vec![],
        detail_completeness: ProjectionRunDetailCompleteness {
            steps: parts.completeness,
            artifacts: ProjectionCompleteness::Omitted,
        },
        created_at: instant(&run.created_at)?,
        started_at: instant_or_none(run.started_at.as_deref())?,
        finished_at: instant_or_none(run.finished_at.as_deref())?,
        current_step: parts.current_step,
        parent_run_id: run.parent_run_id.clone(),
        delegated_by: run.origin.as_ref().map(|origin| DashboardRunDelegatedBy {
            workspace_id: origin.workspace_id.clone(),
            run_id: origin.run_id.clone(),
            step_run_id: origin.step_run_id.clone(),
        }),
        failure: failure_of(run.error.as_ref()),
    };
    fits(row, &DASHBOARD_RUN_SCHEMA)
}

/// A run as a list shows it, or `None` for a row the list read returned without its last event: the
/// run left the read's status filter while the page was taken, and a fresh read of the page would
/// not list it.
///
/// The list read says which agent the run's latest session is on and what the run waits on, not
/// which step that is, so `current_step` names no step here and `steps` are `omitted`.
pub fn run_row(run: &RunFacts, hosts: &AgentHosts) -> Result<Option<DashboardRun>> {
    let Some(operations) = &run.operations else {
        return Ok(None);
    };
    let nowhere = finished(run) || (run.agent_id.is_none() && run.waiting_on.is_none());
    let current_step = if nowhere {
        None
    } else {
        Some(DashboardRunCurrentStep {
            step_run_id: None,
            node_id: None,
            agent: run.agent_id.as_deref().map(|id| agent_ref(id, hosts)),
            waiting_on: run.waiting_on.as_deref().map(word),
            waiting_since: instant_or_none(run.waiting_since.as_deref())?,
        })
    };
    let parts = RowParts {
        steps: vec![],
        completeness: ProjectionCompleteness::Omitted,
        current_step,
    };
    row(run, operations, parts).map(Some)
}

/// A run with its steps, in scheduling order. A run with more attempts than a list holds, or than
/// `budget` has room for, keeps the latest ones and says `truncated`. `None` when the read could not
/// say what the run's last event is (one was appended while it was taken).
pub fn run_detail(detail: &RunDetailFacts, hosts: &AgentHosts, budget: &mut RowBudget) -> Result<Option<DashboardRun>> {
    let run = &detail.run;
    let Some(operations) = &run.operations else {
        return Ok(None);
    };
    let mut kept = Vec::new();
    for step in detail.steps.iter().rev() {
        if kept.len() as i64 == PROJECTION_MAX_PAGE_SIZE {
            break;
        }
        let row = step_row(step, hosts)?;
        if !budget.take(&row) {
            break;
        }
        kept.push(row);
    }
    // The latest attempt that has not finished is where the run is. A finished run is nowhere.
    let at = if finished(run) {
        None
    } else {
        detail.steps.iter().rfind(|step| in_progress(step))
    };
    let current_step = if finished(run) || (at.is_none() && run.waiting_on.is_none()) {
        None
    } else {
        Some(DashboardRunCurrentStep {
            step_run_id: at.map(|step| step.id.clone()),
            node_id: at.map(|step| step.node_id.clone()),
            agent: at
                .and_then(|step| step.agent_id.as_deref())
                .map(|id| agent_ref(id, hosts)),
            waiting_on: run.waiting_on.as_deref().map(word),
            waiting_since: instant_or_none(run.waiting_since.as_deref())?,
        })
    };
    kept.reverse();
    let completeness = if kept.len() == detail.steps.len() {
        ProjectionCompleteness::Complete
    } else {
        ProjectionCompleteness::Truncated
    };
    let parts = RowParts {
        steps: kept,
        completeness,
        current_step,
    };
    row(run, operations, parts).map(Some)
}

fn omitted_evidence() -> ProjectionAttentionItemEvidence {
    ProjectionAttentionItemEvidence {
        completeness: ProjectionCompleteness::Omitted,
        artifact_ids: vec![],
    }
}

/// An open ask as an attention item. A workflow gate is recorded in the run's log (`durable`) and
/// can be answered whenever a person gets to it. A permission ask or an agent's question is held
/// open with the agent's turn (`live`): it is `expired` once the run's lease has lapsed, and its
/// `owner` is `unavailable` when no process here holds the turn. Neither the question nor an option
/// is read, so `summary` is the run's title.
pub fn attention_input(input: &InputFacts) -> Result<DashboardAttentionItem> {
    use InputFactsLiveState as Live;
    let live = input.live.as_ref().map(|live| live.state);
    let row = DashboardAttentionItem {
        source: match input.kind {
            InputKind::Permission => ProjectionAttentionItemSource::Permission,
            _ => ProjectionAttentionItemSource::Gate,
        },
        run_id: input.run_id.clone(),
        step_run_id: Some(input.step_run_id.clone()),
        request_id: Some(input.id.clone()),
        lifetime: match live {
            None => ProjectionAttentionItemLifetime::Durable,
            Some(_) => ProjectionAttentionItemLifetime::Live,
        },
        state: match live {
            Some(Live::Expired) => ProjectionAttentionItemState::Expired,
            _ => ProjectionAttentionItemState::Pending,
        },
        summary: public_title(&input.run_name),
        opened_at: instant(&input.requested_at)?,
        owner: match live {
            None | Some(Live::Pending | Live::Accepting) => ProjectionAttentionItemOwner::Available,
            Some(Live::Expired | Live::OwnerUnavailable) => ProjectionAttentionItemOwner::Unavailable,
        },
        evidence: omitted_evidence(),
        node_id: input.node_id.clone(),
        agent: input.agent.as_ref().map(|agent| DashboardAgentRef {
            agent_id: agent.id.clone(),
            host_id: Some(agent.host_id.clone()),
        }),
        failure: None,
    };
    fits(row, &DASHBOARD_ATTENTION_ITEM_SCHEMA)
}

/// A failed run as an attention item: it will not proceed until a person looks at it.
pub fn attention_failure(run: &RunFacts) -> Result<DashboardAttentionItem> {
    let last = run.operations.as_ref().map(|operations| &operations.last_activity_at);
    let opened_at = run.finished_at.as_ref().or(last).unwrap_or(&run.created_at);
    let row = DashboardAttentionItem {
        source: ProjectionAttentionItemSource::Failure,
        run_id: run.id.clone(),
        step_run_id: None,
        request_id: None,
        lifetime: ProjectionAttentionItemLifetime::Durable,
        state: ProjectionAttentionItemState::Pending,
        summary: public_title(&run.name),
        opened_at: instant(opened_at)?,
        owner: ProjectionAttentionItemOwner::Available,
        evidence: omitted_evidence(),
        node_id: None,
        agent: None,
        failure: failure_of(run.error.as_ref()),
    };
    fits(row, &DASHBOARD_ATTENTION_ITEM_SCHEMA)
}

/// Where an open ask sits in the attention order, which is `inputs.list`'s: longest waiting first,
/// then by id. Each side is its `requested_at` and its id.
pub fn compare_inputs(a: (&str, &str), b: (&str, &str)) -> Ordering {
    // What is no date comes first. TypeScript goes by the id there (`NaN || …`), which is no order at all,
    // and a sort may panic over that. [`attention_input`] refuses the row either way.
    let by_time = date::parse(a.0).cmp(&date::parse(b.0));
    by_time.then_with(|| string::locale_compare(a.1, b.1))
}

/// A configured agent as a card shows it. Its command, arguments and environment are never read.
pub fn agent_row(agent: &AgentFacts, slots: Option<&AgentSlotFacts>) -> Result<DashboardAgent> {
    let mut roles = agent.roles.clone();
    roles.retain(|role| (1..=PROJECTION_ID_LENGTH).contains(&(string::len(role) as i64)));
    let complete = roles.len() == agent.roles.len() && roles.len() as i64 <= PROJECTION_MAX_PAGE_SIZE;
    roles.truncate(PROJECTION_MAX_PAGE_SIZE as usize);
    let name = agent.name.as_deref().map(public_title);
    let name = name.map(|name| string::slice(&name, 0, Some(PROJECTION_NAME_LENGTH as isize)));
    let row = DashboardAgent {
        agent_id: agent.id.clone(),
        name: name.filter(|name| !name.is_empty()),
        kind: match agent.kind.as_deref() {
            Some(kind) if word(kind) != "other" => kind.to_owned(),
            _ => "custom".to_owned(),
        },
        host_id: agent.host_id.clone(),
        roles,
        roles_completeness: if complete {
            ListCompleteness::Complete
        } else {
            ListCompleteness::Truncated
        },
        health: agent.state,
        last_handshake_at: instant_or_none(agent.last_handshake_at.as_deref())?,
        failure: match agent.state {
            AgentHealthState::Down => failure_of(agent.last_error.as_ref()),
            _ => None,
        },
        sessions: slots
            .map(|slots| -> Result<_> {
                Ok(DashboardAgentSessions {
                    in_use: count(slots.in_use.agents.get(&agent.id).copied().unwrap_or(0.0))?,
                    cap: slots.limits.agents.get(&agent.id).copied().map(count).transpose()?,
                })
            })
            .transpose()?,
    };
    fits(row, &DASHBOARD_AGENT_SCHEMA)
}

/// The steps of one run that are in progress on an agent: each opened a session and has not
/// finished. `waiting` is a turn held open for a person.
pub fn live_sessions(detail: &RunDetailFacts, hosts: &AgentHosts) -> Result<Vec<DashboardLiveSession>> {
    let mut rows = Vec::new();
    for step in &detail.steps {
        let Some(agent_id) = &step.agent_id else { continue };
        if !matches!(step.status, DisplayStatus::Running | DisplayStatus::Waiting) {
            continue;
        }
        let row = DashboardLiveSession {
            agent: agent_ref(agent_id, hosts),
            run_id: detail.run.id.clone(),
            step_run_id: step.id.clone(),
            node_id: step.node_id.clone(),
            status: step.status,
            since: instant(step.started_at.as_ref().unwrap_or(&step.scheduled_at))?,
        };
        rows.push(fits(row, &DASHBOARD_LIVE_SESSION_SCHEMA)?);
    }
    Ok(rows)
}
