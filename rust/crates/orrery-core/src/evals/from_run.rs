//! Make an eval case from a finished run (#2470): the launch inputs it was given, where its checkout
//! started, and checks suggested by what it recorded. Nothing is written.
//!
//! It reads the run's public log, in which protected values are already replaced. Whatever that
//! replaced is named as missing and never guessed.
//!
//! The text of the case that `orrery eval` prints is the CLI's alone, and so is what only that text
//! needs: the commit by itself, and why an input is missing other than in words.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_js::json::{from_value, quote, stringify, to_value};
use orrery_js::number;
use orrery_model::model_run_provenance::{RunProvenanceInputs, RunProvenanceInputsSource};
use orrery_model::model_workflow_inputs::WorkflowInputDeclarationType;
use orrery_model::workflow_inputs::sensitive_input_names;
use orrery_model::{
    Artifact, DecisionSource, EVAL_GIVEN_VAR, EVAL_GRADER_SCHEMA, EVAL_LIMITS, EvalCase, EvalGrader,
    EvalSuiteWorkspace, NodeDef, OrreryEvent, OrreryEventPayload, RunState, RunStatus, WorkflowDefinition,
    WorkspaceRootProvisioning,
};
use orrery_schema::Parse;

use crate::events::reduce_run;
use crate::plan::signals::slugify;
use crate::util::path_get::artifact_field_get;
use crate::workflow::{UnlistedWorkflowKind, unlisted_workflow_kind};

/// What the public log holds in place of a protected value.
const REDACTED: &str = "[REDACTED]";

/// On every suggested grader, so it stays marked wherever it goes.
const SUGGESTED: &str = "Suggested from what a run did, which may have been wrong. Check it.";

/// An input the run was given that the case does not hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvalCaseMissingInput {
    pub name: String,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct EvalCaseFromRun {
    pub case: EvalCase,
    pub missing: Vec<EvalCaseMissingInput>,
    /// What else a person should know before using the case.
    pub notes: Vec<String>,
}

/// The suite a case is for: ids are kept apart from its own, and a check it already makes is not suggested.
pub struct EvalCaseSuite {
    pub cases: Vec<EvalCase>,
    pub graders: Vec<EvalGrader>,
    pub workspace: EvalSuiteWorkspace,
}

