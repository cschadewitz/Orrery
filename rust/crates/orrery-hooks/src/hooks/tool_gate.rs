//! Hooks (#1939, experimental flag `hooks`; docs/hooks.md "Layering and coverage"): the owner's
//! `tool.pre` and `permission.request` hooks as one session's `ToolHooks` (`orrery-contracts`).
//!
//! A route asks it about a tool call after Orrery's policy and judge decided it, and only when they
//! did not deny (`gate_tool_pre` enforces that, and every other safety rule, on its own side as well).
//! For each call it builds the gate's lifecycle event, keeps the hooks whose events, scope and
//! matcher take it, and asks them in scope and declaration order through `run_gates`, which never
//! returns a weaker decision and stops once one denies. Each hook:
//!
//! 1. is launched only after `hook_launch` passes it now: trusted (afresh, its pinned copy and digest
//!    only), its program and interpreter outside every directory agents can write;
//! 2. is given only `build_hook_envelope`'s bytes (redacted by the run's redaction, bounded);
//! 3. counts only through `require_accepted_completion` (an `http` hook, #1942: only a whole answer
//!    its event takes, `judge_hook_http_gate_result`): a result whose end was not accepted
//!    (neither `verified` nor a Windows Job Object's `observed` with `assurance: job`), a hook that
//!    could not run, an untrusted hook, a timeout or an error all count as the event's fixed
//!    failure decision: `deny` at `tool.pre`, `continue` at
//!    `permission.request` (the ask reaches the person unchanged; it is never answered);
//! 4. is recorded as `hook.ran` in the run log, awaited, before its answer is applied. A record that
//!    cannot be written counts as the hook's failure.
//!
//! Nothing a hook wrote is kept but one thing: no reason, no stdout or stderr. What leaves here is
//! ids and `ask` or `deny` (`agent.permission.rule.hooks`, a permission ask's `context.hook`), and
//! (#2251, protocol 2.163) the `note` a `permission.request` hook answered with `continue`, for the
//! card of the ask that then reaches the person (`context.hookNotes`): redacted by the run's
//! redaction after the runner's own, cut to `HOOK_LIMITS.note_chars`, at most 8, and only from a
//! hook whose answer was taken (an accepted end, a whole `http` answer). A deny carries none.
//!
//! Paths in a remote call's title are replaced as they are. The TypeScript daemon's `replaceAll` gives a `$`
//! in the path that is put in a meaning of its own, which is not what the title should show.
//!
//! Constructed only with the flag on; with it off the constructor refuses.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{
    AbortSignal, Clock, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, iso_from_ms, json,
    system_clock,
};
use orrery_contracts::agents::tool_hooks::{
    PermissionRequestAnswer, PermissionRequestDecision, PermissionRequestHooks, PermissionRequestQuery, ToolHookCall,
    ToolHookDecision, ToolHookEntry, ToolHookName, ToolHookStricter, ToolHooks, ToolPreAnswer, ToolPreDecision,
    ToolPreQuery,
};
use orrery_core::features::feature_enabled;
use orrery_core::hooks::{
    DeclaredHook, HOOK_LIMITS, HOOKS_FLAG, HOOKS_OFF_MESSAGE, HookCommandVariables, HookDecisionObject,
    HookDecisionValue, HookEventName, HookRefusedRoot, hook_events, hook_failure_decision, hook_handler_kind,
};
use orrery_js::json::to_value;
use orrery_js::string;
use orrery_model::permission::workspace_relative_path;
use orrery_model::{
    HOOK_OUTSIDE_PATH, HookAssurance, HookDefinitionCoverage, HookRanPayload, HookRanPayloadCompletion,
    HookRanPayloadDecision, HookRanPayloadHandler, HookRanPayloadOutcome,
};
use orrery_protocol::{HookAskNoteHooks, HookAskNotesNotes};
use orrery_store::{HookFailureReason, HookJournalCursor, HookJournalCursorSource};
use orrery_sys::crypto;

