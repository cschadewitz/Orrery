//! `files.stat` and `files.read` of a file in a run's workspace (#2539, protocol 2.195, incubating flag
//! `remote-files`), over real HTTP and with real files: on the daemon's own host, and on an SSH host
//! through its helper. How each host contains a read is orrery-hosts'. This is what a caller is told,
//! who is told it, and what is kept of it. From packages/daemon/test/files-workspace-2539.test.ts.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_contracts::agents::model::{AgentSpec, HostSpec, LocalHost as LocalSpec, SshHost as SshSpec};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, BoundFs, ExecOptions, ExecResult, HostFileSystem, ReadBytesOptions,
    SpawnAgentOptions, WorkspaceCopy, WorkspaceCopyRequest, WorkspacePieces, WorkspaceReads, WriteBytesSource,
};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::util::hash::sha256;
use orrery_hosts::workspace_read::{WorkspaceReadSeam, copy_workspace_file};
use orrery_hosts::{LocalFileSystem, LocalHost, SshHost, SshHostOptions};
use orrery_js::json::parse;
use orrery_protocol::FILES_STAT_RESULT_SCHEMA;
use orrery_reads::files::snapshots::{SnapshotOptions, Snapshots};
use orrery_reads::files::{FileCall, FilesModel, WorkspaceFileOptions};
use orrery_run::workspace::WorkspaceProvider;
use orrery_store::file_stores;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::security_harness::{Extra, Harness, Work, harness_with};
use crate::support::{Answered, run};
use crate::watched_stores::{Watched, watch};

/// Where a contained read is made.
#[cfg(target_os = "linux")]
mod contained;
#[cfg(target_os = "linux")]
mod current;
#[cfg(target_os = "linux")]
mod ssh_native;

// ---------------------------------------------------------------- hosts

/// This machine's files, with `workspace` for its contained reads.
struct ThisMachinesFiles {
    own: LocalFileSystem,
    workspace: Option<Rc<dyn WorkspaceReads>>,
}

#[async_trait(?Send)]
impl HostFileSystem for ThisMachinesFiles {
    async fn read_file(&self, path: &str) -> Result<String> {
        self.own.read_file(path).await
    }
    async fn read_file_bytes(&self, path: &str, options: ReadBytesOptions) -> Result<Vec<u8>> {
        self.own.read_file_bytes(path, options).await
    }
    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        self.own.write_file(path, content).await
    }
    async fn write_file_bytes(&self, path: &str, source: WriteBytesSource) -> Result<()> {
        self.own.write_file_bytes(path, source).await
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        self.own.exists(path).await
    }
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        self.own.exists_many(paths).await
    }
    async fn mkdirp(&self, path: &str) -> Result<()> {
        self.own.mkdirp(path).await
    }
    fn bound(&self) -> Option<&dyn BoundFs> {
        self.own.bound()
    }
    fn workspace(&self) -> Option<&dyn WorkspaceReads> {
        self.workspace.as_deref()
    }
}

/// This machine as a host that reads workspaces with `reads`.
struct ThisMachine {
    own: LocalHost,
    files: Rc<ThisMachinesFiles>,
}

#[async_trait(?Send)]
impl AgentHost for ThisMachine {
    fn id(&self) -> &str {
        self.own.id()
    }
    fn spec(&self) -> &HostSpec {
        self.own.spec()
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.files.clone()
    }
    fn is_local_host(&self) -> bool {
        self.own.is_local_host()
    }
    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        self.own.spawn_agent(agent, options).await
    }
    async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecResult> {
        self.own.exec(command, options).await
    }
    fn join_path(&self, parts: &[&str]) -> String {
        self.own.join_path(parts)
    }
}

pub fn this_machine() -> LocalHost {
    LocalHost::new(LocalSpec::new("local".to_owned()))
}

pub fn reading_with(workspace: Option<Rc<dyn WorkspaceReads>>) -> Rc<dyn AgentHost> {
    Rc::new(ThisMachine {
        own: this_machine(),
        files: Rc::new(ThisMachinesFiles {
            own: LocalFileSystem,
            workspace,
        }),
    })
}

