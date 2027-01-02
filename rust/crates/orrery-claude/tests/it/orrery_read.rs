//! Orrery's own read on the Claude Agent SDK route (#1142): with `claudeCode.read: orrery`, Claude's `Read` is
//! replaced by Orrery's in-process `read_file`, which Orrery decides by its policy and its people, records, and
//! performs itself, bound to the file it decided. From packages/agents/test/claude-sdk-orrery-read-1142.test.ts.
//!
//! The test plays Claude: it calls the tool as the adapter passes a call on, and the bridge's hook and ask as
//! Claude does before that.
//!
//! The case that a read takes at most its bound and one byte from the descriptor counts the bytes through spies
//! on Node's `FileHandle`. Here the kernel's own files stand in for one that grew: they say they are empty, and
//! one of them holds far more than could ever be read whole.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::os::unix::fs::symlink;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortSignal, ErrorCode, LocalBoxFuture, OrreryError, Promise, Result, json, silent_logger};
use orrery_claude::adapter::SdkMcpServer;
use orrery_claude::mcp_servers::check_claude_sdk_mcp_servers;
use orrery_claude::orrery_tools::{
    CLAUDE_ORRERY_READ, OrreryReadOptions, OrreryTools, claude_sdk_orrery_read_refusal, claude_sdk_orrery_server,
};
use orrery_claude::permission_bridge::ClaudeSdkPermissionBridge;
use orrery_codex::codex_app_server_orrery_tools::{ORRERY_READ_MAX_FILE_BYTES, numbered, read_refusals as refusals};
use orrery_contracts::agents::model::PermissionPolicy;
use orrery_contracts::agents::{
    AgentHost, BoundFs, BoundReadOptions, FsAuthorizationRecord, FsOperationOutcome, FsOutcomeRecorder, HostFileSystem,
    HostLayer, OwnedFsBinding, OwnedFsTooLarge, ProtectedPaths, ReadBytesOptions, RecordFsOperation, WriteBytesSource,
};
use orrery_guards::owned_fs_io::{bind_owned_fs, read_bound};
use orrery_hosts::local_host::LocalFileSystem;
use orrery_model::AGENT_SPEC_SCHEMA;
use orrery_testkit::until;
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::judging::{Seen, Turn, allow_but, loading};
use crate::mcp::local_host;
use crate::stand::{Stand, fails_as, stand};
use crate::support::{TempDir, run};

fn allow_all() -> PermissionPolicy {
    allow_but(json!([]))
}

fn reads(decision: &str) -> PermissionPolicy {
    allow_but(json!([{ "match": { "kind": "read" }, "decision": decision }]))
}

/// What a tool answered: its text, and whether that is a refusal.
type Answer = (String, bool);

fn refusal(text: &str) -> Answer {
    (text.to_owned(), true)
}

pub fn told(answer: &Value) -> Answer {
    let text = answer["content"][0]["text"].as_str().expect("a text");
    (text.to_owned(), answer.get("isError") == Some(&Value::Bool(true)))
}

/// Something of the test's own that runs at one point of a read.
type Meanwhile = Rc<dyn Fn() -> LocalBoxFuture<'static, ()>>;

/// Orrery's machine, whose bound reads take their time: `after` runs once the file is read.
struct SlowReads {
    host: Rc<dyn AgentHost>,
    after: Meanwhile,
}

struct SlowFs(Meanwhile);

impl HostLayer for SlowReads {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.host
    }

    fn fs(&self) -> Rc<dyn HostFileSystem> {
        Rc::new(SlowFs(self.after.clone()))
    }
}

#[async_trait(?Send)]
impl BoundFs for SlowFs {
    async fn read(&self, binding: &OwnedFsBinding, options: BoundReadOptions) -> Result<String> {
        let text = BoundFs::read(&LocalFileSystem, binding, options).await;
        (self.0)().await;
        text
    }
    async fn write(&self, binding: &OwnedFsBinding, content: &str) -> Result<()> {
        BoundFs::write(&LocalFileSystem, binding, content).await
    }
    async fn write_compatibility(&self, binding: &OwnedFsBinding, content: &str) -> Result<()> {
        LocalFileSystem.write_compatibility(binding, content).await
    }
}

