//! A thread's agent session: opened when a turn needs it, closed when idle, evicted or stopped.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, ErrorCode, Json, OrreryError, Promise, Result, Timeout, finish};
use orrery_contracts::agents::SessionContinuityMode;
use orrery_core::ids::IdPrefix;
use orrery_engine::session_model::current_model;
use orrery_js::string;
use orrery_model::MutationActor;
use orrery_model::coordinator::CoordinatorThread;
use orrery_protocol::generated::coordinator::CoordinatorThreadSummaryViewStatus;
use orrery_protocol::{
    COORDINATOR_HOST_NAME_MAX, CoordinatorHostView, CoordinatorThreadResult, CoordinatorToolView,
    CoordinatorToolsCallResult,
};

use super::turns::is_no_slot;
use super::{CoordinatorService, CoordinatorServiceConfig, Live, SessionBinding};
use crate::host::{CoordinatorHost, HostedSession};
use crate::transport::GatewaySessionBinding;

impl Live {
    /// Whether `hosted` is the thread's session.
    pub(super) fn runs(&self, hosted: &HostedSession) -> bool {
        self.hosted.borrow().as_ref().is_some_and(|live| live.same_as(hosted))
    }
}

/// The model a session says it runs, from its own `model` option; `None` when it names none.
fn reported_model(hosted: &HostedSession) -> Option<String> {
    let model = current_model(&**hosted.session()).filter(|model| !model.is_empty())?;
    Some(string::slice(&model, 0, Some(COORDINATOR_HOST_NAME_MAX as isize)))
}

/// The gateway pair for one session of one thread.
struct SessionTools {
    service: CoordinatorService,
    live: Rc<Live>,
    binding: Rc<SessionBinding>,
}

#[async_trait(?Send)]
impl GatewaySessionBinding for SessionTools {
    fn thread_id(&self) -> &str {
        &self.live.thread_id
    }

    async fn list(&self) -> Result<Vec<CoordinatorToolView>> {
        if self.binding.revoked.get() {
            return Ok(Vec::new());
        }
        let actor = match self.live.turn() {
            Some(turn) => turn.actor.clone(),
            None => MutationActor::new(self.live.owner.clone()),
        };
        let tools = self.service.gateway().list(&actor).await?;
        Ok(match self.binding.revoked.get() {
            true => Vec::new(),
            false => tools,
        })
    }

    async fn call(&self, tool: &str, args: Json, _signal: AbortSignal) -> Result<CoordinatorToolsCallResult> {
        let (service, live, binding) = (self.service.clone(), self.live.clone(), self.binding.clone());
        let tool = tool.to_owned();
        // An agent that stops waiting for its call does not stop the call. The checks are the call's own,
        // so nothing runs between them and its record.
        finish(async move {
            let ended = |message| Ok(service.refused("RUN_STATE", message));
            if binding.revoked.get() {
                return ended("the coordinator session has ended");
            }
            let Some(turn) = live.turn().filter(|turn| !turn.over()) else {
                return ended("a tool is called only inside a turn");
            };
            // A session writes only into a turn started for it, never into a later session's turn.
            if turn.session_id != binding.session_key {
                return ended("this session does not run the current turn");
            }
            service.tool_call(&live, &turn, &binding, &tool, args).await
        })
        .await
    }
}

impl CoordinatorService {
    /// `answer` with what answers in its thread now (#2255); a closed thread has nothing that does.
    pub(super) fn with_host(&self, mut answer: CoordinatorThreadResult) -> CoordinatorThreadResult {
        if answer.thread.status != CoordinatorThreadSummaryViewStatus::Open {
            return answer;
        }
        let agent_id = self.config().and_then(|config| config.host.agent);
        let live = self.0.live.borrow().get(&answer.thread.id).cloned();
        // A model is the agent's that reported it: a configuration that names another agent has none yet.
        let model = live
            .filter(|live| agent_id.is_some() && *live.model_of.borrow() == agent_id)
            .and_then(|live| {
                let now = live.hosted().and_then(|hosted| reported_model(&hosted));
                now.or_else(|| live.model.borrow().clone())
            });
        answer.thread.host = Some(CoordinatorHostView { agent_id, model });
        answer
    }