/// An SSH host whose helper, if it has one, is started by `open`.
pub fn ssh_host(options: SshHostOptions) -> Rc<SshHost> {
    let mut spec = SshSpec::new("local".to_owned(), "invalid".to_owned());
    spec.ssh_binary = "orrery-no-such-ssh".to_owned();
    Rc::new(SshHost::new(spec, options))
}

/// This machine, whose contained read is as the test's `seam` says.
struct Seamed(WorkspaceReadSeam);

#[async_trait(?Send)]
impl WorkspaceReads for Seamed {
    async fn copy(&self, request: &WorkspaceCopyRequest, pieces: &dyn WorkspacePieces) -> Result<WorkspaceCopy> {
        copy_workspace_file(request, pieces, &self.0).await
    }
}

// ---------------------------------------------------------------- a workspace, and the daemon over it

/// A workspace with files of Orrery's own in it, and a folder beside it.
struct Folder {
    root: PathBuf,
    _dir: TempDir,
    /// What the configuration names as holding a secret.
    secrets: Rc<RefCell<Vec<String>>>,
    _flags: OnlyFeatures,
}

/// How a daemon is started, where a test does not take what [`Folder::start`] gives it.
#[derive(Default)]
struct Start {
    cwd: Option<PathBuf>,
    store: Option<PathBuf>,
    provider: Option<Rc<dyn WorkspaceProvider>>,
    copies: Option<Rc<Snapshots>>,
    /// The daemon is not told what to refuse.
    untold: bool,
}

impl Folder {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("orrery-workspace-files-")
            .tempdir()
            .unwrap();
        let folder = Folder {
            root: fs::canonicalize(dir.path()).unwrap(),
            _dir: dir,
            secrets: Rc::default(),
            _flags: only_features(&["remote-files"]),
        };
        for made in ["ws/src", "ws/auth", "ws/.git", "outside"] {
            fs::create_dir_all(folder.at(made)).unwrap();
        }
        for (path, content) in [
            ("ws/src/main.ts", "export {};\n"),
            ("ws/.git/config", "[core]\n"),
            ("ws/auth/credentials.json", "SECRET"),
            ("ws/orrery.config.yaml", "SECRET"),
            ("ws/orrery.permissions.json", "SECRET"),
            ("outside/there.txt", "SECRET"),
        ] {
            folder.write(path, content);
        }
        folder
    }

    /// `path` with `/` between its names, which every system reads.
    fn at(&self, path: &str) -> PathBuf {
        path.split('/').fold(self.root.clone(), |at, name| at.join(name))
    }

    fn named(&self, path: &str) -> String {
        self.at(path).into_os_string().into_string().unwrap()
    }

    fn write(&self, path: &str, content: impl AsRef<[u8]>) {
        fs::write(self.at(path), content).unwrap();
    }

    /// Orrery's own files in the workspace, as `orreryProtectedPaths` names them.
    fn refuse(&self) -> Vec<String> {
        ["orrery.config.yaml", "orrery.permissions.json", ".orrery", "auth"]
            .map(|name| self.named(&format!("ws/{name}")))
            .to_vec()
    }

    fn copies(&self, options: SnapshotOptions) -> Rc<Snapshots> {
        Rc::new(Snapshots::new(self.named("copies"), options))
    }

    async fn start(&self, host: Rc<dyn AgentHost>) -> Files {
        self.start_with(host, Start::default()).await
    }

    async fn start_with(&self, host: Rc<dyn AgentHost>, start: Start) -> Files {
        let named = |path: PathBuf| path.into_os_string().into_string().unwrap();
        let store = start.store.unwrap_or_else(|| self.at("ws/.orrery"));
        let mut stores = file_stores(&named(store), None, None).unwrap();
        let watched = Watched::default();
        watch(&mut stores, &watched);
        let copies = start.copies.unwrap_or_else(|| self.copies(SnapshotOptions::default()));
        let secrets = self.secrets.clone();
        let files = WorkspaceFileOptions {
            refuse: self.refuse(),
            named: Some(Rc::new(move || secrets.borrow().clone())),
            copies: copies.clone(),
            delegated: None,
        };
        let extra = Extra {
            stores: Some(stores),
            work: Work {
                cwd: Some(named(start.cwd.unwrap_or_else(|| self.at("ws")))),
                hosts: vec![host],
                provider: start.provider,
                files: (!start.untold).then_some(files),
            },
            ..Extra::default()
        };
        let h = harness_with(extra).await;
        Files { h, copies, watched }
    }
}

