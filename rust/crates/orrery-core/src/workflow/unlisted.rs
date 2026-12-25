//! Workflows Orrery writes for one purpose of its own (#2472). Such a definition is only ever recorded in
//! the workflow-version store, for its runs to resume from. No registry or configuration holds it, so no
//! list shows it.
//!
//! Its id is what says so. Anything that can name a recorded id and version could otherwise start it again,
//! so the orchestrator refuses one of these ids on every start but its own kind's. A workflow a person
//! registered under an id that happens to look like one is theirs, and starts as it always did; another
//! definition recorded under that id is not the registered one, and stays refused.

use orrery_js::json::{Value, stringify};

use crate::util::hash::sha256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnlistedWorkflowKind {
    /// `eval-prompt`: the one-step workflow that tests a prompt template, started only as an eval trial.
    EvalPrompt,
    /// `one-off`: a graph the coordinator wrote for one task (#2444), started only for its approved action.
    OneOff,
}

impl UnlistedWorkflowKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EvalPrompt => "eval-prompt",
            Self::OneOff => "one-off",
        }
    }
}

/// The id for `content`: the same content has the same id, and no other content has it.
pub fn unlisted_workflow_id(kind: UnlistedWorkflowKind, content: &str) -> String {
    format!("orrery-{}-{}", kind.as_str(), &sha256(content)[..32])
}

/// The id a one-off graph runs under: one approved action's, for exactly the graph with this digest.
pub fn one_off_workflow_id(action_id: &str, graph_revision: &str) -> String {
    let content = stringify(&Value::from_iter([action_id, graph_revision]));
    unlisted_workflow_id(UnlistedWorkflowKind::OneOff, &content)
}

pub fn unlisted_workflow_kind(id: &str) -> Option<UnlistedWorkflowKind> {
    let rest = id.strip_prefix("orrery-")?;
    let kinds = [UnlistedWorkflowKind::EvalPrompt, UnlistedWorkflowKind::OneOff];
    kinds.into_iter().find(|kind| {
        let digest = rest.strip_prefix(kind.as_str()).and_then(|rest| rest.strip_prefix('-'));
        digest
            .is_some_and(|digest| digest.len() == 32 && digest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_of_its_kind_and_of_the_action_and_graph_it_is_made_from() {
        // As `oneOffWorkflowId("act_1", "sha256:00")` and `unlistedWorkflowId("eval-prompt", "")` answer in TypeScript.
        let id = one_off_workflow_id("act_1", "sha256:00");
        assert_eq!(id, "orrery-one-off-9873e9d5815fdf8c8c798d04c77a3a31");
        assert_eq!(unlisted_workflow_kind(&id), Some(UnlistedWorkflowKind::OneOff));
        assert_ne!(one_off_workflow_id("act_2", "sha256:00"), id);
        let trial = unlisted_workflow_id(UnlistedWorkflowKind::EvalPrompt, "");
        assert_eq!(trial, "orrery-eval-prompt-e3b0c44298fc1c149afbf4c8996fb924");
        assert_eq!(unlisted_workflow_kind(&trial), Some(UnlistedWorkflowKind::EvalPrompt));
    }

    #[test]
    fn an_id_that_only_begins_like_one_is_a_persons() {
        let digest = "0".repeat(32);
        for id in [
            "one-off".to_owned(),
            format!("orrery-one-off-{}", &digest[1..]),
            format!("orrery-one-off-{digest}0"),
            format!("orrery-one-off-{}G", &digest[1..]),
            format!("orrery-one-off-{}A", &digest[1..]),
            format!("orrery-one-off-{digest}\n"),
            format!("orrery-other-{digest}"),
            format!("my-orrery-one-off-{digest}"),
        ] {
            assert_eq!(unlisted_workflow_kind(&id), None, "{id}");
        }
    }
}
