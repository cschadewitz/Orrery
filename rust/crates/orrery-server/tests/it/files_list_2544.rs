//! `files.list` (#2544, protocol 2.196, incubating flag `remote-files`), over real HTTP with real files
//! and real git repositories: a run in a worktree of its own and one in a plain folder, who is told
//! what, and that pages neither repeat nor lose a file. What git is asked, and how a host looks at a
//! path, is orrery-hosts' (`workspace_changes`, `workspace_look`). From
//! packages/daemon/test/files-list-2544.test.ts.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::operations::MOBILE_OPERATIONS;
use orrery_auth::principal::{Permission, RunScope};
use orrery_base::{ChildProcess, ErrorCode, Json, OrreryError, Result, SpawnOptions, json};
use orrery_contracts::agents::{
    AgentHost, HostFileSystem, WorkspaceChanges, WorkspaceChangesRequest, WorkspaceCopy, WorkspaceCopyRequest,
    WorkspaceLook, WorkspaceLookRequest, WorkspacePieces, WorkspaceReads,
};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::util::hash::sha256;
use orrery_delegation::delegated::{DelegatedWorkspacesOptions, delegated_workspaces};
use orrery_delegation::receipts::{DelegationBinding, DelegationReceipt, DelegationReceiptState, DelegationReceipts};
use orrery_delegation::remote_reach::ReachOptions;
use orrery_delegation::step_runs::{StepRun, StepRuns};
use orrery_engine::workspace::{GitWorktreeProvider, GitWorktreeProviderOptions};
use orrery_hosts::ssh_owned_helper_script::OWNED_FS_HELPER_BOOTSTRAP;
use orrery_hosts::{LocalFileSystem, SshHostOptions};
use orrery_js::buffer::{from_base64, to_base64url};
use orrery_js::json::{from_value, stringify};
use orrery_protocol::{FILES_LIST_RESULT_SCHEMA, PROTOCOL_VERSION};
use orrery_reads::files::WorkspaceFileOptions;
use orrery_reads::files::snapshots::{SnapshotOptions, Snapshots};
use orrery_run::workspace::WorkspaceProvider;
use orrery_store::{ExecutionInputs, ExecutionSensitivity, file_stores};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::files_workspace_2539::{reading_with, ssh_host};
use crate::security_harness::{Extra, Harness, Work, harness_with, issue_only};
use crate::support::run;

const SECRET: &str = "sëcret-hunter2-value";
const STEP: &str = "step-one";
const OTHER: &str = "step-two";
const OWN_FOLDER: &str = "Files that a command made or changed in a folder that a step had to itself are not listed.";

/// This machine's contained reads, with a copy that must never be asked for: a listing opens no file.
#[derive(Default)]
struct Watched {
    own: LocalFileSystem,
    /// How many paths each look was asked about.
    looks: RefCell<Vec<usize>>,
    /// The host does not answer.
    lost: Cell<bool>,
    /// The next look finds that the host serves no file.
    unable: Cell<bool>,
    /// How each folder git was asked about may be reached.
    scans: RefCell<Vec<bool>>,
    /// The host gives the first file a time that no date has.
    undated: Cell<bool>,
}

#[async_trait(?Send)]
impl WorkspaceReads for Watched {
    async fn copy(&self, _: &WorkspaceCopyRequest, _: &dyn WorkspacePieces) -> Result<WorkspaceCopy> {
        Err(OrreryError::plain("a listing copied a file"))
    }
    async fn look(&self, request: &WorkspaceLookRequest) -> Result<WorkspaceLook> {
        self.looks.borrow_mut().push(request.paths.len());
        if self.lost.get() {
            let message = format!("lost {}", request.root);
            return Err(OrreryError::new(ErrorCode::AgentTransport, message));
        }
        if self.unable.take() {
            let detail = "not here".to_owned();
            return Ok(WorkspaceLook::Unsupported { detail });
        }
        let mut look = self.own.workspace().unwrap().look(request).await?;
        if let WorkspaceLook::Looked { files } = &mut look
            && let Some(Some(first)) = files.first_mut()
            && self.undated.get()
        {
            first.changed_at = 9_000_000_000_000_000;
        }
        Ok(look)
    }
    async fn changes(
        &self,
        request: &WorkspaceChangesRequest,
        name: &dyn for<'n> Fn(Option<&'n str>),
    ) -> Result<WorkspaceChanges> {
        self.scans.borrow_mut().push(request.root_may_be_link);
        self.own.workspace().unwrap().changes(request, name).await
    }
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
    let ran = Command::new("git")
        .args(who)
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

/// A folder to work in, removed at the end.
struct Dir {
    root: PathBuf,
    _dir: TempDir,
}

impl Dir {
    fn new() -> Self {
        let dir = tempfile::Builder::new().prefix("orrery-files-list-").tempdir().unwrap();
        let made = Dir {
            root: fs::canonicalize(dir.path()).unwrap(),
            _dir: dir,
        };
        made.write("ws/src/main.ts", "export {};\n");
        made.write("ws/was-there.txt", "before the run");
        made
    }

    fn at(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    fn named(&self, path: &str) -> String {
        self.at(path).into_os_string().into_string().unwrap()
    }

    fn write(&self, path: &str, content: &str) {
        write(&self.at(path), content);
    }
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// What an agent reports of one tool call.
struct Tool<'a> {
    kind: &'a str,
    status: &'a str,
    step: &'a str,
}

const EDIT: Tool<'_> = Tool {
    kind: "edit",
    status: "completed",
    step: STEP,
};

/// A daemon whose runs work in `ws`.
struct Files {
    h: Harness,
    dir: Dir,
    host: Rc<Watched>,
    made: Cell<usize>,
    _flags: OnlyFeatures,
}

/// What is on record of a step that another daemon ran.
#[derive(Clone, Copy)]
enum Known {
    Run,
    Receipt,
}

/// How many pages, and what they held.
struct All {
    entries: Vec<Json>,
    pages: usize,
}

impl Files {
    /// Runs in a plain folder of this machine.
    async fn new() -> Self {
        Self::with_flags(&["remote-files"]).await
    }

