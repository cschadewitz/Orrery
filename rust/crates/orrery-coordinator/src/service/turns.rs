//! A turn from its start to `turn.finished`, and what it streams to the owner on the way.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortReason, ErrorCode, OrreryError, Promise, Result, Subscription, Timeout};
use orrery_contracts::acp::{ContentBlock, SessionUpdate, StopReason};
use orrery_contracts::agents::{PromptInput, PromptOptions};
use orrery_js::string;
use orrery_model::*;
use orrery_protocol::{CoordinatorUpdateItem, CoordinatorUpdateItemText};

use super::{CoordinatorService, CoordinatorServiceConfig, Live, RunningTurn, by_daemon, clip, short_code};
use crate::coordinator_model::CoordinatorChange;
use crate::gateway::error_code;
use crate::host::{COORDINATOR_NO_SLOT, HostedSession};

/// Every coordinator slot is held.
pub(super) fn is_no_slot(error: &OrreryError) -> bool {
    error
        .detail("reason")
        .is_some_and(|reason| reason.as_str() == Some(COORDINATOR_NO_SLOT))
}

fn cancelled() -> OrreryError {
    OrreryError::new(ErrorCode::Cancelled, "cancelled")
}

/// The text of an `agent_message_chunk` that has some.
pub(super) fn agent_text(update: &SessionUpdate) -> Option<&str> {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => match &chunk.content {
            ContentBlock::Text(content) if !content.text.is_empty() => Some(&content.text),
            _ => None,
        },
        _ => None,
    }
}

/// What a turn's exchange with the agent leaves behind, however it ended.
#[derive(Default)]
struct Exchange {
    said: Rc<RefCell<String>>,
    session: Option<HostedSession>,
    listening: Option<Subscription>,
}

/// How a turn ended, and the code its record carries.
type Ending = (CoordinatorTurnEnd, Option<String>);

impl CoordinatorService {
    /// Run `turn` in the background. `text` is what it tells the agent, for a turn a message started.
    pub(super) fn start_turn(
        &self,
        live: &Rc<Live>,
        turn: RunningTurn,
        config: CoordinatorServiceConfig,
        text: String,
    ) {
        let turn = Rc::new(turn);
        *live.turn.borrow_mut() = Some(turn.clone());
        live.idle.take();
        let (me, live, running) = (self.clone(), live.clone(), turn.clone());
        *turn.done.borrow_mut() = Promise::spawn(async move { me.run_turn(&live, &running, &config, &text).await });
    }

