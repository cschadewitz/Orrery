//! Binary deliverables through a run (#2535): stored byte for byte from every kind of host, their limits
//! and refusals as problems the agent can act on, described rather than decoded in a later prompt, and
//! nothing changed for a text deliverable.
//!
//! From packages/engine/test/binary-deliverable-2535.test.ts.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{Json, OrreryError, Result, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentHost, AgentRegistry, AgentSession, AgentSpec, BoundFs, HostFileSystem, HostLayer, LocalHost as LocalSpec,
    OpenSessionOptions, PromptInput, ReadBytesOptions, RemoteOwnedFs, SshHost as SshSpec, TurnDeliverable, TurnResult,
    WriteBytesSource,
};
use orrery_core::util::hash::{sha256, sha256_bytes};
use orrery_engine::dry_run::{DryRunRequest, start_dry_run};
use orrery_hosts::LocalHost;
use orrery_hosts::ssh_host::{SshHost, SshHostOptions};
use orrery_js::json::{stringify, to_value};
use orrery_model::{Artifact, OrreryEvent, OrreryEventPayload, RunState, RunStatus};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::Parse as _;
use orrery_store::{ArtifactQuery, ArtifactStore, Stores, file_stores, memory_stores};
use orrery_testkit::{FakeSession, TempWorkspace, local, repository};
use pretty_assertions::assert_eq;
use tokio::time::sleep;

use crate::support::{Engine, starting, step};

// The SFTP server the SSH host's own tests run against.
#[allow(dead_code)]
#[path = "../../../orrery-hosts/src/fake_sftp_server.rs"]
mod fake_sftp_server;

/// A synthetic secret value, standing in for one a session of the run read (#336).
const SECRET: &str = "ghp_binary-deliverable-synthetic-sécret-2535";
const LIMIT: u64 = 256 * 1024 * 1024;
const CHART: &str = "{ kind: generic, name: chart, path: out/chart.png }";

fn picture() -> Vec<u8> {
    fs::read(repository().join("docs/agents/model-discovery/claude.png")).unwrap()
}

fn every_byte() -> Vec<u8> {
    (0..=255).collect()
}

/// The host of a run, whose byte reads the test sees.
struct Watched {
    inner: Rc<dyn AgentHost>,
    fs: Rc<WatchedFs>,
}

impl HostLayer for Watched {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.inner
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.fs.clone()
    }
}

struct WatchedFs {
    inner: Rc<dyn HostFileSystem>,
    /// The `max_bytes` of each byte read.
    limits: RefCell<Vec<u64>>,
    reading: Cell<usize>,
    /// Most byte reads at once.
    most: Cell<usize>,
    /// Each byte read fails with this.
    failure: RefCell<Option<&'static str>>,
}

#[async_trait(?Send)]
impl HostFileSystem for WatchedFs {
    async fn read_file(&self, path: &str) -> Result<String> {
        self.inner.read_file(path).await
    }
    async fn read_file_bytes(&self, path: &str, options: ReadBytesOptions) -> Result<Vec<u8>> {
        self.limits.borrow_mut().push(options.max_bytes);
        if let Some(failure) = *self.failure.borrow() {
            return Err(OrreryError::plain(failure));
        }
        self.reading.set(self.reading.get() + 1);
        self.most.set(self.most.get().max(self.reading.get()));
        sleep(Duration::from_millis(5)).await;
        let read = self.inner.read_file_bytes(path, options).await;
        self.reading.set(self.reading.get() - 1);
        read
    }
    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        self.inner.write_file(path, content).await
    }
    async fn write_file_bytes(&self, path: &str, source: WriteBytesSource) -> Result<()> {
        self.inner.write_file_bytes(path, source).await
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        self.inner.exists(path).await
    }
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        self.inner.exists_many(paths).await
    }
    async fn mkdirp(&self, path: &str) -> Result<()> {
        self.inner.mkdirp(path).await
    }
    fn bound(&self) -> Option<&dyn BoundFs> {
        self.inner.bound()
    }
    fn remote_owned(&self) -> Option<&dyn RemoteOwnedFs> {
        self.inner.remote_owned()
    }
}