    async fn with_flags(flags: &[&'static str]) -> Self {
        let host = Rc::<Watched>::default();
        let reads = reading_with(Some(host.clone()));
        Self::start(Dir::new(), flags, host, reads, None).await
    }

    /// Runs in a plain folder of an SSH host.
    async fn over_ssh(options: SshHostOptions) -> Self {
        Self::start(Dir::new(), &["remote-files"], Rc::default(), ssh_host(options), None).await
    }

    /// Each run without a work item in a git worktree of its own, as `workspace.isolateRoots` gives it.
    /// Also alice's.
    async fn in_worktrees() -> (Self, PathBuf) {
        let dir = Dir::new();
        dir.write("repo/kept.txt", "kept\n");
        dir.write("repo/edited.txt", "as it was\n");
        let renamed = "a text long enough to be found again after it was renamed\n";
        dir.write("repo/docs/old.md", renamed);
        dir.write("repo/.gitignore", "*.log\n");
        let repo = dir.at("repo");
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "one"]);
        let host = Rc::<Watched>::default();
        let reads = reading_with(Some(host.clone()));
        let provider = GitWorktreeProvider::new(GitWorktreeProviderOptions {
            worktree_root: Some(dir.named("trees")),
            isolate_roots: true,
            ..GitWorktreeProviderOptions::new(reads.clone(), dir.named("repo"))
        });
        let f = Self::start(dir, &["remote-files"], host, reads, Some(Rc::new(provider))).await;
        let state = f.h.orchestrator.get_state(&f.h.runs.alice).await.unwrap();
        let workspace = &state.run.workspace;
        let base = &workspace.root_provisioning.as_ref().unwrap().base_commit;
        assert_eq!(*base, git(&repo, &["rev-parse", "HEAD"]));
        let ws = PathBuf::from(&workspace.cwd);
        (f, ws)
    }

    async fn start(
        dir: Dir,
        flags: &[&'static str],
        host: Rc<Watched>,
        reads: Rc<dyn AgentHost>,
        provider: Option<Rc<dyn WorkspaceProvider>>,
    ) -> Self {
        let flags = only_features(flags);
        let keys = vec![dir.named("ws/deploy.key"), dir.named("ws/at/../key")];
        let files = WorkspaceFileOptions {
            refuse: vec![dir.named("ws/.orrery"), dir.named("ws/orrery.config.yaml")],
            // As when the configuration names two files with a key in them, one through a linked folder.
            named: Some(Rc::new(move || keys.clone())),
            copies: Rc::new(Snapshots::new(dir.named("copies"), SnapshotOptions::default())),
            delegated: Some(delegated_workspaces(DelegatedWorkspacesOptions {
                reach: ReachOptions {
                    remotes: Rc::new(Vec::new),
                    ready: Rc::new(|_| Err(OrreryError::plain("a listing asked another daemon"))),
                },
                receipts_dir: dir.named("delegations"),
                stall_ms: None,
                call_ms: None,
            })),
        };
        let extra = Extra {
            stores: Some(file_stores(&dir.named("store"), None, None).unwrap()),
            work: Work {
                cwd: Some(dir.named("ws")),
                hosts: vec![reads],
                provider,
                files: Some(files),
            },
            ..Extra::default()
        };
        Files {
            h: harness_with(extra).await,
            dir,
            host,
            made: Cell::default(),
            _flags: flags,
        }
    }

    // ------------------------------------------------------------ what is asked

    /// The envelope that answers `files.list` for alice's run, unless `params` name another.
    async fn ask(&self, token: &str, params: Json) -> Json {
        let mut all = json!({ "runId": self.h.runs.alice });
        for (name, param) in params.as_object().unwrap() {
            all[name] = param.clone();
        }
        self.h.rpc(token, "files.list", all).await
    }

    async fn list_for(&self, token: &str, params: Json) -> Json {
        let answer = self.ask(token, params).await;
        assert_eq!(answer.get("error"), None, "{answer}");
        FILES_LIST_RESULT_SCHEMA.parse(&answer["result"]).unwrap()
    }

    async fn list(&self, params: Json) -> Json {
        self.list_for(&self.h.tokens.alice, params).await
    }

    /// The first page, with nothing asked for, in short.
    async fn listed(&self) -> Vec<String> {
        shorts(&self.list(json!({})).await)
    }

    async fn failure(&self, token: &str, params: Json) -> Json {
        self.ask(token, params).await["error"].clone()
    }

    /// Every page to the last, with `between` before each but the first.
    async fn all(&self, limit: usize, between: impl AsyncFn(usize)) -> All {
        let mut all = All {
            entries: Vec::new(),
            pages: 0,
        };
        let mut params = json!({ "limit": limit });
        loop {
            let page = self.list(params.clone()).await;
            all.pages += 1;
            all.entries.extend(entries(&page).iter().cloned());
            let Some(next) = page.get("nextCursor") else {
                return all;
            };
            params["cursor"] = next.clone();
            between(all.pages).await;
        }
    }

    // ------------------------------------------------------------ what the run did

    fn next(&self) -> usize {
        self.made.set(self.made.get() + 1);
        self.made.get()
    }

    /// One tool call, from its start to its end.
    async fn tool_as(&self, Tool { kind, status, step }: Tool<'_>, paths: &[&Path]) {
        let call = format!("call-{}", self.next());
        let begun = json!({
            "kind": "tool_call", "toolCallId": call, "toolKind": kind, "status": "pending", "locations": paths,
        });
        let ended = json!({ "kind": "tool_call_update", "toolCallId": call, "status": status });
        for update in [begun, ended] {
            let payload = json!({ "stepRunId": step, "sessionId": "s", "update": update });
            self.h.append("agent.update", &self.h.runs.alice, payload).await;
        }
    }

    async fn tool(&self, paths: &[&Path]) {
        self.tool_as(EDIT, paths).await;
    }

    async fn deliver_as(&self, step: &str, name: &str, path: Option<&Path>) -> String {
        let version = self.next();
        let id = format!("art-{version}");
        let mut artifact = json!({
            "id": id,
            "kind": "report",
            "name": name,
            "mediaType": "text/markdown",
            "contentHash": sha256(&id),
            "size": id.len(),
            "version": version,
            "producedBy": { "runId": self.h.runs.alice, "stepRunId": step },
            "parents": [],
            "data": {},
            "createdAt": self.h.clock_now(),
        });
        if let Some(path) = path {
            artifact["path"] = json!(path);
        }
        let stored = from_value(artifact.clone()).unwrap();
        self.h
            .stores
            .artifacts
            .put(stored, id.clone().into_bytes())
            .await
            .unwrap();
        let payload = json!({ "stepRunId": step, "artifact": artifact });
        self.h.append("artifact.recorded", &self.h.runs.alice, payload).await;
        id
    }

    async fn deliver(&self, name: &str, path: Option<&Path>) -> String {
        self.deliver_as(STEP, name, path).await
    }

    async fn picture(&self, name: &str) {
        let media = json!([{
            "id": format!("media-{name}"), "mediaType": "image/png", "size": 3, "contentHash": sha256(name),
            "name": name,
        }]);
        let update = json!({ "kind": "agent_message_chunk", "text": "[image]", "media": media });
        let payload = json!({ "stepRunId": STEP, "sessionId": "s", "update": update });
        self.h.append("agent.update", &self.h.runs.alice, payload).await;
    }

    async fn session(&self, step: &str, cwd: &Path) {
        let payload = json!({
            "stepRunId": step, "sessionId": format!("s-{step}"), "agentId": "claude", "hostId": "local", "cwd": cwd,
        });
        self.h.append("agent.session.opened", &self.h.runs.alice, payload).await;
    }

    /// Two steps that the run has.
    async fn steps(&self) -> [String; 2] {
        let state = self.h.orchestrator.get_state(&self.h.runs.alice).await.unwrap();
        let steps: Vec<String> = state.steps.keys().cloned().collect();
        steps.try_into().unwrap()
    }

    /// Makes the step one that another daemon ran: by the run it became there, or only by what was asked of it.
    fn hand_over(&self, step: &str, known: Known) {
        let receipts = self.dir.named("delegations");
        let (run_id, step, profile) = (self.h.runs.alice.clone(), step.to_owned(), "box".to_owned());
        let (workspace_id, principal_id) = ("w".to_owned(), "alice".to_owned());
        if let Known::Run = known {
            let step = StepRun {
                parent_run_id: run_id,
                step_run_id: step,
                profile,
                remote_run_id: "r".to_owned(),
                workspace_id,
                principal_id,
            };
            return StepRuns::new(&receipts).record(&step).unwrap();
        }
        let binding = DelegationBinding {
            workspace_id,
            principal_id,
            credential_id: "c".to_owned(),
            workflow_id: "x".to_owned(),
            config_generation: "g".to_owned(),
            enrollment: "e".to_owned(),
            target: "t".to_owned(),
        };
        let (key, state) = ("k".to_owned(), DelegationReceiptState::Submitting);
        let receipt = DelegationReceipt::new(0, profile, binding, run_id, step, 0, key, state, String::new());
        DelegationReceipts::new(&receipts).create(receipt).unwrap();
    }

    async fn protect(&self, secret: &str) {
        let (execution, run_id) = (&self.h.stores.execution, &self.h.runs.alice);
        if execution.get_inputs(run_id).await.unwrap().is_some() {
            let more = json!({ "sensitiveNames": [], "secrets": [secret] });
            let more = from_value::<ExecutionSensitivity>(more).unwrap();
            return execution.add_sensitivity(run_id, more).await.unwrap();
        }
        let inputs = json!({
            "runId": run_id, "workflowId": "gated", "workflowVersion": "1", "vars": {}, "sensitiveNames": [],
            "secrets": [secret],
        });
        let inputs = from_value::<ExecutionInputs>(inputs).unwrap();
        execution.put_inputs(inputs).await.unwrap();
    }
}

