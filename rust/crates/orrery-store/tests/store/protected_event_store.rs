//! What the public log keeps of an event, against what TypeScript kept (`rust/vectors/store`), for
//! every kind of event and secrets that meet its words.

use std::rc::Rc;

use orrery_base::{Result, json};
use orrery_js::json as js;
use orrery_model::OrreryEventInput;
use orrery_store::{
    EventStore, ExecutionInputs, ExecutionStore, InMemoryEventStore, InMemoryExecutionStore, ProtectedEventStore,
    execution_events,
};
use orrery_vectors::Answer;
use serde::Deserialize;

#[derive(Deserialize)]
struct Append {
    inputs: Option<ExecutionInputs>,
    before: Vec<OrreryEventInput>,
    event: OrreryEventInput,
}

async fn append(given: Append) -> Result<String> {
    let execution = Rc::new(InMemoryExecutionStore::new());
    let log = Rc::new(InMemoryEventStore::default());
    let events = ProtectedEventStore::new(log, execution.clone(), None);
    if let Some(inputs) = given.inputs {
        execution.put_inputs(inputs).await?;
    }
    for earlier in given.before {
        events.append(earlier).await?;
    }
    let run = given.event.run_id.clone();
    let stored = events.append(given.event).await?;
    let last = events.read(&run).await?.split_off(stored.seq as usize);
    let restored = execution_events(last, &*execution).await?;
    Ok(js::stringify(&json!({
        "payload": js::to_value(&stored.payload),
        "sealed": stored.execution_payload_ref.is_some(),
        "restored": js::to_value(&restored[0].payload),
    })))
}

#[test]
fn keeps_what_typescript_keeps_and_restores_the_original() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build_local(Default::default())
        .unwrap();
    orrery_vectors::load("store/protected-event-store.append").check(|case| {
        match runtime.block_on(append(case.input())) {
            Ok(kept) => Answer::Output(kept),
            // A `ZodError`, whose message is its issues.
            Err(error) if !error.is_orrery() => Answer::Error(js::stringify(&json!({
                "message": error.message(),
                "issues": js::parse(error.message()).unwrap(),
            }))),
            Err(error) => {
                let details = error.details().map(js::stringify);
                Answer::error(Some(error.code().as_str()), error.message(), details.as_deref())
            }
        }
    });
}
