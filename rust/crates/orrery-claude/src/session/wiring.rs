//! What Claude Code is started with: its hooks and asks, the servers whose tools it has, and its options.

use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Result, json};
use orrery_contracts::acp::SessionUpdate;
use orrery_contracts::agents::{AgentHost, LocalMcpServer, OpenSessionSubagent, orrery_client_info};
use orrery_guards::peer_tools::claude_sdk_peer_tool_name;
use orrery_mcp::mcp_relay::{McpRelay, McpRelayOptions};
use orrery_model::PeerToolName;
use orrery_model::secrets::{redact_secret_text, redact_secret_values};
use serde_json::{Map, Value};

use super::ClaudeSdkSessionOptions;
use super::live::{Live, with_live};
use super::open::Start;
use crate::adapter::{HookMatcher, OnUserDialog, SdkOptions};
use crate::audit_hooks::{ClaudeSdkAudit, ClaudeSdkAuditOptions, claude_sdk_audit_hooks};
use crate::file_checkpoints::FileEditObserver;
use crate::mcp_servers::claude_sdk_mcp_servers;
use crate::orrery_tools::{
    CLAUDE_NATIVE_READ, CLAUDE_ORRERY_DELIVERABLE, CLAUDE_ORRERY_PLAN, CLAUDE_ORRERY_READ, ORRERY_SDK_SERVER,
    OrreryMemoryToolsOptions, OrreryPeerToolsOptions, OrreryReadOptions, OrreryStepToolsOptions, OrreryTools,
    claude_sdk_orrery_server,
};
use crate::permission_bridge::{
    ClaudeSdkModelFallback, ClaudeSdkPermissionBridge, ClaudeSdkPermissionBridgeOptions, ClaudeSdkSubagentPolicy,
    ClaudeSdkSubagents,
};
use crate::prewarm::{ClaudeSdkHostLevel, ClaudeSdkSessionCallbacks, claude_sdk_host_options};
use crate::tool_only::{LiveTurn, claude_sdk_local_servers, claude_sdk_tool_only_options};

/// Keeps Claude Code from asking a model for a title, a second call with the same text.
const ONE_QUESTION_TITLE: &str = "Orrery question";

/// Orrery's own servers and tools a session is given.
pub(super) struct Offered {
    /// Where deliverables are checked, for a session with Orrery's step tools (#1142): Orrery's machine or the
    /// SSH host Claude runs on. They are registered when Claude Code starts, so not for an agent that keeps
    /// prewarmed spares (#1143): a spare is started before any session's tools exist.
    step_host: Option<Rc<dyn AgentHost>>,
    peers: Option<Rc<dyn LocalMcpServer>>,
    memory: Option<Rc<dyn LocalMcpServer>>,
}

impl Offered {
    pub(super) fn new(o: &ClaudeSdkSessionOptions, took_a_spare: bool) -> Self {
        let tool_only = o.tool_only.is_some();
        // The peer tools (#376) only where the session's servers are its own (it took no spare, which a session
        // with them never does), and not beside role subagents: Orrery decides a peer call by the session
        // agent's rules alone, so it cannot yet hold a role subagent's call to its role's, as for the read. Not
        // in a tool-only session either (#1904), which has only the tools it was given. Without them the
        // participant receives at checkpoints only.
        let without_peers = if tool_only {
            Some("it is a tool-only session")
        } else if took_a_spare {
            Some("it took a prewarmed spare")
        } else if !o.subagents.is_empty() {
            Some("it defines roles as subagents")
        } else {
            None
        };
        if let Some(why) = without_peers.filter(|_| o.peer_tools.is_some()) {
            o.logger.info(
                "this Claude Code session is not given the peer tools; it receives peer messages at checkpoints",
                json!({ "agentId": o.agent.id, "why": why }),
            );
        }
        // The memory tools (#1815) under the same limits: a role's own rule about one could not be held to.
        let memory = o.memory_tools.clone().filter(|_| without_peers.is_none());
        if o.memory_tools.is_some() && memory.is_none() {
            let why = if tool_only {
                "it is a tool-only session"
            } else {
                "it defines roles as subagents"
            };
            o.logger.info(
                "this Claude Code session is not given the project memory tools",
                json!({ "agentId": o.agent.id, "why": why }),
            );
        }
        let prewarms = o.spares.as_ref().is_some_and(|spares| spares.count > 0);
        Self {
            // A tool-only session (#1904) has only the tools it was given, so not these either.
            step_host: o.host.clone().filter(|_| !tool_only && !prewarms),
            peers: o.peer_tools.clone().filter(|_| without_peers.is_none()),
            memory,
        }
    }