/// The run's artifact store, whose calls the test sees.
struct WatchedArtifacts {
    inner: Rc<dyn ArtifactStore>,
    puts: Cell<usize>,
    /// How often a body was read as text.
    decoded: Cell<usize>,
}

#[async_trait(?Send)]
impl ArtifactStore for WatchedArtifacts {
    async fn put(&self, artifact: Artifact, content: Vec<u8>) -> Result<()> {
        self.puts.set(self.puts.get() + 1);
        self.inner.put(artifact, content).await
    }
    async fn get(&self, id: &str) -> Result<Option<Artifact>> {
        self.inner.get(id).await
    }
    async fn content(&self, id: &str) -> Result<String> {
        self.decoded.set(self.decoded.get() + 1);
        self.inner.content(id).await
    }
    async fn bytes(&self, id: &str) -> Result<Vec<u8>> {
        self.inner.bytes(id).await
    }
    async fn body_identity(&self, artifact: &Artifact) -> Result<Option<String>> {
        self.inner.body_identity(artifact).await
    }
    async fn list(&self, query: ArtifactQuery) -> Result<Vec<Artifact>> {
        self.inner.list(query).await
    }
}

fn local_host() -> Rc<dyn AgentHost> {
    Rc::new(LocalHost::new(LocalSpec::new("local".to_owned())))
}

fn ssh_host(ssh_binary: &str, options: SshHostOptions) -> Rc<dyn AgentHost> {
    let mut spec = SshSpec::new("remote".to_owned(), "invalid".to_owned());
    spec.ssh_binary = ssh_binary.to_owned();
    spec.remote_shell = "sh -c".to_owned();
    Rc::new(SshHost::new(spec, options))
}

fn sftp_host() -> Rc<dyn AgentHost> {
    let options = SshHostOptions {
        open_sftp_channel: Some(Rc::new(|| Ok(fake_sftp_server::start(Default::default())))),
        ..SshHostOptions::default()
    };
    ssh_host("orrery-no-such-ssh", options)
}

/// An SSH host with no SFTP, whose `ssh` is this shell script, with the remote command in `$*`.
#[cfg(unix)]
fn command_host(dir: &TempWorkspace, body: &str) -> Rc<dyn AgentHost> {
    let skip = r#"while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done; shift"#;
    let ssh = dir.script("bin/ssh", &format!("{skip}\n{body}"));
    let options = SshHostOptions {
        sftp: false,
        ..SshHostOptions::default()
    };
    ssh_host(ssh.to_str().unwrap(), options)
}

/// What the agent writes as a deliverable.
#[derive(Clone)]
enum File {
    Bytes(Vec<u8>),
    /// A sparse file of this size: nothing of it is ever read.
    Sparse(u64),
}

impl File {
    fn write(&self, path: &str) {
        fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
        match self {
            File::Bytes(bytes) => fs::write(path, bytes).unwrap(),
            File::Sparse(size) => fs::File::create(path).unwrap().set_len(*size).unwrap(),
        }
    }
}