/// `events` is the run's whole public log, and `definition` the one it ran, at its version. Fails with
/// `RUN_STATE`, with `details.reason`, for a run no case can be made from.
pub fn eval_case_from_run(
    events: &[OrreryEvent],
    definition: &WorkflowDefinition,
    suite: Option<&EvalCaseSuite>,
) -> Result<EvalCaseFromRun> {
    let state = reduce_run(events)?;
    let run = &state.run;
    let refuse = |reason: &str, message: &str| {
        let message = format!("no eval case can be made from run {}: {message}", run.id);
        OrreryError::new(ErrorCode::RunState, message).with_details(json!({ "runId": run.id, "reason": reason }))
    };
    if run.dry_run.is_some() {
        return Err(refuse("dry-run", "it is a dry run, so no agent did any work"));
    }
    if run.origin.is_some() {
        let message = "another daemon delegated it as one step of a run. Use that run";
        return Err(refuse("child-run", message));
    }
    if let Some(parent) = run.parent_run_id.as_ref().filter(|parent| !parent.is_empty()) {
        return Err(refuse(
            "child-run",
            &format!("it is one step of run {parent}. Use that run"),
        ));
    }
    if !matches!(
        run.status,
        RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
    ) {
        return Err(refuse("unfinished", &format!("it has not finished ({})", run.status)));
    }
    if definition.id != run.workflow_id || definition.version != run.workflow_version {
        let (id, version) = (&run.workflow_id, &run.workflow_version);
        let message = format!("it ran {id} version {version}, not the definition given");
        return Err(refuse("definition", &message));
    }

    let created = events.first().and_then(|event| match &event.payload {
        OrreryEventPayload::RunCreated(created) => Some(&created.vars),
        _ => None,
    });
    let (given, launched) = given_artifacts(&run.workflow_id, created.cloned().unwrap_or_default());
    let recorded = run.provenance.as_ref().map(|provenance| provenance.inputs.as_slice());
    let private = || {
        refuse(
            "private-log",
            "its log still holds protected values. Read the public one",
        )
    };
    let (vars, mut missing) = launch_inputs(launched, recorded, definition).ok_or_else(private)?;
    let mut artifacts = JsonObject::new();
    for (name, text) in given {
        // The log has the mark in names as in values, and a name with one is no artifact's.
        if !name.contains(REDACTED) && !text.contains(REDACTED) {
            artifacts.insert(name, text.into());
            continue;
        }
        let message = format!(
            "Not copied: the artifact {} held a protected value. Fill it in without that value.",
            quote(&name)
        );
        let name = format!("artifacts.{name}");
        missing.push(EvalCaseMissingInput { name, message });
    }
    let mut notes = Vec::new();
    let git_ref = start_of(run.workspace.root_provisioning.as_ref(), suite, &mut notes);
    let named = |id: &Option<String>| id.as_ref().is_some_and(|id| !id.is_empty());
    if named(&run.request_id) || named(&run.work_item_id) {
        let note =
            "The run worked on a request or work item, which a case does not hold. Its trials start without one.";
        notes.push(note.to_owned());
    }
    if run.overrides.is_some() {
        let note =
            "The run was started with its own model, agents, item workflow or templates. Put those in a variant.";
        notes.push(note.to_owned());
    }
    if run.status != RunStatus::Completed {
        let ended = if run.status == RunStatus::Failed {
            "failed"
        } else {
            "was cancelled"
        };
        notes.push(format!("The run {ended}, so no check of its outcome is suggested."));
    }

    let existing = suite.map_or(&[][..], |suite| &suite.graders);
    let graders = suggested_graders(&state, events, definition, existing);
    if !existing.iter().chain(&graders).any(EvalGrader::required) {
        let note = "No check could be suggested. Add a required grader to this case or its suite before it can run.";
        notes.push(note.to_owned());
    }

    let suffix = orrery_js::string::slice(&run.id, -6, None).to_lowercase();
    let cases = suite.into_iter().flat_map(|suite| &suite.cases);
    let mut taken = cases.map(|case| case.id.clone()).collect();
    let mut case = json!({
        "id": unused_id(&format!("run-{suffix}"), &mut taken),
        "vars": vars,
        "graders": to_value(&graders),
    });
    if !artifacts.is_empty() {
        case["artifacts"] = artifacts.into();
    }
    if let Some(git_ref) = git_ref {
        case["gitRef"] = git_ref.into();
    }
    Ok(EvalCaseFromRun {
        case: EvalCase::parse(&case)?,
        missing,
        notes,
    })
}

type Given = Vec<(String, String)>;

/// The artifacts a prompt's trial was given (#2472), apart from its other launch vars, which carried them.
fn given_artifacts(workflow_id: &str, mut vars: IndexMap<String, Json>) -> (Given, IndexMap<String, Json>) {
    let texts = |given: &Json| -> Option<Given> {
        let texts = given.as_object()?.iter();
        texts
            .map(|(name, text)| Some((name.clone(), text.as_str()?.to_owned())))
            .collect()
    };
    let own = unlisted_workflow_kind(workflow_id) == Some(UnlistedWorkflowKind::EvalPrompt);
    let Some(given) = vars.get(EVAL_GIVEN_VAR).filter(|_| own).and_then(texts) else {
        return (Vec::new(), vars);
    };
    vars.shift_remove(EVAL_GIVEN_VAR);
    (given, vars)
}

/// Whether redaction left its mark anywhere in a value, object keys included.
fn redacted(value: &Json) -> bool {
    match value {
        Json::String(text) => text.contains(REDACTED),
        Json::Array(items) => items.iter().any(redacted),
        Json::Object(entries) => entries
            .iter()
            .any(|(key, value)| key.contains(REDACTED) || redacted(value)),
        _ => false,
    }
}

