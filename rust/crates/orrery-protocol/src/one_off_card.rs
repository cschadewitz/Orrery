//! Whether the approval card of a one-off workflow can show all of it (#2445; incubating flag
//! `one-off-workflows`). The app and the command line draw the card and offer no approval for arguments
//! that it cannot show whole; the daemon proposes none of those.
//!
//! Only what it refuses is here, in the order in which the card is read: the words of a card are for the
//! clients, which stay TypeScript.
//!
//! From packages/protocol/src/one-off-card.ts.

use std::collections::{HashMap, HashSet};

use orrery_js::json::{Map, Value, json};
use orrery_js::regexp;
use orrery_js::string::units;
use orrery_model::WORKFLOW_DEFINITION_SCHEMA;
use orrery_schema::Parse;

use crate::one_off::{
    CheckedQuestion, CoordinatorCheckedOneOffAgents, CoordinatorCheckedOneOffRuns, CoordinatorOneOffActionArgs,
};

const STEP_TYPES: [&str; 9] = [
    "start",
    "end",
    "agent",
    "decision",
    "gate",
    "set",
    "loop",
    "parallel",
    "subworkflow",
];
/// Labels a workflow file has at its top. Orrery ignores them here (`check_one_off_workflow`).
const IGNORED: [&str; 4] = ["id", "version", "name", "description"];

type Shown = Result<(), String>;

/// Why a card cannot show a proposed action's arguments whole, or `None` when it can.
pub fn one_off_card_refusal(args: &Value) -> Option<String> {
    read(args).err()
}

fn refuse<T>(reason: impl Into<String>) -> Result<T, String> {
    Err(reason.into())
}

fn read(raw: &Value) -> Shown {
    let Ok(args) = CoordinatorOneOffActionArgs::parse(raw) else {
        return refuse("its arguments are not a one-off workflow this version can read");
    };
    let checked = args.checked;
    if args.max_turns.is_some_and(|max| max != checked.turn_limit.max) {
        return refuse("the turn limit it asks for is not the one Orrery checked");
    }
    let mut reader = Reader {
        agents: by_path(checked.agents, |agent| &agent.path)?,
        questions: by_path(checked.questions, |question| &question.path)?,
        runs: by_path(checked.runs, |run| &run.path)?,
        workflows: checked.workflows.into_iter().map(|workflow| workflow.id).collect(),
    };

    let own = args
        .graph
        .into_iter()
        .filter(|(key, _)| !IGNORED.contains(&key.as_str()));
    let mut body: Map<String, Value> = own.collect();
    let whole = Value::Object(body.clone());
    for field in ["id", "name"] {
        body.insert(field.to_owned(), json!("one-off"));
    }
    let Ok(definition) = WORKFLOW_DEFINITION_SCHEMA.safe_parse(&Value::Object(body)) else {
        return refuse("its graph is not a workflow this version can read");
    };
    if drops(&whole, &definition) {
        return refuse("its graph holds something this version does not know");
    }
    reader.graph(&definition, "graph")?;
    if reader.agents.len() + reader.questions.len() + reader.runs.len() > 0 {
        return refuse("what Orrery checked names a step that is not in the graph");
    }
    Ok(())
}

/// What the daemon checked and no step has named yet, by the path of its step.
struct Reader {
    agents: HashMap<String, CoordinatorCheckedOneOffAgents>,
    questions: HashMap<String, CheckedQuestion>,
    runs: HashMap<String, CoordinatorCheckedOneOffRuns>,
    workflows: HashSet<String>,
}

impl Reader {
    fn graph(&mut self, read: &Value, path: &str) -> Shown {
        let nodes = entries(&read["nodes"]);
        let has = |id: &Value| id.as_str().is_some_and(|id| read["nodes"].get(id).is_some());
        let mut edges = read["edges"].as_array().into_iter().flatten();
        if !has(&read["start"]) || edges.any(|edge| !has(&edge["from"]) || !has(&edge["to"])) {
            return refuse("its graph has an arrow to a step that is not there");
        }
        for (id, node) in nodes {
            let kind = text(&node["type"]);
            if !STEP_TYPES.contains(&kind) {
                return refuse(format!("it has a step of type {}", show(kind)));
            }
            self.step(id, kind, node, &format!("{path}.nodes.{id}"))?;
        }
        Ok(())
    }

