//! Who a run acts for, from packages/daemon/src/live-input-authority.ts. An authority lives as long
//! as the admitted run, never as long as the screen that watches it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::{AbortController, AbortSignal, ErrorCode, OrreryError, Result};
use orrery_model::MutationActor;
use tokio::task::AbortHandle;
use tokio::time::{Instant, MissedTickBehavior, interval_at};

/// Whether an actor may still act for a run.
pub type IsCurrent = dyn Fn(&MutationActor, &str) -> Result<bool>;

struct BoundAuthority {
    actor: MutationActor,
    run_id: String,
    abort: AbortController,
}

struct Runs {
    is_current: Box<IsCurrent>,
    bound: RefCell<IndexMap<String, Rc<BoundAuthority>>>,
}

impl Runs {
    fn check(&self, bound: &BoundAuthority) {
        match (self.is_current)(&bound.actor, &bound.run_id) {
            Ok(true) => {}
            Ok(false) => bound.abort.abort("execution authority revoked"),
            Err(_) => bound.abort.abort("execution authority unavailable"),
        }
    }

    fn revalidate(&self) {
        let mut once: Vec<Rc<BoundAuthority>> = Vec::new();
        for bound in self.bound.borrow().values() {
            if !once.iter().any(|seen| Rc::ptr_eq(seen, bound)) {
                once.push(bound.clone());
            }
        }
        for bound in once {
            self.check(&bound);
        }
    }

    fn get(&self, run_id: &str) -> Option<Rc<BoundAuthority>> {
        self.bound.borrow().get(run_id).cloned()
    }
}

pub struct LiveExecutionAuthorities {
    runs: Rc<Runs>,
    timer: AbortHandle,
    closed: Cell<bool>,
}

const REVALIDATE_MS: f64 = 1000.0;

/// What `setInterval` makes of a delay: whole milliseconds, and one for a delay out of its range.
fn interval(ms: f64) -> Duration {
    let whole = if (1.0..=f64::from(i32::MAX)).contains(&ms) {
        ms as u64
    } else {
        1
    };
    Duration::from_millis(whole)
}

impl LiveExecutionAuthorities {
    pub fn new(
        is_current: impl Fn(&MutationActor, &str) -> Result<bool> + 'static,
        revalidate_ms: Option<f64>,
    ) -> Result<Self> {
        let every = revalidate_ms.unwrap_or(REVALIDATE_MS);
        if !every.is_finite() || every <= 0.0 {
            return Err(OrreryError::new(
                ErrorCode::ConfigInvalid,
                "authority revalidation interval must be positive",
            ));
        }
        let runs = Rc::new(Runs {
            is_current: Box::new(is_current),
            bound: RefCell::default(),
        });
        let weak = Rc::downgrade(&runs);
        let every = interval(every);
        let timer = orrery_base::spawn(async move {
            let mut ticks = interval_at(Instant::now() + every, every);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                ticks.tick().await;
                let Some(runs) = weak.upgrade() else { return };
                runs.revalidate();
            }
        })
        .abort_handle();
        Ok(LiveExecutionAuthorities {
            runs,
            timer,
            closed: Cell::new(false),
        })
    }

    /// Only the verified admission path calls this, once it is on disk who owns the run.
    pub fn bind(&self, run_id: &str, actor: &MutationActor) -> Result<()> {
        if self.closed.get() || self.runs.bound.borrow().contains_key(run_id) {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                "execution authority already bound or closed",
            ));
        }
        let bound = Rc::new(BoundAuthority {
            actor: actor.clone(),
            run_id: run_id.to_owned(),
            abort: AbortController::new(),
        });
        self.runs.bound.borrow_mut().insert(run_id.to_owned(), bound.clone());
        self.runs.check(&bound);
        Ok(())
    }

    /// A child keeps the authority its root was admitted with. A changed configuration cannot
    /// replace it.
    pub fn inherit(&self, run_id: &str, parent_run_id: &str) -> Result<()> {
        let mut bound = self.runs.bound.borrow_mut();
        match bound.get(parent_run_id).cloned() {
            Some(parent) if !bound.contains_key(run_id) => {
                bound.insert(run_id.to_owned(), parent);
                Ok(())
            }
            _ => Err(OrreryError::new(
                ErrorCode::RunState,
                "no unambiguous parent execution authority",
            )),
        }
    }

    pub fn signal_for(&self, run_id: &str) -> Result<AbortSignal> {
        let bound = self.runs.get(run_id).ok_or_else(|| {
            OrreryError::new(
                ErrorCode::NotSupported,
                "live input has no verified execution authority",
            )
        })?;
        self.runs.check(&bound);
        Ok(bound.abort.signal())
    }

    /// Further checks use the actor the run was admitted with, never one a caller brings.
    pub fn allows_current(&self, run_id: &str, allows: impl FnOnce(&MutationActor) -> bool) -> bool {
        let Some(bound) = self.runs.get(run_id) else {
            return false;
        };
        self.runs.check(&bound);
        !bound.abort.signal().aborted() && allows(&bound.actor)
    }

    pub fn revalidate(&self) {
        self.runs.revalidate();
    }

    /// Call it when the run and its callbacks have ended.
    pub fn forget(&self, run_id: &str) {
        self.runs.bound.borrow_mut().shift_remove(run_id);
    }

    pub fn close(&self) {
        self.closed.set(true);
        self.timer.abort();
        for bound in self.runs.bound.take().into_values() {
            bound.abort.abort("daemon stopped");
        }
    }
}

impl Drop for LiveExecutionAuthorities {
    fn drop(&mut self) {
        self.timer.abort();
    }
}
