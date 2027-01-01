//! The memory service against the TypeScript one (rust/vectors/memory/service.rec.mjs): walks over
//! made-up calls of every method, with runs of several people, a user-memory home on disk, writes that
//! fail or lose their answer, and other processes that journal in between. Then the memory tools'
//! server, and what a step's brief may cover.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use orrery_base::{
    AbortController, AbortSignal, Clock, ErrorCode, Json, JsonObject, OrreryError, Result, iso_from_ms, json,
};
use orrery_contracts::agents::{LocalMcpCallContext, LocalMcpServer};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::memory::*;
use orrery_hooks::lifecycle::completion_gates::{MemoryAdmittingEntry, MemoryAdmittingGate, MemoryAdmittingVerdict};
use orrery_js::json::{parse, stringify, to_value};
use orrery_memory::*;
use orrery_model::*;
use orrery_schema::Parse;
use orrery_store::*;
use orrery_testkit::local;
use orrery_vectors::{Answer, load};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tempfile::TempDir;

use super::private_home;
use super::support::{OWNER, WORKSPACE, append};

const RILEY: &str = "riley";
/// 2026-01-05T09:00:00.000Z
const START: i64 = 1_767_603_600_000;

/// Who calls, by name: the principal, the credential, and the person it is.
const ACTORS: [(&str, &str, Option<&str>, Option<&str>); 6] = [
    ("owner", OWNER, Some("cred-app"), Some(OWNER)),
    ("phone", OWNER, Some("cred-phone"), Some(OWNER)),
    ("loopback", "local-unauthenticated", None, Some(OWNER)),
    ("riley", RILEY, Some("cred-riley"), Some(RILEY)),
    ("revoked", OWNER, Some("cred-old"), None),
    ("bot", "adapter-bot", Some("cred-bot"), None),
];

fn actor(name: &str) -> MutationActor {
    let known = ACTORS.iter().find(|(known, ..)| *known == name);
    let (_, principal, credential, _) = known.unwrap();
    MutationActor {
        principal_id: (*principal).to_owned(),
        credential_id: credential.map(str::to_owned),
        via: None,
    }
}

struct People;

impl MemoryPeople for People {
    fn person_for(&self, actor: &MutationActor) -> Option<String> {
        let (.., person) = ACTORS.iter().find(|(_, principal, credential, _)| {
            *principal == actor.principal_id && *credential == actor.credential_id.as_deref()
        })?;
        person.map(str::to_owned)
    }
}

/// Time stands still in a call, and each id made in it still comes after the one before.
struct WalkClock {
    time: Cell<i64>,
    made: Cell<i64>,
}

impl Clock for WalkClock {
    fn now(&self) -> i64 {
        self.time.get() + self.made.replace(self.made.get() + 1)
    }
    fn iso_now(&self) -> String {
        iso_from_ms(self.time.get())
    }
}

/// `value[key]` as a `T`, when it is there.
fn some<T: DeserializeOwned>(value: &Json, key: &str) -> Option<T> {
    let value = value.get(key)?.clone();
    Some(serde_json::from_value(value).unwrap_or_else(|e| panic!("{key}: {e}")))
}

#[track_caller]
fn need<T: DeserializeOwned>(value: &Json, key: &str) -> T {
    some(value, key).unwrap_or_else(|| panic!("no {key}: {value}"))
}

fn refusal(error: &OrreryError) -> Json {
    let mut refusal = JsonObject::new();
    if error.is_orrery() {
        refusal.insert("code".into(), json!(error.code().as_str()));
    }
    refusal.insert("message".into(), json!(error.message()));
    if let Some(details) = error.details() {
        refusal.insert("details".into(), Json::Object(details.clone()));
    }
    Json::Object(refusal)
}

/// `value` with each object's keys in order, but for an error's details, which stay as they are.
fn in_order(value: Json) -> Json {
    match value {
        Json::Array(items) => items.into_iter().map(in_order).collect(),
        Json::Object(fields) => {
            let mut fields: Vec<_> = fields.into_iter().collect();
            fields.sort_by(|(a, _), (b, _)| a.cmp(b));
            let ordered = fields.into_iter().map(|(key, value)| {
                let value = if key == "details" { value } else { in_order(value) };
                (key, value)
            });
            Json::Object(ordered.collect())
        }
        plain => plain,
    }
}

/// What holds outside the service: both journals as they are stored, and the entries made so far.
struct World {
    clock: Rc<WalkClock>,
    raw: Rc<dyn MemoryJournal>,
    home: Option<UserMemoryHome>,
    /// The entries made so far, by id.
    known: RefCell<Vec<String>>,
    /// How what other processes journaled in this call was answered.
    outsiders: RefCell<Vec<Json>>,
}

impl World {
    fn resolve(&self, value: &Json) -> Json {
        match value {
            Json::Array(items) => items.iter().map(|item| self.resolve(item)).collect(),
            Json::Object(fields) => {
                let resolved = fields.iter().map(|(key, item)| (key.clone(), self.resolve(item)));
                Json::Object(resolved.collect())
            }
            Json::String(text) if text == "$new" => {
                json!(new_id_at(IdPrefix::Memory, self.clock.now().try_into().unwrap()))
            }
            Json::String(text) if text == "$now" => json!(self.clock.iso_now()),
            Json::String(text) => {
                let nth = text.strip_prefix('#').and_then(|nth| nth.parse::<usize>().ok());
                let known = self.known.borrow();
                nth.map_or_else(
                    || value.clone(),
                    |nth| json!(known.get(nth).map_or("mem_none", String::as_str)),
                )
            }
            plain => plain.clone(),
        }
    }

    async fn stored(&self) -> [Vec<MemoryEvent>; 2] {
        let home = match &self.home {
            Some(home) => home.read().await.unwrap(),
            None => Vec::new(),
        };
        [self.raw.read(WORKSPACE).await.unwrap(), home]
    }

    /// The entries of both journals, by id.
    async fn entries(&self) -> IndexMap<String, Arc<MemoryEntry>> {
        let mut entries = (*self.raw.state(WORKSPACE).await.unwrap().entries).clone();
        if let Some(home) = &self.home {
            entries.extend((*home.state().await.unwrap().entries).clone());
        }
        entries
    }

