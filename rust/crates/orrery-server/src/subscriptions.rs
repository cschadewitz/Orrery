//! One client's push stream: the engine's feed on one side, notification envelopes on the other. The
//! transport (socket.rs) owns the connection and this owns what travels on it, so the fan-out can be
//! tested by handing it a `send` that pushes onto a list.
//!
//! Three things here are not obvious from the outside.
//!
//! **Resume has no gap.** `subscribe({ runId, since })` replays the log from `since + 1` before the
//! live stream takes over. Reading the log and then attaching a listener would drop anything appended
//! in between, so it is done the other way round: the listener is attached first and its events
//! buffered, the log is read, and the buffer is then flushed with everything at or below the last
//! replayed sequence number dropped. A blip therefore costs latency and never data, which is the whole
//! contract behind the cursor.
//!
//! **Agent output is coalesced.** An agent turn appends `agent.update` events as fast as the agent
//! speaks. Sending one frame each would make the socket, not the model, the slow part of watching a
//! run, so updates are held per step for `AGENT_BATCH_MS` and sent as one notification carrying many;
//! `fromSeq` and `seq` bracket what it covers.
//!
//! **Coalescing never reorders.** A held batch is flushed before any other notification for the same
//! run is sent, so a client appending as frames arrive sees the run's log in sequence order - agent
//! output never lands after the `step.completed` that ended it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use indexmap::IndexMap;
use orrery_auth::changes::{ChangeFeed, PeersChangeSource, SubscriptionSource};
use orrery_auth::notifications::{DaemonNotification, notifications_for, wants};
use orrery_base::{Json, JsonObject, Result, Subscription as Attached, json};
use orrery_core::events::public_event;
use orrery_js::json::to_value;
use orrery_model::{AgentUpdate, OrreryEvent, OrreryEventPayload};
use orrery_protocol::envelope::NotificationMessage;
use orrery_protocol::event_support::event_type_readable;
use orrery_protocol::subscriptions::{NotificationMethod, SubscribeParams};
use tokio::task::JoinHandle;

/// At most one `agent.update` notification per step per this many milliseconds.
pub const AGENT_BATCH_MS: u64 = 100;

/// Where a subscription's frames go. The socket writes them; a test collects them.
pub type SendNotification = Rc<dyn Fn(NotificationMessage)>;

pub struct SubscriptionOptions {
    pub id: String,
    pub params: SubscribeParams,
    pub source: Rc<dyn SubscriptionSource>,
    pub send: SendNotification,
    /// What is the process's or the workspace's rather than a run's: agent health, the configuration,
    /// the plan, memory, the coordinator, views, triggers, hooks, dashboard sign-ins. A subscription
    /// scoped to one run ignores them: a run screen would only be woken by work it is not showing. A
    /// feed is already narrowed to its subscriber where its frames are one person's.
    pub changes: Vec<ChangeFeed>,
    /// Peer collaboration's changes (#377), when this daemon has a peer service (flag on). Each names
    /// the scope's root run: a store-wide subscription hears every one with that root named; a
    /// run-scoped one hears its own tree's, named by the run it subscribed to. Nothing to replay;
    /// `peers.participants.list` and `peers.messages.list` are the answer.
    pub peers: Option<Rc<dyn PeersChangeSource>>,
    /// Owner-local expiry, scoped and authorized like other run notifications.
    pub live_inputs: Option<ChangeFeed>,
    /// Overridable so a test can hold the batch window open or close it by hand.
    pub batch_ms: Option<u64>,
}

/// The agent output held for one step, waiting for its window to close. Keyed by step run id, which is
/// unique across runs; `run_id` is kept so a run can be flushed without parsing keys.
struct Batch {
    run_id: String,
    session_id: String,
    from_seq: i64,
    seq: i64,
    at: String,
    updates: Vec<Json>,
    timer: JoinHandle<()>,
}

impl Drop for Batch {
    fn drop(&mut self) {
        self.timer.abort();
    }
}

pub struct Subscription {
    pub id: String,
    params: SubscribeParams,
    source: Rc<dyn SubscriptionSource>,
    send: SendNotification,
    changes: Vec<ChangeFeed>,
    peers: Option<Rc<dyn PeersChangeSource>>,
    live_inputs: Option<ChangeFeed>,
    batch: Duration,
    batches: RefCell<IndexMap<String, Batch>>,
    attached: RefCell<Vec<Attached>>,
    /// Events that arrived while the replay was still reading the log.
    buffered: RefCell<Option<Vec<OrreryEvent>>>,
    stopped: Cell<bool>,
}