#[async_trait(?Send)]
impl HostFileSystem for SlowFs {
    async fn read_file(&self, path: &str) -> Result<String> {
        LocalFileSystem.read_file(path).await
    }
    async fn read_file_bytes(&self, path: &str, options: ReadBytesOptions) -> Result<Vec<u8>> {
        LocalFileSystem.read_file_bytes(path, options).await
    }
    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        LocalFileSystem.write_file(path, content).await
    }
    async fn write_file_bytes(&self, path: &str, source: WriteBytesSource) -> Result<()> {
        LocalFileSystem.write_file_bytes(path, source).await
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        LocalFileSystem.exists(path).await
    }
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        LocalFileSystem.exists_many(paths).await
    }
    async fn mkdirp(&self, path: &str) -> Result<()> {
        LocalFileSystem.mkdirp(path).await
    }
    fn bound(&self) -> Option<&dyn BoundFs> {
        Some(self)
    }
}

/// A machine whose files cannot be bound to an identity.
struct Unbound(Rc<dyn AgentHost>);

struct UnboundFs;

impl HostLayer for Unbound {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.0
    }

    fn fs(&self) -> Rc<dyn HostFileSystem> {
        Rc::new(UnboundFs)
    }
}

#[async_trait(?Send)]
impl HostFileSystem for UnboundFs {
    async fn read_file(&self, path: &str) -> Result<String> {
        LocalFileSystem.read_file(path).await
    }
    async fn read_file_bytes(&self, path: &str, options: ReadBytesOptions) -> Result<Vec<u8>> {
        LocalFileSystem.read_file_bytes(path, options).await
    }
    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        LocalFileSystem.write_file(path, content).await
    }
    async fn write_file_bytes(&self, path: &str, source: WriteBytesSource) -> Result<()> {
        LocalFileSystem.write_file_bytes(path, source).await
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        LocalFileSystem.exists(path).await
    }
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        LocalFileSystem.exists_many(paths).await
    }
    async fn mkdirp(&self, path: &str) -> Result<()> {
        LocalFileSystem.mkdirp(path).await
    }
}

/// A recorder that hands each authorization to `authorized` and each outcome to `outcome`.
fn recorder(
    authorized: impl Fn(&FsAuthorizationRecord) + 'static,
    outcome: impl Fn(FsOperationOutcome) -> LocalBoxFuture<'static, ()> + 'static,
) -> RecordFsOperation {
    let outcome = Rc::new(outcome);
    Rc::new(move |record| {
        authorized(&record);
        let outcome = outcome.clone();
        Box::pin(async move {
            let recorded: FsOutcomeRecorder = Rc::new(move |result| {
                let said = outcome(result);
                Box::pin(async move {
                    said.await;
                    Ok(())
                })
            });
            Ok(recorded)
        })
    })
}

type Outcomes = Rc<RefCell<Vec<&'static str>>>;

/// A recorder that keeps the outcomes, after `authorized` ran.
fn keeping(outcomes: &Outcomes, authorized: impl Fn(&FsAuthorizationRecord) + 'static) -> RecordFsOperation {
    let into = outcomes.clone();
    recorder(authorized, move |outcome| {
        into.borrow_mut().push(outcome.as_str());
        Box::pin(async {})
    })
}

fn slowly(after: impl Fn() + 'static) -> LocalBoxFuture<'static, ()> {
    Box::pin(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        after();
    })
}

/// What can change while a read runs: the session's policy and its turn.
#[derive(Clone)]
struct Now {
    policy: Rc<RefCell<PermissionPolicy>>,
    turn: Rc<Turn>,
}

/// A session's read tool: its workspace holds `notes.txt` and Orrery's own `.orrery`, beside a directory it may
/// not read from.
struct Reading {
    dir: TempDir,
    outside: TempDir,
    bridge: Rc<ClaudeSdkPermissionBridge>,
    server: SdkMcpServer,
    seen: Rc<Seen>,
    now: Now,
    policy_reads: Rc<Cell<usize>>,
}

impl Reading {
    /// `answer` is what a person says to every ask; without one, nobody can be asked.
    fn new(policy: PermissionPolicy, answer: Option<&'static str>) -> Self {
        Self::with(policy, answer, |_, _| {})
    }

