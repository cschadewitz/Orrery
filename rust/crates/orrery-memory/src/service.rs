//! MemoryService (#1395, experimental flag `project-memory`; ADR 0012): the only writer of project
//! memory, as `PlanService` is of the plan, and the one place that decides whose run this is.
//!
//! **Who a run works for.** The person comes from the verified `actor` (principal and the
//! credential that authenticated it) in the root run's sealed `run.created`, the execution record's
//! copy, found by following `parent_run_id` from any child, and is mapped by [`MemoryPeople`]
//! (configuration the daemon supplies). Never from the public log, workflow vars, params or any
//! field a caller writes: nothing here takes a person from its input. Today a run is one of:
//! - started by a verified principal (a daemon client): its sealed root carries `actor`;
//! - started in process by the CLI (`orrery run`): its root has no actor;
//! - delegated from another daemon (#883): its root carries `origin`, and its actor is the parent
//!   daemon's enrolment principal, which is not a person here (delegation across daemons is #1410).
//!
//! Orrery has no schedule or trigger that starts runs on its own yet, so "a run nobody started by
//! hand" is today exactly a root with no actor or with an origin. Both work for nobody and read
//! shared entries only, and so does a root whose principal maps to no person.
//!
//! **Who may write what.** A write is made by a verified actor (`MutationActor`, with the
//! credential that authenticated it). An actor that maps to a person makes explicit entries that
//! are active at once with trust `stated`, and may supersede, pin, unpin and forget entries that
//! are shared or their own. Any other principal may only propose a shared entry. The journal
//! records the principal on every event (`origin.actor`).
//!
//! **Where an entry is kept.** A user's entry placed everywhere lives in that user's user-memory
//! home (`orrery_store::user_memory_home`), opened on first use and only when one is configured;
//! every other entry lives in the workspace store's journal, under the workspace identity. A
//! supersede stays in the journal of the entry it replaces. A `repo` place must be this
//! workspace's repository as its configuration names it (`repo`), never a caller's string.
//!
//! **Secrets.** The journal redacts the secrets a write passes from its text, why, quotes and
//! reasons. The rest of what is stored (topic, place, owner, the actor) is metadata the journal
//! does not scan, so a write whose metadata holds one of those secrets is refused here.
//!
//! **Forget** appends a tombstone and then purges the entry's content. If the purge fails, the
//! same forget, asked again, finishes it without a second tombstone.
//!
//! **One writer.** One service per journal in a process: a second is refused until the first is
//! closed. Across processes the journal's own sequence check keeps every append consistent.
//!
//! With the flag off nothing constructs this ([`create_memory_service`] returns `None`).

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use orrery_base::{
    Clock, ErrorCode, Json, Listeners, LocalBoxFuture, OrreryError, Promise, Result, Subscription, SystemClock, json,
};
use orrery_core::features::feature_enabled;
use orrery_core::memory::MemoryState;
use orrery_model::{
    MemoryEntry, MemoryEvent, MemoryEventInput, MemoryEventMemoryRedacted,
    MemoryEventMemoryRedactedMemoryConsolidatedEntries, MemoryEventPayload, MemoryOwner, MemoryPlace, MutationActor,
    OrreryEventPayload, OrreryEventType,
};
use orrery_store::{
    EventStore, ExecutionStore, MemoryAppendOptions, MemoryJournal, UserMemoryHome, WriteGuard, execution_events,
};

mod admitting;
mod consolidating;
mod promoting;
mod reading;
mod scope;
mod writing;

pub use admitting::{MemoryAdmissionHeld, MemoryAdmissionResult, MemoryAdmitOptions, MemoryWaiting};
pub use consolidating::{ConsolidateOptions, ConsolidationReader, ConsolidationWritten, RefusedCandidate};
pub use promoting::{
    MEMORY_SUGGESTIONS_UNKNOWN, MemoryPinSuggestionView, MemoryPinSuggestions, MemoryPromoteOptions,
    MemoryPromotionResult,
};
pub use reading::{
    MEMORY_DIGEST_PERIOD_MS, MemoryAdmitted, MemoryBriefLimits, MemoryCounters, MemoryDigest, MemoryDigestPeriod,
    MemoryHeldNote, MemorySearchQuery,
};
pub use scope::{MemoryBriefConfig, MemoryBriefScope, brief_scope};
pub use writing::{
    CoordinatorCall, MemoryForgotten, MemoryLevelOptions, MemoryNote, MemoryWrite, MemoryWriteOwner,
    coordinator_source_ref,
};

