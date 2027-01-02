//! `PluginAgentHost`: files, commands and agent processes of a host object that lives in the plugin host.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortController, ErrorCode, Json, OrreryError, Result, json, silent_logger};
use orrery_contracts::agents::host::{
    AgentHost, AgentStdio, BoundReadOptions, BytePieces, ChangesGap, ExecOptions, HostFileSystem, HostFileTooLarge,
    ProcessExit, ReadBytesOptions, RemoteOwnedTarget, SecretDelivery, Signal, SpawnAgentOptions, WorkspaceChanges,
    WorkspaceChangesRequest, WorkspaceCopy, WorkspaceCopyRequest, WorkspaceEntry, WorkspaceLook, WorkspaceLookRequest,
    WorkspacePieces, WorkspaceRefusal, WorkspaceWithheld, WriteBytesSource, is_host_file_missing,
};
use orrery_contracts::agents::{
    OwnedFsBinding, OwnedFsFailedWithoutEffect, OwnedFsNotDispatched, OwnedFsTarget, OwnedFsTooLarge,
};
use orrery_guards::owned_fs_io::bind_owned_fs;
use orrery_hooks::plugin_host::registered::{
    BoundBy, OwnHost, RegisteredHost, RegisteredRemoteOwned, RegisteredWorkspace,
};
use orrery_hooks::plugin_host::{PluginAgentHost, PluginHost, PluginHostProgram};
use orrery_js::json::from_value;
use orrery_model::{AgentSpec, HostSpec};
use orrery_testkit::local;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn node() -> String {
    std::env::var("ORRERY_ORACLE_NODE").unwrap_or_else(|_| "node".to_owned())
}

fn registered(id: &str) -> RegisteredHost {
    RegisteredHost {
        id: id.to_owned(),
        spec: from_value(json!({ "type": "local", "id": id })).unwrap(),
        exec_status: true,
        delivers_secrets: true,
        own: None,
        bound: None,
        remote_owned: None,
        workspace: None,
    }
}

async fn plugins() -> PluginHost {
    let program = PluginHostProgram {
        node: node(),
        args: vec![concat!(env!("CARGO_MANIFEST_DIR"), "/tests/plugin_host/agent_host.mjs").to_owned()],
        ..PluginHostProgram::default()
    };
    PluginHost::start(&program, silent_logger()).await.unwrap()
}

async fn host() -> Rc<dyn AgentHost> {
    PluginAgentHost::new(&plugins().await, &registered("box"))
}

/// An agent that runs `script` in Node.
fn agent(id: &str, script: &str) -> AgentSpec {
    let mut spec = AgentSpec::new(id.to_owned(), Default::default());
    spec.command = node();
    spec.args = vec!["-e".to_owned(), script.to_owned()];
    spec
}

fn here() -> SpawnAgentOptions {
    SpawnAgentOptions {
        cwd: std::env::temp_dir().to_string_lossy().into_owned(),
        ..SpawnAgentOptions::default()
    }
}

/// Runs until its input ends.
const ECHO: &str = "process.stdin.pipe(process.stdout)";
const STAY: &str = "setInterval(() => {}, 1000)";

/// The same as a shell's command. The shell becomes it, where a shell can.
fn stay() -> String {
    let exec = if cfg!(windows) { "" } else { "exec " };
    format!("{exec}{} -e \"{STAY}\"", node())
}

#[test]
fn it_is_the_host_that_the_plugin_registered() {
    local(async {
        let plugins = plugins().await;
        let host = PluginAgentHost::new(&plugins, &registered("box"));
        assert_eq!(host.id(), "box");
        assert!(matches!(host.spec(), HostSpec::Local(_)));
        assert!(host.exec_status().is_some() && host.delivers_secrets());
        assert_eq!(host.join_path(&["/work", "a", "..", "b"]), "/work/b");
        assert!(!host.is_local_host() && host.ssh_transport().is_none());
        assert!(host.fs().bound().is_none() && host.fs().remote_owned().is_none());
        assert!(host.fs().workspace().is_none());

        let plain = RegisteredHost {
            exec_status: false,
            delivers_secrets: false,
            ..registered("plain")
        };
        let plain = PluginAgentHost::new(&plugins, &plain);
        assert!(plain.exec_status().is_none() && !plain.delivers_secrets());
    });
}

#[test]
fn files_are_written_read_and_looked_for() {
    local(async {
        let dir = TempDir::new().unwrap();
        let at = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let fs = host().await.fs();
        fs.mkdirp(&at("a/b")).await.unwrap();
        fs.write_file(&at("a/b/note"), "grüße \u{1F600}").await.unwrap();
        assert_eq!(fs.read_file(&at("a/b/note")).await.unwrap(), "grüße \u{1F600}");
        assert!(fs.exists(&at("a/b/note")).await.unwrap());
        assert!(!fs.exists(&at("a/none")).await.unwrap());
        let found = fs.exists_many(&[at("a"), at("none"), at("a/b/note")]).await.unwrap();
        assert_eq!(found, [true, false, true]);
        assert_eq!(fs.exists_many(&[]).await.unwrap(), [false; 0]);
    });
}