/// The files of one turn, by deliverable name.
type Files = Vec<(&'static str, File)>;

fn text(content: &str) -> File {
    File::Bytes(content.as_bytes().to_vec())
}

/// An agent that writes `turns[n]` in its n-th turn, of all its sessions.
struct Painter {
    turns: Vec<Files>,
    /// Each session of it read [`SECRET`].
    secret: bool,
    prompts: RefCell<Vec<String>>,
}

impl Painter {
    fn turn(&self, prompt: String, deliverables: &[TurnDeliverable]) -> TurnResult {
        let nothing = Vec::new();
        let files = self.turns.get(self.prompts.borrow().len()).unwrap_or(&nothing);
        self.prompts.borrow_mut().push(prompt);
        for wanted in deliverables {
            let name = wanted.name.as_ref().unwrap_or(&wanted.kind);
            if let Some((_, file)) = files.iter().find(|(of, _)| of == name) {
                file.write(&wanted.path);
            }
        }
        TurnResult::new(StopReason::EndTurn, 1)
    }
}

struct Sessions(Rc<Painter>);

#[async_trait(?Send)]
impl SessionFactory for Sessions {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let painter = self.0.clone();
        if let Some(on_secret_values) = options.on_secret_values.filter(|_| painter.secret) {
            on_secret_values(&[SECRET.to_owned()]);
        }
        let mut session = FakeSession::new(&format!("sess_{}", painter.prompts.borrow().len()), &options.agent.id);
        session.cwd = options.cwd;
        session.on_prompt = Some(Box::new(move |input: PromptInput, options| {
            let blocks = input.into_blocks();
            let texts: Vec<&str> = blocks.iter().filter_map(|block| block.as_text()).collect();
            let turn = options.turn.expect("a step's turn");
            let answer = painter.turn(texts.join("\n"), &turn.deliverables);
            Box::pin(async move { Ok(answer) })
        }));
        Ok(Rc::new(session))
    }
}

/// A run's orchestrator, whose agent writes files, with what the test looks at.
struct Lab {
    engine: Engine,
    painter: Rc<Painter>,
    fs: Rc<WatchedFs>,
    artifacts: Rc<WatchedArtifacts>,
    _dir: TempWorkspace,
}

struct Setup {
    host: Rc<dyn AgentHost>,
    stores: Stores,
    secret: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            host: local_host(),
            stores: memory_stores(None),
            secret: false,
        }
    }
}

impl Lab {
    fn new(workflow: &str, turns: impl IntoIterator<Item = Files>) -> Self {
        Self::with(workflow, turns, Setup::default())
    }

    fn with(workflow: &str, turns: impl IntoIterator<Item = Files>, setup: Setup) -> Self {
        let dir = TempWorkspace::new();
        let painter = Rc::new(Painter {
            turns: turns.into_iter().collect(),
            secret: setup.secret,
            prompts: RefCell::default(),
        });
        let inner = setup.host;
        let host_id = inner.id().to_owned();
        let fs = Rc::new(WatchedFs {
            inner: inner.fs(),
            limits: RefCell::default(),
            reading: Cell::new(0),
            most: Cell::new(0),
            failure: RefCell::new(None),
        });
        let agents = AgentRegistry::new(orrery_base::system_clock());
        agents.add_host(Rc::new(Watched { inner, fs: fs.clone() })).unwrap();
        let painting = json!({ "id": "painter", "hostId": host_id, "command": "unused", "roles": ["painter"] });
        agents.add_agent(AgentSpec::parse(&painting).unwrap()).unwrap();
        let mut stores = setup.stores;
        let artifacts = Rc::new(WatchedArtifacts {
            inner: stores.artifacts.clone(),
            puts: Cell::new(0),
            decoded: Cell::new(0),
        });
        stores.artifacts = artifacts.clone();
        let engine = Engine::with([crate::support::workflow(workflow)], |options| {
            options.stores = stores;
            options.clock = None;
            options.agents = Rc::new(agents);
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::on_host(
                dir.path().to_str().unwrap(),
                host_id,
            )));
            options.secret_use = Some(Rc::new(|_, _| Box::pin(async { Ok(()) })));
            options.session_factory = Rc::new(Sessions(painter.clone()));
        });
        Lab {
            engine,
            painter,
            fs,
            artifacts,
            _dir: dir,
        }
    }

    async fn run(&self) -> RunState {
        self.engine.start_and_run("draw", json!({})).await
    }

    async fn run_to(&self, status: RunStatus) -> RunState {
        let state = self.run().await;
        assert_eq!(state.run.status, status, "{:?}", state.run.error);
        state
    }

    fn prompts(&self) -> Vec<String> {
        self.painter.prompts.borrow().clone()
    }

    async fn events(&self, state: &RunState) -> Vec<OrreryEvent> {
        let events = &self.engine.orchestrator.stores().events;
        events.read(&state.run.id).await.unwrap()
    }

    /// The reason of each rejection.
    async fn rejected(&self, state: &RunState) -> Vec<String> {
        let mut reasons = Vec::new();
        for event in self.events(state).await {
            if let OrreryEventPayload::ArtifactRejected(rejected) = event.payload {
                reasons.push(rejected.reason);
            }
        }
        reasons
    }

    async fn stored(&self) -> Vec<Artifact> {
        self.artifacts.list(ArtifactQuery::default()).await.unwrap()
    }
}