/// Maps a verified actor to the person it works for. Configuration, so per-person memory is
/// additive. The daemon's mapping decides from the exact credential that authenticated the actor
/// (`memory_people`).
pub trait MemoryPeople {
    /// The person `actor` acts for, or `None`: it then reads and writes shared entries only.
    fn person_for(&self, actor: &MutationActor) -> Option<String>;
}

/// Opens the user-memory home.
pub type OpenHome = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<UserMemoryHome>>>;

#[derive(Clone)]
pub struct MemoryServiceOptions {
    /// Where runs' `run.created` events are read from, to resolve their person.
    pub events: Rc<dyn EventStore>,
    /// The private execution record, whose sealed `run.created` holds the verified actor.
    pub execution: Rc<dyn ExecutionStore>,
    /// The workspace identity: the workspace journal's id and every `project` place here.
    pub workspace: String,
    /// This workspace's repository identity now (`repo_identity` of the remote its configuration
    /// names), the only repo an entry written here may be placed in. Absent or `None`: no repo
    /// entries are written.
    pub repo: Option<Rc<dyn Fn() -> Option<String>>>,
    pub people: Rc<dyn MemoryPeople>,
    /// Opens the daemon owner's user-memory home, bound to the person it is for. Absent: no home
    /// is kept here, and a user entry placed everywhere is refused.
    pub home: Option<OpenHome>,
    pub clock: Option<Rc<dyn Clock>>,
}

/// How far up `parent_run_id` a person is looked for; deeper than any real nesting.
const MAX_RUN_DEPTH: usize = 64;

thread_local! {
    /// The journals that have a writer. A journal that is gone needs no claim.
    static CLAIMED: RefCell<Vec<Weak<dyn MemoryJournal>>> = const { RefCell::new(Vec::new()) };
}

fn is(claim: &Weak<dyn MemoryJournal>, journal: &Rc<dyn MemoryJournal>) -> bool {
    std::ptr::addr_eq(claim.as_ptr(), Rc::as_ptr(journal))
}

/// False when `journal` has a writer already.
fn claim(journal: &Rc<dyn MemoryJournal>) -> bool {
    CLAIMED.with_borrow_mut(|claimed| {
        claimed.retain(|claim| claim.strong_count() > 0);
        if claimed.iter().any(|claim| is(claim, journal)) {
            return false;
        }
        claimed.push(Rc::downgrade(journal));
        true
    })
}

fn give_up(journal: &Rc<dyn MemoryJournal>) {
    CLAIMED.with_borrow_mut(|claimed| claimed.retain(|claim| !is(claim, journal)));
}

/// A refusal: `MEMORY_INVALID`, with `reason` and `details`' own members in its details.
fn refusal(reason: &str, message: impl AsRef<str>, details: Json) -> OrreryError {
    let mut all = json!({ "reason": reason });
    if let (Json::Object(all), Json::Object(details)) = (&mut all, details) {
        all.extend(details);
    }
    OrreryError::new(ErrorCode::MemoryInvalid, message).with_details(all)
}

/// The refusal of a change to entry `entry_id`.
fn entry_refusal(reason: &str, message: impl AsRef<str>, entry_id: &str) -> OrreryError {
    refusal(reason, message, json!({ "entryId": entry_id }))
}

/// One change the service made: when, and the owners of the entries it touched. In-process only:
/// the owners decide who hears of it and never leave the daemon (#1397).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryChange {
    pub at: String,
    pub owners: Vec<MemoryOwner>,
}

/// Constructs the service only with project memory on and a store that keeps a memory journal.
pub fn create_memory_service(
    journal: Option<Rc<dyn MemoryJournal>>,
    options: MemoryServiceOptions,
) -> Result<Option<MemoryService>> {
    match journal {
        Some(journal) if feature_enabled("project-memory") => MemoryService::new(journal, options).map(Some),
        _ => Ok(None),
    }
}

/// Which journal an entry is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kept {
    Workspace,
    /// The user-memory home's.
    Home,
}

/// An entry a write is about, or a forgotten one's owner.
struct Found {
    /// `None` for an entry that was forgotten.
    entry: Option<MemoryEntry>,
    owner: MemoryOwner,
    kept: Kept,
}

/// The person a run works for, with the verified principal of its root run (#1403).
struct RunOwner {
    person: String,
    principal: String,
}

struct Inner {
    journal: Rc<dyn MemoryJournal>,
    options: MemoryServiceOptions,
    clock: Rc<dyn Clock>,
    home: RefCell<Option<Promise<Result<UserMemoryHome>>>>,
    closed: Cell<bool>,
    listeners: Listeners<MemoryChange>,
}

