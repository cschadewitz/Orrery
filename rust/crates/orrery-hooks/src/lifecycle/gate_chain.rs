//! Gates (#1940, experimental flag `hooks`; docs/hooks.md): several gate runners asked as one, so a
//! decision point holds one `LifecycleGateRunner` whether its gates are plugins', configured hooks'
//! (`HookGates`), or both. Each runner is asked in turn from the decision the last one left, so the
//! chain is never weaker than any runner in it, and once the decision is the event's strongest no
//! further runner is asked. A runner with nothing registered at an event is passed over.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Result};
use orrery_core::hooks::{HookDecisionValue, HookEventName, at_least_as_strict, strongest_hook_decision};

use super::event::RawLifecycleEvent;
use super::gates::{GateVerdict, LifecycleGateRunner};

/// `runners` as one runner; `None` when none is given, so a decision point stays as it was.
pub fn chain_gate_runners(
    runners: impl IntoIterator<Item = Option<Rc<dyn LifecycleGateRunner>>>,
) -> Option<Rc<dyn LifecycleGateRunner>> {
    let mut present: Vec<Rc<dyn LifecycleGateRunner>> = runners.into_iter().flatten().collect();
    if present.len() < 2 {
        return present.pop();
    }
    Some(Rc::new(Chain(present)))
}

struct Chain(Vec<Rc<dyn LifecycleGateRunner>>);

#[async_trait(?Send)]
impl LifecycleGateRunner for Chain {
    fn has(&self, name: HookEventName) -> bool {
        self.0.iter().any(|runner| runner.has(name))
    }

    async fn decide(
        &self,
        event: RawLifecycleEvent,
        current: HookDecisionValue,
        signal: Option<AbortSignal>,
    ) -> Result<GateVerdict> {
        let strongest = strongest_hook_decision(event.name);
        let mut chained = GateVerdict {
            decision: current,
            decided_by: None,
            answers: Vec::new(),
            failures: Vec::new(),
        };
        for runner in &self.0 {
            if chained.decision == strongest {
                break;
            }
            if !runner.has(event.name) {
                continue;
            }
            let verdict = runner.decide(event.clone(), chained.decision, signal.clone()).await?;
            // A runner that answers weaker than it was asked is not believed: the decision stands.
            if at_least_as_strict(event.name, verdict.decision, chained.decision)?
                && verdict.decision != chained.decision
            {
                chained.decided_by = verdict.decided_by;
                chained.decision = verdict.decision;
            }
            chained.answers.extend(verdict.answers);
            chained.failures.extend(verdict.failures);
        }
        Ok(chained)
    }
}