/// One agent step with these deliverables, then a step whose prompt is `next`, when there is one.
fn workflow(produces: &[&str], next: Option<&str>) -> String {
    let deliverables: String = produces.iter().map(|spec| format!("      - {spec}\n")).collect();
    let rest = match next {
        None => "  done: { type: end }\nedges: [{ from: paint, to: done }]".to_owned(),
        Some(next) => format!(
            "  look:
    type: agent
    agent: {{ role: painter }}
    inputs: [{{ name: chart, as: picture }}]
    prompt: {}
  done: {{ type: end }}
edges: [{{ from: paint, to: look }}, {{ from: look, to: done }}]",
            json!(next)
        ),
    };
    format!(
        "
id: draw
name: Draw
start: paint
nodes:
  paint:
    type: agent
    agent: {{ role: painter }}
    prompt: Draw it.
    completion: {{ mode: turn-end, maxFollowUps: 1, maxAttempts: 1 }}
    produces:{}
{deliverables}
{rest}
",
        if produces.is_empty() { " []" } else { "" },
    )
}

#[track_caller]
fn by_name<'a>(state: &'a RunState, name: &str) -> &'a Artifact {
    let mut artifacts = state.artifacts.values();
    artifacts
        .find(|artifact| artifact.name == name)
        .expect("an artifact of this name")
}

#[track_caller]
fn assert_says(text: &str, part: &str) {
    assert!(text.contains(part), "{part:?} is not in {text:?}");
}

fn hash_of_file(path: Option<&String>) -> String {
    sha256_bytes(&fs::read(path.expect("a path")).unwrap())
}