/// Clones are the same service.
#[derive(Clone)]
pub struct MemoryService {
    inner: Rc<Inner>,
}

/// `options.guard`, noting in the cell when it was what refused.
fn watched(guard: Option<WriteGuard>) -> (Option<WriteGuard>, Rc<Cell<bool>>) {
    let refused = Rc::new(Cell::new(false));
    let noted = refused.clone();
    let guard = guard.map(|guard| {
        let watched: WriteGuard = Rc::new(move || guard().inspect_err(|_| noted.set(true)));
        watched
    });
    (guard, refused)
}

impl MemoryService {
    pub fn new(journal: Rc<dyn MemoryJournal>, options: MemoryServiceOptions) -> Result<Self> {
        if !claim(&journal) {
            let message = "project memory already has a writer in this process; close it first";
            return Err(refusal("second-writer", message, json!({})));
        }
        let clock = options.clock.clone().unwrap_or_else(|| Rc::new(SystemClock));
        Ok(MemoryService {
            inner: Rc::new(Inner {
                journal,
                options,
                clock,
                home: RefCell::default(),
                closed: Cell::new(false),
                listeners: Listeners::new(),
            }),
        })
    }

    /// Give up the writer's claim on the journal.
    pub fn close(&self) {
        if !self.inner.closed.replace(true) {
            give_up(&self.inner.journal);
        }
    }

    fn open(&self) -> Result<()> {
        if self.inner.closed.get() {
            return Err(refusal("closed", "this memory service was closed", json!({})));
        }
        Ok(())
    }

    fn journal(&self) -> &dyn MemoryJournal {
        &*self.inner.journal
    }

    fn workspace(&self) -> &str {
        &self.inner.options.workspace
    }

    fn iso_now(&self) -> String {
        self.inner.clock.iso_now()
    }

    /// The person `actor` acts for, if any.
    pub fn person_of(&self, actor: Option<&MutationActor>) -> Option<String> {
        self.inner.options.people.person_for(actor?)
    }

    /// The person run `run_id` works for: its root run's verified actor, mapped. `None` for a
    /// root with no actor, a delegated root, or a principal that is nobody.
    pub async fn person_for_run(&self, run_id: &str) -> Result<Option<String>> {
        Ok(self.owner_of_run(run_id).await?.map(|owner| owner.person))
    }

    async fn owner_of_run(&self, run_id: &str) -> Result<Option<RunOwner>> {
        let options = &self.inner.options;
        let mut seen = HashSet::new();
        let mut current = run_id.to_owned();
        for _ in 0..MAX_RUN_DEPTH {
            if !seen.insert(current.clone()) {
                return Ok(None);
            }
            let created = options
                .events
                .read_types(&current, &[OrreryEventType::RunCreated])
                .await?
                .into_iter()
                .next();
            let Some(event) = created else {
                return Ok(None);
            };
            let OrreryEventPayload::RunCreated(created) = &event.payload else {
                return Ok(None);
            };
            if let Some(parent) = &created.parent_run_id {
                current = parent.clone();
                continue;
            }
            if created.origin.is_some() {
                return Ok(None);
            }
            // Only the sealed copy names the credential; public metadata is never authority.
            if event.execution_payload_ref.as_ref().is_none_or(String::is_empty) {
                return Ok(None);
            }
            let public = created.actor.as_ref().map(|actor| actor.principal_id.clone());
            let sealed = execution_events(vec![event], &*options.execution).await?;
            let Some(OrreryEventPayload::RunCreated(sealed)) = sealed.first().map(|event| &event.payload) else {
                return Ok(None);
            };
            let Some(actor) = sealed
                .actor
                .as_ref()
                .filter(|actor| Some(&actor.principal_id) == public.as_ref())
            else {
                return Ok(None);
            };
            return Ok(self.person_of(Some(actor)).map(|person| RunOwner {
                person,
                principal: actor.principal_id.clone(),
            }));
        }
        Ok(None)
    }

    /// Called after each change this service makes (an add, a level move, a forget, a purge), with
    /// when it was made and whose entries it touched. The owners are for deciding who may hear of
    /// it ([`sees`](Self::sees)); they are never sent on: a listener re-reads what its reader may see.
    pub fn on_change(&self, listener: impl Fn(&MemoryChange) + 'static) -> Subscription {
        self.inner.listeners.subscribe(listener)
    }

    /// Whether `change` can alter what `actor` sees through [`list`](Self::list) (#1397): it touched
    /// a shared entry, or one of the actor's person's own. Another person's change is not even an
    /// event to them: hearing that one happened, and when, is itself something about that person's
    /// memory.
    pub fn sees(&self, actor: Option<&MutationActor>, change: &MemoryChange) -> bool {
        let person = self.person_of(actor);
        change.owners.iter().any(|owner| told(owner, person.as_deref()))
    }