    fn allowed(change: impl FnOnce(&mut OrreryReadOptions, Now)) -> Self {
        Self::with(allow_all(), None, change)
    }

    fn with(
        policy: PermissionPolicy,
        answer: Option<&'static str>,
        change: impl FnOnce(&mut OrreryReadOptions, Now),
    ) -> Self {
        let (dir, outside) = (TempDir::new(), TempDir::new());
        dir.write("notes.txt", "one\ntwo\nthree\n");
        dir.write(".orrery/config.yaml", "orrery's own\n");
        outside.write("secret.txt", "outside\n");
        let protected = ProtectedPaths {
            no_access: vec![dir.join(".orrery")],
            ..ProtectedPaths::default()
        };
        let seen = Rc::new(Seen::default());
        let policy_reads = Rc::new(Cell::new(0));
        let now = Now {
            policy: Rc::new(RefCell::new(policy)),
            turn: Rc::default(),
        };
        let mut o = now.turn.bridge_in(dir.path());
        o.protected_paths = Some(protected.clone());
        o.orrery_tools = HashSet::from([CLAUDE_ORRERY_READ.to_owned()]);
        o.on_permission = seen.log();
        o.ask_permission = answer.and_then(|answer| seen.people(Some(answer)));
        let (load, count) = (loading(&now.policy), policy_reads.clone());
        o.load_policy = Some(Rc::new(move || {
            count.set(count.get() + 1);
            load()
        }));
        let bridge = ClaudeSdkPermissionBridge::new(o);
        let mut read = OrreryReadOptions {
            bridge: bridge.clone(),
            roots: vec![dir.path().to_owned()],
            protected_paths: Some(protected),
            host: local_host(),
            admitted: Promise::resolved(true),
            record_fs_operation: Some(keeping(&Rc::default(), |_| {})),
            on_refused: seen.log(),
            logger: silent_logger(),
        };
        change(&mut read, now.clone());
        let server = claude_sdk_orrery_server(OrreryTools {
            read: Some(read),
            ..OrreryTools::default()
        });
        Reading {
            dir,
            outside,
            bridge,
            server,
            seen,
            now,
            policy_reads,
        }
    }

    async fn read_with(&self, arguments: Value) -> Answer {
        let params = json!({
            "name": "read_file",
            "arguments": arguments,
            "_meta": { "claudecode/toolUseId": "toolu_1" },
        });
        told(&self.server.tools.call(params, AbortSignal::never()).await.unwrap())
    }

    async fn read(&self, path: &str) -> Answer {
        self.read_with(json!({ "file_path": path })).await
    }

    /// Claude's read of a file in the workspace.
    async fn read_own(&self, name: &str) -> Answer {
        self.read(&self.dir.join(name)).await
    }

    async fn hook(&self, tool_use: &str) -> Value {
        let input = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": CLAUDE_ORRERY_READ,
            "tool_input": {},
            "tool_use_id": tool_use,
            "cwd": self.dir.path(),
        });
        self.bridge.pre_tool_use(&input).await
    }
}

#[test]
fn it_is_served_in_process_as_orrery_with_reads_input_shape() {
    run(async {
        let reading = Reading::new(allow_all(), None);
        assert_eq!(reading.server.name, "orrery");
        let listed = reading.server.tools.list(None, AbortSignal::never()).await.unwrap();
        let tools = listed["tools"].as_array().unwrap();
        let names: Vec<&Value> = tools.iter().map(|tool| &tool["name"]).collect();
        assert_eq!(names, ["read_file"]);
        let properties = tools[0]["inputSchema"]["properties"].as_object().unwrap();
        let properties: Vec<&String> = properties.keys().collect();
        assert_eq!(properties, ["file_path", "offset", "limit"]);
    });
}

