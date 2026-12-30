//! Testing one prompt template by itself (#2472): the one-step workflow its trials run, and the values
//! a case does not give it.
//!
//! The step is an ordinary agent step that uses the template, so what the agent receives is what any
//! workflow step using it sends. What a grader reads is the step's one deliverable: the artifact kind
//! the template says it `produces`, or `result`.

use std::cell::RefCell;
use std::collections::BTreeSet;

use indexmap::{IndexMap, IndexSet};
use orrery_base::{Json, JsonObject, OrreryError, Result, describe_error};
use orrery_js::json::{self, to_value};
use orrery_model::model_evals::EvalTargetTemplate;
use orrery_model::workflow::ValidationIssue;
use orrery_model::{
    ARTIFACT_KIND_SCHEMA, EVAL_GIVEN_NODE, EVAL_GIVEN_VAR, EVAL_PROMPT_RESULT, EvalCase, EvalSuite, EvalVariant,
    NodeDef, PromptTemplate, WORKFLOW_DEFINITION_SCHEMA, WorkflowDefinition,
};
use serde_json::json;

use crate::expr::ast::{BinOp, Expr, ExprNode, UnaryOp};
use crate::expr::parser::stack_exceeded;
use crate::expr::{EvalOptions, JsValue, evaluate_ast, inherits, parse_expression, truthy};
use crate::template::{
    ExpressionUse, RenderOptions, TEMPLATE_AUTHORING_BOUNDS, TemplateRegistry, render_template, unknown_item,
};
use crate::util::frontmatter::extract_structured_data;
use crate::workflow::{UnlistedWorkflowKind, launch_work_item_problem, unlisted_workflow_id};

/// The id of the step that records what a case gives.
pub const EVAL_GIVEN_STEP: &str = "given";

const PROMPT_NODE: &str = "prompt";
const WORK_ITEM: &str = "workItem";
/// What stands in for the time of a run.
const NOW: &str = "1970-01-01T00:00:00.000Z";

fn gives_work_item(cases: &[EvalCase]) -> bool {
    cases.iter().any(|case| case.vars.contains_key(WORK_ITEM))
}

/// The kind of artifact a prompt's step makes.
fn result_kind(template: Option<&PromptTemplate>) -> &str {
    let declared = template.and_then(|template| template.produces.as_deref());
    let usable = declared.filter(|kind| ARTIFACT_KIND_SCHEMA.parse(&json!(kind)).is_ok());
    usable.unwrap_or(EVAL_PROMPT_RESULT)
}

/// The launch vars of a case's trials.
pub fn eval_case_vars(case: &EvalCase) -> JsonObject {
    let mut vars: JsonObject = case.vars.clone().into_iter().collect();
    if let Some(artifacts) = &case.artifacts {
        vars.insert(EVAL_GIVEN_VAR.to_owned(), to_value(artifacts));
    }
    vars
}

/// The names of the artifacts that any case gives.
pub fn eval_given_names(suite: &EvalSuite) -> Vec<&str> {
    let given = suite.cases.iter().filter_map(|case| case.artifacts.as_ref());
    let names: BTreeSet<&str> = given.flat_map(IndexMap::keys).map(String::as_str).collect();
    names.into_iter().collect()
}

/// The kind of a given artifact, from its name: `testReport` is a `test-report`.
pub fn eval_given_kind(name: &str) -> String {
    let mut kind = String::with_capacity(name.len() + 2);
    let mut before = None;
    for char in name.chars() {
        let starts_word = char.is_ascii_uppercase()
            && before.is_some_and(|before: char| before.is_ascii_lowercase() || before.is_ascii_digit());
        if starts_word {
            kind.push('-');
        }
        kind.push(if char == '_' { '-' } else { char.to_ascii_lowercase() });
        before = Some(char);
    }
    if ARTIFACT_KIND_SCHEMA.parse(&json!(kind)).is_ok() {
        kind
    } else {
        "generic".to_owned()
    }
}