    fn changed(&self, owners: Vec<MemoryOwner>) {
        let at = self.iso_now();
        self.inner.listeners.emit(&MemoryChange { at, owners });
    }

    fn require_person(&self, actor: &MutationActor) -> Result<String> {
        self.open()?;
        self.person_of(Some(actor)).ok_or_else(|| {
            refusal(
                "not-a-person",
                "only a person may change an entry; anyone else may only propose one",
                json!({ "principalId": actor.principal_id }),
            )
        })
    }

    /// The journal an entry belongs in: the person's home for a user entry placed everywhere.
    async fn journal_for(&self, entry: &MemoryEntry) -> Result<Kept> {
        let (MemoryOwner::User(owner), MemoryPlace::Everywhere(_)) = (&entry.owner, &entry.place) else {
            return Ok(Kept::Workspace);
        };
        if self.home_for(Some(&owner.principal)).await?.is_none() {
            let message = "user memory placed everywhere is not kept here";
            return Err(refusal("no-home", message, json!({ "person": owner.principal })));
        }
        Ok(Kept::Home)
    }

    /// Entry `entry_id`, its owner and the journal it is in. With `forgotten`, also an entry that was
    /// forgotten, whose owner is read from the add the journal still holds, whole or redacted.
    async fn find(&self, entry_id: &str, forgotten: bool) -> Result<Found> {
        // The workspace journal first, tombstones included; the home is opened only when the entry is
        // not there, so a home that cannot be opened never blocks a workspace entry.
        if let Some(found) = self.look(Kept::Workspace, entry_id, forgotten).await? {
            return Ok(found);
        }
        if self.inner.options.home.is_some()
            && let Some(found) = self.look(Kept::Home, entry_id, forgotten).await?
        {
            return Ok(found);
        }
        Err(entry_refusal(
            "not-found",
            format!("no memory entry {entry_id}"),
            entry_id,
        ))
    }

    async fn look(&self, kept: Kept, entry_id: &str, forgotten: bool) -> Result<Option<Found>> {
        let state = self.journal_state(kept).await?;
        if let Some(entry) = state.entries.get(entry_id) {
            return Ok(Some(Found {
                owner: entry.owner.clone(),
                entry: Some(MemoryEntry::clone(entry)),
                kept,
            }));
        }
        if !forgotten || !state.forgotten.contains_key(entry_id) {
            return Ok(None);
        }
        let events = self.journal_events(kept).await?;
        let mut added = events.iter().flat_map(added_by);
        let owner = added.find_map(|(id, owner)| (id == entry_id).then(|| owner.clone()));
        Ok(owner.map(|owner| Found {
            entry: None,
            owner,
            kept,
        }))
    }

    async fn journal_state(&self, kept: Kept) -> Result<MemoryState> {
        match kept {
            Kept::Workspace => self.journal().state(self.workspace()).await,
            Kept::Home => self.open_home().await?.state().await,
        }
    }

    async fn journal_events(&self, kept: Kept) -> Result<Vec<MemoryEvent>> {
        match kept {
            Kept::Workspace => self.journal().read(self.workspace()).await,
            Kept::Home => self.open_home().await?.read().await,
        }
    }

    async fn append(
        &self,
        kept: Kept,
        input: MemoryEventInput,
        options: MemoryAppendOptions,
        owners: Vec<MemoryOwner>,
    ) -> Result<MemoryEvent> {
        let event = match kept {
            Kept::Workspace => self.journal().append(self.workspace(), input, options).await?,
            Kept::Home => self.open_home().await?.append(input, options).await?,
        };
        self.changed(owners);
        Ok(event)
    }

    /// Append `entry`'s add, and answer it as the journal holds it.
    async fn append_entry(
        &self,
        kept: Kept,
        entry: MemoryEntry,
        options: MemoryAppendOptions,
        owners: Vec<MemoryOwner>,
    ) -> Result<MemoryEntry> {
        let input = MemoryEventInput {
            origin: entry.origin.clone(),
            payload: orrery_model::MemoryEventMemoryAdded::new(entry).into(),
        };
        match self.append(kept, input, options, owners).await?.payload {
            MemoryEventPayload::MemoryAdded(added) => Ok(added.entry),
            other => {
                let kind = other.event_type();
                Err(OrreryError::plain(format!(
                    "the memory journal answered an add with {}",
                    kind.as_str()
                )))
            }
        }
    }

