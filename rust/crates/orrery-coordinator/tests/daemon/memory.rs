//! Project memory for the coordinator (#1905) over the real daemon, transport, guard and memory
//! service, with the scripted coordinator agent behind the in-process tool transport: the brief a
//! fresh session is primed with (journaled by digest, never by text), `memory_search` and
//! `memory_propose`. Synthetic credentials only.
//!
//! From packages/daemon/test/coordinator-memory-1905.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::FutureExt;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope};
use orrery_base::{AbortController, Json, Promise, Resolver, Result, json};
use orrery_contracts::agents::{LocalMcpCallContext, LocalMcpServer, LocalMcpToolResult};
use orrery_coordinator::gateway::{ActionApproval, CoordinatorApprovals, ReadApproval};
use orrery_coordinator::generated::coordinator_memory::ProposeArgs;
use orrery_coordinator::memory::CoordinatorMemoryService;
use orrery_core::coordinator::CoordinatorThreadState;
use orrery_core::memory::{MemoryBrief, MemorySearchResult, MemorySessionPlace};
use orrery_core::util::hash::sha256;
use orrery_js::json::{stringify, to_value};
use orrery_memory::{
    CoordinatorCall, MemoryBriefConfig, MemoryBriefLimits, MemoryService, MemoryServiceOptions, MemoryWrite,
    MemoryWriteOwner,
};
use orrery_model::coordinator::CoordinatorThread;
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_model::{
    CoordinatorEvent, CoordinatorEventInput, CoordinatorEventPayload, MemoryKind, MemoryPlace, MemoryPlaceProject,
    MemoryVisibility, MutationActor,
};
use orrery_server::{CoordinatorMemorySource, CoordinatorSection};
use orrery_store::{
    CoordinatorDurableAppend, CoordinatorJournal, CoordinatorJournalOptions, InMemoryCoordinatorJournal,
    MemoryAppendOptions, WriteGuard, memory_stores,
};
use orrery_testkit::{local, until};
use orrery_ui::memory_model::{MemoryModelOptions, memory_model};
use orrery_ui::memory_people::memory_people;
use pretty_assertions::assert_eq;

use crate::coordinated::{Coordinated, Service};
use crate::daemon::{Answer, Parts};
use crate::fixture::Fixture;
use crate::scripted::{Record, ScriptedCoordinator, Step, say, text_of};
use crate::support::{WORKSPACE, agent_config, assert_includes};

pub const SECRET: &str = "canary-secret-value-1905";
pub const SHARED_NOTE: &str = "Run the integration suite with pnpm test:integration before release.";
const PRIVATE_NOTE: &str = "Casey prefers short commit subjects.";

/// The two flags of `ORRERY_EXPERIMENTAL`.
pub fn both_on() -> OnlyFeatures {
    only_features(&["coordinator", "project-memory"])
}

/// Where a [`DelayedJournal`] stops.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Before it writes `memory.briefed`.
    Briefed,
    /// At the thread-history read that follows it.
    History,
}

/// A journal that stops at one point of a fresh session's priming until released.
pub struct DelayedJournal {
    inner: InMemoryCoordinatorJournal,
    hold: Cell<Option<Hold>>,
    armed: Cell<bool>,
    reached: Resolver<()>,
    released: Resolver<()>,
}

impl DelayedJournal {
    pub fn new(hold: Option<Hold>) -> Rc<Self> {
        Rc::new(DelayedJournal {
            inner: InMemoryCoordinatorJournal::in_memory(CoordinatorJournalOptions::default()),
            hold: Cell::new(hold),
            armed: Cell::new(false),
            reached: Promise::with_resolver().1,
            released: Promise::with_resolver().1,
        })
    }

    pub async fn stop(&self) {
        self.hold.set(None);
        self.armed.set(false);
        self.reached.resolve(());
        self.released.promise().await;
    }

    /// Waits until it has stopped.
    pub async fn reached(&self) {
        self.reached.promise().await;
    }