    /// The names of the engine's servers whose tools the session has.
    pub(super) fn served(&self) -> Vec<String> {
        let servers = [&self.peers, &self.memory].into_iter().flatten();
        servers.map(|server| server.name().to_owned()).collect()
    }

    /// Claude's names for Orrery's own tools, which decide what they do when they run (#1142).
    fn names(&self, o: &ClaudeSdkSessionOptions) -> HashSet<String> {
        let mut names = HashSet::new();
        if self.step_host.is_some() {
            names.extend([CLAUDE_ORRERY_DELIVERABLE.to_owned(), CLAUDE_ORRERY_PLAN.to_owned()]);
        }
        if o.orrery_read {
            names.insert(CLAUDE_ORRERY_READ.to_owned());
        }
        // The peer tools (#376): the workflow's collaboration grant offered them.
        if let Some(peers) = &self.peers {
            let tools = peers.tools().iter().filter_map(|tool| PeerToolName::parse(&tool.name));
            names.extend(tools.map(claude_sdk_peer_tool_name));
        }
        // The memory tools (#1815): the owner's opt-in offered them; each call is decided when it runs.
        if let Some(memory) = &self.memory {
            let tools = memory.tools().iter();
            names.extend(tools.map(|tool| format!("mcp__{ORRERY_SDK_SERVER}__{}", tool.name)));
        }
        names
    }
}

impl Live {
    /// Makes the bridge that decides every tool call, and the audit trail beside it (#1145).
    pub(super) fn wire(self: &Rc<Self>, offered: &Offered) {
        let _ = self.bridge.set(self.permission_bridge(offered));
        let _ = self.audit.set(self.audit_trail());
    }

    pub(super) fn the_bridge(&self) -> Result<Rc<ClaudeSdkPermissionBridge>> {
        self.bridge
            .get()
            .cloned()
            .ok_or_else(|| self.error(ErrorCode::Internal, "the session has no permission bridge"))
    }

    fn permission_bridge(self: &Rc<Self>, offered: &Offered) -> Rc<ClaudeSdkPermissionBridge> {
        let o = &self.o;
        let live = Rc::downgrade(self);
        let live_turn = {
            let live = live.clone();
            Rc::new(move || with_live(&live, |live| live.live_turn()).flatten())
        };
        let judged = o.judge_permission.is_some();
        ClaudeSdkPermissionBridge::new(ClaudeSdkPermissionBridgeOptions {
            permissions: o.agent.permissions.clone(),
            protected_paths: o.protected_paths.clone(),
            permission_files: o.permission_files.clone(),
            load_policy: o.load_policy.clone(),
            ask_permission: o.ask_permission.clone(),
            ask_elicitation: o.ask_elicitation.clone(),
            model_fallback: Some(self.model_fallback()),
            on_permission: o.on_permission.clone(),
            parent_of: {
                let live = live.clone();
                Rc::new(move |id| with_live(&live, |live| live.parents.borrow().get(id).cloned()).flatten())
            },
            on_ask_failed: {
                let live = live.clone();
                Some(Rc::new(move |turn_id, error| {
                    with_live(&live, |live| live.fail_ask(turn_id, error));
                }))
            },
            session_signal: self.session_live.signal(),
            additional_directories: o.additional_directories.clone(),
            remote_workspace: o.remote.is_some(),
            // A typed result's answer tool (#1137) is Claude handing in its answer, not a tool call.
            typed_result: o.output_schema.is_some(),
            on_tool_call_telemetry: self.telemetry.clone().map(|telemetry| {
                let record: Rc<dyn Fn(_)> = Rc::new(move |line| telemetry.record(line));
                record
            }),
            // A tool-only session's tools (#1904) are its only ones: they answer for themselves in a live turn,
            // and every other tool is denied before anything else decides it.
            orrery_tools: self.tool_only_names.clone().unwrap_or_else(|| offered.names(o)),
            tool_only: self.tool_only_names.clone(),
            tool_hooks: o.tool_hooks.clone(),
            // The judge (#701, #1146): nothing it is sent may hold one of the session's secrets.
            judge_permission: o.judge_permission.clone(),
            judge_kinds: if judged {
                o.judge_kinds.clone()
            } else {
                Default::default()
            },
            incoming_prompts: o.incoming_prompts.filter(|_| judged),
            mcp_server_names: if judged {
                o.mcp_servers.iter().map(|server| server.name.clone()).collect()
            } else {
                Vec::new()
            },
            redact: judged.then(|| self.redact_text()),
            sandbox_host_grants: self.host_grants_on,
            on_host_grant_revoked: self.host_grants_on.then(|| {
                let live = live.clone();
                let stop: Rc<dyn Fn(_)> = Rc::new(move |_| {
                    with_live(&live, |live| live.stop_for_host_grant());
                });
                stop
            }),
            subagents: self.subagent_rules(),
            ..ClaudeSdkPermissionBridgeOptions::new(
                o.agent.id.clone(),
                self.id.clone(),
                o.cwd.clone(),
                live_turn,
                o.logger.clone(),
            )
        })
    }

