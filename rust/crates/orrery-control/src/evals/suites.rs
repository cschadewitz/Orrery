//! Writing suites for a person (#2476, protocol 2.177; incubating flag `evals`). `EvalsService` runs
//! what these files say; this reads one as it was written, checks a draft of it, and saves it.
//!
//! A save is made under the configuration's own writer lock, against the bytes the person read. A
//! suite that is well formed is saved whatever else is wrong with it, because half of a suite is
//! worth keeping, with one exception: a value for a protected input never reaches the file.

use std::rc::Rc;

use indexmap::{IndexMap, IndexSet};
use orrery_auth::Permission;
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json, node_path};
use orrery_config::{ConfigModel, atomic_source};
use orrery_core::evals::{EvalCaseSuite, EvalOffers, EvalSuiteFile, eval_case_from_run, eval_protected_vars};
use orrery_core::util::hash::sha256;
use orrery_engine::orchestrator::Orchestrator;
use orrery_js::json::{stringify, to_value};
use orrery_js::regexp;
use orrery_js::string::{compare, to_utf8};
use orrery_model::workflow::{ValidationIssue, ValidationResult};
use orrery_model::workflow_inputs::redact_workflow_input_schema;
use orrery_model::{EvalCase, EvalGrader, EvalSuite, EvalSuiteWorkspace, OrreryEventPayload, WorkflowDefinition};
use orrery_protocol::eval_suites::{
    EVALS_DOCUMENT_MAX_BYTES, EvalSuiteDocument, EvalWorkflowOffer, EvalWorkflowOfferQuestions,
    EvalsCasesFromRunParams, EvalsCasesFromRunResult, EvalsCasesFromRunResultMissing, EvalsCasesFromRunResultWorkflow,
    EvalsSuitesCheckParams, EvalsSuitesCheckResult, EvalsSuitesChoicesResult, EvalsSuitesChoicesResultAgents,
    EvalsSuitesChoicesResultWorkflows, EvalsSuitesGetResult, EvalsSuitesSaveParams, EvalsSuitesSaveResult,
};
use orrery_run::generation::GenerationMaterial;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_schema::{Parse, Segment};
use orrery_sys::fs;

use super::access::{EvalsCaller, Workflows, suite_workflows};
use super::document::{new_suite_text, read_suite_document, rewrite_suite_text};
use super::service::{EvalsService, EvalsSource};
use super::views::{can_compare, omitted, problems, suite_view};
use crate::faults::recast;

const FOLDER: &str = "evals";
const MAX_BYTES: usize = EVALS_DOCUMENT_MAX_BYTES as usize;

fn invalid(message: impl AsRef<str>, reason: &str) -> OrreryError {
    let issue = ValidationIssue::new("", message.as_ref());
    refused(message, reason, &[issue])
}

fn refused(message: impl AsRef<str>, reason: &str, issues: &[ValidationIssue]) -> OrreryError {
    let details = json!({ "issues": issues, "reason": reason });
    OrreryError::new(ErrorCode::EvalInvalid, message).with_details(details)
}

fn stale(message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::RevisionStale, message)
}

fn missing(file: &str) -> OrreryError {
    invalid(format!("there is no suite file {file} in {FOLDER}/"), "missing")
}

fn too_large() -> OrreryError {
    let most = MAX_BYTES / 1024;
    invalid(
        format!("a suite over {most} KB can only be edited by hand"),
        "too-large",
    )
}

fn id_taken(id: &str, file: &str) -> ValidationIssue {
    ValidationIssue::new("id", format!("\"{id}\" is already used by {file}"))
}

fn revision_of(text: &str) -> String {
    format!("sha256:{}", sha256(text))
}

/// The file's name without what follows its last dot.
fn stem_of(file: &str) -> &str {
    file.rsplit_once('.').map_or(file, |(stem, _)| stem)
}

fn list(value: Option<&Json>) -> &[Json] {
    value.and_then(Json::as_array).map_or(&[], Vec::as_slice)
}