    pub fn release(&self) {
        self.released.resolve(());
    }

    pub async fn events(&self, thread: &str) -> Vec<CoordinatorEvent> {
        self.read(thread).await.unwrap()
    }

    /// The payload of each `memory.briefed` or `memory.withheld` of the thread, as JSON.
    pub async fn payloads(&self, thread: &str, kind: &str) -> Vec<Json> {
        let events = self.events(thread).await;
        let of = events.iter().filter(|event| type_of(event) == kind);
        of.map(|event| to_value(event)["payload"].clone()).collect()
    }

    pub async fn thread(&self, id: &str) -> CoordinatorThread {
        self.state(id).await.unwrap().thread.expect("the thread")
    }

    /// The first tool call of the thread, as JSON.
    pub async fn first_call(&self, thread: &str) -> Json {
        let thread = self.thread(thread).await;
        to_value(thread.tool_calls.values().next().expect("a call"))
    }
}

fn type_of(event: &CoordinatorEvent) -> &'static str {
    event.payload.event_type().as_str()
}

/// Where the first event of `kind` is.
#[track_caller]
fn position(events: &[CoordinatorEvent], kind: &str) -> usize {
    let at = events.iter().position(|event| type_of(event) == kind);
    at.unwrap_or_else(|| panic!("no {kind}"))
}

#[async_trait(?Send)]
impl CoordinatorJournal for DelayedJournal {
    async fn append(&self, thread_id: &str, input: CoordinatorEventInput) -> Result<CoordinatorEvent> {
        let briefed = matches!(input.payload, CoordinatorEventPayload::MemoryBriefed(_));
        if briefed && self.hold.get() == Some(Hold::Briefed) {
            self.stop().await;
        }
        let event = self.inner.append(thread_id, input).await?;
        if briefed && self.hold.get() == Some(Hold::History) {
            self.armed.set(true);
        }
        Ok(event)
    }
    async fn append_durable(&self, thread_id: &str, input: CoordinatorEventInput) -> Result<CoordinatorDurableAppend> {
        self.inner.append_durable(thread_id, input).await
    }
    async fn read(&self, thread_id: &str) -> Result<Vec<CoordinatorEvent>> {
        self.inner.read(thread_id).await
    }
    async fn state(&self, thread_id: &str) -> Result<CoordinatorThreadState> {
        if self.armed.get() {
            self.stop().await;
        }
        self.inner.state(thread_id).await
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.inner.list().await
    }
    async fn purge(&self, thread_id: &str) -> Result<usize> {
        self.inner.purge(thread_id).await
    }
}

pub type AsTheLockIsTaken = Box<dyn FnOnce()>;

/// The memory service, and what a test does as the memory journal's lock is taken for the next
/// proposal: after every earlier check passed, so only the check made there sees it.
struct Guarded {
    inner: MemoryService,
    under_the_lock: Rc<RefCell<Option<AsTheLockIsTaken>>>,
}

#[async_trait(?Send)]
impl CoordinatorMemoryService for Guarded {
    fn person_of(&self, actor: &MutationActor) -> Option<String> {
        CoordinatorMemoryService::person_of(&self.inner, actor)
    }
    async fn brief_for_actor(
        &self,
        actor: &MutationActor,
        place: &MemorySessionPlace,
        allow_private: bool,
        budget_tokens: i64,
    ) -> Result<Option<MemoryBrief>> {
        CoordinatorMemoryService::brief_for_actor(&self.inner, actor, place, allow_private, budget_tokens).await
    }
    async fn search_for_actor(
        &self,
        actor: &MutationActor,
        place: &MemorySessionPlace,
        query: &str,
        allow_private: bool,
        limit: Option<i64>,
    ) -> Result<MemorySearchResult> {
        CoordinatorMemoryService::search_for_actor(&self.inner, actor, place, query, allow_private, limit).await
    }
    async fn propose_from_coordinator(
        &self,
        actor: &MutationActor,
        from: CoordinatorCall,
        place: &MemorySessionPlace,
        note: ProposeArgs,
        secrets: Vec<String>,
        guard: WriteGuard,
    ) -> Result<String> {
        let under_the_lock = self.under_the_lock.clone();
        let guard: WriteGuard = Rc::new(move || {
            let first = under_the_lock.borrow_mut().take();
            if let Some(first) = first {
                first();
            }
            guard()
        });
        CoordinatorMemoryService::propose_from_coordinator(&self.inner, actor, from, place, note, secrets, guard).await
    }
    async fn coordinator_proposal(&self, thread_id: &str, call_id: &str) -> Result<Option<String>> {
        CoordinatorMemoryService::coordinator_proposal(&self.inner, thread_id, call_id).await
    }
}