/// The inputs the launch supplied. One the workflow supplied itself is left out: copied into the
/// case, it would override the very value another version of the workflow changes. `None` when the log
/// holds a protected value, so it is not the public one.
fn launch_inputs(
    launched: IndexMap<String, Json>,
    recorded: Option<&[RunProvenanceInputs]>,
    definition: &WorkflowDefinition,
) -> Option<(JsonObject, Vec<EvalCaseMissingInput>)> {
    let schema = definition.input_schema.as_ref();
    let sensitive: HashSet<&str> = sensitive_input_names(schema).into_iter().collect();
    let sources: Option<HashMap<&str, _>> =
        recorded.map(|inputs| inputs.iter().map(|input| (input.name.as_str(), input.source)).collect());
    let supplied = |name: &str| {
        let default = || schema?.fields.get(name)?.default.as_ref();
        definition.vars.get(name).or_else(default)
    };
    let mut vars = JsonObject::new();
    let mut missing = Vec::new();
    for (name, value) in launched {
        let protected = sensitive.contains(name.as_str());
        // Public logs hold exactly this for every protected input. Anything else is a private log.
        if protected && value != REDACTED {
            return None;
        }
        let own = supplied(&name);
        let from_workflow = match &sources {
            Some(sources) => sources.get(name.as_str()) == Some(&RunProvenanceInputsSource::Workflow),
            None => own == Some(&value),
        };
        if from_workflow {
            continue;
        }
        let label = quote(&name);
        if protected {
            let declared = schema.and_then(|schema| schema.fields.get(&name));
            let then = if declared.is_some_and(|field| field.r#type == WorkflowInputDeclarationType::Secret) {
                "Fill in the id of a configured secret."
            } else if own.is_some() {
                "A suite cannot hold its value, so trials use the workflow's own."
            } else if declared.is_some_and(|field| field.required == Some(true)) {
                "The workflow requires it and a suite cannot hold its value, so no trial can start until the workflow supplies it."
            } else {
                "A suite cannot hold its value, so trials start without it."
            };
            let message = format!("Not copied: {label} is a protected input. {then}");
            missing.push(EvalCaseMissingInput { name, message });
        } else if name.contains(REDACTED) || redacted(&value) {
            let message = format!("Not copied: {label} held a protected value. Fill it in without that value.");
            missing.push(EvalCaseMissingInput { name, message });
        } else {
            vars.insert(name, value);
        }
    }
    Some((vars, missing))
}

/// The branch or tag for the case, when it can have one. What it cannot say is noted.
fn start_of(
    root: Option<&WorkspaceRootProvisioning>,
    suite: Option<&EvalCaseSuite>,
    notes: &mut Vec<String>,
) -> Option<String> {
    let is_commit =
        |text: &str| (40..=64).contains(&text.len()) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let Some(root) = root.filter(|root| is_commit(&root.base_commit)) else {
        let note = "The run did not record the commit it started from. Trials start from the workspace's current one.";
        notes.push(note.to_owned());
        return None;
    };
    let started = format!("The run started from commit {}.", root.base_commit);
    if suite.is_some_and(|suite| suite.workspace == EvalSuiteWorkspace::Shared) {
        notes.push(format!("{started} This suite's trials run in the workspace as it is."));
        return None;
    }
    let git_ref = root
        .r#ref
        .as_ref()
        .filter(|name| !name.is_empty() && !name.contains(REDACTED));
    // The log says what the ref named then. Only git can say what it names now.
    let then = match git_ref {
        Some(name) => format!(
            "Check that {name} still names it: a branch moves, and a tag can be moved. If not, tag that commit and set gitRef to the tag."
        ),
        None => "To start every trial there, tag that commit and set gitRef to the tag; without one, trials start from the workspace's current commit.".to_owned(),
    };
    notes.push(format!("{started} {then}"));
    git_ref.cloned()
}

fn unused_id(wanted: &str, taken: &mut HashSet<String>) -> String {
    let mut id = wanted.to_owned();
    let mut n = 2;
    while !taken.insert(id.clone()) {
        id = format!("{wanted}-{n}");
        n += 1;
    }
    id
}

/// What a decision was made on.
struct Read<'a> {
    node_id: &'a str,
    artifact: &'a str,
    field: &'a str,
    value: Option<&'a Json>,
    choice: &'a str,
}

