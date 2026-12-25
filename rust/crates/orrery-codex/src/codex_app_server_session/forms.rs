//! Codex's questions and an MCP server's own form, put to a person (#1170).

use std::rc::Rc;

use orrery_base::{AbortController, AbortSignal, Result, Timeout};
use orrery_contracts::agents::{
    AboutElicitation, ElicitationAnswer, ElicitationForm, PermissionInfo, PermissionInvocation,
};
use orrery_guards::judged_lane::AdviceAsk;
use orrery_model::permission::JudgedDecision;
use orrery_model::permission_types::JudgedAdviceKind;
use orrery_sys::crypto::random_uuid;
use serde_json::{Map, Value, json};

use crate::codex_app_server_client::{CodexAnswer, CodexGuardedResult};
use crate::codex_app_server_questions::{
    CodexMcpFormCall, codex_mcp_form, codex_mcp_form_response, codex_question_call, codex_question_form,
    codex_question_response,
};
use crate::json::{safe_integer, stringify, text};
use crate::start::start;

use super::asks::SubagentAsk;
use super::state::{ActiveTurn, Connection, RunningMcpCall, Session};

type Valid = Rc<dyn Fn() -> bool>;

/// One form for a person: from the thread `from` and its turn `turn`, which must be the session's
/// live turn or a subagent turn running for it (#1183).
struct AskedForm {
    from: String,
    turn: String,
    form: ElicitationForm,
    about: AboutElicitation,
    /// Aborted once Codex withdrew the request.
    withdrawn: AbortSignal,
    /// Whether the call the form came from still runs.
    bound: Valid,
    wait_ms: Option<u64>,
}

/// A person's answer, which keeps its authority only while `valid` holds: the client checks it
/// again in the same tick it writes the answer (`CodexGuardedResult`), so a request retired after
/// the person answered gets the no-answer result instead.
struct Answered {
    answer: ElicitationAnswer,
    valid: Valid,
}

impl Answered {
    fn guarded(&self, value: Value, fallback: Value) -> CodexAnswer {
        let valid = self.valid.clone();
        CodexAnswer::Guarded(CodexGuardedResult {
            value,
            fallback,
            valid: Box::new(move || valid()),
        })
    }
}

fn action(answer: &ElicitationAnswer) -> &'static str {
    match answer {
        ElicitationAnswer::Accept { .. } => "accept",
        ElicitationAnswer::Decline => "decline",
    }
}

