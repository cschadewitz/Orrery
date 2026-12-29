//! What a session calls back while it runs, from packages/engine/src/orchestrator.ts: its asks and
//! questions, the permissions and file operations it records, its secrets and its local servers.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, ErrorCode, JsonObject, OrreryError, Result, Work, describe_error, json};
use orrery_contracts::acp::{PermissionOptionKind, RequestPermissionRequest};
use orrery_contracts::agents::{
    AboutElicitation, AgentHost, FsAuthorizationRecord, FsOperationOutcome, FsOutcomeRecorder, JudgedDecision,
    OpenSessionOptions, PermissionInfo, PermissionInvocation, PermissionRuleRecord, SecretUse,
};
use orrery_guards::judged_lane::ask_judge_note;
use orrery_hooks::hooks::tool_gate::HookToolGate;
use orrery_js::json::to_value;
use orrery_model::elicitation::{ElicitationAnswer, parse_elicitation_answer};
use orrery_model::{
    AgentFsAuthorized, AgentFsAuthorizedAccess, AgentFsAuthorizedIo, AgentFsAuthorizedRule, AgentFsAuthorizedRuleBasis,
    AgentFsAuthorizedRuleJudge, AgentFsAuthorizedRuleLayer, AgentFsCompleted, AgentFsCompletedOutcome, AgentPermission,
    AgentPermissionRule, AgentPermissionRuleBasis, AgentPermissionRuleJudge, AgentPermissionRuleLayer, AgentSpec,
    AgentType, ElicitationForm, GateOption, HookStricterEntry, HookStricterEntryDecision, HumanInputLiveIdentity,
    HumanRequestedAgent, OrreryEvent, StepWaiting,
};
use orrery_peers::lifecycle::PeerStepParticipant;
use orrery_run::human_input::{
    AskHumanInput, HumanInputKind, HumanInputPort, OnQuery, PermissionChoice, abortable_human_input, ask_human_input,
};
use orrery_run::live_input::{LiveExecution, LiveInputBinding, LiveInputOwner};
use orrery_run::model::EventDraft;
use orrery_run::run_context::RunContext;

use super::Orchestrator;
use super::step_context::own_human_input;

/// The callbacks of one session. A pooled one moves from step to step, so each reads the step it
/// works on when it is called.
pub(super) struct SessionCallbacks {
    engine: Rc<Orchestrator>,
    rc: Rc<RunContext>,
    agent: Rc<AgentSpec>,
    host_id: String,
    current: Rc<RefCell<String>>,
    hooks: Option<HookToolGate>,
    /// Where an ask goes that no live callback answers.
    human_input: Rc<dyn HumanInputPort>,
    /// The run asks nobody, so no live callback either.
    asks_nobody: bool,
    pending_asks: Cell<usize>,
    session_id: OnceCell<String>,
}

impl SessionCallbacks {
    pub(super) fn new(
        engine: &Rc<Orchestrator>,
        rc: &Rc<RunContext>,
        agent: &Rc<AgentSpec>,
        host: &Rc<dyn AgentHost>,
        current: Rc<RefCell<String>>,
        hooks: Option<HookToolGate>,
    ) -> Rc<Self> {
        let own_input = own_human_input(rc);
        Rc::new(SessionCallbacks {
            engine: engine.clone(),
            rc: rc.clone(),
            agent: agent.clone(),
            host_id: host.spec().id().to_owned(),
            current,
            hooks,
            asks_nobody: own_input.is_some(),
            human_input: abortable_human_input(
                own_input.unwrap_or_else(|| engine.human_input.get()),
                rc.abort.signal(),
            ),
            pending_asks: Cell::default(),
            session_id: OnceCell::new(),
        })
    }

    /// The session is open, under this id.
    pub(super) fn opened(&self, session_id: &str) {
        self.session_id.get_or_init(|| session_id.to_owned());
    }

    /// The session's id. It has none before it is open, and nothing is recorded for it until then.
    fn session_id(&self) -> Result<String> {
        let id = self.session_id.get().cloned();
        id.ok_or_else(|| OrreryError::plain("the session is not open yet"))
    }

    fn step_run_id(&self) -> String {
        self.current.borrow().clone()
    }