#[test]
fn is_stored_with_the_sha_256_the_file_has_on_every_kind_of_host() {
    local(async {
        type Make = fn(&TempWorkspace) -> Rc<dyn AgentHost>;
        let kinds: &[Make] = &[
            |_| local_host(),
            |_| sftp_host(),
            // The stand-in is a shell script.
            #[cfg(unix)]
            |dir| command_host(dir, r#"exec /bin/sh -c "$*""#),
        ];
        for make in kinds {
            let (bin, dir) = (TempWorkspace::new(), TempWorkspace::new());
            let picture = picture();
            let setup = Setup {
                host: make(&bin),
                stores: file_stores(dir.path().to_str().unwrap(), None, None).unwrap(),
                secret: false,
            };
            let produces = [
                "{ kind: generic, name: declared, path: out/declared.dat, mediaType: image/png }",
                "{ kind: generic, name: chart, path: out/Chart.PNG }",
                "{ kind: generic, name: bytes, path: out/bytes.bin, mediaType: application/octet-stream }",
                "{ kind: generic, name: notes, path: out/notes.md }",
            ];
            let files = vec![
                ("declared", File::Bytes(picture.clone())),
                ("chart", File::Bytes(picture.clone())),
                ("bytes", File::Bytes(every_byte())),
                ("notes", text("---\nok: true\n---\nDrawn.\n")),
            ];
            let lab = Lab::with(&workflow(&produces, None), [files], setup);
            let state = lab.run_to(RunStatus::Completed).await;
            assert_eq!(lab.prompts().len(), 1);
            let names: Vec<&str> = state.artifacts.values().map(|a| a.name.as_str()).collect();
            assert_eq!(names, ["declared", "chart", "bytes", "notes"]);
            for (name, media_type, original) in [
                ("declared", "image/png", &picture),
                ("chart", "image/png", &picture),
                ("bytes", "application/octet-stream", &every_byte()),
            ] {
                let artifact = by_name(&state, name);
                let hash = sha256_bytes(original);
                assert_eq!(artifact.media_type, media_type);
                assert_eq!(artifact.content_hash, hash, "{name}");
                assert_eq!(artifact.size, i64::try_from(original.len()).unwrap());
                assert!(artifact.data.is_empty());
                assert_eq!(hash_of_file(artifact.path.as_ref()), hash);
                assert_eq!(sha256_bytes(&lab.artifacts.bytes(&artifact.id).await.unwrap()), hash);
            }
            let notes = by_name(&state, "notes");
            assert_eq!(notes.media_type, "text/markdown");
            assert_eq!(to_value(&notes.data), json!({ "ok": true }));
        }
    });
}

#[test]
fn text_gives_the_artifact_hash_and_events_it_always_has_and_is_never_read_as_bytes() {
    let held = format!("token {SECRET} here\n");
    let texts = [
        (
            "report",
            "---\ntitle: Ünïcode ✓\nverdict: approve\n---\nA report — with a dash.\r\n",
        ),
        ("table", "{\"rows\": [1, 2]}\n"),
        ("drawing", "<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
        ("module", "export const x = 1;\n"),
        ("settings", "a: 1\n"),
        ("odd", "---\nkept: yes\n---\nThe declared type is no media type.\n"),
        ("held", &held),
    ];
    let produces = [
        "{ kind: review, name: report, path: out/report.md, validate: { requiredFields: [title], fieldValues: { verdict: [approve] }, minBodyLength: 10 } }",
        "{ kind: generic, name: table, path: out/table.json }",
        "{ kind: generic, name: drawing, path: out/drawing.svg }",
        "{ kind: generic, name: module, path: out/module.ts }",
        "{ kind: generic, name: settings, path: out/settings.yaml, mediaType: application/yaml }",
        "{ kind: generic, name: odd, path: out/odd.md, mediaType: markdown }",
        "{ kind: generic, name: held, path: out/held.txt, mediaType: text/plain }",
        "{ kind: generic, name: absent, path: out/absent.md, required: false }",
        "{ kind: generic, name: nopicture, path: out/absent.png, required: false }",
    ];
    local(async {
        let files = texts.map(|(name, content)| (name, text(content))).to_vec();
        let setup = Setup {
            secret: true,
            ..Setup::default()
        };
        let lab = Lab::with(&workflow(&produces, None), [files], setup);
        let state = lab.run_to(RunStatus::Completed).await;
        assert_eq!(*lab.fs.limits.borrow(), [0; 0]);

        let events = lab.events(&state).await;
        let recorded = events.iter().filter_map(|event| match &event.payload {
            OrreryEventPayload::ArtifactRecorded(recorded) => Some(&recorded.artifact),
            _ => None,
        });
        let recorded: Vec<&Artifact> = recorded.collect();
        let expected = [
            ("text/markdown", json!({ "title": "Ünïcode ✓", "verdict": "approve" })),
            ("application/json", json!({ "rows": [1, 2] })),
            ("text/markdown", json!({})),
            ("text/markdown", json!({})),
            ("application/yaml", json!({})),
            ("markdown", json!({ "kept": "yes" })),
            ("text/plain", json!({})),
        ];
        assert_eq!(recorded.len(), expected.len());
        for ((artifact, (name, written)), (media_type, data)) in recorded.iter().zip(texts).zip(expected) {
            let body = if name == "held" {
                "token [REDACTED] here\n"
            } else {
                written
            };
            let wanted = json!({
                "id": artifact.id,
                "kind": if name == "report" { "review" } else { "generic" },
                "name": name,
                "path": artifact.path,
                "mediaType": media_type,
                "contentHash": sha256(body),
                "size": body.len(),
                "version": 1,
                "producedBy": {
                    "runId": state.run.id,
                    "stepRunId": artifact.produced_by.step_run_id,
                    "nodeId": "paint",
                    "agentSessionId": "sess_0",
                    "agentId": "painter",
                    "hostId": "local",
                },
                "parents": [],
                "data": data,
                "createdAt": artifact.created_at,
            });
            assert_eq!(to_value(artifact), wanted);
            assert_eq!(lab.artifacts.content(&artifact.id).await.unwrap(), body);
        }
        let types: Vec<&str> = events.iter().map(|event| event.event_type().as_str()).collect();
        let mut wanted = vec![
            "run.created",
            "run.started",
            "step.scheduled",
            "step.started",
            "step.waiting",
        ];
        wanted.extend(["agent.session.opened", "agent.turn.started", "agent.turn.completed"]);
        wanted.extend(["artifact.recorded"; 7]);
        wanted.extend([
            "agent.session.closed",
            "step.completed",
            "step.scheduled",
            "step.started",
        ]);
        wanted.extend(["step.completed", "run.completed"]);
        assert_eq!(types, wanted);
    });
}

#[test]
fn text_is_still_rejected_by_its_rules_in_the_same_words() {
    local(async {
        let turns = ["no front matter\n", "---\nverdict: approve\n---\nok\n"];
        let lab = Lab::new(
            &workflow(
                &["{ kind: review, path: out/r.md, validate: { requiredFields: [verdict] } }"],
                None,
            ),
            turns.map(|content| vec![("review", text(content))]),
        );
        let state = lab.run_to(RunStatus::Completed).await;
        assert_eq!(lab.rejected(&state).await, ["front matter field 'verdict' is missing"]);
        assert_says(&lab.prompts()[1], ": front matter field 'verdict' is missing");
    });
}

#[test]
fn over_the_limit_is_a_named_problem_the_agent_may_fix_and_nothing_of_it_is_stored() {
    let reason =
        "the file is too large (268435457 bytes): a binary deliverable may be at most 256 MiB. Write a smaller one";
    let huge = || vec![("chart", File::Sparse(LIMIT + 1))];
    local(async {
        let picture = picture();
        let fixed = Lab::new(
            &workflow(&[CHART], None),
            [huge(), vec![("chart", File::Bytes(picture.clone()))]],
        );
        let state = fixed.run_to(RunStatus::Completed).await;
        assert_eq!(fixed.rejected(&state).await, [reason]);
        assert_says(&fixed.prompts()[1], reason);
        let chart = by_name(&state, "chart");
        assert_eq!((&*chart.content_hash, chart.version), (&*sha256_bytes(&picture), 1));

        let never = Lab::new(&workflow(&[CHART], None), [huge()]);
        let failed = never.run_to(RunStatus::Failed).await;
        assert!(failed.artifacts.is_empty());
        assert_eq!(never.stored().await, []);
        let error = step(&failed, "paint").error.as_ref().unwrap();
        assert_eq!(error.code, "ARTIFACT_MISSING");
        assert_says(&error.message, reason);
    });
}

#[test]
fn one_holding_a_secret_value_the_run_read_is_refused_without_quoting_it_and_nothing_is_stored() {
    let said = "holds a secret value this run was given";
    local(async {
        let picture = picture();
        let holding = [&*picture, &[0xff, 0x00], SECRET.as_bytes(), &every_byte()].concat();
        let dir = TempWorkspace::new();
        let setup = Setup {
            stores: file_stores(dir.path().to_str().unwrap(), None, None).unwrap(),
            secret: true,
            ..Setup::default()
        };
        let spare = "{ kind: generic, name: spare, path: out/spare.gif, required: false }";
        let turns = [
            vec![
                ("chart", File::Bytes(holding.clone())),
                ("spare", File::Bytes(holding.clone())),
            ],
            vec![("chart", File::Bytes(picture.clone()))],
        ];
        let lab = Lab::with(&workflow(&[CHART, spare], None), turns, setup);
        let state = lab.run_to(RunStatus::Completed).await;
        // Both were refused in the first turn; the optional one is still there in the second.
        let rejected = lab.rejected(&state).await;
        assert_eq!(rejected.len(), 3);
        for reason in &rejected {
            assert_says(reason, said);
        }
        let prompts = lab.prompts();
        assert_eq!(prompts.len(), 2);
        assert_says(&prompts[1], said);
        let events = stringify(&to_value(&lab.events(&state).await));
        for text in [&events, &prompts[0], &prompts[1]] {
            assert!(!text.contains(SECRET), "{text}");
        }
        // Only the picture without it was ever handed to the store.
        assert_eq!(lab.artifacts.puts.get(), 1);
        let hashes: Vec<String> = lab.stored().await.into_iter().map(|a| a.content_hash).collect();
        assert_eq!(hashes, [sha256_bytes(&picture)]);
        let blob = |bytes: &[u8]| dir.join("artifacts/blobs").join(sha256_bytes(bytes));
        assert!(blob(&picture).exists());
        assert!(!blob(&holding).exists());
    });
}

#[test]
fn under_a_text_only_rule_it_says_what_must_change_without_reading_the_file() {
    local(async {
        for (validate, words) in [
            (
                "{ requiredFields: [title, verdict] }",
                "asks it for front matter (title, verdict).",
            ),
            (
                "{ fieldValues: { verdict: [approve] } }",
                "asks it for front matter (verdict).",
            ),
            (
                "{ requiredFields: [title], minBodyLength: 50 }",
                "asks it for front matter (title) and a text body of at least 50 characters.",
            ),
        ] {
            let ruled = format!("{{ kind: generic, name: chart, path: out/chart.png, validate: {validate} }}");
            let lab = Lab::new(&workflow(&[&ruled], None), [vec![("chart", File::Bytes(picture()))]]);
            let state = lab.run_to(RunStatus::Failed).await;
            assert_eq!(*lab.fs.limits.borrow(), [0; 0]);
            let reason = &lab.rejected(&state).await[0];
            assert_says(reason, "this deliverable is image/png, a binary file");
            assert_says(reason, words);
            assert_says(reason, "validate rules or mediaType for it must change");
            assert_says(&lab.prompts()[1], reason);
        }
    });
}

#[test]
fn a_failed_read_fails_the_step_and_is_not_called_missing() {
    local(async {
        let lab = Lab::new(&workflow(&[CHART], None), [vec![("chart", File::Bytes(every_byte()))]]);
        lab.fs.failure.replace(Some("the connection was lost"));
        let state = lab.run().await;
        assert_ne!(state.run.status, RunStatus::Completed);
        assert_eq!(lab.fs.limits.borrow().len(), 1);
        assert_eq!(lab.rejected(&state).await, [""; 0]);
        assert_eq!(lab.stored().await, []);
    });
}

#[cfg(unix)]
#[test]
fn a_cancelled_run_is_not_held_while_the_host_sends_nothing_and_stores_nothing() {
    use orrery_testkit::until;

    local(async {
        let dir = TempWorkspace::new();
        let pid_file = dir.join("pid");
        // Answers every other command. The byte read gets its size line and then nothing.
        let body = format!(
            r#"case "$*" in
  *"wc -c"*) /bin/sh -c "$*" | head -c 60; echo $$ > '{}'; exec sleep 600 ;;
  *) exec /bin/sh -c "$*" ;;
esac"#,
            pid_file.to_str().unwrap()
        );
        let setup = Setup {
            host: command_host(&dir, &body),
            ..Setup::default()
        };
        let lab = Lab::with(
            &workflow(&[CHART], None),
            [vec![("chart", File::Bytes(vec![7; 5_000]))]],
            setup,
        );
        let orchestrator = lab.engine.orchestrator.clone();
        let run_id = orchestrator.start_run(starting("draw", json!({})), None).await.unwrap();
        let running = orrery_base::Promise::spawn({
            let (orchestrator, run_id) = (orchestrator.clone(), run_id.clone());
            async move { orchestrator.run(&run_id).await }
        });
        let pid = || {
            let written = fs::read_to_string(&pid_file).ok()?;
            written.strip_suffix('\n')?.parse::<i64>().ok()
        };
        until(|| pid().is_some()).await;
        orchestrator.cancel(&run_id, None, None, None).await.unwrap();
        let state = running.await.unwrap();
        assert_eq!(state.run.status, RunStatus::Cancelled);
        assert!(state.artifacts.is_empty());
        assert_eq!(lab.stored().await, []);
        until(|| !orrery_sys::process::alive(pid().unwrap())).await;
    });
}

