//! A TypeScript process and a Rust one that use the same store at the same time, on files and on SQLite.
//! `ORRERY_ORACLE=1` runs these; see rust/vectors/README.md. The TypeScript half is
//! rust/vectors/store-format/both.rec.mjs, a process of its own, and has the same deeds as [`Writer`].
#![cfg(unix)] // No store is switched on Windows yet (#947), and there is no SIGSTOP.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};
use std::{env, fs, io, process, slice, thread};

use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_core::ids::{IdPrefix, keyed_id};
use orrery_core::peers::{PeerScopeState, peer_participant_id, peer_run_scope_id};
use orrery_js::date;
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::{Artifact, Request};
use orrery_schema::Parse;
use orrery_store::{
    ArtifactQuery, ConditionalWriteResult, LeaseRequest, MailboxAppendOptions, MailboxDecide, MailboxJournal,
    MemoryAppendOptions, Stores, WorkItemClaim, file_stores, hold_store_writer, live_store_writers, owns_lease,
    with_ownership,
};
use orrery_store_format::sqlite::stores::{SQLITE_METADATA_FILE, SqliteStoresOptions, sqlite_stores};
use orrery_store_format::store_format::{StoreFormatMode, StoreFormatOptions, enter_store_format};
use orrery_store_format::store_format_carryover::Hook;
use orrery_store_format::store_format_switch::{
    SwitchHooks, SwitchOptions, SwitchOutcome, switch_store_to_files, switch_store_to_sqlite,
};
use orrery_sys::crypto::sha256_hex;
use orrery_sys::file_lock::LOCK_SILENT_AFTER_MS;
use orrery_sys::os;
use orrery_testkit::local;
use orrery_vectors::{Answer, Oracle};
use pretty_assertions::assert_eq;
use rustix::process::{Flock, FlockType, Pid, Signal, WaitOptions, fcntl_getlk, kill_process, waitpid};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

const RUST: &str = "rust";
const TYPESCRIPT: &str = "typescript";
const VERSION: &str = "0.8.0";
const AT: &str = "2026-12-10T00:00:00.000Z";
const RUN: &str = "run_both";
const PLAN: &str = "plan_both";
const JOURNAL: &str = "both";
const REQUEST: &str = "req_both";

const JOURNALS: [&str; 4] = ["events", "plan", "memory", "peers"];
/// All that a writer can do.
const DEEDS: [&str; 9] = [
    "events",
    "plan",
    "memory",
    "peers",
    "request",
    "same-content",
    "same-id",
    "claim",
    "lease",
];

/// More than a lock's own 60 s, so that a side stuck at one can say so itself.
const PATIENCE: Duration = Duration::from_secs(90);
/// How long the one that is to be killed runs between two looks at what it holds.
const STEP: Duration = Duration::from_micros(100);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Backend {
    File,
    Sqlite,
}

impl Backend {
    fn open(self, store: &str) -> Result<Stores> {
        match self {
            Backend::File => file_stores(store, None, None),
            Backend::Sqlite => sqlite_stores(store, SqliteStoresOptions::default()),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Backend::File => "file",
            Backend::Sqlite => "sqlite",
        }
    }
}

fn typed<T: DeserializeOwned>(raw: Json) -> T {
    from_value(raw).unwrap()
}

/// The time that far into the scope of peers.
fn at(seconds: i64) -> String {
    date::to_iso_string(date::parse(AT).unwrap() + seconds * 1000)
}

// ---------------------------------------------------------------- what one side does

/// What either side does in a loop.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Loop {
    store: String,
    backend: Backend,
    /// The directory where the two leave each other signs, and where both write the log of what they did.
    meeting: String,
    me: String,
    other: String,
    /// What to do in each step, with what to write: JSON where `<label>` stands for the writer and the step.
    writes: Vec<(String, String)>,
    /// The number of the first step.
    first: usize,
    steps: usize,
    /// How many steps each takes before the two wait for each other again. The faster one cannot be done, nor
    /// keep a lock to itself, before the slower one has begun.
    together: usize,
    /// Take the steps once this sign is there, and as many as it takes until then.
    after: Option<String>,
}

/// The Rust half; `deeds` and `loop` in both.rec.mjs are the other one.
struct Writer {
    input: Loop,
    stores: Stores,
}

/// A journal's append lost its place to the other writer eight times in a row, wrote nothing and says so.
async fn again<T>(mut append: impl AsyncFnMut() -> Result<T>) -> Result<T> {
    loop {
        match append().await {
            Err(error) if error.is(ErrorCode::RetryConflict) && error.message().ends_with("; try again") => {}
            done => return done,
        }
    }
}

/// Where a journal put an event, once a read has shown it there, with no gap and nothing twice before it.
fn placed(event: &impl Serialize, events: &Json) -> String {
    let event = to_value(event);
    assert_numbered(events);
    assert_eq!(events[event["seq"].as_u64().unwrap() as usize], event);
    stringify(&event["seq"])
}

#[track_caller]
fn assert_numbered(events: &Json) {
    for (seq, event) in events.as_array().unwrap().iter().enumerate() {
        assert_eq!(event["seq"], json!(seq), "{events}");
    }
}

impl Writer {
    async fn run(input: Loop) -> Result<()> {
        let stores = input.backend.open(&input.store)?;
        let writer = Writer { input, stores };
        let ended = writer.steps().await;
        if let Some(close) = &writer.stores.close {
            close();
        }
        ended
    }

    async fn steps(&self) -> Result<()> {
        let Loop {
            me,
            writes,
            first,
            together,
            ..
        } = &self.input;
        let mut left = self.input.steps;
        for n in *first.. {
            if left == 0 {
                break;
            }
            if (n - first).is_multiple_of(*together) {
                self.meet(n).await;
            }
            for (deed, template) in writes {
                let started = Instant::now();
                let write = parse(&template.replace("<label>", &format!("{me}-{n}"))).unwrap();
                let outcome = self.deed(deed, write, n).await?;
                self.note(&format!("{deed} {n} {} {outcome}", started.elapsed().as_millis()));
            }
            if self.input.after.as_ref().is_none_or(|after| self.sign(after).exists()) {
                left -= 1;
            }
        }
        Ok(())
    }

    fn sign(&self, name: &str) -> PathBuf {
        Path::new(&self.input.meeting).join(name)
    }