    /// Give the session about to open its callbacks. `seat`: the step's place in a collaboration.
    pub(super) fn install(self: &Rc<Self>, options: &mut OpenSessionOptions, seat: Option<&PeerStepParticipant>) {
        // Orrery's own project memory tools (#1398, #1401), only those the source offers the run
        // (`orrery serve`: admitted with the opt-in on, and on now; each call checks again). Never for a
        // delegated worker; the session offers them only to an agent that takes relayed servers.
        if self.agent.r#type != AgentType::OrreryDaemon {
            let own = self.clone();
            let session_id = Rc::new(move || own.session_id());
            let engine = &self.engine;
            let mut servers = engine.memory_tool_servers(&self.rc, &self.agent.id, &self.current, session_id);
            // And the step's peer tools (#373, #376): a seat that answers once the participant registered.
            servers.extend(seat.map(PeerStepParticipant::servers).unwrap_or_default());
            options.local_mcp_servers = Some(servers).filter(|servers| !servers.is_empty());
        }
        if self.engine.secret_use.get().is_some() {
            let own = self.clone();
            options.authorize_secret_use = Some(Rc::new(move |uses: Vec<SecretUse>| {
                let (check, run_id) = (own.engine.secret_use.get(), own.rc.id.clone());
                Box::pin(async move {
                    match check {
                        Some(check) => check(run_id, uses).await,
                        None => Err(OrreryError::plain("nothing decides on the use of secrets any more")),
                    }
                })
            }));
        }
        let own = self.clone();
        options.on_secret_values = Some(Rc::new(move |values| own.engine.remember_secrets(&own.rc, values)));
        // The login's usage limits are the agent's (#1179): its card shows them, and a workflow's usage
        // hold reads them before the agent's next step.
        let own = self.clone();
        options.on_usage_limits = Some(Rc::new(move |limits| {
            own.engine.agents.health.record_usage_limits(&own.agent.id, limits);
        }));
        options.tool_hooks = self.hooks.clone().map(|gate| Rc::new(gate) as _);
        let own = self.clone();
        options.ask_permission = Some(Rc::new(move |request, invocation, judged| {
            Box::pin(own.clone().ask_permission(request, invocation, judged))
        }));
        let own = self.clone();
        options.ask_elicitation = Some(Rc::new(move |form, invocation, about| {
            Box::pin(own.clone().ask_elicitation(form, invocation, about))
        }));
        let own = self.clone();
        options.on_permission = Some(Rc::new(move |info| own.on_permission(info)));
        let own = self.clone();
        options.record_fs_operation = Some(Rc::new(move |record| Box::pin(own.clone().record_fs_operation(record))));
    }

    /// The live callback an agent-held ask (a permission or a question) is answered through.
    fn live_binding(
        &self,
        invocation: Option<&PermissionInvocation>,
    ) -> Option<(Rc<dyn LiveExecution>, LiveInputBinding)> {
        let (live, invocation) = self.engine.live_input.get().zip(invocation)?;
        if self.asks_nobody {
            return None;
        }
        let run = self.rc.abort.signal();
        let signal = AbortSignal::any([&run, &invocation.signal, &live.execution_signal(&self.rc.id)]);
        let binding = LiveInputBinding {
            identity: HumanInputLiveIdentity {
                instance_id: live.port().instance_id().to_owned(),
                session_id: invocation.session_id.clone(),
                turn_id: invocation.turn_id.clone(),
                invocation_id: invocation.invocation_id.clone(),
            },
            signal,
            owner: Rc::new(ExecutingOwner {
                rc: self.rc.clone(),
                live: live.clone(),
            }),
        };
        Some((live, binding))
    }

    /// The parts that every ask of the agent has.
    fn ask<'a>(
        self: &'a Rc<Self>,
        step_run_id: &str,
        invocation: Option<&PermissionInvocation>,
        kind: HumanInputKind,
        question: String,
    ) -> AskHumanInput<'a> {
        let live = self.live_binding(invocation);
        let (live, binding) = live.unzip();
        let port = live.map_or_else(|| self.human_input.clone(), |live| live.port().clone() as _);
        let mut ask = AskHumanInput::new(
            port,
            |event| Box::pin(self.rc.emit(event)),
            self.engine.clock.clone(),
            (&self.rc.id, step_run_id),
            kind,
            question,
        );
        ask.live = binding;
        // Whose turn is being held open (#248). It is recorded here because here is where it is known:
        // an attention card has to name the agent, and the push that opens the card is a pure function
        // of the event it comes from.
        ask.agent = Some(HumanRequestedAgent {
            id: self.agent.id.clone(),
            host_id: self.host_id.clone(),
        });
        let requested: OnQuery<'a> = Box::new(|_| {
            self.pending_asks.set(self.pending_asks.get() + 1);
            Box::pin(async { Ok(()) })
        });
        ask.on_requested = Some(requested);
        let step_run_id = step_run_id.to_owned();
        ask.on_settled = Some(Box::new(move |_| {
            self.pending_asks.set(self.pending_asks.get() - 1);
            // The agent turn is still in flight; go back to waiting on it once no ask is pending.
            let waiting = self.pending_asks.get() == 0;
            let event = StepWaiting::new(step_run_id.clone(), "agent-turn".to_owned());
            Box::pin(async move {
                if waiting {
                    let _ = self.rc.emit(event).await;
                }
                Ok(())
            })
        }));
        ask
    }

    /// Each `ask` permission is its own human-input request: an agent may block on several tool calls
    /// at once, and every one must be listed, answerable and logged independently (one id per session
    /// made concurrent asks collide).
    async fn ask_permission(
        self: Rc<Self>,
        request: RequestPermissionRequest,
        invocation: Option<PermissionInvocation>,
        judged: Option<JudgedDecision>,
    ) -> Result<Option<String>> {
        let step_run_id = self.step_run_id();
        // One-time choices only, live or parked (#702). An agent's remembered option ("Allow always")
        // would have the agent stop asking for the rest of the session, so a rule removed or expired
        // later would never be consulted; Orrery's own standing rules go through the separately
        // authorized writer instead.
        let mut offered = request.options;
        offered.retain(|option| {
            matches!(
                option.kind,
                PermissionOptionKind::AllowOnce | PermissionOptionKind::RejectOnce
            )
        });
        // A remembered-only ask has no supported one-time decision. Do not park an
        // impossible-to-answer card until its turn eventually times out.
        if offered.is_empty() {
            return Ok(None);
        }
        let call = request.tool_call;
        let question = call.title().unwrap_or("Allow tool call?").to_owned();
        let mut ask = self.ask(&step_run_id, invocation.as_ref(), HumanInputKind::Permission, question);
        // ACP already separates the two: `optionId` is what the agent is answered with, `name` is what
        // the host shows. Keep them apart here too. ACP's `kind` declares which options reject: those
        // are the destructive ones, which a card never selects first and an "always deny" has to answer
        // with.
        let live = ask.live.is_some();
        let choices = offered.iter().map(|option| GateOption {
            id: option.option_id.clone(),
            label: if live && option.name.is_empty() {
                option.option_id.clone()
            } else {
                option.name.clone()
            },
            consequence: None,
            destructive: option.kind.rejects().then_some(true),
        });
        ask.options = choices.collect();
        // Carry source semantics separately from the persisted gate presentation.
        let choices = offered.iter().map(|option| PermissionChoice {
            option_id: option.option_id.clone(),
            kind: option.kind.as_str().to_owned(),
        });
        ask.permission_options = Some(choices.collect());
        // What a plain-language rule's judge said before the person was asked (#701), so the card can
        // show it where they answer: `ask_judge_note` keeps only what still holds, and never the rule's
        // revision (a content digest) or which judge configuration decided.
        // The hooks that turned a call Orrery would have allowed into this ask (#1939): ids only.
        // The notes `permission.request` hooks answered with (#2251, 2.163): their own key, so a client
        // that does not know it ignores it and still reads `hook`.
        let kept = self
            .hooks
            .as_ref()
            .and_then(|hooks| hooks.ask_note(Some(call.tool_call_id())))
            .unwrap_or_default();
        let mut context = JsonObject::new();
        context.insert("toolCall".to_owned(), call.0.into());
        if let Some(judged) = &judged {
            context.insert("judge".to_owned(), ask_judge_note(judged).into());
        }
        if let Some(hooks) = kept.hooks.filter(|hooks| !hooks.is_empty()) {
            context.insert("hook".to_owned(), json!({ "hooks": to_value(&hooks) }));
        }
        if let Some(notes) = kept.notes.filter(|notes| !notes.is_empty()) {
            context.insert("hookNotes".to_owned(), json!({ "notes": to_value(&notes) }));
        }
        ask.context = context;
        // A session that carries a person's note to the agent (#1122) is told it with the answer.
        if let Some(invocation) = &invocation {
            ask.on_answer_note.clone_from(&invocation.on_answer_note);
            ask.on_note.clone_from(&invocation.on_note);
        }
        self.held(ask).await
    }

    /// Ask, for as long as the run may execute.
    async fn held(&self, ask: AskHumanInput<'_>) -> Result<Option<String>> {
        let live = self.engine.live_input.get().filter(|_| ask.live.is_some());
        let asked = async || ask_human_input(ask).await;
        self.engine.held_ask(&self.rc, live, asked).await
    }

    /// An agent's question (#1133, #1169): its own human-input request, held open with the agent's turn
    /// like a permission ask, and answered only by a person. With no live callback (an unattended or
    /// parked run) nobody is asked and the agent hears `cancel`.
    async fn ask_elicitation(
        self: Rc<Self>,
        form: ElicitationForm,
        invocation: PermissionInvocation,
        about: AboutElicitation,
    ) -> Result<Option<ElicitationAnswer>> {
        let step_run_id = self.step_run_id();
        let question = if form.message.is_empty() {
            format!("{} has a question", self.agent.id)
        } else {
            form.message.clone()
        };
        // Free text, so no options: the answer is the form's content, checked against `elicitation`.
        let mut ask = self.ask(&step_run_id, Some(&invocation), HumanInputKind::Question, question);
        ask.elicitation = Some(form.clone());
        // The judge's advice on the form (#1152), where the person answers it: never an answer.
        let mut context = JsonObject::new();
        context.insert("elicitation".to_owned(), to_value(&form));
        if let Some(id) = about.tool_call_id.filter(|id| !id.is_empty()) {
            context.insert("toolCallId".to_owned(), id.into());
        }
        if let Some(judged) = &about.judged {
            context.insert("judge".to_owned(), ask_judge_note(judged).into());
        }
        ask.context = context;
        // Checked again here: whatever port answered, the agent only ever gets its own form back.
        let answer = self.held(ask).await?;
        answer
            .map(|answer| parse_elicitation_answer(&form, &answer))
            .transpose()
    }

    fn on_permission(self: &Rc<Self>, info: PermissionInfo) {
        if self.rc.abort.signal().aborted() {
            return;
        }
        let logger = self.rc.logger();
        let failed = move |error: &OrreryError| {
            logger.warn(
                "permission audit append failed",
                json!({ "error": describe_error(error) }),
            );
        };
        let session_id = match self.session_id() {
            Ok(session_id) => session_id,
            Err(error) => return failed(&error),
        };
        let mut event = AgentPermission::new(self.step_run_id(), session_id, info.title, info.decision);
        event.tool_call_id = info.tool_call_id.filter(|id| !id.is_empty());
        event.subagent = info.subagent.filter(|name| !name.is_empty());
        event.rule = info.rule.as_ref().map(permission_rule);
        // Nothing here can wait for the record; the step does, before it ends (`execute_step`).
        self.rc.emit_detached(event, failed);
    }

    /// Orrery's own file executor records each operation it authorizes before the I/O, and its outcome
    /// after (#703). The authorization must be durable before the I/O starts: it is synced like a turn
    /// record (`RunContext::emit_owned`), and a store that cannot sync an exact event refuses the
    /// operation before anything is appended. The step and session are taken now and the outcome
    /// recorder is bound to them, so a pooled session moving to another step cannot move an operation's
    /// outcome with it.
    async fn record_fs_operation(self: Rc<Self>, record: FsAuthorizationRecord) -> Result<FsOutcomeRecorder> {
        if self.rc.abort.signal().aborted() {
            return Err(OrreryError::plain("the run is ending"));
        }
        if self.engine.stores.events.event_sync().is_none() {
            let message = "this event store cannot make a file authorization durable";
            return Err(OrreryError::new(ErrorCode::NotSupported, message));
        }
        let completed = AgentFsCompleted {
            step_run_id: self.step_run_id(),
            session_id: self.session_id()?,
            turn_id: record.turn_id,
            operation_id: record.operation_id,
            outcome: AgentFsCompletedOutcome::EffectUnknown,
        };
        let mut authorized = AgentFsAuthorized::new(
            completed.step_run_id.clone(),
            completed.session_id.clone(),
            completed.turn_id.clone(),
            completed.operation_id.clone(),
            named(record.access.as_str(), AgentFsAuthorizedAccess::parse),
            record.display,
            named(record.io.as_str(), AgentFsAuthorizedIo::parse),
            record.decision,
        );
        authorized.linked = record.linked;
        authorized.rule = record.rule.as_ref().map(file_rule);
        self.rc.emit(authorized).await?;
        let recorded = Cell::new(false);
        Ok(Rc::new(move |outcome: FsOperationOutcome| {
            // One outcome per authorization.
            let again = recorded.replace(true);
            let rc = self.rc.clone();
            let event = AgentFsCompleted {
                outcome: named(outcome.as_str(), AgentFsCompletedOutcome::parse),
                ..completed.clone()
            };
            Box::pin(async move {
                if !again {
                    rc.emit(event).await?;
                }
                Ok(())
            })
        }))
    }
}