#[test]
fn reads_binary_deliverables_one_at_a_time_so_a_step_holds_one_body_in_memory() {
    local(async {
        let names = ["a", "b", "c", "d"];
        let produces = names.map(|name| format!("{{ kind: generic, name: {name}, path: out/{name}.png }}"));
        let files = names.map(|name| (name, File::Bytes(every_byte()))).to_vec();
        let lab = Lab::new(&workflow(&produces.each_ref().map(String::as_str), None), [files]);
        lab.run_to(RunStatus::Completed).await;
        assert_eq!(*lab.fs.limits.borrow(), [LIMIT; 4]);
        assert_eq!(lab.fs.most.get(), 1);
    });
}

const NEXT: &str = "IN<{{ inputs.picture.content }}> VISIBLE<{{ artifacts.chart.content }}>";

#[test]
fn as_an_input_it_is_its_name_type_size_and_path_in_a_prompt_never_its_bytes_as_text() {
    local(async {
        let picture = picture();
        let lab = Lab::new(
            &workflow(&[CHART], Some(NEXT)),
            [vec![("chart", File::Bytes(picture.clone()))]],
        );
        let state = lab.run_to(RunStatus::Completed).await;
        let chart = by_name(&state, "chart");
        let described = format!(
            "[Binary file, not shown as text: name chart, type image/png, size {} bytes, path {}. It is an input: open \
             the file at that path]",
            picture.len(),
            chart.path.as_ref().unwrap(),
        );
        let prompt = &lab.prompts()[1];
        assert_says(prompt, &format!("IN<{described}> VISIBLE<{described}>"));
        assert!(!prompt.contains('\u{FFFD}'));
        assert!(!prompt.contains("IHDR"));
        assert_eq!(lab.artifacts.decoded.get(), 0);
        // The step still records that it read it, and the file at that path is the one stored.
        assert_eq!(step(&state, "look").input_artifact_ids, std::slice::from_ref(&chart.id));
        assert_eq!(hash_of_file(chart.path.as_ref()), chart.content_hash);
    });
}