    async fn run_turn(&self, live: &Rc<Live>, turn: &Rc<RunningTurn>, config: &CoordinatorServiceConfig, text: &str) {
        let mut exchange = Exchange::default();
        let (outcome, mut code) = match self.converse(live, turn, config, text, &mut exchange).await {
            Ok(ending) => ending,
            Err(_) if turn.aborted() => (CoordinatorTurnEnd::Cancelled, None),
            Err(error) => {
                self.warn("coordinator turn failed", &live.thread_id, &error);
                // A session whose turn failed may be broken: the next turn opens a fresh one.
                self.close_session(live).await;
                let code = match is_no_slot(&error) {
                    true => COORDINATOR_NO_SLOT.to_owned(),
                    false => error_code(&error),
                };
                (CoordinatorTurnEnd::Failed, Some(code))
            }
        };
        let Exchange {
            said,
            session,
            listening,
        } = exchange;
        drop(listening);
        if outcome == CoordinatorTurnEnd::Cancelled
            && let Some(AbortReason::Text(why)) = turn.abort.signal().reason()
            && !why.is_empty()
        {
            code = Some(why.to_string());
        }
        // From here on no answer is delivered into this turn, and calls still out are recorded unanswered.
        turn.ended.set(true);
        let unanswered = turn.outstanding.take();
        self.flush(live, turn);
        let said = said.take();
        let recorded = async {
            // How each settled call's delivery came out is recorded first, so it lands before the turn's end.
            for settled in turn.settling.take() {
                settled.await;
            }
            for (call_id, entry) in unanswered {
                let journaled = entry.journaled.borrow().clone();
                match journaled {
                    None => {
                        let mut result = CoordinatorEventToolResult::new(call_id, CoordinatorToolOutcome::Error);
                        result.code = Some("turn-ended".to_owned());
                        self.append(live, by_daemon(result)).await?;
                    }
                    // Its result was being written as the turn ended: it is recorded produced, never delivered.
                    Some(journaled) => {
                        if journaled.await {
                            let withheld = CoordinatorToolDelivery::Withheld;
                            let mut delivered = CoordinatorEventToolDelivered::new(call_id, withheld);
                            delivered.code = Some("turn-ended".to_owned());
                            self.append(live, by_daemon(delivered)).await?;
                        }
                    }
                }
            }
            if !string::trim(&said).is_empty() {
                let message = CoordinatorEventMessageAgent {
                    turn_id: turn.id.clone(),
                    text: clip(&said, COORDINATOR_MESSAGE_MAX),
                };
                let agent = CoordinatorOriginAgent {
                    agent_id: config.agent().map(str::to_owned),
                    session_id: Some(turn.session_id.clone()),
                };
                self.append(live, CoordinatorEventInput::new(agent, message)).await?;
            }
            if outcome == CoordinatorTurnEnd::Completed
                && let Some(session) = session
                && live.runs(&session)
            {
                self.summarize_if_due(live, turn, &session, config).await?;
            }
            let mut finished = CoordinatorEventTurnFinished::new(turn.id.clone(), outcome);
            finished.code = short_code(code.as_deref());
            self.append(live, by_daemon(finished)).await
        };
        if let Err(error) = recorded.await {
            self.warn("coordinator turn could not be journaled", &live.thread_id, &error);
        }
        live.turn.take();
        live.last_used.set(self.now());
        self.release_reserved(live);
        self.schedule_idle(live, config);
        // This thread's session is idle or gone: one whose fires wait for a slot may have it (#2676).
        self.slot_freed();
        // Fires that arrived while this turn ran wake the thread now (#1895).
        self.wake_soon(&live.thread_id);
    }

    /// The turn's session, its prompt and the agent's answer.
    async fn converse(
        &self,
        live: &Rc<Live>,
        turn: &Rc<RunningTurn>,
        config: &CoordinatorServiceConfig,
        text: &str,
        exchange: &mut Exchange,
    ) -> Result<Ending> {
        let (hosted, fresh) = self.session_for(live, config).await?;
        exchange.session = Some(hosted.clone());
        if turn.aborted() {
            return Err(cancelled());
        }
        let listener = {
            let (me, live, turn, said) = (self.clone(), live.clone(), turn.clone(), exchange.said.clone());
            move |event: &orrery_contracts::agents::SessionUpdateEvent| {
                let Some(text) = agent_text(&event.raw) else { return };
                said.borrow_mut().push_str(text);
                let text = clip(text, COORDINATOR_MESSAGE_MAX);
                me.queue(
                    &live,
                    &turn,
                    CoordinatorUpdateItem::Text(CoordinatorUpdateItemText { text }),
                );
            }
        };
        exchange.listening = Some(hosted.session().on_update(Box::new(listener)));
        let (mut brief, priming) = match fresh {
            true => {
                let brief = self.brief_for(live, turn).await;
                (brief, Some(self.primed(&live.thread_id, turn.cause).await?))
            }
            false => (None, None),
        };
        // Dispatch. The brief and a watch's fires were checked under awaits; the owner's authority, the
        // brief's scope and each fire's run grant are asked once more here, and the prompt follows the
        // last answer with no await between. What is withheld is recorded (an await), then asked again.
        let prompt = loop {
            let why = brief.as_ref().and_then(|brief| self.brief_withheld(turn, brief));
            let unsent = match &turn.wake {
                Some(wake) => self.fires_withheld(turn, wake),
                None => Vec::new(),
            };
            if why.is_none() && unsent.is_empty() {
                let message = match &turn.wake {
                    Some(wake) if wake.fires.borrow().is_empty() => break None,
                    Some(wake) => &wake.text(),
                    None => text,
                };
                break Some(match &priming {
                    Some(priming) => priming.compose(brief.as_ref(), message),
                    None => message.to_owned(),
                });
            }
            if let Some(why) = why
                && let Some(brief) = brief.take()
            {
                self.withhold_brief(live, turn, &brief, why).await;
            }
            if let Some(wake) = turn.wake.as_ref().filter(|_| !unsent.is_empty()) {
                self.withhold_fires(live, turn, wake, unsent).await;
            }
            if turn.aborted() {
                return Err(cancelled());
            }
        };
        let Some(prompt) = prompt else {
            // Every fire was withheld: the agent is told nothing, and the turn ends without a prompt.
            return Ok((CoordinatorTurnEnd::Cancelled, Some("fires-withheld".to_owned())));
        };
        let options = PromptOptions {
            signal: Some(turn.abort.signal().clone()),
            ..PromptOptions::default()
        };
        let result = hosted.session().prompt(PromptInput::Text(prompt), options).await?;
        if result.stop_reason == StopReason::Cancelled || turn.aborted() {
            return Ok((CoordinatorTurnEnd::Cancelled, None));
        }
        // The agent answered the prompt that told it how its held messages came out (#1888).
        if !turn.held_notices.is_empty() {
            self.held_notices_told(live, turn).await;
        }
        Ok((CoordinatorTurnEnd::Completed, None))
    }

