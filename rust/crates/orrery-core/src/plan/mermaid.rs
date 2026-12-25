//! Render a plan's dependency graph as Mermaid, for the CLI, schedule artifacts and PR descriptions.

use std::collections::{HashMap, HashSet};

use orrery_model::{
    Decision, Dependency, DependencyStatus, DependencyTarget, DependencyType, WorkItem, WorkItemStatus,
};

// User-authored text goes inside a quoted label (#1315).
use crate::util::mermaid_text::{mermaid_keyed_ids, mermaid_text as q, mermaid_title};

#[derive(Clone, Copy, Debug, Default)]
pub struct PlanGraphInput<'a> {
    pub items: &'a [WorkItem],
    pub dependencies: &'a [Dependency],
    pub decisions: &'a [Decision],
    pub title: Option<&'a str>,
}

fn status_class(status: WorkItemStatus) -> &'static str {
    match status {
        WorkItemStatus::Pending => "pending",
        WorkItemStatus::Ready => "ready",
        WorkItemStatus::InProgress => "running",
        WorkItemStatus::Blocked => "blocked",
        WorkItemStatus::Done => "done",
        WorkItemStatus::Failed | WorkItemStatus::Cancelled => "failed",
    }
}

/// What a node of the diagram stands for.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Node<'a> {
    Item(&'a str),
    Decision(&'a str),
    External(&'a str),
}

impl<'a> Node<'a> {
    fn of(target: &'a DependencyTarget) -> Self {
        match target {
            DependencyTarget::WorkItem(target) => Self::Item(&target.work_item_id),
            DependencyTarget::Decision(target) => Self::Decision(&target.decision_id),
            DependencyTarget::External(target) => Self::External(&target.key),
        }
    }

    /// The id the node would like: a plan item's and a decision's own, and `ext_<key>` (#1459).
    fn wanted(&self) -> String {
        match self {
            Self::Item(id) | Self::Decision(id) => (*id).to_owned(),
            Self::External(key) => format!("ext_{key}"),
        }
    }
}

const CLASSES: [&str; 8] = [
    "  classDef pending fill:#f4f4f5,stroke:#a1a1aa",
    "  classDef ready fill:#dbeafe,stroke:#3b82f6",
    "  classDef running fill:#fef3c7,stroke:#f59e0b",
    "  classDef blocked fill:#fee2e2,stroke:#ef4444",
    "  classDef done fill:#dcfce7,stroke:#22c55e",
    "  classDef failed fill:#fecaca,stroke:#b91c1c",
    "  classDef decision fill:#ede9fe,stroke:#8b5cf6",
    "  classDef external fill:#e5e7eb,stroke:#6b7280,stroke-dasharray: 4 2",
];

pub fn plan_to_mermaid<'a>(input: PlanGraphInput<'a>) -> String {
    let mut lines = Vec::new();
    if let Some(title) = input.title.filter(|title| !title.is_empty()) {
        lines.extend([
            "---".to_owned(),
            format!("title: {}", mermaid_title(title)),
            "---".to_owned(),
        ]);
    }
    lines.push("flowchart LR".to_owned());
    let known: HashSet<&str> = input.items.iter().map(|item| item.id.as_str()).collect();
    let drawable = |dependency: &&Dependency| {
        let target = match &dependency.target {
            DependencyTarget::WorkItem(target) => known.contains(target.work_item_id.as_str()),
            _ => true,
        };
        dependency.status != DependencyStatus::Waived && known.contains(dependency.from.as_str()) && target
    };
    let shown: Vec<&Dependency> = input.dependencies.iter().filter(drawable).collect();
    // Items first, then decisions, then externals: each keeps the id it would like when Mermaid reads that
    // as a plain id and nothing listed earlier has it, so two ids never share a node.
    let targets = || shown.iter().map(|dependency| Node::of(&dependency.target));
    let nodes = input.items.iter().map(|item| Node::Item(&item.id));
    let nodes = nodes.chain(targets().filter(|node| matches!(node, Node::Decision(_))));
    let nodes = nodes.chain(targets().filter(|node| matches!(node, Node::External(_))));
    let mut ids = mermaid_keyed_ids(nodes.map(|node| (node.clone(), node.wanted())));
    let mut id = |node: Node<'a>| ids.id(&node, &node.wanted());
    for item in input.items {
        lines.push(format!(
            "  {}[\"{}<br/><small>{}</small>\"]:::{}",
            id(Node::Item(&item.id)),
            q(&item.slug),
            item.status,
            status_class(item.status)
        ));
    }
    let decisions: HashMap<&str, &Decision> = input
        .decisions
        .iter()
        .map(|decision| (decision.id.as_str(), decision))
        .collect();
    let mut drawn = HashSet::new();
    for dependency in &shown {
        let from = id(Node::Item(&dependency.from));
        let to = id(Node::of(&dependency.target));
        match &dependency.target {
            DependencyTarget::WorkItem(_) => {}
            DependencyTarget::Decision(target) => {
                if let Some(decision) = decisions.get(target.decision_id.as_str())
                    && drawn.insert(to.clone())
                {
                    let chosen = decision.chosen.as_deref().filter(|chosen| !chosen.is_empty());
                    let chosen = chosen.map_or(String::new(), |chosen| format!(" = {}", q(chosen)));
                    lines.push(format!(
                        "  {to}{{\"decision: {}<br/><small>{}{chosen}</small>\"}}:::decision",
                        q(&decision.key),
                        decision.status
                    ));
                }
            }
            DependencyTarget::External(target) => {
                if drawn.insert(to.clone()) {
                    lines.push(format!("  {to}[[\"external: {}\"]]:::external", q(&target.key)));
                }
            }
        }
        lines.push(edge(dependency, &from, &to));
    }
    lines.extend(CLASSES.map(str::to_owned));
    lines.join("\n")
}

fn edge(dependency: &Dependency, from: &str, to: &str) -> String {
    let mut label = Vec::new();
    if let DependencyTarget::WorkItem(target) = &dependency.target
        && let Some(stage) = target.stage.as_deref().filter(|stage| !stage.is_empty())
    {
        label.push(format!("@{stage}"));
    }
    if dependency.required_by != "start" {
        label.push(format!("#{}", dependency.required_by));
    }
    let arrow = match dependency.r#type {
        DependencyType::Blocks => "-->",
        DependencyType::Soft => "-.->",
        DependencyType::Informs => return format!("  {from} -. informs .-> {to}"),
    };
    if label.is_empty() {
        format!("  {from} {arrow} {to}")
    } else {
        format!("  {from} {arrow}|\"{}\"| {to}", q(&label.join(" ")))
    }
}