/// The run, for as long as it may execute.
struct ExecutingOwner {
    rc: Rc<RunContext>,
    live: Rc<dyn LiveExecution>,
}

#[async_trait(?Send)]
impl LiveInputOwner for ExecutingOwner {
    async fn with_ownership(&self, operation: Work<'_>) -> Result<()> {
        // The person answering waits for this, so a stop refuses it rather than holding it.
        self.rc
            .owned_write(async || {
                // Polling expires idle asks; acceptance must also check the initiating actor now, after
                // acquiring the original interpreter's lease mutex.
                if self.live.execution_signal(&self.rc.id).aborted() {
                    let expired = OrreryError::new(ErrorCode::RunState, "live execution authority expired");
                    return Err(expired.with_details(json!({ "liveInputState": "expired" })));
                }
                operation().await
            })
            .await
    }

    async fn emit_owned(&self, event: EventDraft) -> Result<OrreryEvent> {
        self.rc.emit_owned(event).await
    }
}

/// The value the run's log has under the same name. The log's lists of these names are the ones the
/// sessions use.
fn named<T>(name: &str, parse: impl Fn(&str) -> Option<T>) -> T {
    parse(name).unwrap_or_else(|| panic!("the log has no name for {name}"))
}

fn given(text: Option<&String>) -> Option<String> {
    text.filter(|text| !text.is_empty()).cloned()
}