impl Subscription {
    pub fn new(opts: SubscriptionOptions) -> Rc<Self> {
        Rc::new(Subscription {
            id: opts.id,
            params: opts.params,
            source: opts.source,
            send: opts.send,
            changes: opts.changes,
            peers: opts.peers,
            live_inputs: opts.live_inputs,
            batch: Duration::from_millis(opts.batch_ms.unwrap_or(AGENT_BATCH_MS)),
            batches: RefCell::default(),
            attached: RefCell::default(),
            buffered: RefCell::default(),
            stopped: Cell::new(false),
        })
    }

    /// Attach, replay from the cursor if there is one, and return how many frames the replay sent.
    pub async fn start(self: &Rc<Self>) -> Result<usize> {
        let run_id = self.params.run_id.as_deref();
        // Attach before replay: exact identities fence even an in-flight inputs.list result.
        if let Some(live_inputs) = &self.live_inputs {
            self.listen(live_inputs);
        }
        // Buffer from the first live event: attaching after the read would lose the gap.
        *self.buffered.borrow_mut() = Some(Vec::new());
        let me = Rc::downgrade(self);
        let live = Rc::new(move |event: &OrreryEvent| {
            let Some(me) = me.upgrade() else { return };
            if let Some(buffered) = me.buffered.borrow_mut().as_mut() {
                buffered.push(event.clone());
                return;
            }
            me.deliver(event);
        });
        self.attach(self.source.subscribe(live, run_id));
        // Agent health, the configuration and the rest are the process's, not a run's, so only a
        // store-wide subscription hears them.
        if run_id.is_none() {
            for feed in &self.changes {
                self.listen(feed);
            }
        }
        // A scoped invalidation about one root run's peers: no cursor of the run's, nothing to replay.
        // A run-scoped subscription matches on its run's root, so one on a child run hears its tree,
        // and the frame names the subscribed run: the guard then judges exactly the run this
        // subscriber was let in for, never a wider one (#377 review).
        if let Some(peers) = &self.peers {
            let root = match run_id {
                None => None,
                Some(run_id) => Some(peers.root_of(run_id).await?.unwrap_or_else(|| run_id.to_owned())),
            };
            if !self.stopped.get() {
                let me = Rc::downgrade(self);
                self.attach(peers.on_change(Rc::new(move |change| {
                    let Some(me) = me.upgrade() else { return };
                    if root.as_ref().is_some_and(|root| *root != change.run_id) {
                        return;
                    }
                    let run_id = me.params.run_id.as_ref().unwrap_or(&change.run_id);
                    let mut params = json!({ "runId": run_id, "mailboxSeq": change.seq });
                    if change.presence {
                        params["reason"] = json!("presence");
                    }
                    me.announce(NotificationMethod::PeersChanged, params);
                })));
            }
        }

        let mut replayed = 0;
        let mut through = -1;
        if let (Some(run_id), Some(since)) = (run_id, self.params.since) {
            for event in self.source.events_range(run_id, Some(since), None).await? {
                replayed += self.deliver(&event);
                through = event.seq;
            }
            // The replay is a catch-up, not live output: nothing waits in a batch window.
            self.flush_all();
        }

        let buffered = self.buffered.take().unwrap_or_default();
        // Anything the replay already sent, the live listener also saw. Sequence numbers are per-run
        // and gap-free, so "at or below the last replayed seq" is exactly the overlap.
        for event in buffered.iter().filter(|event| event.seq > through) {
            self.deliver(event);
        }
        Ok(replayed)
    }

    /// Flush whatever is held and detach from the engine. Safe to call twice.
    pub fn stop(&self) {
        if self.stopped.replace(true) {
            return;
        }
        self.flush_all();
        let attached = self.attached.take();
        drop(attached);
    }

    /// Keep what `attached` listens to until this subscription stops.
    fn attach(&self, attached: Attached) {
        if !self.stopped.get() {
            self.attached.borrow_mut().push(attached);
        }
    }

    fn listen(self: &Rc<Self>, feed: &ChangeFeed) {
        let me = Rc::downgrade(self);
        self.attach(feed(Rc::new(move |method, params| {
            if let Some(me) = me.upgrade() {
                me.announce(method, params);
            }
        })));
    }