    /// Journal `events` as another process would, and say how each was answered.
    async fn outside(&self, events: &Json) {
        for event in events.as_array().unwrap() {
            let input: MemoryEventInput = serde_json::from_value(self.resolve(event)).unwrap();
            let options = MemoryAppendOptions::default();
            let journaled = match &self.home {
                Some(home) if event.get("home").is_some() => home.append(input, options).await,
                _ => self.raw.append(WORKSPACE, input, options).await,
            };
            let answer = journaled.map_or_else(|error| refusal(&error), |_| Json::Null);
            self.outsiders.borrow_mut().push(answer);
        }
    }

    async fn learn(&self) {
        let mut known = self.known.borrow().clone();
        for event in self.stored().await.iter().flatten() {
            let payload = to_value(&event.payload);
            let added = payload.get("entry").into_iter();
            for entry in added.chain(payload.get("entries").and_then(Json::as_array).into_iter().flatten()) {
                let id = need(entry, "id");
                if !known.contains(&id) {
                    known.push(id);
                }
            }
        }
        self.known.replace(known);
    }

    /// The ids of `entries`, each only when it is as the journal holds it now; whole otherwise.
    async fn shown<'a>(&self, entries: impl IntoIterator<Item = &'a MemoryEntry>) -> Json {
        let held = self.entries().await;
        let shown = entries.into_iter().map(|entry| match held.get(&entry.id) {
            Some(held) if **held == *entry => json!(entry.id),
            _ => to_value(entry),
        });
        shown.collect()
    }
}

/// What goes wrong in a call.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Faults {
    /// The write of this number fails.
    append: Option<usize>,
    /// The write of this number lands, and then fails.
    late: Option<usize>,
    /// Reads fail once a write has.
    read_after: bool,
    read: bool,
    state: bool,
    purge: bool,
    usage: bool,
    forget_usage: bool,
    home: bool,
}

/// The workspace's journal, which fails where a call says, or changes just before a call's first write.
struct WalkJournal {
    world: Rc<World>,
    usage: Rc<WalkUsage>,
    faults: Rc<Cell<Faults>>,
    race: RefCell<Option<Json>>,
    appends: Cell<usize>,
    failed: Cell<bool>,
}

fn gone(message: &str) -> OrreryError {
    OrreryError::plain(message)
}

impl WalkJournal {
    fn arm(&self, faults: Faults, race: Option<Json>) {
        self.faults.set(faults);
        self.race.replace(race);
        self.appends.set(0);
        self.failed.set(false);
    }

    /// The number of the write that begins.
    async fn before(&self) -> Result<usize> {
        let race = self.race.take();
        if let Some(race) = race {
            self.world.outside(&race).await;
        }
        let nth = self.appends.replace(self.appends.get() + 1);
        if self.faults.get().append == Some(nth) {
            self.failed.set(true);
            return Err(gone("the disk is full"));
        }
        Ok(nth)
    }

    fn after<T>(&self, nth: usize, written: T) -> Result<T> {
        if self.faults.get().late == Some(nth) {
            self.failed.set(true);
            return Err(gone("the answer was lost"));
        }
        Ok(written)
    }
}

#[async_trait(?Send)]
impl MemoryJournal for WalkJournal {
    async fn append(&self, id: &str, input: MemoryEventInput, options: MemoryAppendOptions) -> Result<MemoryEvent> {
        let nth = self.before().await?;
        self.after(nth, self.world.raw.append(id, input, options).await?)
    }
    async fn append_consolidation(
        &self,
        id: &str,
        input: MemoryEventInput,
        options: MemoryAppendOptions,
    ) -> Result<UniqueAppend<MemoryEvent>> {
        let nth = self.before().await?;
        self.after(nth, self.world.raw.append_consolidation(id, input, options).await?)
    }
    async fn read(&self, id: &str) -> Result<Vec<MemoryEvent>> {
        let faults = self.faults.get();
        if faults.read || (faults.read_after && self.failed.get()) {
            return Err(gone("the journal is gone"));
        }
        self.world.raw.read(id).await
    }
    async fn state(&self, id: &str) -> Result<MemoryState> {
        if self.faults.get().state {
            return Err(gone("the journal is gone"));
        }
        self.world.raw.state(id).await
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.world.raw.list().await
    }
    async fn purge(&self, id: &str, entry_id: &str) -> Result<usize> {
        if self.faults.get().purge {
            return Err(gone("the disk went away"));
        }
        self.world.raw.purge(id, entry_id).await
    }
    fn usage(&self) -> Rc<dyn MemoryUsageLog> {
        self.usage.clone()
    }
}

struct WalkUsage {
    raw: Rc<dyn MemoryUsageLog>,
    faults: Rc<Cell<Faults>>,
}

impl WalkUsage {
    fn there(&self) -> Result<&dyn MemoryUsageLog> {
        if self.faults.get().usage {
            return Err(gone("the counters are gone"));
        }
        Ok(&*self.raw)
    }
}

#[async_trait(?Send)]
impl MemoryUsageLog for WalkUsage {
    async fn read(&self, id: &str) -> Result<MemoryUsageCounts> {
        self.there()?.read(id).await
    }
    async fn record(&self, id: &str, entry_ids: &[String], at: &str, live: &IndexSet<String>) -> Result<()> {
        self.there()?.record(id, entry_ids, at, live).await
    }
    async fn forget(&self, id: &str, entry_id: &str) -> Result<()> {
        if self.faults.get().forget_usage {
            return Err(gone("the counters are gone"));
        }
        self.there()?.forget(id, entry_id).await
    }
    async fn declines(&self, id: &str) -> Result<MemoryPinDeclines> {
        self.there()?.declines(id).await
    }
    async fn decline(
        &self,
        id: &str,
        entry_id: &str,
        decline: MemoryPinDecline,
        live: &IndexSet<String>,
    ) -> Result<()> {
        self.there()?.decline(id, entry_id, decline, live).await
    }
}

/// A walk being played.
struct Walk {
    input: Json,
    dir: TempDir,
    world: Rc<World>,
    journal: Rc<WalkJournal>,
    stores: Stores,
    memory: MemoryService,
    told: Rc<RefCell<Vec<MemoryChange>>>,
    guarded: Rc<Cell<i64>>,
    extra: JsonObject,
}

