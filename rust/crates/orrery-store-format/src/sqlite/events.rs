//! The run event log in SQLite (#339). Same contract as `JsonlEventStore`: per-run gap-free `seq` from
//! 0, assigned and written in one step, subscribers told only after the commit.
//!
//! Choosing `seq` and inserting the event are one immediate transaction, so concurrent appends from any
//! number of handles or processes cannot share a number; the `(run_id, seq)` primary key would refuse a
//! duplicate even if they could. Pages and type reads are index range scans on `(run_id, seq)` and
//! `(run_id, type, seq)`: a page costs the page, from either end of the log, rather than the distance
//! from the start.
//!
//! Durable journal publication ([`EventJournal::append_durable_unique`]) is one unique index on the
//! correlation. The caller's `equivalent` check may be asynchronous, so it runs outside the
//! transaction, on an existing marker - which is immutable once committed, so nothing can change under
//! it.

use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, OrreryError, Result, Subscription, finish, json};
use orrery_js::json as js;
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_model::{
    EventJournalCorrelation, EventJournalCorrelationKind, OrreryEvent, OrreryEventInput, OrreryEventType,
};
use orrery_schema::Parse as _;
use orrery_store::{
    DurableEventAppend, EventFilter, EventJournal, EventListener, EventObservation, EventObservations, EventPublisher,
    EventRange, EventStore, EventSync, ObservationLimits, USAGE_NEEDLES, matches_range,
};
use rusqlite::types::Value;
use rusqlite::{Connection, params, params_from_iter};
use sha2::{Digest as _, Sha256};

use super::database::{SqliteDatabase, SqliteResultExt as _, column, execute, next_seq};
use super::parse_body;

/// How many rows a filtered page reads per step when `matches` has to be applied in process.
const CHUNK: i64 = 256;

fn run_state(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

pub(super) fn insert_run(db: &Connection, run_id: &str) -> Result<()> {
    execute(db, "INSERT OR IGNORE INTO runs (run_id) VALUES (?)", [run_id])
}

/// Insert one event row; the caller's transaction has chosen `event.seq`. Shared with import.
pub fn insert_event(db: &Connection, event: &OrreryEvent) -> Result<()> {
    insert_run(db, &event.run_id)?;
    let sql = "INSERT INTO events (run_id, seq, id, type, journal_kind, journal_id, journal_revision, body) \
               VALUES (?, ?, ?, ?, ?, ?, ?, ?)";
    let journal = event.journal.as_ref();
    let row = params![
        event.run_id,
        event.seq,
        event.id,
        event.event_type().as_str(),
        journal.map(|journal| journal.kind.as_str()),
        journal.map(|journal| &journal.id),
        journal.map(|journal| journal.revision),
        js::stringify(event),
    ];
    execute(db, sql, row)
}

/// Where the next event of `run_id` goes.
fn next_event(db: &Connection, run_id: &str) -> Result<i64> {
    next_seq(db, "SELECT MAX(seq) AS seq FROM events WHERE run_id = ?", run_id)
}

fn marks(count: usize) -> String {
    vec!["?"; count].join(", ")
}

fn parse_all(bodies: &[String]) -> Result<Vec<OrreryEvent>> {
    bodies.iter().map(|body| parse_body(body)).collect()
}

/// The markers in the journal of `run_id` that carry `correlation`.
fn marker(db: &Connection, run_id: &str, correlation: &EventJournalCorrelation) -> Result<Vec<OrreryEvent>> {
    let sql =
        "SELECT body FROM events WHERE run_id = ? AND journal_kind = ? AND journal_id = ? AND journal_revision = ?";
    let EventJournalCorrelation { kind, id, revision } = correlation;
    parse_all(&column(db, sql, params![run_id, kind.as_str(), id, revision])?)
}

fn digest(history: &[OrreryEvent]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for event in history {
        hash.update(js::stringify(event));
        hash.update("\n");
    }
    hash.finalize().into()
}

struct Events {
    db: SqliteDatabase,
    publisher: EventPublisher,
}

#[derive(Clone)]
pub struct SqliteEventStore(Rc<Events>);

impl SqliteEventStore {
    pub fn new(db: SqliteDatabase, clock: Rc<dyn Clock>) -> Self {
        SqliteEventStore(Rc::new(Events {
            db,
            publisher: EventPublisher::new(clock),
        }))
    }
}

/// One step of a page.
struct Chunk<'a> {
    run_id: &'a str,
    range: &'a EventRange,
    cursor: Option<i64>,
    limit: Option<i64>,
}

