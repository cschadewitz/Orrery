//! What people, agents and coordinators write: notes, proposals, and a person's decisions on them.

use orrery_base::{Json, Result, finish, json};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::memory::{MemorySessionPlace, narrowest_place};
use orrery_js::{json as js, number, string};
use orrery_model::{
    MEMORY_TOPIC_SCHEMA, MemoryEntry, MemoryEvent, MemoryEventInput, MemoryEventMemoryActivated,
    MemoryEventMemoryForgotten, MemoryEventMemoryLevelMoved, MemoryEventPayload, MemoryKind, MemoryLevel, MemoryOrigin,
    MemoryOriginKind, MemoryOwner, MemoryOwnerShared, MemoryOwnerUser, MemoryPlace, MemorySource, MemorySourceKind,
    MemoryStatus, MemoryTopic, MemoryTrust, MemoryVisibility, MutationActor,
};
use orrery_schema::Parse;
use orrery_store::MemoryAppendOptions;

use super::{Kept, MemoryService, entry_refusal, may_change_owner, refusal};

/// Whose a new entry is. The service decides who "mine" is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MemoryWriteOwner {
    #[default]
    Shared,
    /// The writer's own entry (needs a person).
    User,
}

/// What a caller says about a new entry. Never who it belongs to beyond "mine" or "shared".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryWrite {
    pub kind: MemoryKind,
    pub text: String,
    pub why: Option<String>,
    pub topic: Option<String>,
    pub owner: MemoryWriteOwner,
    pub place: MemoryPlace,
    pub visibility: Option<MemoryVisibility>,
}

impl MemoryWrite {
    /// A shared note.
    pub fn new(kind: MemoryKind, text: &str, place: MemoryPlace) -> Self {
        MemoryWrite {
            kind,
            text: text.to_owned(),
            why: None,
            topic: None,
            owner: MemoryWriteOwner::Shared,
            place,
            visibility: None,
        }
    }
}

/// A note an agent or a coordinator proposes. The service decides the rest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryNote {
    pub kind: MemoryKind,
    pub text: String,
    pub why: Option<String>,
    pub topic: Option<String>,
}

/// The coordinator's tool call that proposes a note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinatorCall {
    pub thread_id: String,
    pub call_id: String,
    pub agent_id: Option<String>,
}

/// A pin's or unpin's options: its reason, redacted with the append's `secrets` like an entry's text.
#[derive(Clone, Default)]
pub struct MemoryLevelOptions {
    pub reason: Option<String>,
    pub append: MemoryAppendOptions,
}

/// What a forget did: whether it wrote the tombstone, and how many events it purged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryForgotten {
    pub forgotten: bool,
    pub purged: usize,
}

/// The source a coordinator's proposal cites: the thread and the tool call that made it (#1905).
pub fn coordinator_source_ref(thread_id: &str, call_id: &str) -> String {
    format!("{thread_id}/{call_id}")
}

/// Whether `secret`, as run redaction sees it, appears in `text`.
fn secret_in(text: &str, secret: &Json) -> bool {
    match secret {
        Json::Null => false,
        Json::Bool(secret) => text.contains(if *secret { "true" } else { "false" }),
        Json::Number(secret) => secret
            .as_f64()
            .is_some_and(|secret| text.contains(&number::to_string(secret))),
        Json::String(secret) => !secret.is_empty() && text.contains(secret),
        Json::Array(secrets) => secrets.iter().any(|secret| secret_in(text, secret)),
        Json::Object(secrets) => {
            (secrets.iter()).any(|(key, value)| (!key.is_empty() && text.contains(key)) || secret_in(text, value))
        }
    }
}

pub(super) fn holds_secret(text: &str, secrets: &[Json]) -> bool {
    secrets.iter().any(|secret| secret_in(text, secret))
}

pub(super) fn parse_topic(topic: Option<String>) -> Result<Option<MemoryTopic>> {
    let parse = |topic| Ok(MEMORY_TOPIC_SCHEMA.read(&Json::String(topic))?);
    topic.map(parse).transpose()
}