async fn open_home(dir: String, owner: String, clock: Rc<WalkClock>) -> Result<UserMemoryHome> {
    let options = UserMemoryHomeOptions {
        clock: Some(clock),
        privacy: private_home::privacy(),
        ..UserMemoryHomeOptions::default()
    };
    open_user_memory_home(&dir, &owner, options).await
}

/// How a run began: `actor` is sealed, `public` stands in the public log only.
#[derive(Clone, Copy, Default)]
struct Began<'a> {
    actor: Option<&'a str>,
    public: Option<&'a str>,
    parent: Option<&'a str>,
    origin: bool,
}

async fn start_run(stores: &Stores, run_id: &str, began: Began<'_>) {
    if began.actor.is_some() || began.parent.is_some() {
        let inputs = json!({
            "runId": run_id, "workflowId": "wf", "workflowVersion": "1", "vars": {}, "sensitiveNames": [], "secrets": [],
        });
        let inputs = ExecutionInputs::parse(&inputs).unwrap();
        stores.execution.put_inputs(inputs).await.unwrap();
    }
    let mut payload = json!({
        "workflowId": "wf", "workflowVersion": "1", "workspace": { "hostId": "local", "cwd": "/w" }, "vars": {},
    });
    if let Some(name) = began.actor.or(began.public) {
        payload["actor"] = to_value(&actor(name));
    }
    if let Some(parent) = began.parent {
        payload["parentRunId"] = json!(parent);
    }
    if began.origin {
        payload["origin"] =
            json!({ "workspaceId": "1a2b3c4d-1a2b-4c3d-8e9f-0a1b2c3d4e5f", "runId": "run_01HZY0000000000000000000AA" });
    }
    let event = json!({ "type": "run.created", "runId": run_id, "payload": payload });
    append(stores, event).await;
}

async fn start_runs(stores: &Stores, deep: bool) {
    let none = Began::default();
    let by = |actor| Began {
        actor: Some(actor),
        ..none
    };
    let under = |parent| Began {
        parent: Some(parent),
        ..none
    };
    let runs = [
        ("run_owner", by("owner")),
        (
            "run_owner_child",
            Began {
                actor: Some("bot"),
                ..under("run_owner")
            },
        ),
        ("run_owner_grandchild", under("run_owner_child")),
        ("run_loopback", by("loopback")),
        ("run_riley", by("riley")),
        (
            "run_riley_child",
            Began {
                actor: Some("owner"),
                ..under("run_riley")
            },
        ),
        ("run_bot", by("bot")),
        ("run_revoked", by("revoked")),
        ("run_nobody", none),
        (
            "run_unsealed",
            Began {
                public: Some("owner"),
                ..none
            },
        ),
        (
            "run_delegated",
            Began {
                origin: true,
                ..by("owner")
            },
        ),
        ("run_orphan", under("run_missing")),
        ("run_circle_a", under("run_circle_b")),
        ("run_circle_b", under("run_circle_a")),
    ];
    for (run_id, began) in runs {
        start_run(stores, run_id, began).await;
    }
    if deep {
        start_run(stores, "run_deep_0", by("owner")).await;
        for i in 1..65 {
            let parent = format!("run_deep_{}", i - 1);
            let began = Began {
                parent: Some(&parent),
                ..Began::default()
            };
            start_run(stores, &format!("run_deep_{i}"), began).await;
        }
    }
}

fn session_place(call: &Json) -> MemorySessionPlace {
    MemorySessionPlace {
        workspace: need(&call["place"], "workspace"),
        repo: some(&call["place"], "repo"),
    }
}

fn a_note(note: &Json) -> MemoryNote {
    MemoryNote {
        kind: need(note, "kind"),
        text: need(note, "text"),
        why: some(note, "why"),
        topic: some(note, "topic"),
    }
}

fn a_write(write: &Json) -> MemoryWrite {
    let MemoryNote { kind, text, why, topic } = a_note(write);
    let owner = match some::<String>(write, "owner").as_deref() {
        Some("user") => MemoryWriteOwner::User,
        _ => MemoryWriteOwner::Shared,
    };
    MemoryWrite {
        kind,
        text,
        why,
        topic,
        owner,
        place: need(write, "place"),
        visibility: some(write, "visibility"),
    }
}

fn settings(call: &Json) -> MemoryPromotionSettings {
    let settings = &call["settings"];
    MemoryPromotionSettings {
        pin_kinds: need(settings, "pinKinds"),
        pin_confirmations: need(settings, "pinConfirmations"),
        pin_reads: need(settings, "pinReads"),
        fade_days: need(settings, "fadeDays"),
    }
}

/// A check no consolidator's answer passed.
fn a_check(check: &Json) -> ConsolidationCheck {
    let kept = check["kept"].as_array().unwrap().iter().map(|kept| {
        let (index, sources) = (need(kept, "index"), need(kept, "sources"));
        if kept["action"] == "confirm" {
            let entry = need(kept, "entry");
            return CheckedCandidate::Confirm(CheckedConfirmation { index, entry, sources });
        }
        let MemoryNote { kind, text, why, topic } = a_note(kept);
        CheckedCandidate::Note(CheckedNote {
            action: CheckedNoteAction::Update,
            index,
            kind,
            text,
            why,
            topic,
            entry: some(kept, "entry"),
            sources,
        })
    });
    ConsolidationCheck {
        kept: kept.collect(),
        dropped: Vec::new(),
    }
}

fn checked(check: &ConsolidationCheck) -> Json {
    let kept = check.kept.iter().map(|kept| match kept {
        CheckedCandidate::Note(note) => json!([note.index, note.action.as_str(), note.entry]),
        CheckedCandidate::Confirm(confirm) => json!([confirm.index, "confirm", confirm.entry]),
    });
    let dropped = (check.dropped.iter()).map(|dropped| json!({ "index": dropped.index, "reason": dropped.reason }));
    json!({ "kept": kept.collect::<Json>(), "dropped": dropped.collect::<Json>() })
}

fn counts(counts: &MemoryCounts) -> Json {
    json!([counts.reads, counts.last_read, counts.confirmations])
}

