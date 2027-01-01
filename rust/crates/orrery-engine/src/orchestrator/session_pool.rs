//! The open sessions of runs and the slots they hold, from packages/engine/src/orchestrator.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{Promise, Result, finish, spawn};
use orrery_contracts::agents::AgentSession;
use orrery_model::AgentSessionClosed;
use orrery_run::run_context::RunContext;
use orrery_run::step::StepSession;

use super::Orchestrator;
use crate::session_slots::SessionSlot;

/// A session and the slot it counts against.
///
/// The cap bounds live agent processes, not connections. However the session ends - closed by its
/// step, by the run, or by the agent's connection dropping - it is closed (once: the owned-process
/// cleanup), and its slot goes back only once that process is confirmed gone (`terminated`). A close
/// whose cleanup could not observe the exit keeps the slot until the process does exit, rather than
/// letting a queued open start beside it.
pub(super) struct OwnedSession {
    engine: Rc<Orchestrator>,
    rc: Rc<RunContext>,
    agent_id: String,
    pub(super) session: Rc<dyn AgentSession>,
    slot: SessionSlot,
    closing: RefCell<Option<Promise<Result<()>>>>,
    returning: RefCell<Option<Promise<()>>>,
}

impl OwnedSession {
    pub(super) fn new(
        rc: &Rc<RunContext>,
        agent_id: &str,
        session: Rc<dyn AgentSession>,
        slot: SessionSlot,
        engine: Rc<Orchestrator>,
    ) -> Rc<Self> {
        let owned = Rc::new(OwnedSession {
            engine,
            rc: rc.clone(),
            agent_id: agent_id.to_owned(),
            session,
            slot,
            closing: RefCell::default(),
            returning: RefCell::default(),
        });
        owned.engine.ends_when_halted(&owned);
        let watched = owned.clone();
        spawn(async move {
            watched.session.closed().await;
            watched.return_slot();
        });
        owned
    }

    /// Close it. Everybody who asks waits for the one close.
    pub(super) fn close(&self) -> Promise<Result<()>> {
        let closing = self.closing.borrow().clone();
        closing.unwrap_or_else(|| {
            let session = self.session.clone();
            let closing = Promise::start(async move { session.close().await });
            self.closing.replace(Some(closing.clone()));
            closing
        })
    }

    /// Close it if nobody has, and give its slot back once its process is gone.
    pub(super) fn return_slot(self: &Rc<Self>) {
        if self.returning.borrow().is_some() {
            return;
        }
        let own = self.clone();
        let returning = Promise::start(async move {
            own.slot.closing();
            let _ = own.close().await;
            let gone = match own.session.terminated() {
                Some(terminated) => terminated.await,
                None => Ok(()),
            };
            match gone {
                Ok(()) => own.slot.release(),
                // No positive evidence the process is gone: keep the slot, and say so.
                Err(error) => {
                    let id = Some(own.session.id());
                    own.engine
                        .unconfirmed_teardown(&own.rc, &own.slot, &own.agent_id, id, &error);
                }
            }
        });
        self.returning.replace(Some(returning));
    }

    async fn emit_closed(&self, step_run_id: String) {
        let closed = AgentSessionClosed::new(step_run_id, self.session.id().to_owned());
        let _ = self.rc.emit(closed).await;
    }

    /// The step's own session: letting go of it closes it.
    pub(super) fn held_by_step(self: &Rc<Self>, current: Rc<RefCell<String>>) -> StepSession {
        let own = self.clone();
        StepSession {
            session: self.session.clone(),
            release: Box::new(move || {
                Box::pin(finish(async move {
                    let closed = own.close().await;
                    own.return_slot();
                    closed?;
                    let step_run_id = current.borrow().clone();
                    own.emit_closed(step_run_id).await;
                    Ok(())
                }))
            }),
        }
    }
}

/// A session that a per-run agent keeps for the run's next steps.
pub(super) struct PooledSession {
    pub(super) owned: Rc<OwnedSession>,
    /// The step it works on now.
    pub(super) current: Rc<RefCell<String>>,
    /// The servers it was opened with, and the collaboration it was opened under (#376).
    pub(super) shape: String,
    /// How many steps hold it.
    active: Cell<usize>,
    /// The step that took it out of the pool.
    retiring: RefCell<Option<String>>,
}

impl PooledSession {
    /// Hand a pooled session to a step; it counts as held until the step lets go (#363).
    pub(super) fn lease(self: &Rc<Self>) -> StepSession {
        self.active.set(self.active.get() + 1);
        let held = self.clone();
        StepSession {
            session: self.owned.session.clone(),
            release: Box::new(move || {
                held.active.set(held.active.get() - 1);
                let retiring = held.retiring.borrow().clone().filter(|_| held.active.get() == 0);
                Box::pin(finish(async move {
                    if let Some(step_run_id) = retiring {
                        held.end(step_run_id).await;
                    }
                    Ok(())
                }))
            }),
        }
    }

    /// Close it, for the step that is told it closed.
    pub(super) async fn end(&self, step_run_id: String) {
        let _ = self.owned.close().await;
        self.owned.return_slot();
        self.owned.emit_closed(step_run_id).await;
    }
}

impl Orchestrator {
    pub(super) fn keep_in_pool(
        &self,
        key: &str,
        owned: Rc<OwnedSession>,
        current: Rc<RefCell<String>>,
        shape: String,
    ) -> Rc<PooledSession> {
        let (own, key) = (self.own(), key.to_owned());
        let pooled = Rc::new(PooledSession {
            owned,
            current,
            shape,
            active: Cell::new(0),
            retiring: RefCell::default(),
        });
        self.sessions.borrow_mut().insert(key.clone(), pooled.clone());
        // A pooled session whose connection went away (wedged agent killed after a cancel, or a crash)
        // must not be handed to the next step; let that step open a fresh one instead.
        let kept = pooled.clone();
        spawn(async move {
            kept.owned.session.closed().await;
            if own.pooled_session(&key).is_some_and(|there| Rc::ptr_eq(&there, &kept)) {
                own.drop_pooled(&key);
            }
        });
        pooled
    }

    pub(super) fn pooled_session(&self, key: &str) -> Option<Rc<PooledSession>> {
        self.sessions.borrow().get(key).cloned()
    }

    pub(super) fn drop_pooled(&self, key: &str) {
        let dropped = self.sessions.borrow_mut().shift_remove(key);
        drop(dropped);
    }

    /// Take a pooled session out of the pool (#335, #363). Its slot is marked as being given up at
    /// once; the session itself closes now if no step holds it, or when the last one lets go.
    pub(super) async fn retire_from_pool(&self, step_run_id: &str, key: &str, pooled: &Rc<PooledSession>) {
        if self.pooled_session(key).is_some_and(|there| Rc::ptr_eq(&there, pooled)) {
            self.drop_pooled(key);
        }
        let retiring = pooled
            .retiring
            .borrow_mut()
            .get_or_insert_with(|| step_run_id.to_owned())
            .clone();
        if pooled.active.get() == 0 {
            pooled.end(retiring).await;
        } else {
            pooled.owned.slot.closing();
        }
    }

    pub(super) async fn close_run_sessions(&self, run_id: &str) {
        let prefix = format!("{run_id}:");
        loop {
            let key = {
                let sessions = self.sessions.borrow();
                sessions.keys().find(|key| key.starts_with(&prefix)).cloned()
            };
            let Some(key) = key else { return };
            let Some(pooled) = self.pooled_session(&key) else {
                return;
            };
            self.drop_pooled(&key);
            let _ = pooled.owned.close().await;
            pooled.owned.return_slot();
        }
    }
}