#[test]
fn only_a_file_that_is_positively_missing_is_marked_so() {
    local(async {
        let dir = TempDir::new().unwrap();
        let fs = host().await.fs();
        let missing = dir.path().join("none").to_string_lossy().into_owned();
        let error = fs.read_file(&missing).await.unwrap_err();
        assert!(is_host_file_missing(&error) && !error.is_orrery());
        assert!(error.message().starts_with("ENOENT"), "{error}");
        let error = fs.read_file(&dir.path().to_string_lossy()).await.unwrap_err();
        assert!(
            !is_host_file_missing(&error) && error.message().starts_with("EISDIR"),
            "{error}"
        );
    });
}

/// A host with checked file access of its own.
async fn checked(plugins: &PluginHost, helper: bool) -> Rc<dyn HostFileSystem> {
    let registered = RegisteredHost {
        bound: Some(BoundBy::Plugin),
        remote_owned: Some(RegisteredRemoteOwned { bound: helper }),
        ..registered("box")
    };
    PluginAgentHost::new(plugins, &registered).fs()
}

/// A host with reads of a run's workspace of its own.
async fn with_workspace(plugins: &PluginHost, by: BoundBy) -> Rc<dyn HostFileSystem> {
    let registered = RegisteredHost {
        workspace: Some(RegisteredWorkspace {
            by,
            look: true,
            changes: true,
        }),
        ..registered("box")
    };
    PluginAgentHost::new(plugins, &registered).fs()
}

/// What a copy gave. The daemon has no room for a piece that is `too_much`.
#[derive(Default)]
struct Given {
    pieces: RefCell<Vec<String>>,
    too_much: Option<&'static str>,
}

#[async_trait(?Send)]
impl WorkspacePieces for Given {
    async fn write(&self, piece: &[u8]) -> Result<()> {
        // Long enough for the next one to be there before this one has been dealt with.
        tokio::time::sleep(Duration::from_millis(20)).await;
        let piece = String::from_utf8(piece.to_vec()).unwrap();
        if self.too_much == Some(piece.as_str()) {
            return Err(OrreryError::new(ErrorCode::StoreWrite, "no space").with_details(json!({ "left": 0 })));
        }
        self.pieces.borrow_mut().push(piece);
        Ok(())
    }
}

fn file(path: &str) -> WorkspaceCopyRequest {
    WorkspaceCopyRequest {
        root: "/work".to_owned(),
        root_may_be_link: true,
        path: path.to_owned(),
        refuse: vec!["/work/.orrery".to_owned()],
        max_bytes: 9,
        known: None,
    }
}

/// A host that a plugin wraps keeps them, as in the TypeScript daemon: without, no file of its runs is served.
#[test]
fn a_file_of_a_workspace_is_read_by_the_plugins_host() {
    local(async {
        let plugins = plugins().await;
        let fs = with_workspace(&plugins, BoundBy::Plugin).await;
        let workspace = fs.workspace().unwrap();
        let given = Given::default();
        let mut request = file("whole");
        let mut asked = json!({
            "root": "/work", "rootMayBeLink": true, "path": "whole", "refuse": ["/work/.orrery"], "maxBytes": 9,
        });
        let copied = |asked: &Json| WorkspaceCopy::Copied {
            size: 6,
            version: "1:2".to_owned(),
            path: orrery_js::json::stringify(asked),
            redacted: false,
        };
        assert_eq!(workspace.copy(&request, &given).await.unwrap(), copied(&asked));
        assert_eq!(*given.pieces.borrow(), ["abc", "def"]);
        request.known = Some("1:1".to_owned());
        asked["known"] = "1:1".into();
        assert_eq!(workspace.copy(&request, &given).await.unwrap(), copied(&asked));
        assert_eq!(*given.pieces.borrow(), ["abc", "def", "abc", "def"]);

        let given = Given::default();
        let path = || "a.txt".to_owned();
        for (name, copy) in [
            ("unchanged", WorkspaceCopy::Unchanged { path: path() }),
            ("too-large", WorkspaceCopy::TooLarge { size: 9 }),
            ("changed", WorkspaceCopy::Changed),
            ("gone", WorkspaceCopy::Gone),
            (
                "withheld",
                WorkspaceCopy::Withheld {
                    reason: WorkspaceWithheld::TooLarge,
                    detail: "not sent".to_owned(),
                },
            ),
        ] {
            assert_eq!(workspace.copy(&file(name), &given).await.unwrap(), copy, "{name}");
        }
        let reason = WorkspaceRefusal::NotAFile;
        let refused = workspace.copy(&file("refused"), &given).await.unwrap();
        assert_eq!(refused, WorkspaceCopy::Refused { reason });
        let detail = "not here".to_owned();
        let unsupported = workspace.copy(&file("unsupported"), &given).await.unwrap();
        assert_eq!(unsupported, WorkspaceCopy::Unsupported { detail });
        for name in ["refused-oddly", "nonsense"] {
            let error = workspace.copy(&file(name), &given).await.unwrap_err();
            assert!(
                error.is(ErrorCode::Internal) && !error.message().contains("s3cret"),
                "{error}"
            );
        }
        assert!(given.pieces.borrow().is_empty());
    });
}