fn refs(entries: &[MemoryEntryRef]) -> Json {
    (entries.iter())
        .map(|entry| json!({ "id": entry.id, "revision": entry.revision }))
        .collect()
}

/// `object`, with `key` when there is something to say.
fn with(mut object: Json, key: &str, value: Option<Json>) -> Json {
    if let Some(value) = value {
        object[key] = value;
    }
    object
}

fn unless_empty(ids: &[String]) -> Option<Json> {
    (!ids.is_empty()).then(|| json!(ids))
}

fn forgotten(done: MemoryForgotten) -> Json {
    json!({ "forgotten": done.forgotten, "purged": done.purged })
}

impl Walk {
    async fn open(input: Json) -> Self {
        let clock = Rc::new(WalkClock {
            time: Cell::new(START),
            made: Cell::new(0),
        });
        let stores = memory_stores(Some(clock.clone()));
        let raw = stores.memory.clone().unwrap();
        let dir = TempDir::new().unwrap();
        let home = match some(&input, "home") {
            Some(owner) => Some(open_home(home_dir(&dir), owner, clock.clone()).await.unwrap()),
            None => None,
        };
        start_runs(&stores, input.get("deep").is_some()).await;
        let usage = raw.usage();
        let world = Rc::new(World {
            clock,
            raw,
            home,
            known: RefCell::default(),
            outsiders: RefCell::default(),
        });
        let faults: Rc<Cell<Faults>> = Rc::default();
        let journal = Rc::new(WalkJournal {
            world: world.clone(),
            usage: Rc::new(WalkUsage {
                raw: usage,
                faults: faults.clone(),
            }),
            faults,
            race: RefCell::default(),
            appends: Cell::default(),
            failed: Cell::default(),
        });
        let told: Rc<RefCell<Vec<MemoryChange>>> = Rc::default();
        let memory = serve(&input, &dir, &world, &journal, &stores, &told).unwrap();
        Walk {
            input,
            dir,
            world,
            journal,
            stores,
            memory,
            told,
            guarded: Rc::default(),
            extra: JsonObject::new(),
        }
    }

    /// One call: what it answered, or how it was refused, and what else came of it.
    async fn play(&mut self, given: &Json) -> Json {
        self.told.borrow_mut().clear();
        self.world.outsiders.borrow_mut().clear();
        self.guarded.set(0);
        self.extra.clear();
        let call = self.world.resolve(given);
        let faults = some(&call, "faults").unwrap_or_default();
        self.journal.arm(faults, given.get("race").cloned());
        let answer = self.answer(&call).await;
        self.journal.arm(Faults::default(), None);
        self.world.learn().await;
        let mut played = std::mem::take(&mut self.extra);
        match answer {
            Ok(answer) => played.insert("answer".into(), answer),
            Err(error) => played.insert("refused".into(), refusal(&error)),
        };
        let told: Vec<Json> = self.told.borrow().iter().map(|change| self.heard(change)).collect();
        if !told.is_empty() {
            played.insert("told".into(), json!(told));
        }
        if self.guarded.get() > 0 {
            played.insert("guarded".into(), json!(self.guarded.get()));
        }
        let outside = self.world.outsiders.take();
        if !outside.is_empty() {
            played.insert("outside".into(), json!(outside));
        }
        Json::Object(played)
    }

    fn heard(&self, change: &MemoryChange) -> Json {
        let owners = change.owners.iter().map(|owner| match owner {
            MemoryOwner::Shared(_) => "shared",
            MemoryOwner::User(user) => &user.principal,
        });
        let names = ACTORS.iter().map(|(name, ..)| *name);
        let mut seen: Vec<_> = names
            .filter(|name| self.memory.sees(Some(&actor(name)), change))
            .collect();
        if self.memory.sees(None, change) {
            seen.push("nobody");
        }
        json!({ "at": change.at, "owners": owners.collect::<Vec<_>>(), "seen": seen })
    }

    fn guard(&self, call: &Json) -> Option<WriteGuard> {
        let guard = call.get("guard")?;
        let (after, message): (i64, String) = (need(guard, "after"), need(guard, "message"));
        let error = match some::<String>(guard, "code") {
            Some(code) => OrreryError::new(ErrorCode::from(code.as_str()), message),
            None => OrreryError::plain(message),
        };
        let guarded = self.guarded.clone();
        Some(Rc::new(move || {
            if guarded.replace(guarded.get() + 1) < after {
                return Ok(());
            }
            Err(error.clone())
        }))
    }

    /// What a write takes besides what it writes.
    fn options(&self, call: &Json) -> MemoryAppendOptions {
        MemoryAppendOptions {
            secrets: some(call, "secrets").unwrap_or_default(),
            guard: self.guard(call),
        }
    }

    fn evidence(&self, call: &Json) -> Vec<MemoryEvidence> {
        need(&self.input["records"], &need::<String>(call, "record"))
    }

    fn gate(&self, verdicts: Vec<Json>, asked: &Rc<RefCell<Vec<Json>>>) -> MemoryAdmittingGate {
        let (memory, world, asked) = (self.memory.clone(), self.world.clone(), asked.clone());
        Rc::new(move |entry: MemoryAdmittingEntry| {
            let verdict = verdicts[asked.borrow().len().min(verdicts.len() - 1)].clone();
            let MemoryAdmittingEntry {
                id,
                kind,
                owner,
                place,
                level,
                text,
            } = entry;
            asked.borrow_mut().push(json!([&id, kind, owner, place, level, text]));
            let (memory, world) = (memory.clone(), world.clone());
            Box::pin(async move {
                if let Some(meanwhile) = verdict.get("meanwhile") {
                    world.outside(meanwhile).await;
                }
                if let Some(person) = verdict.get("person") {
                    let done = insider(&memory, person, &id).await;
                    let answer = done.map_or_else(|error| refusal(&error), |()| Json::Null);
                    world.outsiders.borrow_mut().push(answer);
                }
                if verdict["hold"] == json!(false) {
                    return MemoryAdmittingVerdict::Admit;
                }
                MemoryAdmittingVerdict::Hold {
                    gate: need(&verdict, "gate"),
                    failed: need(&verdict, "failed"),
                    failure: some(&verdict, "failure"),
                }
            })
        })
    }