#[test]
fn it_reads_a_file_the_policy_allows_and_records_the_read_before_and_after() {
    run(async {
        let records: Rc<RefCell<Vec<String>>> = Rc::default();
        let (before, after) = (records.clone(), records.clone());
        let recorder = recorder(
            move |r| {
                let (access, io) = (r.access.as_str(), r.io.as_str());
                let line = format!("authorized {access} {} {io} {} {}", r.display, r.decision, r.turn_id);
                before.borrow_mut().push(line);
            },
            move |outcome| {
                after.borrow_mut().push(format!("outcome {}", outcome.as_str()));
                Box::pin(async {})
            },
        );
        let reading = Reading::allowed(|o, _| o.record_fs_operation = Some(recorder));
        let read = reading.read_own("notes.txt").await;
        assert_eq!(read, ("     1\tone\n     2\ttwo\n     3\tthree".to_owned(), false));
        let expected = ["authorized read notes.txt bound allow turn-1", "outcome completed"];
        assert_eq!(*records.borrow(), expected);
        assert_eq!(reading.seen.decisions(), ["fs:allow"]);
    });
}

#[test]
fn it_reads_part_of_a_file_by_offset_and_limit() {
    run(async {
        let reading = Reading::new(allow_all(), None);
        let part = json!({ "file_path": reading.dir.join("notes.txt"), "offset": 2, "limit": 1 });
        let (text, _) = reading.read_with(part).await;
        let expected = "     2\ttwo\n<system-reminder>Showing lines 2-2 of 3; read on with offset 3";
        assert!(text.starts_with(expected), "{text}");
    });
}

#[test]
fn it_refuses_orrerys_own_files_before_the_policy_is_read() {
    run(async {
        let reading = Reading::new(allow_all(), None);
        let read = reading.read_own(".orrery/config.yaml").await;
        assert_eq!(read, refusal(refusals::PROTECTED));
        assert_eq!(reading.policy_reads.get(), 0);
        assert_eq!(reading.seen.decisions(), ["fs:deny:protected"]);
    });
}

#[test]
fn it_refuses_a_path_outside_the_sessions_directories_written_or_through_a_link() {
    run(async {
        let reading = Reading::new(allow_all(), None);
        let secret = reading.outside.join("secret.txt");
        assert_eq!(reading.read(&secret).await, refusal(refusals::OUTSIDE));
        symlink(&secret, reading.dir.join("link.txt")).unwrap();
        assert_eq!(reading.read_own("link.txt").await, refusal(refusals::OUTSIDE_LINKED));
    });
}

#[test]
fn it_refuses_a_relative_path_a_directory_and_a_read_the_policy_denies() {
    run(async {
        let reading = Reading::new(reads("deny"), None);
        assert_eq!(reading.read("notes.txt").await.0, refusals::BAD_INPUT);
        let (text, refused) = reading.read_own("notes.txt").await;
        assert!(refused && text.contains("denies"), "{text}");
        assert!(reading.seen.decisions().contains(&"fs:deny".to_owned()));

        let allowed = Reading::new(allow_all(), None);
        assert_eq!(allowed.read(allowed.dir.path()).await.0, refusals::NOT_FILE);
    });
}

/// Paths that lead to different things: a file, a link out of the roots, a directory, nothing.
fn unlike_targets(reading: &Reading) -> [String; 4] {
    symlink(reading.outside.join("secret.txt"), reading.dir.join("out-link")).unwrap();
    std::fs::create_dir(reading.dir.join("sub")).unwrap();
    ["notes.txt", "out-link", "sub", "nothing-here"].map(|name| reading.dir.join(name))
}

#[test]
fn it_tells_a_refused_caller_nothing_about_what_a_path_leads_to() {
    run(async {
        let denied = Reading::new(reads("deny"), None);
        let targets = unlike_targets(&denied);
        let replies = futures_util::future::join_all(targets.iter().map(|path| denied.read(path))).await;
        let (text, refused) = &replies[0];
        assert!(*refused && text.contains("denies"), "{text}");
        assert_eq!(replies, vec![replies[0].clone(); 4]);
        assert_eq!(denied.seen.decisions(), ["fs:deny"; 4]);

        // A person who declines has the same said for each, too.
        let declined = Reading::new(reads("ask"), Some("reject"));
        let mut said = Vec::new();
        for path in unlike_targets(&declined) {
            said.push(declined.read(&path).await);
        }
        assert_eq!(said, vec![said[0].clone(); 4]);
        assert_eq!(declined.seen.asked().len(), 4);
    });
}