impl Session {
    /// Puts a form to a person for the live turn on `c` (#1170): Codex's question or an MCP server's
    /// own form. The error is why there is no answer: nobody to ask, the turn moved on, Codex
    /// withdrew the request, the originating call ended, or `wait_ms` ran out. Only
    /// `ask_elicitation` answers; Orrery's policy, its rules and the judge are never consulted.
    async fn ask_form(
        self: &Rc<Self>,
        c: &Rc<Connection>,
        asked: AskedForm,
    ) -> std::result::Result<Answered, &'static str> {
        let turn = self.live_turn(c).ok_or("no-live-turn")?;
        let known = turn.known_turn_id().await;
        let turn_id = known.filter(|_| self.turn_is_live(c, &turn)).ok_or("no-live-turn")?;
        // A code review is unattended and read-only (#1176): nobody is asked anything during one.
        if turn.review {
            return Err("review");
        }
        let sub = if asked.from == self.thread_id() {
            if asked.turn != turn_id {
                return Err("not-the-live-turn");
            }
            None
        } else {
            let asking = self
                .subagent(&asked.from)
                .and_then(|sub| SubagentAsk::of(sub, &turn_id));
            Some(
                asking
                    .filter(|sub| sub.turn_id == asked.turn)
                    .ok_or("not-the-live-turn")?,
            )
        };
        let child_live = sub.as_ref().and_then(|sub| sub.live.clone());
        if child_live.as_ref().is_some_and(AbortSignal::aborted) || self.turn_was_cancelled(&asked.turn) {
            return Err("not-the-live-turn");
        }
        if asked.withdrawn.aborted() {
            return Err("withdrawn");
        }
        if !(asked.bound)() {
            return Err("call-ended");
        }
        let ask = self.opts().ask_elicitation.clone().ok_or("no-answerer")?;
        // A non-blocking question is answered with nothing once its time runs out, as Codex's own
        // terminal UI does; the person's open question is withdrawn with it.
        let expired = AbortController::new();
        let _timer = asked.wait_ms.map(|ms| {
            let expired = expired.clone();
            Timeout::new(ms, move || expired.abort_default())
        });
        let (asks, out_of_time) = (turn.asks.signal(), expired.signal());
        let signals = [&asks, &out_of_time, &asked.withdrawn];
        let signal = AbortSignal::any(signals.into_iter().chain(&child_live));
        let invocation = PermissionInvocation {
            session_id: self.setup.id.clone(),
            turn_id,
            invocation_id: random_uuid(),
            signal: signal.clone(),
            on_answer_note: None,
            on_note: None,
        };
        let valid: Valid = Rc::new({
            let (session, c, turn, signal) = (self.clone(), c.clone(), turn.clone(), signal.clone());
            let (ask_turn, bound) = (asked.turn.clone(), asked.bound.clone());
            move || {
                session.turn_is_live(&c, &turn)
                    && !signal.aborted()
                    && !session.turn_was_cancelled(&ask_turn)
                    && sub.as_ref().is_none_or(SubagentAsk::still_runs)
                    && bound()
            }
        });
        let answer = if signal.aborted() {
            None
        } else {
            // Whoever asks goes on to close their question once the signal says so.
            let answer = start(ask(asked.form, invocation, asked.about));
            match signal.race(answer).await {
                Err(_) => None,
                Ok(Ok(answer)) => answer,
                Ok(Err(failure)) => {
                    // As for a permission ask: a host that cannot hold or record the question fails
                    // the turn; a late failure of a retired one fails nothing.
                    if valid() {
                        turn.fail(failure);
                        self.request_cancel("question callback failed");
                    }
                    return Err("ask-failed");
                }
            }
        };
        if out_of_time.aborted() {
            return Err("timed-out");
        }
        if asked.withdrawn.aborted() {
            return Err("withdrawn");
        }
        let answer = answer.ok_or("unanswered")?;
        if !valid() {
            return Err("turn-ended");
        }
        Ok(Answered { answer, valid })
    }

    /// Codex's `request_user_input` call (#1170): its questions as one form for a person, answered in
    /// Codex's own shape. Anything but a person's answer (a decline, no answer, a question Orrery
    /// does not show, a turn that ended) answers nothing, which Codex tells the model. The answer is
    /// bound to this request and its turn up to the moment it is written.
    pub async fn answer_question(
        self: &Rc<Self>,
        c: &Rc<Connection>,
        params: &Value,
        withdrawn: AbortSignal,
    ) -> Result<CodexAnswer> {
        let done = |why: &str| {
            self.on_permission(PermissionInfo {
                title: "Codex asks".to_owned(),
                decision: format!("codex-question:{why}"),
                ..PermissionInfo::default()
            });
            self.logger().debug("Codex question answered", json!({ "why": why }));
        };
        let call = match codex_question_call(params) {
            Ok(call) => call,
            Err(problem) => {
                done("refused");
                self.logger().warn(
                    "Codex asked a question Orrery cannot read; it is answered with nothing",
                    json!({ "why": problem }),
                );
                return Ok(codex_question_response(&[], None).into());
            }
        };
        let nothing = codex_question_response(&call.questions, None);
        let form = match codex_question_form(&call.questions) {
            Ok(form) => form,
            Err(refused) => {
                done("refused");
                self.logger().warn(
                    "Codex asked a question Orrery does not show; it is answered with nothing",
                    json!({ "why": refused }),
                );
                return Ok(nothing.into());
            }
        };
        let asked = AskedForm {
            from: call.thread_id,
            turn: call.turn_id,
            form,
            about: AboutElicitation {
                tool_call_id: Some(call.item_id),
                judged: None,
            },
            withdrawn,
            bound: Rc::new(|| true),
            wait_ms: call.wait_ms,
        };
        Ok(match self.ask_form(c, asked).await {
            Ok(answered) => {
                done(action(&answered.answer));
                let value = codex_question_response(&call.questions, Some(&answered.answer));
                answered.guarded(value, nothing)
            }
            Err(why) => {
                done(why);
                nothing.into()
            }
        })
    }

    /// An MCP server's own form (#1170), from a server Orrery configured, put to a person in the live
    /// turn. The form names no call, so it is bound to the one call of that server Codex started in
    /// that turn and has not finished: with none, or several (which one asks is unknown), it is
    /// declined unasked, and the answer is given only while that very call runs. One Orrery does not
    /// show is declined, nobody asked; no answer is a cancel.
    pub async fn answer_mcp_form(
        self: &Rc<Self>,
        c: &Rc<Connection>,
        params: &Value,
        withdrawn: AbortSignal,
    ) -> Result<CodexAnswer> {
        let done = |why: &str, title: &str| {
            self.on_permission(PermissionInfo {
                title: title.to_owned(),
                decision: format!("mcp-question:{why}"),
                ..PermissionInfo::default()
            });
            self.logger().debug("MCP server's form answered", json!({ "why": why }));
        };
        let decline = || Ok(codex_mcp_form_response(Some(&ElicitationAnswer::Decline)).into());
        let servers = self.setup.mcp_names.iter().cloned().collect();
        let call = match codex_mcp_form(params, &servers) {
            Ok(call) => call,
            Err(refused) => {
                done("refused", "MCP server form");
                self.logger().warn(
                    "an MCP server asked for a form Orrery does not show; it is declined",
                    json!({ "why": refused.refused }),
                );
                return decline();
            }
        };
        let title = format!("{}: form", call.server_name);
        let turn = self.active();
        let calls = turn.as_ref().map(|turn| calls_of(turn, &call)).unwrap_or_default();
        let (Some(turn), [(key, source)]) = (turn, calls.as_slice()) else {
            done("refused", &title);
            self.logger().warn(
                if calls.is_empty() {
                    "an MCP server asked for a form outside any call of its own; it is declined"
                } else {
                    "an MCP server asked for a form while several of its calls run; which one asks is unknown, so it \
                     is declined"
                },
                json!({ "server": call.server_name }),
            );
            return decline();
        };
        let bound: Valid = Rc::new({
            let (session, turn, key, source) = (self.clone(), turn.clone(), key.clone(), source.clone());
            move || {
                session.is_active(&turn)
                    && turn
                        .mcp_calls
                        .borrow()
                        .get(&key)
                        .is_some_and(|call| Rc::ptr_eq(call, &source))
            }
        });
        let judged = self.advise_on_form(&turn, &call, &withdrawn).await?;
        if judged.is_some() {
            done("judged:advisory", &title);
        }
        let asked = AskedForm {
            from: call.thread_id,
            turn: call.turn_id,
            form: call.form,
            about: AboutElicitation {
                tool_call_id: None,
                judged,
            },
            withdrawn,
            bound,
            wait_ms: None,
        };
        let cancel = codex_mcp_form_response(None);
        Ok(match self.ask_form(c, asked).await {
            Ok(answered) => {
                done(action(&answered.answer), &title);
                let value = codex_mcp_form_response(Some(&answered.answer));
                answered.guarded(value, cancel)
            }
            Err(why) => {
                done(why, &title);
                cancel.into()
            }
        })
    }

    /// The judge's advice on the form (#1187), shown on it: the person still fills it in or not, and
    /// no answer comes from it. Only the server's name is Orrery's own (a server Orrery configured);
    /// its message and fields are what the server wrote, and are labelled so in what the judge is
    /// shown.
    async fn advise_on_form(
        &self,
        turn: &ActiveTurn,
        call: &CodexMcpFormCall,
        withdrawn: &AbortSignal,
    ) -> Result<Option<JudgedDecision>> {
        let Some(advice) = &self.setup.lanes.elicitation else {
            return Ok(None);
        };
        // A form inside a turn that holds a protected value, or one whose step context is unknown, is
        // not shown to the judge (#363): what the server wrote may repeat that value, which is not a
        // process secret and so is not redacted. The person's form is the same either way. Any
        // protected value listed for the step holds advice too, whatever the form says: a search of
        // the form's text could miss a value written differently, so absence is never inferred from
        // one.
        let disclosable = turn
            .protection
            .as_ref()
            .is_some_and(|step| !step.sensitive && step.values.is_empty());
        if self.opts().ask_elicitation.is_none() || turn.review || !disclosable {
            return Ok(None);
        }
        let ask = AdviceAsk {
            about: JudgedAdviceKind::Elicitations,
            title: format!("A form from MCP server {}", call.server_name),
            evidence: form_evidence(call),
        };
        let policy = (self.setup.policy_for_ask)().await?;
        let signal = AbortSignal::any([&turn.asks.signal(), withdrawn]);
        Ok(advice.advise(&policy, &ask, &signal).await)
    }

    /// One request to a person, kept until it is answered so that Codex can withdraw it.
    pub async fn form_request(
        self: &Rc<Self>,
        c: &Rc<Connection>,
        request_id: &Value,
        handle: impl AsyncFnOnce(AbortSignal) -> Result<CodexAnswer>,
    ) -> Result<CodexAnswer> {
        let key = stringify(request_id);
        let withdrawn = AbortController::new();
        let signal = withdrawn.signal();
        c.open_forms.borrow_mut().insert(key.clone(), withdrawn);
        let forget = {
            let (c, signal) = (c.clone(), signal.clone());
            move || {
                let mut open = c.open_forms.borrow_mut();
                if open.get(&key).is_some_and(|open| open.signal().same_as(&signal)) {
                    open.remove(&key);
                }
            }
        };
        match handle(signal.clone()).await {
            Ok(CodexAnswer::Guarded(CodexGuardedResult { value, fallback, valid })) => {
                Ok(CodexAnswer::Guarded(CodexGuardedResult {
                    value,
                    fallback,
                    valid: Box::new(move || {
                        forget();
                        !signal.aborted() && valid()
                    }),
                }))
            }
            settled @ (Ok(CodexAnswer::Value(_)) | Err(_)) => {
                forget();
                settled
            }
        }
    }
}