#[test]
fn a_piece_that_cannot_be_kept_ends_the_copy_with_that_error() {
    local(async {
        let plugins = plugins().await;
        let fs = with_workspace(&plugins, BoundBy::Plugin).await;
        let workspace = fs.workspace().unwrap();
        let given = Given {
            too_much: Some("def"),
            ..Given::default()
        };
        let error = workspace.copy(&file("whole"), &given).await.unwrap_err();
        assert!(
            error.is(ErrorCode::StoreWrite) && error.message() == "no space",
            "{error}"
        );
        assert_eq!(error.detail("left"), Some(&json!(0)));
        assert_eq!(*given.pieces.borrow(), ["abc"]);

        // A piece that comes when the copy is over is nobody's, and the plugin is told.
        let given = Given::default();
        workspace.copy(&file("overdue"), &given).await.unwrap();
        let told = plugins.call("test.overdue", json!({}), None).await.unwrap();
        assert_eq!(told, Some(json!("the copy of this file is over")));
        assert!(given.pieces.borrow().is_empty());

        assert!(plugins.call("test.die", json!({}), None).await.is_err());
        assert!(workspace.copy(&file("whole"), &given).await.is_err());
    });
}

#[test]
fn the_files_of_a_workspace_are_looked_at_and_named_by_the_plugins_host() {
    local(async {
        let plugins = plugins().await;
        let fs = with_workspace(&plugins, BoundBy::Plugin).await;
        let workspace = fs.workspace().unwrap();
        assert!(workspace.has_look() && workspace.has_changes());
        let look = async |path: &str| {
            let request = WorkspaceLookRequest {
                root: "/work".to_owned(),
                root_may_be_link: false,
                paths: vec![path.to_owned()],
                refuse: vec![],
            };
            workspace.look(&request).await
        };
        let entry = |path: &str, size, changed_at| {
            let path = path.to_owned();
            Some(WorkspaceEntry { path, size, changed_at })
        };
        let files = vec![None, entry("a.txt", 1, 1), entry("b.txt", 2, i64::MAX)];
        assert_eq!(look("now").await.unwrap(), WorkspaceLook::Looked { files });
        let files = vec![entry("a.txt", 1, i64::MAX)];
        assert_eq!(look("far").await.unwrap(), WorkspaceLook::Looked { files });
        assert_eq!(look("gone").await.unwrap(), WorkspaceLook::Gone);
        let detail = "not here".to_owned();
        assert_eq!(
            look("unsupported").await.unwrap(),
            WorkspaceLook::Unsupported { detail }
        );
        let error = look("nonsense").await.unwrap_err();
        assert!(
            error.is(ErrorCode::Internal) && !error.message().contains("s3cret"),
            "{error}"
        );

        let named = RefCell::new(Vec::new());
        let changes = async |base: &str, timeout_ms: Option<u64>| {
            let request = WorkspaceChangesRequest {
                root: "/work".to_owned(),
                root_may_be_link: timeout_ms.is_some(),
                base: base.to_owned(),
                timeout_ms,
                max_bytes: timeout_ms.map(|limit| limit + 1),
            };
            let name = |name: Option<&str>| named.borrow_mut().push(name.map(str::to_owned));
            workspace.changes(&request, &name).await
        };
        use ChangesGap::{Changed, Nested, Size, Time, Untracked};
        let gaps = vec![Changed, Untracked, Nested, Time, Size];
        assert_eq!(changes("abc", None).await.unwrap(), WorkspaceChanges::Listed { gaps });
        let text = |text: &str| Some(text.to_owned());
        let asked = text(r#"{"root":"/work","rootMayBeLink":false,"base":"abc"}"#);
        assert_eq!(named.take(), [text("b.txt"), None, asked]);
        assert_eq!(changes("gone", Some(5)).await.unwrap(), WorkspaceChanges::Gone);
        let asked = text(r#"{"root":"/work","rootMayBeLink":true,"base":"gone","timeoutMs":5,"maxBytes":6}"#);
        assert_eq!(named.take(), [text("b.txt"), None, asked]);
        assert_eq!(changes("no-git", None).await.unwrap(), WorkspaceChanges::NoGit);
        let detail = "no answer".to_owned();
        assert_eq!(
            changes("failed", None).await.unwrap(),
            WorkspaceChanges::Failed { detail }
        );
        assert!(changes("oddly", None).await.unwrap_err().is(ErrorCode::Internal));
    });
}

/// Orrery's own reads on this machine are not asked of the plugin host, which would be a way round for nothing.
#[test]
fn orrerys_own_reads_of_a_workspace_are_made_by_the_daemon() {
    local(async {
        let plugins = plugins().await;
        let fs = with_workspace(&plugins, BoundBy::Orrery).await;
        assert!(plugins.call("test.die", json!({}), None).await.is_err());
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("a.txt"), "text").unwrap();
        let mut request = file("a.txt");
        request.root = dir.path().to_string_lossy().into_owned();
        let given = Given::default();
        let copy = fs.workspace().unwrap().copy(&request, &given).await.unwrap();
        if cfg!(target_os = "linux") {
            assert!(matches!(copy, WorkspaceCopy::Copied { size: 4, .. }), "{copy:?}");
            assert_eq!(*given.pieces.borrow(), ["text"]);
        } else {
            assert!(matches!(copy, WorkspaceCopy::Unsupported { .. }), "{copy:?}");
        }
    });
}

fn binding(io: &str) -> OwnedFsBinding {
    OwnedFsBinding {
        io: io.to_owned(),
        exists: true,
        anchor: io.to_owned(),
        identity: "1:2".to_owned(),
    }
}

/// Cal's review of #2589: a remote host whose checks the daemon does not know of has its paths used as written.
#[test]
fn a_remote_path_goes_through_the_checks_of_the_plugins_host() {
    local(async {
        let plugins = plugins().await;
        let fs = checked(&plugins, true).await;
        let remote = fs.remote_owned().unwrap();
        let roots = ["/work".to_owned(), "/more".to_owned()];
        let resolve = async |name: &str| remote.resolve(&format!("/work/{name}"), &roots).await;
        let refused = |target| Some(RemoteOwnedTarget { target, bound: None });
        assert_eq!(resolve("outside").await.unwrap(), refused(OwnedFsTarget::Outside));
        assert_eq!(
            resolve("unresolvable").await.unwrap(),
            refused(OwnedFsTarget::Unresolvable)
        );
        assert_eq!(resolve("other").await.unwrap(), refused(OwnedFsTarget::Unresolvable));
        for (name, bound) in [
            ("resolved", None),
            ("unbound", Some(None)),
            ("bound", Some(Some(binding("/real/a")))),
        ] {
            let target = OwnedFsTarget::Inside {
                io: "/real/a".to_owned(),
                as_written: "/work/a".to_owned(),
            };
            assert_eq!(
                resolve(name).await.unwrap(),
                Some(RemoteOwnedTarget { target, bound }),
                "{name}"
            );
        }
        // The host itself cannot say. An answer that makes no sense, or none, is not that.
        assert_eq!(resolve("not-there").await.unwrap(), None);
        assert!(resolve("nonsense").await.unwrap_err().is(ErrorCode::Internal));
        let helper = remote.helper().unwrap();
        assert!(helper.still_bound("/work/a", &binding("/real/a")).await.unwrap());
        assert!(!helper.still_bound("/work/b", &binding("/real/a")).await.unwrap());
        assert!(
            checked(&plugins, false)
                .await
                .remote_owned()
                .unwrap()
                .helper()
                .is_none()
        );
        assert!(plugins.call("test.die", json!({}), None).await.is_err());
        assert!(resolve("not-there").await.is_err());
        assert!(helper.still_bound("/work/a", &binding("/real/a")).await.is_err());
    });
}

#[test]
fn checked_reads_and_writes_are_asked_with_what_they_are_bound_to() {
    local(async {
        let plugins = plugins().await;
        let fs = checked(&plugins, true).await;
        let (bound, remote) = (fs.bound().unwrap(), fs.remote_owned().unwrap());
        let helper = remote.helper().unwrap();
        let of = |asked: &str| orrery_js::json::parse(asked).unwrap();
        let file = json!({ "io": "/a", "exists": true, "anchor": "/a", "identity": "1:2" });
        let options = BoundReadOptions {
            single_link: true,
            max_bytes: Some(9),
        };
        let asked = bound.read(&binding("/a"), options).await.unwrap();
        let read = json!({ "host": "box", "binding": file, "options": { "singleLink": true, "maxBytes": 9 } });
        assert_eq!(of(&asked), read);
        let plain = json!({ "host": "box", "binding": file });
        for asked in [
            bound.read(&binding("/a"), BoundReadOptions::default()).await,
            helper.read_bound(&binding("/a"), BoundReadOptions::default()).await,
        ] {
            assert_eq!(of(&asked.unwrap()), plain);
        }
        assert_eq!(
            of(&remote.read("/a").await.unwrap()),
            json!({ "host": "box", "io": "/a" })
        );
        bound.write(&binding("/a"), "text").await.unwrap();
        bound.write_compatibility(&binding("/a"), "text").await.unwrap();
        helper.write_bound(&binding("/a"), "text").await.unwrap();
        remote.write("/a", "text").await.unwrap();
    });
}

/// By its class alone the daemon tells an agent whether a write may have changed the file.
#[test]
fn a_checked_access_that_fails_says_what_became_of_the_file() {
    local(async {
        let plugins = plugins().await;
        let fs = checked(&plugins, true).await;
        let (bound, remote) = (fs.bound().unwrap(), fs.remote_owned().unwrap());
        let error = bound.write(&binding("/not-dispatched"), "").await.unwrap_err();
        assert_eq!(error.downcast_ref::<OwnedFsNotDispatched>().unwrap().0, "it changed");
        let error = bound
            .read(&binding("/too-large"), BoundReadOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.downcast_ref::<OwnedFsTooLarge>().unwrap().0, "it is larger");
        let error = remote.write("/without-effect", "").await.unwrap_err();
        let original = &error.downcast_ref::<OwnedFsFailedWithoutEffect>().unwrap().original;
        assert!(original.is(ErrorCode::AgentTransport) && original.message() == "no way in");
        let error = remote.helper().unwrap().write_bound(&binding("/unknown"), "").await;
        let error = error.unwrap_err();
        assert_eq!(error.message(), "it stopped");
        assert!(error.downcast_ref::<OwnedFsFailedWithoutEffect>().is_none());
        assert!(error.downcast_ref::<OwnedFsNotDispatched>().is_none());
    });
}

/// They are the same functions on every host, and the daemon has them itself.
#[test]
fn a_host_that_left_orrerys_own_checks_alone_has_the_daemons() {
    local(async {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("note").to_string_lossy().into_owned();
        std::fs::write(&path, "here").unwrap();
        let registered = RegisteredHost {
            own: Some(OwnHost::Local),
            bound: Some(BoundBy::Orrery),
            ..registered("box")
        };
        let host = PluginAgentHost::new(&plugins().await, &registered);
        assert!(host.is_local_host() && host.ssh_transport().is_none());
        let fs = host.fs();
        let bound = fs.bound().unwrap();
        let file = bind_owned_fs(&path).unwrap();
        assert_eq!(bound.read(&file, BoundReadOptions::default()).await.unwrap(), "here");
        std::fs::rename(&path, dir.path().join("other")).unwrap();
        std::fs::write(&path, "another").unwrap();
        let error = bound.read(&file, BoundReadOptions::default()).await.unwrap_err();
        assert!(error.downcast_ref::<OwnedFsNotDispatched>().is_some(), "{error}");
    });
}

#[test]
fn an_ssh_host_that_a_plugin_changed_still_says_how_its_ssh_is_run() {
    local(async {
        let spec = json!({
            "type": "ssh", "id": "box", "host": "example.invalid", "sshBinary": "/my/ssh", "sshArgs": [],
            "remoteShell": "bash -lc", "connectTimeoutMs": 15_000,
        });
        let ssh = |own| RegisteredHost {
            spec: from_value(spec.clone()).unwrap(),
            own,
            ..registered("box")
        };
        let plugins = plugins().await;
        assert!(PluginAgentHost::new(&plugins, &ssh(None)).ssh_transport().is_none());
        let transport = PluginAgentHost::new(&plugins, &ssh(Some(OwnHost::Ssh)));
        let transport = transport.ssh_transport().unwrap();
        assert_eq!((transport.id(), transport.ssh_binary()), ("box", "/my/ssh"));
        assert_eq!(transport.connect_timeout_ms(), 15_000);
        assert_eq!(transport.base_args(), ["-T", "example.invalid"]);
        assert_eq!(transport.remote_command("exit 0"), ["bash", "-lc", "exit 0"]);
        assert!(plugins.call("test.die", json!({}), None).await.is_err());
        // Options that no `ssh` takes, so that none is started without the right ones.
        assert_eq!(transport.base_args(), ["-o", "NoArguments=the plugin host has ended"]);
        assert_eq!(transport.remote_command("exit 0"), ["false"]);
    });
}

fn up_to(max_bytes: u64) -> ReadBytesOptions {
    ReadBytesOptions {
        max_bytes,
        signal: None,
    }
}

#[test]
fn a_file_is_read_byte_for_byte_up_to_a_limit() {
    local(async {
        let dir = TempDir::new().unwrap();
        let at = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let every_byte: Vec<u8> = (0..=255).cycle().take(300_000).collect();
        std::fs::write(at("bytes"), &every_byte).unwrap();
        std::fs::write(at("empty"), []).unwrap();
        let fs = host().await.fs();
        let read = fs.read_file_bytes(&at("bytes"), up_to(300_000)).await.unwrap();
        assert!(read == every_byte, "{} bytes came back", read.len());
        assert_eq!(fs.read_file_bytes(&at("empty"), up_to(0)).await.unwrap(), [0; 0]);

        let error = fs.read_file_bytes(&at("bytes"), up_to(299_999)).await.unwrap_err();
        let too_large = HostFileTooLarge {
            max_bytes: 299_999,
            size: Some(300_000),
        };
        assert_eq!(error.downcast_ref(), Some(&too_large));
        let error = fs.read_file_bytes(&at("none"), up_to(1)).await.unwrap_err();
        assert!(is_host_file_missing(&error) && error.message().starts_with("ENOENT"));
    });
}

#[test]
fn a_caller_that_stops_waiting_for_bytes_is_let_go_and_the_plugin_hears_of_it() {
    local(async {
        let plugins = plugins().await;
        let fs = PluginAgentHost::new(&plugins, &registered("box")).fs();
        let stop = AbortController::new();
        let options = || ReadBytesOptions {
            max_bytes: 1,
            signal: Some(stop.signal()),
        };
        let reading = fs.read_file_bytes("never", options());
        let stopping = async {
            tokio::time::sleep(Duration::from_millis(5)).await;
            stop.abort("enough");
        };
        let (read, ()) = tokio::join!(reading, stopping);
        assert_eq!(read.unwrap_err().message(), "enough");
        let error = fs.read_file_bytes("never", options()).await.unwrap_err();
        assert_eq!(error.message(), "enough");
        // The second was not asked at all.
        let cancelled = plugins.call("test.cancelled", json!({}), None).await.unwrap();
        assert_eq!(cancelled, Some(json!(["enough"])));
    });
}

/// Pieces, and how the source ends after the last one.
struct Pieces {
    pieces: Vec<&'static [u8]>,
    fails: bool,
    /// Aborts after the first piece, and then has no more for a long time.
    stop: Option<AbortController>,
}

#[async_trait(?Send)]
impl BytePieces for Pieces {
    async fn next(&mut self) -> Result<Option<Vec<u8>>> {
        if self.pieces.len() == 1
            && let Some(stop) = self.stop.take()
        {
            stop.abort(OrreryError::plain("no longer wanted"));
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        if !self.pieces.is_empty() {
            return Ok(Some(self.pieces.remove(0).to_vec()));
        }
        if self.fails {
            return Err(OwnedFsNotDispatched("the source broke".to_owned()).into());
        }
        Ok(None)
    }
}

fn two_pieces(fails: bool) -> WriteBytesSource {
    WriteBytesSource {
        size: 5,
        pieces: Box::new(Pieces {
            pieces: vec![&[0xff, 0x00, 0x80], b"ab"],
            fails,
            stop: None,
        }),
        signal: None,
    }
}

#[test]
fn a_file_is_written_byte_for_byte_and_not_when_its_source_fails() {
    local(async {
        let dir = TempDir::new().unwrap();
        let at = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let plugins = plugins().await;
        let fs = PluginAgentHost::new(&plugins, &registered("box")).fs();
        fs.write_file_bytes(&at("a.bin"), two_pieces(false)).await.unwrap();
        assert_eq!(std::fs::read(at("a.bin")).unwrap(), b"\xff\x00\x80ab");
        // One that asks for more when the write is over is told so.
        let told = plugins.call("test.overdue", json!({}), None).await.unwrap();
        assert_eq!(told, Some(json!("the write of this file is over")));

        // What the source fails with is what the caller gets, also of a type that the wire does not have.
        let error = fs.write_file_bytes(&at("b.bin"), two_pieces(true)).await.unwrap_err();
        assert!(error.downcast_ref::<OwnedFsNotDispatched>().is_some(), "{error}");
        // What the plugin fails with is its own.
        let error = fs.write_file_bytes(&at("lost"), two_pieces(false)).await.unwrap_err();
        assert_eq!(error.message(), "the disk is gone");
        assert!(!dir.path().join("b.bin").exists() && !dir.path().join("lost").exists());
    });
}

#[test]
fn a_write_of_bytes_that_is_no_longer_wanted_ends_at_once_and_the_plugin_hears_of_it() {
    local(async {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("a.bin").to_string_lossy().into_owned();
        let plugins = plugins().await;
        let fs = PluginAgentHost::new(&plugins, &registered("box")).fs();
        let stop = AbortController::new();
        let source = WriteBytesSource {
            signal: Some(stop.signal().clone()),
            size: 2,
            pieces: Box::new(Pieces {
                pieces: vec![b"a", b"b"],
                fails: false,
                stop: Some(stop),
            }),
        };
        let error = fs.write_file_bytes(&path, source).await.unwrap_err();
        assert_eq!(error.message(), "no longer wanted");
        let cancelled = plugins.call("test.cancelled", json!({}), None).await.unwrap();
        assert!(cancelled.unwrap().to_string().contains("no longer wanted"));
        assert!(!dir.path().join("a.bin").exists());
    });
}

#[test]
fn a_command_gives_its_output_and_exit_code() {
    local(async {
        let dir = TempDir::new().unwrap();
        let host = host().await;
        let command = r#"node -e "process.stdin.on('data', d => console.log(String(d), process.cwd())); console.error('no'); process.exitCode = 3""#;
        let command = command.replacen("node", &node(), 1);
        let options = ExecOptions {
            cwd: Some(orrery_testkit::real_path(dir.path()).to_string_lossy().into_owned()),
            stdin: Some("in".to_owned()),
            timeout_ms: None,
        };
        let cwd = options.cwd.clone().unwrap();
        let ran = host.exec(&command, options).await.unwrap();
        assert_eq!(
            (ran.code, ran.stdout, ran.stderr),
            (Some(3), format!("in {cwd}\n"), "no\n".to_owned())
        );

        let limited = ExecOptions {
            timeout_ms: Some(100),
            ..ExecOptions::default()
        };
        let stopped = host.exec(&stay(), limited).await.unwrap();
        assert_eq!(stopped.code, None);
    });
}

#[test]
fn an_exit_status_is_a_code_or_nothing_when_the_command_was_stopped() {
    local(async {
        let host = host().await;
        let status = host.exec_status().unwrap();
        assert_eq!(status.exec_status("exit 4", 5_000).await.unwrap(), Some(4));
        assert_eq!(status.exec_status(&stay(), 100).await.unwrap(), None);
    });
}

#[test]
fn an_agent_is_spoken_to_over_its_acp_stream() {
    local(async {
        let host = host().await;
        for id in ["acp", "acp-only"] {
            let process = host.spawn_agent(&agent(id, ECHO), here()).await.unwrap();
            assert!(process.pid().is_some_and(|pid| pid > 0));
            let mut stream = process.stream().unwrap();
            let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "ü" });
            stream
                .writable
                .write(message.as_object().unwrap().clone())
                .await
                .unwrap();
            let echoed = stream.readable.read().await.unwrap().unwrap();
            assert_eq!(Json::Object(echoed), message);
            // One reader per stdout.
            let error = process.stream().err().unwrap();
            assert_eq!(
                error.message(),
                "agent process stdio is already in use as an ACP stream"
            );
            match process.stdio() {
                Some(taken) => assert_eq!(taken.err().unwrap().message(), error.message()),
                None => assert_eq!(id, "acp-only"),
            }
            drop(stream);
            assert_eq!(process.exited().await.unwrap(), ProcessExit::code(0));
        }
    });
}