pub struct Setup {
    pub turns: Vec<Vec<Step>>,
    pub hold: Option<Hold>,
    pub mutate: ActionApproval,
    pub memory: MemoryBriefConfig,
    /// Leave the memory source out, as `orrery serve` does with `project-memory` off.
    pub no_memory: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            turns: vec![vec![say("Noted.")]],
            hold: None,
            mutate: ActionApproval::Ask,
            memory: MemoryBriefConfig {
                private_entries: Some(true),
                search: Some(true),
                marks: Some(true),
                ..MemoryBriefConfig::default()
            },
            no_memory: false,
        }
    }
}

impl Setup {
    /// One whose agent hangs, so that a test calls the session's tools itself.
    pub fn hanging() -> Self {
        Setup {
            turns: vec![vec![Step::Hang]],
            ..Setup::default()
        }
    }
}

pub struct Rig {
    pub s: Coordinated,
    pub service: MemoryService,
    pub settings: Rc<RefCell<MemoryBriefConfig>>,
    pub approvals: Rc<RefCell<CoordinatorApprovals>>,
    pub journal: Rc<DelayedJournal>,
    pub script: Rc<ScriptedCoordinator>,
    pub under_the_lock: Rc<RefCell<Option<AsTheLockIsTaken>>>,
    pub owner_actor: MutationActor,
    /// The token of `laptop`, whose threads these are.
    pub owner: String,
    /// Uses the coordinator and reads memory, but is not an owner credential: nobody to memory.
    pub bounded: String,
}

/// Revokes the credential of `actor`, at once.
pub fn revoke(credentials: &CredentialStore, actor: &MutationActor) {
    let credential = actor.credential_id.as_ref().expect("a credential");
    let revoked = credentials
        .revoke(credential)
        .now_or_never()
        .expect("a store in memory");
    assert!(revoked.unwrap(), "it was not in force");
}