/// Codex says it resolved a request itself (`serverRequest/resolved`): a person's answer to it no
/// longer counts. The error is what is wrong with what it said.
pub(super) fn form_withdrawn(c: &Connection, params: &Value) -> std::result::Result<(), &'static str> {
    if text(params, "threadId").is_none() {
        return Err("a resolved request without its thread");
    }
    let id = params
        .get("requestId")
        .filter(|id| id.is_string() || safe_integer(Some(id)).is_some())
        .ok_or("a resolved request without its id")?;
    let open = c.open_forms.borrow().get(&stringify(id)).cloned();
    if let Some(open) = open {
        open.abort_default();
    }
    Ok(())
}

/// The calls of the form's server that run in the form's turn.
fn calls_of(turn: &ActiveTurn, call: &CodexMcpFormCall) -> Vec<(String, Rc<RunningMcpCall>)> {
    let calls = turn.mcp_calls.borrow();
    let of_server =
        |running: &RunningMcpCall| running.call.turn_id == call.turn_id && running.call.server == call.server_name;
    calls
        .iter()
        .filter(|(_, running)| of_server(running))
        .map(|(key, running)| (key.clone(), running.clone()))
        .collect()
}

fn form_evidence(call: &CodexMcpFormCall) -> Map<String, Value> {
    let fields: Vec<Value> = call
        .form
        .fields
        .iter()
        .map(|field| {
            let mut shown = Map::new();
            shown.insert("key".to_owned(), field.key().into());
            if let Some(title) = field.title().filter(|title| !title.is_empty()) {
                shown.insert("title".to_owned(), title.into());
            }
            shown.insert("kind".to_owned(), field.kind().into());
            if let orrery_model::generated::model_elicitation::ElicitationField::Text(text) = field
                && let Some(format) = &text.format
            {
                shown.insert("format".to_owned(), format.as_str().into());
            }
            Value::Object(shown)
        })
        .collect();
    let claimed = json!({ "message": call.form.message, "fields": fields });
    [
        ("configuredServer".to_owned(), call.server_name.as_str().into()),
        ("claimedByServer".to_owned(), claimed),
    ]
    .into_iter()
    .collect()
}