fn text(value: Option<&Json>) -> Option<&str> {
    value.and_then(Json::as_str).filter(|text| !text.is_empty())
}

/// The suite, or its problems of form. One about something not filled in yet says so, and not how a
/// schema puts it.
fn formed(document: &EvalSuiteDocument) -> std::result::Result<EvalSuite, Vec<ValidationIssue>> {
    let document = Json::Object(document.clone().into_iter().collect());
    let error = match EvalSuite::parse(&document) {
        Ok(suite) => return Ok(suite),
        Err(error) => error,
    };
    let at = |path: &[Segment]| {
        path.iter().try_fold(&document, |value, step| match (value, step) {
            (Json::Array(items), Segment::Index(index)) => items.get(*index),
            (Json::Object(fields), step) => fields.get(&step.to_string()),
            _ => None,
        })
    };
    let empty = |value: Option<&Json>| match value {
        None => true,
        Some(Json::String(text)) => text.is_empty(),
        Some(Json::Array(items)) => items.is_empty(),
        Some(_) => false,
    };
    let told = error.issues.iter().map(|issue| {
        let unfilled = issue.code() != "custom" && empty(at(&issue.path));
        let message = if unfilled { "is needed" } else { &issue.message };
        ValidationIssue::new(issue.dotted(), message)
    });
    Err(told.collect())
}

type Named<'a> = (&'a str, Option<&'a str>);

/// The workflows a document names, by id and version, read as far as it goes: the target's, then the
/// variants'.
fn workflows_named(document: &EvalSuiteDocument) -> Vec<Named<'_>> {
    fn named<'a>(of: Option<&'a Json>, id: &str) -> Option<Named<'a>> {
        let of = of?;
        Some((text(of.get(id))?, text(of.get("version"))))
    }
    let target = named(document.get("target"), "workflow");
    let variants = list(document.get("variants")).iter();
    let variants = variants.filter_map(|variant| named(variant.get("workflow"), "id"));
    target.into_iter().chain(variants).collect()
}

/// What the document would run, for the caller's scope. A prompt's workflow is one no scope names.
fn scope_of(document: &EvalSuiteDocument) -> Workflows {
    let target = document.get("target");
    if target.is_some_and(|target| target.get("template").is_some()) {
        return None;
    }
    let named = workflows_named(document).into_iter();
    Some(named.map(|(id, _)| id.to_owned()).collect())
}

fn sees(document: Option<&EvalSuiteDocument>, caller: &EvalsCaller) -> Result<bool> {
    let workflows = document.and_then(scope_of).filter(|ids| !ids.is_empty());
    if workflows.is_none() {
        return caller.reads_all();
    }
    caller.reads(&workflows, Some(&caller.actor.principal_id))
}

fn authorize(caller: &EvalsCaller) -> Result<()> {
    caller.require_person()?;
    caller.require_permissions(&[Permission::ConfigWrite, Permission::ConfigRead])
}

fn bounded(document: &EvalSuiteDocument) -> Result<()> {
    if to_utf8(&stringify(document)).len() > MAX_BYTES {
        return Err(too_large());
    }
    Ok(())
}

/// The values without those that come again, sorted.
fn known(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut values: Vec<String> = values.into_iter().collect();
    values.sort_by(|a, b| compare(a, b));
    values.dedup();
    values
}

#[derive(Clone)]
pub struct EvalSuitesService {
    orchestrator: Rc<Orchestrator>,
    config_dir: String,
    evals: EvalsService,
    config: Rc<ConfigModel>,
}

impl EvalSuitesService {
    pub fn new(source: &EvalsSource, evals: EvalsService, config: Rc<ConfigModel>) -> Self {
        EvalSuitesService {
            orchestrator: source.orchestrator.clone(),
            config_dir: source.config_dir.clone(),
            evals,
            config,
        }
    }