    pub(super) fn live_for(&self, thread: &CoordinatorThread) -> Rc<Live> {
        let mut threads = self.0.live.borrow_mut();
        let live = threads.entry(thread.id.clone()).or_insert_with(|| {
            Rc::new(Live {
                thread_id: thread.id.clone(),
                owner: thread.owner.clone(),
                hosted: Default::default(),
                opening: Default::default(),
                binding: Default::default(),
                session_key: self.new_id(IdPrefix::AgentSession).into(),
                resume_id: Default::default(),
                model: Default::default(),
                model_of: Default::default(),
                idle: Default::default(),
                last_used: self.now().into(),
                turn: Default::default(),
                waking: Default::default(),
                reserved: Default::default(),
                lock: Default::default(),
            })
        });
        live.clone()
    }

    /// The thread's session, opened (or resumed) when it is not live, and whether it starts afresh.
    pub(super) async fn session_for(
        &self,
        live: &Rc<Live>,
        config: &CoordinatorServiceConfig,
    ) -> Result<(HostedSession, bool)> {
        if let Some(hosted) = live.hosted() {
            return Ok((hosted, false));
        }
        let Some(host) = self.options().host.clone() else {
            return Err(OrreryError::new(ErrorCode::NotSupported, "no coordinator host"));
        };
        let open = || {
            let (me, live, config) = (self.clone(), live.clone(), config.clone());
            Promise::spawn(async move {
                let opened = me.open_session(&host, &live, &config).await;
                live.opening.take();
                opened
            })
        };
        let opening = live.opening.borrow_mut().get_or_insert_with(open).clone();
        let hosted = opening.await?;
        let fresh = hosted.continuity() != SessionContinuityMode::Loaded;
        Ok((hosted, fresh))
    }

    async fn open_session(
        &self,
        host: &CoordinatorHost,
        live: &Rc<Live>,
        config: &CoordinatorServiceConfig,
    ) -> Result<HostedSession> {
        let binding = Rc::new(SessionBinding {
            revoked: false.into(),
            session_key: live.session_key.borrow().clone(),
        });
        let open = async || {
            let tools = Rc::new(SessionTools {
                service: self.clone(),
                live: live.clone(),
                binding: binding.clone(),
            });
            let resume_id = live.resume_id.borrow().clone();
            let reserved = live.reserved.take();
            host.open(&live.thread_id, &config.host, tools, resume_id, reserved)
                .await
        };
        // The slot that comes free may go to a thread that asks before this one is woken, which cannot happen
        // between two steps of a JavaScript promise. Then the next idle session makes room.
        let hosted = loop {
            match open().await {
                Err(error) if is_no_slot(&error) && self.evict_idle(live).await => {}
                opened => break opened?,
            }
        };
        *live.binding.borrow_mut() = Some(binding.clone());
        *live.hosted.borrow_mut() = Some(hosted.clone());
        live.model.take();
        live.model_of.borrow_mut().clone_from(&config.host.agent);
        *live.resume_id.borrow_mut() = Some(hosted.session().acp_session_id().to_owned());
        // An agent that goes away on its own leaves the thread without a session, not with a dead one.
        let (me, live, session) = (self.clone(), live.clone(), hosted.clone());
        orrery_base::spawn(async move {
            session.session().closed().await;
            if live.runs(&session) {
                me.release(&live);
                session.close().await;
                me.slot_freed();
            }
        });
        Ok(hosted)
    }

    /// Close the session once it has had no turn for `idle_close_minutes`.
    pub(super) fn schedule_idle(&self, live: &Rc<Live>, config: &CoordinatorServiceConfig) {
        live.idle.take();
        if live.hosted.borrow().is_none() || self.closed() {
            return;
        }
        let (me, idle) = (self.weak(), Rc::downgrade(live));
        let after = u64::try_from(config.host.idle_close_minutes * 60_000).unwrap_or_default();
        let timer = Timeout::new(after, move || {
            if let (Some(me), Some(live)) = (me.get(), idle.upgrade())
                && live.turn.borrow().is_none()
                && let Some(hosted) = live.hosted()
            {
                // Now, so that a turn that starts before the close gets a session of its own.
                me.release(&live);
                orrery_base::spawn(async move {
                    hosted.close().await;
                    me.slot_freed();
                });
            }
        });
        *live.idle.borrow_mut() = Some(timer);
    }

