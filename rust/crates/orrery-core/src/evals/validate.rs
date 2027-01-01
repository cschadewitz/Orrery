//! What is wrong with a suite (#2464), beyond its format: ids that clash, names that name nothing, and
//! inputs a launch would refuse. Every problem is reported with its path; nothing is thrown.
//!
//! What the workspace holds comes in through the context. A question the context cannot answer is
//! skipped, so a suite can be checked with no workspace at hand.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use indexmap::{IndexMap, IndexSet};
use orrery_base::{JsonObject, Result};
use orrery_js::json::{stringify, to_value};
use orrery_js::regexp::RegExp;
use orrery_model::model_agent::AgentSelectorId;
use orrery_model::model_run::RunOverridesModel;
use orrery_model::model_workflow_inputs::WorkflowInputDeclarationType;
use orrery_model::workflow::{Graph, ValidationIssue, ValidationResult};
use orrery_model::workflow_inputs::{sensitive_input_names, validate_workflow_inputs};
use orrery_model::{
    AgentSelector, DecisionSource, EvalGrader, EvalSuite, EvalSuiteWorkspace, EvalTarget, EvalVariant, NodeDef,
    RevisionCapability, SubworkflowRef, WorkflowDefinition,
};
use serde_json::json;

use super::plan::{eval_answers_for, eval_graders_for, eval_trial_count};
use super::prompt::{eval_given_names, eval_prompt_issues, eval_prompt_workflow};
use crate::expr::parse_expression;
use crate::template::TemplateRegistry;

/// Whether the workspace has something of this name.
pub type HasName<'a> = Rc<dyn Fn(&str) -> bool + 'a>;

#[derive(Clone, Default)]
pub struct EvalValidationContext<'a> {
    /// The definition a launch of this id would run; at a version when one is named.
    pub workflow: Option<Rc<dyn Fn(&str, Option<&str>) -> Option<Arc<WorkflowDefinition>> + 'a>>,
    pub has_template: Option<HasName<'a>>,
    pub has_template_pack: Option<HasName<'a>>,
    /// The prompt templates themselves. A suite that tests one needs them to be checked fully: which
    /// values its cases leave out, and what its result is called. They answer the two questions above
    /// when those are not given.
    pub templates: Option<&'a TemplateRegistry>,
    pub has_agent: Option<Rc<dyn Fn(&AgentSelector) -> bool + 'a>>,
}

/// What a workflow offers a suite: the questions it may ask a person, and the artifacts it says it makes.
#[derive(Default)]
pub struct EvalOffers {
    /// Question node id to the option ids of each question with that id, one set for each: a nested
    /// graph may use an id again, and an answer goes to all of them.
    pub questions: IndexMap<String, Vec<IndexSet<String>>>,
    pub artifacts: IndexSet<String>,
    /// Some of its work is in another workflow or a plugin, so what it makes is not all listed here.
    pub partial: bool,
}

impl EvalOffers {
    pub fn of(definition: &WorkflowDefinition) -> Self {
        let mut offers = EvalOffers::default();
        offers.walk(Graph::from(definition));
        offers
    }

    fn nested(&mut self, target: &SubworkflowRef) {
        match target {
            SubworkflowRef::Graph(inline) => self.walk(Graph::from(&inline.graph)),
            SubworkflowRef::Workflow(_) => self.partial = true,
        }
    }

    fn makes(&mut self, kind: &str, name: &str) {
        self.artifacts.insert(kind.to_owned());
        self.artifacts.insert(name.to_owned());
    }