/// The outcome the run reached, and each artifact field a decision in it was made on.
fn suggested_graders(
    state: &RunState,
    events: &[OrreryEvent],
    definition: &WorkflowDefinition,
    existing: &[EvalGrader],
) -> Vec<EvalGrader> {
    let mut ids: HashSet<String> = existing.iter().map(|grader| grader.id().to_owned()).collect();
    let mut suggested: Vec<EvalGrader> = Vec::new();
    let mut suggest = |id: &str, mut check: Json| {
        if suggested.len() >= EVAL_LIMITS.graders as usize {
            return;
        }
        check["id"] = id.into();
        check["description"] = SUGGESTED.into();
        let Ok(mut grader) = EVAL_GRADER_SCHEMA.safe_parse(&check) else {
            return;
        };
        grader["id"] = unused_id(id, &mut ids).into();
        suggested.extend(from_value(grader).ok());
    };

    let checks_outcome = existing.iter().any(|grader| matches!(grader, EvalGrader::Outcome(_)));
    if state.run.status == RunStatus::Completed && !checks_outcome {
        let mut check = json!({ "type": "outcome" });
        if let Some(outcome) = &state.run.outcome {
            check["expect"] = to_value(outcome);
        }
        suggest("outcome", check);
    }

    // By what was read, so a loop's last decision is the one that counts.
    let mut read: IndexMap<(&str, &str), Read<'_>> = IndexMap::new();
    for event in events {
        let OrreryEventPayload::DecisionResolved(resolved) = &event.payload else {
            continue;
        };
        let Some(step) = state.steps.get(&resolved.step_run_id) else {
            continue;
        };
        let Some(NodeDef::Decision(node)) = definition.nodes.get(&step.node_id) else {
            continue;
        };
        let (artifact, field) = match &node.source {
            DecisionSource::Artifact(source) => (source.artifact.as_str(), source.field.as_str()),
            DecisionSource::Agent(source) => {
                let produces = source.produces.as_ref();
                let name = produces.map(|spec| spec.name.as_ref().unwrap_or(&spec.kind).as_str());
                (name.unwrap_or("decision"), source.field.as_str())
            }
            _ => continue,
        };
        let seen = Read {
            node_id: &step.node_id,
            artifact,
            field,
            value: resolved.raw.as_ref(),
            choice: &resolved.choice,
        };
        read.insert((artifact, field), seen);
    }
    for Read {
        node_id,
        artifact,
        field,
        value,
        choice,
    } in read.into_values()
    {
        // A value that was not the choice was no option at all: the decision fell back to its default.
        let (value, text) = match value {
            Some(value @ Json::String(text)) => (value, text.clone()),
            Some(value @ Json::Number(n)) => (value, number::to_string(n.as_f64().unwrap_or(f64::NAN))),
            Some(value @ Json::Bool(_)) => (value, stringify(value)),
            _ => continue,
        };
        if text != choice || redacted(value) {
            continue;
        }
        let checked = |grader: &EvalGrader| matches!(grader, EvalGrader::Field(own) if own.artifact == artifact && own.field == field);
        if existing.iter().any(checked) {
            continue;
        }
        // A grader reads the artifact as the run left it, which may be after the last decision on it.
        if let Some(last) = final_artifact(state, artifact) {
            let data = Json::Object(last.data.clone().into_iter().collect());
            if artifact_field_get(&data, field).as_deref() != Some(value) {
                continue;
            }
        }
        let check = json!({ "type": "field", "artifact": artifact, "field": field, "equals": value });
        suggest(&format!("decision-{}", slugify(node_id)), check);
    }
    suggested
}

/// The newest artifact of that name, else of that kind, that this run itself recorded.
fn final_artifact<'a>(state: &'a RunState, name: &str) -> Option<&'a Artifact> {
    let newest = |of: &dyn Fn(&Artifact) -> bool| {
        let matching = state.artifacts.values().filter(|artifact| of(artifact));
        matching.reduce(|best, artifact| {
            let later = (&artifact.created_at, artifact.version) > (&best.created_at, best.version);
            if later { artifact } else { best }
        })
    };
    newest(&|artifact| artifact.name == name).or_else(|| newest(&|artifact| artifact.kind == name))
}