    #[expect(clippy::too_many_lines, reason = "one arm for each method")]
    async fn answer(&mut self, call: &Json) -> Result<Json> {
        let memory = self.memory.clone();
        let world = self.world.clone();
        let who = || actor(&need::<String>(call, "as"));
        let id = || need::<String>(call, "id");
        let run = || need::<String>(call, "run");
        let person = || some::<String>(call, "person");
        Ok(match need::<String>(call, "op").as_str() {
            "wait" => {
                let time = &world.clock.time;
                time.set(time.get() + need::<i64>(call, "ms"));
                Json::Null
            }
            "journal" => {
                world.outside(&call["events"]).await;
                Json::Null
            }
            // The home's counters become unreadable, or start again.
            "counters" => {
                let home = world.home.as_ref().unwrap();
                let usage = self.dir.path().join("home/memory/usage");
                let file = usage.join(format!("{}.json", home.id()));
                // There is nothing to damage before the first read is counted.
                let _ = if need(call, "damaged") {
                    std::fs::write(file, "{")
                } else {
                    std::fs::remove_file(file)
                };
                Json::Null
            }
            "close" => {
                memory.close();
                Json::Null
            }
            "open" => {
                let (journal, stores) = (&self.journal, &self.stores);
                self.memory = serve(&self.input, &self.dir, &world, journal, stores, &self.told)?;
                Json::Null
            }
            "personOf" => {
                let who = some::<String>(call, "as").map(|name| actor(&name));
                json!(memory.person_of(who.as_ref()))
            }
            "personForRun" => json!(memory.person_for_run(&run()).await?),
            "add" => {
                let write = a_write(&call["write"]);
                to_value(&memory.add(&who(), write, self.options(call)).await?)
            }
            "supersede" => {
                let write = a_write(&call["write"]);
                let made = memory.supersede(&who(), &id(), write, self.options(call)).await?;
                to_value(&made)
            }
            "accept" => {
                let text = some(call, "text");
                to_value(&memory.accept(&who(), &id(), text, self.options(call)).await?)
            }
            "reject" => forgotten(memory.reject(&who(), &id()).await?),
            "undo" => forgotten(memory.undo(&who(), &id()).await?),
            "forget" => forgotten(memory.forget(&who(), &id()).await?),
            "pin" => {
                let options = MemoryLevelOptions {
                    reason: some(call, "reason"),
                    append: self.options(call),
                };
                let moved = if call["to"] == "pin" {
                    memory.pin(&who(), &id(), options).await?
                } else {
                    memory.unpin(&who(), &id(), options).await?
                };
                without_id(&moved)
            }
            "declinePin" => {
                memory.decline_pin(&who(), &id()).await?;
                Json::Null
            }
            "proposeFromRun" => {
                let (place, note) = (session_place(call), a_note(&call["note"]));
                let (run, options) = (run(), self.options(call));
                let made = memory.propose_from_run(&run, "claude-code", &place, note, options);
                to_value(&made.await?)
            }
            "proposeFromCoordinator" => {
                let from = CoordinatorCall {
                    thread_id: need(&call["from"], "threadId"),
                    call_id: need(&call["from"], "callId"),
                    agent_id: some(&call["from"], "agentId"),
                };
                let (place, note) = (session_place(call), a_note(&call["note"]));
                let (who, options) = (who(), self.options(call));
                let made = memory.propose_from_coordinator(&who, &from, &place, note, options);
                to_value(&made.await?)
            }
            "coordinatorProposal" => {
                let (thread, call) = (need::<String>(call, "threadId"), need::<String>(call, "callId"));
                to_value(&memory.coordinator_proposal(&thread, &call).await?)
            }
            "list" => {
                let entries = memory.list(&who()).await?;
                world.shown(entries.iter().map(|entry| &**entry)).await
            }
            "get" => to_value(&*memory.get(&who(), &id()).await?),
            "entriesFor" => {
                let entries = memory.entries_for(person().as_deref()).await?;
                world.shown(entries.iter().map(|entry| &**entry)).await
            }
            "forRun" => {
                let scoped = memory.for_run(&run(), &session_place(call)).await?;
                let over = world.shown(scoped.overridden.iter().map(|over| &over.entry)).await;
                let over = over.as_array().unwrap().iter().zip(&scoped.overridden);
                let conflicts = scoped.conflicts.iter().map(|conflict| {
                    json!({ "topic": conflict.topic, "kind": conflict.kind.as_str(), "entryIds": conflict.entry_ids })
                });
                json!({
                    "entries": world.shown(&scoped.entries).await,
                    "overridden": over.map(|(entry, over)| json!([entry, over.by])).collect::<Json>(),
                    "conflicts": conflicts.collect::<Json>(),
                })
            }
            "brief" => {
                let options = &call["options"];
                let limits = MemoryBriefLimits {
                    budget_tokens: some(options, "budgetTokens"),
                    allow_private: some(options, "allowPrivate").unwrap_or(false),
                    strict: some(options, "strict").unwrap_or(false),
                };
                let place = session_place(call);
                let brief = match some::<String>(call, "run") {
                    Some(run) => memory.brief_for_run(&run, &place, limits).await?,
                    None => memory.brief_for_actor(&who(), &place, limits).await?,
                };
                brief.map_or(Json::Null, |brief| {
                    json!({
                        "text": brief.text,
                        "tokens": brief.tokens,
                        "entries": refs(&brief.record.entries),
                        "hash": brief.record.hash,
                        "omitted": to_value(&brief.omitted),
                    })
                })
            }
            "search" => {
                let options = &call["options"];
                let query = MemorySearchQuery {
                    query: need(options, "query"),
                    allow_private: some(options, "allowPrivate").unwrap_or(false),
                    limit: some(options, "limit"),
                    max_chars: some(options, "maxChars"),
                };
                let place = session_place(call);
                let found = match some::<String>(call, "run") {
                    Some(run) => memory.search_for_run(&run, &place, &query).await?,
                    None => memory.search_for_actor(&who(), &place, &query).await?,
                };
                json!({ "text": found.text, "entries": refs(&found.entries), "omitted": found.omitted })
            }
            "countsFor" => {
                let counters = memory.counts_for(person().as_deref()).await?;
                let known = world.known.borrow();
                known
                    .iter()
                    .map(|id| json!([id, counts(&counters.counts(id))]))
                    .collect()
            }
            "digest" => {
                let period = MemoryDigestPeriod {
                    since: some(&call["period"], "since"),
                    until: some(&call["period"], "until"),
                };
                let digest = memory.digest(&who(), period).await?;
                let admitted = (digest.admitted.iter()).map(|note| json!([note.entry_id, note.at, note.undoable]));
                let entries = digest.admitted.iter().filter_map(|note| note.entry.as_deref());
                let gone = digest.admitted.iter().filter(|note| note.entry.is_none());
                let held = digest.held.iter().map(|note| {
                    let mut held = hold_json(&note.hold);
                    held["entryId"] = json!(note.entry_id);
                    held
                });
                let held: Vec<Json> = held.collect();
                json!({
                    "since": digest.since,
                    "until": digest.until,
                    "admitted": admitted.collect::<Json>(),
                    "entries": world.shown(entries).await,
                    "gone": gone.map(|note| json!(note.entry_id)).collect::<Json>(),
                    "waiting": world.shown(digest.waiting.iter().map(|entry| &**entry)).await,
                    "held": if held.is_empty() { Json::Null } else { json!(held) },
                })
            }
            "promote" => {
                let options = MemoryPromoteOptions {
                    consolidation_run_id: run(),
                    guard: self.guard(call),
                };
                let done = memory.promote(&person().unwrap(), settings(call), options).await?;
                let moved = (done.moved.iter())
                    .map(|moved| json!([moved.kind.as_str(), moved.entry_id, moved.reason, counts(&moved.counts)]));
                let suggestions = (done.suggestions.iter())
                    .map(|suggestion| json!([suggestion.entry_id, suggestion.reason, counts(&suggestion.counts)]));
                let answer = json!({ "moved": moved.collect::<Json>(), "suggestions": suggestions.collect::<Json>() });
                let answer = with(answer, "uncertain", unless_empty(&done.uncertain));
                with(answer, "stopped", done.stopped.map(Json::String))
            }
            "pinSuggestions" => {
                let offered = memory.pin_suggestions(&who(), &settings(call)).await?;
                let entries = world.shown(offered.suggestions.iter().map(|offer| &*offer.entry)).await;
                let suggestions = (entries.as_array().unwrap().iter().zip(&offered.suggestions))
                    .map(|(entry, offer)| json!([entry, offer.reason, counts(&offer.counts)]));
                let answer = json!({ "suggestions": suggestions.collect::<Json>() });
                let answer = with(answer, "unknown", offered.unknown.map(|unknown| json!(unknown)));
                with(answer, "cause", offered.cause.map(Json::String))
            }
            "consolidationReader" => match memory.consolidation_reader(&run(), &session_place(call)).await? {
                None => Json::Null,
                Some(reader) => json!({
                    "person": reader.person,
                    "principal": reader.principal,
                    "entries": world.shown(&reader.entries).await,
                    "writable": reader.entries.iter().map(ConsolidationReader::writable).collect::<Vec<_>>(),
                }),
            },
            "consolidated" => json!(memory.consolidated(&need::<String>(call, "key")).await?),
            "consolidate" => self.consolidate(&memory, call).await?,
            "admit" => self.admit(&memory, call).await?,
            other => panic!("no method {other}"),
        })
    }