/// Which rule decided it (#702), when the session knows: the basis and the rule's place, field by
/// field, so nothing else (a file digest) reaches the public log.
fn permission_rule(rule: &PermissionRuleRecord) -> AgentPermissionRule {
    AgentPermissionRule {
        basis: named(rule.basis.as_str(), AgentPermissionRuleBasis::parse),
        layer: rule
            .layer
            .map(|layer| named(layer.as_str(), AgentPermissionRuleLayer::parse)),
        index: rule.index,
        file: rule.file,
        capped: rule.capped.filter(|capped| *capped),
        // The hooks that made it stricter (#1939): reference, id and decision only.
        hooks: rule.hooks.as_ref().filter(|hooks| !hooks.is_empty()).map(|hooks| {
            let hooks = hooks.iter().map(|hook| HookStricterEntry {
                hook_ref: hook.hook_ref.clone(),
                hook_id: hook.hook_id.clone(),
                decision: named(hook.decision.as_str(), HookStricterEntryDecision::parse),
            });
            hooks.collect()
        }),
        judge: rule.judge.as_ref().map(|judge| AgentPermissionRuleJudge {
            rule_id: given(judge.rule_id.as_ref()),
            reason_code: given(judge.reason_code.as_ref()),
            judge_config_ref: given(judge.judge_config_ref.as_ref()),
            ..AgentPermissionRuleJudge::new(judge.verdict.clone())
        }),
    }
}

/// As [`permission_rule`], for a file operation. A judged read (#701): field by field, never the
/// rule's revision.
fn file_rule(rule: &PermissionRuleRecord) -> AgentFsAuthorizedRule {
    AgentFsAuthorizedRule {
        basis: named(rule.basis.as_str(), AgentFsAuthorizedRuleBasis::parse),
        layer: rule
            .layer
            .map(|layer| named(layer.as_str(), AgentFsAuthorizedRuleLayer::parse)),
        index: rule.index,
        file: rule.file,
        capped: rule.capped.filter(|capped| *capped),
        judge: rule.judge.as_ref().map(|judge| AgentFsAuthorizedRuleJudge {
            rule_id: given(judge.rule_id.as_ref()),
            reason_code: given(judge.reason_code.as_ref()),
            judge_config_ref: given(judge.judge_config_ref.as_ref()),
            ..AgentFsAuthorizedRuleJudge::new(judge.verdict.clone())
        }),
    }
}