fn entries(page: &Json) -> &[Json] {
    page["entries"].as_array().unwrap()
}

/// An entry in short: where it is, how it came to be listed, and the step where that is known.
fn short(entry: &Json) -> String {
    let text = |name: &str| entry[name].as_str();
    let dir = text("dir").map(|dir| format!("{dir}/")).unwrap_or_default();
    let by = text("stepRunId").map(|step| format!(" by {step}")).unwrap_or_default();
    format!("{} {dir}{}{by}", text("source").unwrap(), text("name").unwrap())
}

fn shorts(page: &Json) -> Vec<String> {
    entries(page).iter().map(short).collect()
}

fn incomplete(page: &Json) -> &str {
    page["incomplete"].as_str().unwrap_or_default()
}

#[test]
fn the_files_of_a_run_are_not_those_of_a_step_another_daemon_ran_that_named_none() {
    for known in [Known::Run, Known::Receipt] {
        run(async {
            let (f, ws) = Files::in_worktrees().await;
            let [local, there] = &f.steps().await;
            f.hand_over(there, known);
            write(&ws.join("edited.txt"), "changed here\n");
            write(&ws.join("out.md"), "brought back\n");
            f.deliver_as(there, "out", Some(&ws.join("out.md"))).await;
            let delivered = format!("artifact out.md by {there}");
            let why = "Files of a step that another daemon ran are not listed";
            let is_told = async || {
                let asked = || (f.host.looks.borrow().len(), f.host.scans.borrow().len());
                let before = asked();
                let theirs = f.list(json!({ "stepRunId": there })).await;
                assert_eq!(shorts(&theirs), [delivered.as_str()]);
                assert!(incomplete(&theirs).contains(why));
                assert_eq!(asked(), before);
                let whole = f.list(json!({})).await;
                assert_eq!(shorts(&whole), [delivered.as_str(), "changed edited.txt"]);
                assert!(incomplete(&whole).contains(why));
                let here = f.list(json!({ "stepRunId": local })).await;
                assert_eq!(shorts(&here), ["changed edited.txt"]);
                assert_eq!(incomplete(&here), "");
            };
            is_told().await;

            // What is on record cannot be read any more: that it was handed over is known all the same.
            let records = f.dir.at(match known {
                Known::Run => "delegations/steps",
                Known::Receipt => "delegations",
            });
            let records = fs::read_dir(records).unwrap().map(|entry| entry.unwrap().path());
            let records: Vec<PathBuf> = records
                .filter(|path| path.extension().is_some_and(|e| e == "json"))
                .collect();
            assert_eq!(records.len(), 1);
            fs::write(&records[0], "{").unwrap();
            is_told().await;

            // A file it delivered to a folder of its own does not hide the run's file of that name.
            f.session(there, &f.dir.at("apart")).await;
            f.deliver_as(there, "edited", Some(&f.dir.at("apart/edited.txt"))).await;
            assert!(f.listed().await.contains(&"changed edited.txt".to_owned()));
        });
    }
}