fn origin(actor: &MutationActor) -> MemoryOrigin {
    MemoryOrigin {
        actor: Some(actor.principal_id.clone()),
        ..MemoryOrigin::new(MemoryOriginKind::Person)
    }
}

/// The caller's options without its secrets, for an event that holds no text.
fn guarded(options: &MemoryAppendOptions) -> MemoryAppendOptions {
    MemoryAppendOptions {
        secrets: Vec::new(),
        guard: options.guard.clone(),
    }
}

/// Where a new entry goes besides its own journal.
#[derive(Default)]
struct Replacing {
    supersedes: Vec<String>,
    /// The journal of the entry it replaces, which it must be in.
    kept: Option<Kept>,
    owners: Vec<MemoryOwner>,
}

impl MemoryService {
    /// A note an agent step of run `run_id` proposes with `memory_propose` (#1401): always a
    /// proposal, private, inferred, placed where the run works (its repo when the run's scope names
    /// one, else the project), and sourced to the run. It stays in the run's own audience until a
    /// person accepts it: it is the own entry of the person the run works for, so no other reader
    /// lists it, and a run that works for nobody (a bounded client's, a delegated one) cannot
    /// propose at all. The caller redacts the text first; the agent's output is untrusted.
    /// `options.guard` runs under the journal's lock just before the write.
    pub async fn propose_from_run(
        &self,
        run_id: &str,
        agent_id: &str,
        place: &MemorySessionPlace,
        note: MemoryNote,
        options: MemoryAppendOptions,
    ) -> Result<MemoryEntry> {
        self.open()?;
        let topic = parse_topic(note.topic.clone())?;
        let (this, run_id, place) = (self.clone(), run_id.to_owned(), place.clone());
        let mut origin = MemoryOrigin::new(MemoryOriginKind::Agent);
        origin.actor = Some(agent_id.to_owned());
        origin.run_id = Some(run_id.clone());
        finish(async move {
            let Some(person) = this.person_for_run(&run_id).await? else {
                let message = "only a run working for a person may propose a note";
                return Err(refusal("not-a-person", message, json!({ "runId": run_id })));
            };
            let source = MemorySource::new(MemorySourceKind::Run, run_id);
            this.propose(person, &place, MemoryNote { topic, ..note }, source, origin, options)
                .await
        })
        .await
    }

    /// A note a coordinator thread of `actor` proposes with `memory_propose` (#1905): like a step's
    /// ([`propose_from_run`](Self::propose_from_run)), always a proposal, private, inferred, the own
    /// entry of `actor`'s person and placed where the thread works (the repo when its scope names
    /// one, else the project). It is sourced to the thread's tool call (`event`,
    /// `<thread_id>/<call_id>`), so the journal can be asked whether a write whose answer was lost
    /// landed ([`coordinator_proposal`](Self::coordinator_proposal)). Nothing here admits it: it
    /// waits for a person under every `memory.admission` method. An actor that maps to no person
    /// cannot propose. The text is the agent's and untrusted: `options.secrets` are redacted from the
    /// text and why by the journal, and a topic holding one is dropped. `options.guard` runs under
    /// the journal's lock just before the write.
    pub async fn propose_from_coordinator(
        &self,
        actor: &MutationActor,
        from: &CoordinatorCall,
        place: &MemorySessionPlace,
        note: MemoryNote,
        options: MemoryAppendOptions,
    ) -> Result<MemoryEntry> {
        self.open()?;
        let topic = parse_topic(note.topic.clone())?.filter(|topic| !holds_secret(topic, &options.secrets));
        let Some(person) = self.person_of(Some(actor)) else {
            let message = "only a coordinator working for a person may propose a note";
            return Err(refusal("not-a-person", message, json!({ "threadId": from.thread_id })));
        };
        let mut origin = MemoryOrigin::new(MemoryOriginKind::Agent);
        origin.actor = from.agent_id.clone();
        let source_ref = coordinator_source_ref(&from.thread_id, &from.call_id);
        let source = MemorySource::new(MemorySourceKind::Event, source_ref);
        let (this, place) = (self.clone(), place.clone());
        finish(async move {
            this.propose(person, &place, MemoryNote { topic, ..note }, source, origin, options)
                .await
        })
        .await
    }

