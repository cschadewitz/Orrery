//! The session as the rest of Orrery holds it.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, OrreryError, Promise, Result, Subscription, finish, json};
use orrery_contracts::acp::Implementation;
use orrery_contracts::agents::{
    AgentOwnMemoryRecord, AgentSession, ConfigOptionValue, FileCheckpoints, ForkedFrom, HookTelemetrySource,
    LiveSessionControls, PromptInput, PromptOptions, ReportListener, SessionConfigOption, SessionPromptCapabilities,
    SessionSubagents, SteerOptions, SteerResult, Steering, SubagentTask, SubagentTaskStatus, TurnResult,
    UpdateListener,
};
use orrery_guards::own_memory::{CLAUDE_SDK_PACKAGE, own_memory_record};

use super::controls::Controls;
use super::file_rewinds::FileRewinds;
use super::live::Live;
use crate::attestation::CLAUDE_AGENT_SDK_VERSION;
use crate::file_checkpoints::FileEditObserver;

pub(super) struct ClaudeSession {
    live: Rc<Live>,
    /// Claude Code's own session id: the transcript it keeps, and what a later session resumes.
    acp_session_id: String,
    terminated: Promise<Result<()>>,
    served_local: Vec<String>,
    forked_from: Option<ForkedFrom>,
    own_memory: Option<AgentOwnMemoryRecord>,
    controls: Rc<Controls>,
    file_checkpoints: Option<Rc<FileRewinds>>,
}

impl ClaudeSession {
    pub(super) fn new(
        live: Rc<Live>,
        acp_session_id: String,
        served_local: Vec<String>,
        edits: Option<FileEditObserver>,
    ) -> Self {
        // What was sent, never that it took effect; the SDK stands where the ACP route has its adapter.
        let sdk = Implementation {
            name: CLAUDE_SDK_PACKAGE.to_owned(),
            title: None,
            version: CLAUDE_AGENT_SDK_VERSION.to_owned(),
            meta: None,
        };
        Self {
            terminated: live.stopping.terminated(),
            served_local,
            forked_from: live.o.fork.as_ref().map(|fork| ForkedFrom {
                session_id: fork.session_id.clone(),
                at: fork.at.clone(),
            }),
            own_memory: live.o.own_memory.map(|mode| own_memory_record(mode, Some(&sdk), false)),
            controls: Rc::new(Controls::new(live.clone())),
            file_checkpoints: edits.map(|edits| {
                Rc::new(FileRewinds {
                    live: live.clone(),
                    session_id: acp_session_id.clone(),
                    edits,
                })
            }),
            acp_session_id,
            live,
        }
    }
}

#[async_trait(?Send)]
impl AgentSession for ClaudeSession {
    fn id(&self) -> &str {
        &self.live.id
    }

    fn agent_id(&self) -> &str {
        self.live.agent_id()
    }

    fn host_id(&self) -> &str {
        &self.live.o.host_id
    }

    fn cwd(&self) -> &str {
        &self.live.o.cwd
    }

    fn acp_session_id(&self) -> &str {
        &self.acp_session_id
    }

    fn forkable(&self) -> bool {
        true
    }

    fn fork_point(&self) -> Option<String> {
        self.live.fork_point.borrow().clone()
    }

    fn forked_from(&self) -> Option<&ForkedFrom> {
        self.forked_from.as_ref()
    }

    fn subagents(&self) -> Option<&dyn SessionSubagents> {
        (!self.live.o.subagents.is_empty()).then_some(self)
    }

    fn closed(&self) -> Promise<()> {
        self.live.closed.promise()
    }

    fn terminated(&self) -> Option<Promise<Result<()>>> {
        Some(self.terminated.clone())
    }

    fn prompt_capabilities(&self) -> Option<SessionPromptCapabilities> {
        Some(SessionPromptCapabilities {
            embedded_context: false,
        })
    }

    fn structured_output(&self) -> bool {
        self.live.o.output_schema.is_some()
    }

    fn hook_telemetry(&self) -> Option<Rc<dyn HookTelemetrySource>> {
        let telemetry = self.live.telemetry.clone()?;
        Some(Rc::new(telemetry))
    }

    fn own_memory(&self) -> Option<&AgentOwnMemoryRecord> {
        self.own_memory.as_ref()
    }

    fn on_report(&self, listener: ReportListener) -> Option<Subscription> {
        self.live.telemetry.as_ref()?;
        Some(self.live.reports.subscribe(listener))
    }

    fn file_checkpoints(&self) -> Option<Rc<dyn FileCheckpoints>> {
        let checkpoints = self.file_checkpoints.clone()?;
        Some(checkpoints)
    }

    fn served_local_mcp_servers(&self) -> Option<Vec<String>> {
        Some(self.served_local.clone())
    }

    /// Taken away at launch, checked each turn and refused per call (#1904, `tool_only`).
    fn own_tools_none(&self) -> bool {
        self.live.o.tool_only.is_some()
    }

    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        self.live.prompt(input, options).await
    }

    fn steering(&self) -> Option<&dyn Steering> {
        self.live.o.live_steer.then_some(self)
    }

    fn on_update(&self, listener: UpdateListener) -> Subscription {
        self.live.updates.subscribe(listener)
    }

    fn config_options(&self) -> Vec<SessionConfigOption> {
        self.live.settings.borrow().options.clone()
    }

    fn live_controls(&self) -> Option<Rc<dyn LiveSessionControls>> {
        Some(self.controls.clone())
    }

    async fn set_config_option(&self, config_id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        self.live.change_option(config_id, value, None).await
    }

    async fn cancel(&self) -> Result<()> {
        self.live.request_cancel("cancel requested");
        Ok(())
    }

    async fn close(&self) -> Result<()> {
        self.live.terminate(false).await;
        // On another machine, a stop that could not be confirmed is not reported as closure.
        let live = self.live.clone();
        finish(async move { live.stopping.confirmed().await }).await
    }
}

#[async_trait(?Send)]
impl Steering for ClaudeSession {
    async fn steer(&self, text: &str, options: SteerOptions) -> Result<SteerResult> {
        self.live.steer(text, options).await
    }
}

#[async_trait(?Send)]
impl SessionSubagents for ClaudeSession {
    fn tasks(&self) -> Vec<SubagentTask> {
        self.live.tasks.borrow().values().cloned().collect()
    }

    async fn stop(&self, task_id: &str) -> Result<()> {
        let live = self.live.clone();
        live.check_live()?;
        let running = live
            .tasks
            .borrow()
            .get(task_id)
            .is_some_and(|task| task.status == SubagentTaskStatus::Running);
        let details = json!({ "taskId": task_id });
        if !running {
            let what = format!("no role subagent {task_id} is running");
            return Err(live.error(ErrorCode::RunState, &what).with_details(details));
        }
        let task_id = task_id.to_owned();
        finish(async move {
            live.stop_task(&task_id).await.map_err(|error| -> OrreryError {
                let what = format!("Claude Code did not stop subagent {task_id}");
                live.error(ErrorCode::AgentProtocol, &what)
                    .with_details(json!({ "taskId": task_id, "sdkError": error.name }))
            })
        })
        .await
    }
}