    /// Checked as a consolidation checks its agent's answer, or as `check` says.
    async fn consolidate(&mut self, memory: &MemoryService, call: &Json) -> Result<Json> {
        let (run, place) = (need::<String>(call, "run"), session_place(call));
        let check = match call.get("check") {
            Some(check) => a_check(check),
            None => {
                let reader = memory.consolidation_reader(&run, &place).await?;
                let evidence = self.evidence(call);
                let entries = reader.map(|reader| reader.entries).unwrap_or_default();
                let writable: &dyn Fn(&MemoryEntry) -> bool = &ConsolidationReader::writable;
                let check = check_consolidation(&call["candidates"], &evidence, &entries, Some(writable));
                self.extra.insert("checked".into(), checked(&check));
                check
            }
        };
        let options = ConsolidateOptions {
            agent_id: "memory-keeper".to_owned(),
            consolidation_run_id: need(call, "consolidation"),
            key: need(call, "key"),
            append: self.options(call),
        };
        let written = memory.consolidate(&run, &place, check, options).await?;
        let refused =
            (written.refused.iter()).map(|refused| json!({ "index": refused.index, "reason": refused.reason }));
        Ok(json!({
            "proposed": written.proposed,
            "confirmed": written.confirmed,
            "refused": refused.collect::<Json>(),
            "replayed": written.replayed,
        }))
    }

    async fn admit(&mut self, memory: &MemoryService, call: &Json) -> Result<Json> {
        let asked: Rc<RefCell<Vec<Json>>> = Rc::default();
        let gate = some(call, "gate").map(|verdicts| self.gate(verdicts, &asked));
        let context = MemoryAdmissionContext {
            place: session_place(call),
            evidence: self.evidence(call),
            owner: MemoryRecordOwner {
                person: need(&call["owner"], "person"),
                principal: need(&call["owner"], "principal"),
            },
        };
        let gated = gate.is_some();
        let options = MemoryAdmitOptions {
            consolidation_run_id: need(call, "consolidation"),
            method: need(call, "method"),
            gate,
            guard: self.guard(call),
        };
        let done = memory
            .admit(&need::<Vec<String>>(call, "proposed"), context, options)
            .await;
        if gated {
            self.extra.insert("asked".into(), json!(asked.take()));
        }
        let done = done?;
        let waiting = (done.waiting.iter()).map(|note| json!({ "entryId": note.entry_id, "reason": note.reason }));
        let held = done.held.iter().map(|held| {
            let answer = json!({ "entryId": held.entry_id, "gate": held.gate, "failed": held.failed });
            with(answer, "failure", held.failure.clone().map(Json::String))
        });
        let held: Vec<Json> = held.collect();
        let answer = json!({ "admitted": done.admitted, "waiting": waiting.collect::<Json>() });
        let answer = with(answer, "uncertain", unless_empty(&done.uncertain));
        let answer = with(answer, "stopped", done.stopped.map(Json::String));
        Ok(with(answer, "held", (!held.is_empty()).then(|| json!(held))))
    }

