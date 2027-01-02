//! Hooks (#1943, experimental flag `hooks`; docs/hooks.md "The `mcp` and `orrery` handlers"): call one
//! tool of one stdio MCP server once, for an `mcp` hook. The caller has decided who the call is made
//! as and that the server may be used; this starts the server, calls the tool and ends the server.
//!
//! - **Start.** Inside a slot of the daemon's hook process limit, in a fresh owner-only scratch
//!   directory (never the workspace), with the short environment a command hook gets
//!   (`hook_environment`) plus the server's own `env`. No shell. Its stderr is not read. The directory
//!   and the environment are hygiene, not isolation: the server has the daemon account's full reach.
//! - **The binding.** `confirm` is asked synchronously right before the server starts and again right
//!   before `tools/call` is written, the last thing before the effect. Unless it is `true` nothing is
//!   called.
//! - **What was sent.** Every failure before `tools/call` is written is an [`HookMcpFailure::NotSent`]:
//!   the tool was not called. Any other failure means the server may have done the work.
//! - **The conversation.** Newline-delimited JSON-RPC: `initialize`, `notifications/initialized`, one
//!   `tools/call`. The client offers no capability; it answers `ping` and refuses every other request
//!   of the server's. A line that is not JSON-RPC is ignored; one over [`HOOK_MCP_LINE_BYTES`] ends
//!   the conversation (`over_bound` once the tool was called).
//! - **The end.** The answer is returned as soon as it is there. The server's stdin is then closed
//!   and, where it does not leave, it is sent SIGTERM and SIGKILL (its process group on POSIX);
//!   stopped by `signal`, it is killed at once. `on_started`'s promise resolves after that, and the slot
//!   is held until then. That end is best effort: unlike a command hook's containment it proves nothing
//!   about a process that left the group.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortSignal, Json, JsonObject, Promise, Signal, json, process_env};
use orrery_core::hooks::HookPathRules;
use orrery_js::json::{parse, stringify};
use orrery_model::HookEventName;
use orrery_sys::spawn::{ChildHandle, ChildStream, SpawnOptions, spawn};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{sleep, timeout};

use super::environment::{HookEnv, HookEnvironmentContext, hook_environment};
use super::scratch::{make_hook_scratch, remove_hook_scratch};
use super::slots::HookProcessSlots;

/// The longest line read from a server. An answer the hook accepts is far smaller (64 KiB).
pub const HOOK_MCP_LINE_BYTES: usize = 1024 * 1024;
/// How long a server has to leave after its stdin closes, and again after SIGTERM.
pub const HOOK_MCP_EXIT_GRACE: Duration = Duration::from_secs(2);
/// The MCP version Orrery opens a server with; the server answers with its own.
const PROTOCOL_VERSION: &str = "2025-06-18";
/// How long what a server wrote before it left is still read, when a child of its holds its output open.
const LAST_WORDS: Duration = Duration::from_millis(250);

/// Why there is no answer, by fixed text: never one of the server's own.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HookMcpFailure {
    /// The tool was not called: nothing past the server's start happened.
    #[error("{0}")]
    NotSent(&'static str),
    /// The server may have done the work.
    #[error("{0}")]
    Lost(&'static str),
}

pub struct HookMcpToolRequest {
    /// The server's program: an absolute path, as resolved when its use was decided.
    pub command: String,
    pub args: Vec<String>,
    /// The server's own `env`, every secret reference already read.
    pub env: HookEnv,
    pub tool: String,
    pub arguments: JsonObject,
    pub event: HookEventName,
    pub hook_id: String,
    pub delivery_id: String,
    pub run_id: Option<String>,
}

/// Who Orrery says it is when it opens a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookMcpClient {
    pub name: String,
    pub version: String,
}

pub struct HookMcpToolOptions {
    pub slots: HookProcessSlots,
    /// Synchronous: whether the call may still be made.
    pub confirm: Rc<dyn Fn() -> bool>,
    /// Ends the call (its deadline, the daemon stopping).
    pub signal: AbortSignal,
    pub client_info: HookMcpClient,
    /// Told once a server was started, with the promise of its end.
    pub on_started: Option<Box<dyn FnOnce(Promise<()>)>>,
    pub scratch_root: Option<String>,
    pub exit_grace: Option<Duration>,
}

/// What an MCP tool answered. The caller measures `content` and drops it.
#[derive(Debug, Clone, PartialEq)]
pub struct HookMcpAnswer {
    pub is_error: bool,
    pub content: Json,
    /// Reading stopped at an answer past the bound; `content` is not the answer.
    pub over_bound: bool,
}

type Answered = Result<HookMcpAnswer, HookMcpFailure>;

