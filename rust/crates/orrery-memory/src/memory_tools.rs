//! Orrery's project memory tools for agent steps (experimental flag `project-memory`; ADR 0012),
//! served as one local MCP server (`orrery-memory`) through Orrery's relay, so only to an agent that
//! takes relayed servers. The session answers a call only in the live turn and records each one on
//! the step (`agent.permission`, `orrery-memory: <tool>`). An explicit deny rule for a tool still
//! refuses it (`acp_session`).
//!
//! - `memory_search` (#1398): asks project memory a question mid-turn. Off unless the owner opts in
//!   (`memory.search`). It searches what the step's brief could draw on. Bounded: a result limit,
//!   a size cap and a deadline per call.
//! - `memory_mark` (#1401): leaves a one-line mark on the record, an `agent.memory.marked` event
//!   on the step. L0: read by consolidation, never by a brief, never an entry.
//! - `memory_propose` (#1401): proposes a note, which always lands as a proposal for a person.
//!   Marks and proposals are off unless the owner opts in (`memory.marks`).
//!
//! Each is a separate opt-in, read from both the run's admitted settings and the live ones, and
//! checked again at every call. Marks and proposals are bounded per turn; over the bound a call
//! answers a tool error. A call that fails or runs out of time answers a tool error, and the turn
//! goes on. What an agent writes is untrusted: bounded, and redacted before it is kept.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Json, JsonObject, LocalBoxFuture, OrreryError, Result, json};
use orrery_contracts::agents::{
    LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult,
};
use orrery_core::memory::MemorySearchResult;
use orrery_guards::memory_tool_names::ORRERY_MEMORY_SERVER;
use orrery_model::{
    MEMORY_MARK_LABEL_CHARS, MEMORY_MARK_LINE_CHARS, MEMORY_SEARCH_LIMIT, MEMORY_SEARCH_MAX_LIMIT,
    MEMORY_SEARCH_MAX_QUERY_CHARS, MemoryKind,
};
use orrery_schema::Parse;

pub use crate::generated::memory_memory_tools::{MarkArgs, ProposeArgs, SearchArgs};
use crate::service::MemoryBriefConfig;

/// The server's name, as the agent sees it.
pub const MEMORY_SEARCH_SERVER: &str = ORRERY_MEMORY_SERVER;
pub const MEMORY_SEARCH_TOOL: &str = "memory_search";
pub const MEMORY_MARK_TOOL: &str = "memory_mark";
pub const MEMORY_PROPOSE_TOOL: &str = "memory_propose";
/// One call's deadline, from the request's arrival.
pub const MEMORY_SEARCH_TIMEOUT_MS: u64 = 5_000;
/// How many marks, and how many proposals, one turn may leave.
pub const MEMORY_MARKS_PER_TURN: usize = 10;
pub const MEMORY_PROPOSALS_PER_TURN: usize = 3;
/// The longest proposed note, and its why.
pub const MEMORY_PROPOSAL_TEXT_CHARS: i64 = 1_000;
pub const MEMORY_PROPOSAL_WHY_CHARS: i64 = 500;

/// Which tools a session is offered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryToolsOffered {
    pub search: bool,
    pub marks: bool,
}

/// One search an agent makes, for run `run_id` admitted with `run`.
#[derive(Clone)]
pub struct MemorySearchCall {
    pub run_id: String,
    /// The run's admitted `memory` settings, when it was admitted under some.
    pub run: Option<MemoryBriefConfig>,
    pub query: String,
    pub limit: Option<i64>,
    pub signal: AbortSignal,
}

/// Runs at a write's last check, under the store's lock; an error refuses the write.
pub type MemoryCommit = Rc<dyn Fn() -> Result<()>>;