#[test]
fn a_process_gives_its_stdio_as_it_is_and_then_its_exit() {
    local(async {
        let host = host().await;
        let process = host.spawn_agent(&agent("raw", ECHO), here()).await.unwrap();
        let AgentStdio { mut stdin, mut stdout } = process.stdio().unwrap().unwrap();
        let bytes: Vec<u8> = (0..300_000_u32).map(|n| n.to_be_bytes()[3]).collect();
        stdin.write_all(&bytes).await.unwrap();
        assert!(!process.exited().is_settled());
        drop(stdin);
        let mut echoed = Vec::new();
        stdout.read_to_end(&mut echoed).await.unwrap();
        assert!(echoed == bytes, "{} bytes came back", echoed.len());
        assert_eq!(process.exited().await.unwrap(), ProcessExit::code(0));
        let error = process.stream().err().unwrap();
        assert_eq!(error.message(), "agent process stdio is already in use as raw stdio");
    });
}

/// The process would wait for ever for room to say the rest.
#[test]
fn a_process_whose_output_nobody_takes_goes_on() {
    local(async {
        let host = host().await;
        let loud = "process.stdout.write('x'.repeat(4 << 20), () => process.exit(3))";
        for take in [true, false] {
            let process = host.spawn_agent(&agent("raw", loud), here()).await.unwrap();
            let exited = process.exited();
            if take {
                drop(process.stdio().unwrap().unwrap().stdout);
            }
            drop(process);
            assert_eq!(exited.await.unwrap(), ProcessExit::code(3));
        }
    });
}

