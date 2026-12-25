//! Things a step can reach that this crate must not know the type of.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::rc::Rc;

/// One value of each type. The orchestrator puts in the plan service, the peer delivery, the
/// memory brief and the rest; the executor that needs one takes it out by its type:
///
/// ```
/// # use std::rc::Rc;
/// # struct PlanService;
/// let mut services = orrery_run::Services::default();
/// services.insert(Rc::new(PlanService));
/// let plan: Option<Rc<PlanService>> = services.get();
/// assert!(plan.is_some());
/// ```
#[derive(Clone, Default)]
pub struct Services(HashMap<TypeId, Rc<dyn Any>>);

impl Services {
    /// Add a value, in place of an earlier one of the same type. A trait object needs a wrapper
    /// struct, which gives it a type of its own.
    pub fn insert<T: 'static>(&mut self, value: Rc<T>) {
        self.0.insert(TypeId::of::<T>(), value);
    }

    pub fn get<T: 'static>(&self) -> Option<Rc<T>> {
        self.0.get(&TypeId::of::<T>())?.clone().downcast().ok()
    }
}