    pub async fn get(&self, file: String, caller: &EvalsCaller) -> Result<EvalsSuitesGetResult> {
        authorize(caller)?;
        let text = self.read(&file).await?.ok_or_else(|| missing(&file))?;
        let document = read_suite_document(&text, &file);
        if !sees(document.as_ref(), caller)? {
            return Err(missing(&file));
        }
        let Some(document) = document else {
            let message = format!("{file} cannot be read as a suite. Put it right in an editor first");
            return Err(invalid(message, "unreadable"));
        };
        let message =
            format!("{file} holds a value for a protected input, so it is not shown. Take it out in an editor first");
        self.refuse_protected(&document, &message).await?;
        let revision = revision_of(&text);
        Ok(EvalsSuitesGetResult {
            file,
            revision,
            document,
        })
    }

    pub fn choices(&self, caller: &EvalsCaller) -> Result<EvalsSuitesChoicesResult> {
        authorize(caller)?;
        let material = self.evals.material();
        let GenerationMaterial {
            workflows,
            agents,
            templates,
            ..
        } = &*material;
        let packs = templates.packs();
        let listed = agents.list_agents();
        let mut shown = Vec::new();
        for workflow in workflows.list() {
            if caller.reads(&Some(vec![workflow.id.clone()]), Some(&caller.actor.principal_id))? {
                let (id, name) = (workflow.id.clone(), workflow.name.clone());
                shown.push(EvalsSuitesChoicesResultWorkflows { id, name });
            }
        }
        shown.sort_by(|a, b| compare(&a.id, &b.id));
        // `<pack>/<id>` is that pack's copy of a prompt there also is without it.
        let is_copy = |id: &str| {
            let own = |pack: &String| id.strip_prefix(pack.as_str())?.strip_prefix('/');
            packs.iter().filter_map(own).any(|id| templates.has(id))
        };
        let prompts = templates.list().map(|template| template.id.clone());
        let own = listed.iter().flat_map(|agent| agent.roles.iter().cloned());
        let roles = known(agents.list_roles().into_keys().chain(own));
        let agents = listed.iter().map(|agent| EvalsSuitesChoicesResultAgents {
            id: agent.id.clone(),
            model: agent.default_model.clone(),
        });
        Ok(EvalsSuitesChoicesResult {
            workflows: shown,
            templates: known(prompts.filter(|id| !is_copy(id))),
            agents: agents.collect(),
            packs: known(packs),
            roles,
        })
    }

    pub async fn check(&self, params: EvalsSuitesCheckParams, caller: &EvalsCaller) -> Result<EvalsSuitesCheckResult> {
        let EvalsSuitesCheckParams { document, file } = params;
        authorize(caller)?;
        bounded(&document)?;
        let workflows = self.offers(&document, caller).await?;
        let formed = formed(&document);
        let (mut errors, warnings) = match &formed {
            Err(issues) => (issues.clone(), Vec::new()),
            Ok(suite) => {
                let ValidationResult { errors, warnings, .. } = self.evals.checker([suite]).await?.check(suite)?;
                (errors, warnings)
            }
        };
        let clash = self.id_problem(&document, file.as_deref()).await?;
        let savable = formed.is_ok() && clash.is_none();
        errors.splice(0..0, clash);
        let omitted = omitted(&errors) + omitted(&warnings);
        Ok(EvalsSuitesCheckResult {
            can_compare: formed.as_ref().ok().map(can_compare).transpose()?,
            ..EvalsSuitesCheckResult::new(savable, problems(&errors), problems(&warnings), omitted, workflows)
        })
    }

    pub async fn save(&self, params: EvalsSuitesSaveParams, caller: &EvalsCaller) -> Result<EvalsSuitesSaveResult> {
        authorize(caller)?;
        bounded(&params.document)?;
        let suite = formed(&params.document).map_err(|issues| {
            let message = "this is not a whole suite yet, so it was not saved";
            refused(message, "format", &issues)
        })?;
        if !caller.reads(&suite_workflows(&suite), Some(&caller.actor.principal_id))? {
            let message = "the suite names a workflow you may not see, or may not exist";
            return Err(invalid(message, "workflow"));
        }
        self.config
            .exclusive(async || self.save_alone(params, suite, caller).await)
            .await
    }

