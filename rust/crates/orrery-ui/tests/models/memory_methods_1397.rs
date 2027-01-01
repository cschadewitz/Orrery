//! Project memory over the daemon (#1397): each method through the real transport and guard, with
//! the person decided from the exact credential (memory_people.rs). From
//! packages/daemon/test/memory-methods-1397.test.ts. Synthetic credentials only.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexSet;
use orrery_auth::guard::{Authorizer, AuthorizerOptions};
use orrery_auth::principal::{Permission, PresetName};
use orrery_base::{Json, OrreryError, Result, json};
use orrery_core::memory::{
    MemoryAdmissionContext, MemoryAdmissionMethodName, MemoryEvidence, MemoryEvidenceOrigin, MemoryPromotionSettings,
    MemoryRecordOwner, MemoryState, memory_session_place, repo_identity,
};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_memory::{
    MEMORY_SUGGESTIONS_UNKNOWN, MemoryAdmitOptions, MemoryService, MemoryServiceOptions, MemoryWaiting,
};
use orrery_model::features::only_features;
use orrery_model::{MemoryEvent, MemoryEventInput, MemoryKind};
use orrery_protocol::MemoryAddParams;
use orrery_protocol::generated::memory::{MEMORY_HISTORY_MAX, MEMORY_METHODS, MEMORY_READ_METHODS};
use orrery_protocol::generated::subscriptions::MEMORY_CHANGED;
use orrery_server::subscriptions::{Subscription, SubscriptionOptions};
use orrery_store::{
    MemoryAppendOptions, MemoryJournal, MemoryPinDecline, MemoryPinDeclines, MemoryUsageCounts, MemoryUsageLog,
    UniqueAppend,
};
use orrery_testkit::{assert_includes, local, until};
use orrery_ui::memory_model::{MemoryModelOptions, memory_model};
use orrery_ui::memory_people::memory_people;
use pretty_assertions::assert_eq;

use crate::support::{Daemon, Frames, Models, World, names, text};

const WORKSPACE: &str = "6f1c2a3b-4d5e-4f60-8a7b-9c0d1e2f3a4b";
const REPO: &str = "https://github.com/acme/widgets";
const SECRET: &str = "canary-secret-value-1397";

/// Run a test with the `project-memory` flag on.
fn with_the_flag(test: impl Future<Output = ()>) {
    let _on = only_features(&["project-memory"]);
    local(test);
}

struct Options {
    read_only: bool,
    memory: bool,
    repo: Option<&'static str>,
    /// Counters that cannot be read, and why.
    broken_counters: Option<&'static str>,
    /// A note to forget as the journal is next read, once it is named.
    forgets: Option<Rc<Forgets>>,
}

/// The note, and whether its purge is done.
type Forgets = RefCell<Option<(String, bool)>>;

impl Default for Options {
    fn default() -> Self {
        Options {
            read_only: false,
            memory: true,
            repo: None,
            broken_counters: None,
            forgets: None,
        }
    }
}

struct Tokens {
    owner: String,
    operator: String,
    viewer: String,
    client: String,
    /// Holds the memory grants by name, unrestricted, but is not an owner credential: nobody.
    reader: String,
}

struct Setup {
    daemon: Daemon,
    tokens: Tokens,
    journal: Rc<dyn MemoryJournal>,
    service: MemoryService,
}

async fn setup(options: Options) -> Setup {
    let world = World::new();
    let tokens = Tokens {
        owner: world.issue("laptop", PresetName::Owner).await.token,
        operator: world.issue("ops", PresetName::Operator).await.token,
        viewer: world.issue("viewer", PresetName::Viewer).await.token,
        client: world.issue("bot", PresetName::Client).await.token,
        reader: (world.granted("reader", &[Permission::MemoryRead, Permission::MemoryWrite]))
            .await
            .token,
    };
    let mut journal = world.stores.memory.clone().unwrap();
    if let Some(why) = options.broken_counters {
        journal = Rc::new(BrokenCounters(journal, why));
    }
    if let Some(forgets) = options.forgets.clone() {
        journal = Rc::new(ForgetsOnRead(journal, forgets));
    }
    let repo = Rc::new(move || repo_identity(options.repo));
    let service = service(&world, journal.clone(), Some(repo.clone()));
    let model = memory_model(MemoryModelOptions {
        secrets: Some(Rc::new(|| vec![json!(SECRET)])),
        promotion: Some(Rc::new(MemoryPromotionSettings::default)),
        ..MemoryModelOptions::new(service.clone(), WORKSPACE, repo)
    });
    let daemon = world.serve(Models {
        control: !options.read_only,
        memory: options.memory.then_some(model),
        ..Models::default()
    });
    Setup {
        daemon: daemon.await,
        tokens,
        journal,
        service,
    }
}