/// Call the tool once. Fails with [`HookMcpFailure::NotSent`] when it was not called.
pub async fn call_hook_mcp_tool(request: HookMcpToolRequest, options: HookMcpToolOptions) -> Answered {
    const NOT_STARTED: HookMcpFailure = HookMcpFailure::NotSent("the server could not be started");
    let Ok(slot) = options.slots.acquire(&options.signal, request.event).await else {
        return Err(HookMcpFailure::NotSent("stopped while waiting for a process slot"));
    };
    let root = options.scratch_root.unwrap_or_else(orrery_sys::os::tmpdir);
    let scratch = make_hook_scratch(&root).await.map_err(|_| NOT_STARTED)?;
    let started = || {
        let env = hook_environment(
            &process_env().into_iter().collect(),
            HookPathRules::default().flavour,
            &HookEnvironmentContext {
                event: request.event,
                hook_id: request.hook_id.clone(),
                delivery_id: request.delivery_id.clone(),
                run_id: request.run_id.clone(),
                step_run_id: None,
                workspace_dir: None,
                scratch: scratch.clone(),
            },
            &request.env,
        );
        let env = env.map_err(|_| NOT_STARTED)?;
        if options.signal.aborted() {
            return Err(HookMcpFailure::NotSent("stopped before the server started"));
        }
        if !(options.confirm)() {
            return Err(HookMcpFailure::NotSent("no longer allowed"));
        }
        let start = SpawnOptions {
            cwd: Some(PathBuf::from(&scratch)),
            env: Some(
                env.into_iter()
                    .map(|(name, value)| (name.into(), value.into()))
                    .collect(),
            ),
            stderr: ChildStream::Ignore,
            // A process group of its own, so that its end reaches what it started.
            detached: cfg!(unix),
            windows_hide: true,
            ..SpawnOptions::default()
        };
        spawn(&request.command, &request.args, start).map_err(|_| NOT_STARTED)
    };
    let mut child = match started() {
        Ok(child) => child,
        Err(failure) => {
            remove_hook_scratch(&scratch).await;
            return Err(failure);
        }
    };

    let (write, written) = unbounded_channel();
    let writer = orrery_base::spawn(write_lines(child.stdin.take(), written));
    let mut talk = Conversation {
        server: child.handle.clone(),
        write,
        tool: request.tool,
        arguments: Some(request.arguments),
        client_info: options.client_info,
        confirm: options.confirm,
        signal: options.signal.clone(),
        sent: false,
    };
    let (answer, answered) = Promise::with_resolver();
    let grace = options.exit_grace.unwrap_or(HOOK_MCP_EXIT_GRACE);
    let mut stdout = child.stdout.take();
    let ended = Promise::spawn(async move {
        let outcome = talk.hold(&mut stdout).await;
        let now = outcome.is_err() && options.signal.aborted();
        answered.resolve(outcome);
        // Its stdin ends with what is still to be written to it.
        drop(talk);
        // What it still says is read and dropped, so that nothing keeps it from leaving.
        tokio::select! {
            () = end(&child.handle, now, grace) => {}
            () = drain(stdout) => {}
        }
        writer.abort();
        remove_hook_scratch(&scratch).await;
        slot.release();
    });
    if let Some(on_started) = options.on_started {
        on_started(ended);
    }
    answer.await
}

/// Write each line in turn, then end the server's stdin. A server that reads no more is not an error.
async fn write_lines(stdin: Option<ChildStdin>, mut lines: UnboundedReceiver<String>) {
    let Some(mut stdin) = stdin else { return };
    while let Some(line) = lines.recv().await {
        if stdin.write_all(line.as_bytes()).await.is_err() {
            return;
        }
    }
}

/// Read `output` to its end, then wait for ever.
async fn drain(output: Option<impl AsyncRead + Unpin>) {
    if let Some(mut output) = output {
        let mut dropped = [0; 8192];
        while output.read(&mut dropped).await.is_ok_and(|read| read > 0) {}
    }
    std::future::pending().await
}

/// What one line of the server's leads to.
enum Taken {
    /// Read on.
    Nothing,
    Ended(Answered),
}

/// The one conversation with a started server.
struct Conversation {
    server: ChildHandle,
    write: UnboundedSender<String>,
    tool: String,
    /// The arguments, until they are sent.
    arguments: Option<JsonObject>,
    client_info: HookMcpClient,
    confirm: Rc<dyn Fn() -> bool>,
    signal: AbortSignal,
    /// Whether `tools/call` was written.
    sent: bool,
}