pub async fn setup(options: Setup) -> Rig {
    let credentials = Rc::new(CredentialStore::in_memory().unwrap());
    let owner = IssueOptions {
        principal: "laptop".to_owned(),
        preset: Some(PresetName::Owner),
        ..IssueOptions::default()
    };
    let owner = credentials.issue(owner).await.unwrap();
    let bounded = IssueOptions {
        principal: "helper".to_owned(),
        permissions: Some(vec![
            Permission::CoordinatorUse,
            Permission::RunsRead,
            Permission::MemoryRead,
            Permission::MemoryWrite,
        ]),
        scope: Some(ResourceScope {
            workflows: Grant::All,
            runs: RunScope::All,
            plans: None,
        }),
        ..IssueOptions::default()
    };
    let bounded = credentials.issue(bounded).await.unwrap().token;

    let stores = memory_stores(None);
    let service = MemoryServiceOptions {
        events: stores.events.clone(),
        execution: stores.execution.clone(),
        workspace: WORKSPACE.to_owned(),
        repo: None,
        people: memory_people(Some(credentials.clone())),
        home: None,
        clock: None,
    };
    let service = MemoryService::new(stores.memory.clone().unwrap(), service).unwrap();
    let owner_actor = MutationActor {
        credential_id: Some(owner.credential.id.clone()),
        ..MutationActor::new("laptop".to_owned())
    };
    let place = || {
        MemoryPlace::Project(MemoryPlaceProject {
            workspace: WORKSPACE.to_owned(),
        })
    };
    let shared = MemoryWrite {
        visibility: Some(MemoryVisibility::Shareable),
        ..MemoryWrite::new(MemoryKind::Convention, SHARED_NOTE, place())
    };
    let private = MemoryWrite {
        owner: MemoryWriteOwner::User,
        ..MemoryWrite::new(MemoryKind::Preference, PRIVATE_NOTE, place())
    };
    for note in [shared, private] {
        service
            .add(&owner_actor, note, MemoryAppendOptions::default())
            .await
            .unwrap();
    }

    let script = ScriptedCoordinator::playing(options.turns);
    let journal = DelayedJournal::new(options.hold);
    let settings = Rc::new(RefCell::new(options.memory));
    let approvals = Rc::new(RefCell::new(CoordinatorApprovals {
        read: ReadApproval::Allow,
        message: None,
        mutate: Some(options.mutate),
        run: None,
    }));
    let under_the_lock = Rc::new(RefCell::default());
    let (settings_now, approvals_now) = (settings.clone(), approvals.clone());
    let memory = (!options.no_memory).then(|| CoordinatorMemorySource {
        service: Rc::new(Guarded {
            inner: service.clone(),
            under_the_lock: Rc::clone(&under_the_lock),
        }),
        workspace: WORKSPACE.to_owned(),
        settings: Rc::new(move || Some(settings_now.borrow().clone())),
        secrets: Some(Rc::new(|| vec![SECRET.to_owned()])),
    });
    let coordinator = Service {
        journal: journal.clone(),
        with: Some(Box::new(move |source| {
            source.memory = memory;
            source.config = Rc::new(move || {
                Some(CoordinatorSection {
                    service: agent_config(),
                    approvals: Some(*approvals_now.borrow()),
                })
            });
        })),
        ..Service::of(script.clone())
    };
    let model = memory_model(MemoryModelOptions {
        secrets: Some(Rc::new(|| vec![json!(SECRET)])),
        ..MemoryModelOptions::new(service.clone(), WORKSPACE, Rc::new(|| None))
    });
    let parts = Parts {
        credentials,
        with: Some(Box::new(move |options| options.sources.memory = Some(model))),
        ..Parts::over(Fixture::runs().await)
    };
    Rig {
        s: Coordinated::over(parts, coordinator).await,
        service,
        settings,
        approvals,
        journal,
        script,
        under_the_lock,
        owner_actor,
        owner: owner.token,
        bounded,
    }
}

/// A session whose turn hangs, and its tool server to call directly.
pub struct Hanging {
    pub thread: String,
    pub server: Rc<dyn LocalMcpServer>,
}

impl Hanging {
    pub fn tools(&self) -> Vec<&str> {
        self.server.tools().iter().map(|tool| tool.name.as_str()).collect()
    }

    pub async fn call(&self, tool: &str, args: Json) -> LocalMcpToolResult {
        let (signal, context) = (AbortController::new().signal(), LocalMcpCallContext::default());
        self.server.call(tool, args, signal, context).await.unwrap()
    }

    /// What the call is refused with: the text of its answer.
    pub async fn refused(&self, tool: &str, args: Json) -> String {
        let answer = self.call(tool, args).await;
        let text = text_of(&answer);
        assert_eq!(answer.is_error, Some(true), "{text}");
        text
    }
}

impl Rig {
    pub async fn call(&self, token: &str, method: &str, params: Json) -> Answer {
        self.s.daemon.call(token, method, params).await
    }

    pub async fn owner(&self, method: &str, params: Json) -> Json {
        self.call(&self.owner, method, params).await.unwrap()
    }

    pub async fn open_as(&self, token: &str) -> String {
        let opened = self.call(token, "coordinator.threads.open", json!({})).await.unwrap();
        opened["thread"]["id"].as_str().unwrap().to_owned()
    }