#[test]
fn an_exit_that_comes_with_the_answer_is_not_lost() {
    local(async {
        let host = host().await;
        let process = host.spawn_agent(&agent("brief", ""), here()).await.unwrap();
        assert_eq!(process.exited().await.unwrap(), ProcessExit::code(7));
        assert_eq!(process.pid(), None);
    });
}

#[test]
fn processes_of_several_hosts_each_get_their_own_exit() {
    local(async {
        let plugins = plugins().await;
        let one = PluginAgentHost::new(&plugins, &registered("one"));
        let two = PluginAgentHost::new(&plugins, &registered("two"));
        let exit = |code: i32| {
            agent(
                "exit",
                &format!("process.stdin.on('end', () => process.exit({code})).resume()"),
            )
        };
        let first = one.spawn_agent(&exit(1), here()).await.unwrap();
        let second = two.spawn_agent(&exit(2), here()).await.unwrap();
        drop(second.stdio());
        assert_eq!(second.exited().await.unwrap(), ProcessExit::code(2));
        assert!(!first.exited().is_settled());
        drop(first.stdio());
        assert_eq!(first.exited().await.unwrap(), ProcessExit::code(1));
    });
}

#[test]
fn a_kill_ends_the_process_and_one_after_its_exit_does_nothing() {
    local(async {
        let host = host().await;
        for signal in [Signal::TERM, Signal::KILL] {
            let process = host.spawn_agent(&agent("stay", STAY), here()).await.unwrap();
            process.kill(signal).unwrap();
            let exit = process.exited().await.unwrap();
            assert_eq!((exit.code, exit.signal), (None, Some(signal)));
            process.kill(signal).unwrap();
        }
    });
}

