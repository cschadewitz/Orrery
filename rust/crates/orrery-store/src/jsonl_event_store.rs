//! File-backed event store: one newline-delimited JSON file per run under
//! `<dir>/runs/<runId>.jsonl`. Simple, greppable, and safe to commit alongside artifacts if a team
//! wants run history in git.
//!
//! Sequencing, locking and torn-line recovery live in [`JsonlLogDir`], shared with the plan
//! journal.

use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, Logger, OrreryError, Result, Subscription, finish, node_path};
use orrery_model::{
    EventJournalCorrelation, EventJournalCorrelationKind, OrreryEvent, OrreryEventInput, OrreryEventType,
};

use crate::event_store::*;
use crate::jsonl_log::{DurableUniqueAppend, JsonlLogDir, Sequenced};
use crate::schemas::{check, parse};

impl Sequenced for OrreryEvent {
    fn seq(&self) -> i64 {
        self.seq
    }
}

struct JsonlEvents {
    logs: JsonlLogDir,
    publisher: EventPublisher,
}

#[derive(Clone)]
pub struct JsonlEventStore(Rc<JsonlEvents>);

fn run_state(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

/// The text that a record of one of `types` always contains.
fn type_needles<'a>(types: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    types.into_iter().map(|kind| format!("\"type\":\"{kind}\"")).collect()
}

fn has_any(line: &str, needles: &[String]) -> bool {
    needles.iter().any(|needle| line.contains(needle))
}

impl JsonlEventStore {
    pub fn new(dir: &str, clock: Rc<dyn Clock>, logger: Option<Rc<dyn Logger>>) -> Self {
        JsonlEventStore(Rc::new(JsonlEvents {
            logs: JsonlLogDir::logged(node_path::join(&[dir, "runs"]), logger),
            publisher: EventPublisher::new(clock),
        }))
    }
}

impl JsonlEvents {
    async fn observe(&self, run_id: &str, limits: ObservationLimits) -> Result<Vec<OrreryEvent>> {
        let mut ids = HashSet::new();
        self.logs
            .read_observation(run_id, limits.max_events, limits.max_bytes, &mut |raw| {
                let event = parse::<OrreryEvent>(raw)?;
                if event.run_id != run_id || !ids.insert(event.id.clone()) {
                    return Err(run_state("Event observation identity is inconsistent"));
                }
                Ok(event)
            })
            .await
    }

    async fn append_durable_unique(&self, input: OrreryEventInput, options: DurableEventAppend) -> Result<OrreryEvent> {
        let DurableEventAppend {
            expected_seq,
            correlation,
            equivalent,
        } = options;
        let (run_id, kind) = (input.run_id.clone(), input.event_type());
        let stale = if correlation.kind == EventJournalCorrelationKind::Continuation {
            ErrorCode::ContinuationStale
        } else {
            ErrorCode::RevisionStale
        };
        let append = DurableUniqueAppend {
            expected_seq: expected_seq + 1,
            stale: Some(Box::new(move || {
                OrreryError::new(stale.clone(), "The durable journal boundary changed")
            })),
            find_existing: async |raw| {
                let event = parse::<OrreryEvent>(raw)?;
                if event.journal.as_ref() != Some(&correlation) {
                    return Ok(None);
                }
                if event.run_id != run_id || event.event_type() != kind || !equivalent(event.clone()).await? {
                    return Err(OrreryError::new(
                        ErrorCode::RetryConflict,
                        "The durable journal correlation has different material",
                    ));
                }
                Ok(Some(event))
            },
            build: async |seq| {
                let journal = Some(correlation.clone());
                let event = self.publisher.stamp(OrreryEventInput { journal, ..input }, seq);
                check(&event)
            },
        };
        let appended = Box::pin(self.logs.append_durable_unique(&run_id, append)).await?;
        if appended.fresh {
            self.publisher.publish(&appended.record);
        }
        Ok(appended.record)
    }

    async fn synchronize_journal(&self, run_id: &str, expected: &EventJournalCorrelation) -> Result<()> {
        self.logs
            .synchronize_existing(run_id, &mut |raw| {
                let event = parse::<OrreryEvent>(raw)?;
                if event.run_id != run_id {
                    return Err(run_state("Durable journal run identity is inconsistent"));
                }
                Ok(event.journal.as_ref() == Some(expected))
            })
            .await
    }

    async fn synchronize_event(&self, expected: &OrreryEvent) -> Result<OrreryEvent> {
        let snapshot = check(expected)?;
        let mut verified = None;
        self.logs
            .synchronize_existing(&snapshot.run_id, &mut |raw| {
                let event = parse::<OrreryEvent>(raw)?;
                if event.run_id != snapshot.run_id {
                    return Err(run_state("Durable event run identity is inconsistent"));
                }
                if event.id != snapshot.id && event.seq != snapshot.seq {
                    return Ok(false);
                }
                if event != snapshot {
                    return Err(run_state("The durable event has different material"));
                }
                verified = Some(event);
                Ok(true)
            })
            .await?;
        verified.ok_or_else(|| run_state("The durable event is missing"))
    }
}

#[async_trait(?Send)]
impl EventStore for JsonlEventStore {
    fn observations(&self) -> Option<&dyn EventObservations> {
        Some(self)
    }

    fn event_sync(&self) -> Option<&dyn EventSync> {
        Some(self)
    }