/// The workflow a suite's prompt trials run. The same suite and template make the same definition,
/// under an id nothing lists and nothing but an eval trial may start (`workflow::unlisted`). Every
/// variant runs this one: a pack, a model or a role is chosen by its overrides, as for any run.
pub fn eval_prompt_workflow(
    target: &EvalTargetTemplate,
    suite: &EvalSuite,
    templates: &TemplateRegistry,
) -> Result<WorkflowDefinition> {
    let template = templates.find(&target.template);
    let kind = result_kind(template);
    let name = template
        .and_then(|template| template.name.as_deref())
        .unwrap_or(&target.template);
    let given = eval_given_names(suite);
    // As inputs too, so a template finds one by `artifacts.<name>` or by `inputs.<name>`.
    let inputs: Vec<Json> = given
        .iter()
        .map(|name| json!({ "name": name, "required": false }))
        .collect();
    let prompt = json!({
        "type": "agent",
        "agent": to_value(&target.agent),
        "template": target.template,
        "inputs": inputs,
        "produces": [{ "kind": kind, "path": format!(".orrery/evals/{kind}.md") }],
    });
    let (nodes, edges) = if given.is_empty() {
        (
            json!({ "start": { "type": "start" }, PROMPT_NODE: prompt, "done": { "type": "end" } }),
            json!([{ "from": "start", "to": PROMPT_NODE }, { "from": PROMPT_NODE, "to": "done" }]),
        )
    } else {
        (
            json!({
                "start": { "type": "start" },
                EVAL_GIVEN_STEP: { "type": EVAL_GIVEN_NODE },
                PROMPT_NODE: prompt,
                "done": { "type": "end" },
            }),
            json!([
                { "from": "start", "to": EVAL_GIVEN_STEP },
                { "from": EVAL_GIVEN_STEP, "to": PROMPT_NODE },
                { "from": PROMPT_NODE, "to": "done" },
            ]),
        )
    };
    let mut definition = json!({
        "id": "prompt",
        "name": format!("Prompt: {name}"),
        "start": "start",
        "nodes": nodes,
        "edges": edges,
    });
    // A run reads `workItem` from its vars only when its workflow says it takes one.
    if gives_work_item(&suite.cases) {
        definition["inputs"] = json!({ WORK_ITEM: "The case's work item" });
    }
    let mut definition = WORKFLOW_DEFINITION_SCHEMA.parse(&definition)?;
    let id = unlisted_workflow_id(UnlistedWorkflowKind::EvalPrompt, &json::stringify(&definition));
    definition["id"] = json!(id);
    json::from_value(definition).map_err(OrreryError::foreign)
}

/// What a run supplies by itself. The values stand in for it while a template is checked, and nothing
/// is decided by them: a branch or a list that depends on one is checked whichever way it goes.
fn from_the_run() -> JsValue {
    JsValue::from(json!({
        "workspace": { "cwd": "/workspace", "branch": "branch" },
        "run": { "id": "run", "status": "running" },
        "step": { "attempt": 1 },
        "steps": {},
        "now": NOW,
        "deliverables": [],
        "riskMatrix": {},
        "memory": "(memory)",
    }))
}

/// The kind, and so the name, of what a prompt target's workflow makes.
pub fn eval_prompt_result(definition: &WorkflowDefinition) -> Option<&str> {
    match definition.nodes.get(PROMPT_NODE)? {
        NodeDef::Agent(step) => step.produces.first().map(|spec| spec.kind.as_str()),
        _ => None,
    }
}

/// What a template finds in an artifact a case gives. It has no `path`: there is no file.
const GIVEN_FIELDS: [&str; 9] = [
    "content",
    "data",
    "name",
    "kind",
    "version",
    "mediaType",
    "size",
    "id",
    "createdAt",
];