impl Chunk<'_> {
    fn read(&self, db: &Connection) -> Result<Vec<String>> {
        let backward = self.range.before.is_some();
        let mut clauses = vec!["run_id = ?".to_owned()];
        let mut params = vec![Value::from(self.run_id.to_owned())];
        if let Some(cursor) = self.cursor {
            clauses.push((if backward { "seq < ?" } else { "seq > ?" }).to_owned());
            params.push(cursor.into());
        }
        if let Some(types) = self.range.types.as_ref().filter(|types| !types.is_empty()) {
            clauses.push(format!("type IN ({})", marks(types.len())));
            params.extend(types.iter().cloned().map(Value::from));
        }
        if let Some(since) = self.range.since.filter(|_| backward) {
            clauses.push("seq > ?".to_owned());
            params.push(since.into());
        }
        if self.range.usage_updates_only {
            let carried = USAGE_NEEDLES.map(|_| "instr(body, ?) > 0").join(" OR ");
            clauses.push(format!("(type <> 'agent.update' OR {carried})"));
            params.extend(USAGE_NEEDLES.map(|needle| Value::from(needle.to_owned())));
        }
        if let Some(text) = &self.range.record_holds {
            clauses.push("instr(body, ?) > 0".to_owned());
            params.push(text.clone().into());
        }
        let (filter, order) = (clauses.join(" AND "), if backward { "DESC" } else { "ASC" });
        let mut sql = format!("SELECT body FROM events WHERE {filter} ORDER BY seq {order}");
        if let Some(limit) = self.limit {
            sql += " LIMIT ?";
            params.push(limit.into());
        }
        column(db, &sql, params_from_iter(params))
    }
}

impl Events {
    async fn append_durable_unique(&self, input: OrreryEventInput, options: DurableEventAppend) -> Result<OrreryEvent> {
        let correlation = EventJournalCorrelation::parse(&js::to_value(&options.correlation))?;
        if !(-1..=MAX_SAFE_INTEGER).contains(&options.expected_seq) {
            return Err(run_state("Invalid durable journal boundary"));
        }
        let (run_id, kind) = (&input.run_id, input.event_type());
        let replay = async |existing: OrreryEvent| {
            if existing.run_id != *run_id
                || existing.event_type() != kind
                || !(options.equivalent)(existing.clone()).await?
            {
                let message = "The durable journal correlation has different material";
                return Err(OrreryError::new(ErrorCode::RetryConflict, message));
            }
            Ok(existing)
        };
        let existing = self.db.read(|db| marker(db, run_id, &correlation)).await?;
        if let Some(existing) = existing.into_iter().next() {
            return replay(existing).await;
        }
        let append = |db: &Connection| {
            if let Some(raced) = marker(db, run_id, &correlation)?.into_iter().next() {
                return Ok((raced, false));
            }
            let seq = next_event(db, run_id)?;
            if seq != options.expected_seq + 1 {
                let stale = match correlation.kind {
                    EventJournalCorrelationKind::Continuation => ErrorCode::ContinuationStale,
                    _ => ErrorCode::RevisionStale,
                };
                return Err(OrreryError::new(stale, "The durable journal boundary changed"));
            }
            let journal = Some(correlation.clone());
            let event = self.publisher.stamp(
                OrreryEventInput {
                    journal,
                    ..input.clone()
                },
                seq,
            );
            let event = OrreryEvent::parse(&js::to_value(&event))?;
            insert_event(db, &event)?;
            Ok((event, true))
        };
        let (event, fresh) = self.db.write(append).await?;
        if !fresh {
            return replay(event).await;
        }
        self.publisher.publish(&event);
        Ok(event)
    }