    /// One write each, which `O_APPEND` keeps whole and in the order they came.
    fn note(&self, words: &str) {
        let mut log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.sign("log"))
            .unwrap();
        log.write_all(format!("{} {words}\n", self.input.me).as_bytes())
            .unwrap();
    }

    /// Leave the other a sign that this side is at step `n`, and wait for the other's.
    async fn meet(&self, n: usize) {
        let Loop { me, other, .. } = &self.input;
        fs::write(self.sign(&format!("{me}.{n}")), "").unwrap();
        let (there, failed) = (
            self.sign(&format!("{other}.{n}")),
            self.sign(&format!("{other}.failed")),
        );
        let deadline = Instant::now() + PATIENCE;
        while !there.exists() {
            if let Ok(error) = fs::read_to_string(&failed) {
                panic!("{other} failed: {error}");
            }
            assert!(Instant::now() < deadline, "{other} never came to step {n}");
            tokio::task::yield_now().await;
        }
    }

    async fn deed(&self, deed: &str, write: Json, n: usize) -> Result<String> {
        let (Loop { me, .. }, stores) = (&self.input, &self.stores);
        let label = format!("{me}-{n}");
        Ok(match deed {
            "events" => {
                let event = stores.events.append(typed(write)).await?;
                placed(&event, &to_value(&stores.events.read(RUN).await?))
            }
            "plan" => {
                let event = stores.plan.journal.append(typed(write)).await?;
                placed(&event, &to_value(&stores.plan.journal.read(PLAN).await?))
            }
            "memory" => {
                let memory = stores.memory.as_ref().unwrap();
                let append = async || {
                    let input = typed(write["input"].clone());
                    memory.append(JOURNAL, input, MemoryAppendOptions::default()).await
                };
                placed(&again(append).await?, &to_value(&memory.read(JOURNAL).await?))
            }
            "peers" => {
                let peers = stores.peers.as_ref().unwrap();
                let scope = write["scope"].as_str().unwrap();
                let decide = admits(&write["message"], &label);
                let append = async || {
                    peers
                        .append(scope, decide.clone(), MailboxAppendOptions::default())
                        .await
                };
                let event = again(append).await?.event.unwrap();
                placed(&*event, &messages(&**peers, scope).await?)
            }
            "request" => self.count_up().await?.to_string(),
            // One content under two ids.
            "same-content" => {
                self.put(write, &format!("art-{label}"), &format!("the same {n}"))
                    .await?
            }
            // One id with two contents.
            "same-id" => {
                self.put(write, &format!("art-both-{n}"), &format!("by {label}"))
                    .await?
            }
            "lease" => self.hold_lease(write["resource"].as_str().unwrap()).await?,
            "claim" => {
                let mut claim: WorkItemClaim = typed(write);
                claim.work_item_id = format!("item-{n}");
                claim.run_id.clone_from(me);
                let holder = stores.claims.claim(claim.clone()).await?.run_id;
                // It frees what is its own only.
                if holder != *me {
                    stores.claims.release(&claim.work_item_id, me, None).await?;
                }
                holder
            }
            _ => panic!("no deed {deed}"),
        })
    }

    /// Counts the request's title up. Answers how often the other's number came first.
    async fn count_up(&self) -> Result<usize> {
        let requests = self.stores.requests.versioned().unwrap();
        let mut current = requests.get_versioned(REQUEST).await?.unwrap();
        for lost in 0.. {
            let mut next = current.doc;
            // Always as long, so that the file of the collection is too: only its time and its inode tell it is
            // another.
            next.title = format!("{:06}", next.title.parse::<usize>().unwrap() + 1);
            match requests.put_if_version(next, Some(&current.version)).await? {
                ConditionalWriteResult::Written(_) => return Ok(lost),
                ConditionalWriteResult::Conflict { current: theirs } => current = theirs.unwrap(),
            }
        }
        unreachable!()
    }

    async fn put(&self, mut artifact: Json, id: &str, body: &str) -> Result<String> {
        artifact["id"] = id.into();
        artifact["contentHash"] = sha256_hex(body).into();
        artifact["size"] = body.len().into();
        let artifact = Artifact::parse(&artifact)?;
        self.stores.artifacts.put(artifact, body.as_bytes().to_vec()).await?;
        Ok("-".to_owned())
    }

    async fn hold_lease(&self, resource: &str) -> Result<String> {
        let (leases, me) = (&self.stores.leases, &self.input.me);
        let request = LeaseRequest {
            resource: resource.to_owned(),
            holder: me.clone(),
            ..LeaseRequest::default()
        };
        let lease = loop {
            let lease = leases.acquire(request.clone()).await?;
            if owns_lease(&lease, me) {
                break lease;
            }
            tokio::task::yield_now().await;
        };
        self.note("holds");
        let write = async || {
            self.note("writes");
            Ok(())
        };
        with_ownership(&**leases, &lease, write).await?;
        assert!(leases.renew(&lease).await?.is_some(), "{me} lost its lease");
        self.note("releases");
        leases.release(&lease).await?;
        Ok("-".to_owned())
    }
}

fn admits(message: &Json, label: &str) -> MailboxDecide {
    let mut message = message.clone();
    message["envelope"]["messageId"] = keyed_id(IdPrefix::PeerMessage, &[label]).into();
    Rc::new(move |state: &PeerScopeState| {
        let mut message = message.clone();
        let recipient = message["envelope"]["recipients"][0].as_str().unwrap().to_owned();
        let seq = state.next_recipient_seq.get(&recipient).copied().unwrap_or(0);
        // Time in a scope does not go back, so whoever writes later says a later time.
        message["at"] = at(state.next_seq).into();
        message["envelope"]["createdAt"] = message["at"].clone();
        message["envelope"]["expiresAt"] = at(state.next_seq + 3000).into();
        message["deliveries"] = json!([{ "recipient": recipient, "seq": seq }]);
        Ok(Some(typed(message)))
    })
}

async fn messages(peers: &dyn MailboxJournal, scope: &str) -> Result<Json> {
    let events = peers.read(scope).await?;
    Ok(events.iter().map(|event| to_value(&**event)).collect())
}