    /// Every value the session read, the servers' own included, taken out of a text.
    fn redact_text(&self) -> Rc<dyn Fn(&str) -> String> {
        let values = self.o.secret_values.clone();
        Rc::new(move |text| redact_secret_text(text, &values))
    }

    /// Claude Code's offer to retry a refused turn on another model (#1135): only from the session's own model
    /// to another one it offers, in a live turn; the person's pick is recorded for that turn.
    fn model_fallback(self: &Rc<Self>) -> ClaudeSdkModelFallback {
        let (eligible, approved) = (Rc::downgrade(self), Rc::downgrade(self));
        ClaudeSdkModelFallback {
            eligible: Rc::new(move |original, fallback| {
                let offered = with_live(&eligible, |live| {
                    let settings = live.settings.borrow();
                    let model = settings.model.as_deref();
                    live.active_turn().is_some()
                        && model == Some(original)
                        && model != Some(fallback)
                        && settings.offers(fallback)
                });
                offered == Some(true)
            }),
            approved: Rc::new(move |original, fallback| {
                if let Some(turn) = with_live(&approved, |live| live.active_turn()).flatten() {
                    let retry = (original.to_owned(), fallback.to_owned());
                    turn.approved_fallback.replace(Some(retry));
                }
            }),
            setting: self.o.model_fallback_offer.clone(),
        }
    }

    fn subagent_rules(self: &Rc<Self>) -> Option<ClaudeSdkSubagents> {
        if self.o.subagents.is_empty() {
            return None;
        }
        let roles = self.o.subagents.iter().map(|subagent| {
            let policy = ClaudeSdkSubagentPolicy {
                role: subagent.role.clone(),
                agent_id: subagent.agent_id.clone(),
                permissions: subagent.permissions.clone(),
            };
            (subagent.role.clone(), Rc::new(policy))
        });
        let (typed, running) = (Rc::downgrade(self), Rc::downgrade(self));
        Some(ClaudeSdkSubagents {
            roles: roles.collect(),
            task_type: Rc::new(move |id| {
                with_live(&typed, |live| {
                    let role = live.tasks.borrow().get(id).map(|task| task.role.clone());
                    role.or_else(|| live.other_tasks.borrow().get(id).cloned())
                })
                .flatten()
            }),
            role_running: Rc::new(move || {
                // With the session gone nothing of it runs that could be told apart from a role's subagent.
                with_live(&running, |live| live.role_running()).unwrap_or(true)
            }),
        })
    }