/// A given artifact as a template reads it.
fn given_artifact(name: &str, kind: &str, content: &str) -> Result<JsValue> {
    let data = extract_structured_data(content, Some("text/markdown"))?;
    Ok(JsValue::object([
        ("id", JsValue::string(name)),
        ("version", JsValue::Number(1.0)),
        ("mediaType", JsValue::string("text/markdown")),
        ("size", JsValue::Number(content.len() as f64)),
        ("createdAt", JsValue::string(NOW)),
        ("name", JsValue::string(name)),
        ("kind", JsValue::string(kind)),
        ("content", JsValue::string(content)),
        ("data", JsValue::from(Json::Object(data))),
    ]))
}

/// The launch vars that a template reads by a name of their own.
const NAMED_VARS: [&str; 4] = [WORK_ITEM, "iteration", "item", "index"];

/// What the suite's cases do not give the template, in any variant's pack. Each case is rendered as
/// its step would be, so a value behind an `{{#if}}` is needed only where that branch is taken, or
/// could be: when the run itself decides, both are. A value that is left out renders as nothing, which
/// is a prompt nobody meant to test.
///
/// Every variant runs one workflow, so a pack whose template names another result is refused.
///
/// Fails when no template has the target's name.
pub fn eval_prompt_issues(
    target: &EvalTargetTemplate,
    suite: &EvalSuite,
    templates: &TemplateRegistry,
) -> Result<Vec<ValidationIssue>> {
    let issues: RefCell<IndexSet<ValidationIssue>> = RefCell::default();
    let add = |path: String, message: String| {
        issues.borrow_mut().insert(ValidationIssue { path, message });
    };
    let mut used: IndexMap<&str, &PromptTemplate> = IndexMap::new();
    let result = result_kind(Some(templates.get(&target.template)?));
    for (i, EvalVariant { overrides, .. }) in suite.variants.iter().enumerate() {
        let pack = overrides
            .as_ref()
            .and_then(|overrides| overrides.template_pack.as_deref());
        let template = templates.get_in_pack(&target.template, pack)?;
        used.insert(&template.id, template);
        // One that names none is still asked for this one, by the step.
        let kind = result_kind(Some(template));
        if template.produces.is_some() && kind != result {
            add(
                format!("variants.{i}.overrides.templatePack"),
                format!(
                    "its template \"{}\" produces \"{kind}\", but the trials of \"{}\" make \"{result}\"",
                    template.id, target.template
                ),
            );
        }
    }
    let work_items = gives_work_item(&suite.cases);
    let from_run = from_the_run();
    'cases: for (i, EvalCase { vars, artifacts, .. }) in suite.cases.iter().enumerate() {
        let at = format!("cases.{i}.vars");
        if work_items {
            let problem = match vars.get(WORK_ITEM) {
                None => Some("is missing: when one case gives a work item, all of them must"),
                Some(item) => launch_work_item_problem(item),
            };
            if let Some(problem) = problem {
                add(format!("{at}.{WORK_ITEM}"), problem.to_owned());
                continue;
            }
        }
        if vars.contains_key(EVAL_GIVEN_VAR) {
            let path = format!("{at}.{EVAL_GIVEN_VAR}");
            add(path, "is a name Orrery keeps for itself".to_owned());
        }
        let own_artifacts = format!("cases.{i}.artifacts");
        let mut by_name: IndexMap<&str, JsValue> = IndexMap::new();
        let mut by_kind: IndexMap<String, JsValue> = IndexMap::new();
        for (name, content) in artifacts.iter().flatten() {
            let kind = eval_given_kind(name);
            // A grader finds the result by its kind too, and must not find this one in its place.
            if kind == result && name != result {
                let message = format!("is of the kind the prompt produces, so it must be called \"{result}\"");
                add(format!("{own_artifacts}.{name}"), message);
            }
            let Ok(artifact) = given_artifact(name, &kind, content) else {
                // The parser quotes what it could not read.
                let message = "has front matter that cannot be read";
                add(format!("{own_artifacts}.{name}"), message.to_owned());
                continue 'cases;
            };
            by_name.insert(name, artifact.clone());
            by_kind.insert(kind, artifact);
        }
        let by_name = JsValue::object(by_name);
        let by_kind = JsValue::object(by_kind.iter().map(|(kind, artifact)| (kind.as_str(), artifact.clone())));
        let vars = JsValue::object(vars.iter().map(|(name, value)| (name.as_str(), JsValue::from(value))));
        let own = NAMED_VARS.map(|name| (name.into(), own_property(&vars, name)));
        let own = own.into_iter().chain([
            ("vars".into(), vars.clone()),
            ("artifacts".into(), by_name.clone()),
            ("artifactsByKind".into(), by_kind.clone()),
            ("inputs".into(), by_name.clone()),
        ]);
        let context = JsValue::object(from_run.entries().into_iter().chain(own));
        for template in used.values() {
            let reads = format!("the prompt template \"{}\" reads", template.id);
            let cannot_give = |name: &str| {
                let message = format!("{reads} \"{name}\", which a case cannot give");
                add("target.template".to_owned(), message);
            };
            let missing = |path: &[String], scope: &Scope<'_>| {
                let (root, rest) = path
                    .split_first()
                    .map_or(("", path), |(root, rest)| (root.as_str(), rest));
                if scope.is_from_run(root) {
                    return;
                }
                let name = path.join(".");
                let value = own_property(scope.values, root);
                let asks_for_kind = root == "artifactsByKind";
                let given = match root {
                    "artifacts" | "inputs" => Some(&by_name),
                    "artifactsByKind" => Some(&by_kind),
                    _ => None,
                };
                if root == "vars" && !rest.is_empty() {
                    add(
                        format!("{at}.{}", rest.join(".")),
                        format!("is missing, and {reads} it"),
                    );
                } else if NAMED_VARS.contains(&root) && value.strict_eq(&own_property(&vars, root)) {
                    add(format!("{at}.{name}"), format!("is missing, and {reads} it"));
                } else if let Some(given) = given.filter(|given| value.strict_eq(given)) {
                    match rest {
                        [] => cannot_give(&name),
                        [_, field, ..] if !GIVEN_FIELDS.contains(&field.as_str()) => cannot_give(&name),
                        [wanted, fields @ ..] if has_own(given, wanted) => {
                            let path = if asks_for_kind {
                                own_artifacts.clone()
                            } else {
                                format!("{own_artifacts}.{wanted}")
                            };
                            add(path, format!("has no \"{}\", and {reads} it", fields.join(".")));
                        }
                        [wanted, ..] if asks_for_kind => {
                            let message = format!("gives none of kind \"{wanted}\", and {reads} one");
                            add(own_artifacts.clone(), message);
                        }
                        [wanted, ..] => add(
                            format!("{own_artifacts}.{wanted}"),
                            format!("is missing, and {reads} it"),
                        ),
                    }
                } else if !has(&context, root) && !matches!(value, JsValue::Undefined) {
                    // Something an {{#each}} went over: it came from the case, whatever it is called here.
                    add(at.clone(), format!("{reads} \"{name}\", which is missing"));
                } else {
                    cannot_give(&name);
                }
            };
            let on_expression = |src: &str, values: &JsValue, used: ExpressionUse| {
                let e = parse_expression(src)?;
                if e.height > MAX_HEIGHT {
                    return Err(stack_exceeded());
                }
                let scope = Scope {
                    values,
                    from_run: &from_run,
                };
                let optional = used == ExpressionUse::Condition;
                scope.needs(&e, optional, &mut |path| missing(path, &scope))?;
                match used {
                    ExpressionUse::Value => Ok(false),
                    ExpressionUse::Condition => Ok(scope.decide(&e)?.is_none()),
                    ExpressionUse::List => scope.uncertain(&e),
                }
            };
            let partial = |name: &str| templates.partial(name);
            let options = RenderOptions {
                partials: Some(&partial),
                max_output_length: Some(TEMPLATE_AUTHORING_BOUNDS.max_output_length),
                max_operations: Some(TEMPLATE_AUTHORING_BOUNDS.max_operations),
                on_expression: Some(&on_expression),
                ..RenderOptions::default()
            };
            if let Err(error) = render_template(&template.body, &context, &options) {
                // The renderer's own errors name template text only. Any other may quote a value.
                let why = if error.is_orrery() {
                    format!(": {}", describe_error(&error).message)
                } else {
                    String::new()
                };
                let message = format!(
                    "the prompt template \"{}\" cannot be rendered with it{why}",
                    template.id
                );
                add(format!("cases.{i}"), message);
            }
        }
    }
    Ok(issues.into_inner().into_iter().collect())
}

