//! How often each memory entry was read (#1404, experimental flag `project-memory`; ADR 0012): put
//! into a brief or returned by a search.

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use orrery_base::Result;
use serde::{Deserialize, Serialize};

/// A pin suggestion a person said no to (#1404 part 2), with the entry's confirmations then: it is
/// not suggested again until later work confirms the entry once more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryPinDecline {
    pub at: String,
    pub confirmations: i64,
}

pub type MemoryPinDeclines = IndexMap<String, MemoryPinDecline>;

/// One entry's read counter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryUsage {
    pub reads: i64,
    /// When it was last put into a brief or a search result.
    #[serde(rename = "lastRead")]
    pub last_read: String,
}

pub type MemoryUsageCounts = IndexMap<String, MemoryUsage>;

#[async_trait(?Send)]
pub trait MemoryUsageLog {
    /// Each entry's reads in `journal_id`; an entry never read is absent.
    async fn read(&self, journal_id: &str) -> Result<MemoryUsageCounts>;
    /// Count one read of each of `entry_ids` at `at` (an id named twice counts once), keeping only
    /// the entries in `live`: what the journal holds now. Ids not in `live` are not counted.
    async fn record(&self, journal_id: &str, entry_ids: &[String], at: &str, live: &IndexSet<String>) -> Result<()>;
    /// Drop `entry_id`'s counter and any decline: it was forgotten.
    async fn forget(&self, journal_id: &str, entry_id: &str) -> Result<()>;
    /// The pin suggestions a person declined in `journal_id`, by entry (#1404 part 2).
    async fn declines(&self, journal_id: &str) -> Result<MemoryPinDeclines>;
    /// Record that a person declined pinning `entry_id` at `decline.at`, when it had
    /// `decline.confirmations`, keeping only the entries in `live`. A later decline replaces an
    /// earlier one.
    async fn decline(
        &self,
        journal_id: &str,
        entry_id: &str,
        decline: MemoryPinDecline,
        live: &IndexSet<String>,
    ) -> Result<()>;
}
