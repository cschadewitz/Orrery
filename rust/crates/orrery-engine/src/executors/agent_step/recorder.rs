//! What an agent says while its turn runs, as the run's log keeps it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{OrreryError, Promise, describe_error, json};
use orrery_contracts::agents::SessionUpdateEvent;
use orrery_js::string;
use orrery_model::{AgentUpdate, AgentUpdateSummary};
use orrery_run::step::StepContext;

use crate::executors::seams::StepSeams;
use crate::run_media::RunMediaKeeper;

/// More buffered text than this, in UTF-16 units, is written out.
const FLUSH_CHARS: usize = 4000;

/// Coalesce streamed text so the event log holds readable messages, not thousands of chunks.
///
/// [`handle`](Self::handle) is an ACP callback: it cannot wait, and nothing else hears of an append
/// that fails (#268). So every append goes onto one chain (`tail`), which keeps them in order and
/// in which the first failure is kept. The turn asks for it with [`drain`](Self::drain) when it
/// ends, and fails the step with it.
pub(super) struct UpdateRecorder {
    ctx: Rc<dyn StepContext>,
    session_id: String,
    agent_id: String,
    buffer: RefCell<String>,
    /// The buffer's length in UTF-16 units.
    buffered: Cell<usize>,
    buffer_kind: RefCell<String>,
    /// Settles once every append so far has.
    tail: RefCell<Promise<()>>,
    failure: Rc<RefCell<Option<OrreryError>>>,
    /// Keeps the pictures and audio an update held (#2536), where the run does.
    keep_media: Option<Rc<RunMediaKeeper>>,
}

impl UpdateRecorder {
    pub fn new(ctx: Rc<dyn StepContext>, session_id: &str, agent_id: &str) -> Rc<Self> {
        Rc::new(UpdateRecorder {
            keep_media: StepSeams::of(&*ctx).keep_media.clone(),
            ctx,
            session_id: session_id.to_owned(),
            agent_id: agent_id.to_owned(),
            buffer: RefCell::default(),
            buffered: Cell::default(),
            buffer_kind: RefCell::default(),
            tail: RefCell::new(Promise::resolved(())),
            failure: Rc::default(),
        })
    }

    pub fn handle(&self, event: &SessionUpdateEvent) {
        // Anything at all over this session is the agent alive, so `last_seen_at` moves here and
        // not at the handshake. A pooled per-run session hands out one handshake and then talks
        // for as long as the run does (#227); it is one map write, on the coalescing path rather
        // than per chunk, and it notifies nobody - see `AgentHealthTracker::touch`.
        self.ctx.agents().health.touch(&self.agent_id);
        let summary = &event.summary;
        if (!event.media.is_empty() || !event.media_omitted.is_empty()) && self.keep_media.is_some() {
            // An event of its own, also within a message: it names what came at this point (#2536).
            self.queue_buffer();
            self.append(summary.clone(), Some(event));
            return;
        }
        if matches!(summary.kind.as_str(), "agent_message_chunk" | "agent_thought_chunk") {
            let another = {
                let kind = self.buffer_kind.borrow();
                !kind.is_empty() && *kind != summary.kind
            };
            if another {
                self.queue_buffer();
            }
            self.buffer_kind.borrow_mut().clone_from(&summary.kind);
            let text = summary.text.as_deref().unwrap_or_default();
            self.buffer.borrow_mut().push_str(text);
            self.buffered.set(self.buffered.get() + string::len(text));
            if self.buffered.get() > FLUSH_CHARS {
                self.queue_buffer();
            }
            return;
        }
        self.queue_buffer();
        self.append(summary.clone(), None);
    }

    /// Queue the buffered text, if any, and wait until everything queued so far has settled.
    pub async fn flush(&self) {
        self.queue_buffer();
        let tail = self.tail.borrow().clone();
        tail.await;
    }

    /// Wait for every queued append and hand back the first one that failed, if one did.
    pub async fn drain(&self) -> Option<OrreryError> {
        self.flush().await;
        self.failure.borrow().clone()
    }

    fn queue_buffer(&self) {
        let text = self.buffer.take();
        self.buffered.set(0);
        if !string::trim(&text).is_empty() {
            let update = AgentUpdateSummary {
                text: Some(text),
                ..AgentUpdateSummary::new(self.buffer_kind.borrow().clone())
            };
            self.append(update, None);
        }
    }

    fn append(&self, update: AgentUpdateSummary, held: Option<&SessionUpdateEvent>) {
        let before = self.tail.borrow().clone();
        let (ctx, failure) = (self.ctx.clone(), self.failure.clone());
        let keep = held.and_then(|held| {
            let keeper = self.keep_media.clone()?;
            Some((keeper, held.media.clone(), held.media_omitted.clone()))
        });
        let mut update = AgentUpdate {
            step_run_id: ctx.step_id().to_owned(),
            session_id: self.session_id.clone(),
            update,
        };
        let appended = Promise::spawn(async move {
            before.await;
            // Once one append has failed the step is finished either way; queueing more writes
            // against a store that is already refusing them only multiplies the log lines.
            if failure.borrow().is_some() {
                return;
            }
            // Stored first: an event never names bytes that are not there.
            if let Some((keeper, media, omitted)) = keep {
                let kept = keeper.keep(&media).await;
                let omitted = [omitted.to_vec(), kept.media_omitted.unwrap_or_default()].concat();
                update.update.media = kept.media;
                update.update.media_omitted = (!omitted.is_empty()).then_some(omitted);
            }
            let (step_run_id, session_id) = (update.step_run_id.clone(), update.session_id.clone());
            if let Err(error) = ctx.emit(update.into()).await {
                let described = json!({
                    "stepRunId": step_run_id,
                    "sessionId": session_id,
                    "error": describe_error(&error),
                });
                *failure.borrow_mut() = Some(error);
                ctx.logger().error("agent.update append failed", described);
            }
        });
        *self.tail.borrow_mut() = appended;
    }
}