/// The longest expression that is looked into. It is as deep as this in recursion, and Node, where the
/// stack holds more, fails in the same way in the end.
const MAX_HEIGHT: u32 = 250;

/// Functions whose first argument may be missing: asking whether it is there is what they are for.
const ASKS: [&str; 3] = ["exists", "empty", "bool"];

fn has_own(object: &JsValue, name: &str) -> bool {
    matches!(object, JsValue::Object(entries) if entries.contains_key(name))
}

fn has(object: &JsValue, name: &str) -> bool {
    has_own(object, name) || inherits(name)
}

/// `object[name]`, without what every object inherits.
fn own_property(object: &JsValue, name: &str) -> JsValue {
    match object {
        JsValue::Object(entries) => entries.get(name).cloned().unwrap_or_default(),
        _ => JsValue::Undefined,
    }
}

/// The values an expression reads in one place of a template.
struct Scope<'a> {
    values: &'a JsValue,
    /// What stands in for the run's own.
    from_run: &'a JsValue,
}

impl Scope<'_> {
    /// Whether `name` is something only the run has here, not a case's value that took its name.
    fn is_from_run(&self, name: &str) -> bool {
        let value = own_property(self.values, name);
        let stands_in = own_property(self.from_run, name);
        value.strict_eq(&unknown_item()) || (!matches!(stands_in, JsValue::Undefined) && value.strict_eq(&stands_in))
    }

    fn evaluate(&self, e: &Expr) -> Result<JsValue> {
        evaluate_ast(e, self.values, &EvalOptions::default())
    }

    /// Whether the value of any of `parts` could be another in the run than it is here.
    fn any_uncertain<'e>(&self, parts: impl IntoIterator<Item = &'e Expr>) -> Result<bool> {
        for part in parts {
            if self.uncertain(part)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether the value of `e` could be another in the run than it is here.
    fn uncertain(&self, e: &Expr) -> Result<bool> {
        match &e.node {
            ExprNode::Lit(_) => Ok(false),
            ExprNode::Ident(name) => Ok(self.is_from_run(name)),
            ExprNode::Member { obj, .. } => self.uncertain(obj),
            ExprNode::Index { obj, idx } => self.any_uncertain([&**obj, &**idx]),
            ExprNode::List(items) | ExprNode::Call { args: items, .. } => self.any_uncertain(items),
            ExprNode::Unary { x, .. } => self.uncertain(x),
            ExprNode::Cond { c, a, b } => match self.decide(c)? {
                None => Ok(true),
                Some(taken) => self.uncertain(if taken { a } else { b }),
            },
            ExprNode::Bin {
                op: op @ (BinOp::And | BinOp::Or),
                l,
                r,
            } => match self.decide(l)? {
                None => Ok(true),
                // Decided by the left alone: its value is the result, and only that can differ.
                Some(left) if left == (*op == BinOp::Or) => self.uncertain(l),
                Some(_) => self.uncertain(r),
            },
            ExprNode::Bin { l, r, .. } => self.any_uncertain([&**l, &**r]),
        }
    }

    /// Whether `e` is truthy in the run, or `None` when only the run can tell.
    fn decide(&self, e: &Expr) -> Result<Option<bool>> {
        match &e.node {
            ExprNode::Unary { op: UnaryOp::Not, x } => Ok(self.decide(x)?.map(|x| !x)),
            ExprNode::Bin {
                op: op @ (BinOp::And | BinOp::Or),
                l,
                r,
            } => {
                let settles = *op == BinOp::Or;
                let both = [self.decide(l)?, self.decide(r)?];
                if both.contains(&Some(settles)) {
                    return Ok(Some(settles));
                }
                Ok((!both.contains(&None)).then_some(!settles))
            }
            _ if self.uncertain(e)? => Ok(None),
            _ => Ok(Some(truthy(&self.evaluate(e)?))),
        }
    }

    /// Report each value `e` reads that is not there. `optional` is a place where missing is an answer:
    /// a condition, one side of a comparison, the left of `||`. Only what evaluating it could reach
    /// counts. An explicit null is there.
    fn needs(&self, e: &Expr, optional: bool, missing: &mut dyn FnMut(&[String])) -> Result<()> {
        match &e.node {
            ExprNode::Lit(_) => Ok(()),
            ExprNode::Ident(_) | ExprNode::Member { .. } | ExprNode::Index { .. } => {
                let mut path: Vec<String> = Vec::new();
                let mut unknown_key = false;
                let mut root = e;
                loop {
                    root = match &root.node {
                        ExprNode::Member { obj, prop } => {
                            path.push(prop.to_string());
                            obj
                        }
                        ExprNode::Index { obj, idx } => {
                            self.needs(idx, optional, missing)?;
                            let own = self.uncertain(idx)?;
                            unknown_key |= own;
                            let key = if own { JsValue::Undefined } else { self.evaluate(idx)? };
                            path.push(match key {
                                JsValue::String(_) | JsValue::Number(_) => key.to_js_string().to_string(),
                                _ => "?".to_owned(),
                            });
                            obj
                        }
                        _ => break,
                    };
                }
                let ExprNode::Ident(name) = &root.node else {
                    // A path into a function's result or a list: what is missing there is what that was
                    // made from.
                    return self.needs(root, optional, missing);
                };
                // Which one it reads is the run's to say, so no case can be shown to have it.
                if !optional && (unknown_key || matches!(self.evaluate(e)?, JsValue::Undefined)) {
                    path.push(name.to_string());
                    path.reverse();
                    missing(&path);
                }
                Ok(())
            }
            ExprNode::List(items) => {
                for item in items {
                    self.needs(item, optional, missing)?;
                }
                Ok(())
            }
            ExprNode::Call { name, args } => {
                if let ("default", [first, fallback, ..]) = (&**name, args.as_slice()) {
                    self.needs(first, true, missing)?;
                    let given = self.evaluate(first)?;
                    if self.uncertain(first)? || given.is_nullish() || given.as_str() == Some("") {
                        self.needs(fallback, optional, missing)?;
                    }
                    return Ok(());
                }
                for (i, arg) in args.iter().enumerate() {
                    let asked = i == 0 && ASKS.contains(&&**name);
                    self.needs(arg, optional || asked, missing)?;
                }
                Ok(())
            }
            ExprNode::Unary { op, x } => self.needs(x, optional || *op == UnaryOp::Not, missing),
            ExprNode::Cond { c, a, b } => {
                self.needs(c, true, missing)?;
                let taken = self.decide(c)?;
                if taken != Some(false) {
                    self.needs(a, optional, missing)?;
                }
                if taken != Some(true) {
                    self.needs(b, optional, missing)?;
                }
                Ok(())
            }
            ExprNode::Bin {
                op: op @ (BinOp::And | BinOp::Or),
                l,
                r,
            } => {
                self.needs(l, true, missing)?;
                if self.decide(l)? != Some(*op == BinOp::Or) {
                    self.needs(r, optional, missing)?;
                }
                Ok(())
            }
            ExprNode::Bin { op, l, r } => {
                let compares = optional || matches!(op, BinOp::Eq | BinOp::Ne);
                self.needs(l, compares, missing)?;
                self.needs(r, compares, missing)
            }
        }
    }
}