fn sources(page: &Json) -> Vec<&str> {
    let sources = entries(page).iter().map(|entry| entry["source"].as_str());
    sources.map(Option::unwrap).collect()
}

fn written(name: &str) -> String {
    format!("written {name} by {STEP}")
}

fn code(error: &Json) -> &str {
    error["code"].as_str().unwrap_or_default()
}

// ---------------------------------------------------------------- the files of a run in a git worktree

#[test]
fn of_a_worktree_are_what_its_tools_wrote_and_what_git_calls_changed_since_it_began_each_once_and_by_path() {
    run(async {
        let (f, ws) = Files::in_worktrees().await;
        assert_eq!(f.list(json!({})).await, json!({ "entries": [] }));
        // Written by a file tool, committed by a command, made by a command, renamed, ignored, deleted.
        write(&ws.join("edited.txt"), "edited");
        f.tool(&[&ws.join("edited.txt")]).await;
        write(&ws.join("committed.txt"), "c");
        git(&ws, &["mv", "docs/old.md", "docs/new.md"]);
        git(&ws, &["add", "-A"]);
        git(&ws, &["commit", "-qm", "two"]);
        write(&ws.join("charts/one.png"), "not really a picture");
        write(&ws.join("ignored-by-git.log"), "i");
        f.tool(&[&ws.join("ignored-by-git.log")]).await;
        write(&ws.join("never-mentioned.log"), "n");
        fs::remove_file(ws.join("kept.txt")).unwrap();
        let page = f.list(json!({})).await;
        for absent in ["incomplete", "nextCursor", "withheld"] {
            assert_eq!(page.get(absent), None);
        }
        assert_eq!(
            shorts(&page),
            [
                "changed charts/one.png",
                "changed committed.txt",
                "changed docs/new.md",
                &written("edited.txt"),
                &written("ignored-by-git.log"),
            ]
        );
        let mut first = entries(&page)[0].clone();
        let at = first["at"].take();
        assert!(at.as_str().unwrap().starts_with("20"), "{at}");
        assert_eq!(
            first,
            json!({
                "ref": { "kind": "workspace", "runId": f.h.runs.alice, "path": "charts/one.png" },
                "name": "one.png",
                "dir": "charts",
                "mediaType": "image/png",
                "size": 20,
                "source": "changed",
                "at": null,
            })
        );
        // Another run's checkout has none of it.
        let bobs = f.list_for(&f.h.tokens.bob, json!({ "runId": f.h.runs.bob })).await;
        assert_eq!(bobs["entries"], json!([]));
    });
}

#[test]
fn of_a_worktree_do_not_have_what_a_link_leads_to_what_is_elsewhere_or_what_is_in_another_repository() {
    run(async {
        let (f, ws) = Files::in_worktrees().await;
        let outside = f.dir.at("outside.txt");
        write(&outside, "SECRET");
        symlink(&outside, ws.join("link.txt")).unwrap();
        symlink("edited.txt", ws.join("inner-link.txt")).unwrap();
        f.tool(&[&ws.join("link.txt"), &outside, Path::new("/etc/passwd")])
            .await;
        write(&ws.join("inner/a.txt"), "a");
        git(&ws.join("inner"), &["init", "-q"]);
        let page = f.list(json!({})).await;
        assert_eq!(page["entries"], json!([]));
        let nested = "Files in submodules and in repositories inside the folder are not listed.";
        assert_eq!(incomplete(&page), nested);
    });
}

#[test]
fn of_a_worktree_are_what_the_tools_wrote_when_git_cannot_compare_and_the_answer_says_that_some_may_be_missing() {
    run(async {
        let (f, ws) = Files::in_worktrees().await;
        write(&ws.join("written.txt"), "w");
        f.tool(&[&ws.join("written.txt")]).await;
        fs::remove_file(ws.join(".git")).unwrap();
        let page = f.list(json!({})).await;
        assert_eq!(shorts(&page), [written("written.txt")]);
        let words = "Git could not compare the folder with the commit the run began at";
        assert!(incomplete(&page).starts_with(words), "{page}");
        fs::rename(&ws, f.dir.at("away")).unwrap();
        let page = f.list(json!({})).await;
        assert!(incomplete(&page).contains("not there any more"), "{page}");
        assert_eq!(page["entries"], json!([]));
    });
}