    fn asks<'a>(&mut self, id: &str, options: impl Iterator<Item = &'a str>, revision: Option<&RevisionCapability>) {
        // Asking for changes takes a written correction, so it cannot be a fixed answer.
        let fixed = options.filter(|option| revision.is_none_or(|revision| revision.action_id != *option));
        let options = fixed.map(str::to_owned).collect();
        self.questions.entry(id.to_owned()).or_default().push(options);
    }

    fn walk(&mut self, graph: Graph<'_>) {
        for (id, node) in graph.nodes {
            match node {
                NodeDef::Gate(node) => {
                    let options = node.options.iter().map(|option| option.id.as_str());
                    self.asks(id, options, node.revision.as_ref());
                }
                NodeDef::Decision(node) => match &node.source {
                    DecisionSource::Human(_) => {
                        let options = node.options.iter().map(|option| option.id.as_str());
                        self.asks(id, options, node.revision.as_ref());
                    }
                    DecisionSource::Agent(source) => {
                        if let Some(spec) = &source.produces {
                            self.makes(&spec.kind, spec.name.as_deref().unwrap_or(&spec.kind));
                        }
                    }
                    _ => {}
                },
                NodeDef::Agent(node) => {
                    for spec in &node.produces {
                        self.makes(&spec.kind, spec.name.as_deref().unwrap_or(&spec.kind));
                    }
                    if let Some(output) = &node.output {
                        self.makes(&output.kind, output.name.as_deref().unwrap_or(id));
                    }
                    if let Some(command) = &node.command {
                        self.makes(&command.kind, command.name.as_deref().unwrap_or(id));
                    }
                    self.partial |= node.review.is_some();
                }
                NodeDef::Loop(node) => self.nested(&node.body),
                NodeDef::Parallel(node) => {
                    for branch in node.branches.iter().flat_map(IndexMap::values) {
                        self.nested(branch);
                    }
                    if let Some(for_each) = &node.for_each {
                        if let Some(body) = &for_each.body {
                            self.nested(body);
                        }
                        self.partial |= for_each.workflow.as_ref().is_some_and(|workflow| !workflow.is_empty());
                    }
                }
                NodeDef::Subworkflow(_) | NodeDef::Custom(_) => self.partial = true,
                NodeDef::Start(_) | NodeDef::End(_) | NodeDef::Set(_) => {}
            }
        }
    }
}

fn answers_to(selector: &AgentSelector, role: &str) -> bool {
    match selector {
        AgentSelector::String(name) => name == role,
        AgentSelector::Role(selector) => selector.role == role,
        AgentSelector::Id(_) => false,
    }
}

/// The inputs a case gives a value that a suite, being a plain file, may not hold. A secret's id is no such value.
pub fn eval_protected_vars<'a>(definition: &'a WorkflowDefinition, vars: &JsonObject) -> Vec<&'a str> {
    let schema = definition.input_schema.as_ref();
    let is_secret = |name: &str| {
        let declared = schema.and_then(|schema| schema.fields.get(name));
        declared.is_some_and(|field| field.r#type == WorkflowInputDeclarationType::Secret)
    };
    let mut names = sensitive_input_names(schema);
    names.retain(|name| vars.contains_key(*name) && !is_secret(name));
    names
}

fn artifacts_read(grader: &EvalGrader) -> &[String] {
    match grader {
        EvalGrader::Judge(grader) => &grader.artifacts,
        EvalGrader::Field(grader) => std::slice::from_ref(&grader.artifact),
        EvalGrader::Text(grader) => std::slice::from_ref(&grader.artifact),
        EvalGrader::Outcome(_) | EvalGrader::Expression(_) | EvalGrader::Usage(_) => &[],
    }
}

/// Which of the workflows that trials run: the template's own, or one by id and version.
type Wanted<'a> = Option<(&'a str, Option<&'a str>)>;

struct Checked {
    definition: Arc<WorkflowDefinition>,
    offers: EvalOffers,
}

impl Checked {
    fn new(definition: Arc<WorkflowDefinition>) -> Self {
        let offers = EvalOffers::of(&definition);
        Checked { definition, offers }
    }
}

struct Checker<'a> {
    suite: &'a EvalSuite,
    context: EvalValidationContext<'a>,
    definitions: IndexMap<Wanted<'a>, Checked>,
    errors: Vec<ValidationIssue>,
    warnings: Vec<ValidationIssue>,
}