    /// The rest of a save, while nobody else writes the configuration.
    async fn save_alone(
        &self,
        params: EvalsSuitesSaveParams,
        suite: EvalSuite,
        caller: &EvalsCaller,
    ) -> Result<EvalsSuitesSaveResult> {
        let EvalsSuitesSaveParams {
            file,
            expected_revision,
            document,
        } = params;
        let taken = |issue: ValidationIssue| refused(format!("the id {}", issue.message), "id", &[issue]);
        let text = self.read(&file).await?;
        match (&expected_revision, &text) {
            // Whatever id was sent and whoever sent it: a new suite never takes the place of a file.
            (None, Some(_)) => return Err(taken(id_taken(stem_of(&file), &file))),
            (None, None) => {}
            (Some(_), None) => return Err(stale(format!("{file} is no longer there. Nothing was saved"))),
            (Some(expected), Some(text)) => {
                if !sees(read_suite_document(text, &file).as_ref(), caller)? {
                    return Err(missing(&file));
                }
                if revision_of(text) != *expected {
                    let message = format!("{file} was changed after this was read. Nothing was saved");
                    return Err(stale(message));
                }
            }
        }
        // The id is the file's name, on a new file too, and no other file's: two with one id both stop running.
        if let Some(clash) = self.id_problem(&document, Some(&file)).await? {
            return Err(taken(clash));
        }
        let message = "a protected input's value cannot be written in a suite, so nothing was saved";
        self.refuse_protected(&document, message).await?;
        let next = match &text {
            None => new_suite_text(&document, &file)?,
            Some(text) => rewrite_suite_text(text, &file, &document)?,
        };
        if to_utf8(&next).len() > MAX_BYTES {
            return Err(too_large());
        }
        // The last look at the caller's authority, with nothing awaited between it and the write but the file itself.
        authorize(caller)?;
        if text.as_ref() != Some(&next) {
            self.write(&file, &next, text.as_deref()).await?;
        }
        let checker = self.evals.checker([&suite]).await?;
        let found = EvalSuiteFile {
            file: node_path::join(&[&self.folder(), &file]),
            suite: Ok(suite),
        };
        Ok(EvalsSuitesSaveResult {
            revision: revision_of(&next),
            document: read_suite_document(&next, &file).unwrap_or(document),
            view: suite_view(&found, |suite| checker.check(suite))?,
            file,
        })
    }

    pub async fn case_from_run(
        &self,
        params: EvalsCasesFromRunParams,
        caller: &EvalsCaller,
    ) -> Result<EvalsCasesFromRunResult> {
        let EvalsCasesFromRunParams { run_id, document } = params;
        caller.require_person()?;
        document.as_ref().map(bounded).transpose()?;
        let events = self.orchestrator.stores().events.read(&run_id).await?;
        let Some(OrreryEventPayload::RunCreated(created)) = events.first().map(|event| &event.payload) else {
            let error = OrreryError::new(ErrorCode::RunNotFound, "run not found");
            return Err(error.with_details(json!({ "runId": run_id })));
        };
        let (id, version) = (&created.workflow_id, &created.workflow_version);
        let definition = self
            .orchestrator
            .definition_for(id, version, created.workflow_stored)
            .await?;
        let suite = document.as_ref().map(loose_suite);
        let made = eval_case_from_run(&events, &definition, suite.as_ref())?;
        let mut case = to_value(&made.case);
        if let Some(fields) = case.as_object_mut() {
            let nothing = |value: &Json| match value {
                Json::Array(items) => items.is_empty(),
                Json::Object(fields) => fields.is_empty(),
                _ => false,
            };
            fields.retain(|name, value| match name.as_str() {
                "answers" => false,
                "vars" | "graders" => !nothing(value),
                _ => true,
            });
        }
        let missing = made.missing.into_iter().map(|input| EvalsCasesFromRunResultMissing {
            name: input.name,
            message: input.message,
        });
        Ok(EvalsCasesFromRunResult {
            case: recast(&case)?,
            workflow: EvalsCasesFromRunResultWorkflow {
                id: id.clone(),
                version: version.clone(),
            },
            missing: missing.collect(),
            notes: made.notes,
        })
    }