use super::delivery_id::hook_delivery_id;
use super::envelope::{HookEnvelopeDelivery, HookEnvelopeScope};
use super::gate_hooks::judge_command_gate_result;
use super::http::{
    HookGateAsk, HookHttpInput, HookHttpSettings, hook_http_launch, hook_http_request, judge_hook_http_gate_result,
};
use super::launch::hook_launch;
use super::matching::hook_matches;
use super::setup::{HookCommandLaunch, HookSetup, command_args, hook_seconds};
use super::tools::ask_hook_tool;
use crate::hook_runner::{
    HookCommandOutcome, HookCommandResult, HookCompletion, HookHttpOptions, HookHttpSent, HookRunnerOptions,
    hook_completion_accepted,
};
use crate::lifecycle::{
    Gate, GateFailureReason, LifecycleEventIds, RawLifecycleEvent, RunGatesOptions, gate_event, hook_text, run_gates,
};

/// The grace past a hook's own timeout before its gate gives up on it (docs/hooks.md: "timeout plus 3 s").
pub const HOOK_GATE_GRACE_MS: i64 = 3_000;
/// How many asks a session remembers the `tool.pre` hooks of, for the ask's `context.hook`.
const ASK_NOTES: usize = 256;

/// What a permission ask's context carries from the hooks: `hooks`, its `context.hook`
/// (`HookAskNote`, protocol 2.131), when `tool.pre` hooks turned an allowed call into the ask;
/// `notes`, its `context.hookNotes` (`HookAskNotes`, 2.163), when `permission.request` hooks
/// answered `continue` with a note. Either may be absent, never both.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolHookAskNote {
    pub hooks: Option<Vec<HookAskNoteHooks>>,
    pub notes: Option<Vec<HookAskNotesNotes>>,
}

/// The run and step a call is made in now.
pub type HookToolContext = Rc<dyn Fn() -> Option<HookEnvelopeScope>>;

/// Appends `hook.ran` to a run's log.
pub type HookRanRecorder = Rc<dyn Fn(String, HookRanPayload) -> LocalBoxFuture<'static, Result<()>>>;

#[derive(Clone)]
pub struct HookToolGateOptions {
    /// `workspace_root` is the run's workspace on this daemon's host.
    pub setup: HookSetup,
    /// The run's admitted hooks (`run_hooks`), in scope then declaration order.
    pub hooks: Vec<DeclaredHook>,
    pub variables: HookCommandVariables,
    /// The run and step a call is made in now, with the run's redaction; asked at every call, since a
    /// pooled session moves from step to step. `None` when it cannot be found: every hook fails.
    pub context: HookToolContext,
    /// Every directory agents can write now for the run. Asked at every launch.
    pub writable_roots: Rc<dyn Fn() -> LocalBoxFuture<'static, Result<Vec<HookRefusedRoot>>>>,
    /// The session's agent runs on another host (#1947: an SSH host), in this directory there (the
    /// session's own working directory on that host). The hooks still run here, on the daemon's host;
    /// the calls' paths are made relative to the workspace on the agent's host, a path outside it is
    /// `<outside>` in every payload mode, and a command hook is given no `ORRERY_WORKSPACE_DIR`: that
    /// directory is not on this host. Absent: the agent runs on this host, in the setup's workspace.
    pub agent_host: Option<String>,
    /// `hooks.http.allowedUrls` of the run's admitted configuration (#1942); nothing is allowed when absent.
    pub allowed_urls: Option<Vec<String>>,
    pub clock: Option<Rc<dyn Clock>>,
    /// Appends `hook.ran` to the run's log, durably, before the hook's answer is applied.
    pub ran: HookRanRecorder,
}

/// One hook run's answer: what it counts as, and whether it failed. Never anything it wrote.
struct HookRun {
    decision: HookDecisionValue,
    failed: bool,
    /// `permission.request` only: the note its taken answer carried, as the runner redacted it.
    note: Option<String>,
}

/// What asking an event's hooks came to.
struct Asked {
    decision: HookDecisionValue,
    entries: Vec<ToolHookEntry>,
    notes: Vec<HookAskNotesNotes>,
}

impl Asked {
    fn nothing() -> Self {
        Asked {
            decision: HookDecisionValue::Continue,
            entries: Vec::new(),
            notes: Vec::new(),
        }
    }
}

/// What a `hook.ran` record says of one run, over the hook and the event.
struct Ran {
    delivery_id: String,
    outcome: HookRanPayloadOutcome,
    decision: HookDecisionValue,
    reason_code: Option<&'static str>,
    attempts: i64,
    /// For a command: the runner's completion, what that still assures, and the program's exit code.
    ended: Option<(HookCompletion, Option<HookAssurance>, Option<i32>)>,
    duration_ms: Option<i64>,
}