#[test]
fn it_hands_over_no_contents_when_the_turn_ends_during_a_slow_read_and_records_the_read() {
    run(async {
        let outcomes = Outcomes::default();
        let reading = Reading::allowed(|o, now| {
            o.record_fs_operation = Some(keeping(&outcomes, |_| {}));
            o.host = Rc::new(SlowReads {
                host: local_host(),
                after: Rc::new(move || {
                    let turn = now.turn.clone();
                    slowly(move || turn.end())
                }),
            });
        });
        assert_eq!(reading.read_own("notes.txt").await, refusal(refusals::WITHHELD));
        assert_eq!(*outcomes.borrow(), ["completed"]);
        assert_eq!(reading.seen.decisions(), ["fs:allow", "fs:withheld"]);
    });
}

#[test]
fn it_hands_over_no_contents_when_the_policy_denies_the_read_while_its_outcome_is_recorded() {
    run(async {
        let reading = Reading::allowed(|o, now| {
            let denies = move |outcome| {
                let policy = now.policy.clone();
                slowly(move || {
                    if outcome == FsOperationOutcome::Completed {
                        *policy.borrow_mut() = reads("deny");
                    }
                })
            };
            o.record_fs_operation = Some(recorder(|_| {}, denies));
        });
        let read = reading.read_own("notes.txt").await;
        assert_eq!(read, refusal(refusals::WITHHELD));
        assert!(!read.0.contains("one"));
    });
}

#[test]
fn it_asks_a_person_about_a_read_the_policy_asks_about_with_one_time_options() {
    run(async {
        let yes = Reading::new(reads("ask"), Some("allow"));
        let (_, refused) = yes.read_own("notes.txt").await;
        assert!(!refused);
        assert_eq!(yes.seen.asked(), [format!("Read {}", yes.dir.join("notes.txt"))]);
        assert_eq!(yes.seen.decisions(), ["fs:ask:allow_once"]);

        let no = Reading::new(reads("ask"), Some("reject"));
        let (text, refused) = no.read_own("notes.txt").await;
        assert!(refused && text.contains("declined"), "{text}");
    });
}

#[test]
fn it_refuses_an_asked_read_when_nobody_can_answer() {
    run(async {
        let reading = Reading::new(reads("ask"), None);
        let (_, refused) = reading.read_own("notes.txt").await;
        assert!(refused);
        assert_eq!(reading.seen.decisions(), ["fs:ask:no-answerer"]);
    });
}

#[test]
fn it_does_not_read_when_the_policy_denies_it_by_the_time_of_the_read() {
    run(async {
        let outcomes = Outcomes::default();
        let reading = Reading::allowed(|o, now| {
            // The policy changes while the authorization is being recorded.
            let denies = move |_: &FsAuthorizationRecord| *now.policy.borrow_mut() = reads("deny");
            o.record_fs_operation = Some(keeping(&outcomes, denies));
        });
        assert_eq!(reading.read_own("notes.txt").await, refusal(refusals::CHANGED));
        assert_eq!(*outcomes.borrow(), ["not-dispatched"]);
    });
}

#[test]
fn it_reads_nothing_without_a_recorder_before_any_io() {
    run(async {
        let reading = Reading::allowed(|o, _| o.record_fs_operation = None);
        assert_eq!(reading.read_own("notes.txt").await, refusal(refusals::UNRECORDED));
        assert!(reading.seen.decisions().contains(&"fs:unrecorded".to_owned()));
        assert!(reading.policy_reads.get() > 0);
    });
}

#[test]
fn it_refuses_the_read_when_its_authorization_cannot_be_recorded() {
    run(async {
        let store_down: RecordFsOperation =
            Rc::new(|_| Box::pin(async { Err(OrreryError::new(ErrorCode::Internal, "store down")) }));
        let reading = Reading::allowed(|o, _| o.record_fs_operation = Some(store_down));
        assert_eq!(reading.read_own("notes.txt").await.0, refusals::UNRECORDED);
    });
}

#[test]
fn it_reads_nothing_outside_a_live_turn_or_before_the_session_is_admitted() {
    run(async {
        let between = Reading::new(allow_all(), None);
        between.now.turn.end();
        assert_eq!(between.read_own("notes.txt").await.0, refusals::NO_TURN);

        let early = Reading::allowed(|o, _| o.admitted = Promise::resolved(false));
        let not_admitted = "Orrery did not read the file: the session was not admitted.";
        assert_eq!(early.read_own("notes.txt").await.0, not_admitted);
    });
}