    async fn observe(&self, run_id: &str, limits: ObservationLimits) -> Result<Vec<OrreryEvent>> {
        let ObservationLimits { max_events, max_bytes } = limits;
        let over = |what: &str| run_state(&format!("Event observation exceeds its {what} limit"));
        let read = |db: &Connection| {
            // Both bounds are checked in SQL, in the same snapshot, before a single body is read: an
            // over-limit history is refused without materialising it. A line's size is its UTF-8 bytes
            // plus the newline, as on the file backend.
            let sql = "SELECT COUNT(*) AS n, COALESCE(SUM(length(CAST(body AS BLOB)) + 1), 0) AS bytes \
                       FROM (SELECT body FROM events WHERE run_id = ? ORDER BY seq LIMIT ?)";
            let size = |row: &rusqlite::Row<'_>| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?));
            let (count, bytes) = db.query_row(sql, params![run_id, max_events + 1], size).sql()?;
            if count == 0 {
                return Err(run_state("Event observation requires an existing history"));
            }
            if count > max_events {
                return Err(over("event"));
            }
            if bytes > max_bytes {
                return Err(over("byte"));
            }
            let bodies = column::<String>(db, "SELECT body FROM events WHERE run_id = ? ORDER BY seq", [run_id])?;
            let mut events: Vec<OrreryEvent> = Vec::new();
            let mut ids = HashSet::new();
            let mut bytes = 0;
            for body in bodies {
                bytes += body.len() as i64 + 1;
                if bytes > max_bytes {
                    return Err(over("byte"));
                }
                let event: OrreryEvent = parse_body(&body)?;
                if event.run_id != run_id || event.seq != events.len() as i64 || !ids.insert(event.id.clone()) {
                    return Err(run_state("Event observation history is inconsistent"));
                }
                events.push(event);
            }
            Ok(events)
        };
        self.db.read(read).await
    }
}

#[async_trait(?Send)]
impl EventStore for SqliteEventStore {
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
        let events = self.0.clone();
        finish(async move {
            let write = |db: &Connection| {
                let event = events.publisher.stamp(input.clone(), next_event(db, &input.run_id)?);
                insert_event(db, &event)?;
                Ok(event)
            };
            let event = events.db.write(write).await?;
            events.publisher.publish(&event);
            Ok(event)
        })
        .await
    }

    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        let sql = "SELECT body FROM events WHERE run_id = ? ORDER BY seq";
        self.0.db.read(|db| parse_all(&column(db, sql, [run_id])?)).await
    }

    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        if types.is_empty() {
            return Ok(Vec::new());
        }
        let marks = marks(types.len());
        let sql = format!("SELECT body FROM events WHERE run_id = ? AND type IN ({marks}) ORDER BY seq");
        let params = || params_from_iter(std::iter::once(run_id).chain(types.iter().map(|kind| kind.as_str())));
        self.0.db.read(|db| parse_all(&column(db, &sql, params())?)).await
    }

    /// The anchor, the types and the limit are SQL. `matches` cannot be, so the page is read in chunks
    /// and filtered here until it has `limit` matching events - the same answer, still bounded by how
    /// far the matches are from the anchor rather than by the log.
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        // `usage_updates_only` is pre-selected in SQL and settled on the parsed event, like `matches`.
        let filtered = range.matches.is_some() || range.usage_updates_only;
        let limit = if filtered { Some(CHUNK) } else { range.limit };
        let mut out = Vec::new();
        let enough = |out: &Vec<_>| range.limit.is_some_and(|limit| out.len() as i64 >= limit);
        let mut cursor = range.before.or(range.after);
        loop {
            let chunk = Chunk {
                run_id,
                range: &range,
                cursor,
                limit,
            };
            let bodies = self.0.db.read(|db| chunk.read(db)).await?;
            for body in &bodies {
                let event: OrreryEvent = parse_body(body)?;
                cursor = Some(event.seq);
                if !matches_range(&event, &range)? {
                    continue;
                }
                out.push(event);
                if enough(&out) {
                    break;
                }
            }
            if !filtered || (bodies.len() as i64) < CHUNK || enough(&out) {
                break;
            }
        }
        if range.before.is_some() {
            out.reverse();
        }
        Ok(out)
    }

    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        let next = self.0.db.read(|db| next_event(db, run_id)).await?;
        Ok((next > 0).then(|| next - 1))
    }

    async fn revision(&self, run_id: &str) -> Result<Option<String>> {
        let sql = "SELECT seq || ':' || id FROM events WHERE run_id = ? ORDER BY seq DESC LIMIT 1";
        Ok(self.0.db.read(|db| column(db, sql, [run_id])).await?.pop())
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        let sql = "SELECT run_id FROM runs ORDER BY rowid";
        self.0.db.read(|db| column(db, sql, [])).await
    }

    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.0.publisher.subscribe(listener, filter)
    }
}