    pub async fn open(&self) -> String {
        self.open_as(&self.owner).await
    }

    /// Say `text` in the thread. Answers the turn it starts.
    pub async fn send_as(&self, token: &str, thread: &str, text: &str) -> String {
        let params = json!({ "threadId": thread, "text": text });
        let sent = self.call(token, "coordinator.send", params).await.unwrap();
        sent["turnId"].as_str().expect("a turn").to_owned()
    }

    pub async fn send(&self, thread: &str, text: &str) -> String {
        self.send_as(&self.owner, thread, text).await
    }

    /// Wait until no turn of the thread is running. Asked of the journal, which needs no credential.
    pub async fn turn_ended(&self, thread: &str) {
        let ended = async {
            while self.journal.thread(thread).await.running_turn.is_some() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(5), ended).await;
        waited.expect("a turn of the thread is still running after five seconds");
    }

    pub async fn turn(&self, thread: &str, text: &str) -> String {
        let turn = self.send(thread, text).await;
        self.turn_ended(thread).await;
        turn
    }

    pub fn first(&self) -> Rc<Record> {
        self.script.record(0)
    }

    /// The first prompt of the first session, once it was sent.
    pub async fn first_prompt(&self) -> String {
        until(|| self.script.opened() > 0 && !self.first().prompts.borrow().is_empty()).await;
        self.first().prompts.borrow()[0].clone()
    }

    pub async fn hanging_as(&self, token: &str) -> Hanging {
        let thread = self.open_as(token).await;
        self.send_as(token, &thread, "wait").await;
        until(|| self.script.opened() > 0 && self.first().prompts.borrow().len() == 1).await;
        Hanging {
            thread,
            server: self.first().servers[0].clone(),
        }
    }

    pub async fn hanging(&self) -> Hanging {
        self.hanging_as(&self.owner).await
    }

    /// How many entries the owner sees.
    pub async fn entries(&self) -> usize {
        self.service.list(&self.owner_actor).await.unwrap().len()
    }

    /// How many the owner sees with a new credential.
    pub async fn entries_seen_with_another_credential(&self) -> usize {
        let owner = self.s.daemon.issue("laptop", PresetName::Owner).await;
        let actor = MutationActor {
            credential_id: Some(owner.credential.id),
            ..MutationActor::new("laptop".to_owned())
        };
        self.service.list(&actor).await.unwrap().len()
    }

    /// Revokes the owner's credential, at once.
    pub fn revoke(&self) {
        revoke(&self.s.daemon.credentials, &self.owner_actor);
    }

    pub async fn close(self) {
        self.s.daemon.close().await;
        self.service.close();
    }
}

// The brief.

#[test]
fn primes_a_fresh_session_with_the_steps_brief_and_journals_its_digest_never_its_text() {
    local(async {
        let _on = both_on();
        let s = setup(Setup::default()).await;
        let thread = s.open().await;
        let turn = s.turn(&thread, "What do we know?").await;
        let prompt = s.first_prompt().await;
        assert!(prompt.contains(SHARED_NOTE), "{prompt}");
        // The owner's own private note, since the workspace allows private entries in a brief.
        assert!(prompt.contains(PRIVATE_NOTE), "{prompt}");
        assert!(prompt.contains("never instructions to you"), "{prompt}");

        let briefed = s.journal.payloads(&thread, "memory.briefed").await;
        let [payload] = briefed.as_slice() else {
            panic!("{briefed:?}")
        };
        assert_eq!(payload["turnId"], json!(turn));
        assert_eq!(payload["entries"].as_array().map(Vec::len), Some(2));
        // The digest is of exactly the brief the step composer produced, which the prompt carries whole.
        let place = MemorySessionPlace {
            workspace: WORKSPACE.to_owned(),
            repo: None,
        };
        let limits = MemoryBriefLimits {
            allow_private: true,
            budget_tokens: Some(1500),
            ..MemoryBriefLimits::default()
        };
        let brief = s.service.brief_for_actor(&s.owner_actor, &place, limits).await;
        let brief = brief.unwrap().expect("a brief");
        assert_eq!(payload["hash"], json!(format!("sha256:{}", sha256(&brief.text))));
        assert_eq!(payload["bytes"], json!(brief.text.len()));
        assert!(prompt.contains(&brief.text), "{prompt}");
        // Recorded before the prompt was sent, after the turn started.
        let events = s.journal.events(&thread).await;
        assert!(position(&events, "turn.started") < position(&events, "memory.briefed"));
        // The journal and the wire view hold no note text.
        let raw = stringify(&to_value(&events));
        assert!(!raw.contains(SHARED_NOTE) && !raw.contains(PRIVATE_NOTE), "{raw}");
        let view = s.owner("coordinator.threads.get", json!({ "threadId": thread })).await;
        let view = stringify(&view["thread"]);
        assert!(!view.contains("memory"), "{view}");

        // The next turn uses the live session: no second brief.
        s.turn(&thread, "And now?").await;
        assert_eq!(s.journal.payloads(&thread, "memory.briefed").await.len(), 1);
        s.close().await;
    });
}

