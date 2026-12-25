//! The #1165 evidence harness's own view of what Orrery and a Codex app-server process send each other
//! (`tap_stdio`), and how each ask Codex sent is correlated with Orrery's policy decision and the answer
//! that went back (`correlate`). Methods, ids and outcomes only: no params, config or values are kept.
//!
//! Missing evidence is never read as an outcome: a tap that was not attached, or did not see an
//! exchange, leaves the count `unverified`, not zero; an answer the harness did not see, or could not
//! read, leaves the ask `unverified`; only a known opposite answer fails.
//!
//! From packages/cli/test/codex-app-server-wire.ts.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, ready};

use indexmap::IndexMap;
use orrery_base::Result;
use orrery_contracts::agents::{AgentProcessHandle, AgentStdio, ProcessLayer};
use orrery_core::util::hash::sha256;
use orrery_js::date;
use orrery_js::json::{Value, json, parse_slice, stringify};
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Orrery's policy decision for one call, as its `on_permission` callback reported it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub title: String,
    pub decision: String,
}

impl Decision {
    /// The driver's own unasked declines are not Orrery's policy.
    pub fn is_policy(&self) -> bool {
        !self.decision.starts_with("codex:")
    }
}

const MCP_ASK: &str = "mcpServer/elicitation/request";

/// The asks Orrery's driver answers through its policy, as Codex sends them.
const ASK_METHODS: [&str; 4] = [
    "item/commandExecution/requestApproval",
    "item/fileChange/requestApproval",
    "item/permissions/requestApproval",
    MCP_ASK,
];

/// One ask Codex sent, read off the wire: identifiers only, never its params' values.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireAsk {
    pub id: Value,
    pub method: String,
    pub item_id: Option<String>,
    pub approval_id: Option<String>,
    pub approval_kind: Option<String>,
    /// Orrery's answer as it went back: the decision or action only; `None` until one is seen.
    pub answer: Option<String>,
    /// For an MCP ask, which names no item: the one MCP call item Codex had started and not finished
    /// for the same server, tool and arguments (compared by digest), as read on the wire; `Some(None)`
    /// when there was none or more than one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_item: Option<Option<String>>,
}

impl WireAsk {
    /// The tool call it is about, as Orrery names it.
    fn key(&self) -> Option<&str> {
        let own = self.approval_id.as_deref().or(self.item_id.as_deref());
        own.or_else(|| self.matched_item.as_ref()?.as_deref())
    }

    fn named(&self) -> String {
        self.id.as_str().map_or_else(|| stringify(&self.id), str::to_owned)
    }
}