    /// Close the least recently used idle session of another thread, to free a slot.
    async fn evict_idle(&self, except: &Rc<Live>) -> bool {
        let idle = {
            let threads = self.0.live.borrow();
            let idle = threads.values().filter(|live| {
                !Rc::ptr_eq(live, except)
                    && live.hosted.borrow().is_some()
                    && live.turn.borrow().is_none()
                    && live.opening.borrow().is_none()
                    && !live.waking.get()
            });
            idle.min_by_key(|live| live.last_used.get()).cloned()
        };
        let Some(idle) = idle else { return false };
        self.close_session(&idle).await;
        true
    }

    /// Drop `live`'s session: its binding is revoked, and the next session gets a new key.
    fn release(&self, live: &Live) {
        if let Some(binding) = live.binding.take() {
            binding.revoked.set(true);
        }
        if let Some(hosted) = live.hosted.take()
            && let Some(model) = reported_model(&hosted)
        {
            *live.model.borrow_mut() = Some(model);
        }
        *live.session_key.borrow_mut() = self.new_id(IdPrefix::AgentSession);
    }

    pub(super) async fn close_session(&self, live: &Live) -> bool {
        live.idle.take();
        let Some(hosted) = live.hosted() else { return false };
        self.release(live);
        hosted.close().await;
        self.slot_freed();
        true
    }

    /// Whether a watch's turn in `live` has a session to run in (#2676): its own, or a slot, held for the
    /// session it will open. False, and the thread is woken again once one is free, when every slot is held
    /// by a thread that is answering. Any other reason there is no session is the turn's to report.
    pub(super) async fn session_ahead(&self, live: &Rc<Live>, config: &CoordinatorServiceConfig) -> bool {
        let has = live.hosted.borrow().is_some() || live.opening.borrow().is_some() || live.reserved.borrow().is_some();
        let Some(host) = self.options().host.as_ref().filter(|_| !has) else {
            return true;
        };
        let mut evicted = false;
        loop {
            match host.reserve(&config.host) {
                Ok(reserved) => {
                    *live.reserved.borrow_mut() = Some(reserved);
                    return true;
                }
                Err(error) if !is_no_slot(&error) => return true,
                Err(_) => {}
            }
            if !evicted && self.evict_idle(live).await {
                evicted = true;
                continue;
            }
            self.0.slot_waiters.borrow_mut().insert(live.thread_id.clone());
            return false;
        }
    }

    /// Give back a slot held for a session that was not opened.
    pub(super) fn release_reserved(&self, live: &Live) {
        if let Some(reserved) = live.reserved.take() {
            reserved.release();
        }
    }

    /// Wake the threads whose fires wait for a slot (#2676); one that finds none waits again.
    pub(super) fn slot_freed(&self) {
        for thread_id in self.0.slot_waiters.take() {
            self.wake_soon(&thread_id);
        }
    }

    /// End the turns and close the sessions of `owner`'s threads, or of every thread when no owner is
    /// named. How many sessions closed and turns ended.
    pub(super) async fn close_all(&self, why: &str, owner: Option<&str>) -> (i64, i64) {
        let threads: Vec<_> = self.0.live.borrow().values().cloned().collect();
        let (mut sessions, mut turns) = (0, 0);
        for live in threads {
            if owner.is_some_and(|owner| live.owner != owner) {
                continue;
            }
            let opening = live.opening.borrow().clone();
            if let Some(opening) = opening {
                drop(opening.await);
            }
            turns += i64::from(self.end_turn(&live, why).await);
            sessions += i64::from(self.close_session(&live).await);
        }
        (sessions, turns)
    }
}