/// All that a store holds, for both sides to say.
async fn everything(stores: &Stores) -> Result<Json> {
    let mut all = json!({ "events": [], "plan": [], "memory": [], "peers": [], "artifacts": [] });
    let mut add = |kind: &str, entry: Json| all[kind].as_array_mut().unwrap().push(entry);
    let (memory, peers) = (stores.memory.as_ref().unwrap(), stores.peers.as_ref().unwrap());
    for id in stores.events.list_runs().await? {
        add("events", json!([id, to_value(&stores.events.read(&id).await?)]));
    }
    for id in stores.plan.journal.list_plans().await? {
        add("plan", json!([id, to_value(&stores.plan.journal.read(&id).await?)]));
    }
    for id in memory.list().await? {
        add("memory", json!([id, to_value(&memory.read(&id).await?)]));
    }
    for id in peers.list().await? {
        add("peers", json!([id, messages(&**peers, &id).await?]));
    }
    for artifact in stores.artifacts.list(ArtifactQuery::default()).await? {
        let content = stores.artifacts.content(&artifact.id).await?;
        add("artifacts", json!([to_value(&artifact), content]));
    }
    all["requests"] = to_value(&stores.requests.list().await?);
    all["leases"] = to_value(&stores.leases.list().await?);
    all["claims"] = to_value(&stores.claims.list().await?);
    Ok(all)
}

// ---------------------------------------------------------------- the two together

/// The TypeScript process.
struct TypeScript(Oracle);

impl TypeScript {
    /// `None` unless `ORRERY_ORACLE=1`, so that `cargo test` needs no Node.
    fn process() -> Option<Self> {
        Oracle::start("store-format/both").map(TypeScript)
    }

    #[track_caller]
    fn ask<T: DeserializeOwned>(&mut self, group: &str, input: &Json) -> T {
        self.0.ask(group, &stringify(input)).output()
    }

    /// Start its loop, which goes on by itself, and answer its process.
    #[track_caller]
    fn start(&mut self, input: &Loop) -> Pid {
        Pid::from_raw(self.ask("start", &to_value(input))).unwrap()
    }

    /// Wait for its loop.
    #[track_caller]
    fn finish(&mut self) {
        assert_eq!(self.0.ask("finish", "null"), Answer::undefined());
    }
}

/// What this program does, instead of its tests, as a process of its own.
#[derive(Debug, Serialize, Deserialize)]
enum Role {
    Write(Loop),
    /// Have the store open and do nothing with it, and leave this sign once that is so.
    Hold {
        store: String,
        sign: PathBuf,
    },
}

const ROLE: &str = "ORRERY_TEST_ROLE";

/// A Rust process beside the test's own: to be killed, or to be another writer.
struct Rust(Child);

impl Rust {
    fn process(role: &Role) -> Self {
        let mut command = Command::new(env::current_exe().unwrap());
        command
            .args(["--exact", "child", "--nocapture"])
            .env(ROLE, stringify(&to_value(role)));
        Rust(command.stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap())
    }

    fn pid(&self) -> Pid {
        Pid::from_child(&self.0)
    }
}