struct Files {
    h: Harness,
    copies: Rc<Snapshots>,
    watched: Watched,
}

impl Files {
    /// A file of alice's run.
    fn at(&self, path: &str) -> Json {
        self.of(&self.h.runs.alice, path)
    }

    fn of(&self, run_id: &str, path: &str) -> Json {
        json!({ "kind": "workspace", "runId": run_id, "path": path })
    }

    async fn send_stat(&self, token: &str, named: &Json) -> Answered {
        self.h
            .send(Some(token), "files.stat", json!({ "ref": named }), &[])
            .await
    }

    /// The envelope that answers `files.stat`.
    async fn stat(&self, token: &str, named: &Json) -> Json {
        self.send_stat(token, named).await.json()
    }

    async fn alice(&self, path: &str) -> Json {
        self.stat(&self.h.tokens.alice, &self.at(path)).await
    }

    async fn send_piece(&self, token: &str, file: &Json, offset: usize, length: usize) -> Answered {
        let (named, hash) = (&file["ref"], &file["contentHash"]);
        let params = json!({ "ref": named, "contentHash": hash, "offset": offset, "length": length });
        self.h.send(Some(token), "files.read", params, &[]).await
    }

    /// What the audit log has of files.
    fn reads(&self) -> Vec<Json> {
        let mut records = self.h.audited();
        records.retain(|record| {
            let operation = record["operation"].as_str();
            operation.is_some_and(|operation| operation.starts_with("files."))
        });
        records
    }

    fn forget_reads(&self) {
        self.h.audit.records.borrow_mut().clear();
    }

    /// The one record of the audit log of files.
    #[track_caller]
    fn read(&self) -> Json {
        let reads = self.reads();
        assert_eq!(reads.len(), 1, "{reads:#?}");
        reads[0].clone()
    }
}

/// What `files.stat` answered: a file, or why it is not sent.
#[track_caller]
fn described(body: &Json) -> Json {
    assert_eq!(body.get("error"), None, "{body}");
    FILES_STAT_RESULT_SCHEMA.parse(&body["result"]).unwrap()
}

fn code(body: &Json) -> &str {
    body["error"]["code"].as_str().unwrap_or_default()
}

/// What is in `dir`, in order.
fn names(dir: &str) -> Vec<String> {
    let entries = fs::read_dir(Path::new(dir)).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<String> = names.collect();
    names.sort_unstable();
    names
}

// ---------------------------------------------------------------- a host that cannot show it

async fn is_not_served(host: Rc<dyn AgentHost>) {
    let folder = Folder::new();
    let f = folder.start(host).await;
    let mut answers = Vec::new();
    for path in [
        "src/main.ts",
        "nothing",
        "../outside/there.txt",
        "auth/credentials.json",
    ] {
        let file = json!({ "ref": f.at(path), "contentHash": sha256("SECRET") });
        answers.push(f.alice(path).await["error"].clone());
        let piece = f.send_piece(&f.h.tokens.alice, &file, 0, 100).await;
        answers.push(piece.json()["error"].clone());
    }
    assert_includes(
        &answers[0],
        json!({ "code": "NOT_SUPPORTED", "details": { "hostId": "local" } }),
    );
    for answer in &answers {
        assert_eq!(answer, &answers[0]);
    }
    // One for each path, whichever of the two methods asked.
    let reads = f.reads();
    assert_eq!(reads.len(), answers.len() / 2);
    for read in &reads {
        assert_includes(read, json!({ "outcome": "failed", "reason": "NOT_SUPPORTED" }));
    }
    assert!(names(f.copies.dir()).is_empty());
    f.h.close().await;
}

#[test]
fn on_a_mac_is_not_served_in_the_same_words_for_every_path_and_nothing_is_kept() {
    let mac = WorkspaceReadSeam {
        platform: Some("darwin"),
        ..WorkspaceReadSeam::default()
    };
    run(is_not_served(reading_with(Some(Rc::new(Seamed(mac))))));
}