    /// Who takes the session's audit trail (#1145): tool results, denials, config changes, subagents, prompts
    /// and compactions, kept with the tool calls, so reported only when they are. Denials, settings changes
    /// and compactions also reach the run's timeline as notices, always.
    fn audit_trail(self: &Rc<Self>) -> ClaudeSdkAudit {
        let live = Rc::downgrade(self);
        let report = self.telemetry.as_ref().map(|_| {
            let live = live.clone();
            let report: Rc<dyn Fn(_)> = Rc::new(move |report| {
                with_live(&live, |live| live.reports.emit(&report));
            });
            report
        });
        let logger = self.o.logger.clone();
        claude_sdk_audit_hooks(ClaudeSdkAuditOptions {
            report,
            notice: {
                let live = live.clone();
                Some(Rc::new(move |update| {
                    with_live(&live, |live| live.emit(update));
                }))
            },
            turn_id: Rc::new(move || with_live(&live, |live| Some(live.active_turn()?.id.clone())).flatten()),
            secret_values: self.o.secret_values.clone(),
            on_dropped: Some(Rc::new(move |count| {
                logger.warn(
                    "audit reports came faster than they could be prepared; some were dropped",
                    json!({ "count": count }),
                );
            })),
        })
    }

    /// What Claude Code calls: Orrery's decisions, and the hooks that only observe.
    pub(super) fn callbacks(self: &Rc<Self>, edits: Option<&FileEditObserver>) -> Result<ClaudeSdkSessionCallbacks> {
        let bridge = self.the_bridge()?;
        let mut audit_hooks = self.audit.get().map(|audit| audit.hooks.clone()).unwrap_or_default();
        let mut beside = |event: &'static str, hook| {
            audit_hooks.entry(event).or_default().push(HookMatcher::observing(hook));
        };
        // The judge's advice on a prompt from elsewhere (#1152) observes beside the audit hooks, and answers
        // nothing; a prewarmed process forwards it as it does theirs.
        if let Some(submitted) = bridge.prompt_submitted_hook() {
            beside("UserPromptSubmit", submitted);
        }
        // In-turn steering (#1854) rides beside them: it observes, and adds context only when text waits.
        if self.o.live_steer {
            beside("PostToolUse", self.steer_hook());
            beside("PostToolUseFailure", self.steer_hook());
        }
        Ok(ClaudeSdkSessionCallbacks {
            pre_tool_use: bridge.pre_tool_use_hook(),
            can_use_tool: bridge.can_use_tool_callback(),
            audit_hooks,
            user_dialog: Some(self.counted_dialog(bridge.user_dialog_callback())),
            edit_hooks: edits.map(FileEditObserver::hooks),
        })
    }

    /// The retry offer is counted while it is open, so a live model switch waits for it (#1144).
    fn counted_dialog(self: &Rc<Self>, dialog: OnUserDialog) -> OnUserDialog {
        let live = Rc::downgrade(self);
        Rc::new(move |request, signal| {
            let open = live.upgrade().map(OfferOpen::new);
            let answer = dialog(request, signal);
            Box::pin(async move {
                let _open = open;
                answer.await
            })
        })
    }

    /// Orrery's MCP relay (#1125): the real servers run on Orrery's side, started only for a request the bridge
    /// allows; Claude is told a name and nothing else. Admitted once Claude has answered `initialize` and the
    /// session is ready, refused if it never gets there or teardown begins first: no server starts for a
    /// session that is not open.
    pub(super) fn start_relay(&self) -> Result<()> {
        let o = &self.o;
        if o.mcp_servers.is_empty() {
            return Ok(());
        }
        let Some(host) = &o.host else {
            return Err(OrreryError::new(
                ErrorCode::Internal,
                format!("agent {}: MCP servers need the session's host to run on", o.agent.id),
            ));
        };
        let bridge = self.the_bridge()?;
        let relay = McpRelay::new(McpRelayOptions {
            host: host.clone(),
            cwd: o.cwd.clone(),
            env: None,
            withheld_env: o.withheld_env.clone(),
            redact: self.redact_text(),
            servers: o.mcp_servers.clone(),
            local: Vec::new(),
            admitted: self.admitted.promise(),
            logger: o.logger.clone(),
            client_info: orrery_client_info(),
            authorize: bridge.authorize_mcp_callback(),
            // A form a server asks for during a tool call goes to a person, as Claude's questions do (#1135).
            elicit: o.ask_elicitation.is_some().then(|| bridge.elicit_mcp_callback()),
            start_timeout_ms: None,
            request_timeout_ms: None,
            exit_grace_ms: Some(o.exit_grace_ms),
        });
        let _ = self.relay.set(relay);
        Ok(())
    }

    fn live_turn_ids(self: &Rc<Self>) -> LiveTurn {
        let live = Rc::downgrade(self);
        Rc::new(move || with_live(&live, |live| live.live_turn_id()).flatten())
    }

    /// Orrery's own tools (#1142): the step tools wherever there is a host to check deliverables on, the read
    /// only when the agent turned it on.
    fn orrery_tools(self: &Rc<Self>, offered: &Offered) -> Result<Option<OrreryTools>> {
        let o = &self.o;
        let bridge = self.the_bridge()?;
        let live = Rc::downgrade(self);
        let step = offered.step_host.clone().map(|host| OrreryStepToolsOptions {
            live_turn: self.live_turn_ids(),
            deliverables: {
                let live = live.clone();
                Rc::new(move || {
                    let step = with_live(&live, |live| live.active_turn()?.step.clone()).flatten();
                    step.map(|step| step.deliverables.clone()).unwrap_or_default()
                })
            },
            exists: Rc::new(move |path| {
                let files = host.fs();
                let there: LocalBoxFuture<'static, _> = Box::pin(async move { files.exists(&path).await });
                there
            }),
            emit: Rc::new(move |update: SessionUpdate| {
                with_live(&live, |live| live.emit(update));
            }),
            logger: o.logger.clone(),
        });
        let read = o.host.clone().filter(|_| o.orrery_read).map(|host| OrreryReadOptions {
            bridge: bridge.clone(),
            roots: std::iter::once(&o.cwd)
                .chain(&o.additional_directories)
                .cloned()
                .collect(),
            protected_paths: o.protected_paths.clone(),
            host,
            admitted: self.admitted.promise(),
            record_fs_operation: o.record_fs_operation.clone(),
            on_refused: o.on_permission.clone(),
            logger: o.logger.clone(),
        });
        let memory = offered.memory.clone().map(|server| OrreryMemoryToolsOptions {
            server,
            bridge: bridge.clone(),
            logger: o.logger.clone(),
        });
        let peers = offered
            .peers
            .clone()
            .map(|server| OrreryPeerToolsOptions { server, bridge });
        let any = step.is_some() || read.is_some() || peers.is_some() || memory.is_some();
        Ok(any.then_some(OrreryTools {
            read,
            step,
            peers,
            memory,
        }))
    }

    /// The whole of a cold start's `query()` options.
    pub(super) fn query_options(
        self: &Rc<Self>,
        host: &ClaudeSdkHostLevel,
        callbacks: ClaudeSdkSessionCallbacks,
        start: &Start,
        transcript: &str,
        offered: &Offered,
    ) -> Result<SdkOptions> {
        let o = &self.o;
        let process = self.stopping.process.clone();
        let mut options = claude_sdk_host_options(host, callbacks, self.abort.signal(), process);
        let plain = &mut options.plain;
        let mut set = |name: &str, value: Value| plain.insert(name.to_owned(), value);
        set("cwd", json!(o.cwd));
        if !o.additional_directories.is_empty() {
            set("additionalDirectories", json!(o.additional_directories));
        }
        // Copies of the files Claude's edit tools change, kept by each turn's message (#1139). Start-only, so
        // such a session never takes a spare either.
        if o.file_checkpoints {
            set("enableFileCheckpointing", json!(true));
        }
        match start {
            // A fork (#1140) is Claude Code's copy of the source's transcript, up to `at`, kept under the id
            // Orrery chose for it; the source's own transcript is left as it was.
            Start::Fork(fork) => {
                set("resume", json!(fork.session_id));
                set("forkSession", json!(true));
                set("sessionId", json!(transcript));
                if let Some(at) = &fork.at {
                    set("resumeSessionAt", json!(at));
                }
            }
            Start::Resume(id) => {
                set("resume", json!(id));
            }
            Start::New => {
                set("sessionId", json!(transcript));
            }
        }
        // A typed step result (#1137): Claude Code ends each turn with an answer of this shape. Start-only, so
        // such a session never takes a spare (`SpareNeeds::ineligible`).
        if let Some(schema) = &o.output_schema {
            set("outputFormat", json!({ "type": "json_schema", "schema": schema }));
        }
        // Caps Claude Code enforces itself (#1138): the agent's, with a step's folded in. Start-only, so such a
        // session never takes a spare either.
        let caps = self.caps();
        if let Some(turns) = caps.max_turns {
            set("maxTurns", json!(turns));
        }
        if let Some(budget) = caps.max_budget_usd {
            set("maxBudgetUsd", orrery_js::json::number(budget));
        }
        // Orrery's roles as Claude Code subagents (#1141), only when the step asked for them. Sent with
        // `initialize`, so such a session never takes a spare (`SpareNeeds::ineligible`).
        if !o.subagents.is_empty() {
            set("agents", subagent_definitions(o).into());
        }
        // Orrery reads the files (#1142): Claude Code's own `Read` is gone, and its name is Orrery's read.
        // Start-only, so such a session never takes a spare (`SpareNeeds::ineligible`).
        if o.orrery_read {
            set("disallowedTools", json!([CLAUDE_NATIVE_READ]));
            set("toolAliases", json!({ CLAUDE_NATIVE_READ: CLAUDE_ORRERY_READ }));
        }
        // Only Orrery's relayed servers and its own tools; `strictMcpConfig` keeps every other MCP config out.
        if let Some(relay) = self.relay.get() {
            let names = o.mcp_servers.iter().map(|server| server.name.as_str());
            let values = o.secret_values.clone();
            let redact: Rc<dyn Fn(Value) -> Value> = Rc::new(move |value| redact_secret_values(&value, &values));
            options.mcp_servers = claude_sdk_mcp_servers(relay, names, &redact);
        }
        if let Some(tools) = self.orrery_tools(offered)? {
            let server = claude_sdk_orrery_server(tools);
            options.mcp_servers.insert(ORRERY_SDK_SERVER.to_owned(), server);
        }
        // A tool-only session (#1904): no built-in tool, settings file, plugin or other server, and its own
        // servers answered in this process, in a live turn of a verified Claude Code only. Last, so nothing set
        // above can add a tool back.
        if let Some(tool_only) = &o.tool_only {
            let live = Rc::downgrade(self);
            let verified: Rc<dyn Fn() -> bool> =
                Rc::new(move || with_live(&live, |live| live.tool_only_verified.get()) == Some(true));
            claude_sdk_tool_only_options(&mut options.plain);
            options.mcp_servers = claude_sdk_local_servers(&tool_only.servers, &self.live_turn_ids(), &verified);
        }
        // One question (`orrery_acp::ask_agent`): the caller's instructions only, and no transcript on disk.
        if let Some(question) = &o.one_question {
            for (name, value) in [
                ("systemPrompt", json!(question.system_prompt)),
                ("persistSession", json!(false)),
                ("title", json!(ONE_QUESTION_TITLE)),
            ] {
                options.plain.insert(name.to_owned(), value);
            }
        }
        Ok(options)
    }
}

fn subagent_definitions(o: &ClaudeSdkSessionOptions) -> Map<String, Value> {
    let define = |subagent: &OpenSessionSubagent| {
        let mut definition = Map::from_iter([
            ("description".to_owned(), json!(subagent.description)),
            ("prompt".to_owned(), json!(subagent.prompt)),
        ]);
        if let Some(tools) = &subagent.tools {
            definition.insert("tools".to_owned(), json!(tools));
        }
        if let Some(model) = subagent.model.as_ref().filter(|model| !model.is_empty()) {
            definition.insert("model".to_owned(), json!(model));
        }
        if subagent.background == Some(true) {
            definition.insert("background".to_owned(), json!(true));
        }
        (subagent.role.clone(), definition.into())
    };
    o.subagents.iter().map(define).collect()
}

/// One of Claude Code's retry offers, while it is put to a person.
struct OfferOpen(Rc<Live>);

impl OfferOpen {
    fn new(live: Rc<Live>) -> Self {
        live.offers_open.set(live.offers_open.get() + 1);
        Self(live)
    }
}

impl Drop for OfferOpen {
    fn drop(&mut self) {
        self.0.offers_open.set(self.0.offers_open.get() - 1);
    }
}
