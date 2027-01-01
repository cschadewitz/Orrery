//! `hook_generations` (#1944): the generations that the runs this process drives, and the launches it is
//! admitting, were admitted under. The daemon's `hooks.test` joins their writable roots. From
//! packages/engine/test/hooks-generations-1944.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, OrreryError, Promise, Result, json};
use orrery_core::hooks::HookDecisionValue;
use orrery_hooks::lifecycle::{GateVerdict, LifecycleGateRunner, RawLifecycleEvent};
use orrery_model::HookEventName;
use orrery_run::generation::{GenerationMaterial, Generations};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_testkit::{local, until};
use pretty_assertions::{assert_eq, assert_ne};

use crate::generations::boot;
use crate::sessions::assert_completed;
use crate::support::{Engine, plain, starting};

/// Lets everything go on, but only once the test has seen it wait.
struct Holding {
    /// Whether launches are held too, not only steps.
    admissions: Cell<bool>,
    asked: RefCell<Vec<HookEventName>>,
    open: Promise<()>,
}

impl Holding {
    fn held(&self, at: HookEventName) -> usize {
        self.asked.borrow().iter().filter(|&&event| event == at).count()
    }
}

#[async_trait(?Send)]
impl LifecycleGateRunner for Holding {
    fn has(&self, name: HookEventName) -> bool {
        match name {
            HookEventName::RunAdmit => self.admissions.get(),
            _ => name == HookEventName::StepPre,
        }
    }

    async fn decide(
        &self,
        event: RawLifecycleEvent,
        current: HookDecisionValue,
        _: Option<AbortSignal>,
    ) -> Result<GateVerdict> {
        self.asked.borrow_mut().push(event.name);
        self.open.clone().await;
        Ok(GateVerdict {
            decision: current,
            decided_by: None,
            answers: Vec::new(),
            failures: Vec::new(),
        })
    }
}

/// Holds each generation once, as the same material to every run.
struct Kept(Vec<Rc<GenerationMaterial>>);

#[async_trait(?Send)]
impl Generations for Kept {
    fn current(&self) -> Rc<GenerationMaterial> {
        self.0.last().expect("a generation").clone()
    }

    async fn restore(&self, id: &str) -> Result<Rc<GenerationMaterial>> {
        let mut kept = self.0.iter();
        let found = kept.find(|material| material.snapshot.id == id).cloned();
        found.ok_or_else(|| OrreryError::plain("no such generation"))
    }
}

#[test]
fn every_run_that_is_driven_or_admitted_names_its_generation_once_and_one_without_a_generation_none() {
    local(async {
        let flow = plain("flow", "1.0.0");
        let engine = Engine::new([flow.clone()]);
        let orchestrator = &engine.orchestrator;
        assert!(orchestrator.hook_generations().is_empty());

        let (open, let_go) = Promise::with_resolver();
        let gate = Rc::new(Holding {
            admissions: Cell::new(false),
            asked: RefCell::default(),
            open,
        });
        orchestrator.lifecycle_gates.set(Some(gate.clone()));
        // `startAndRun` under this generation.
        let start = |generation: Option<&Rc<GenerationMaterial>>| {
            let (orchestrator, generation) = (orchestrator.clone(), generation.cloned());
            Promise::spawn(async move {
                let run_id = orchestrator.start_run(starting("flow", json!({})), generation).await?;
                orchestrator.run(&run_id).await
            })
        };
        let steps = || gate.held(HookEventName::StepPre);
        let launches = || gate.held(HookEventName::RunAdmit);

        // A run and a launch from before there were generations.
        let mut runs = vec![start(None)];
        until(|| steps() == 1).await;
        gate.admissions.set(true);
        runs.push(start(None));
        until(|| launches() == 1).await;
        assert!(orchestrator.hook_generations().is_empty());

        let flow = [flow];
        let older = boot(&engine, &flow, &json!({}), "older").await.current();
        let admitting = boot(&engine, &flow, &json!({}), "admitting").await.current();
        assert_ne!(older.snapshot.id, admitting.snapshot.id);
        let kept = Kept(vec![older.clone(), admitting.clone()]);
        orchestrator.generations.set(Some(Rc::new(kept)));

        gate.admissions.set(false);
        runs.extend([start(Some(&older)), start(Some(&older))]);
        until(|| steps() == 3).await;
        gate.admissions.set(true);
        runs.push(start(Some(&admitting)));
        until(|| launches() == 2).await;

        let named = orchestrator.hook_generations();
        assert_eq!(named.len(), 2);
        assert!(Rc::ptr_eq(&named[0], &admitting));
        assert!(Rc::ptr_eq(&named[1], &older));

        let_go.resolve(());
        for run in runs {
            assert_completed(&run.await.unwrap());
        }
        assert!(orchestrator.hook_generations().is_empty());
    });
}