#[test]
fn it_says_a_missing_file_does_not_exist_only_once_the_policy_allowed_reading_it() {
    run(async {
        let reading = Reading::new(allow_all(), None);
        assert_eq!(reading.read_own("gone.txt").await.0, refusals::MISSING);
    });
}

#[test]
fn claudes_use_of_orrerys_tool_passes_the_hook_and_the_ask_in_a_live_turn_only() {
    run(async {
        let reading = Reading::new(reads("deny"), None);
        assert_eq!(reading.hook("toolu_1").await, json!({}));
        let input = json!({ "file_path": reading.dir.join("notes.txt") });
        let context = json!({ "toolUseID": "toolu_1" });
        let asked = reading
            .bridge
            .can_use_tool(CLAUDE_ORRERY_READ, &input, &context, &AbortSignal::never())
            .await;
        assert_eq!(asked["behavior"], "allow");
        assert_eq!(asked.get("updatedPermissions"), None);
        reading.now.turn.end();
        let late = reading.hook("toolu_2").await;
        assert_eq!(late["hookSpecificOutput"]["permissionDecision"], "deny");
    });
}

/// The TypeScript suite has no such case: there, an empty id is left out by how the event is put together.
#[test]
fn it_logs_no_tool_call_for_a_use_claude_gave_no_id() {
    run(async {
        let reading = Reading::new(allow_all(), None);
        let (nothing, signal) = (json!({}), AbortSignal::never());
        reading
            .bridge
            .can_use_tool(CLAUDE_ORRERY_READ, &nothing, &nothing, &signal)
            .await;
        let [logged] = &reading.seen.infos()[..] else {
            panic!("not one decision");
        };
        assert_eq!((&*logged.decision, &logged.tool_call_id), ("orrery-tool", &None));
    });
}

#[test]
fn it_refuses_a_file_over_the_size_bound_without_reading_it_whole() {
    run(async {
        let outcomes = Outcomes::default();
        let reading = Reading::allowed(|o, _| o.record_fs_operation = Some(keeping(&outcomes, |_| {})));
        let big = std::fs::File::create(reading.dir.join("big.log")).unwrap();
        let bound = u64::try_from(ORRERY_READ_MAX_FILE_BYTES).unwrap();
        big.set_len(bound + 1).unwrap();
        assert_eq!(reading.read_own("big.log").await, refusal(refusals::TOO_LARGE));
        assert_eq!(*outcomes.borrow(), ["failed"]);
    });
}

/// What a bound read of `path` gives, or `None` for a file larger than the read takes.
async fn at_most(path: &str, max_bytes: usize) -> Option<String> {
    let binding = bind_owned_fs(path).expect("an ordinary file");
    let options = BoundReadOptions {
        max_bytes: Some(max_bytes.try_into().unwrap()),
        ..BoundReadOptions::default()
    };
    match read_bound(&binding, options).await {
        Ok(text) => Some(text),
        Err(error) if error.downcast_ref::<OwnedFsTooLarge>().is_some() => None,
        Err(error) => panic!("{error:?}"),
    }
}

#[test]
fn it_reads_at_most_the_bound_from_the_descriptor() {
    run(async {
        let dir = TempDir::new();
        let file = dir.write("grown.txt", &"x".repeat(64 * 1024));
        assert_eq!(at_most(&file, 1000).await, None);
        assert_eq!(at_most(&file, 64 * 1024).await.map(|text| text.len()), Some(64 * 1024));
    });
}

#[cfg(target_os = "linux")]
#[test]
fn it_reads_at_most_the_bound_and_one_byte_from_a_file_that_says_it_is_empty() {
    run(async {
        // As a file that grew after its size was taken: the size says nothing, only the reads find out.
        let version = std::fs::read_to_string("/proc/version").unwrap();
        assert_eq!(std::fs::metadata("/proc/version").unwrap().len(), 0);
        assert_eq!(at_most("/proc/version", version.len() - 1).await, None);
        assert_eq!(at_most("/proc/version", version.len()).await, Some(version));
        // It describes the whole address space, far more than fits in memory. The kernel gives it only in units
        // of eight bytes, which the bound and one byte have to add up to.
        assert_eq!(at_most("/proc/self/pagemap", 1023).await, None);
    });
}