#[test]
fn an_exit_that_the_host_cannot_observe_is_an_error() {
    local(async {
        let host = host().await;
        let process = host.spawn_agent(&agent("lost", ""), here()).await.unwrap();
        let error = process.exited().await.unwrap_err();
        assert_eq!(error.message(), "the connection is lost");
    });
}

#[test]
fn what_the_process_said_on_stderr_can_be_asked_for() {
    local(async {
        let host = host().await;
        let process = host
            .spawn_agent(&agent("loud", "console.error('one'); console.error('two')"), here())
            .await
            .unwrap();
        process.exited().await.unwrap();
        assert_eq!(process.stderr_tail(), "one\ntwo");
    });
}

#[test]
fn secrets_reach_the_agent_and_come_back_on_the_handle() {
    local(async {
        let host = host().await;
        let secret = SecretDelivery {
            id: "token".to_owned(),
            source: from_value(json!({ "provider": "env", "name": "HOST_TOKEN" })).unwrap(),
            env: vec!["AGENT_TOKEN".to_owned()],
        };
        let options = SpawnAgentOptions {
            env: Some(IndexMap::from([
                ("PLAIN".to_owned(), "1".to_owned()),
                ("HOST_TOKEN".to_owned(), "raw".to_owned()),
            ])),
            secrets: Some(vec![secret]),
            withheld_env: Some(vec!["HOST_TOKEN".to_owned()]),
            ..here()
        };
        let script = "const { AGENT_TOKEN, HOST_TOKEN, PLAIN } = process.env; \
                      process.stdout.write([AGENT_TOKEN, HOST_TOKEN, PLAIN].join())";
        let process = host.spawn_agent(&agent("secret", script), options).await.unwrap();
        let mut said = String::new();
        let mut stdio = process.stdio().unwrap().unwrap();
        stdio.stdout.read_to_string(&mut said).await.unwrap();
        assert_eq!(said, "HOST_TOKEN-value,,1");
        let values = process.secret_values().unwrap();
        assert_eq!(values["token"], "HOST_TOKEN-value");

        let process = host.spawn_agent(&agent("none", ""), here()).await.unwrap();
        assert!(process.secret_values().is_none());
    });
}