impl Drop for Rust {
    fn drop(&mut self) {
        // The end of its input ends it.
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

/// Not a test: what [`Rust::process`] runs.
#[test]
fn child() {
    let Ok(role) = env::var(ROLE) else {
        return;
    };
    let input_ends = || io::stdin().read_to_end(&mut Vec::new()).unwrap();
    match typed(parse(&role).unwrap()) {
        Role::Write(input) => {
            thread::spawn(move || {
                input_ends();
                process::exit(0);
            });
            local(Writer::run(input)).unwrap();
        }
        Role::Hold { store, sign } => {
            let hold = hold_store_writer(&store, VERSION, RUST).unwrap();
            fs::write(sign, "").unwrap();
            input_ends();
            hold.release().unwrap();
        }
    }
}

/// A store, and where the two who work on it meet.
struct Scene {
    root: tempfile::TempDir,
    backend: Backend,
}

impl Scene {
    fn new(backend: Backend) -> Self {
        let root = tempfile::Builder::new().prefix("orrery-both-").tempdir().unwrap();
        fs::create_dir(root.path().join("meeting")).unwrap();
        let scene = Scene { root, backend };
        local(scene.seed()).unwrap();
        scene
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn store(&self) -> String {
        self.path(".orrery").to_str().unwrap().to_owned()
    }

    /// What must be there first: a run to append to, a scope with somebody in it, and a number to count up.
    async fn seed(&self) -> Result<()> {
        if self.backend == Backend::File {
            // As a start does, without which no store is switched.
            let options = StoreFormatOptions::new(VERSION, StoreFormatMode::Write);
            enter_store_format(&self.store(), options).await?;
        }
        let stores = self.backend.open(&self.store())?;
        let created = json!({
            "workflowId": "w", "workflowVersion": "1", "workspace": { "hostId": "local", "cwd": "/w" }, "vars": {},
        });
        let created = json!({ "type": "run.created", "runId": RUN, "payload": created });
        stores.events.append(typed(created)).await?;
        let request = json!({ "id": REQUEST, "title": "000000", "body": "", "createdAt": AT, "updatedAt": AT });
        stores.requests.put(Request::parse(&request)?).await?;
        let scope = peer_run_scope_id(RUN);
        let opened = json!({
            "seq": 0, "type": "scope.opened", "at": at(0), "version": 1,
            "scope": { "kind": "run", "scopeId": scope, "rootRunId": RUN },
        });
        for event in [opened, joined("a"), joined("b")] {
            let decide: MailboxDecide = Rc::new(move |_| Ok(Some(typed(event.clone()))));
            let peers = stores.peers.as_ref().unwrap();
            peers.append(&scope, decide, MailboxAppendOptions::default()).await?;
        }
        if let Some(close) = &stores.close {
            close();
        }
        Ok(())
    }

    /// The same loop for each side: Rust's, and TypeScript's.
    fn loops(&self, deeds: &[&str], first: usize, steps: usize, together: usize) -> [Loop; 2] {
        [(RUST, TYPESCRIPT), (TYPESCRIPT, RUST)].map(|(me, other)| Loop {
            store: self.store(),
            backend: self.backend,
            meeting: self.path("meeting").to_str().unwrap().to_owned(),
            me: me.to_owned(),
            other: other.to_owned(),
            writes: deeds
                .iter()
                .map(|deed| ((*deed).to_owned(), stringify(&write_of(deed))))
                .collect(),
            first,
            steps,
            together,
            after: None,
        })
    }

    /// All that the store holds, which is the same whoever reads it.
    #[track_caller]
    fn read(&self, typescript: &mut TypeScript) -> Json {
        let store = self.store();
        let ours = local(async {
            let stores = self.backend.open(&store)?;
            let all = everything(&stores).await;
            if let Some(close) = &stores.close {
                close();
            }
            all
        });
        let theirs: Json = typescript.ask(
            "everything",
            &json!({ "store": store, "backend": self.backend.as_str() }),
        );
        let ours = in_order(ours.unwrap());
        assert_eq!(in_order(theirs), ours);
        ours
    }

    /// Both loops at the same time, to their end.
    #[track_caller]
    fn work(&self, typescript: &mut TypeScript, deeds: &[&str], first: usize, steps: usize, together: usize) {
        let [ours, theirs] = self.loops(deeds, first, steps, together);
        typescript.start(&theirs);
        local(Writer::run(ours)).unwrap();
        typescript.finish();
        let log = self.log();
        for who in [RUST, TYPESCRIPT] {
            let done = log.of(who).filter(|done| done.n >= first).count();
            assert_eq!(done, deeds.len() * steps, "{who}");
        }
    }

    fn log(&self) -> Log {
        Log::read(&self.path("meeting/log"))
    }
}

/// Sorts what a store lists in no particular order.
fn in_order(mut all: Json) -> Json {
    for kind in ["events", "plan", "memory", "peers", "leases", "claims"] {
        all[kind].as_array_mut().unwrap().sort_by_key(stringify::<Json>);
    }
    all
}

fn participant(name: &str) -> String {
    peer_participant_id(&peer_run_scope_id(RUN), name)
}

fn joined(name: &str) -> Json {
    json!({
        "seq": 0,
        "type": "participant.registered",
        "at": at(0),
        "participant": {
            "participantId": participant(name),
            "scopeId": peer_run_scope_id(RUN),
            "groups": ["team"],
            "binding": { "kind": "step", "runId": RUN, "delegationId": participant(name), "nodeId": "n" },
            "label": name,
            "ownerPrincipalId": "owner",
            "generation": 1,
            "attempt": { "stepRunId": participant(name) },
            "can": ["discover", "send", "receive"],
            "deliveryMode": "tools",
            "steer": false,
            "inboxTurns": 1,
            "state": "registered",
            "registeredAt": at(0),
        },
    })
}

/// What a deed writes. Both sides fill in the same text, so that neither writes what the other would not.
fn write_of(deed: &str) -> Json {
    match deed {
        "events" => {
            let update = json!({ "kind": "agent_message_chunk", "text": "<label>", "raw": { "é\u{2028}": "😀" } });
            json!({
                "type": "agent.update",
                "runId": RUN,
                "payload": { "stepRunId": "step_1", "sessionId": "sess_1", "update": update },
            })
        }
        "plan" => json!({
            "type": "request.linked", "planId": PLAN, "origin": { "kind": "api" }, "payload": { "requestId": "<label>" },
        }),
        "memory" => {
            let entry = json!({
                "id": "<label>",
                "kind": "convention",
                "owner": { "kind": "shared" },
                "place": { "kind": "everywhere" },
                "text": "What <label> learned.",
                "sources": [{ "kind": "run", "ref": RUN }],
                "trust": "inferred",
                "level": "L1",
                "status": "proposed",
                "visibility": "private",
                "validFrom": AT,
                "supersedes": [],
                "copies": [],
                "origin": { "kind": "agent" },
                "createdAt": AT,
                "updatedAt": AT,
            });
            let input = json!({ "type": "memory.added", "origin": { "kind": "agent" }, "payload": { "entry": entry } });
            json!({ "journal": JOURNAL, "input": input })
        }
        "peers" => {
            let envelope = json!({
                "v": 1,
                "scopeId": peer_run_scope_id(RUN),
                "sender": { "participantId": participant("a"), "generation": 1 },
                "recipients": [participant("b")],
                "kind": "note",
                "priority": "normal",
                "intent": "inbox",
                "body": "<label>",
                "artifactRefs": [],
                "idempotencyKey": "<label>",
                "contentHash": "a".repeat(64),
                "provenance": {
                    "workflowId": "w", "workflowVersion": "1", "configurationGeneration": "g", "group": "team",
                },
            });
            let message = json!({ "seq": 0, "type": "message.admitted", "envelope": envelope });
            json!({ "scope": peer_run_scope_id(RUN), "message": message })
        }
        "request" => json!({ "id": REQUEST }),
        "same-content" | "same-id" => json!({
            "kind": "spec",
            "name": "<label>",
            "mediaType": "text/plain",
            "version": 1,
            "producedBy": { "runId": RUN },
            "createdAt": AT,
        }),
        "lease" => json!({ "resource": format!("run:{RUN}") }),
        "claim" => json!({ "workItemId": "", "runId": "", "branch": "main", "at": AT }),
        _ => panic!("no deed {deed}"),
    }
}

// ---------------------------------------------------------------- what came of it

/// A deed that is done: its writer was told so.
#[derive(Clone, Debug)]
struct Done {
    who: String,
    deed: String,
    n: usize,
    ms: u64,
    outcome: String,
}

/// What both did, in the order they did it.
struct Log {
    done: Vec<Done>,
    /// Who had the lease, and what it did with it.
    lease: Vec<(String, String)>,
}

impl Log {
    fn read(file: &Path) -> Self {
        let mut log = Log {
            done: Vec::new(),
            lease: Vec::new(),
        };
        let text = fs::read_to_string(file).unwrap_or_default();
        // The last line may be half there while the two still write.
        let whole = text.rfind('\n').map_or("", |end| &text[..end]);
        for line in whole.lines() {
            match line.split(' ').collect::<Vec<_>>()[..] {
                [who, deed, n, ms, outcome] => log.done.push(Done {
                    who: who.to_owned(),
                    deed: deed.to_owned(),
                    n: n.parse().unwrap(),
                    ms: ms.parse().unwrap(),
                    outcome: outcome.to_owned(),
                }),
                [who, what] => log.lease.push((who.to_owned(), what.to_owned())),
                _ => panic!("{line}"),
            }
        }
        log
    }

    fn of<'a>(&'a self, who: &'a str) -> impl Iterator<Item = &'a Done> {
        self.done.iter().filter(move |done| done.who == who)
    }

    fn deeds<'a>(&'a self, deed: &'a str) -> impl Iterator<Item = &'a Done> {
        self.done.iter().filter(move |done| done.deed == deed)
    }

    /// In how many of the stretches between two meetings the deeds of one came between those of the other.
    fn mixed(&self, together: usize) -> usize {
        let mut turns: BTreeMap<usize, Vec<&str>> = BTreeMap::new();
        for done in &self.done {
            let turns = turns.entry(done.n / together).or_default();
            if turns.last() != Some(&&*done.who) {
                turns.push(&done.who);
            }
        }
        turns.values().filter(|turns| turns.len() > 2).count()
    }
}

/// What a journal's event says it is: the writer and the step. The first events of a run and of a scope are no
/// writer's.
fn label_of<'a>(deed: &str, event: &'a Json) -> Option<&'a str> {
    let place = match deed {
        "events" => "/payload/update/text",
        "plan" => "/payload/requestId",
        "memory" => "/payload/entry/id",
        "peers" => "/envelope/body",
        _ => panic!("{deed} is no journal"),
    };
    event.pointer(place)?.as_str()
}

/// The store holds what `log` says was done, all of it and once. The one that was `killed`, if any, may have done
/// one thing more, which it was not told of; answers whether it did.
#[track_caller]
fn assert_holds(all: &Json, log: &Log, killed: Option<&str>) -> bool {
    let mut unsaid = 0;
    for deed in JOURNALS {
        let Some((_, first)) = all[deed].as_array().unwrap().first().map(|one| (&one[0], &one[1])) else {
            assert_eq!(log.deeds(deed).count(), 0);
            continue;
        };
        assert_numbered(first);
        let labels: Vec<_> = first
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|event| label_of(deed, event))
            .collect();
        let mut written = 0;
        for who in [RUST, TYPESCRIPT] {
            let theirs: Vec<_> = labels.iter().copied().filter(|label| label.starts_with(who)).collect();
            let told = log.of(who).filter(|done| done.deed == deed).count();
            let extra = theirs.len().checked_sub(told);
            assert!(
                extra == Some(0) || (extra == Some(1) && killed == Some(who)),
                "{deed}: {who} did {told}, there are {theirs:?}"
            );
            let expected: Vec<_> = (0..theirs.len()).map(|n| format!("{who}-{n}")).collect();
            assert_eq!(theirs, expected, "{deed}");
            written += theirs.len();
            unsaid += theirs.len() - told;
        }
        assert_eq!(labels.len(), written, "{deed}: {labels:?}");
        for done in log.deeds(deed) {
            let seq: usize = done.outcome.parse().unwrap();
            assert_eq!(
                label_of(deed, &first[seq]),
                Some(&*format!("{}-{}", done.who, done.n)),
                "{deed}"
            );
        }
    }