#[test]
fn a_dry_run_describes_it_too_and_finds_a_rule_no_binary_file_can_meet_before_an_agent_does() {
    local(async {
        let lab = Lab::new(&workflow(&[], None), []);
        let dry = async |produces: &str| {
            let definition = crate::support::workflow(&workflow(&[produces], Some(NEXT)));
            let base = lab.engine.orchestrator.clone();
            let handle = start_dry_run(base, DryRunRequest::new(definition)).await.unwrap();
            let state = handle.done.clone().await.unwrap();
            (state, handle.simulated_prompts().prompts)
        };
        let (fine, prompts) = dry(CHART).await;
        assert_eq!(fine.run.status, RunStatus::Completed, "{:?}", fine.run.error);
        let chart = by_name(&fine, "chart");
        assert_eq!(chart.media_type, "image/png");
        assert!(chart.data.is_empty());
        let look = prompts.iter().find(|prompt| prompt.node_id == "look").unwrap();
        let described = format!(
            "IN<[Binary file, not shown as text: name chart, type image/png, size {} bytes]>",
            chart.size
        );
        assert_says(&look.text, &described);

        let ruled = "{ kind: generic, name: chart, path: out/chart.png, validate: { minBodyLength: 5 } }";
        let (ruled, _) = dry(ruled).await;
        assert_eq!(ruled.run.status, RunStatus::Failed);
        let error: Json = to_value(step(&ruled, "paint").error.as_ref().unwrap());
        assert_eq!(error["code"], "DRY_RUN_FIXTURE_INVALID");
        let wanted = "a binary file, but its workflow asks it for a text body";
        assert_says(error["message"].as_str().unwrap(), wanted);
    });
}
