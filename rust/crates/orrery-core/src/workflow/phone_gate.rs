//! Phone gates (#476, protocol 2.172; mobile companion): a `gate` node a workflow marks
//! `phone: continue-or-stop` may be answered from a paired phone, because what each of its two
//! options does is fixed and checked here, from the graph, when the workflow is loaded.
//!
//! Nothing is inferred from option ids, labels or the question. A gate is a phone gate only when
//! its author marked it, and a marked gate is refused at load (`validate_workflow`) unless its graph
//! proves both effects:
//!
//! - It offers exactly two options and declares no Request revision (`revision`).
//! - It has exactly two outgoing edges, and each selects exactly one of the two options: a `when`
//!   that is exactly `choice == '<option id>'` (single or double quotes), or no `when` at all, which
//!   then takes the option no other edge names. Routing tries conditional edges first and the
//!   unconditional one last, and an answer is always one of the gate's ids, so each option reaches
//!   one known node whatever the edges' order.
//! - **Stop**: one option's edge goes to an `end` node whose `outcome` is `cancelled` or `failure`.
//!   Taking it ends the run there, without success, and nothing else runs.
//! - **Continue**: the other option's edge goes to any node that is not such an `end`: the run goes
//!   on past the gate (an `end` with `outcome: success` finishes it successfully).
//! - Its node id, the step name a phone shows, is at most [`PHONE_GATE_STEP_NAME_MAX`] code points.
//!
//! The engine needs nothing new for either effect: the answer is recorded as any gate answer is,
//! and the run takes the edge when it is resumed. The daemon checks the same thing again on the
//! definition a run pinned, every time it offers or takes a phone answer ([`phone_gate_of`]).

use indexmap::IndexMap;
use orrery_js::string::{trim, trim_start};
use orrery_model::workflow::Graph;
use orrery_model::{EndNodeOutcome, NodeDef};

use super::graph::outgoing;

/// The one phone gate shape there is.
pub const PHONE_GATE_SHAPE: &str = "continue-or-stop";
/// Unicode code points in a phone gate's step name (its node id).
pub const PHONE_GATE_STEP_NAME_MAX: usize = 80;

/// A verified phone gate: which option continues the run and which stops it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhoneGate {
    /// [`PHONE_GATE_SHAPE`].
    pub shape: String,
    /// The gate node's id, as its author wrote it.
    pub step_name: String,
    pub continue_option_id: String,
    pub stop_option_id: String,
}

/// The option an edge's `when` selects, if it is exactly `choice == '<id>'`.
fn selected(when: &str) -> Option<&str> {
    let rest = trim(when).strip_prefix("choice")?;
    let id = trim_start(trim_start(rest).strip_prefix("==")?);
    ['\'', '"'].into_iter().find_map(|quote| {
        let id = id.strip_prefix(quote)?.strip_suffix(quote)?;
        (!id.contains([quote, '\\'])).then_some(id)
    })
}

fn stops(node: Option<&NodeDef>) -> bool {
    matches!(node, Some(NodeDef::End(end)) if matches!(end.outcome, EndNodeOutcome::Cancelled | EndNodeOutcome::Failure))
}

/// Whether node `node_id` of `graph` is a phone gate. `None`: it is not marked (or is not a gate), so
/// it is answered on the desktop and nothing here applies. Otherwise the verified gate, or every reason
/// it is refused.
pub fn phone_gate_of<'a>(graph: impl Into<Graph<'a>>, node_id: &str) -> Option<Result<PhoneGate, Vec<String>>> {
    let graph = graph.into();
    let Some(NodeDef::Gate(node)) = graph.nodes.get(node_id) else {
        return None;
    };
    let phone = node.phone.as_deref()?;
    let mut problems = Vec::new();
    if phone != PHONE_GATE_SHAPE {
        problems.push(format!("phone must be '{PHONE_GATE_SHAPE}'"));
    }
    if node_id.chars().count() > PHONE_GATE_STEP_NAME_MAX {
        problems.push(format!(
            "a phone gate's id is the step name a phone shows: at most {PHONE_GATE_STEP_NAME_MAX} characters"
        ));
    }
    if node.revision.is_some() {
        problems.push("a phone gate cannot declare a Request revision (revision)".to_owned());
    }
    let ids: Vec<&str> = node.options.iter().map(|option| option.id.as_str()).collect();
    let ids = match ids[..] {
        [first, second] if first != second => [first, second],
        _ => {
            problems.push("a phone gate offers exactly two options: one continues the run, the other stops it".into());
            return Some(Err(problems));
        }
    };
    let mut routes: IndexMap<&str, &str> = IndexMap::new();
    let mut fallback = None;
    if outgoing(graph, node_id).count() != 2 {
        problems.push("a phone gate has exactly two outgoing edges, one for each option".to_owned());
    }
    for edge in outgoing(graph, node_id) {
        let Some(when) = &edge.when else {
            fallback = Some(edge.to.as_str());
            continue;
        };
        match selected(when) {
            None => problems.push(format!(
                "a phone gate's edge selects an option with exactly \"choice == '<id>'\" or no 'when' (to '{}')",
                edge.to
            )),
            Some(option) if !ids.contains(&option) => problems.push(format!(
                "edge to '{}' selects '{option}', which is not an option",
                edge.to
            )),
            Some(option) if routes.contains_key(option) => {
                problems.push(format!("two edges select option '{option}'"));
            }
            Some(option) => {
                routes.insert(option, &edge.to);
            }
        }
    }
    if !problems.is_empty() {
        return Some(Err(problems));
    }
    let reaches = |id: &str| routes.get(id).copied().or(fallback);
    let [Some(first), Some(second)] = ids.map(reaches) else {
        return Some(Err(vec![
            "each of a phone gate's two options needs its own edge".to_owned(),
        ]));
    };
    let (continue_option_id, stop_option_id) = match [first, second].map(|to| stops(graph.nodes.get(to))) {
        [true, false] => (ids[1], ids[0]),
        [false, true] => (ids[0], ids[1]),
        _ => {
            return Some(Err(vec![
                "a phone gate needs one option whose edge goes to an end node with outcome 'cancelled' or 'failure' (it stops the run) and one whose edge goes anywhere else (it continues the run)"
                    .to_owned(),
            ]));
        }
    };
    Some(Ok(PhoneGate {
        shape: PHONE_GATE_SHAPE.to_owned(),
        step_name: node_id.to_owned(),
        continue_option_id: continue_option_id.to_owned(),
        stop_option_id: stop_option_id.to_owned(),
    }))
}
