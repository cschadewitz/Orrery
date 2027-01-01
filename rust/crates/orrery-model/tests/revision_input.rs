//! The declaration's contract: explicit direct human branches only, never eventual or cross-child
//! destination guesses. The cases of core/test/revision-input.test.ts, answered by the TypeScript.

use orrery_model::revision_input::revision_capability_errors;
use orrery_model::{RevisionCapability, WorkflowDefinition};
use orrery_vectors::Answer;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct Input {
    graph: WorkflowDefinition,
    node: String,
    declaration: RevisionCapability,
}

#[test]
fn refuses_what_the_typescript_refuses() {
    orrery_vectors::load("model/revision_input.capability").check(|case| {
        let input: Input = case.input();
        let errors =
            revision_capability_errors(&input.graph.nodes, &input.graph.edges, &input.node, &input.declaration);
        let path = format!("nodes.{}.revision", input.node);
        Answer::json(
            &errors
                .into_iter()
                .map(|message| json!({ "path": path, "message": message }))
                .collect::<Vec<_>>(),
        )
    });
}