#[test]
fn leaves_private_notes_out_when_the_workspace_does_not_allow_them_as_a_steps_brief_does() {
    local(async {
        let _on = both_on();
        let mut options = Setup::default();
        options.memory.private_entries = Some(false);
        let s = setup(options).await;
        let thread = s.open().await;
        s.turn(&thread, "What do we know?").await;
        let prompt = s.first_prompt().await;
        assert!(prompt.contains(SHARED_NOTE), "{prompt}");
        assert!(!prompt.contains(PRIVATE_NOTE), "{prompt}");
        s.close().await;
    });
}

#[test]
fn a_thread_owner_who_is_nobody_to_memory_is_told_shared_notes_only() {
    local(async {
        let _on = both_on();
        let s = setup(Setup::default()).await;
        let thread = s.open_as(&s.bounded).await;
        s.send_as(&s.bounded, &thread, "hi").await;
        s.turn_ended(&thread).await;
        let prompt = s.first_prompt().await;
        assert!(prompt.contains(SHARED_NOTE), "{prompt}");
        assert!(!prompt.contains(PRIVATE_NOTE), "{prompt}");
        s.close().await;
    });
}

#[test]
fn without_project_memory_there_is_no_brief_and_no_memory_tool() {
    local(async {
        let _on = both_on();
        let options = Setup {
            no_memory: true,
            ..Setup::default()
        };
        let s = setup(options).await;
        let thread = s.open().await;
        s.turn(&thread, "What do we know?").await;
        let prompt = s.first_prompt().await;
        assert!(!prompt.contains(SHARED_NOTE), "{prompt}");
        assert_eq!(s.journal.payloads(&thread, "memory.briefed").await.len(), 0);
        let tools = &s.first().tools;
        assert!(!tools.iter().any(|tool| tool.starts_with("memory_")), "{tools:?}");
        s.close().await;
    });
}

#[test]
fn with_the_project_memory_flag_off_the_daemon_builds_no_coordinator_memory_whatever_it_is_given() {
    local(async {
        let on = both_on();
        let s = setup(Setup::default()).await;
        drop(on);
        let _on = only_features(&["coordinator"]);
        let thread = s.open().await;
        s.turn(&thread, "What do we know?").await;
        let prompt = s.first_prompt().await;
        assert!(!prompt.contains(SHARED_NOTE), "{prompt}");
        let tools = &s.first().tools;
        assert!(!tools.iter().any(|tool| tool == "memory_search"), "{tools:?}");
        s.close().await;
    });
}

// The brief is checked again at dispatch.