    /// Write `note` as `person`'s private proposal, learned at `place` from `source`.
    async fn propose(
        &self,
        person: String,
        place: &MemorySessionPlace,
        note: MemoryNote,
        source: MemorySource,
        origin: MemoryOrigin,
        options: MemoryAppendOptions,
    ) -> Result<MemoryEntry> {
        let now = self.iso_now();
        let source = MemorySource {
            at: Some(now.clone()),
            ..source
        };
        let entry = self.proposal(&person, place, note, vec![source], origin, now);
        let owners = vec![entry.owner.clone()];
        self.append_entry(Kept::Workspace, entry, options, owners).await
    }

    /// `person`'s private proposal of `note`: inferred, a plain note, and not in any journal yet.
    pub(super) fn proposal(
        &self,
        person: &str,
        place: &MemorySessionPlace,
        note: MemoryNote,
        sources: Vec<MemorySource>,
        origin: MemoryOrigin,
        now: String,
    ) -> MemoryEntry {
        let owner = MemoryOwnerUser {
            principal: person.to_owned(),
        };
        let mut entry = MemoryEntry::new(
            self.new_entry_id(),
            note.kind,
            owner.into(),
            narrowest_place(place),
            note.text,
            sources,
            MemoryTrust::Inferred,
            now.clone(),
            origin,
            now.clone(),
            now,
        );
        entry.why = note.why;
        entry.topic = note.topic;
        entry
    }

    fn new_entry_id(&self) -> String {
        let now = u64::try_from(self.inner.clock.now()).unwrap_or(0);
        new_id_at(IdPrefix::Memory, now)
    }