    fn folder(&self) -> String {
        node_path::join(&[&node_path::resolve(&[&self.config_dir]), FOLDER])
    }

    /// `evals/` itself: a real folder of the configuration's, and nothing a link leads to.
    async fn folder_is_real(&self) -> Result<bool> {
        let folder = self.folder();
        let stat = match fs::lstat(&folder).await {
            Err(error) if error.is("ENOENT") => return Ok(false),
            stat => stat?,
        };
        let real = stat.is_directory() && {
            let itself = fs::realpath(&folder).await?;
            itself == node_path::join(&[&fs::realpath(&self.config_dir).await?, FOLDER])
        };
        if !real {
            let message =
                format!("{FOLDER}/ is not a folder of this workspace itself, so its suites can only be edited by hand");
            return Err(invalid(message, "folder"));
        }
        Ok(true)
    }

    async fn read(&self, file: &str) -> Result<Option<String>> {
        if !self.folder_is_real().await? {
            return Ok(None);
        }
        let path = node_path::join(&[&self.folder(), file]);
        let stat = match fs::lstat(&path).await {
            Err(error) if error.is("ENOENT") => return Ok(None),
            stat => stat?,
        };
        if !stat.is_file() {
            let message = format!("{file} is a link or not a file, so it can only be edited by hand");
            return Err(invalid(message, "file"));
        }
        if stat.size > MAX_BYTES as u64 {
            return Err(too_large());
        }
        match fs::read_text(&path).await {
            Err(error) if error.is("ENOENT") => Ok(None),
            text => Ok(Some(text?)),
        }
    }

    async fn write(&self, file: &str, text: &str, before: Option<&str>) -> Result<()> {
        if !self.folder_is_real().await? {
            fs::mkdir(self.folder()).await?;
            self.folder_is_real().await?;
        }
        // Not every editor takes the lock, so the bytes are looked at once more, as late as can be.
        if before.is_some() && self.read(file).await?.as_deref() != before {
            let message = format!("{file} was changed while this was being saved. Nothing was saved");
            return Err(stale(message));
        }
        let path = node_path::join(&[&self.folder(), file]);
        match atomic_source(&path, text, before.is_none()).await {
            Err(error) if error.is_errno("EEXIST") => {
                let message = format!("{file} was made by someone else just now. Nothing was saved");
                Err(stale(message))
            }
            written => written,
        }
    }

    /// A suite's id is its file's name, and no other file's.
    async fn id_problem(&self, document: &EvalSuiteDocument, file: Option<&str>) -> Result<Option<ValidationIssue>> {
        let Some(id) = text(document.get("id")) else {
            return Ok(None);
        };
        if let Some(stem) = file.map(stem_of).filter(|stem| *stem != id) {
            let message = format!("is \"{id}\", and has to be \"{stem}\" like the file's name");
            return Ok(Some(ValidationIssue::new("id", message)));
        }
        if !self.folder_is_real().await? {
            return Ok(None);
        }
        let names = fs::readdir(self.folder()).await?;
        let is_suite = regexp!(r"\.(?:yaml|yml|json)$");
        let other = names
            .iter()
            .find(|name| file != Some(name.as_str()) && is_suite.test(name) && stem_of(name) == id);
        Ok(other.map(|other| id_taken(id, other)))
    }

