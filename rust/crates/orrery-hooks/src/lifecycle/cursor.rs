//! The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): where a lifecycle event sits
//! in the record it came from, and the delivery a consumer is handed.
//!
//! A cursor names a source (`run`, `plan`, `memory`, `daemon`), the key of one ordered log in it
//! (a run id, a plan id, a memory journal id, the daemon), the record's `seq` in that log, and the
//! event's `index` among those one record yields (a consolidation yields one per entry). Cursors
//! of one log are totally ordered, and replaying the log after a cursor yields exactly what came
//! after it (`replay.rs`), so a consumer that keeps its last cursor durably can resume after a
//! restart. Cursors of different logs are not ordered against each other: the bus orders events
//! per log, never across logs.
//!
//! `daemon` records are not durable (their source is the daemon's own process), so a `daemon`
//! cursor orders them within one process only and cannot be replayed.

use std::cmp::Ordering;
use std::fmt;

use orrery_base::{OrreryError, Result};
use serde::{Deserialize, Serialize};

use super::event::RawLifecycleEvent;

/// The logs the bus reads. Another workstream adds its own kind with its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LifecycleSourceKind {
    Run,
    Plan,
    Memory,
    Daemon,
}

impl LifecycleSourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LifecycleSourceKind::Run => "run",
            LifecycleSourceKind::Plan => "plan",
            LifecycleSourceKind::Memory => "memory",
            LifecycleSourceKind::Daemon => "daemon",
        }
    }
}

impl fmt::Display for LifecycleSourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LifecycleCursor {
    pub source: LifecycleSourceKind,
    /// The log within the source: a run id, a plan id, a memory journal id, or `daemon`.
    pub key: String,
    /// The record's sequence number in that log.
    pub seq: i64,
    /// The event's place among the events that one record yields, from 0.
    pub index: i64,
}

impl LifecycleCursor {
    pub fn log(&self) -> LifecycleLog {
        LifecycleLog {
            source: self.source,
            key: self.key.clone(),
        }
    }
}

/// One lifecycle event, and where it came from. The event is raw (`RawLifecycleEvent`): in process
/// only, never sent anywhere as it is.
#[derive(Debug, Clone, PartialEq)]
pub struct LifecycleDelivery {
    pub cursor: LifecycleCursor,
    pub event: RawLifecycleEvent,
}

/// One log a cursor walks. A `daemon` log is not durable and is never replayed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LifecycleLog {
    pub source: LifecycleSourceKind,
    pub key: String,
}

impl LifecycleLog {
    pub fn run(key: impl Into<String>) -> Self {
        LifecycleLog {
            source: LifecycleSourceKind::Run,
            key: key.into(),
        }
    }

    pub fn plan(key: impl Into<String>) -> Self {
        LifecycleLog {
            source: LifecycleSourceKind::Plan,
            key: key.into(),
        }
    }

    pub fn memory(key: impl Into<String>) -> Self {
        LifecycleLog {
            source: LifecycleSourceKind::Memory,
            key: key.into(),
        }
    }
}

/// Whether `a` and `b` walk the same log.
pub fn same_log(a: &LifecycleLog, b: &LifecycleLog) -> bool {
    a == b
}

/// `Less` when `a` comes before `b`, `Equal` when they are the same place. An error for cursors of
/// two different logs, which have no order.
pub fn compare_cursors(a: &LifecycleCursor, b: &LifecycleCursor) -> Result<Ordering> {
    if a.source != b.source || a.key != b.key {
        return Err(OrreryError::plain(format!(
            "cursors of {}:{} and {}:{} have no order",
            a.source, a.key, b.source, b.key
        )));
    }
    Ok(a.seq.cmp(&b.seq).then(a.index.cmp(&b.index)))
}

/// A stable key for one log, for maps.
pub fn log_key(log: &LifecycleLog) -> String {
    format!("{}\u{0}{}", log.source, log.key)
}