    /// A frame that is not a log event's: its params get this subscription's id.
    fn announce(&self, method: NotificationMethod, params: Json) {
        if self.stopped.get() {
            return;
        }
        // One about a run goes to that run's subscribers and to the store-wide ones.
        if let (Some(own), Some(named)) = (&self.params.run_id, params.get("runId"))
            && named.as_str() != Some(own)
        {
            return;
        }
        let mut stamped = JsonObject::new();
        stamped.insert("subscriptionId".to_owned(), Json::from(self.id.as_str()));
        if let Json::Object(params) = params {
            stamped.extend(params);
        }
        self.emit(DaemonNotification {
            method,
            params: stamped,
        });
    }

    /// Route one event, returning how many frames it produced.
    fn deliver(self: &Rc<Self>, raw: &OrreryEvent) -> usize {
        if self.stopped.get() {
            return 0;
        }
        if let OrreryEventPayload::AgentUpdate(update) = &raw.payload {
            self.hold(raw, update);
            return 0;
        }
        // A log written before #365 still holds credential ids on disk; no subscriber is sent one.
        let event = public_event(raw);
        // Order over latency: anything held for this run goes first, so frames stay in seq order.
        let mut sent = self.flush_run(&event.run_id);
        for notification in notifications_for(&event, &self.id) {
            sent += self.emit(notification);
        }
        sent
    }

    fn emit(&self, notification: DaemonNotification) -> usize {
        if !wants(self.params.methods.as_deref(), notification.method) {
            return 0;
        }
        // An event type newer than the subscriber's event schema would fail its parse (#357).
        if notification.method == NotificationMethod::EventAppended {
            let event_type = notification.params.get("event").and_then(|event| event.get("type"));
            let event_type = event_type.and_then(Json::as_str).unwrap_or_default();
            if !event_type_readable(event_type, self.params.protocol.as_ref()) {
                return 0;
            }
        }
        (self.send)(notification.into_message());
        1
    }

    /// Hold one `agent.update` event, opening a window if this step has none.
    fn hold(self: &Rc<Self>, event: &OrreryEvent, update: &AgentUpdate) {
        if !wants(self.params.methods.as_deref(), NotificationMethod::AgentUpdate) {
            return;
        }
        let key = &update.step_run_id;
        let said = to_value(&update.update);
        let mut batches = self.batches.borrow_mut();
        if let Some(open) = batches.get_mut(key) {
            open.seq = event.seq;
            open.at.clone_from(&event.at);
            open.updates.push(said);
            return;
        }
        let timer = orrery_base::spawn({
            let (me, key, window) = (Rc::downgrade(self), key.clone(), self.batch);
            async move {
                tokio::time::sleep(window).await;
                if let Some(me) = me.upgrade() {
                    me.flush(&key);
                }
            }
        });
        batches.insert(
            key.clone(),
            Batch {
                run_id: event.run_id.clone(),
                session_id: update.session_id.clone(),
                from_seq: event.seq,
                seq: event.seq,
                at: event.at.clone(),
                updates: vec![said],
                timer,
            },
        );
    }

    fn flush(&self, key: &str) -> usize {
        let Some(mut batch) = self.batches.borrow_mut().shift_remove(key) else {
            return 0;
        };
        self.emit(DaemonNotification::new(
            NotificationMethod::AgentUpdate,
            json!({
                "subscriptionId": self.id,
                "runId": batch.run_id,
                "seq": batch.seq,
                "at": batch.at,
                "stepRunId": key,
                "sessionId": batch.session_id,
                "fromSeq": batch.from_seq,
                "updates": std::mem::take(&mut batch.updates),
            }),
        ))
    }

    fn flush_run(&self, run_id: &str) -> usize {
        self.flush_where(|batch| batch.run_id == run_id)
    }

    fn flush_all(&self) -> usize {
        self.flush_where(|_| true)
    }

    fn flush_where(&self, which: impl Fn(&Batch) -> bool) -> usize {
        let held: Vec<String> = {
            let batches = self.batches.borrow();
            let held = batches.iter().filter(|(_, batch)| which(batch));
            held.map(|(key, _)| key.clone()).collect()
        };
        held.iter().map(|key| self.flush(key)).sum()
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.batches.borrow_mut().clear();
    }
}