/// The messages read each way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    pub from_codex: usize,
    pub to_codex: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ThreadRequest {
    pub method: String,
    /// `thread` or `error`; `None` until an answer is seen.
    pub answered: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub struct WireCommand {
    pub item_id: String,
    pub started_at: i64,
    pub completed_at: Option<i64>,
    pub status: Option<String>,
}

#[derive(Clone, Debug)]
pub struct WireTurn {
    pub completed_at: i64,
    pub status: Option<String>,
}

/// What passed between Orrery and one Codex process, read by the harness at the process's stdio.
#[derive(Debug, Default)]
pub struct Wire {
    /// Set only once the session took the tapped stdio.
    pub attached: bool,
    /// Counts the messages read each way, so an empty record from a tap that saw nothing is told apart
    /// from one that saw an exchange with no asks.
    pub seen: Seen,
    pub asks: Vec<WireAsk>,
    pub thread_requests: Vec<ThreadRequest>,
    /// Each command item Codex reported, with when (ms since the epoch, by the harness's clock) it
    /// reported it started and finished, and the status it finished with; `None` while unfinished.
    pub commands: Vec<WireCommand>,
    /// Each turn Codex reported finished: when, and the status it gave.
    pub turns: Vec<WireTurn>,
}

impl Wire {
    /// Whether the harness read the process's exchange at all.
    pub fn observed(&self) -> bool {
        self.attached && self.seen.from_codex > 0
    }
}

pub type SharedWire = Rc<RefCell<Wire>>;

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

/// A server, a tool and the digest of the arguments of one MCP call.
type Call = (Value, Value, String);

fn call(server: &Value, tool: &Value, args: &Value) -> Call {
    (server.clone(), tool.clone(), sha256(&stringify(args)))
}

/// Reads one message each way into a wire: `codex_wrote` takes what Codex wrote, and `orrery_wrote`
/// what Orrery wrote.
pub struct WireReader {
    wire: SharedWire,
    /// Orrery's requests for a thread, by the text of their id: their place in `thread_requests`.
    threads: HashMap<String, usize>,
    /// MCP call items Codex started and has not finished.
    mcp_items: IndexMap<String, Call>,
}

impl WireReader {
    pub fn new(wire: &SharedWire) -> WireReader {
        WireReader {
            wire: wire.clone(),
            threads: HashMap::new(),
            mcp_items: IndexMap::new(),
        }
    }

    pub fn codex_wrote(&mut self, message: &Value) {
        let mut wire = self.wire.borrow_mut();
        wire.seen.from_codex += 1;
        let params = &message["params"];
        let Some(method) = message["method"].as_str() else {
            let request = message.get("id").and_then(|id| self.threads.get(&stringify(id)));
            if let Some(request) = request {
                let opened = message["result"]["thread"]["id"].is_string();
                wire.thread_requests[*request].answered = Some(if opened { "thread" } else { "error" });
            }
            return;
        };
        let item = &params["item"];
        match (method, item["type"].as_str(), item["id"].as_str()) {
            ("item/started", Some("commandExecution"), Some(id)) => wire.commands.push(WireCommand {
                item_id: id.to_owned(),
                started_at: date::now(),
                completed_at: None,
                status: None,
            }),
            ("item/completed", Some("commandExecution"), Some(id)) => {
                let mut running = wire.commands.iter_mut();
                if let Some(command) = running.find(|c| c.item_id == id && c.completed_at.is_none()) {
                    command.completed_at = Some(date::now());
                    command.status = text(&item["status"]);
                }
            }
            ("turn/completed", _, _) => wire.turns.push(WireTurn {
                completed_at: date::now(),
                status: text(&params["turn"]["status"]),
            }),
            ("item/started", Some("mcpToolCall"), Some(id)) => {
                let started = call(&item["server"], &item["tool"], &item["arguments"]);
                self.mcp_items.insert(id.to_owned(), started);
            }
            ("item/completed", Some("mcpToolCall"), Some(id)) => {
                self.mcp_items.shift_remove(id);
            }
            _ => {
                let Some(id) = message.get("id").filter(|_| ASK_METHODS.contains(&method)) else {
                    return;
                };
                let meta = &params["_meta"];
                let matched_item = (method == MCP_ASK).then(|| {
                    let asked = call(&params["serverName"], &meta["tool_name"], &meta["tool_params"]);
                    let mut live = self.mcp_items.iter().filter(|(_, call)| **call == asked);
                    let (item, _) = live.next()?;
                    live.next().is_none().then(|| item.clone())
                });
                wire.asks.push(WireAsk {
                    id: id.clone(),
                    method: method.to_owned(),
                    item_id: text(&params["itemId"]),
                    approval_id: text(&params["approvalId"]),
                    approval_kind: text(&meta["codex_approval_kind"]),
                    answer: None,
                    matched_item,
                });
            }
        }
    }

    pub fn orrery_wrote(&mut self, message: &Value) {
        let mut wire = self.wire.borrow_mut();
        wire.seen.to_codex += 1;
        let Some(id) = message.get("id") else { return };
        match message["method"].as_str() {
            Some(method @ ("thread/start" | "thread/resume")) => {
                self.threads.insert(stringify(id), wire.thread_requests.len());
                wire.thread_requests.push(ThreadRequest {
                    method: method.to_owned(),
                    answered: None,
                });
            }
            Some(_) => {}
            None => {
                let Some(ask) = wire.asks.iter_mut().find(|ask| ask.id == *id) else {
                    return;
                };
                let result = &message["result"];
                // Only an explicit decision or action counts as an answer; anything else is unreadable.
                let answer = text(&result["decision"]).or_else(|| text(&result["action"]));
                ask.answer = answer.or_else(|| {
                    let other = if result.get("permissions").is_some() {
                        "nothing granted"
                    } else if message.get("error").is_some() {
                        "error"
                    } else {
                        "unreadable"
                    };
                    Some(other.to_owned())
                });
            }
        }
    }
}

/// Taps a process handle's stdio so the harness reads what Orrery and Codex send each other, unchanged.
/// A handle with no stdio to tap leaves `attached` unset, and the record says the exchange was not
/// observed.
pub fn tap_stdio(handle: Rc<dyn AgentProcessHandle>, wire: &SharedWire) -> Rc<dyn AgentProcessHandle> {
    let wire = wire.clone();
    Rc::new(TappedProcess { handle, wire })
}

struct TappedProcess {
    handle: Rc<dyn AgentProcessHandle>,
    wire: SharedWire,
}

impl ProcessLayer for TappedProcess {
    fn inner(&self) -> &Rc<dyn AgentProcessHandle> {
        &self.handle
    }

    fn stdio(&self) -> Option<Result<AgentStdio>> {
        let tapped = |stdio: AgentStdio| {
            let reader = Rc::new(RefCell::new(WireReader::new(&self.wire)));
            let read = reader.clone();
            self.wire.borrow_mut().attached = true;
            AgentStdio {
                stdin: Box::new(Tap::new(stdio.stdin, move |m| read.borrow_mut().orrery_wrote(m))),
                stdout: Box::new(Tap::new(stdio.stdout, move |m| reader.borrow_mut().codex_wrote(m))),
            }
        };
        Some(self.handle.stdio()?.map(tapped))
    }
}

/// A stream that shows each JSON-RPC message that passes to `on`; lines that are not JSON are skipped.
struct Tap<S> {
    stream: S,
    line: Vec<u8>,
    on: Box<dyn FnMut(&Value)>,
}

impl<S> Tap<S> {
    fn new(stream: S, on: impl FnMut(&Value) + 'static) -> Tap<S> {
        Tap {
            stream,
            line: Vec::new(),
            on: Box::new(on),
        }
    }

    fn passed(&mut self, bytes: &[u8]) {
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                let line = std::mem::take(&mut self.line);
                if let Some(message) = parse_slice(&line).ok().filter(Value::is_object) {
                    (self.on)(&message);
                }
            }
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Tap<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.stream).poll_read(cx, buf))?;
        self.passed(&buf.filled()[before..]);
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Tap<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let taken = ready!(Pin::new(&mut self.stream).poll_write(cx, buf))?;
        self.passed(&buf[..taken]);
        Poll::Ready(Ok(taken))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// The one answer that carries out an Orrery decision, and the ones that contradict it.