    fn journal(&self) -> Option<&dyn EventJournal> {
        Some(self)
    }

    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let store = self.0.clone();
        finish(async move {
            let run_id = input.run_id.clone();
            let stamp = |seq| Ok(store.publisher.stamp(input, seq));
            let event = Box::pin(store.logs.append(&run_id, stamp)).await?;
            store.publisher.publish(&event);
            Ok(event)
        })
        .await
    }

    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.0.logs.read(run_id, parse).await
    }

    /// Filters on the raw line before parsing: `agent.update` lines carry the bulk of a log and
    /// parsing them to throw them away dominates listings. The substring test only pre-selects;
    /// every surviving line is parsed and its type re-checked, so a payload that happens to contain
    /// the needle is harmless.
    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        let needles = type_needles(types.iter().map(|kind| kind.as_str()));
        let mut events = Vec::new();
        for line in self.0.logs.lines(run_id).await? {
            if has_any(&line, &needles) {
                let event = self.0.logs.parse_line(run_id, &line, parse)?;
                events.extend(event.filter(|event: &OrreryEvent| types.contains(&event.event_type())));
            }
        }
        Ok(events)
    }

    /// A page without the log: `after` scans forward from the start and `before` scans backward
    /// from the end, and either stops as soon as it has `limit` matching events. The same pre-parse
    /// substring test as `read_types` throws away the `agent.update` bulk before it is parsed, so
    /// the events skipped on the way to the page cost a search each.
    ///
    /// The cost is the distance from whichever end the scan starts at, and the reason a backward
    /// page is the cheap one: the timeline pages back from the live tail. A torn tail is not JSON,
    /// so it is skipped with a warning as [`read`](EventStore::read) does, and is never part of a
    /// page.
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        let logs = &self.0.logs;
        let needles = type_needles(range.types.iter().flatten().map(String::as_str));
        let accept = |line: &str| -> Result<Option<OrreryEvent>> {
            if !needles.is_empty() && !has_any(line, &needles) {
                return Ok(None);
            }
            if range.usage_updates_only
                && line.contains("\"type\":\"agent.update\"")
                && !USAGE_NEEDLES.iter().any(|needle| line.contains(needle))
            {
                return Ok(None);
            }
            if range.record_holds.as_ref().is_some_and(|text| !line.contains(&**text)) {
                return Ok(None);
            }
            let event = logs.parse_line(run_id, line, parse)?;
            match event {
                Some(event) if matches_range(&event, &range)? => Ok(Some(event)),
                _ => Ok(None),
            }
        };
        let mut out = Vec::new();
        let enough = |out: &Vec<_>| range.limit.is_some_and(|limit| out.len() as i64 >= limit);
        if let Some(before) = range.before {
            // Sequence numbers have no gaps, so the newest record says how many lines `since` is
            // away. Only once that many have passed is a line parsed to see that it is there.
            let mut left: Option<i64> = None;
            let mut reached = |line: &str| -> Result<bool> {
                let Some(since) = range.since else { return Ok(false) };
                if let Some(left) = &mut left {
                    *left -= 1;
                    if *left > 0 {
                        return Ok(false);
                    }
                }
                let Some(event) = logs.parse_line(run_id, line, parse::<OrreryEvent>)? else {
                    return Ok(false);
                };
                let away = event.seq - since;
                left = Some(away);
                Ok(away <= 0)
            };
            logs.scan_lines_backward(run_id, &mut |line| {
                if reached(line)? {
                    return Ok(false);
                }
                out.extend(accept(line)?.filter(|event| event.seq < before));
                Ok(!enough(&out))
            })
            .await?;
            out.reverse();
        } else {
            logs.scan_lines(run_id, &mut |line| {
                out.extend(accept(line)?.filter(|event| range.after.is_none_or(|after| event.seq > after)));
                Ok(!enough(&out))
            })
            .await?;
        }
        Ok(out)
    }

    /// The last record's `seq`, from the end of the file: one chunk, whatever the log's size.
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        let mut seq = None;
        self.0
            .logs
            .scan_lines_backward(run_id, &mut |line| {
                let event = self.0.logs.parse_line(run_id, line, parse::<OrreryEvent>)?;
                seq = event.as_ref().map(|event| event.seq);
                Ok(event.is_none())
            })
            .await?;
        Ok(seq)
    }

    async fn revision(&self, run_id: &str) -> Result<Option<String>> {
        self.0.logs.revision(run_id).await
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        self.0.logs.keys().await
    }

    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.0.publisher.subscribe(listener, filter)
    }
}

#[async_trait(?Send)]
impl EventObservations for JsonlEventStore {
    async fn read_observation(&self, run_id: &str, limits: ObservationLimits) -> Result<EventObservation> {
        let (store, run_id) = (self.0.clone(), run_id.to_owned());
        finish(async move {
            let events = store.observe(&run_id, limits).await?;
            let expected = history_digest(&events);
            Ok(EventObservation::new(events, move || {
                let (store, run_id) = (store.clone(), run_id.clone());
                Box::pin(finish(async move {
                    unchanged(expected, &store.observe(&run_id, limits).await?)
                }))
            }))
        })
        .await
    }
}

#[async_trait(?Send)]
impl EventSync for JsonlEventStore {
    async fn synchronize_event(&self, expected: &OrreryEvent) -> Result<OrreryEvent> {
        let (store, expected) = (self.0.clone(), expected.clone());
        finish(async move { store.synchronize_event(&expected).await }).await
    }
}

#[async_trait(?Send)]
impl EventJournal for JsonlEventStore {
    async fn synchronize_journal(&self, run_id: &str, correlation: &EventJournalCorrelation) -> Result<()> {
        let (store, run_id, correlation) = (self.0.clone(), run_id.to_owned(), correlation.clone());
        finish(async move { store.synchronize_journal(&run_id, &correlation).await }).await
    }

    /// The caller holds the run fence; the shared journal lock supplies the sequence check and
    /// deduplication.
    async fn append_durable_unique(&self, input: OrreryEventInput, options: DurableEventAppend) -> Result<OrreryEvent> {
        let store = self.0.clone();
        finish(async move { store.append_durable_unique(input, options).await }).await
    }
}