    /// Both journals, the workspace's folded, and the counters beside each.
    async fn end(&self) -> Json {
        let world = &self.world;
        let [workspace, home] = world.stored().await;
        let events = |journal: &[MemoryEvent]| journal.iter().map(without_id).collect::<Json>();
        let mut end = json!({
            "journal": events(&workspace),
            "state": state_json(&world.raw.state(WORKSPACE).await.unwrap()),
            "usage": usage_json(&*world.raw.usage(), WORKSPACE).await,
        });
        if let Some(from) = &world.home {
            end["home"] = events(&home);
            end["homeState"] = state_json(&from.state().await.unwrap());
            end["homeUsage"] = usage_json(&*from.usage(), from.id()).await;
        }
        end
    }

    /// `value` as it is compared: ids by the order they were made in, and no path of this machine.
    fn written(&self, value: Json) -> String {
        let text = stringify(&in_order(value));
        let known = self.world.known.borrow();
        let mut out = String::with_capacity(text.len());
        let mut rest = text.as_str();
        while let Some(at) = rest.find("mem_") {
            let (before, id) = rest.split_at(at);
            out.push_str(before);
            let is_id = |id: &&str| {
                id.bytes()
                    .skip(4)
                    .all(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase())
            };
            let Some(id) = id.get(..30).filter(is_id) else {
                out.push_str("mem_");
                rest = &id[4..];
                continue;
            };
            match known.iter().position(|known| known == id) {
                Some(nth) => out.push_str(&format!("#{nth}")),
                None => out.push_str("(an entry that was not kept)"),
            }
            rest = &rest[at + 30..];
        }
        out.push_str(rest);
        // As the text holds the path: on Windows, each `\` in it is written twice.
        let dir = stringify(&json!(self.dir.path()));
        let out = out.replace(dir.trim_matches('"'), "(dir)");
        let out = out.replace(r"(dir)\\home\\memory\\usage\\", "(dir)/home/memory/usage/");
        let out = out.replace(r#"(dir)\\home""#, r#"(dir)/home""#);
        match &self.world.home {
            Some(home) => out.replace(home.id(), "(home)"),
            None => out,
        }
    }
}

/// What a person does while a gate is asked about note `id`.
async fn insider(memory: &MemoryService, person: &Json, id: &str) -> Result<()> {
    let who = actor(&need::<String>(person, "as"));
    match need::<String>(person, "op").as_str() {
        "accept" => drop(memory.accept(&who, id, None, MemoryAppendOptions::default()).await?),
        "forget" => drop(memory.forget(&who, id).await?),
        "undo" => drop(memory.undo(&who, id).await?),
        _ => memory.close(),
    }
    Ok(())
}

fn home_dir(dir: &TempDir) -> String {
    dir.path().join("home").to_str().unwrap().to_owned()
}

fn serve(
    input: &Json,
    dir: &TempDir,
    world: &Rc<World>,
    journal: &Rc<WalkJournal>,
    stores: &Stores,
    told: &Rc<RefCell<Vec<MemoryChange>>>,
) -> Result<MemoryService> {
    let home = some::<String>(input, "home").map(|owner| -> OpenHome {
        let (dir, clock, faults) = (home_dir(dir), world.clock.clone(), journal.faults.clone());
        Rc::new(move || {
            if faults.get().home {
                return Box::pin(async { Err(gone("the home cannot be opened")) });
            }
            Box::pin(open_home(dir.clone(), owner.clone(), clock.clone()))
        })
    });
    let repo = some::<String>(input, "repo")
        .map(|repo| -> Rc<dyn Fn() -> Option<String>> { Rc::new(move || Some(repo.clone())) });
    let options = MemoryServiceOptions {
        events: stores.events.clone(),
        execution: stores.execution.clone(),
        workspace: WORKSPACE.to_owned(),
        repo,
        people: Rc::new(People),
        home,
        clock: Some(world.clock.clone()),
    };
    let memory = MemoryService::new(journal.clone(), options)?;
    let told = told.clone();
    memory
        .on_change(move |change| told.borrow_mut().push(change.clone()))
        .detach();
    Ok(memory)
}

fn without_id(event: &MemoryEvent) -> Json {
    let mut event = to_value(event);
    event.as_object_mut().unwrap().shift_remove("id");
    event
}

fn hold_json(hold: &MemoryHold) -> Json {
    let json = json!({ "at": hold.at, "gate": hold.gate, "failed": hold.failed });
    with(json, "failure", hold.failure.clone().map(Json::String))
}

fn state_json(state: &MemoryState) -> Json {
    let entries = state.entries.values().map(|entry| {
        json!([
            [
                entry.id,
                entry.status.as_str(),
                entry.level.as_str(),
                entry.trust.as_str(),
                entry.updated_at,
                entry.last_confirmed
            ],
            [
                entry.supersedes,
                entry.superseded_by,
                entry.replaces,
                entry.copy_of,
                entry.copies
            ],
        ])
    });
    let gone = state
        .forgotten
        .iter()
        .map(|(id, gone)| json!([id, { "id": gone.id, "at": gone.at, "origin": to_value(&gone.origin) }]));
    json!({
        "nextSeq": state.next_seq,
        "entries": entries.collect::<Json>(),
        "forgotten": gone.collect::<Json>(),
        "placeholders": state.placeholders.keys().collect::<Vec<_>>(),
        "consolidated": state.consolidated.iter().map(|(key, at)| json!([key, at])).collect::<Json>(),
        "held": state.held.iter().map(|(id, hold)| json!([id, hold_json(hold)])).collect::<Json>(),
    })
}

/// The counters beside a journal, or why they cannot be read.
async fn usage_json(log: &dyn MemoryUsageLog, id: &str) -> Json {
    let counters = async { Ok::<_, OrreryError>((log.read(id).await?, log.declines(id).await?)) };
    let (reads, declines) = match counters.await {
        Ok(counters) => counters,
        Err(error) => return json!({ "refused": refusal(&error) }),
    };
    json!([
        reads
            .iter()
            .map(|(id, read)| json!([id, read.reads, read.last_read]))
            .collect::<Json>(),
        declines
            .iter()
            .map(|(id, no)| json!([id, no.at, no.confirmations]))
            .collect::<Json>(),
    ])
}

async fn walk(input: Json) -> String {
    let calls: Vec<Json> = need(&input, "calls");
    let mut walk = Walk::open(input).await;
    let mut answers = Vec::new();
    for call in &calls {
        answers.push(walk.play(call).await);
    }
    walk.memory.close();
    let end = walk.end().await;
    walk.written(json!({ "answers": answers, "end": end }))
}

#[test]
fn walks_as_the_typescript_does() {
    load("memory/service.walk").check(|case| Answer::Output(local(walk(parse(&case.input).unwrap()))));
}

/// What a tool's handler does next, and whether it writes.
type Next = Rc<RefCell<Json>>;

/// One scripted call of a handler, given `args`: what it does, once it has written.
fn scripted(next: &Next, given: &Rc<RefCell<Vec<Json>>>, args: Json, commit: Option<MemoryCommit>) -> Result<Json> {
    given.borrow_mut().push(args);
    let next = next.borrow().clone();
    if next.get("commits").is_some()
        && let Some(commit) = commit
    {
        commit()?;
    }
    match next.get("does") {
        Some(Json::String(does)) if does == "throw" => Err(gone("the store went away")),
        does => Ok(does.cloned().unwrap_or(Json::Null)),
    }
}

fn session(offered: &[String], next: &Next, given: &Rc<RefCell<Vec<Json>>>) -> MemoryToolHandlers {
    let is = |name: &str| offered.iter().any(|offered| offered == name);
    let search: SearchHandler = {
        let (next, given) = (next.clone(), given.clone());
        Rc::new(move |args, _| {
            let args = json!({ "query": args.query, "limit": args.limit });
            let does = scripted(&next, &given, args, None);
            Box::pin(async move {
                let found = does?;
                Ok(some(&found, "text").map(|text| MemorySearchResult {
                    text,
                    entries: Vec::new(),
                    omitted: 0,
                }))
            })
        })
    };
    let mark: MarkHandler = {
        let (next, given) = (next.clone(), given.clone());
        Rc::new(move |args, commit| {
            let does = scripted(&next, &given, json!({ "mark": to_value(&args) }), Some(commit));
            Box::pin(async move {
                Ok(if does? == "off" {
                    MemoryMarked::Off
                } else {
                    MemoryMarked::Recorded
                })
            })
        })
    };
    let propose: ProposeHandler = {
        let (next, given) = (next.clone(), given.clone());
        Rc::new(move |args, commit| {
            let does = scripted(&next, &given, json!({ "note": to_value(&args) }), Some(commit));
            Box::pin(async move {
                let does = does?;
                Ok(match (some(&does, "id"), some(&does, "refused")) {
                    (Some(id), _) => MemoryProposed::Proposed { id },
                    (None, Some(refused)) => MemoryProposed::Refused(refused),
                    (None, None) => MemoryProposed::Off,
                })
            })
        })
    };
    MemoryToolHandlers {
        search: is("search").then_some(search),
        mark: is("mark").then_some(mark),
        propose: is("propose").then_some(propose),
    }
}

async fn tools(input: Json) -> String {
    let (next, given) = (Next::default(), Rc::<RefCell<Vec<Json>>>::default());
    let handlers = session(&need::<Vec<String>>(&input, "offered"), &next, &given);
    let server = memory_tools_server(handlers, some(&input, "timeoutMs"));
    let mut answers = Vec::new();
    for call in need::<Vec<Json>>(&input, "calls") {
        next.replace(call.clone());
        given.borrow_mut().clear();
        let committed = Rc::new(Cell::new(0));
        let committing = committed.clone();
        let context = LocalMcpCallContext {
            turn_id: some(&call, "turnId"),
            committing: Some(Rc::new(move || {
                committing.set(committing.get() + 1);
                Ok(())
            })),
            ..LocalMcpCallContext::default()
        };
        let ended = AbortController::new();
        ended.abort("ended");
        let signal = if call.get("ended").is_some() {
            ended.signal()
        } else {
            AbortSignal::never()
        };
        let answer = server
            .call(&need::<String>(&call, "tool"), call["args"].clone(), signal, context)
            .await;
        let mut answer = match answer {
            Ok(answer) => json!({ "answer": to_value(&answer) }),
            Err(error) => json!({ "refused": refusal(&error) }),
        };
        answer["given"] = json!(given.borrow().clone());
        answer["committed"] = json!(committed.get());
        answers.push(answer);
    }
    stringify(&in_order(json!({
        "name": server.name(),
        "serverInfo": to_value(server.server_info()),
        "instructions": server.instructions(),
        "tools": to_value(&server.tools()),
        "timeoutMs": server.timeout_ms(),
        "answers": answers,
    })))
}

#[test]
fn a_sessions_tools_answer_as_the_typescript_ones_do() {
    load("memory/service.tools").check(|case| Answer::Output(local(tools(parse(&case.input).unwrap()))));
}

#[test]
fn a_brief_covers_what_the_typescript_lets_it() {
    load("memory/service.scope").check(|case| {
        let input = parse(&case.input).unwrap();
        let config = |key: &str| {
            let config = input.get(key)?;
            Some(MemoryBriefConfig {
                repo: some(config, "repo"),
                private_entries: some(config, "privateEntries"),
                brief_tokens: some(config, "briefTokens"),
                search: some(config, "search"),
                marks: some(config, "marks"),
            })
        };
        let scope = brief_scope(WORKSPACE, config("admitted").as_ref(), config("live").as_ref(), 1500);
        let place = json!({ "workspace": scope.place.workspace });
        Answer::Output(stringify(&in_order(json!({
            "place": with(place, "repo", scope.place.repo.map(Json::String)),
            "allowPrivate": scope.allow_private,
            "budgetTokens": scope.budget_tokens,
            "search": scope.search,
            "marks": scope.marks,
        }))))
    });
}