/// A note an agent proposes, already redacted.
#[derive(Clone)]
pub struct MemoryProposeCall {
    pub run_id: String,
    /// The run's admitted `memory` settings, when it was admitted under some.
    pub run: Option<MemoryBriefConfig>,
    pub agent_id: String,
    pub note: ProposeArgs,
    /// Runs under the journal's lock just before the write and fails to refuse it.
    pub guard: MemoryCommit,
}

/// What came of a proposal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryProposed {
    Proposed {
        id: String,
    },
    /// This run may not propose (it works for nobody).
    Refused(String),
    /// Proposals are no longer allowed for the run.
    Off,
}

/// What steps may do with project memory, set by `orrery serve` with project memory on.
#[async_trait(?Send)]
pub trait MemoryToolsSource {
    /// Which tools a session of a run admitted with `run` is offered, as of now.
    fn offered(&self, run: Option<&MemoryBriefConfig>) -> MemoryToolsOffered;

    /// One search; `None` when search is no longer allowed for the run.
    async fn search(&self, call: MemorySearchCall) -> Result<Option<MemorySearchResult>>;

    async fn propose(&self, call: MemoryProposeCall) -> Result<MemoryProposed>;
}

/// What came of a mark. `Off`: marks are no longer allowed for the run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryMarked {
    Recorded,
    Off,
}

pub type SearchHandler =
    Rc<dyn Fn(SearchArgs, AbortSignal) -> LocalBoxFuture<'static, Result<Option<MemorySearchResult>>>>;
pub type MarkHandler = Rc<dyn Fn(MarkArgs, MemoryCommit) -> LocalBoxFuture<'static, Result<MemoryMarked>>>;
pub type ProposeHandler = Rc<dyn Fn(ProposeArgs, MemoryCommit) -> LocalBoxFuture<'static, Result<MemoryProposed>>>;

/// What one session's server does for each tool it offers. A write calls its commit at its last
/// check before it lands, under the store's lock: it fails if the call has ended (nothing is
/// written), and otherwise holds the call open until the write is done, so its answer is what
/// happened.
#[derive(Clone, Default)]
pub struct MemoryToolHandlers {
    /// `None` answers that search is no longer allowed.
    pub search: Option<SearchHandler>,
    pub mark: Option<MarkHandler>,
    pub propose: Option<ProposeHandler>,
}

fn tool(name: &str, description: String, properties: Json, required: &[&str]) -> LocalMcpTool {
    let schema = [
        ("type", json!("object")),
        ("properties", properties),
        ("required", json!(required)),
        ("additionalProperties", json!(false)),
    ];
    let input_schema: JsonObject = schema.into_iter().map(|(key, value)| (key.to_owned(), value)).collect();
    LocalMcpTool {
        name: name.to_owned(),
        description,
        input_schema,
    }
}

fn search_tool() -> LocalMcpTool {
    tool(
        MEMORY_SEARCH_TOOL,
        "Search Orrery's project memory for notes about this work: conventions, preferences, lessons and earlier \
         decisions. Returns matching notes, best first, each with its kind, trust and age."
            .to_owned(),
        json!({
            "query": { "type": "string", "description": "Words to look for.", "maxLength": MEMORY_SEARCH_MAX_QUERY_CHARS },
            "limit": {
                "type": "integer",
                "minimum": 1,
                "maximum": MEMORY_SEARCH_MAX_LIMIT,
                "description": format!("How many notes at most (default {MEMORY_SEARCH_LIMIT})."),
            },
        }),
        &["query"],
    )
}

fn mark_tool() -> LocalMcpTool {
    tool(
        MEMORY_MARK_TOOL,
        format!(
            "Leave a short mark on the record for later: something worth remembering about this work, such as a \
             correction, a surprise or a decision. Cheap; it does not stop your work. Marks are reviewed later and \
             never shown to agents as they are. At most {MEMORY_MARKS_PER_TURN} per turn."
        ),
        json!({
            "label": { "type": "string", "description": "A few words.", "maxLength": MEMORY_MARK_LABEL_CHARS },
            "line": { "type": "string", "description": "One optional line of detail.", "maxLength": MEMORY_MARK_LINE_CHARS },
        }),
        &["label"],
    )
}