    /// End `live`'s running turn and wait for it, closing the session if it does not stop in time.
    pub(super) async fn end_turn(&self, live: &Rc<Live>, why: &str) -> bool {
        let Some(turn) = live.turn() else { return false };
        turn.abort.abort(why);
        if let Some(hosted) = live.hosted() {
            // A session that cannot be told is closed below, once the grace has passed.
            drop(hosted.session().cancel().await);
        }
        let done = turn.done.borrow().clone();
        let grace = Duration::from_millis(self.options().cancel_grace_ms);
        if tokio::time::timeout(grace, done.clone()).await.is_err() {
            // The agent did not stop: its session is closed under the turn, which then ends.
            self.close_session(live).await;
            done.await;
        }
        true
    }

    // ------------------------------------------------------------------------------- updates

    /// Queue `item` for the owner; the turn's output is pushed every `update_interval_ms`.
    pub(super) fn queue(&self, live: &Rc<Live>, turn: &Rc<RunningTurn>, item: CoordinatorUpdateItem) {
        let max = usize::try_from(COORDINATOR_MESSAGE_MAX).unwrap_or_default();
        let mut pending = turn.pending.borrow_mut();
        match (pending.last_mut(), item) {
            (Some(CoordinatorUpdateItem::Text(last)), CoordinatorUpdateItem::Text(item))
                if string::len(&last.text) + string::len(&item.text) <= max =>
            {
                last.text.push_str(&item.text);
            }
            (_, item) => pending.push(item),
        }
        drop(pending);
        turn.flush.borrow_mut().get_or_insert_with(|| {
            // The timer keeps the turn: a call that comes back after the turn ended still tells the owner of it.
            let (me, live, turn) = (self.clone(), live.clone(), turn.clone());
            Timeout::new(self.options().update_interval_ms, move || me.flush(&live, &turn))
        });
    }

    fn flush(&self, live: &Live, turn: &RunningTurn) {
        turn.flush.take();
        let updates = turn.pending.take();
        if updates.is_empty() {
            return;
        }
        let update = CoordinatorChange::Update {
            thread_id: live.thread_id.clone(),
            turn_id: turn.id.clone(),
            updates,
            at: self.iso_now(),
        };
        self.publish(&live.owner, update);
    }
}