    fn step(&mut self, id: &str, kind: &str, read: &Value, at: &str) -> Shown {
        if kind == "agent" {
            self.prompt(id, read, at)?;
        }
        if kind == "gate" || (kind == "decision" && read["source"]["kind"] == "human") {
            self.question(id, read, at)?;
        }
        for (key, value) in entries(read) {
            match (kind, key.as_str()) {
                ("decision", "source") if value["kind"] == "agent" => {
                    self.prompt(id, value, &format!("{at}.source"))?;
                }
                ("loop", "body") => self.body(value, &format!("{at}.body"))?,
                ("parallel", "branches") => {
                    for (name, branch) in entries(value) {
                        self.body(branch, &format!("{at}.branches.{name}"))?;
                    }
                }
                ("parallel", "forEach") => {
                    if value.get("workflow").is_some() {
                        return refuse("it chooses a workflow while it runs");
                    }
                    if let Some(body) = value.get("body") {
                        self.body(body, &format!("{at}.forEach.body"))?;
                    }
                }
                ("subworkflow", "workflow") => self.run(&format!("{at}.workflow"), text(value))?,
                _ => {}
            }
        }
        Ok(())
    }

    /// What a container runs: a graph of its own, or a published workflow.
    fn body(&mut self, read: &Value, at: &str) -> Shown {
        match read.get("graph") {
            Some(graph) if graph.is_object() => self.graph(graph, &format!("{at}.graph")),
            _ => self.run(at, text(&read["workflow"])),
        }
    }

    fn prompt(&mut self, step: &str, read: &Value, path: &str) -> Shown {
        let Some(checked) = self.agents.remove(path) else {
            return refuse(format!("Orrery did not check the agent of the step {step}"));
        };
        let template = checked.template.as_ref().map(|template| template.id.as_str());
        if read.get("template").and_then(Value::as_str) != template {
            return refuse(format!("the template of the step {step} is not the one Orrery read"));
        }
        if template.is_none() && !read["prompt"].is_string() {
            return refuse(format!("the step {step} has no prompt to show"));
        }
        Ok(())
    }

    fn question(&mut self, step: &str, read: &Value, path: &str) -> Shown {
        let Some(checked) = self.questions.remove(path) else {
            return refuse(format!("Orrery did not check who answers the step {step}"));
        };
        let field = |name: &str| read.get(name).and_then(Value::as_str);
        let when = field("autoApproveWhen");
        let option = when.and_then(|_| field("autoOption").or_else(|| read["options"][0]["id"].as_str()));
        let automatic = checked.automatic.as_ref();
        if when != automatic.map(|automatic| automatic.when.as_str())
            || option != automatic.map(|automatic| automatic.option.as_str())
        {
            return refuse(format!("who answers the step {step} is not what Orrery checked"));
        }
        Ok(())
    }

    fn run(&mut self, path: &str, id: &str) -> Shown {
        let checked = self.runs.get(path).is_some_and(|run| run.id == id);
        if !checked || !self.workflows.contains(id) {
            return refuse(format!("Orrery did not check the published workflow {}", show(id)));
        }
        self.runs.remove(path);
        Ok(())
    }
}

/// `text` with every character that would not show, or would reorder the rest, written out.
fn show(text: &str) -> String {
    let hidden = regexp!(
        r"[\p{Cc}\p{Cf}\p{Cs}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]",
        "gu"
    );
    hidden.replace_with(text, |found| match found.get(0).unwrap_or_default() {
        plain @ ("\n" | "\t") => plain.to_owned(),
        // Half a pair counts as itself.
        hidden => match units(hidden)[..] {
            [unit] => format!("[U+{unit:04X}]"),
            _ => format!("[U+{:04X}]", hidden.chars().next().map_or(0, u32::from)),
        },
    })
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn entries(value: &Value) -> impl Iterator<Item = (&String, &Value)> {
    value.as_object().into_iter().flatten()
}

fn by_path<T>(items: Vec<T>, path: impl Fn(&T) -> &String) -> Result<HashMap<String, T>, String> {
    let count = items.len();
    let map: HashMap<_, _> = items.into_iter().map(|item| (path(&item).clone(), item)).collect();
    if map.len() != count {
        return refuse("Orrery's check names one step twice");
    }
    Ok(map)
}

/// Whether reading `raw` left any of its keys out, at any depth.
fn drops(raw: &Value, read: &Value) -> bool {
    match (raw, read) {
        (Value::Array(raw), Value::Array(read)) => {
            let read = read.iter().chain(std::iter::repeat(&Value::Null));
            raw.iter().zip(read).any(|(raw, read)| drops(raw, read))
        }
        (Value::Object(raw), Value::Object(read)) => raw
            .iter()
            .any(|(key, value)| read.get(key).is_none_or(|read| drops(value, read))),
        _ => false,
    }
}