#[async_trait(?Send)]
impl EventJournal for SqliteEventStore {
    /// Caller holds the run fence; the unique correlation index and the transaction do the rest.
    async fn append_durable_unique(&self, input: OrreryEventInput, options: DurableEventAppend) -> Result<OrreryEvent> {
        let events = self.0.clone();
        finish(async move { events.append_durable_unique(input, options).await }).await
    }

    /// A committed marker is durable (`synchronous = FULL`); this confirms it is there, once.
    async fn synchronize_journal(&self, run_id: &str, correlation: &EventJournalCorrelation) -> Result<()> {
        let expected = EventJournalCorrelation::parse(&js::to_value(correlation))?;
        let found = self.0.db.read(|db| marker(db, run_id, &expected)).await?;
        match &*found {
            [] => Err(run_state("The durable journal marker is missing")),
            [event] if event.run_id == run_id => Ok(()),
            [_] => Err(run_state("Durable journal run identity is inconsistent")),
            _ => Err(run_state("Durable journal contains duplicate correlations")),
        }
    }
}

#[async_trait(?Send)]
impl EventSync for SqliteEventStore {
    async fn synchronize_event(&self, expected: &OrreryEvent) -> Result<OrreryEvent> {
        let snapshot = OrreryEvent::parse(&js::to_value(expected))?;
        let sql = "SELECT body FROM events WHERE run_id = ? AND (id = ? OR seq = ?)";
        let row = params![snapshot.run_id, snapshot.id, snapshot.seq];
        let bodies = self.0.db.read(|db| column::<String>(db, sql, row)).await?;
        let Some(body) = bodies.first() else {
            return Err(run_state("The durable event is missing"));
        };
        let event = parse_body(body)?;
        if bodies.len() > 1 || event != snapshot {
            return Err(run_state("The durable event has different material"));
        }
        Ok(event)
    }
}

#[async_trait(?Send)]
impl EventObservations for SqliteEventStore {
    async fn read_observation(&self, run_id: &str, limits: ObservationLimits) -> Result<EventObservation> {
        let valid = 1..=MAX_SAFE_INTEGER;
        if !valid.contains(&limits.max_events) || !valid.contains(&limits.max_bytes) {
            return Err(run_state("Invalid event observation limits"));
        }
        let events = self.0.observe(run_id, limits).await?;
        let expected = digest(&events);
        let (store, run_id) = (self.0.clone(), run_id.to_owned());
        Ok(EventObservation::new(events, move || {
            let (store, run_id) = (store.clone(), run_id.clone());
            Box::pin(async move {
                if digest(&store.observe(&run_id, limits).await?) == expected {
                    return Ok(());
                }
                let reason = json!({ "reason": "observation-changed" });
                Err(run_state("Event observation history changed").with_details(reason))
            })
        }))
    }
}