    let number: usize = all["requests"][0]["title"].as_str().unwrap().parse().unwrap();
    let counted = log.deeds("request").count();
    assert!(number >= counted, "{} were lost of {counted}", counted - number);
    unsaid += number - counted;

    unsaid += assert_holds_artifacts(all, log, killed);

    let mut owners = BTreeMap::new();
    for claim in all["claims"].as_array().unwrap() {
        owners.insert(claim["workItemId"].as_str().unwrap(), claim["runId"].as_str().unwrap());
    }
    let mut claimed = BTreeMap::new();
    for done in log.deeds("claim") {
        // Both were told the same.
        let owner = claimed.entry(format!("item-{}", done.n)).or_insert(&*done.outcome);
        assert_eq!(*owner, done.outcome, "item-{}", done.n);
    }
    for (item, owner) in &claimed {
        assert_eq!(owners.remove(&**item), Some(*owner), "{item}");
    }
    unsaid += owners.len();

    assert!(
        unsaid == 0 || (unsaid == 1 && killed.is_some()),
        "{unsaid} deeds nobody was told of"
    );
    assert_alternate(&log.lease, killed);
    assert_eq!(all["leases"], json!([]));
    unsaid == 1
}

/// Answers how many there are that nobody was told of.
#[track_caller]
fn assert_holds_artifacts(all: &Json, log: &Log, killed: Option<&str>) -> usize {
    let mut contents: BTreeMap<_, _> = all["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| (one[0]["id"].as_str().unwrap(), one[1].as_str().unwrap()))
        .collect();
    let mut unsaid = 0;
    for Done { who, n, .. } in log.deeds("same-content") {
        let content = contents.remove(&*format!("art-{who}-{n}"));
        assert_eq!(content, Some(&*format!("the same {n}")), "{who}");
    }
    let mut putters: BTreeMap<_, Vec<String>> = BTreeMap::new();
    for Done { who, n, .. } in log.deeds("same-id") {
        putters
            .entry(format!("art-both-{n}"))
            .or_default()
            .push(format!("by {who}-{n}"));
    }
    for (id, bodies) in &putters {
        let content = contents.remove(&**id).unwrap();
        if !bodies.iter().any(|body| body == content) {
            let killed = killed.expect(content);
            assert!(content.starts_with(&format!("by {killed}-")), "{id}: {content}");
            unsaid += 1;
        }
    }
    unsaid + contents.len()
}

/// A lease is held by one at a time: what one does with it comes between nothing of the other's.
#[track_caller]
fn assert_alternate(lease: &[(String, String)], killed: Option<&str>) {
    let mut holder: Option<(&str, &str)> = None;
    for (who, what) in lease {
        let (who, what) = (&**who, &**what);
        holder = match (holder, what) {
            (None, "holds") => Some((who, what)),
            // The lease of a process that is gone is free.
            (Some((before, _)), "holds") if killed == Some(before) && who != before => Some((who, what)),
            (Some((before, "holds")), "writes") if before == who => Some((who, what)),
            (Some((before, "writes")), "releases") if before == who => None,
            _ => panic!("{who} {what} while {holder:?}: {lease:?}"),
        };
    }
    assert_eq!(holder, None);
}

// ---------------------------------------------------------------- the tests

/// The same tests on either backend.
macro_rules! on_both {
    ($($name:ident)*) => {
        mod file {
            $(#[test] fn $name() { super::$name(super::Backend::File); })*
        }
        mod sqlite {
            $(#[test] fn $name() { super::$name(super::Backend::Sqlite); })*
        }
    };
}

on_both! {
    journals_have_every_event_of_both_once_and_in_order
    a_number_that_both_count_up_and_a_lease_that_both_want
    one_item_and_one_artifact_at_the_same_moment
    one_goes_on_when_the_other_is_killed_with_a_lock
    one_goes_on_when_the_other_is_killed_with_the_lease
}

/// Both loops at the same time, to their end.
#[track_caller]
fn at_once(backend: Backend, deeds: &[&str], steps: usize, together: usize) -> Option<Log> {
    let mut typescript = TypeScript::process()?;
    let scene = Scene::new(backend);
    scene.work(&mut typescript, deeds, 0, steps, together);
    let (all, log) = (scene.read(&mut typescript), scene.log());
    assert!(log.mixed(together) > 0, "the two took turns, so this shows nothing");
    assert_holds(&all, &log, None);
    assert_no_lock(&scene.store());
    Some(log)
}

fn journals_have_every_event_of_both_once_and_in_order(backend: Backend) {
    at_once(backend, &JOURNALS, 50, 5);
}

fn a_number_that_both_count_up_and_a_lease_that_both_want(backend: Backend) {
    let Some(log) = at_once(backend, &["request", "lease"], 100, 5) else {
        return;
    };
    let lost = |done: &Done| done.outcome != "0";
    assert!(log.deeds("request").any(lost), "no number was ever taken by the other");
}

fn one_item_and_one_artifact_at_the_same_moment(backend: Backend) {
    let Some(log) = at_once(backend, &["claim", "same-content", "same-id"], 60, 1) else {
        return;
    };
    for who in [RUST, TYPESCRIPT] {
        assert!(log.deeds("claim").any(|done| done.outcome == who), "{who} got no item");
    }
}

// ---------------------------------------------------------------- one is killed

/// What the one that is killed has at that moment, and the other wants.
#[derive(Clone, Copy, Debug)]
enum Holding {
    /// The lock of this file.
    Lock(&'static str),
    /// The lock of the journal that this deed writes, and its event in it, which it has not been told of.
    Append(&'static str, &'static str),
    /// SQLite's write lock.
    Transaction,
    Lease,
}

fn one_goes_on_when_the_other_is_killed_with_a_lock(backend: Backend) {
    let holding = match backend {
        Backend::File => [
            Holding::Append("events", "runs/run_both.jsonl"),
            Holding::Lock("requests.json"),
        ],
        // Memory is on files there too.
        Backend::Sqlite => [Holding::Transaction, Holding::Append("memory", "memory/both.jsonl")],
    };
    for holding in holding {
        one_goes_on_when_the_other_is_killed(backend, holding);
    }
}

fn one_goes_on_when_the_other_is_killed_with_the_lease(backend: Backend) {
    one_goes_on_when_the_other_is_killed(backend, Holding::Lease);
}

fn one_goes_on_when_the_other_is_killed(backend: Backend, holding: Holding) {
    for (victim, survivor) in [(TYPESCRIPT, RUST), (RUST, TYPESCRIPT)] {
        let Some(mut typescript) = TypeScript::process() else {
            return;
        };
        let scene = Scene::new(backend);
        // They meet once, and then neither waits for the other but where the store makes it.
        let [mut ours, mut theirs] = scene.loops(&DEEDS, 0, 20, 1_000_000);
        for input in [&mut ours, &mut theirs] {
            let sign = if input.me == victim { "never" } else { "killed" };
            input.after = Some(sign.to_owned());
        }
        let killed;
        if victim == RUST {
            let process = Rust::process(&Role::Write(ours));
            killed = process.pid();
            typescript.start(&theirs);
            scene.kill(victim, holding, killed, process);
            typescript.finish();
        } else {
            let mut process = typescript;
            let pid = process.start(&theirs);
            killed = pid;
            thread::scope(|scope| {
                let killer = scope.spawn(|| scene.kill(victim, holding, pid, process));
                local(Writer::run(ours)).unwrap();
                // Closing the database's file here takes the locks on it from this process's connections.
                drop(killer.join().unwrap());
            });
            typescript = TypeScript::process().unwrap();
        }
        let (all, log) = (scene.read(&mut typescript), scene.log());
        assert!(log.mixed(1_000_000) > 0, "the two took turns, so this shows nothing");
        let unsaid = assert_holds(&all, &log, Some(victim));
        assert!(unsaid || !matches!(holding, Holding::Append(..)), "{holding:?}");
        // It has been everywhere since.
        assert_only_claims_of(killed, &scene.store());
        // Every time-out in the lock's rules, and SQLite's, is longer than this.
        let longest = log.of(survivor).max_by_key(|done| done.ms).unwrap();
        assert!(longest.ms < LOCK_SILENT_AFTER_MS, "{holding:?}: {longest:?}");
    }
}

/// Leaves a sign when it goes, also when what it is there for has failed: who waits for it has no other end.
struct Sign(PathBuf);

impl Drop for Sign {
    fn drop(&mut self) {
        let _ = fs::write(&self.0, "");
    }
}

impl Scene {
    /// Kills `victim` in the middle of its loop, at a moment when it holds what the other needs. The file that
    /// comes back must stay open for as long as this process has the database open.
    fn kill(&self, victim: &str, holding: Holding, pid: Pid, process: impl Sized) -> Option<fs::File> {
        let _killed = Sign(self.path("meeting/killed"));
        let deadline = Instant::now() + PATIENCE;
        let wait = |what: &str| {
            assert!(Instant::now() < deadline, "{victim} {what}: {holding:?}");
            thread::yield_now();
        };
        while [RUST, TYPESCRIPT]
            .iter()
            .any(|who| self.log().of(who).all(|done| done.n < 2))
        {
            wait("and the other never got going");
        }
        let shared = matches!(holding, Holding::Transaction)
            .then(|| fs::File::open(format!("{}/{SQLITE_METADATA_FILE}-shm", self.store())).unwrap());
        // A look at a running process has to be short: what is read here grows with every deed, so that a slow
        // look, once it has missed the moment, misses it ever more often.
        let may_hold = || match holding {
            Holding::Lock(file) | Holding::Append(_, file) => owner_of(&self.store(), file) == Some(pid),
            Holding::Transaction => writer_of(shared.as_ref().unwrap()) == Some(pid),
            Holding::Lease => true,
        };
        let holds = || match holding {
            Holding::Lock(_) | Holding::Transaction => may_hold(),
            Holding::Append(deed, file) => {
                let next = self.log().of(victim).filter(|done| done.deed == deed).count();
                let journal = fs::read_to_string(Path::new(&self.store()).join(file)).unwrap();
                may_hold() && journal.contains(&format!("\"{victim}-{next}\""))
            }
            Holding::Lease => self
                .log()
                .lease
                .last()
                .is_some_and(|(who, what)| who == victim && what != "releases"),
        };
        loop {
            while !may_hold() {
                wait("never held it");
            }
            // What was so a moment ago stays so only for a process that stands still.
            kill_process(pid, Signal::STOP).unwrap();
            let (_, status) = waitpid(Some(pid), WaitOptions::UNTRACED).unwrap().unwrap();
            assert!(status.stopped(), "{victim} ended by itself: {status:?}");
            if holds() && every_lock_has_an_owner(&self.store()) {
                break;
            }
            kill_process(pid, Signal::CONT).unwrap();
            wait("never stood still with it");
            // A step further: one that is stopped again at once gets nowhere.
            thread::sleep(STEP);
        }
        kill_process(pid, Signal::KILL).unwrap();
        // Until its parent has seen its end, a process that was killed still counts as alive.
        drop(process);
        shared
    }
}

/// The names in the directory that is a file's lock.
fn tokens(lock: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(lock).into_iter().flatten();
    entries.filter_map(|entry| Some(entry.ok()?.path())).collect()
}

fn owner_of(store: &str, file: &str) -> Option<Pid> {
    pid_of(&tokens(&Path::new(store).join(format!("{file}.lock"))).pop()?)
}

/// The process that a token names.
fn pid_of(token: &Path) -> Option<Pid> {
    let pid = token.file_name()?.to_str()?.split('.').nth(1)?;
    Pid::from_raw(pid.parse().ok()?)
}

/// Who has the lock that SQLite's one writer takes in the shared memory of its log: byte 120, `WAL_WRITE_LOCK`.
fn writer_of(shared: &fs::File) -> Option<Pid> {
    let mut lock = Flock::from(FlockType::WriteLock);
    (lock.start, lock.length) = (120, 1);
    fcntl_getlk(shared, &lock).unwrap()?.pid
}

/// Whether no lock is just being made or taken away. A process that dies between a lock's directory and the token
/// in it leaves a lock that says nothing of its owner, and both sides leave that one to a person (`withFileLock`
/// in file-lock.ts): nobody would go on, and nobody should.
fn every_lock_has_an_owner(store: &str) -> bool {
    locks(store).iter().all(|lock| {
        let read = |token: &PathBuf| parse(&fs::read_to_string(token).unwrap_or_default());
        matches!(&tokens(lock)[..], [token] if read(token).is_ok())
    })
}

fn locks(store: &str) -> Vec<PathBuf> {
    let (mut found, mut left) = (Vec::new(), vec![PathBuf::from(store)]);
    while let Some(dir) = left.pop() {
        // It may be gone by now.
        for path in tokens(&dir).into_iter().filter(|path| path.is_dir()) {
            let is_lock = path.extension().is_some_and(|kind| kind == "lock");
            if is_lock { &mut found } else { &mut left }.push(path);
        }
    }
    found
}

#[track_caller]
fn assert_no_lock(store: &str) {
    assert_eq!(locks(store), Vec::<PathBuf>::new());
}

/// A process that was killed while it waited for a lock leaves its claim beside it, which keeps nobody out. Each
/// process clears a directory of such claims once, when it first takes a lock there (`sweep` in file-lock.ts), so one
/// that was there before does not see it any more, and the next to come takes it away.
#[track_caller]
fn assert_only_claims_of(killed: Pid, store: &str) {
    let claimed = |lock: &PathBuf| {
        let name = lock.file_name().unwrap().to_string_lossy();
        name.starts_with(".orrery-host-") && tokens(lock).iter().all(|token| pid_of(token) == Some(killed))
    };
    let mut found = locks(store);
    found.retain(|lock| !claimed(lock));
    assert_eq!(found, Vec::<PathBuf>::new());
}

// ---------------------------------------------------------------- a switch between files and SQLite

/// One that has the store open, so that no switch may begin.
fn shown(purpose: &str, pid: Pid) -> String {
    format!("{purpose} {pid} on {}, Orrery {VERSION}", os::hostname())
}

impl Scene {
    fn switch_of(&self, to: Backend) -> Json {
        json!({ "store": self.store(), "to": to.as_str(), "appVersion": VERSION })
    }

    fn switch(&self, to: Backend, hooks: SwitchHooks) -> Result<SwitchOutcome> {
        let options = SwitchOptions {
            hooks,
            ..SwitchOptions::new(VERSION)
        };
        local(async {
            match to {
                Backend::Sqlite => switch_store_to_sqlite(&self.store(), options).await,
                Backend::File => switch_store_to_files(&self.store(), options).await,
            }
        })
    }

    /// Both sides see these writers, and neither switches the store.
    #[track_caller]
    fn assert_busy(&self, typescript: &mut TypeScript, to: Backend, writers: &[String]) {
        let store = self.store();
        let ours: Vec<Json> = live_store_writers(&store).unwrap().iter().map(to_value).collect();
        assert_eq!(typescript.ask::<Vec<Json>>("writers", &json!({ "store": store })), ours);

        let error = self.switch(to, SwitchHooks::default()).unwrap_err();
        // By their files' names, which begin with the process's number.
        let mut shown = writers.to_vec();
        shown.sort_by_key(|shown| shown.split(' ').nth(1).unwrap().to_owned());
        let expected = format!(
            "This store is open in {} other Orrery process{} ({}), so it stays on {}. Stop every Orrery app, daemon and command using it, then switch it again. Nothing was changed.",
            writers.len(),
            if writers.len() == 1 { "" } else { "es" },
            shown.join("; "),
            if to == Backend::Sqlite { "files" } else { "SQLite" },
        );
        assert_eq!(error.message(), expected);
        assert_eq!(error.detail("reason"), Some(&json!("BUSY")));
        typescript
            .0
            .check("switch", &stringify(&self.switch_of(to)), &thrown(&error));
    }
}

fn thrown(error: &OrreryError) -> Answer {
    let details = error.details().map(stringify);
    Answer::error(Some(error.code().as_str()), error.message(), details.as_deref())
}

#[test]
fn rust_switches_a_store_that_no_other_process_has_open() {
    switches_a_store_that_no_other_process_has_open(RUST);
}

#[test]
fn typescript_switches_a_store_that_no_other_process_has_open() {
    switches_a_store_that_no_other_process_has_open(TYPESCRIPT);
}

fn switches_a_store_that_no_other_process_has_open(switcher: &str) {
    let Some(mut typescript) = TypeScript::process() else {
        return;
    };
    let mut scene = Scene::new(Backend::File);
    scene.work(&mut typescript, &DEEDS, 0, 5, 5);
    for (round, to) in [Backend::Sqlite, Backend::File].into_iter().enumerate() {
        let before = scene.read(&mut typescript);

        let mut one = TypeScript::process().unwrap();
        let hold = json!({ "store": scene.store(), "who": { "appVersion": VERSION, "purpose": TYPESCRIPT } });
        let one_pid = Pid::from_raw(one.ask("hold", &hold)).unwrap();
        let one_shown = shown(TYPESCRIPT, one_pid);
        scene.assert_busy(&mut typescript, to, slice::from_ref(&one_shown));
        let other = scene.rust_holds();
        let (other_pid, other_shown) = (other.pid(), shown(RUST, other.pid()));
        scene.assert_busy(&mut typescript, to, &[one_shown.clone(), other_shown.clone()]);
        // Each leaves in one way before one switch, and in the other before the next.
        if to == Backend::Sqlite {
            assert_eq!(one.0.ask("release", "null"), Answer::undefined());
            scene.assert_busy(&mut typescript, to, slice::from_ref(&other_shown));
            kill_process(other_pid, Signal::KILL).unwrap();
            drop(other);
        } else {
            drop(other);
            scene.assert_busy(&mut typescript, to, slice::from_ref(&one_shown));
            kill_process(one_pid, Signal::KILL).unwrap();
            drop(one);
        }
        assert_eq!(scene.read(&mut typescript), before);

        if switcher == RUST {
            typescript = scene.switch_while_typescript_comes(to, typescript, &hold);
        } else {
            scene.typescript_switches_while_rust_comes(to, &mut typescript);
        }
        scene.backend = to;
        assert_eq!(scene.read(&mut typescript), before);
        assert_eq!(
            typescript.ask::<Json>("switch", &scene.switch_of(to))["status"],
            "current"
        );
        let again = scene.switch(to, SwitchHooks::default()).unwrap();
        assert!(matches!(again, SwitchOutcome::Current { .. }), "{again:?}");

        // Both go on where they were.
        scene.work(&mut typescript, &DEEDS, 5 * (round + 1), 5, 5);
        assert_holds(&scene.read(&mut typescript), &scene.log(), None);
    }
}

impl Scene {
    /// Another process that has the store open.
    fn rust_holds(&self) -> Rust {
        let sign = self.path("meeting/held");
        let holder = Rust::process(&Role::Hold {
            store: self.store(),
            sign: sign.clone(),
        });
        let deadline = Instant::now() + PATIENCE;
        while !sign.exists() {
            assert!(Instant::now() < deadline, "the holder never came");
            thread::yield_now();
        }
        fs::remove_file(sign).unwrap();
        holder
    }

    /// The Rust side switches the store, and a TypeScript process that comes while it does is sent away.
    #[track_caller]
    fn switch_while_typescript_comes(&self, to: Backend, typescript: TypeScript, hold: &Json) -> TypeScript {
        let typescript = Rc::new(RefCell::new(typescript));
        let expected = thrown(&self.switching(process::id()));
        let (comer, hold) = (typescript.clone(), stringify(hold));
        let prepared: Hook = Rc::new(move || {
            comer.borrow_mut().0.check("hold", &hold, &expected);
            Box::pin(async { Ok(()) })
        });
        let hooks = SwitchHooks {
            prepared: Some(prepared),
            ..SwitchHooks::default()
        };
        let outcome = self.switch(to, hooks).unwrap();
        assert!(matches!(outcome, SwitchOutcome::Switched { .. }), "{outcome:?}");
        Rc::into_inner(typescript).unwrap().into_inner()
    }

    /// The TypeScript side switches the store. While it does, a writer on this side is sent away, and a switch on
    /// this side waits for it.
    #[track_caller]
    fn typescript_switches_while_rust_comes(&self, to: Backend, typescript: &mut TypeScript) {
        let pid: i32 = typescript.ask("pid", &Json::Null);
        let mut input = self.switch_of(to);
        input["meeting"] = self.path("meeting").to_str().unwrap().into();
        let (switching, seen) = (self.path("meeting/switching"), self.path("meeting/seen"));
        let (refused, second) = thread::scope(|scope| {
            let switch = scope.spawn(|| typescript.ask::<Json>("switch", &input));
            let refused = {
                let _seen = Sign(seen.clone());
                while !switching.exists() {
                    assert!(!switch.is_finished(), "the switch never came to its middle");
                    thread::yield_now();
                }
                hold_store_writer(&self.store(), VERSION, RUST)
            };
            let second = self.switch(to, SwitchHooks::default());
            assert_eq!(switch.join().unwrap()["status"], "switched");
            (refused, second)
        });
        let error = refused.map(|_| "it was let in").unwrap_err();
        assert_eq!(thrown(&error), thrown(&self.switching(pid.unsigned_abs())));
        assert!(matches!(second.unwrap(), SwitchOutcome::Current { .. }));
        for sign in [switching, seen] {
            fs::remove_file(sign).unwrap();
        }
    }

    /// What a writer is told that comes while this process switches the store, to whichever side.
    fn switching(&self, pid: u32) -> OrreryError {
        let (store, host) = (self.store(), os::hostname());
        let message = format!(
            "{store} is being switched to SQLite metadata by process {pid} on {host}; start again once it is done."
        );
        let details = json!({ "reason": "SWITCHING", "storeDir": store, "switchPid": pid, "switchHost": host });
        OrreryError::new(ErrorCode::StoreFormat, message).with_details(details)
    }
}