#[test]
fn of_a_worktree_come_a_page_at_a_time_when_there_are_10_000_each_once_without_holding_up_the_daemon() {
    run(async {
        let (f, ws) = Files::in_worktrees().await;
        let mut expected = BTreeSet::new();
        for folder in 0..50 {
            fs::create_dir_all(ws.join(format!("d{folder}"))).unwrap();
            for n in 0..200 {
                let name = format!("d{folder}/file-{n}.txt");
                fs::write(ws.join(&name), "x").unwrap();
                expected.insert(name);
            }
        }
        // How long the daemon, which is on this thread, did nothing else.
        let longest = Rc::new(Cell::new(Duration::ZERO));
        let ticking = tokio::task::spawn_local({
            let longest = longest.clone();
            async move {
                let step = Duration::from_millis(5);
                loop {
                    let began = tokio::time::Instant::now();
                    tokio::time::sleep(step).await;
                    longest.set(longest.get().max(began.elapsed() - step));
                }
            }
        });
        let all = f.all(200, async |_| {}).await;
        ticking.abort();
        let paths: Vec<&str> = all
            .entries
            .iter()
            .map(|entry| entry["ref"]["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths.len(), 10_000);
        // Each once, and in order.
        assert!(paths.iter().copied().eq(expected.iter().map(String::as_str)));
        assert!(all.pages <= 51, "{} pages", all.pages);
        // No page looks at more files than it holds.
        assert!(f.host.looks.borrow().iter().all(|paths| *paths <= 201));
        // With room for a slow machine.
        assert!(longest.get() < Duration::from_millis(500), "{:?}", longest.get());
    });
}

// ---------------------------------------------------------------- the files of a run in a plain folder

const NO_START: &str = "No commit was recorded for where the run began";

#[test]
fn of_a_folder_are_those_its_file_tools_wrote_and_the_answer_says_that_others_may_be_missing() {
    run(async {
        let f = Files::new().await;
        f.dir.write("ws/src/new.ts", "n");
        f.tool(&[&f.dir.at("ws/src/new.ts")]).await;
        f.tool_as(Tool { step: OTHER, ..EDIT }, &[Path::new("src/main.ts")])
            .await;
        // A command made it: nothing knows.
        f.dir.write("ws/by-a-command.txt", "c");
        let page = f.list(json!({})).await;
        assert_eq!(
            shorts(&page),
            [format!("written src/main.ts by {OTHER}"), written("src/new.ts")]
        );
        assert!(incomplete(&page).contains(NO_START), "{page}");
        assert_eq!(page.get("withheld"), None);
        let named = json!({ "kind": "workspace", "runId": f.h.runs.alice, "path": "src/main.ts" });
        assert_eq!(entries(&page)[0]["ref"], named);
        // It is no listing of the folder, and nothing was opened or copied.
        let copies = fs::read_dir(f.dir.at("copies")).map_or(0, Iterator::count);
        assert_eq!(copies, 0);
    });
}

#[test]
fn of_a_folder_have_only_what_a_finished_call_of_a_kind_that_writes_named() {
    run(async {
        let f = Files::new().await;
        for name in ["a", "b", "c", "d", "e"] {
            f.dir.write(&format!("ws/{name}"), name);
        }
        let at = |name: &str| f.dir.at("ws").join(name);
        f.tool_as(Tool { kind: "create", ..EDIT }, &[&at("a")]).await;
        f.tool_as(Tool { kind: "read", ..EDIT }, &[&at("b")]).await;
        let status = |status| Tool { status, ..EDIT };
        f.tool_as(status("failed"), &[&at("c")]).await;
        f.tool_as(status("in_progress"), &[&at("d")]).await;
        f.tool(&[&at("gone")]).await;
        f.tool(&[&at("src"), &f.dir.at("ws")]).await;
        assert_eq!(f.listed().await, [written("a")]);
        // What came since is on the next listing.
        f.tool(&[&at("e")]).await;
        assert_eq!(f.listed().await, [written("a"), written("e")]);
    });
}

#[test]
fn of_a_folder_begin_with_what_was_delivered_and_returned_newest_first_and_have_a_delivered_file_once() {
    run(async {
        let f = Files::new().await;
        let (report, plan) = (f.dir.at("ws/src/report.md"), f.dir.at("ws/plan.md"));
        write(&report, "r");
        write(&plan, "p");
        f.tool(&[&report, &plan]).await;
        f.deliver("report", Some(&report)).await;
        f.picture("shot.png").await;
        f.deliver("plan", Some(&f.dir.at("ws/first-plan.md"))).await;
        let last = f.deliver("plan", Some(&plan)).await;
        f.deliver("elsewhere", Some(&f.dir.at("outside/note.md"))).await;
        let page = f.list(json!({})).await;
        assert_eq!(
            shorts(&page),
            [
                format!("artifact elsewhere.md by {STEP}"),
                format!("artifact plan.md by {STEP}"),
                format!("media shot.png by {STEP}"),
                format!("artifact src/report.md by {STEP}"),
            ]
        );
        let entries = entries(&page);
        assert_eq!(entries[1]["ref"], json!({ "kind": "artifact", "artifactId": last }));
        let shot = json!({ "kind": "media", "runId": f.h.runs.alice, "mediaId": "media-shot.png" });
        assert_eq!(entries[2]["ref"], shot);
    });
}

#[test]
fn of_a_folder_are_where_a_step_was_told_to_put_them_and_not_in_the_folder_of_its_attempt() {
    run(async {
        let f = Files::new().await;
        // As `plan_deliverables` places what a step hands in: under the run and the step, by the file.
        for step in [STEP, OTHER] {
            let attempt = format!("ws/out/.orrery-attempts/{}/{step}/plan.md", f.h.runs.alice);
            let attempt = f.dir.at(&attempt);
            write(&attempt, "p");
            f.tool_as(Tool { step, ..EDIT }, &[&attempt]).await;
            f.deliver_as(step, "plan", Some(&attempt)).await;
        }
        // The version before it was handed in as well: it is no other file of the folder.
        assert_eq!(f.listed().await, [format!("artifact out/plan.md by {OTHER}")]);
    });
}

#[test]
fn of_a_folder_have_a_file_once_that_was_reached_by_its_own_path_and_through_a_link() {
    run(async {
        let f = Files::new().await;
        symlink("src", f.dir.at("ws/linked")).unwrap();
        f.dir.write("ws/src/other.ts", "o");
        let paths = ["ws/linked/main.ts", "ws/src/main.ts", "ws/linked/other.ts"].map(|path| f.dir.at(path));
        f.tool(&paths.each_ref().map(PathBuf::as_path)).await;
        let page = f.list(json!({})).await;
        let named = entries(&page).iter().map(|entry| entry["ref"].clone());
        let expected = ["src/other.ts", "src/main.ts"]
            .map(|path| json!({ "kind": "workspace", "runId": f.h.runs.alice, "path": path }));
        assert_eq!(named.collect::<Vec<Json>>(), expected);
    });
}

#[test]
fn of_a_folder_leave_out_orrerys_own_files_without_a_word_and_names_that_cannot_be_sent_with_one() {
    run(async {
        let f = Files::new().await;
        let ws = f.dir.at("ws");
        fs::create_dir_all(ws.join("src/inner")).unwrap();
        symlink("src/inner", ws.join("at")).unwrap();
        let refused = [".orrery/log", "orrery.config.yaml", "deploy.key", "src/key"].map(|path| ws.join(path));
        for path in &refused {
            write(path, "SECRET");
        }
        write(&ws.join("ok.txt"), "ok");
        let ok = ws.join("ok.txt");
        f.tool(&[&refused[0], &refused[1], &refused[2], &refused[3], &ok]).await;
        let before = f.list(json!({})).await;
        assert_eq!(shorts(&before), [written("ok.txt")]);
        assert!(!incomplete(&before).contains("names"), "{before}");

        f.protect(SECRET).await;
        let hidden = [ws.join("two\nlines.txt"), ws.join(format!("{SECRET}.txt"))];
        for path in &hidden {
            write(path, "");
        }
        f.tool(&[&hidden[0], &hidden[1]]).await;
        let answer = f.ask(&f.h.tokens.alice, json!({ "limit": 1 })).await;
        let page = f.list(json!({})).await;
        assert_eq!(shorts(&page), [written("ok.txt")]);
        let words = "Some files are not listed because of what is in their names.";
        assert!(incomplete(&page).ends_with(words), "{page}");
        assert!(!stringify(&answer).contains("hunter2"), "{answer}");
    });
}

// ---------------------------------------------------------------- the files of one step

#[test]
fn of_a_step_in_a_folder_it_shares_are_its_own_and_what_git_calls_changed_without_what_another_step_wrote() {
    run(async {
        let (f, ws) = Files::in_worktrees().await;
        let [step, other] = &f.steps().await;
        for name in ["mine.txt", "theirs.txt", "their-report.md", "by-a-command.txt"] {
            write(&ws.join(name), name);
        }
        f.tool_as(Tool { step, ..EDIT }, &[&ws.join("mine.txt")]).await;
        f.tool_as(Tool { step: other, ..EDIT }, &[&ws.join("theirs.txt")]).await;
        f.deliver_as(other, "their report", Some(&ws.join("their-report.md")))
            .await;
        f.deliver_as(step, "my report", Some(&ws.join("my-report.md"))).await;
        assert_eq!(
            shorts(&f.list(json!({ "stepRunId": step })).await),
            [
                format!("artifact my report.md by {step}"),
                // Nothing says which step the command was of.
                "changed by-a-command.txt".to_owned(),
                format!("written mine.txt by {step}"),
            ]
        );
        let nobodys = f.list(json!({ "stepRunId": "no-such-step" })).await;
        assert_eq!(nobodys["entries"], json!([]));
    });
}

#[test]
fn of_a_step_in_a_folder_it_had_to_itself_are_named_through_the_step_on_its_list_and_on_the_runs() {
    run(async {
        let (f, ws) = Files::in_worktrees().await;
        let [step, other] = &f.steps().await;
        let (forked, in_the_run) = (f.dir.at("fork/forked.txt"), ws.join("in-the-run.txt"));
        write(&forked, "f");
        write(&in_the_run, "r");
        f.session(step, &f.dir.at("fork")).await;
        f.tool_as(Tool { step, ..EDIT }, &[&forked, &in_the_run]).await;
        f.tool_as(Tool { step: other, ..EDIT }, &[&ws.join("theirs.txt")]).await;
        let named = json!({ "kind": "workspace", "runId": f.h.runs.alice, "stepRunId": step, "path": "forked.txt" });
        for params in [json!({}), json!({ "stepRunId": step })] {
            let page = f.list(params).await;
            assert_eq!(
                shorts(&page),
                [
                    format!("written in-the-run.txt by {step}"),
                    format!("written forked.txt by {step}")
                ]
            );
            assert_eq!(entries(&page)[1]["ref"], named);
            assert_eq!(incomplete(&page), OWN_FOLDER);
        }
    });
}

// ---------------------------------------------------------------- a caller of `files.list`

#[test]
fn a_caller_without_the_rights_to_a_workspace_sees_artifacts_and_pictures_only_and_is_told_the_rest_is_withheld() {
    run(async {
        let f = Files::new().await;
        f.dir.write("ws/written.txt", "w");
        f.tool(&[&f.dir.at("ws/written.txt")]).await;
        f.deliver("report", None).await;
        f.picture("shot.png").await;
        let permissions = [Permission::RunsRead, Permission::ArtifactsRead];
        let narrow = issue_only(&f.h.credentials, "alice", &permissions, RunScope::Owned).await;
        let token = &narrow.token;
        let answer = f.list_for(token, json!({})).await;
        assert_eq!(sources(&answer), ["media", "artifact"]);
        assert_eq!(answer["withheld"], json!(true));
        assert_eq!(answer.get("incomplete"), None);
        assert!(!stringify(&answer).contains("written.txt"), "{answer}");
        assert_eq!(*f.host.looks.borrow(), [0_usize; 0]);
        // On every page, and with the rights the file is there.
        let first = f.list_for(token, json!({ "limit": 1 })).await;
        assert_eq!(first["withheld"], json!(true));
        assert!(first["nextCursor"].is_string());
        assert_eq!(sources(&f.list(json!({})).await), ["media", "artifact", "written"]);
        // A cursor of a caller with the rights gives one without them nothing more.
        let cursor = f.list(json!({ "limit": 2 })).await["nextCursor"].clone();
        assert!(cursor.is_string());
        let rest = f.list_for(token, json!({ "cursor": cursor })).await;
        assert_eq!(rest, json!({ "entries": [], "withheld": true }));
    });
}

#[test]
fn a_caller_needs_artifacts_read_and_hears_of_a_run_it_may_not_see_what_it_hears_of_one_that_is_not_there() {
    run(async {
        let f = Files::new().await;
        assert_eq!(
            code(&f.failure(&f.h.tokens.runs_only, json!({})).await),
            "AUTH_FORBIDDEN"
        );
        let bobs = &f.h.runs.bob;
        let hidden = f.failure(&f.h.tokens.alice, json!({ "runId": bobs })).await;
        let nowhere = f
            .failure(&f.h.tokens.alice, json!({ "runId": "run-that-is-not" }))
            .await;
        let mut expected = nowhere.clone();
        let message = nowhere["message"].as_str().unwrap();
        expected["message"] = json!(message.replace("run-that-is-not", bobs));
        expected["details"] = json!({ "runId": bobs });
        assert_eq!(hidden, expected);
        assert_eq!(code(&hidden), "RUN_NOT_FOUND");
        for run_id in ["../store", "a/b", ".."] {
            let refused = f.failure(&f.h.tokens.owner, json!({ "runId": run_id })).await;
            assert_eq!(code(&refused), "RUN_NOT_FOUND");
        }
    });
}

#[test]
fn a_caller_is_written_to_the_audit_log_once_a_minute_for_each_run_with_no_name_of_a_file() {
    run(async {
        let f = Files::new().await;
        f.dir.write("ws/named-in-no-log.txt", "w");
        f.tool(&[&f.dir.at("ws/named-in-no-log.txt")]).await;
        let listings = || {
            let mut records = f.h.audited();
            records.retain(|record| record["operation"] == "files.list");
            records
        };
        for _ in 0..3 {
            f.all(1, async |_| {}).await;
        }
        let (alices, bobs) = (&f.h.runs.alice, &f.h.runs.bob);
        assert_eq!(listings().len(), 1);
        assert_includes(
            &listings()[0],
            json!({ "event": "operation", "outcome": "succeeded", "target": { "runId": alices } }),
        );
        f.list_for(&f.h.tokens.owner, json!({})).await;
        f.list_for(&f.h.tokens.owner, json!({ "runId": bobs })).await;
        let who = |record: &Json| json!([record["actor"]["principal"], record["target"]["runId"]]);
        let told: Vec<Json> = listings().iter().map(who).collect();
        assert_eq!(
            told,
            [
                json!(["alice", alices]),
                json!(["owner", alices]),
                json!(["owner", bobs])
            ]
        );
        let log = stringify(&Json::Array(f.h.audited()));
        assert!(!log.contains("named-in-no-log"), "{log}");
        // Every refusal is, as of any method.
        for _ in 0..2 {
            f.failure(&f.h.tokens.alice, json!({ "runId": bobs })).await;
        }
        let denied = listings()
            .iter()
            .filter(|record| record["event"] == "authz.denied")
            .count();
        assert_eq!(denied, 2);
    });
}

#[test]
fn a_caller_is_no_phone_and_no_dashboard_page_and_without_the_flag_nobody() {
    let answers = async |f: &Files| {
        let hello = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
        let answer = f.h.rpc(&f.h.tokens.alice, "hello", hello).await;
        let methods = answer["result"]["methods"].as_array().unwrap();
        methods.iter().any(|method| method == "files.list")
    };
    assert!(MOBILE_OPERATIONS.iter().all(|(name, _)| *name != "files.list"));
    run(async {
        assert!(answers(&Files::new().await).await);
    });
    run(async {
        let f = Files::with_flags(&[]).await;
        assert!(!answers(&f).await);
        assert_eq!(code(&f.failure(&f.h.tokens.alice, json!({})).await), "PROTOCOL_METHOD");
    });
}

// ---------------------------------------------------------------- the pages of `files.list`

#[test]
fn the_pages_neither_repeat_nor_lose_a_file_that_did_not_change_while_others_came_went_and_were_delivered() {
    run(async {
        let (f, ws) = Files::in_worktrees().await;
        let stay: Vec<String> = (0..30).map(|n| format!("stays-{n:02}.txt")).collect();
        for name in &stay {
            write(&ws.join(name), name);
        }
        let by_a_tool: Vec<PathBuf> = stay.iter().step_by(3).map(|name| ws.join(name)).collect();
        f.tool(&by_a_tool.iter().map(PathBuf::as_path).collect::<Vec<&Path>>())
            .await;
        for n in 0..5 {
            f.deliver(&format!("delivered {n}"), None).await;
        }
        let all = f
            .all(4, async |round| {
                write(&ws.join(format!("a-new-{round}.txt")), "");
                write(&ws.join(format!("z-new-{round}.txt")), "");
                let _ = fs::remove_file(ws.join(format!("a-new-{}.txt", round - 1)));
                f.deliver(&format!("delivered later {round}"), None).await;
                // One that was not listed yet is delivered meanwhile: this listing goes on with it as it was.
                if round == 2 {
                    f.deliver("delivered later", Some(&ws.join("stays-29.txt"))).await;
                }
            })
            .await;
        let names: Vec<&str> = all
            .entries
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect();
        let with = |start: &str| -> Vec<&str> {
            let names = names.iter().copied();
            names.filter(|name| name.starts_with(start)).collect()
        };
        assert_eq!(with("stays-"), stay);
        let delivered = [4, 3, 2, 1, 0].map(|n| format!("delivered {n}.md"));
        assert_eq!(with("delivered"), delivered);
        assert_eq!(names.iter().collect::<HashSet<_>>().len(), names.len());
    });
}

/// A run whose tools wrote `names`.
async fn with_written(names: &[&str]) -> Files {
    let f = Files::new().await;
    let paths: Vec<PathBuf> = names.iter().map(|name| f.dir.at("ws").join(name)).collect();
    for (path, name) in paths.iter().zip(names) {
        write(path, name);
    }
    f.tool(&paths.iter().map(PathBuf::as_path).collect::<Vec<&Path>>())
        .await;
    f
}

#[test]
fn the_pages_stop_at_the_next_one_when_the_credential_is_revoked_in_between() {
    run(async {
        let f = with_written(&["a.txt", "b.txt"]).await;
        let cursor = f.list(json!({ "limit": 1 })).await["nextCursor"].clone();
        assert!(cursor.is_string());
        f.h.credentials.revoke(&f.h.ids.alice).await.unwrap();
        let refused = f.failure(&f.h.tokens.alice, json!({ "cursor": cursor })).await;
        assert_eq!(code(&refused), "AUTH_INVALID");
    });
}

#[test]
fn the_pages_go_on_only_from_a_cursor_this_daemon_gave_for_the_same_run_and_step() {
    run(async {
        let f = with_written(&["a.txt", "b.txt"]).await;
        f.dir.write(&format!("ws/{SECRET}.txt"), SECRET);
        let first = f.list(json!({ "limit": 1 })).await;
        let cursor = first["nextCursor"].as_str().unwrap();
        assert_eq!(shorts(&f.list(json!({ "cursor": cursor })).await), [written("b.txt")]);
        // It holds the name of the last file looked at, and says nothing of it.
        let bytes = from_base64(cursor);
        assert!(!String::from_utf8_lossy(&bytes).contains("a.txt"));
        let mut broken = bytes;
        *broken.last_mut().unwrap() ^= 1;
        let [step, _] = &f.steps().await;
        for params in [
            json!({ "cursor": cursor, "stepRunId": step }),
            json!({ "cursor": to_base64url(&broken) }),
            json!({ "cursor": "eyJ1cFRvIjoxfQ" }),
            json!({ "cursor": "x" }),
            json!({ "cursor": &cursor[..12] }),
        ] {
            assert_eq!(code(&f.failure(&f.h.tokens.alice, params).await), "PROTOCOL_MESSAGE");
        }
        let bobs = json!({ "runId": f.h.runs.bob, "cursor": cursor });
        assert_eq!(code(&f.failure(&f.h.tokens.owner, bobs).await), "PROTOCOL_MESSAGE");
    });
}

#[test]
fn the_pages_hold_at_most_200_entries() {
    run(async {
        let f = Files::new().await;
        let refused = f.failure(&f.h.tokens.alice, json!({ "limit": 201 })).await;
        assert_eq!(code(&refused), "PROTOCOL_MESSAGE");
    });
}

// ---------------------------------------------------------------- the host of a run

#[test]
fn the_host_of_a_run_may_be_an_ssh_host_with_the_same_answer() {
    run(async {
        let args = ["-I", "-u", "-c", OWNED_FS_HELPER_BOOTSTRAP];
        let open = move || ChildProcess::spawn("python3", &args, &SpawnOptions::default());
        let f = Files::over_ssh(SshHostOptions {
            sftp: false,
            open_owned_helper: Some(Rc::new(open)),
            ..SshHostOptions::default()
        })
        .await;
        symlink("/etc/passwd", f.dir.at("ws/out")).unwrap();
        fs::create_dir(f.dir.at("ws/src/inner")).unwrap();
        symlink("src/inner", f.dir.at("ws/at")).unwrap();
        f.dir.write("ws/src/key", "SECRET");
        let paths = ["ws/src/main.ts", "ws/out", "ws/nothing", "ws/src/key"].map(|path| f.dir.at(path));
        f.tool(&paths.each_ref().map(PathBuf::as_path)).await;
        let page = f.list(json!({})).await;
        assert_eq!(shorts(&page), [written("src/main.ts")]);
        let entry = &entries(&page)[0];
        let stat =
            f.h.rpc(&f.h.tokens.alice, "files.stat", json!({ "ref": entry["ref"] }))
                .await;
        assert_eq!(stat["result"]["file"]["size"], entry["size"], "{stat}");
        assert!(entry["size"].is_number());
    });
}

#[test]
fn the_host_of_a_run_that_serves_no_file_of_a_workspace_has_none_on_the_list_and_the_answer_says_so() {
    run(async {
        let f = Files::over_ssh(SshHostOptions {
            owned_helper: false,
            ..SshHostOptions::default()
        })
        .await;
        f.deliver("report", None).await;
        f.tool(&[&f.dir.at("ws/src/main.ts")]).await;
        let page = f.list(json!({})).await;
        assert_eq!(shorts(&page), [format!("artifact report.md by {STEP}")]);
        let words = "cannot look into the folder the run worked in";
        assert!(incomplete(&page).contains(words), "{page}");
    });
}

#[test]
fn the_host_of_a_run_is_asked_whether_it_serves_files_of_a_folder_before_git_is_run_there_also_when_no_tool_wrote_any()
{
    run(async {
        let (f, ws) = Files::in_worktrees().await;
        let none = async |why: &str| {
            f.host.scans.take();
            let page = f.list(json!({})).await;
            assert!(entries(&page).is_empty() && incomplete(&page).contains(why), "{page}");
            assert!(f.host.scans.take().is_empty());
        };
        let unsupported = "cannot look into the folder the run worked in";
        let gone = "The folder the run worked in is not there any more";
        // Nothing changed: an empty list that is whole.
        assert_eq!(f.list(json!({})).await, json!({ "entries": [] }));
        assert_eq!(f.host.scans.take(), [false]);
        f.host.unable.set(true);
        none(unsupported).await;
        // All that a tool wrote is filtered by name, and git has a file to name.
        write(&ws.join("made.txt"), "m");
        f.tool(&[&ws.join("a\nb.txt")]).await;
        f.host.unable.set(true);
        none(unsupported).await;
        assert_eq!(shorts(&f.list(json!({})).await), ["changed made.txt"]);
        // A link that took the folder's place, to another checkout with changes, and then nothing there.
        fs::rename(&ws, ws.with_extension("was")).unwrap();
        symlink(f.dir.at("repo"), &ws).unwrap();
        f.dir.write("repo/elsewhere.txt", "e");
        none(gone).await;
        fs::remove_file(&ws).unwrap();
        none(gone).await;
    });
}

#[test]
fn the_host_of_a_run_that_cannot_open_a_folder_takes_only_the_files_there_off_the_list_and_names_no_path() {
    run(async {
        let f = Files::new().await;
        let [step, other] = &f.steps().await;
        f.deliver_as(step, "report", None).await;
        let long = f.dir.at(&"n".repeat(300));
        f.tool_as(Tool { step, ..EDIT }, &[&f.dir.at("ws/src/main.ts")]).await;
        f.session(other, &long).await;
        f.tool_as(Tool { step: other, ..EDIT }, &[&long.join("a.txt")]).await;
        let page = f.list(json!({})).await;
        let expected = [
            format!("artifact report.md by {step}"),
            format!("written src/main.ts by {step}"),
        ];
        assert_eq!(shorts(&page), expected);
        let words = "A folder the run worked in could not be read";
        assert!(incomplete(&page).contains(words), "{page}");
        assert!(!incomplete(&page).contains(&f.dir.named("")), "{page}");
    });
}

#[test]
fn the_host_of_a_run_that_gives_a_time_no_date_has_lists_the_file_without_one() {
    run(async {
        let f = Files::new().await;
        f.tool(&[&f.dir.at("ws/src/main.ts"), &f.dir.at("ws/was-there.txt")])
            .await;
        f.host.undated.set(true);
        let page = f.list(json!({})).await;
        let told: Vec<_> = entries(&page)
            .iter()
            .map(|entry| (&entry["name"], entry.get("at").is_none()))
            .collect();
        assert_eq!(told, [(&json!("main.ts"), true), (&json!("was-there.txt"), false)]);
    });
}

#[test]
fn the_host_of_a_run_that_does_not_answer_takes_only_its_own_files_off_the_list() {
    run(async {
        let f = Files::new().await;
        f.deliver("report", None).await;
        f.tool(&[&f.dir.at("ws/src/main.ts")]).await;
        f.host.lost.set(true);
        let page = f.list(json!({})).await;
        assert_eq!(shorts(&page), [format!("artifact report.md by {STEP}")]);
        let words = "The host the run worked on did not answer";
        assert!(incomplete(&page).contains(words), "{page}");
        assert!(!incomplete(&page).contains(&f.dir.named("")), "{page}");
    });
}