    /// The entry the workspace journal holds as proposed by coordinator call `call_id` of thread
    /// `thread_id`, if any: how a proposal whose write failed after it may have landed is reconciled.
    pub async fn coordinator_proposal(&self, thread_id: &str, call_id: &str) -> Result<Option<MemoryEntry>> {
        self.open()?;
        let source_ref = coordinator_source_ref(thread_id, call_id);
        let events = self.journal_events(Kept::Workspace).await?;
        Ok(events.into_iter().find_map(|event| {
            let MemoryEventPayload::MemoryAdded(added) = event.payload else {
                return None;
            };
            let mut sources = added.entry.sources.iter();
            let cited = sources.any(|source| source.kind == MemorySourceKind::Event && source.r#ref == source_ref);
            cited.then_some(added.entry)
        }))
    }

    /// A new entry. From a person: active at once, trust `stated`. From any other principal: a
    /// proposal, and shared only.
    pub async fn add(
        &self,
        actor: &MutationActor,
        write: MemoryWrite,
        options: MemoryAppendOptions,
    ) -> Result<MemoryEntry> {
        let (this, actor) = (self.clone(), actor.clone());
        finish(async move { this.add_entry(&actor, write, Replacing::default(), options).await }).await
    }

    /// A new entry that replaces `entry_id`, in the same journal. Only a person, over an entry they
    /// may change.
    pub async fn supersede(
        &self,
        actor: &MutationActor,
        entry_id: &str,
        write: MemoryWrite,
        options: MemoryAppendOptions,
    ) -> Result<MemoryEntry> {
        let person = self.require_person(actor)?;
        let (this, actor, entry_id) = (self.clone(), actor.clone(), entry_id.to_owned());
        finish(async move {
            let target = this.find(&entry_id, false).await?;
            may_change_owner(&person, &target.owner, &entry_id)?;
            let replacing = Replacing {
                supersedes: vec![entry_id],
                kept: Some(target.kept),
                owners: vec![target.owner],
            };
            this.add_entry(&actor, write, replacing, options).await
        })
        .await
    }

    /// A person accepts a proposal (#1403): it becomes active with trust `confirmed` and the person
    /// recorded, and replaces the note it names, if any. With `text` in other words, the person's
    /// wording is kept instead (trust `stated`): one new note that supersedes the proposal and the
    /// note it names, in a single journal event, so an interrupted accept changes neither. Only a
    /// person, over a proposal that is theirs or shared, and a replaced note they may change too.
    pub async fn accept(
        &self,
        actor: &MutationActor,
        entry_id: &str,
        text: Option<String>,
        options: MemoryAppendOptions,
    ) -> Result<MemoryEntry> {
        let person = self.require_person(actor)?;
        let (this, actor, entry_id) = (self.clone(), actor.clone(), entry_id.to_owned());
        finish(async move { this.do_accept(&actor, &person, entry_id, text, options).await }).await
    }

    async fn do_accept(
        &self,
        actor: &MutationActor,
        person: &str,
        entry_id: String,
        text: Option<String>,
        options: MemoryAppendOptions,
    ) -> Result<MemoryEntry> {
        let target = self.find(&entry_id, false).await?;
        may_change_owner(person, &target.owner, &entry_id)?;
        let entry = target.entry.ok_or_else(|| not_found(&entry_id))?;
        if entry.status != MemoryStatus::Proposed {
            return Err(not_proposed(&entry));
        }
        let mut owners = vec![target.owner];
        if let Some(replaces) = &entry.replaces {
            let state = self.journal_state(target.kept).await?;
            let current = |entry: &&std::sync::Arc<MemoryEntry>| {
                matches!(entry.status, MemoryStatus::Active | MemoryStatus::Stale)
            };
            let Some(replaced) = state.entries.get(replaces).filter(current) else {
                let message = format!("the note {replaces} it would replace is no longer active; reject it instead");
                return Err(entry_refusal("replaced-gone", message, &entry_id));
            };
            may_change_owner(person, &replaced.owner, replaces)?;
            owners.push(replaced.owner.clone());
        }
        let text = text
            .as_deref()
            .map(string::trim)
            .filter(|text| !text.is_empty() && *text != entry.text);
        if let Some(text) = text {
            let write = MemoryWrite {
                kind: entry.kind,
                text: text.to_owned(),
                why: entry.why,
                topic: entry.topic,
                owner: match entry.owner {
                    MemoryOwner::User(_) => MemoryWriteOwner::User,
                    MemoryOwner::Shared(_) => MemoryWriteOwner::Shared,
                },
                place: entry.place,
                visibility: Some(entry.visibility),
            };
            let replacing = Replacing {
                supersedes: std::iter::once(entry_id).chain(entry.replaces).collect(),
                kept: Some(target.kept),
                owners,
            };
            return self.add_entry(actor, write, replacing, options).await;
        }
        let input = MemoryEventInput {
            origin: origin(actor),
            payload: MemoryEventMemoryActivated {
                entry_id: entry_id.clone(),
            }
            .into(),
        };
        self.append(target.kept, input, guarded(&options), owners).await?;
        let accepted = self.find(&entry_id, false).await?;
        accepted.entry.ok_or_else(|| not_found(&entry_id))
    }

    /// A person rejects a proposal (#1403): it is forgotten, and its text purged.
    pub async fn reject(&self, actor: &MutationActor, entry_id: &str) -> Result<MemoryForgotten> {
        let person = self.require_person(actor)?;
        let (this, actor, entry_id) = (self.clone(), actor.clone(), entry_id.to_owned());
        finish(async move {
            let target = this.find(&entry_id, true).await?;
            may_change_owner(&person, &target.owner, &entry_id)?;
            if let Some(entry) = target.entry.filter(|entry| entry.status != MemoryStatus::Proposed) {
                return Err(not_proposed(&entry));
            }
            this.do_forget(&actor, &entry_id).await
        })
        .await
    }

    /// Undo an admission the policy made (#1403): the note is forgotten and its text purged, so it is
    /// gone from the next brief. Only a person, over their own note, and only while it is still the
    /// policy's: a note a person has since accepted, changed or replaced is theirs to forget.
    pub async fn undo(&self, actor: &MutationActor, entry_id: &str) -> Result<MemoryForgotten> {
        let person = self.require_person(actor)?;
        let (this, actor, entry_id) = (self.clone(), actor.clone(), entry_id.to_owned());
        finish(async move {
            let target = this.find(&entry_id, false).await?;
            may_change_owner(&person, &target.owner, &entry_id)?;
            let events = this.journal_events(target.kept).await?;
            let admission = events.iter().rfind(|event| {
                matches!(&event.payload, MemoryEventPayload::MemoryActivated(activated) if activated.entry_id == entry_id)
            });
            let by_policy = admission.is_some_and(|event| event.origin.kind == MemoryOriginKind::Policy);
            if !by_policy || target.entry.is_none_or(|entry| entry.status != MemoryStatus::Active) {
                let message =
                    format!("entry {entry_id} was not admitted by the policy, or is no longer as it admitted it");
                return Err(entry_refusal("not-admitted", message, &entry_id));
            }
            this.do_forget(&actor, &entry_id).await
        })
        .await
    }

    /// Move an entry to L3, the pinned core. Only a person. `reason` is redacted like an entry's text.
    pub async fn pin(&self, actor: &MutationActor, entry_id: &str, options: MemoryLevelOptions) -> Result<MemoryEvent> {
        self.move_level(actor, entry_id, MemoryLevel::L3, "pinned by hand", options)
            .await
    }

    /// Move a pinned entry back to L1. Only a person.
    pub async fn unpin(
        &self,
        actor: &MutationActor,
        entry_id: &str,
        options: MemoryLevelOptions,
    ) -> Result<MemoryEvent> {
        self.move_level(actor, entry_id, MemoryLevel::L1, "unpinned by hand", options)
            .await
    }

    async fn move_level(
        &self,
        actor: &MutationActor,
        entry_id: &str,
        to: MemoryLevel,
        reason: &str,
        options: MemoryLevelOptions,
    ) -> Result<MemoryEvent> {
        let person = self.require_person(actor)?;
        refuse_secrets(actor, &[], &options.append)?;
        let reason = options.reason.unwrap_or_else(|| reason.to_owned());
        let (this, origin, entry_id) = (self.clone(), origin(actor), entry_id.to_owned());
        finish(async move {
            let target = this.find(&entry_id, false).await?;
            may_change_owner(&person, &target.owner, &entry_id)?;
            let from = target.entry.ok_or_else(|| not_found(&entry_id))?.level;
            let moved = MemoryEventMemoryLevelMoved {
                entry_id,
                from,
                to,
                reason,
            };
            let input = MemoryEventInput {
                origin,
                payload: moved.into(),
            };
            this.append(target.kept, input, options.append, vec![target.owner])
                .await
        })
        .await
    }

    /// Forget an entry and purge its content from the stored journal: what a person asks for when
    /// they say forget. Only a person, over an entry they may change.
    pub async fn forget(&self, actor: &MutationActor, entry_id: &str) -> Result<MemoryForgotten> {
        let (this, actor, entry_id) = (self.clone(), actor.clone(), entry_id.to_owned());
        finish(async move { this.do_forget(&actor, &entry_id).await }).await
    }

    async fn do_forget(&self, actor: &MutationActor, entry_id: &str) -> Result<MemoryForgotten> {
        let person = self.require_person(actor)?;
        let target = self.find(entry_id, true).await?;
        may_change_owner(&person, &target.owner, entry_id)?;
        let forgotten = target.entry.is_some();
        if forgotten {
            let input = MemoryEventInput {
                origin: origin(actor),
                payload: MemoryEventMemoryForgotten {
                    entry_id: entry_id.to_owned(),
                }
                .into(),
            };
            let owners = vec![target.owner.clone()];
            self.append(target.kept, input, MemoryAppendOptions::default(), owners)
                .await?;
        }
        // Idempotent: a forget whose purge failed is finished by asking again.
        let purged = self.purge(target.kept, entry_id, target.owner).await?;
        Ok(MemoryForgotten { forgotten, purged })
    }

    async fn add_entry(
        &self,
        actor: &MutationActor,
        write: MemoryWrite,
        replacing: Replacing,
        options: MemoryAppendOptions,
    ) -> Result<MemoryEntry> {
        self.open()?;
        let person = self.person_of(Some(actor));
        let place = MemoryPlace::parse(&js::to_value(&write.place))?;
        let topic = parse_topic(write.topic)?;
        match &place {
            MemoryPlace::Project(project) if project.workspace != self.workspace() => {
                let message = "a project entry here is placed in this workspace";
                return Err(refusal(
                    "other-workspace",
                    message,
                    json!({ "workspace": project.workspace }),
                ));
            }
            MemoryPlace::Repo(repo) => {
                let configured = self.inner.options.repo.as_ref().and_then(|configured| configured());
                if configured.as_ref() != Some(&repo.repo) {
                    let message = "a repo entry here is placed in this workspace's configured repository";
                    return Err(refusal("other-repo", message, json!({})));
                }
            }
            MemoryPlace::Project(_) | MemoryPlace::Everywhere(_) => {}
        }
        let owner: MemoryOwner = match (write.owner, &person) {
            (MemoryWriteOwner::Shared, _) => MemoryOwnerShared {}.into(),
            (MemoryWriteOwner::User, Some(person)) => MemoryOwnerUser {
                principal: person.clone(),
            }
            .into(),
            (MemoryWriteOwner::User, None) => {
                let details = json!({ "principalId": actor.principal_id });
                return Err(refusal("not-a-person", "only a person has their own memory", details));
            }
        };
        let place_name = match &place {
            MemoryPlace::Everywhere(_) => None,
            MemoryPlace::Project(project) => Some(project.workspace.as_str()),
            MemoryPlace::Repo(repo) => Some(repo.repo.as_str()),
        };
        let principal = match &owner {
            MemoryOwner::Shared(_) => None,
            MemoryOwner::User(user) => Some(user.principal.as_str()),
        };
        let metadata = [
            topic.as_deref(),
            Some(place.kind()),
            place_name,
            Some(owner.kind()),
            principal,
        ];
        refuse_secrets(actor, &metadata, &options)?;
        let now = self.iso_now();
        let source = MemorySource {
            at: Some(now.clone()),
            ..MemorySource::new(MemorySourceKind::Statement, actor.principal_id.clone())
        };
        let mut entry = MemoryEntry::new(
            self.new_entry_id(),
            write.kind,
            owner.clone(),
            place,
            write.text,
            vec![source],
            MemoryTrust::Stated,
            now.clone(),
            origin(actor),
            now.clone(),
            now,
        );
        entry.why = write.why;
        entry.topic = topic;
        if person.is_some() {
            entry.status = MemoryStatus::Active;
        }
        entry.visibility = write.visibility.unwrap_or(MemoryVisibility::Private);
        entry.supersedes = replacing.supersedes;
        let kept = self.journal_for(&entry).await?;
        if replacing.kept.is_some_and(|same| same != kept) {
            let message = "a replacement keeps the owner and place kind of the entry it replaces; copy it instead";
            let replaced = entry.supersedes.first().map_or("", String::as_str);
            return Err(entry_refusal("other-journal", message, replaced));
        }
        // A replacement also changes the replaced entry's status, which its owner's readers see.
        let owners = std::iter::once(owner).chain(replacing.owners).collect();
        self.append_entry(kept, entry, options, owners).await
    }
}

fn not_found(entry_id: &str) -> orrery_base::OrreryError {
    entry_refusal("not-found", format!("no memory entry {entry_id}"), entry_id)
}

fn not_proposed(entry: &MemoryEntry) -> orrery_base::OrreryError {
    let message = format!("entry {} is {}, not a proposal", entry.id, entry.status.as_str());
    entry_refusal("not-proposed", message, &entry.id)
}

/// Refuse a write whose stored metadata would hold one of the write's secrets: the journal redacts
/// text, why, quotes and reasons, and nothing else. Ids and sources are made here from the actor,
/// which is checked too.
fn refuse_secrets(actor: &MutationActor, metadata: &[Option<&str>], options: &MemoryAppendOptions) -> Result<()> {
    let actor = Some(actor.principal_id.as_str());
    let mut values = metadata.iter().copied().chain([actor]).flatten();
    if values.any(|value| holds_secret(value, &options.secrets)) {
        let message = "a memory entry's topic, place or owner cannot hold a secret";
        return Err(refusal("secret-in-metadata", message, json!({})));
    }
    Ok(())
}
