//! Checking a dry run's fixtures against its definition, before anything is written.

use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_js::json::to_value;
use orrery_model::{
    AgentNode, DRY_RUN_FIXTURES_SCHEMA, DecisionSource, DryRunFixtures, DryRunFixturesAgents, DryRunFixturesChoices,
    NodeDef, SubworkflowRef, WorkflowDefinition,
};

use super::{DRY_RUN_DEFAULT_MAX_STEPS, DRY_RUN_MAX_STEPS, DRY_RUN_VERSION_MARK, DryRunRequest};
use orrery_core::INLINE_SEP;

fn invalid(message: String) -> OrreryError {
    OrreryError::new(ErrorCode::DryRunFixtureInvalid, message)
}

pub(super) fn check(request: &DryRunRequest) -> Result<()> {
    if let Some(fixtures) = &request.fixtures
        && let Err(error) = DRY_RUN_FIXTURES_SCHEMA.safe_parse(&to_value(fixtures))
    {
        let issues = error.issues.iter().map(|issue| {
            let path = issue.dotted();
            let path = if path.is_empty() { "fixtures" } else { &path };
            format!("{path}: {}", issue.message)
        });
        let issues = issues.collect::<Vec<_>>().join("; ");
        return Err(invalid(format!("dry-run fixtures are invalid: {issues}")));
    }
    let max_steps = request.max_steps.unwrap_or(DRY_RUN_DEFAULT_MAX_STEPS);
    if !(1..=DRY_RUN_MAX_STEPS).contains(&max_steps) {
        return Err(invalid(format!(
            "maxSteps must be a whole number from 1 to {DRY_RUN_MAX_STEPS}"
        )));
    }
    let draft = &request.definition;
    if draft.id.contains(INLINE_SEP) || draft.version.contains(DRY_RUN_VERSION_MARK) {
        return Err(OrreryError::new(
            ErrorCode::WorkflowInvalid,
            "a dry run takes a root workflow definition",
        ));
    }
    match &request.fixtures {
        Some(fixtures) => check_fixtures(draft, fixtures),
        None => Ok(()),
    }
}

/// The nodes of a definition with their qualified ids, those of nested inline graphs included.
type Nodes<'a> = Vec<(String, &'a NodeDef)>;

fn qualified_nodes<'a>(nodes: impl IntoIterator<Item = (&'a String, &'a NodeDef)>, prefix: &str, out: &mut Nodes<'a>) {
    for (id, node) in nodes {
        let qualified = if prefix.is_empty() {
            id.clone()
        } else {
            format!("{prefix}{INLINE_SEP}{id}")
        };
        out.push((qualified.clone(), node));
        let mut nested = |body: &'a SubworkflowRef, prefix: &str| {
            if let SubworkflowRef::Graph(inline) = body {
                qualified_nodes(&inline.graph.nodes, prefix, out);
            }
        };
        match node {
            NodeDef::Loop(node) => nested(&node.body, &qualified),
            NodeDef::Parallel(node) => {
                if let Some(body) = node.for_each.as_ref().and_then(|each| each.body.as_ref()) {
                    nested(body, &qualified);
                }
                for (branch, body) in node.branches.iter().flatten() {
                    nested(body, &format!("{qualified}{INLINE_SEP}{branch}"));
                }
            }
            NodeDef::Start(_)
            | NodeDef::End(_)
            | NodeDef::Agent(_)
            | NodeDef::Decision(_)
            | NodeDef::Gate(_)
            | NodeDef::Set(_)
            | NodeDef::Subworkflow(_)
            | NodeDef::Custom(_) => {}
        }
    }
}

/// The options a person, an agent or the plan would choose from at this node, if any.
fn simulated_options(node: &NodeDef) -> Option<Vec<&str>> {
    let options = match node {
        NodeDef::Gate(gate) => &gate.options,
        NodeDef::Decision(decision) => match decision.source {
            DecisionSource::Expression(_) | DecisionSource::Artifact(_) => return None,
            DecisionSource::Agent(_) | DecisionSource::Human(_) | DecisionSource::Matrix(_) => &decision.options,
        },
        _ => return None,
    };
    Some(options.iter().map(|option| option.id.as_str()).collect())
}

/// Whether a fixture may give the agent step `id` an artifact of this name: one of its deliverables, or
/// what the engine records for it.
fn records(id: &str, node: &AgentNode, name: &str) -> bool {
    let mut specs = node.produces.iter();
    let output = node.output.as_ref().map(|output| output.name.as_deref());
    let review = node.review.as_ref().map(|review| review.name());
    let command = node.command.as_ref().map(|command| command.name.as_deref());
    let mut own = [output, review, command].into_iter().flatten();
    specs.any(|spec| spec.name.as_ref().unwrap_or(&spec.kind) == name) || own.any(|own| own.unwrap_or(id) == name)
}

fn check_fixtures(def: &WorkflowDefinition, fixtures: &DryRunFixtures) -> Result<()> {
    let mut nodes = Nodes::new();
    qualified_nodes(&def.nodes, "", &mut nodes);
    let id = &def.id;
    // Each with its own id, without the inline path it is qualified by.
    let named = |key: &str| -> Vec<(&str, &NodeDef)> {
        let nested = format!("{INLINE_SEP}{key}");
        let matches = nodes.iter().filter(|(id, _)| id == key || id.ends_with(&nested));
        let local = |id: &'_ str| id.rfind(INLINE_SEP).map_or(0, |at| at + INLINE_SEP.len());
        matches.map(|(id, node)| (&id[local(id)..], *node)).collect()
    };

    for (key, given) in fixtures.agents.iter().flatten() {
        let agents: Option<Vec<(&str, &AgentNode)>> = named(key)
            .into_iter()
            .map(|(id, node)| match node {
                NodeDef::Agent(agent) => Some((id, agent)),
                _ => None,
            })
            .collect();
        let Some(agents) = agents.filter(|agents| !agents.is_empty()) else {
            return Err(invalid(format!("agent fixture '{key}' names no agent step of '{id}'"))
                .with_details(json!({ "node": key })));
        };
        let visits = match given {
            DryRunFixturesAgents::DryRunAgentFixture(one) => std::slice::from_ref(one),
            DryRunFixturesAgents::List(list) => list,
        };
        for name in visits
            .iter()
            .flat_map(|visit| visit.artifacts.iter().flatten())
            .map(|(name, _)| name)
        {
            if !agents.iter().any(|(id, agent)| records(id, agent, name)) {
                return Err(invalid(format!(
                    "agent fixture '{key}' gives '{name}', which that step does not produce"
                ))
                .with_details(json!({ "node": key, "artifact": name })));
            }
        }
    }

    for (key, given) in fixtures.choices.iter().flatten() {
        let options: Option<Vec<Vec<&str>>> = named(key)
            .into_iter()
            .map(|(_, node)| simulated_options(node))
            .collect();
        let options = options.unwrap_or_default();
        let Some(first) = options.first() else {
            return Err(invalid(format!(
                "choice fixture '{key}' names no gate, or decision made by a person, an agent or the plan, in '{id}'"
            ))
            .with_details(json!({ "node": key })));
        };
        let visits = match given {
            DryRunFixturesChoices::String(one) => std::slice::from_ref(one),
            DryRunFixturesChoices::List(list) => list,
        };
        for choice in visits {
            if options.iter().any(|options| !options.contains(&choice.as_str())) {
                let details: Json = json!({ "node": key, "choice": choice, "options": first });
                return Err(
                    invalid(format!("choice fixture '{key}': '{choice}' is not one of its options"))
                        .with_details(details),
                );
            }
        }
    }
    Ok(())
}