/// A hook's note as an ask's card shows it: redacted by the run's redaction (after the runner's
/// own), trimmed, and cut to `HOOK_LIMITS.note_chars` at a character boundary. Empty: no note.
fn ask_card_note(text: &str, context: &HookEnvelopeScope) -> String {
    let redacted = context.secrets.text(text);
    // Bounded as the protocol counts it (`HookAskNotes`, JavaScript string length, so UTF-16
    // units), after redaction, which may lengthen it; whole characters only, never half a pair.
    let mut length = 0;
    let kept = string::trim(&redacted).chars().take_while(|char| {
        length += string::len(char.encode_utf8(&mut [0; 4]));
        length <= HOOK_LIMITS.note_chars
    });
    kept.collect()
}

/// A gate hook's delivery is of no recorded event: a fresh id for each run of it.
fn fresh_delivery_id(hook: &DeclaredHook) -> String {
    let cursor = HookJournalCursor {
        source: HookJournalCursorSource::Run,
        key: format!("gate:{}", crypto::random_uuid()),
        seq: 0,
        index: 0,
    };
    hook_delivery_id(&hook.r#ref, &cursor)
}

fn entry(hook: &DeclaredHook, decision: ToolHookStricter) -> ToolHookEntry {
    ToolHookEntry {
        hook_ref: hook.r#ref.clone(),
        hook_id: hook.definition.id.clone(),
        decision,
    }
}

/// `ask` or `deny`, when `decision` is one.
fn stricter(decision: HookDecisionValue) -> Option<ToolHookStricter> {
    match decision {
        HookDecisionValue::Ask => Some(ToolHookStricter::Ask),
        HookDecisionValue::Deny => Some(ToolHookStricter::Deny),
        _ => None,
    }
}

fn timeout_ms(hook: &DeclaredHook, event: HookEventName) -> i64 {
    hook_seconds(hook, event) * 1_000
}

/// The owner's `tool.pre` and `permission.request` hooks for one session. Clones share it.
#[derive(Clone)]
pub struct HookToolGate(Rc<Inner>);

struct Inner {
    options: HookToolGateOptions,
    clock: Rc<dyn Clock>,
    deadline_ms: i64,
    required_coverage: Vec<ToolHookName>,
    notes: RefCell<IndexMap<String, ToolHookAskNote>>,
}

impl HookToolGate {
    pub fn new(mut options: HookToolGateOptions) -> Result<Self> {
        if !feature_enabled(HOOKS_FLAG) {
            return Err(OrreryError::new(ErrorCode::NotSupported, HOOKS_OFF_MESSAGE));
        }
        // The workspace the calls' paths are relative to, and whether it is on another host (#1947).
        if let Some(root) = &options.agent_host {
            options.setup.workspace_root = root.clone();
            options.setup.remote_paths = true;
        }
        let budget = |event| {
            let hooks = declared(&options.hooks, event);
            1_000
                + hooks
                    .map(|hook| timeout_ms(hook, event) + HOOK_GATE_GRACE_MS)
                    .sum::<i64>()
        };
        let required = declared(&options.hooks, HookEventName::ToolPre)
            .filter(|hook| hook.definition.coverage == Some(HookDefinitionCoverage::Required))
            .map(|hook| ToolHookName {
                hook_ref: hook.r#ref.clone(),
                hook_id: hook.definition.id.clone(),
            });
        Ok(HookToolGate(Rc::new(Inner {
            clock: options.clock.clone().unwrap_or_else(system_clock),
            deadline_ms: budget(HookEventName::ToolPre).max(budget(HookEventName::PermissionRequest)),
            required_coverage: required.collect(),
            notes: RefCell::default(),
            options,
        })))
    }

    /// Whether any enabled hook is declared for either gate: a session with none need not be given this.
    pub fn active(&self) -> bool {
        let any = |event| declared(&self.0.options.hooks, event).next().is_some();
        any(HookEventName::ToolPre) || any(HookEventName::PermissionRequest)
    }

    /// The hooks whose `tool.pre` answer turned a call Orrery would have allowed into an ask, for the
    /// ask's `context.hook`; taken once.
    pub fn ask_note(&self, tool_call_id: Option<&str>) -> Option<ToolHookAskNote> {
        self.0.notes.borrow_mut().shift_remove(tool_call_id?)
    }
}

#[async_trait(?Send)]
impl ToolHooks for HookToolGate {
    fn deadline_ms(&self) -> i64 {
        self.0.deadline_ms
    }

    fn required_coverage(&self) -> &[ToolHookName] {
        &self.0.required_coverage
    }

    async fn tool_pre(&self, query: ToolPreQuery, signal: AbortSignal) -> Result<ToolPreAnswer> {
        let ToolPreQuery { call, decision } = query;
        let mut payload = self.0.call_payload(&call);
        payload.insert("decision".to_owned(), json!(decision.as_str()));
        payload.insert("basis".to_owned(), json!(call.basis.as_str()));
        let verdict = self.0.ask(HookEventName::ToolPre, payload, signal).await?;
        let hooks = verdict.entries;
        if verdict.decision == HookDecisionValue::Ask
            && decision == ToolPreDecision::Allow
            && let Some(tool_call_id) = call.tool_call_id
        {
            let asked = hooks.iter().filter(|hook| hook.decision == ToolHookStricter::Ask);
            let asked: Vec<HookAskNoteHooks> = asked
                .take(8)
                .map(|hook| HookAskNoteHooks {
                    hook_ref: hook.hook_ref.clone(),
                    hook_id: hook.hook_id.clone(),
                })
                .collect();
            if !asked.is_empty() {
                self.0.remember(tool_call_id, |note| note.hooks = Some(asked));
            }
        }
        Ok(ToolPreAnswer {
            decision: match stricter(verdict.decision) {
                Some(ToolHookStricter::Ask) => ToolHookDecision::Ask,
                Some(ToolHookStricter::Deny) => ToolHookDecision::Deny,
                None => ToolHookDecision::Continue,
            },
            hooks: (!hooks.is_empty()).then_some(hooks),
        })
    }

    fn permission_request(&self) -> Option<&dyn PermissionRequestHooks> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl PermissionRequestHooks for HookToolGate {
    async fn permission_request(
        &self,
        query: PermissionRequestQuery,
        signal: AbortSignal,
    ) -> Result<PermissionRequestAnswer> {
        let PermissionRequestQuery { call, options } = query;
        let mut payload = self.0.call_payload(&call);
        payload.insert("basis".to_owned(), json!(call.basis.as_str()));
        let options = options.into_iter().map(|option| {
            let id = if option.id.is_empty() { "option" } else { &option.id };
            json!({ "id": id, "label": option.label })
        });
        payload.insert("options".to_owned(), options.collect());
        let verdict = self.0.ask(HookEventName::PermissionRequest, payload, signal).await?;
        if verdict.decision != HookDecisionValue::Deny {
            if let Some(tool_call_id) = call.tool_call_id
                && !verdict.notes.is_empty()
            {
                self.0.remember(tool_call_id, |note| note.notes = Some(verdict.notes));
            }
            return Ok(PermissionRequestAnswer {
                decision: PermissionRequestDecision::Continue,
                hooks: None,
            });
        }
        let denied = verdict.entries.into_iter();
        let hooks: Vec<_> = denied.filter(|hook| hook.decision == ToolHookStricter::Deny).collect();
        Ok(PermissionRequestAnswer {
            decision: PermissionRequestDecision::Deny,
            hooks: (!hooks.is_empty()).then_some(hooks),
        })
    }
}

/// The enabled hooks of `hooks` that name `event`.
fn declared(hooks: &[DeclaredHook], event: HookEventName) -> impl Iterator<Item = &DeclaredHook> {
    hooks
        .iter()
        .filter(move |hook| hook.definition.enabled != Some(false) && hook_events(&hook.definition).contains(&event))
}

impl Inner {
    /// Keep what an ask's card is to carry, merged with what an earlier gate kept for the same call.
    fn remember(&self, tool_call_id: String, change: impl FnOnce(&mut ToolHookAskNote)) {
        let mut notes = self.notes.borrow_mut();
        let mut note = notes.shift_remove(&tool_call_id).unwrap_or_default();
        change(&mut note);
        while notes.len() >= ASK_NOTES {
            notes.shift_remove_index(0);
        }
        notes.insert(tool_call_id, note);
    }

    /// A call's title as a hook is shown it. For an agent on another host (#1947) the call's own paths
    /// and the workspace's root there are written in it as the envelope's `paths` has them (relative,
    /// or `<outside>`), so that host's layout is not in the title either. The rest of a title is the
    /// agent's own text, as on this host.
    fn title(&self, call: &ToolHookCall) -> String {
        let Some(root) = &self.options.agent_host else {
            return call.title.clone();
        };
        let root = root.trim_end_matches('/');
        let mut title = call.title.clone();
        let mut paths: Vec<&String> = call.paths.iter().filter(|path| !path.is_empty()).collect();
        paths.sort_by_key(|path| Reverse(string::len(path)));
        for path in paths {
            let relative = workspace_relative_path(path, Some(root));
            let shown = match relative.as_deref() {
                None => HOOK_OUTSIDE_PATH,
                Some("") => ".",
                Some(relative) => relative,
            };
            title = title.replace(path.as_str(), shown);
        }
        if root.is_empty() {
            return title;
        }
        title.replace(&format!("{root}/"), "").replace(root, ".")
    }

    fn call_payload(&self, call: &ToolHookCall) -> JsonObject {
        let mut payload = JsonObject::new();
        let mut set = |key: &str, value: Json| payload.insert(key.to_owned(), value);
        if let Some(id) = call.tool_call_id.as_ref().filter(|id| !id.is_empty()) {
            set("toolCallId", json!(id));
        }
        let named = [&call.tool, &call.kind].into_iter().find(|name| !name.is_empty());
        set("tool", json!(named.map_or("tool", String::as_str)));
        if !call.kind.is_empty() {
            set("kind", json!(call.kind));
        }
        set("title", hook_text(&self.title(call)));
        let paths: Vec<&String> = call.paths.iter().filter(|path| !path.is_empty()).collect();
        set("paths", json!(paths));
        payload
    }

    /// Ask every hook of `name` that takes this call; the strictest answer, by `run_gates`.
    async fn ask(self: &Rc<Self>, name: HookEventName, payload: JsonObject, signal: AbortSignal) -> Result<Asked> {
        let failure = hook_failure_decision(name, None);
        let context = (self.options.context)();
        let Some((context, step_id)) = context.and_then(|context| {
            let step = context.step.as_ref()?.id.clone();
            Some((Rc::new(context), step))
        }) else {
            // No run or step to show a hook: every hook that could apply counts as failed.
            let mut hooks = declared(&self.options.hooks, name).peekable();
            if hooks.peek().is_none() {
                return Ok(Asked::nothing());
            }
            let denied = failure == HookDecisionValue::Deny;
            let entries = hooks.filter(|_| denied).map(|hook| entry(hook, ToolHookStricter::Deny));
            return Ok(Asked {
                decision: failure,
                entries: entries.take(8).collect(),
                notes: Vec::new(),
            });
        };
        let ids = LifecycleEventIds::step(context.run.id.clone(), step_id);
        let event = gate_event(name, &iso_from_ms(self.clock.now()), ids, payload);
        let matched: IndexMap<String, Rc<DeclaredHook>> = declared(&self.options.hooks, name)
            .filter(|hook| hook_matches(hook, name, &event.payload, Some(&context)))
            .map(|hook| (hook.r#ref.clone(), Rc::new(hook.clone())))
            .collect();
        let Some(longest) = matched.values().map(|hook| timeout_ms(hook, name)).max() else {
            return Ok(Asked::nothing());
        };
        let told: Rc<RefCell<HashSet<String>>> = Rc::default();
        let written: Rc<RefCell<HashMap<String, String>>> = Rc::default();
        let gates = matched.values().map(|hook| -> Rc<dyn Gate> {
            Rc::new(AskedToolHook {
                gate: self.clone(),
                hook: hook.clone(),
                context: context.clone(),
                told: told.clone(),
                written: written.clone(),
            })
        });
        let gates: Vec<Rc<dyn Gate>> = gates.collect();
        // A hook its gate gave up on before the runner returned: recorded as a timeout, best effort.
        let late = {
            let (inner, context, matched) = (self.clone(), context.clone(), matched.clone());
            move |gate_id: &str| {
                let Some(hook) = matched.get(gate_id).cloned() else {
                    return;
                };
                let (inner, context) = (inner.clone(), context.clone());
                orrery_base::spawn(async move {
                    let ran = Ran {
                        delivery_id: fresh_delivery_id(&hook),
                        outcome: HookRanPayloadOutcome::Timeout,
                        decision: failure,
                        reason_code: Some(HookFailureReason::Timeout.as_str()),
                        attempts: 1,
                        ended: None,
                        duration_ms: None,
                    };
                    let _ = inner.record(&hook, name, &context, ran).await;
                });
            }
        };
        let options = RunGatesOptions {
            timeout_ms: u64::try_from(longest + HOOK_GATE_GRACE_MS).unwrap_or_default(),
            signal: Some(signal),
            failed: Some(Rc::new(move |failed| {
                if failed.reason == GateFailureReason::Timeout && !told.borrow().contains(&failed.gate_id) {
                    late(&failed.gate_id);
                }
            })),
        };
        let verdict = run_gates(event, HookDecisionValue::Continue, &gates, &options).await?;
        let mut entries = Vec::new();
        let answers = verdict
            .answers
            .iter()
            .map(|given| (&given.gate_id, given.answer.decision));
        let failures = verdict
            .failures
            .iter()
            .map(|failed| (&failed.gate_id, Some(failed.counted)));
        for (gate_id, decision) in answers.chain(failures) {
            if let Some((hook, decision)) = matched.get(gate_id).zip(decision.and_then(stricter)) {
                entries.push(entry(hook, decision));
            }
        }
        entries.truncate(8);
        // Notes only from answers taken, and only for an ask that still reaches the person.
        let mut notes = Vec::new();
        if name == HookEventName::PermissionRequest && verdict.decision == HookDecisionValue::Continue {
            for answer in &verdict.answers {
                let written = written.borrow();
                let Some((hook, text)) = matched.get(&answer.gate_id).zip(written.get(&answer.gate_id)) else {
                    continue;
                };
                let note = ask_card_note(text, &context);
                if !note.is_empty() {
                    notes.push(HookAskNotesNotes {
                        hook_ref: hook.r#ref.clone(),
                        hook_id: hook.definition.id.clone(),
                        note,
                    });
                }
            }
        }
        notes.truncate(8);
        Ok(Asked {
            decision: verdict.decision,
            entries,
            notes,
        })
    }

    async fn record(
        &self,
        hook: &DeclaredHook,
        name: HookEventName,
        context: &HookEnvelopeScope,
        ran: Ran,
    ) -> Result<()> {
        let completion = |completion: HookCompletion| HookRanPayloadCompletion::parse(completion.as_str());
        let mut payload = HookRanPayload::new(
            hook.r#ref.clone(),
            hook.definition.id.clone(),
            name.as_str().to_owned(),
            ran.delivery_id,
            ran.outcome,
            ran.attempts,
        );
        payload.step_run_id = context.step.as_ref().map(|step| step.id.clone());
        payload.handler = HookRanPayloadHandler::parse(hook_handler_kind(&hook.definition).as_str());
        payload.decision = HookRanPayloadDecision::parse(ran.decision.as_str());
        payload.reason_code = ran.reason_code.map(str::to_owned);
        payload.completion = ran.ended.and_then(|(ended, ..)| completion(ended));
        payload.assurance = ran.ended.and_then(|(_, assurance, _)| assurance);
        payload.exit_code = ran.ended.map(|(.., code)| code.map(i64::from));
        payload.duration_ms = ran.duration_ms.map(|ms| ms.max(0));
        (self.options.ran)(context.run.id.clone(), payload).await
    }
}

/// One hook of a call, as the gate `run_gates` asks.
struct AskedToolHook {
    gate: Rc<Inner>,
    hook: Rc<DeclaredHook>,
    context: Rc<HookEnvelopeScope>,
    /// The hooks whose run was recorded.
    told: Rc<RefCell<HashSet<String>>>,
    /// The notes hooks answered with.
    written: Rc<RefCell<HashMap<String, String>>>,
}

#[async_trait(?Send)]
impl Gate for AskedToolHook {
    fn id(&self) -> &str {
        &self.hook.r#ref
    }

    async fn gate(
        &self,
        event: RawLifecycleEvent,
        _current: HookDecisionValue,
        signal: AbortSignal,
    ) -> Result<Option<Json>> {
        let ran = self.run(&event, signal).await?;
        self.told.borrow_mut().insert(self.hook.r#ref.clone());
        if ran.failed {
            return Err(OrreryError::plain("the hook failed"));
        }
        if let Some(note) = ran.note {
            self.written.borrow_mut().insert(self.hook.r#ref.clone(), note);
        }
        Ok(Some(to_value(&HookDecisionObject {
            decision: Some(ran.decision),
            ..HookDecisionObject::default()
        })))
    }
}

impl AskedToolHook {
    /// Run the hook once, record `hook.ran`, and say what it counts as. Fails only when `signal` was
    /// aborted or the record could not be written, never for the hook's own reasons.
    async fn run(&self, event: &RawLifecycleEvent, signal: AbortSignal) -> Result<HookRun> {
        // One id for this run of this hook: in its envelope and its `hook.ran`.
        let delivery_id = fresh_delivery_id(&self.hook);
        let definition = &self.hook.definition;
        if definition.http.is_some() {
            return self.run_http(event, delivery_id, signal).await;
        }
        if definition.mcp.is_some() || definition.orrery.is_some() {
            return self.run_tool(event, delivery_id, signal).await;
        }
        self.run_command(event, delivery_id, signal).await
    }

    fn delivery(delivery_id: &str) -> HookEnvelopeDelivery {
        HookEnvelopeDelivery {
            id: delivery_id.to_owned(),
            redelivery: false,
        }
    }

    /// Record a run that did not start.
    async fn refused(&self, name: HookEventName, delivery_id: String, reason: &'static str) -> Result<HookRun> {
        let ran = Ran {
            delivery_id,
            outcome: HookRanPayloadOutcome::Failed,
            decision: hook_failure_decision(name, None),
            reason_code: Some(reason),
            attempts: 0,
            ended: None,
            duration_ms: None,
        };
        self.failed(name, ran).await
    }

    async fn failed(&self, name: HookEventName, ran: Ran) -> Result<HookRun> {
        let decision = ran.decision;
        self.gate.record(&self.hook, name, &self.context, ran).await?;
        Ok(HookRun {
            decision,
            failed: true,
            note: None,
        })
    }

    async fn run_tool(&self, event: &RawLifecycleEvent, delivery_id: String, signal: AbortSignal) -> Result<HookRun> {
        // A tool hook's answer is never a decision: a call that succeeded is no objection (#1943).
        let options = &self.gate.options;
        let ask = HookGateAsk {
            setup: &options.setup,
            variables: &options.variables,
            allowed_urls: None,
            run: Some(&self.context),
            delivery_id: delivery_id.clone(),
            seconds: hook_seconds(&self.hook, event.name),
            grace_ms: 0,
            signal: &signal,
        };
        if let Err(reason) = ask_hook_tool(&self.hook, event, &ask).await? {
            return self.refused(event.name, delivery_id, reason).await;
        }
        let ran = Ran {
            delivery_id,
            outcome: HookRanPayloadOutcome::Ok,
            decision: HookDecisionValue::Continue,
            reason_code: None,
            attempts: 1,
            ended: None,
            duration_ms: None,
        };
        self.gate.record(&self.hook, event.name, &self.context, ran).await?;
        Ok(HookRun {
            decision: HookDecisionValue::Continue,
            failed: false,
            note: None,
        })
    }

    async fn run_command(
        &self,
        event: &RawLifecycleEvent,
        delivery_id: String,
        signal: AbortSignal,
    ) -> Result<HookRun> {
        let (name, hook, options) = (event.name, &*self.hook, &self.gate.options);
        let setup = &options.setup;
        let roots = async || (options.writable_roots)().await;
        let launched = match hook_launch(hook, setup, &options.variables, roots).await {
            Ok(launched) => launched,
            // An untrusted, revoked or edited hook, or one an agent could have written: a failed hook.
            Err(refused) => return self.refused(name, delivery_id, refused.as_str()).await,
        };
        let context = Some((*self.context).clone());
        let envelope = match setup.envelope(hook, event, Self::delivery(&delivery_id), context) {
            Ok(envelope) => envelope,
            Err(reason) => return self.refused(name, delivery_id, reason.as_str()).await,
        };
        let Ok(args) = command_args(hook, &options.variables) else {
            let reason = HookFailureReason::ContextUnavailable;
            return self.refused(name, delivery_id, reason.as_str()).await;
        };
        let launch = HookCommandLaunch {
            event,
            delivery_id: delivery_id.clone(),
            launched,
            args,
            envelope,
            on_failure: None,
        };
        let runner = HookRunnerOptions {
            signal: Some(signal),
            ..HookRunnerOptions::new(setup.slots.clone())
        };
        let Ok(result) = setup.run_command(setup.command_request(hook, launch), runner).await else {
            let reason = HookFailureReason::HandlerError;
            return self.refused(name, delivery_id, reason.as_str()).await;
        };
        // The one place the answer is read: only an accepted end counts.
        let mut ran = Ran::of(delivery_id, &result);
        match judge_command_gate_result(result) {
            Err(reason) => {
                ran.decision = hook_failure_decision(name, None);
                ran.reason_code = Some(reason);
                self.failed(name, ran).await
            }
            Ok(answer) => {
                ran.decision = answer.decision.unwrap_or(HookDecisionValue::Continue);
                self.answered(name, ran, answer.note).await
            }
        }
    }

    /// Record a run whose answer is taken.
    async fn answered(&self, name: HookEventName, ran: Ran, note: Option<String>) -> Result<HookRun> {
        let decision = ran.decision;
        self.gate.record(&self.hook, name, &self.context, ran).await?;
        Ok(HookRun {
            decision,
            failed: false,
            note: note.filter(|_| name == HookEventName::PermissionRequest),
        })
    }

    /// One `http` hook, once (#1942): trusted afresh, the allow-list at the send, a whole answer only.
    async fn run_http(&self, event: &RawLifecycleEvent, delivery_id: String, signal: AbortSignal) -> Result<HookRun> {
        let (name, hook, options) = (event.name, &*self.hook, &self.gate.options);
        let setup = &options.setup;
        let launch = match hook_http_launch(hook, &setup.trust, &options.variables).await {
            Ok(launch) => launch,
            Err(refused) => return self.refused(name, delivery_id, refused.as_str()).await,
        };
        let context = Some((*self.context).clone());
        let envelope = match setup.envelope(hook, event, Self::delivery(&delivery_id), context) {
            Ok(envelope) => envelope,
            Err(reason) => return self.refused(name, delivery_id, reason.as_str()).await,
        };
        let input = HookHttpInput {
            event: name,
            delivery_id: delivery_id.clone(),
            envelope,
            timeout_seconds: hook_seconds(hook, name),
            allowed_urls: options.allowed_urls.as_deref(),
        };
        let runner = HookHttpOptions {
            secrets: setup.secrets.clone(),
            signal: Some(signal),
            confirm_trust: Some(launch.confirm_trust),
            ..HookHttpOptions::default()
        };
        let result = match hook_http_request(hook, input) {
            Ok(request) => HookHttpSettings::post(setup.http.as_ref(), request, runner).await,
            Err(error) => Err(error),
        };
        let Ok(result) = result else {
            let reason = HookFailureReason::HandlerError;
            return self.refused(name, delivery_id, reason.as_str()).await;
        };
        let mut ran = Ran {
            delivery_id,
            outcome: HookRanPayloadOutcome::Ok,
            decision: HookDecisionValue::Continue,
            reason_code: None,
            attempts: 1,
            ended: None,
            duration_ms: Some(result.duration_ms),
        };
        let timed_out = result.outcome == HookCommandOutcome::Timeout;
        let sent = result.sent != HookHttpSent::No;
        match judge_hook_http_gate_result(result) {
            Err(reason) => {
                ran.outcome = match timed_out {
                    true => HookRanPayloadOutcome::Timeout,
                    false => HookRanPayloadOutcome::Failed,
                };
                ran.decision = hook_failure_decision(name, None);
                ran.reason_code = Some(reason);
                ran.attempts = i64::from(sent);
                self.failed(name, ran).await
            }
            Ok(answer) => {
                ran.decision = answer.decision.unwrap_or(HookDecisionValue::Continue);
                if ran.decision != HookDecisionValue::Continue {
                    ran.outcome = HookRanPayloadOutcome::Blocked;
                }
                self.answered(name, ran, answer.note).await
            }
        }
    }
}

impl Ran {
    /// What the runner's result says of a command's run.
    fn of(delivery_id: String, result: &HookCommandResult) -> Self {
        let accepted = hook_completion_accepted(result.completion, result.assurance);
        Ran {
            delivery_id,
            outcome: match result.outcome {
                HookCommandOutcome::Ok if accepted => HookRanPayloadOutcome::Ok,
                HookCommandOutcome::Blocked if accepted => HookRanPayloadOutcome::Blocked,
                HookCommandOutcome::Timeout if accepted => HookRanPayloadOutcome::Timeout,
                // An end that was not accepted is a failure, whatever the program answered.
                _ => HookRanPayloadOutcome::Failed,
            },
            decision: result.decision,
            reason_code: None,
            attempts: i64::from(result.completion != HookCompletion::NotStarted),
            ended: Some((result.completion, result.assurance, result.exit_code)),
            duration_ms: Some(result.duration_ms),
        }
    }
}