impl Conversation {
    async fn hold(&mut self, output: &mut Option<ChildStdout>) -> Answered {
        let exited = self.server.exited();
        // What the server wrote before it left is read first, to the end of its output. A child of the
        // server's may hold that open; the server itself is gone all the same.
        let mut gone = std::pin::pin!(async {
            exited.clone().await;
            sleep(LAST_WORDS).await;
        });
        let mut open = output.is_some();
        let mut chunk = vec![0; 64 * 1024];
        let mut waiting = Vec::new();
        let stopped = self.signal.clone();
        if stopped.aborted() {
            return self.lost("the call was stopped");
        }
        self.write(json!({
            "id": 0,
            "method": "initialize",
            "params": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": { "name": self.client_info.name, "version": self.client_info.version },
            },
        }));
        loop {
            let read = tokio::select! {
                biased;
                _ = stopped.wait() => return self.lost("the call was stopped"),
                read = read_some(output, &mut chunk), if open => read,
                _ = exited.clone(), if !open => return self.lost("the server ended"),
                () = &mut gone => return self.lost("the server ended"),
            };
            let Ok(read) = read else {
                return self.lost("the server's output failed");
            };
            open = read > 0;
            for part in chunk[..read].split_inclusive(|byte| *byte == b'\n') {
                let (text, whole) = part.strip_suffix(b"\n").map_or((part, false), |text| (text, true));
                waiting.extend_from_slice(text);
                if waiting.len() > HOOK_MCP_LINE_BYTES {
                    return if self.sent {
                        Ok(HookMcpAnswer {
                            is_error: false,
                            content: Json::Null,
                            over_bound: true,
                        })
                    } else {
                        self.lost("the server wrote a line over the bound")
                    };
                }
                if !whole {
                    break;
                }
                let message = parse(&String::from_utf8_lossy(&waiting));
                waiting.clear();
                if let Ok(Json::Object(message)) = message
                    && let Taken::Ended(answer) = self.take(message)
                {
                    return answer;
                }
            }
        }
    }

    fn lost(&self, why: &'static str) -> Answered {
        Err(if self.sent {
            HookMcpFailure::Lost(why)
        } else {
            HookMcpFailure::NotSent(why)
        })
    }

    fn write(&self, message: Json) {
        let mut line = JsonObject::from_iter([("jsonrpc".to_owned(), json!("2.0"))]);
        if let Json::Object(message) = message {
            line.extend(message);
        }
        // Nobody writes once the server is gone.
        _ = self.write.send(stringify(&Json::Object(line)) + "\n");
    }

    fn take(&mut self, mut message: JsonObject) -> Taken {
        let id = message.get("id").cloned();
        if message.get("method").is_some_and(Json::is_string) {
            // A request of the server's: Orrery offers it nothing but an answer to `ping`.
            if let Some(id) = id {
                self.write(if message["method"] == "ping" {
                    json!({ "id": id, "result": {} })
                } else {
                    json!({ "id": id, "error": { "code": -32601, "message": "not supported" } })
                });
            }
            return Taken::Nothing;
        }
        let answers = |number: f64| id.as_ref().and_then(Json::as_f64) == Some(number);
        let result = message.get_mut("result").map(Json::take).filter(Json::is_object);
        if !self.sent && answers(0.0) {
            if !result.is_some_and(|result| result["protocolVersion"].is_string()) {
                return Taken::Ended(self.lost("the server did not initialize"));
            }
            self.write(json!({ "method": "notifications/initialized" }));
            // The binding, synchronously, as the last thing before the effect.
            if self.signal.aborted() || !(self.confirm)() {
                return Taken::Ended(self.lost("no longer allowed"));
            }
            self.sent = true;
            let arguments = self.arguments.take().unwrap_or_default();
            self.write(json!({
                "id": 1,
                "method": "tools/call",
                "params": { "name": self.tool, "arguments": arguments },
            }));
        } else if self.sent && answers(1.0) {
            let answer = |is_error, content| {
                Taken::Ended(Ok(HookMcpAnswer {
                    is_error,
                    content,
                    over_bound: false,
                }))
            };
            // A protocol error is the tool's refusal: its text is never kept.
            if message.contains_key("error") {
                return answer(true, Json::Null);
            }
            return match result {
                Some(result) => answer(result["isError"] == true, result),
                None => Taken::Ended(self.lost("the server's answer was not valid")),
            };
        }
        Taken::Nothing
    }
}

async fn read_some(output: &mut Option<ChildStdout>, chunk: &mut [u8]) -> std::io::Result<usize> {
    match output {
        Some(output) => output.read(chunk).await,
        None => Ok(0),
    }
}

/// End the server, whose stdin is ending: SIGTERM, then SIGKILL; `now` goes straight to SIGKILL.
async fn end(server: &ChildHandle, now: bool, grace: Duration) {
    let kill = |signal: Signal| {
        let Some(signal) = signal.number() else { return };
        #[cfg(unix)]
        server.kill_group(signal);
        #[cfg(not(unix))]
        server.kill(signal);
    };
    let left = async || timeout(grace, server.exited()).await.is_ok();
    if now || !left().await {
        if !now {
            kill(Signal::TERM);
        }
        if now || !left().await {
            kill(Signal::KILL);
            left().await;
        }
    }
    // Whatever it started and left in its group.
    if cfg!(unix) {
        kill(Signal::KILL);
    }
}