#[test]
fn an_agent_that_does_not_start_is_the_plugins_error() {
    local(async {
        let host = host().await;
        let options = SpawnAgentOptions {
            cwd: "\0".to_owned(),
            ..SpawnAgentOptions::default()
        };
        let error = host.spawn_agent(&agent("bad", ""), options).await.err().unwrap();
        assert!(error.message().contains("null bytes"), "{error}");
    });
}

#[test]
fn a_host_that_dies_with_a_process_running_leaves_its_exit_unknown() {
    local(async {
        let plugins = plugins().await;
        let host = PluginAgentHost::new(&plugins, &registered("box"));
        // It ends by itself once its input is gone with the plugin host.
        let process = host.spawn_agent(&agent("raw", ECHO), here()).await.unwrap();
        let AgentStdio { mut stdin, mut stdout } = process.stdio().unwrap().unwrap();
        let reading = host.fs();
        assert!(plugins.call("test.die", json!({}), None).await.is_err());
        let error = process.exited().await.unwrap_err();
        assert!(error.is(ErrorCode::Internal));
        assert_eq!(error.message(), "the plugin host has ended");
        assert_eq!(stdout.read(&mut [0; 1]).await.unwrap(), 0);
        assert!(stdin.write_all(b"x").await.is_err());
        assert_eq!(process.kill(Signal::KILL).unwrap_err().message(), error.message());
        assert_eq!(process.stderr_tail(), "the plugin host has ended");
        assert!(reading.exists("/").await.is_err());
        assert!(host.exec("exit 0", ExecOptions::default()).await.is_err());
        assert!(host.spawn_agent(&agent("raw", ECHO), here()).await.is_err());
        assert_eq!(host.join_path(&["a"]), "/\0no path: the plugin host has ended");
    });
}