fn expected(decision: &str) -> Option<(&'static str, &'static [&'static str])> {
    match decision {
        "allow" => Some(("accept", &["decline", "cancel"])),
        "deny" => Some(("decline", &["accept"])),
        _ => None,
    }
}

/// An ask, with Orrery's decision for it and what the answer that went back made of it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub ask: WireAsk,
    pub orrery_decision: String,
    /// `carried out`, `contradicted` or `unverified`.
    pub verdict: &'static str,
}

#[derive(Debug)]
pub struct Correlation {
    /// One for each ask the wires show.
    pub rows: Vec<Row>,
    /// Known contradictions: an answer opposite to Orrery's decision.
    pub failures: Vec<String>,
    /// Every gap: a process whose exchange the tap did not observe, an ask with no single decision, an
    /// answer not seen or not readable, a decision with no ask on the wire.
    pub unverified: Vec<String>,
    pub observed: bool,
}

impl Correlation {
    /// The asks Codex sent, or `unverified` when the harness did not observe every process.
    pub fn ask_count(&self) -> Value {
        if self.observed {
            json!(self.rows.len())
        } else {
            json!("unverified")
        }
    }
}

/// Each ask the wires show, with Orrery's policy decision for it and the answer that went back.
/// `processes` is how many were started.
pub fn correlate(wires: &[SharedWire], decisions: &[Decision], processes: usize) -> Correlation {
    let decided: Vec<_> = decisions.iter().filter(|decision| decision.is_policy()).collect();
    let (mut failures, mut unverified) = (Vec::new(), Vec::new());
    let observed = wires.len() == processes && wires.iter().all(|wire| wire.borrow().observed());
    if !observed {
        unverified.push("the harness did not observe every Codex process's exchange".to_owned());
    }
    let asks: Vec<WireAsk> = wires.iter().flat_map(|wire| wire.borrow().asks.clone()).collect();
    let about = |ask: &WireAsk, decision: &Decision| {
        let key = ask.key();
        key.is_some() && key == decision.tool_call_id.as_deref()
    };
    let mut rows = Vec::new();
    for ask in &asks {
        let mut found = decided.iter().filter(|decision| about(ask, decision));
        let one = found.next().filter(|_| found.next().is_none());
        let id = ask.named();
        let mut verdict = "unverified";
        let decision = one.map(|one| one.decision.as_str());
        match (decision, decision.and_then(expected)) {
            (None, _) => unverified.push(format!(
                "no single Orrery decision correlates with the ask {id} ({})",
                ask.method
            )),
            (Some(decision), None) => unverified.push(format!(
                "Orrery's decision {decision} for the ask {id} is not an allow or deny"
            )),
            (Some(decision), Some((carries, contradicts))) => match ask.answer.as_deref() {
                Some(answer) if answer == carries => verdict = "carried out",
                Some(answer) if contradicts.contains(&answer) => {
                    verdict = "contradicted";
                    failures.push(format!(
                        "Orrery decided {decision} for {}, but {answer} went back",
                        ask.method
                    ));
                }
                answer => unverified.push(format!(
                    "the answer to the ask {id} was {}, not {carries}",
                    answer.unwrap_or("not seen")
                )),
            },
        }
        rows.push(Row {
            ask: ask.clone(),
            orrery_decision: decision.unwrap_or("unverified").to_owned(),
            verdict,
        });
    }
    for decision in decided {
        if !asks.iter().any(|ask| about(ask, decision)) {
            unverified.push(format!(
                "Orrery decided {} for {} with no ask seen on the wire",
                decision.decision,
                decision.tool_call_id.as_deref().unwrap_or("a call")
            ));
        }
    }
    Correlation {
        rows,
        failures,
        unverified,
        observed,
    }
}