fn propose_tool() -> LocalMcpTool {
    tool(
        MEMORY_PROPOSE_TOOL,
        format!(
            "Propose a note for Orrery's project memory: a convention, preference, lesson, rationale or context that \
             later work here should know. A person reviews it before any agent is told it. At most \
             {MEMORY_PROPOSALS_PER_TURN} per turn."
        ),
        json!({
            "kind": { "type": "string", "enum": MemoryKind::ALL },
            "text": {
                "type": "string",
                "description": "The note, as an agent should be told it.",
                "maxLength": MEMORY_PROPOSAL_TEXT_CHARS,
            },
            "why": { "type": "string", "description": "Why it holds.", "maxLength": MEMORY_PROPOSAL_WHY_CHARS },
            "topic": { "type": "string", "description": "A kebab-case topic, such as test-runner.", "maxLength": 64 },
        }),
        &["kind", "text"],
    )
}

/// The uses each turn has made of a bounded tool.
#[derive(Default)]
struct Used(RefCell<HashMap<String, usize>>);

impl Used {
    /// Counts one more use in `turn_id`, or says no when the turn has used its bound.
    fn take(&self, turn_id: Option<&str>, bound: usize) -> bool {
        let mut used = self.0.borrow_mut();
        let count = used.entry(turn_id.unwrap_or_default().to_owned()).or_default();
        if *count >= bound {
            return false;
        }
        *count += 1;
        true
    }
}

/// The local server for one session, offering a tool for each handler given.
pub struct MemoryToolsServer {
    handlers: MemoryToolHandlers,
    info: LocalMcpServerInfo,
    instructions: String,
    tools: Vec<LocalMcpTool>,
    timeout_ms: u64,
    marks: Used,
    proposals: Used,
}

/// The server for `handlers`, each call within `timeout_ms` (default [`MEMORY_SEARCH_TIMEOUT_MS`]).
pub fn memory_tools_server(handlers: MemoryToolHandlers, timeout_ms: Option<u64>) -> MemoryToolsServer {
    let mut instructions = "Orrery's project memory: notes people and earlier work left for this project.".to_owned();
    let mut tools = Vec::new();
    if handlers.search.is_some() {
        instructions.push_str(" Search it when a convention, preference or earlier decision may bear on your work.");
        tools.push(search_tool());
    }
    if handlers.mark.is_some() {
        instructions.push_str(" Leave a mark when something is worth remembering; it costs little.");
        tools.push(mark_tool());
    }
    if handlers.propose.is_some() {
        tools.push(propose_tool());
    }
    MemoryToolsServer {
        handlers,
        info: LocalMcpServerInfo {
            name: MEMORY_SEARCH_SERVER.to_owned(),
            version: "1".to_owned(),
        },
        instructions,
        tools,
        timeout_ms: timeout_ms.unwrap_or(MEMORY_SEARCH_TIMEOUT_MS),
        marks: Used::default(),
        proposals: Used::default(),
    }
}

impl MemoryToolsServer {
    async fn search(&self, handler: &SearchHandler, args: &Json, signal: AbortSignal) -> Result<LocalMcpToolResult> {
        let Ok(args) = SearchArgs::parse(args) else {
            return Ok(LocalMcpToolResult::error(format!(
                "memory_search takes {{\"query\": text of 1 to {MEMORY_SEARCH_MAX_QUERY_CHARS} characters, \
                 \"limit\"?: 1 to {MEMORY_SEARCH_MAX_LIMIT}}}"
            )));
        };
        Ok(match handler(args, signal).await? {
            Some(found) => LocalMcpToolResult::text(found.text),
            None => LocalMcpToolResult::error("memory search is turned off for this run"),
        })
    }