#[test]
fn a_path_that_cannot_be_joined_is_one_that_no_file_system_takes() {
    local(async {
        let host = host().await;
        let path = host.join_path(&["/work", "never"]);
        assert_eq!(path, "/\0no path: no such drive");
        assert!(host.fs().read_file(&path).await.is_err());
        assert!(host.fs().mkdirp(&path).await.is_err());
        assert!(!host.fs().exists(&path).await.unwrap());
    });
}

#[test]
fn an_answer_of_the_wrong_kind_is_an_error_that_does_not_quote_it() {
    local(async {
        let plugins = plugins().await;
        let odd = PluginAgentHost::new(&plugins, &registered("odd"));
        let fs = odd.fs();
        let errors = [
            fs.read_file("/a").await.unwrap_err(),
            fs.read_file_bytes("/a", up_to(1)).await.unwrap_err(),
            fs.exists("/a").await.unwrap_err(),
            // As many answers as paths.
            fs.exists_many(&["/a".to_owned(), "/b".to_owned()]).await.unwrap_err(),
            odd.exec("exit 0", ExecOptions::default()).await.unwrap_err(),
            odd.exec_status().unwrap().exec_status("exit 0", 1).await.unwrap_err(),
            odd.spawn_agent(&agent("stay", STAY), here()).await.err().unwrap(),
        ];
        for error in errors {
            assert!(error.is(ErrorCode::Internal));
            assert!(error.message().contains("something else than it promises"), "{error}");
            assert!(!error.message().contains("s3cret"), "{error}");
        }
        assert!(odd.join_path(&["a"]).starts_with("/\0"));
        // Nobody owns the process whose description could not be read, so it does not go on.
        let all_gone = async {
            while plugins.call("test.allGone", json!({}), None).await.unwrap() != Some(json!(true)) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), all_gone).await.unwrap();
    });
}
