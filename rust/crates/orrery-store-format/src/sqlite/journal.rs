//! The plan journal in SQLite (#339): per-plan gap-free `seq`, assigned and written in one transaction.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, Result, Subscription, finish};
use orrery_js::json as js;
use orrery_model::{PlanEvent, PlanEventInput};
use orrery_store::{PlanEventListener, PlanEventPublisher, PlanJournal, WrittenPlanEvent};
use rusqlite::{Connection, params};
use serde::Serialize;

use super::database::{SqliteDatabase, column, execute, next_seq};
use super::parse_body;

/// Insert one plan event as `body`; the caller's transaction has chosen `seq`. Shared with import, which
/// writes the events as it read them, with the fields in the order of the schema.
pub(super) fn insert_plan_event(db: &Connection, plan_id: &str, seq: i64, body: &impl Serialize) -> Result<()> {
    let sql = "INSERT INTO plan_events (plan_id, seq, body) VALUES (?, ?, ?)";
    execute(db, sql, params![plan_id, seq, js::stringify(body)])
}

pub(super) fn insert_plan(db: &Connection, plan_id: &str) -> Result<()> {
    execute(
        db,
        "INSERT OR IGNORE INTO plan_journals (plan_id) VALUES (?)",
        [plan_id],
    )
}

struct Plans {
    db: SqliteDatabase,
    publisher: PlanEventPublisher,
}

#[derive(Clone)]
pub struct SqlitePlanJournal(Rc<Plans>);

impl SqlitePlanJournal {
    pub fn new(db: SqliteDatabase, clock: Rc<dyn Clock>) -> Self {
        SqlitePlanJournal(Rc::new(Plans {
            db,
            publisher: PlanEventPublisher::new(clock),
        }))
    }
}

#[async_trait(?Send)]
impl PlanJournal for SqlitePlanJournal {
    async fn append(&self, input: PlanEventInput) -> Result<PlanEvent> {
        let plans = self.0.clone();
        finish(async move {
            let write = |db: &Connection| {
                let last = "SELECT MAX(seq) AS seq FROM plan_events WHERE plan_id = ?";
                let seq = next_seq(db, last, &input.plan_id)?;
                let event = WrittenPlanEvent(plans.publisher.stamp(input.clone(), seq));
                insert_plan(db, &input.plan_id)?;
                insert_plan_event(db, &input.plan_id, seq, &event)?;
                Ok(event.0)
            };
            let event = plans.db.write(write).await?;
            plans.publisher.publish(&event);
            Ok(event)
        })
        .await
    }

    async fn read(&self, plan_id: &str) -> Result<Vec<PlanEvent>> {
        let read = |db: &Connection| {
            let sql = "SELECT body FROM plan_events WHERE plan_id = ? ORDER BY seq";
            let bodies = column::<String>(db, sql, [plan_id])?;
            bodies.iter().map(|body| parse_body(body)).collect()
        };
        self.0.db.read(read).await
    }

    async fn list_plans(&self) -> Result<Vec<String>> {
        let sql = "SELECT plan_id FROM plan_journals ORDER BY rowid";
        self.0.db.read(|db| column(db, sql, [])).await
    }

    fn subscribe(&self, listener: PlanEventListener, plan_id: Option<&str>) -> Subscription {
        self.0.publisher.subscribe(listener, plan_id)
    }
}
