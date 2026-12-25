//! The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): replaying one durable log
//! from a cursor.
//!
//! A replay reads the whole log and folds it from its first record, exactly as the live bus does,
//! and returns the deliveries after `after`. Because every mapper is a pure fold of the log, a
//! replay is the same however often and whenever it is made, and equal to what the live bus
//! delivered for the same records: a consumer that kept its last cursor resumes after a restart
//! with neither a gap nor a repeat. (A memory journal a purge rewrote replays without the purged
//! entry's events; see `memory_records.rs`.)
//!
//! The daemon's own records are not durable and cannot be replayed (`daemon_records.rs`).

use std::rc::Rc;

use orrery_base::{OrreryError, Result};
use orrery_store::{EventStore, MemoryJournal, PlanJournal};

use super::cursor::{LifecycleCursor, LifecycleDelivery, LifecycleLog, LifecycleSourceKind, compare_cursors, same_log};
use super::deliveries::{LifecycleRefusal, record_deliveries};
use super::memory_records::{MemoryLifecycleFold, map_memory_event};
use super::plan_records::map_plan_event;
use super::run_events::{RunLifecycleFold, map_run_event};
use crate::schemas::typed;

/// The durable logs a replay reads. A source left out cannot be replayed.
#[derive(Clone)]
pub struct LifecycleReplaySources {
    pub events: Rc<dyn EventStore>,
    pub plans: Option<Rc<dyn PlanJournal>>,
    pub memory: Option<Rc<dyn MemoryJournal>>,
}

/// Every delivery of `log` after `after` (all of them when absent), in order. An error for a cursor
/// of another log, for a source this replay was not given, and for a log that does not fold (a
/// record out of sequence): a consumer is never handed a stream with a hole in it.
pub async fn replay_lifecycle(
    sources: &LifecycleReplaySources,
    log: &LifecycleLog,
    after: Option<&LifecycleCursor>,
    refused: &mut dyn FnMut(LifecycleRefusal),
) -> Result<Vec<LifecycleDelivery>> {
    if let Some(after) = after
        && !same_log(&after.log(), log)
    {
        return Err(OrreryError::plain(format!(
            "a cursor of {}:{} cannot resume {}:{}",
            after.source, after.key, log.source, log.key
        )));
    }
    let mut out = Vec::new();
    let mut keep = |deliveries: Vec<LifecycleDelivery>| -> Result<()> {
        for delivery in deliveries {
            let past = match after {
                Some(after) => compare_cursors(&delivery.cursor, after)?.is_gt(),
                None => true,
            };
            if past {
                out.push(delivery);
            }
        }
        Ok(())
    };
    let key = log.key.as_str();
    match log.source {
        LifecycleSourceKind::Run => {
            let mut fold = RunLifecycleFold::new(key);
            for record in sources.events.read(key).await? {
                let record = typed(&record)?;
                let events = map_run_event(&mut fold, &record)?;
                keep(record_deliveries(log.source, key, record.seq, events, refused))?;
            }
        }
        LifecycleSourceKind::Plan => {
            let Some(plans) = &sources.plans else {
                return Err(OrreryError::plain("no plan journal to replay"));
            };
            let mut seq = -1;
            for record in plans.read(key).await? {
                let record: orrery_model::PlanEvent = typed(&record)?;
                seq += 1;
                if record.seq != seq {
                    return Err(OrreryError::plain(format!(
                        "plan {key}: record {} read after record {}",
                        record.seq,
                        seq - 1
                    )));
                }
                let events = map_plan_event(&record);
                keep(record_deliveries(log.source, key, record.seq, events, refused))?;
            }
        }
        LifecycleSourceKind::Memory => {
            let Some(memory) = &sources.memory else {
                return Err(OrreryError::plain("no memory journal to replay"));
            };
            let mut fold = MemoryLifecycleFold::new(key);
            for record in memory.read(key).await? {
                let record = typed(&record)?;
                let events = map_memory_event(&mut fold, &record)?;
                keep(record_deliveries(log.source, key, record.seq, events, refused))?;
            }
        }
        LifecycleSourceKind::Daemon => {}
    }
    Ok(out)
}