fn service(
    world: &World,
    journal: Rc<dyn MemoryJournal>,
    repo: Option<Rc<dyn Fn() -> Option<String>>>,
) -> MemoryService {
    let options = MemoryServiceOptions {
        events: world.stores.events.clone(),
        execution: world.stores.execution.clone(),
        workspace: WORKSPACE.to_owned(),
        repo,
        people: memory_people(Some(world.credentials.clone())),
        home: None,
        clock: None,
    };
    MemoryService::new(journal, options).unwrap()
}

/// A journal whose counters fail every read, for this reason.
struct BrokenCounters(Rc<dyn MemoryJournal>, &'static str);

#[async_trait(?Send)]
impl MemoryJournal for BrokenCounters {
    async fn append(&self, id: &str, input: MemoryEventInput, options: MemoryAppendOptions) -> Result<MemoryEvent> {
        self.0.append(id, input, options).await
    }
    async fn append_consolidation(
        &self,
        id: &str,
        input: MemoryEventInput,
        options: MemoryAppendOptions,
    ) -> Result<UniqueAppend<MemoryEvent>> {
        self.0.append_consolidation(id, input, options).await
    }
    async fn read(&self, id: &str) -> Result<Vec<MemoryEvent>> {
        self.0.read(id).await
    }
    async fn state(&self, id: &str) -> Result<MemoryState> {
        self.0.state(id).await
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.0.list().await
    }
    async fn purge(&self, id: &str, entry_id: &str) -> Result<usize> {
        self.0.purge(id, entry_id).await
    }
    fn usage(&self) -> Rc<dyn MemoryUsageLog> {
        Rc::new(BrokenUsage(self.0.usage(), self.1))
    }
}

/// A journal in which a note is forgotten after it was looked up: just before its events are read.
struct ForgetsOnRead(Rc<dyn MemoryJournal>, Rc<Forgets>);

#[async_trait(?Send)]
impl MemoryJournal for ForgetsOnRead {
    async fn append(&self, id: &str, input: MemoryEventInput, options: MemoryAppendOptions) -> Result<MemoryEvent> {
        self.0.append(id, input, options).await
    }
    async fn append_consolidation(
        &self,
        id: &str,
        input: MemoryEventInput,
        options: MemoryAppendOptions,
    ) -> Result<UniqueAppend<MemoryEvent>> {
        self.0.append_consolidation(id, input, options).await
    }
    async fn read(&self, id: &str) -> Result<Vec<MemoryEvent>> {
        let forgets = self.1.take();
        if let Some((entry_id, purge)) = forgets {
            let forgotten = json!({
                "type": "memory.forgotten",
                "origin": { "kind": "person", "actor": "local-owner" },
                "payload": { "entryId": entry_id },
            });
            let options = MemoryAppendOptions::default();
            self.0.append(id, from_value(forgotten).unwrap(), options).await?;
            if purge {
                self.0.purge(id, &entry_id).await?;
            }
        }
        self.0.read(id).await
    }
    async fn state(&self, id: &str) -> Result<MemoryState> {
        self.0.state(id).await
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.0.list().await
    }
    async fn purge(&self, id: &str, entry_id: &str) -> Result<usize> {
        self.0.purge(id, entry_id).await
    }
    fn usage(&self) -> Rc<dyn MemoryUsageLog> {
        self.0.usage()
    }
}

struct BrokenUsage(Rc<dyn MemoryUsageLog>, &'static str);

#[async_trait(?Send)]
impl MemoryUsageLog for BrokenUsage {
    async fn read(&self, _id: &str) -> Result<MemoryUsageCounts> {
        Err(OrreryError::plain(self.1))
    }
    async fn record(&self, id: &str, entry_ids: &[String], at: &str, live: &IndexSet<String>) -> Result<()> {
        self.0.record(id, entry_ids, at, live).await
    }
    async fn forget(&self, id: &str, entry_id: &str) -> Result<()> {
        self.0.forget(id, entry_id).await
    }
    async fn declines(&self, id: &str) -> Result<MemoryPinDeclines> {
        self.0.declines(id).await
    }
    async fn decline(
        &self,
        id: &str,
        entry_id: &str,
        decline: MemoryPinDecline,
        live: &IndexSet<String>,
    ) -> Result<()> {
        self.0.decline(id, entry_id, decline, live).await
    }
}

impl Setup {
    /// The entry a call answers.
    async fn entry(&self, token: &str, method: &str, params: Json) -> Json {
        self.daemon.result(token, method, params).await["entry"].clone()
    }

    /// The error a call answers.
    #[track_caller]
    fn refused(&self, token: &str, method: &str, params: Json) -> impl Future<Output = Json> {
        let caller = std::panic::Location::caller();
        let call = self.daemon.call(token, method, params);
        async move {
            let answer = call.await;
            assert_eq!(answer["ok"], false, "at {caller}");
            answer["error"].clone()
        }
    }

    /// The `memory.changed` frames of a store-wide subscription of `token`'s, as they arrive.
    async fn listen(&self, token: &str) -> Frames {
        self.daemon.listen(token, json!({}), MEMORY_CHANGED).await
    }

    async fn append(&self, event: Json) {
        let input: MemoryEventInput = from_value(event).unwrap();
        let options = MemoryAppendOptions::default();
        self.journal.append(WORKSPACE, input, options).await.unwrap();
    }
}

/// The ids of a list of entries, sorted: two adds in one millisecond may come back in either order.
fn ids(entries: &Json) -> Vec<&str> {
    let entries = entries.as_array().unwrap();
    let mut ids: Vec<_> = entries.iter().map(|entry| text(&entry["id"])).collect();
    ids.sort_unstable();
    ids
}

fn sorted<const N: usize>(entries: [&Json; N]) -> Vec<&str> {
    let mut ids = entries.map(|entry| text(&entry["id"]));
    ids.sort_unstable();
    ids.into()
}

// describe("memory.history (#1407)")

/// The kinds of an answer's moves.
fn kinds(answer: &Json) -> Vec<&str> {
    let moves = answer["moves"].as_array().unwrap();
    moves.iter().map(|made| text(&made["kind"])).collect()
}

#[test]
fn tells_a_reader_the_moves_of_a_note_they_may_see_and_nothing_of_one_they_may_not() {
    with_the_flag(async {
        let t = setup(Options::default()).await;
        let (owner, reader) = (t.tokens.owner.as_str(), t.tokens.reader.as_str());
        let shared = json!({ "kind": "convention", "text": "Lint first." });
        let shared = t.entry(owner, "memory.add", shared).await;
        let asked = json!({ "id": shared["id"] });
        let pinned = json!({ "id": shared["id"], "reason": format!("because {SECRET}") });
        t.entry(owner, "memory.pin", pinned).await;
        let mine = json!({ "kind": "preference", "text": "Short.", "owner": "user" });
        let mine = t.entry(owner, "memory.add", mine).await;
        for token in [owner, reader] {
            let answer = t.daemon.result(token, "memory.history", asked.clone()).await;
            assert_eq!((&answer["id"], &answer["earlier"]), (&shared["id"], &json!(0)));
            assert_eq!(kinds(&answer), ["written", "level"]);
            let written = json!({ "status": "active", "level": "L1", "origin": { "kind": "person" } });
            assert_includes(&answer["moves"][0], written);
            assert_includes(&answer["moves"][1], json!({ "from": "L1", "to": "L3" }));
            assert!(!stringify(&answer).contains(SECRET));
        }
        let own = (t.daemon).result(owner, "memory.history", json!({ "id": mine["id"] }));
        assert_eq!(kinds(&own.await), ["written"]);
        // Another person's note, and a note that never was, are refused in the same words but the id.
        let refused = (t.refused(reader, "memory.history", json!({ "id": mine["id"] }))).await;
        assert_eq!(refused["details"]["reason"], "not-found");
        let never = (t.refused(reader, "memory.history", json!({ "id": "mem_never" }))).await;
        let never = stringify(&never).replace("mem_never", text(&mine["id"]));
        assert_eq!(never, stringify(&refused));
        // Without the grant the read is not theirs at all.
        for token in [&t.tokens.viewer, &t.tokens.client] {
            t.refused(token, "memory.history", asked.clone()).await;
        }
    });
}

#[test]
fn a_history_ends_with_the_note_a_forgotten_one_has_none() {
    with_the_flag(async {
        let t = setup(Options::default()).await;
        let owner = t.tokens.owner.as_str();
        let note = json!({ "kind": "convention", "text": "Lint first." });
        let note = json!({ "id": t.entry(owner, "memory.add", note).await["id"] });
        t.daemon.result(owner, "memory.forget", note.clone()).await;
        let gone = t.refused(owner, "memory.history", note).await;
        assert_eq!(gone["details"]["reason"], "not-found");
    });
}

#[test]
fn a_history_has_none_for_a_note_forgotten_after_it_was_looked_up_purged_or_not() {
    with_the_flag(async {
        // A purge that still runs and one that failed leave the journal alike: a tombstone, and the words.
        for purge in [false, true] {
            let forgets = Rc::new(Forgets::default());
            let t = setup(Options {
                forgets: Some(forgets.clone()),
                ..Options::default()
            })
            .await;
            let owner = t.tokens.owner.as_str();
            let note = json!({ "kind": "convention", "text": "Lint first." });
            let note = json!({ "id": t.entry(owner, "memory.add", note).await["id"] });
            let stale = json!({
                "type": "memory.marked-stale",
                "origin": { "kind": "system" },
                "payload": { "entryId": note["id"], "reason": "words of the note" },
            });
            t.append(stale).await;
            forgets.replace(Some((text(&note["id"]).to_owned(), purge)));
            let refused = t.refused(owner, "memory.history", note.clone()).await;
            assert!(forgets.take().is_none(), "it was forgotten as its history was read");
            assert_eq!(refused["details"]["reason"], "not-found");
            assert!(!stringify(&refused).contains("words of the note"));
            assert_eq!(refused, t.refused(owner, "memory.get", note).await);
        }
    });
}

#[test]
fn a_history_carries_the_newest_moves_and_counts_the_rest() {
    with_the_flag(async {
        let t = setup(Options::default()).await;
        let owner = t.tokens.owner.as_str();
        let note = json!({ "kind": "convention", "text": "Lint first." });
        let note = json!({ "id": t.entry(owner, "memory.add", note).await["id"] });
        for _ in 0..MEMORY_HISTORY_MAX + 2 {
            let confirmed = json!({
                "type": "memory.confirmed", "origin": { "kind": "system" }, "payload": { "entryId": note["id"] },
            });
            t.append(confirmed).await;
        }
        let read = t.daemon.result(owner, "memory.history", note).await;
        assert_eq!(read["earlier"], 3);
        assert_eq!(
            kinds(&read),
            vec!["confirmed"; usize::try_from(MEMORY_HISTORY_MAX).unwrap()]
        );
    });
}

// describe("memory methods")

#[test]
fn the_daemon_owner_states_entries_sees_them_pins_replaces_and_forgets_them() {
    with_the_flag(async {
        let t = setup(Options {
            repo: Some(REPO),
            ..Options::default()
        })
        .await;
        let owner = t.tokens.owner.as_str();
        let methods = t.daemon.methods(owner).await;
        for method in MEMORY_METHODS {
            assert!(methods.iter().any(|listed| listed == method), "{method}");
        }

        let shared = json!({ "kind": "convention", "text": "Run pnpm lint first." });
        let shared = t.entry(owner, "memory.add", shared).await;
        assert_includes(
            &shared,
            json!({ "status": "active", "trust": "stated", "owner": { "kind": "shared" } }),
        );
        assert_eq!(shared["place"], json!({ "kind": "project", "workspace": WORKSPACE }));
        let mine = json!({ "kind": "preference", "text": "Short PRs.", "owner": "user", "place": "repo" });
        let mine = t.entry(owner, "memory.add", mine).await;
        assert_eq!(mine["owner"], json!({ "kind": "user", "principal": "local-owner" }));
        assert_eq!(
            mine["place"],
            json!({ "kind": "repo", "repo": repo_identity(Some(REPO)) })
        );

        let listed = t.daemon.result(owner, "memory.list", json!({})).await;
        assert_eq!(ids(&listed["entries"]), sorted([&shared, &mine]));
        let got = t.entry(owner, "memory.get", json!({ "id": mine["id"] })).await;
        assert_eq!(got["text"], "Short PRs.");

        let pinned = json!({ "id": shared["id"], "reason": "always" });
        assert_eq!(t.entry(owner, "memory.pin", pinned).await["level"], "L3");
        let unpinned = t.entry(owner, "memory.unpin", json!({ "id": shared["id"] })).await;
        assert_eq!(unpinned["level"], "L1");

        let next = json!({ "id": shared["id"], "kind": "convention", "text": "Run pnpm check." });
        let next = t.entry(owner, "memory.supersede", next).await;
        assert_eq!(next["supersedes"], json!([shared["id"]]));
        let replaced = t.entry(owner, "memory.get", json!({ "id": shared["id"] })).await;
        assert_eq!(replaced["status"], "superseded");
        let active = json!({ "status": ["active"] });
        let active = t.daemon.result(owner, "memory.list", active).await;
        assert_eq!(ids(&active["entries"]), sorted([&mine, &next]));

        let forgot = json!({ "id": mine["id"] });
        let forgot = t.daemon.result(owner, "memory.forget", forgot).await;
        assert_eq!(forgot["forgotten"], true);
        assert!(forgot["purged"].as_i64().unwrap() > 0);
        assert!(!forgot["remains"].as_array().unwrap().is_empty());
        let gone = t.refused(owner, "memory.get", json!({ "id": mine["id"] })).await;
        assert_includes(
            &gone,
            json!({ "code": "MEMORY_INVALID", "details": { "reason": "not-found" } }),
        );
        // Asking again finishes nothing new and is not an error.
        let again = json!({ "id": mine["id"] });
        let again = t.daemon.result(owner, "memory.forget", again).await;
        assert_eq!(again["forgotten"], false);
    });
}

#[test]
fn a_caller_that_is_nobody_sees_shared_entries_only_may_only_propose_and_changes_nothing() {
    with_the_flag(async {
        let t = setup(Options::default()).await;
        let (owner, reader) = (t.tokens.owner.as_str(), t.tokens.reader.as_str());
        let mine = json!({ "kind": "preference", "text": "Mine.", "owner": "user" });
        let mine = t.entry(owner, "memory.add", mine).await;
        let shared = json!({ "kind": "convention", "text": "Shared." });
        let shared = t.entry(owner, "memory.add", shared).await;
        let proposed = json!({ "kind": "lesson", "text": "A proposal." });
        let proposed = t.entry(reader, "memory.add", proposed).await;
        assert_includes(
            &proposed,
            json!({ "status": "proposed", "owner": { "kind": "shared" } }),
        );
        let seen = t.daemon.result(reader, "memory.list", json!({})).await;
        assert_eq!(ids(&seen["entries"]), sorted([&shared, &proposed]));
        let hidden = t.refused(reader, "memory.get", json!({ "id": mine["id"] })).await;
        assert_eq!(hidden["details"]["reason"], "not-found");
        for method in ["memory.pin", "memory.unpin", "memory.forget"] {
            let refused = t.refused(reader, method, json!({ "id": shared["id"] })).await;
            assert_includes(
                &refused,
                json!({ "code": "MEMORY_INVALID", "details": { "reason": "not-a-person" } }),
            );
        }
        let own = json!({ "kind": "lesson", "text": "Mine too.", "owner": "user" });
        let refused = t.refused(reader, "memory.add", own).await;
        assert_eq!(refused["details"]["reason"], "not-a-person");
    });
}

#[test]
fn is_forbidden_to_every_preset_but_the_owners_before_the_params_are_looked_at() {
    with_the_flag(async {
        let t = setup(Options::default()).await;
        for token in [&t.tokens.operator, &t.tokens.viewer, &t.tokens.client] {
            for method in MEMORY_METHODS {
                let refused = t.refused(token, method, json!({ "not": "checked" })).await;
                assert_eq!(refused["code"], "AUTH_FORBIDDEN", "{method}");
            }
        }
    });
}

#[test]
fn fills_in_the_place_itself_the_configured_repository_or_none_never_a_callers_string() {
    with_the_flag(async {
        let t = setup(Options::default()).await;
        let owner = t.tokens.owner.as_str();
        let nowhere = json!({ "kind": "context", "text": "x", "place": "repo" });
        let refused = t.refused(owner, "memory.add", nowhere).await;
        assert_includes(
            &refused,
            json!({ "code": "MEMORY_INVALID", "details": { "reason": "no-repo" } }),
        );
        // A caller's own workspace or repo is not a field: the strict params refuse it.
        let own = json!({ "kind": "context", "text": "x", "place": { "kind": "repo", "repo": "evil" } });
        t.refused(owner, "memory.add", own).await;
        let own = json!({ "kind": "context", "text": "x", "workspace": "other" });
        t.refused(owner, "memory.add", own).await;
    });
}

#[test]
fn redacts_the_configured_secrets_from_what_it_stores() {
    with_the_flag(async {
        let t = setup(Options::default()).await;
        let told = json!({ "kind": "context", "text": format!("The key is {SECRET}.") });
        let added = t.entry(&t.tokens.owner, "memory.add", told).await;
        assert!(!text(&added["text"]).contains(SECRET));
        let kept = t.journal.read(WORKSPACE).await.unwrap();
        assert!(!kept.is_empty());
        assert!(!stringify(&to_value(&kept)).contains(SECRET));
    });
}

#[test]
fn a_read_only_daemon_offers_the_reads_only() {
    with_the_flag(async {
        let t = setup(Options {
            read_only: true,
            ..Options::default()
        })
        .await;
        let mut methods = t.daemon.methods(&t.tokens.owner).await;
        methods.retain(|method| method.starts_with("memory."));
        assert_eq!(methods, MEMORY_READ_METHODS);
    });
}

#[test]
fn without_project_memory_the_methods_are_unknown_as_before() {
    with_the_flag(async {
        let t = setup(Options {
            memory: false,
            ..Options::default()
        })
        .await;
        let owner = t.tokens.owner.as_str();
        let methods = t.daemon.methods(owner).await;
        assert!(!methods.iter().any(|method| method.starts_with("memory.")));
        let unknown = t.refused(owner, "nothing.here", json!({})).await;
        let refused = t.refused(owner, "memory.list", json!({})).await;
        assert_eq!(refused["code"], unknown["code"]);
    });
}

// describe("memory.changed")

#[test]
fn is_pushed_to_a_store_wide_subscription_naming_no_entry_and_only_to_a_memory_reader() {
    with_the_flag(async {
        let world = World::new();
        let service = service(&world, world.stores.memory.clone().unwrap(), None);
        let model = memory_model(MemoryModelOptions::new(service, WORKSPACE, Rc::new(|| None)));
        let owner = world.issue("laptop", PresetName::Owner).await;
        let owner = world.credentials.authenticate(&owner.token).unwrap();
        let (sent, viewer) = (Frames::default(), owner.actor());
        let sending = sent.clone();
        let subscription = Subscription::new(SubscriptionOptions {
            id: "sub-1".to_owned(),
            params: from_value(json!({})).unwrap(),
            source: world.engine(),
            send: Rc::new(move |message| sending.borrow_mut().push(to_value(&message))),
            changes: vec![model.changes_for(Rc::new(move || Some(viewer.clone())))],
            peers: None,
            live_inputs: None,
            batch_ms: None,
        });
        subscription.start().await.unwrap();
        let learned = MemoryAddParams::new(MemoryKind::Lesson, "Learned.".to_owned());
        model.add(learned, Some(&owner.actor())).await.unwrap();
        let frames = sent.borrow().clone();
        let frame = frames.iter().find(|frame| frame["method"] == MEMORY_CHANGED).unwrap();
        assert_eq!(names(&frame["params"]), ["at", "subscriptionId"]);

        let authorizer = Authorizer::new(AuthorizerOptions::new(world.engine(), world.ownership.clone()));
        let viewer = world.issue("viewer", PresetName::Viewer).await;
        let viewer = world.credentials.authenticate(&viewer.token).unwrap();
        let allows = async |who| {
            let allowed = authorizer.allows_notification(who, MEMORY_CHANGED, &frame["params"]);
            allowed.await.unwrap()
        };
        assert!(allows(&owner).await);
        assert!(!allows(&viewer).await);
        subscription.stop();
    });
}

#[test]
fn tells_a_shared_only_reader_nothing_of_a_persons_own_entries_and_of_a_shared_one() {
    with_the_flag(async {
        let t = setup(Options::default()).await;
        let owner = t.tokens.owner.as_str();
        let own_frames = t.listen(owner).await;
        let reader_frames = t.listen(&t.tokens.reader).await;

        let mine = json!({ "kind": "preference", "text": "Mine.", "owner": "user" });
        let mine = t.entry(owner, "memory.add", mine).await;
        t.entry(owner, "memory.pin", json!({ "id": mine["id"] })).await;
        let replaced = json!({ "id": mine["id"], "kind": "preference", "text": "Still mine.", "owner": "user" });
        let replaced = t.entry(owner, "memory.supersede", replaced).await;
        let forgotten = json!({ "id": replaced["id"] });
        t.daemon.result(owner, "memory.forget", forgotten).await;
        // An add, a pin, a replacement, and a forget with its purge: five changes, all the owner's own.
        until(|| own_frames.borrow().len() == 5).await;

        let shared = json!({ "kind": "convention", "text": "Shared." });
        t.entry(owner, "memory.add", shared).await;
        until(|| own_frames.borrow().len() == 6).await;
        // Frames on a connection keep their order, so the reader's first frame is the shared add:
        // none of the five before it reached them, not even as a time.
        until(|| reader_frames.borrow().len() == 1).await;
        let heard = reader_frames.borrow();
        assert_eq!(names(&heard[0]), ["at", "subscriptionId"]);
        assert_eq!(heard[0]["at"], own_frames.borrow()[5]["at"]);
    });
}

// describe("admission's methods (#1403)")

const OWNER_PERSON: &str = "local-owner";

#[test]
fn lists_what_waits_and_the_owner_accepts_rejects_and_accepts_in_their_own_words_nobody_else_may() {
    with_the_flag(async {
        let t = setup(Options::default()).await;
        let (owner, reader) = (t.tokens.owner.as_str(), t.tokens.reader.as_str());
        let proposed = json!({ "kind": "convention", "text": "Run lint first." });
        let proposed = t.entry(reader, "memory.add", proposed).await;
        let other = json!({ "kind": "lesson", "text": "Flaky test in ci." });
        let other = t.entry(reader, "memory.add", other).await;
        let third = json!({ "kind": "convention", "text": "Squash merges." });
        let third = t.entry(reader, "memory.add", third).await;
        assert_eq!(proposed["status"], "proposed");
        let digest = t.daemon.result(owner, "memory.digest", json!({})).await;
        assert_eq!(ids(&digest["waiting"]), sorted([&proposed, &other, &third]));
        assert_eq!(digest["admitted"], json!([]));

        // Only a person answers a proposal.
        let refused = json!({ "id": proposed["id"] });
        let refused = t.refused(reader, "memory.accept", refused).await;
        assert_eq!(refused["details"]["reason"], "not-a-person");

        let accepted = t.entry(owner, "memory.accept", json!({ "id": proposed["id"] })).await;
        assert_includes(&accepted, json!({ "status": "active", "trust": "confirmed" }));
        let reworded = json!({ "id": third["id"], "text": format!("Squash merges, token {SECRET}.") });
        let reworded = t.entry(owner, "memory.accept", reworded).await;
        assert_includes(
            &reworded,
            json!({ "status": "active", "trust": "stated", "supersedes": [third["id"]] }),
        );
        assert!(!text(&reworded["text"]).contains(SECRET));
        let rejected = json!({ "id": other["id"] });
        let rejected = t.daemon.result(owner, "memory.reject", rejected).await;
        assert_eq!(rejected["forgotten"], true);
        t.refused(owner, "memory.get", json!({ "id": other["id"] })).await;
        // Undo is for the policy's own admissions only.
        let undo = t.refused(owner, "memory.undo", json!({ "id": proposed["id"] })).await;
        assert_eq!(undo["details"]["reason"], "not-admitted");
        let digest = t.daemon.result(owner, "memory.digest", json!({})).await;
        assert_eq!(digest["waiting"], json!([]));
    });
}

#[test]
fn lists_pin_suggestions_for_a_person_who_pins_one_or_declines_it_1404() {
    with_the_flag(async {
        let t = setup(Options::default()).await;
        let (owner, reader) = (t.tokens.owner.as_str(), t.tokens.reader.as_str());
        let note = json!({ "kind": "convention", "text": "Run lint first." });
        let note = t.entry(owner, "memory.add", note).await;
        for _ in 0..2 {
            t.append(json!({
                "type": "memory.confirmed",
                "origin": { "kind": "system" },
                "payload": { "entryId": note["id"] },
            }))
            .await;
        }
        let read = [text(&note["id"]).to_owned()];
        for _ in 0..5 {
            let (at, live) = (orrery_js::date::now_iso(), IndexSet::from(read.clone()));
            t.journal.usage().record(WORKSPACE, &read, &at, &live).await.unwrap();
        }
        let digest = t.daemon.result(owner, "memory.digest", json!({})).await;
        assert_includes(
            &digest["suggestions"],
            json!([{
                "entry": { "id": note["id"] },
                "reason": "read 5 times and confirmed 2 times; pinning a convention is a person's choice",
                "reads": 5,
                "confirmations": 2,
            }]),
        );
        assert_eq!(
            names(&digest["suggestions"][0]),
            ["confirmations", "entry", "reads", "reason"]
        );
        // Nobody pins, so nobody is offered one, and nobody may decline one.
        let offered = t.daemon.result(reader, "memory.digest", json!({})).await;
        assert_eq!(offered["suggestions"], json!([]));
        let decline = json!({ "id": note["id"] });
        let refused = t.refused(reader, "memory.declinePin", decline.clone()).await;
        assert_eq!(refused["details"]["reason"], "not-a-person");
        t.refused(&t.tokens.viewer, "memory.declinePin", decline.clone()).await;

        let before = t.entry(owner, "memory.get", json!({ "id": note["id"] })).await;
        let declined = t.daemon.result(owner, "memory.declinePin", decline).await;
        assert_eq!(declined["declined"], true);
        let digest = t.daemon.result(owner, "memory.digest", json!({})).await;
        assert_eq!(digest["suggestions"], json!([]));
        // Kept beside the journal: the note itself is unchanged.
        let after = t.entry(owner, "memory.get", json!({ "id": note["id"] })).await;
        assert_eq!(after, before);
    });
}

#[test]
fn says_it_cannot_suggest_when_the_counters_cannot_be_read_in_a_sentence_that_names_no_daemon_path() {
    with_the_flag(async {
        let internal =
            "the memory read counters in /srv/orrery-internal-7f3a/store/memory/usage/ws.json cannot be read";
        let t = setup(Options {
            broken_counters: Some(internal),
            ..Options::default()
        })
        .await;
        let digest = t.daemon.result(&t.tokens.owner, "memory.digest", json!({})).await;
        assert_includes(
            &digest,
            json!({ "suggestions": [], "suggestionsUnknown": MEMORY_SUGGESTIONS_UNKNOWN }),
        );
        // Nothing of the daemon's own storage reaches the caller.
        assert!(!stringify(&digest).contains("orrery-internal-7f3a"));
    });
}

#[test]
fn undoes_an_admission_the_policy_made_from_the_digest() {
    with_the_flag(async {
        let t = setup(Options::default()).await;
        let (owner, reader) = (t.tokens.owner.as_str(), t.tokens.reader.as_str());
        let now = orrery_js::date::now_iso();
        let id = "mem_admitted";
        let origin = json!({ "kind": "agent", "actor": "keeper", "runId": "run_c" });
        t.append(json!({
            "type": "memory.added",
            "origin": origin,
            "payload": {
                "entry": {
                    "id": id,
                    "kind": "convention",
                    "owner": { "kind": "user", "principal": OWNER_PERSON },
                    "place": { "kind": "project", "workspace": WORKSPACE },
                    "text": "Use pnpm.",
                    "sources": [
                        { "kind": "event", "ref": "ev_1", "quote": "Use pnpm" },
                        { "kind": "event", "ref": "ev_2", "quote": "Use pnpm" },
                    ],
                    "trust": "inferred",
                    "level": "L1",
                    "status": "proposed",
                    "visibility": "private",
                    "validFrom": now,
                    "supersedes": [],
                    "copies": [],
                    "origin": origin,
                    "createdAt": now,
                    "updatedAt": now,
                },
            },
        }))
        .await;
        let said = |id: &str| MemoryEvidence {
            id: id.to_owned(),
            kind: "human.answered".to_owned(),
            origin: MemoryEvidenceOrigin::Person,
            at: now.clone(),
            run_id: None,
            actor: Some("owner-principal".to_owned()),
            text: "Use pnpm.".to_owned(),
            context: None,
        };
        let context = MemoryAdmissionContext {
            place: memory_session_place(WORKSPACE, None),
            evidence: vec![said("ev_1"), said("ev_2")],
            owner: MemoryRecordOwner {
                person: OWNER_PERSON.to_owned(),
                principal: "owner-principal".to_owned(),
            },
        };
        let proposals = [id.to_owned()];
        let admit = async |method| {
            let options = MemoryAdmitOptions {
                consolidation_run_id: "run_c".to_owned(),
                method,
                gate: None,
                guard: None,
            };
            t.service.admit(&proposals, context.clone(), options).await.unwrap()
        };
        let asked = admit(MemoryAdmissionMethodName::Ask).await;
        assert_eq!(asked.admitted, [""; 0]);
        let [MemoryWaiting { entry_id, reason }] = &asked.waiting[..] else {
            panic!("{asked:?}");
        };
        assert_eq!(entry_id, id);
        assert!(reason.contains("set to ask"), "{reason}");
        let admitted = admit(MemoryAdmissionMethodName::Auto).await;
        assert_eq!(admitted.admitted, [id]);
        assert_eq!(admitted.waiting, []);
        assert_eq!(admitted.uncertain, [""; 0]);
        assert_eq!((admitted.stopped, admitted.held), (None, Vec::new()));

        let digest = t.daemon.result(owner, "memory.digest", json!({})).await;
        assert_includes(
            &digest["admitted"],
            json!([{ "entryId": id, "undoable": true, "entry": { "text": "Use pnpm." } }]),
        );
        // Another principal, who is nobody, sees no one's own notes in a digest.
        let others = t.daemon.result(reader, "memory.digest", json!({})).await;
        assert_eq!(others["admitted"], json!([]));
        let undone = t.daemon.result(owner, "memory.undo", json!({ "id": id })).await;
        assert_eq!(undone["forgotten"], true);
        let digest = t.daemon.result(owner, "memory.digest", json!({})).await;
        let at = text(&digest["admitted"][0]["at"]);
        assert_eq!(
            digest["admitted"],
            json!([{ "entryId": id, "at": at, "undoable": false }])
        );
        // Purged, its owner is still known: whom it was hidden from before does not learn of it now.
        let others = t.daemon.result(reader, "memory.digest", json!({})).await;
        assert_eq!(others["admitted"], json!([]));
    });
}

#[test]
fn offers_the_digest_on_a_read_only_daemon_and_none_of_the_answers() {
    with_the_flag(async {
        let t = setup(Options {
            read_only: true,
            ..Options::default()
        })
        .await;
        let methods = t.daemon.methods(&t.tokens.owner).await;
        assert!(methods.iter().any(|method| method == "memory.digest"));
        for method in ["memory.accept", "memory.reject", "memory.undo"] {
            assert!(!methods.iter().any(|listed| listed == method), "{method}");
        }
    });
}