    async fn refuse_protected(&self, document: &EvalSuiteDocument, message: &str) -> Result<()> {
        let named = workflows_named(document);
        let found = self.evals.definitions(named.iter().copied()).await?;
        let definitions: Vec<_> = named
            .into_iter()
            .filter_map(|(id, version)| found.find(id, version))
            .collect();
        let none = JsonObject::new();
        let mut issues = Vec::new();
        for (i, case) in list(document.get("cases")).iter().enumerate() {
            let vars = case.get("vars").and_then(Json::as_object).unwrap_or(&none);
            let names = definitions
                .iter()
                .flat_map(|definition| eval_protected_vars(definition, vars));
            let names: IndexSet<&str> = names.collect();
            issues.extend(names.into_iter().map(|name| {
                let message = "is a protected input, so its value cannot be written in a suite";
                ValidationIssue::new(format!("cases.{i}.vars.{name}"), message)
            }));
        }
        if issues.is_empty() {
            return Ok(());
        }
        Err(refused(message, "protected", &issues))
    }

    async fn offers(&self, document: &EvalSuiteDocument, caller: &EvalsCaller) -> Result<Vec<EvalWorkflowOffer>> {
        let mut named = Vec::new();
        for (id, version) in workflows_named(document) {
            if caller.reads(&Some(vec![id.to_owned()]), Some(&caller.actor.principal_id))? {
                named.push((id, version));
            }
        }
        let definitions = self.evals.definitions(named.iter().copied()).await?;
        let found: IndexMap<_, _> = named
            .into_iter()
            .filter_map(|(id, version)| definitions.find(id, version))
            .map(|definition| ((definition.id.clone(), definition.version.clone()), definition))
            .collect();
        let material = self.evals.material();
        let mut offers = Vec::with_capacity(found.len());
        for definition in found.values() {
            let live = material.workflows.get(&definition.id).ok();
            let mut stored = self.orchestrator.stores().workflows.versions(&definition.id).await?;
            stored.reverse();
            let versions: IndexSet<String> = live
                .map(|live| live.version.clone())
                .into_iter()
                .chain(stored)
                .collect();
            offers.push(offer(definition, versions)?);
        }
        Ok(offers)
    }
}

fn offer(definition: &WorkflowDefinition, versions: IndexSet<String>) -> Result<EvalWorkflowOffer> {
    let EvalOffers {
        questions,
        artifacts,
        partial,
    } = EvalOffers::of(definition);
    let questions = questions.into_iter().map(|(node_id, mut sets)| {
        // An answer goes to every question with the id, so it has to be an option of each.
        let (first, rest) = sets.split_at_mut(1);
        let options = first.iter_mut().flat_map(std::mem::take);
        let options = options.filter(|option| rest.iter().all(|set| set.contains(option)));
        let options = options.collect();
        EvalWorkflowOfferQuestions { node_id, options }
    });
    let shown = definition.input_schema.as_ref().map(redact_workflow_input_schema);
    Ok(EvalWorkflowOffer {
        input_schema: shown.map(|schema| recast(&schema)).transpose()?,
        ..EvalWorkflowOffer::new(
            definition.id.clone(),
            definition.version.clone(),
            versions.into_iter().collect(),
            questions.collect(),
            artifacts.into_iter().collect(),
            partial,
        )
    })
}

/// What `eval_case_from_run` asks of a suite, from a draft that may not be one yet.
fn loose_suite(document: &EvalSuiteDocument) -> EvalCaseSuite {
    fn read<T: Parse>(items: Option<&Json>) -> Vec<T> {
        list(items).iter().filter_map(|item| T::parse(item).ok()).collect()
    }
    let shared = text(document.get("workspace")) == Some("shared");
    EvalCaseSuite {
        cases: read::<EvalCase>(document.get("cases")),
        graders: read::<EvalGrader>(document.get("graders")),
        workspace: if shared {
            EvalSuiteWorkspace::Shared
        } else {
            EvalSuiteWorkspace::Isolated
        },
    }
}