/// Every problem of a suite. Fails only when a prompt's own workflow cannot be made, which is a bug.
pub fn validate_eval_suite(suite: &EvalSuite, context: &EvalValidationContext<'_>) -> Result<ValidationResult> {
    let mut context = context.clone();
    if let Some(templates) = context.templates {
        let has_template: HasName<'_> = Rc::new(|id| templates.has(id));
        let has_pack: HasName<'_> = Rc::new(|pack| templates.packs().iter().any(|known| known == pack));
        context.has_template.get_or_insert(has_template);
        context.has_template_pack.get_or_insert(has_pack);
    }
    let mut checker = Checker {
        suite,
        context,
        definitions: IndexMap::new(),
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    checker.plan();
    checker.variants()?;
    checker.graders();
    checker.answers_and_inputs();
    Ok(ValidationResult::new(checker.errors, checker.warnings))
}

impl<'a> Checker<'a> {
    fn error(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.errors.push(ValidationIssue::new(path, message));
    }

    fn warn(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.warnings.push(ValidationIssue::new(path, message));
    }

    fn unique<'i>(&mut self, ids: impl Iterator<Item = &'i str>, path: &str, taken: &HashSet<&'i str>) {
        let mut seen = taken.clone();
        for (i, id) in ids.enumerate() {
            if !seen.insert(id) {
                self.error(format!("{path}.{i}.id"), format!("\"{id}\" is used twice"));
            }
        }
    }

    fn plan(&mut self) {
        let suite = self.suite;
        let none = HashSet::new();
        self.unique(suite.cases.iter().map(|case| case.id.as_str()), "cases", &none);
        self.unique(
            suite.variants.iter().map(|variant| variant.id.as_str()),
            "variants",
            &none,
        );
        self.unique(suite.graders.iter().map(EvalGrader::id), "graders", &none);
        let suite_graders: HashSet<&str> = suite.graders.iter().map(EvalGrader::id).collect();
        for (i, case) in suite.cases.iter().enumerate() {
            let path = format!("cases.{i}.graders");
            self.unique(case.graders.iter().map(EvalGrader::id), &path, &suite_graders);
        }

        let planned = eval_trial_count(suite);
        let most = suite.limits.max_trials;
        if planned > most {
            let (cases, variants, repeats) = (suite.cases.len(), suite.variants.len(), suite.repeats);
            self.error(
                "limits.maxTrials",
                format!(
                    "the suite plans {planned} trials ({cases} cases x {variants} variants x {repeats} repeats), \
                     more than {most}"
                ),
            );
        }
        let shared = suite.workspace == EvalSuiteWorkspace::Shared;
        if shared && suite.limits.concurrency > 1 {
            let message = "trials in a shared workspace run one at a time: set it to 1";
            self.error("limits.concurrency", message);
        }
        for (i, case) in suite.cases.iter().enumerate() {
            if !eval_graders_for(suite, case).any(EvalGrader::required) {
                self.error(
                    format!("cases.{i}.graders"),
                    format!(
                        "nothing decides whether \"{}\" passes: it needs a required grader",
                        case.id
                    ),
                );
            }
            if shared && case.git_ref.as_ref().is_some_and(|git_ref| !git_ref.is_empty()) {
                let message = "a shared workspace cannot be moved to another branch or tag";
                self.error(format!("cases.{i}.gitRef"), message);
            }
        }
    }

    /// Whether the workspace is known to have no agent for `selector`.
    fn lacks_agent(&self, selector: &AgentSelector) -> bool {
        self.context.has_agent.as_ref().is_some_and(|has| !has(selector))
    }

    fn lacks_agent_id(&self, id: &str) -> bool {
        self.lacks_agent(&AgentSelector::Id(AgentSelectorId { id: id.to_owned() }))
    }

    fn variants(&mut self) -> Result<()> {
        let suite = self.suite;
        let template = match &suite.target {
            EvalTarget::Template(target) => Some(target),
            EvalTarget::Workflow(_) => None,
        };
        // The templates, when the one under test is among them.
        let mut held = None;
        if let Some(target) = template {
            let id = &target.template;
            if self.context.has_template.as_ref().is_some_and(|has| !has(id)) {
                self.error("target.template", format!("no prompt template is called \"{id}\""));
            }
            if self.lacks_agent(&target.agent) {
                self.error("target.agent", "no agent answers to this");
            }
            held = self
                .context
                .templates
                .filter(|templates| templates.has(id))
                .map(|templates| (target, templates));
        } else {
            for (i, case) in suite.cases.iter().enumerate() {
                if case.artifacts.is_some() {
                    let message = "only a case that tests a prompt template gives artifacts";
                    self.error(format!("cases.{i}.artifacts"), message);
                }
            }
        }
        if let Some((target, templates)) = held {
            let definition = eval_prompt_workflow(target, suite, templates)?;
            let mut checked = Checked::new(Arc::new(definition));
            // It is all here, and a grader may also read what the cases give.
            checked.offers.partial = false;
            let given = eval_given_names(suite).into_iter().map(str::to_owned);
            checked.offers.artifacts.extend(given);
            self.definitions.insert(None, checked);
            self.errors.extend(eval_prompt_issues(target, suite, templates)?);
        }

        let mut missing = HashSet::new();
        let mut same: IndexMap<String, &str> = IndexMap::new();
        for (i, variant) in suite.variants.iter().enumerate() {
            let path = format!("variants.{i}");
            if variant.workflow.is_some() && template.is_some() {
                self.error(
                    format!("{path}.workflow"),
                    "a prompt template is the target, not a workflow",
                );
            } else {
                self.find_workflow(variant, &path, &mut missing);
            }
            let overrides = variant.overrides.as_ref();
            if let Some(pack) = overrides.and_then(|overrides| overrides.template_pack.as_deref()) {
                let at = format!("{path}.overrides.templatePack");
                if self.context.has_template_pack.as_ref().is_some_and(|has| !has(pack)) {
                    self.error(at, format!("no template pack is called \"{pack}\""));
                } else if let Some((target, templates)) = held
                    && !templates.has(&format!("{pack}/{}", target.template))
                {
                    let message = format!("changes nothing: \"{pack}\" has no \"{}\" of its own", target.template);
                    self.warn(at, message);
                }
            }
            for (role, agent) in overrides
                .and_then(|overrides| overrides.roles.as_ref())
                .into_iter()
                .flatten()
            {
                let at = format!("{path}.overrides.roles.{role}");
                if self.lacks_agent_id(agent) {
                    self.error(at, format!("no agent is called \"{agent}\""));
                } else if template.is_some_and(|target| !answers_to(&target.agent, role)) {
                    self.warn(at, "changes nothing: the target's agent is not this role");
                }
            }
            // Keyed by agent. Only an agent knows which models it takes, so a model's own name is not checked.
            match overrides.and_then(|overrides| overrides.model.as_ref()) {
                Some(RunOverridesModel::String(model)) if model.is_empty() => {
                    self.error(format!("{path}.overrides.model"), "is needed");
                }
                Some(RunOverridesModel::Map(models)) => {
                    for (agent, model) in models {
                        let at = format!("{path}.overrides.model.{agent}");
                        if model.is_empty() {
                            self.error(&at, "is needed");
                        }
                        if self.lacks_agent_id(agent) {
                            self.error(at, format!("no agent is called \"{agent}\""));
                        }
                    }
                }
                _ => {}
            }
            if let Some(item) = overrides.and_then(|overrides| overrides.item_workflow.as_deref())
                && self
                    .context
                    .workflow
                    .as_ref()
                    .is_some_and(|workflow| workflow(item, None).is_none())
            {
                let at = format!("{path}.overrides.itemWorkflow");
                self.error(at, format!("no workflow is called \"{item}\""));
            }
            let overrides = overrides.map_or_else(|| json!({}), to_value);
            let what = stringify(&json!([variant.workflow, overrides]));
            // Allowed: two identical variants show how much results vary by themselves.
            if let Some(twin) = same.get(&what) {
                self.warn(path, format!("\"{}\" is the same as \"{twin}\"", variant.id));
            } else {
                same.insert(what, &variant.id);
            }
        }
        Ok(())
    }

    /// Look the variant's workflow up, unless another variant's is the same one.
    fn find_workflow(&mut self, variant: &'a EvalVariant, path: &str, missing: &mut HashSet<Wanted<'a>>) {
        let own = variant.workflow.as_ref();
        let (id, version) = match (own, &self.suite.target) {
            (Some(own), _) => (own.id.as_str(), own.version.as_deref()),
            (None, EvalTarget::Workflow(target)) => (target.workflow.as_str(), target.version.as_deref()),
            (None, EvalTarget::Template(_)) => return,
        };
        let Some(workflow) = &self.context.workflow else {
            return;
        };
        let wanted = Some((id, version));
        if self.definitions.contains_key(&wanted) {
            return;
        }
        if let Some(definition) = workflow(id, version) {
            self.definitions.insert(wanted, Checked::new(definition));
        } else if missing.insert(wanted) {
            // The target is every such variant's problem: said once, where it is written.
            let at = if own.is_some() {
                format!("{path}.workflow")
            } else {
                "target.workflow".to_owned()
            };
            let version = version.map_or_else(String::new, |version| format!(" at version \"{version}\""));
            self.error(at, format!("no workflow is called \"{id}\"{version}"));
        }
    }

    /// Everything the trials' workflows make is known.
    fn can_tell(&self) -> bool {
        !self.definitions.is_empty() && self.definitions.values().all(|checked| !checked.offers.partial)
    }

    fn graders(&mut self) {
        let suite = self.suite;
        for (i, grader) in suite.graders.iter().enumerate() {
            self.grader(grader, &format!("graders.{i}"));
        }
        for (i, case) in suite.cases.iter().enumerate() {
            for (j, grader) in case.graders.iter().enumerate() {
                self.grader(grader, &format!("cases.{i}.graders.{j}"));
            }
        }
    }

    fn grader(&mut self, grader: &EvalGrader, path: &str) {
        match grader {
            EvalGrader::Text(grader) => {
                if grader
                    .matches
                    .as_ref()
                    .is_some_and(|pattern| RegExp::new(pattern, "").is_err())
                {
                    self.error(format!("{path}.matches"), "is not a regular expression");
                }
            }
            EvalGrader::Expression(grader) => {
                if let Err(error) = parse_expression(&grader.when) {
                    let message = if error.is_orrery() {
                        error.message()
                    } else {
                        "is not an expression"
                    };
                    self.error(format!("{path}.when"), message);
                }
            }
            EvalGrader::Judge(grader) => {
                if self.lacks_agent(&grader.agent) {
                    self.error(format!("{path}.agent"), "no agent answers to this");
                }
            }
            EvalGrader::Outcome(_) | EvalGrader::Field(_) | EvalGrader::Usage(_) => {}
        }
        if self.can_tell() {
            for name in artifacts_read(grader) {
                if !self
                    .definitions
                    .values()
                    .any(|checked| checked.offers.artifacts.contains(name))
                {
                    let message = format!("no step of the workflow says it makes an artifact called \"{name}\"");
                    self.warn(path, message);
                }
            }
        }
    }

    fn answers(&mut self, answers: &IndexMap<String, String>, path: &str) {
        if self.definitions.is_empty() {
            return;
        }
        for (node, option) in answers {
            let at = format!("{path}.{node}");
            // Every variant's, and every nested one's: which of them a trial meets is not known here.
            let offers = self.definitions.values().map(|checked| &checked.offers);
            let questions = offers.filter_map(|offers| offers.questions.get(node)).flatten();
            let (mut asked, mut lacking) = (0, 0);
            for options in questions {
                asked += 1;
                lacking += usize::from(!options.contains(option));
            }
            if asked == 0 {
                let message = format!("no step called \"{node}\" asks a person");
                if self.can_tell() {
                    self.error(at, message);
                } else {
                    self.warn(at, format!("{message} in this workflow itself"));
                }
            } else if lacking == asked {
                self.error(at, format!("\"{option}\" is not one of its options"));
            } else if lacking > 0 {
                let message =
                    format!("\"{option}\" is an option of only some of the {asked} questions called \"{node}\"");
                self.error(at, message);
            }
        }
    }

    fn answers_and_inputs(&mut self) {
        let suite = self.suite;
        self.answers(&suite.answers, "answers");
        for (i, case) in suite.cases.iter().enumerate() {
            self.answers(&case.answers, &format!("cases.{i}.answers"));
            let vars: JsonObject = case
                .vars
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
            // Two versions of one workflow usually have the same problem with the same case.
            let mut said = IndexSet::new();
            let mut issues = Vec::new();
            for Checked { definition, offers } in self.definitions.values() {
                let mut add = |is_error: bool, path: String, message: String| {
                    let issue = ValidationIssue { path, message };
                    if said.insert(issue.clone()) {
                        issues.push((is_error, issue));
                    }
                };
                let schema = definition.input_schema.as_ref();
                let validation = validate_workflow_inputs(&definition.vars, schema, &vars).validation;
                for issue in validation.errors {
                    add(true, format!("cases.{i}.{}", issue.path), issue.message);
                }
                for issue in validation.warnings {
                    add(false, format!("cases.{i}.{}", issue.path), issue.message);
                }
                // A suite is a plain file and its journal keeps a copy, so neither may hold a protected value.
                for name in eval_protected_vars(definition, &vars) {
                    let message = "is a protected input, so its value cannot be written in a suite";
                    add(true, format!("cases.{i}.vars.{name}"), message.to_owned());
                }
                let answers = eval_answers_for(suite, case);
                for node in offers
                    .questions
                    .keys()
                    .filter(|node| !answers.contains_key(node.as_str()))
                {
                    let message = format!("a trial that reaches \"{node}\" stops there: it has no answer");
                    add(false, format!("cases.{i}.answers"), message);
                }
            }
            for (is_error, issue) in issues {
                let list = if is_error { &mut self.errors } else { &mut self.warnings };
                list.push(issue);
            }
        }
    }
}