    async fn mark(
        &self,
        handler: &MarkHandler,
        args: &Json,
        turn_id: Option<&str>,
        commit: MemoryCommit,
    ) -> Result<LocalMcpToolResult> {
        let Ok(args) = MarkArgs::parse(args) else {
            return Ok(LocalMcpToolResult::error(format!(
                "memory_mark takes {{\"label\": 1 to {MEMORY_MARK_LABEL_CHARS} characters, \"line\"?: up to \
                 {MEMORY_MARK_LINE_CHARS}}}"
            )));
        };
        if !self.marks.take(turn_id, MEMORY_MARKS_PER_TURN) {
            return Ok(LocalMcpToolResult::error(format!(
                "at most {MEMORY_MARKS_PER_TURN} marks per turn; this one was not kept"
            )));
        }
        Ok(match handler(args, commit).await? {
            MemoryMarked::Off => LocalMcpToolResult::error("marks are turned off for this run"),
            MemoryMarked::Recorded => LocalMcpToolResult::text("marked"),
        })
    }

    async fn propose(
        &self,
        handler: &ProposeHandler,
        args: &Json,
        turn_id: Option<&str>,
        commit: MemoryCommit,
    ) -> Result<LocalMcpToolResult> {
        let Ok(args) = ProposeArgs::parse(args) else {
            let kinds = MemoryKind::ALL.iter().map(|kind| kind.as_str()).collect::<Vec<_>>();
            return Ok(LocalMcpToolResult::error(format!(
                "memory_propose takes {{\"kind\": one of {}, \"text\": 1 to {MEMORY_PROPOSAL_TEXT_CHARS} characters, \
                 \"why\"?, \"topic\"?: kebab-case}}",
                kinds.join(", ")
            )));
        };
        if !self.proposals.take(turn_id, MEMORY_PROPOSALS_PER_TURN) {
            return Ok(LocalMcpToolResult::error(format!(
                "at most {MEMORY_PROPOSALS_PER_TURN} proposals per turn; this one was not kept"
            )));
        }
        Ok(match handler(args, commit).await? {
            MemoryProposed::Off => LocalMcpToolResult::error("proposals are turned off for this run"),
            MemoryProposed::Refused(reason) => LocalMcpToolResult::error(reason),
            MemoryProposed::Proposed { id } => LocalMcpToolResult::text(format!(
                "proposed as {id}; a person reviews it before any agent is told it"
            )),
        })
    }
}

#[async_trait(?Send)]
impl LocalMcpServer for MemoryToolsServer {
    fn name(&self) -> &str {
        MEMORY_SEARCH_SERVER
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.info
    }
    fn instructions(&self) -> Option<&str> {
        Some(&self.instructions)
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &self.tools
    }
    fn timeout_ms(&self) -> Option<u64> {
        Some(self.timeout_ms)
    }

    async fn call(
        &self,
        tool: &str,
        args: Json,
        signal: AbortSignal,
        context: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        let LocalMcpCallContext {
            turn_id, committing, ..
        } = context;
        let turn_id = turn_id.as_deref();
        let ended = signal.clone();
        let commit: MemoryCommit = Rc::new(move || {
            if ended.aborted() {
                return Err(OrreryError::plain("the call ended before it was written"));
            }
            committing.as_ref().map_or(Ok(()), |committing| committing())
        });
        let handlers = &self.handlers;
        match tool {
            MEMORY_SEARCH_TOOL if let Some(search) = &handlers.search => self.search(search, &args, signal).await,
            MEMORY_MARK_TOOL if let Some(mark) = &handlers.mark => self.mark(mark, &args, turn_id, commit).await,
            MEMORY_PROPOSE_TOOL if let Some(propose) = &handlers.propose => {
                self.propose(propose, &args, turn_id, commit).await
            }
            _ => Ok(LocalMcpToolResult::error(format!("no tool {tool}"))),
        }
    }
}