#[test]
fn it_numbers_lines_as_claude_codes_read_does_and_cuts_long_ones() {
    assert!(numbered("", 1, 10).contains("empty"));
    assert!(numbered("a\n", 5, 10).contains("past its end"));
    let long = format!("{}\n", "x".repeat(2100));
    assert_eq!(numbered(&long, 1, 10), format!("     1\t{}…", "x".repeat(2000)));
}

#[test]
fn it_is_configured_only_on_the_claude_agent_sdk_route() {
    let sdk = json!({ "id": "c", "driver": "claude-agent-sdk", "claudeCode": { "read": "orrery" } });
    assert!(AGENT_SPEC_SCHEMA.accepts(&sdk));
    let acp = |read: &str| json!({ "id": "c", "command": "claude-agent-acp", "claudeCode": { "read": read } });
    let refused = AGENT_SPEC_SCHEMA.safe_parse(&acp("orrery")).unwrap_err();
    let why = "driver: claude-agent-sdk";
    assert!(
        refused.issues.iter().any(|issue| issue.message.contains(why)),
        "{refused:?}"
    );
    assert!(AGENT_SPEC_SCHEMA.accepts(&acp("native")));
}

#[test]
fn it_refuses_a_remote_claude_and_a_host_without_bound_reads_and_reserves_the_name_orrery() {
    let local = local_host();
    let unbound = Unbound(local.clone());
    let refusal = claude_sdk_orrery_read_refusal;
    assert!(refusal("a", None, Some(&*local), true).is_none());
    assert!(refusal("a", Some("box"), Some(&*local), true).is_some());
    let no_bound_reads = refusal("a", None, Some(&unbound), true).unwrap();
    assert!(no_bound_reads.is(ErrorCode::NotSupported), "{no_bound_reads:?}");
    let unrecorded = refusal("a", None, Some(&*local), false).unwrap();
    assert!(
        unrecorded.message().contains("no record of Orrery's file reads"),
        "{unrecorded:?}"
    );
    let reserved = check_claude_sdk_mcp_servers("a", ["orrery"]);
    fails_as(reserved, ErrorCode::ConfigInvalid, "named \"orrery\"");
}

const LOG: &str = "claude.log";

/// A whole session on Orrery's machine that records Orrery's reads, and what its Claude Code logged.
async fn session_log(s: &Stand, env: &[(&str, &str)], orrery_read: bool, once: &str) -> String {
    let log = s.dir.join(LOG);
    let env: Vec<(&str, &str)> = [("STAND_IN_LOG", log.as_str())].iter().chain(env).copied().collect();
    s.open_with(&env, |o| {
        o.host = Some(local_host());
        o.orrery_read = orrery_read;
        o.record_fs_operation = Some(keeping(&Rc::default(), |_| {}));
    })
    .await;
    until(|| !s.logged(LOG, once).is_empty()).await;
    std::fs::read_to_string(&log).unwrap()
}

/// Whether Claude Code was told to take its `Read` away.
fn takes_read_away(log: &str) -> bool {
    let after = |line: &str| {
        line.split_once("disallowedTools")
            .map(|(_, rest)| rest.contains("Read"))
    };
    log.lines().any(|line| after(line) == Some(true))
}

#[test]
fn a_session_takes_claude_codes_read_away_points_its_name_at_orrerys_read_and_serves_it() {
    stand(async |s| {
        let log = session_log(s, &[("STAND_IN_MCP_EARLY", "orrery")], true, "mcp").await;
        assert!(log.contains(r#""name":"read_file""#), "{log}");
        assert!(takes_read_away(&log), "{log}");
        assert!(log.contains(CLAUDE_ORRERY_READ), "{log}");
    });
}

#[test]
fn a_session_leaves_read_alone_without_it() {
    stand(async |s| {
        let log = session_log(s, &[], false, "argv").await;
        assert!(!log.contains(CLAUDE_ORRERY_READ), "{log}");
        assert!(!takes_read_away(&log), "{log}");
    });
}
