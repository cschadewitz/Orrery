//! The plan journal in SQLite (#339): per-plan gap-free `seq`, assigned and written in one transaction.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, Result, Subscription, finish};
use orrery_js::json as js;
use orrery_model::{PlanEvent, PlanEventInput};
use orrery_store::{PlanEventListener, PlanEventPublisher, PlanJournal};
use rusqlite::{Connection, params};

use super::database::{SqliteDatabase, column, execute, next_seq};
use super::parse_body;

/// Insert one plan event; the caller's transaction has chosen `event.seq`. Shared with import.
pub(super) fn insert_plan_event(db: &Connection, plan_id: &str, event: &PlanEvent) -> Result<()> {
    let sql = "INSERT INTO plan_events (plan_id, seq, body) VALUES (?, ?, ?)";
    execute(db, sql, params![plan_id, event.seq, js::stringify(event)])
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
                let event = plans
                    .publisher
                    .stamp(input.clone(), next_seq(db, last, &input.plan_id)?);
                insert_plan(db, &input.plan_id)?;
                insert_plan_event(db, &input.plan_id, &event)?;
                Ok(event)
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