#[test]
fn over_ssh_without_the_helper_is_not_served_in_the_same_words_for_every_path_and_nothing_is_kept() {
    run(is_not_served(ssh_host(SshHostOptions {
        owned_helper: false,
        ..SshHostOptions::default()
    })));
}

#[test]
fn is_not_served_where_the_daemon_was_not_told_what_to_refuse_or_has_no_contained_read() {
    run(async {
        let folder = Folder::new();
        let start = Start {
            untold: true,
            ..Start::default()
        };
        let f = folder.start_with(Rc::new(this_machine()), start).await;
        assert_eq!(code(&f.alice("src/main.ts").await), "FILE_NOT_FOUND");
        assert_includes(&f.read(), json!({ "reason": "not-configured" }));
        f.h.close().await;

        let f = folder.start(reading_with(None)).await;
        let mut answers = Vec::new();
        for path in ["src/main.ts", "nothing", "../outside/there.txt"] {
            answers.push(f.alice(path).await["error"].clone());
        }
        assert_includes(
            &answers[0],
            json!({ "code": "NOT_SUPPORTED", "details": { "hostId": "local" } }),
        );
        for answer in &answers {
            assert_eq!(answer, &answers[0]);
        }
        f.h.close().await;
    });
}

#[test]
fn is_not_served_to_a_call_that_cannot_be_written_down() {
    run(async {
        let folder = Folder::new();
        let f = folder.start(Rc::new(this_machine())).await;
        let options = WorkspaceFileOptions {
            refuse: Vec::new(),
            named: None,
            copies: f.copies.clone(),
            delegated: None,
        };
        let files = FilesModel::new(f.h.orchestrator.clone(), Some(Rc::new(options)));
        let named = orrery_js::json::from_value(f.at("src/main.ts")).unwrap();
        let refused = files.stat(named, FileCall::default()).await.unwrap_err();
        assert!(refused.is(ErrorCode::FileNotFound), "{refused:?}");
        // It was refused before anything was looked at.
        assert!(!Path::new(f.copies.dir()).exists());
        f.h.close().await;
    });
}

/// A host whose own error names one of its paths.
struct Broken(String);

#[async_trait(?Send)]
impl WorkspaceReads for Broken {
    async fn copy(&self, _: &WorkspaceCopyRequest, _: &dyn WorkspacePieces) -> Result<WorkspaceCopy> {
        Err(OrreryError::plain(format!("EIO: i/o error, read '{}'", self.0)))
    }
}

#[test]
fn fails_without_a_path_of_the_host_when_the_host_does() {
    run(async {
        let folder = Folder::new();
        let broken = Broken(folder.named("ws/src/main.ts"));
        let f = folder.start(reading_with(Some(Rc::new(broken)))).await;
        let answer = f.alice("src/main.ts").await;
        let expected = json!({ "code": "INTERNAL", "message": "the workspace could not be read" });
        assert_eq!(answer["error"], expected);
        assert_includes(
            &f.read(),
            json!({
                "event": "operation",
                "outcome": "failed",
                "reason": "INTERNAL",
                "target": { "runId": f.h.runs.alice, "path": "src/main.ts" },
            }),
        );
        assert!(names(f.copies.dir()).is_empty());
        f.h.close().await;
    });
}

#[test]
fn is_refused_as_invalid_when_its_path_has_a_control_character_or_is_empty_or_too_long() {
    run(async {
        let folder = Folder::new();
        let f = folder.start(Rc::new(this_machine())).await;
        let long = "a".repeat(4097);
        for path in ["a\0b", "a\nb", "a\u{7f}b", "a\u{85}b", "", &long] {
            assert_eq!(code(&f.alice(path).await), "PROTOCOL_MESSAGE", "{path:?}");
        }
        let mut half = f.at("a");
        half["path"] = parse(r#""a\ud800b""#).unwrap();
        assert_eq!(code(&f.stat(&f.h.tokens.alice, &half).await), "PROTOCOL_MESSAGE");
        let mut more = f.at("a");
        more["extra"] = json!(1);
        assert_eq!(code(&f.stat(&f.h.tokens.alice, &more).await), "PROTOCOL_MESSAGE");
        f.h.close().await;
    });
}
