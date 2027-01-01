//! An engine with real protected stores and configuration generations, whose workflow has an effect to
//! count and then a gate. From packages/engine/test/admission-execution-fixture.ts.

use std::cell::Cell;
use std::rc::Rc;

use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_base::{LocalBoxFuture, json};
use orrery_model::MutationActor;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::Stores;

use crate::generations::boot;
use crate::support::{Custom, Engine, completed, executors, workflow};

pub const WORKFLOW: &str = "admission-fence";

pub fn actor() -> MutationActor {
    MutationActor {
        credential_id: Some("admission-credential".to_owned()),
        ..MutationActor::new("admission-owner".to_owned())
    }
}

pub struct AdmissionRuntime {
    pub engine: Engine,
    pub generations: Rc<ConfigurationGenerations>,
    /// How many times the effect ran.
    pub effects: Rc<Cell<usize>>,
}

/// `effect`: what the effect waits for once it is counted.
pub async fn admission_runtime(
    stores: Stores,
    effect: impl Fn() -> LocalBoxFuture<'static, ()> + 'static,
) -> AdmissionRuntime {
    let definition = workflow(&format!(
        "
id: {WORKFLOW}
name: Admission fence
version: '1'
start: s
nodes:
  s: {{type: start}}
  effect: {{type: 'custom:effect'}}
  gate: {{type: gate, question: Continue?, options: [go]}}
  done: {{type: end}}
edges:
  - {{from: s, to: effect}}
  - {{from: effect, to: gate}}
  - {{from: gate, to: done}}
"
    ));
    let effects = Rc::new(Cell::new(0));
    let counted = effects.clone();
    let custom = Custom::new("custom:effect", move |_| {
        counted.set(counted.get() + 1);
        let effect = effect();
        async move {
            effect.await;
            Ok(completed())
        }
    });
    let engine = Engine::with([definition.clone()], |options| {
        options.stores = stores;
        options.clock = None;
        options.executors = Some(executors([custom]));
        options.human_input = Some(Rc::new(PausingHumanInput));
        let cwd = std::env::temp_dir();
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(cwd.to_string_lossy())));
    });
    let config = json!({ "program": { "workflow": WORKFLOW, "itemWorkflow": WORKFLOW } });
    let generations = boot(&engine, &[definition], &config, "fixture-revision").await;
    AdmissionRuntime {
        engine,
        generations,
        effects,
    }
}