    async fn purge(&self, kept: Kept, entry_id: &str, owner: MemoryOwner) -> Result<usize> {
        let purged = match kept {
            Kept::Workspace => self.journal().purge(self.workspace(), entry_id).await?,
            Kept::Home => self.open_home().await?.purge(entry_id).await?,
        };
        if purged > 0 {
            self.changed(vec![owner]);
        }
        // Its read counter goes with it; advisory, so a failure here leaves only a count of an id:
        // the next read count write keeps only live entries and drops it then.
        let _ = self.forget_usage(kept, entry_id).await;
        Ok(purged)
    }

    async fn forget_usage(&self, kept: Kept, entry_id: &str) -> Result<()> {
        match kept {
            Kept::Workspace => self.journal().usage().forget(self.workspace(), entry_id).await,
            Kept::Home => {
                let home = self.open_home().await?;
                home.usage().forget(home.id(), entry_id).await
            }
        }
    }

    /// The home of `person`, when one is configured and it is theirs.
    async fn home_for(&self, person: Option<&str>) -> Result<Option<UserMemoryHome>> {
        let Some(person) = person.filter(|_| self.inner.options.home.is_some()) else {
            return Ok(None);
        };
        Ok(Some(self.open_home().await?).filter(|home| home.owner() == person))
    }

    /// The home, opened once: a failure is forgotten, so the next use tries again.
    async fn open_home(&self) -> Result<UserMemoryHome> {
        let opening = self.inner.home.borrow().clone();
        if let Some(opening) = opening {
            return opening.await;
        }
        let Some(open) = &self.inner.options.home else {
            let message = "user memory placed everywhere is not kept here";
            return Err(refusal("no-home", message, json!({})));
        };
        let (opened, this) = (open(), self.clone());
        let opening = Promise::spawn(async move {
            let opened = opened.await;
            if opened.is_err() {
                this.inner.home.take();
            }
            opened
        });
        self.inner.home.replace(Some(opening.clone()));
        opening.await
    }
}

/// Whether `person` may be told of an entry of `owner`: a shared one, or their own.
fn told(owner: &MemoryOwner, person: Option<&str>) -> bool {
    match owner {
        MemoryOwner::Shared(_) => true,
        MemoryOwner::User(user) => Some(user.principal.as_str()) == person,
    }
}

/// A person changes a shared entry, or their own.
fn may_change_owner(person: &str, owner: &MemoryOwner, entry_id: &str) -> Result<()> {
    if told(owner, Some(person)) {
        return Ok(());
    }
    Err(entry_refusal(
        "not-yours",
        format!("entry {entry_id} is another person's"),
        entry_id,
    ))
}

/// The entries `event` added, by id, each with its owner: one alone, or a consolidation's proposals
/// (#1402), whole or redacted. A purge keeps both.
fn added_by(event: &MemoryEvent) -> Vec<(&str, &MemoryOwner)> {
    match &event.payload {
        MemoryEventPayload::MemoryAdded(added) => vec![(&added.entry.id, &added.entry.owner)],
        MemoryEventPayload::MemoryConsolidated(batch) => (batch.entries.iter())
            .map(|entry| (entry.id.as_str(), &entry.owner))
            .collect(),
        MemoryEventPayload::MemoryRedacted(redacted) => match redacted {
            MemoryEventMemoryRedacted::MemoryAdded(added) => vec![(&added.entry.id, &added.entry.owner)],
            MemoryEventMemoryRedacted::MemoryConsolidated(batch) => (batch.entries.iter())
                .map(|entry| match entry {
                    MemoryEventMemoryRedactedMemoryConsolidatedEntries::MemoryEntry(entry) => {
                        (entry.id.as_str(), &entry.owner)
                    }
                    MemoryEventMemoryRedactedMemoryConsolidatedEntries::RedactedMemoryEntry(entry) => {
                        (entry.id.as_str(), &entry.owner)
                    }
                })
                .collect(),
            MemoryEventMemoryRedacted::MemoryMarkedStale(_) | MemoryEventMemoryRedacted::MemoryLevelMoved(_) => {
                Vec::new()
            }
        },
        MemoryEventPayload::MemoryActivated(_)
        | MemoryEventPayload::MemoryConfirmed(_)
        | MemoryEventPayload::MemoryMarkedStale(_)
        | MemoryEventPayload::MemorySuperseded(_)
        | MemoryEventPayload::MemoryLevelMoved(_)
        | MemoryEventPayload::MemoryHeld(_)
        | MemoryEventPayload::MemoryForgotten(_) => Vec::new(),
    }
}