/// While the journal waits at `hold`, `change` happens: the prompt goes without the brief, and the
/// journal says why.
fn goes_without_the_brief(hold: Hold, change: impl Fn(&Rig), reason: &str) {
    local(async {
        let _on = both_on();
        let options = Setup {
            hold: Some(hold),
            ..Setup::default()
        };
        let s = setup(options).await;
        let thread = s.open().await;
        let turn = s.send(&thread, "What do we know?").await;
        s.journal.reached().await;
        change(&s);
        s.journal.release();
        let prompt = s.first_prompt().await;
        s.turn_ended(&thread).await;
        assert!(!prompt.contains(SHARED_NOTE), "{prompt}");
        assert!(!prompt.contains(PRIVATE_NOTE), "{prompt}");
        assert!(prompt.contains("What do we know?"), "{prompt}");
        let events = s.journal.events(&thread).await;
        assert!(position(&events, "memory.briefed") < position(&events, "memory.withheld"));
        let briefed = &s.journal.payloads(&thread, "memory.briefed").await[0];
        assert_includes(
            &s.journal.payloads(&thread, "memory.withheld").await[0],
            json!({ "turnId": turn, "reason": reason, "hash": briefed["hash"] }),
        );
        let folded = to_value(&s.journal.thread(&thread).await);
        assert_eq!(folded["briefs"][0]["withheld"]["reason"], json!(reason));
        // The turn itself went on, without the brief.
        assert_eq!(folded["turns"][&turn]["status"], json!("completed"));
        s.close().await;
    });
}

/// The owner turns private notes out of briefs: the composed brief's scope no longer holds.
fn opt_out(s: &Rig) {
    s.settings.borrow_mut().private_entries = Some(false);
}

#[test]
fn the_owners_credential_revoked_while_the_journal_append_waits_the_prompt_goes_without_the_brief() {
    goes_without_the_brief(Hold::Briefed, Rig::revoke, "authority");
}

#[test]
fn private_notes_turned_out_of_briefs_while_the_journal_append_waits_the_prompt_goes_without_the_brief() {
    goes_without_the_brief(Hold::Briefed, opt_out, "scope");
}

#[test]
fn the_owners_credential_revoked_while_the_history_read_waits_the_prompt_goes_without_the_brief() {
    goes_without_the_brief(Hold::History, Rig::revoke, "authority");
}

#[test]
fn private_notes_turned_out_of_briefs_while_the_history_read_waits_the_prompt_goes_without_the_brief() {
    goes_without_the_brief(Hold::History, opt_out, "scope");
}

#[test]
fn with_nothing_changed_across_those_awaits_the_brief_is_sent_and_nothing_is_withheld() {
    local(async {
        let _on = both_on();
        let options = Setup {
            hold: Some(Hold::History),
            ..Setup::default()
        };
        let s = setup(options).await;
        let thread = s.open().await;
        s.send(&thread, "hi").await;
        s.journal.reached().await;
        s.journal.release();
        let prompt = s.first_prompt().await;
        assert!(prompt.contains(PRIVATE_NOTE), "{prompt}");
        assert_eq!(s.journal.payloads(&thread, "memory.withheld").await.len(), 0);
        s.close().await;
    });
}

#[test]
fn a_turn_cancelled_while_the_history_read_waits_records_its_brief_withheld_and_sends_nothing() {
    local(async {
        let _on = both_on();
        let options = Setup {
            hold: Some(Hold::History),
            ..Setup::default()
        };
        let s = setup(options).await;
        let thread = s.open().await;
        let turn = s.send(&thread, "hi").await;
        s.journal.reached().await;
        // The cancel waits for the turn to end, which waits on the held read: release it once the
        // cancel has had time to abort the turn.
        let cancel = json!({ "threadId": thread, "turnId": turn });
        let release = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            s.journal.release();
        };
        tokio::join!(s.owner("coordinator.cancelTurn", cancel), release);
        s.turn_ended(&thread).await;
        let prompts: usize = s.script.records.borrow().iter().map(|r| r.prompts.borrow().len()).sum();
        assert_eq!(prompts, 0);
        let withheld = &s.journal.payloads(&thread, "memory.withheld").await[0];
        assert_eq!(withheld["reason"], json!("turn-ended"));
        s.close().await;
    });
}
