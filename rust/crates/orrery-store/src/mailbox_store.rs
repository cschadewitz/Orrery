//! The peer mailbox journal (#375, experimental flag `peer-collaboration`; ADR 0013): one inbox per
//! collaboration scope, folded by the peer reducer.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::Result;
use orrery_core::peers::{PeerLimits, PeerScopeState};
use orrery_model::PeerEvent;

use crate::memory_store::WriteGuard;

/// The directory under a store root that holds mailbox journals.
pub const MAILBOX_JOURNAL_DIR: &str = "peers";

#[derive(Clone, Default)]
pub struct MailboxAppendOptions {
    /// Apply the reducer's admission rules with these limits (the writer's, at this moment).
    pub limits: Option<PeerLimits>,
    /// The place to check that this process still holds the run's lease. Called before the journal
    /// is touched at all, and again under the journal's lock before any byte changes: with the
    /// event built and nothing written (the last point a write can be refused), and before another
    /// writer's unterminated last line is committed. A refusal at any of these changes no byte and
    /// nothing a reader sees.
    pub guard: Option<WriteGuard>,
}

/// What `decide` returns: the event to write, or `None` when there is nothing to write. Its `seq` says
/// nothing yet; the journal gives it one.
pub type MailboxDecision = Option<PeerEvent>;

pub type MailboxDecide = Rc<dyn Fn(&PeerScopeState) -> Result<MailboxDecision>>;

#[derive(Clone, Debug, PartialEq)]
pub struct MailboxAppendResult {
    /// The event written, or `None` when `decide` wrote nothing.
    pub event: Option<Rc<PeerEvent>>,
    /// The journal's state after the write (or as it stood, when nothing was written).
    pub state: Rc<PeerScopeState>,
}

#[async_trait(?Send)]
pub trait MailboxJournal {
    /// Whether an acknowledged append survives the process (`mailbox.durable`).
    fn durable(&self) -> bool;
    /// Fold the journal, call `decide` with its state at the `seq` the write will take, check the
    /// event it returns with the reducer and append it durably. `decide` may run more than once when
    /// another writer appends first; it must not have side effects. A refused event fails with its
    /// peer code and writes nothing. `scope_id` must be a scope id (`PEER_INVALID` otherwise), and a
    /// journal's `scope.opened` must name the scope it is stored under.
    async fn append(
        &self,
        scope_id: &str,
        decide: MailboxDecide,
        options: MailboxAppendOptions,
    ) -> Result<MailboxAppendResult>;
    /// Every event of the scope, in `seq` order; empty for a scope never written. Served only from a
    /// journal that replays: one that does not fails the read, as `state` does.
    async fn read(&self, scope_id: &str) -> Result<Vec<Rc<PeerEvent>>>;
    /// The scope's journal folded (structural rules only). The empty state for a scope never
    /// written.
    async fn state(&self, scope_id: &str) -> Result<Rc<PeerScopeState>>;
    /// The scope ids with a journal in this store.
    async fn list(&self) -> Result<Vec<String>>;
}
