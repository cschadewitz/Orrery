//! Generated from packages/protocol/src/eval-suites.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use super::evals::{EvalProblemView, EvalSuiteView};
use super::workflow_inputs::WorkflowInputSchemaView;

pub const EVALS_SUITES_GET_METHOD: &str = "evals.suites.get";

pub const EVALS_SUITES_CHOICES_METHOD: &str = "evals.suites.choices";

pub const EVALS_SUITES_CHECK_METHOD: &str = "evals.suites.check";

pub const EVALS_SUITES_SAVE_METHOD: &str = "evals.suites.save";

pub const EVALS_CASES_FROM_RUN_METHOD: &str = "evals.cases.fromRun";

pub const EVALS_EDIT_METHODS: &[&str] = &[
    "evals.suites.get",
    "evals.suites.choices",
    "evals.suites.check",
    "evals.suites.save",
    "evals.cases.fromRun",
];

/// The largest document read or written this way, as UTF-8 JSON, and the largest file. A larger suite is edited by hand.
pub const EVALS_DOCUMENT_MAX_BYTES: i64 = 524_288;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsSuitesGetParams {
    pub file: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsSuitesGetResult {
    pub file: String,
    pub revision: String,
    pub document: IndexMap<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsSuitesChoicesParams {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsSuitesChoicesResult {
    /// Those the caller's scope has.
    pub workflows: Vec<EvalsSuitesChoicesResultWorkflows>,
    /// Prompt templates. A pack's own copy of one is not listed: a variant chooses the pack.
    pub templates: Vec<String>,
    pub packs: Vec<String>,
    pub agents: Vec<EvalsSuitesChoicesResultAgents>,
    pub roles: Vec<String>,
}

/// What a workflow the document names offers it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalWorkflowOffer {
    pub id: String,
    pub version: String,
    /// Every version that can be named, the current one first.
    pub versions: Vec<String>,
    /// A sensitive input arrives without its default. A suite cannot hold a value for one, unless it is a `secret`'s id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<WorkflowInputSchemaView>,
    /// The questions it may ask a person, with the options an answer can choose.
    pub questions: Vec<EvalWorkflowOfferQuestions>,
    /// Names its steps say they give artifacts.
    pub artifacts: Vec<String>,
    /// Part of its work is in another workflow or a plugin, so the two lists above may lack some.
    pub partial: bool,
}

impl EvalWorkflowOffer {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        version: String,
        versions: Vec<String>,
        questions: Vec<EvalWorkflowOfferQuestions>,
        artifacts: Vec<String>,
        partial: bool,
    ) -> Self {
        Self {
            id,
            version,
            versions,
            input_schema: None,
            questions,
            artifacts,
            partial,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsSuitesCheckParams {
    pub document: IndexMap<String, Value>,
    /// The file it came from. Absent for a new suite, whose id must then be unused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

impl EvalsSuitesCheckParams {
    /// The fields without a default. The others have theirs.
    pub fn new(document: IndexMap<String, Value>) -> Self {
        Self { document, file: None }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsSuitesCheckResult {
    /// It is a suite, whatever `problems` it has, so it can be saved.
    pub savable: bool,
    pub problems: Vec<EvalProblemView>,
    pub warnings: Vec<EvalProblemView>,
    pub omitted_problems: i64,
    /// As in `evals.plan`. Absent while it is not a suite.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_compare: Option<bool>,
    /// The target's workflow first, then those of the variants. Without any that cannot be found.
    pub workflows: Vec<EvalWorkflowOffer>,
}

impl EvalsSuitesCheckResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        savable: bool,
        problems: Vec<EvalProblemView>,
        warnings: Vec<EvalProblemView>,
        omitted_problems: i64,
        workflows: Vec<EvalWorkflowOffer>,
    ) -> Self {
        Self {
            savable,
            problems,
            warnings,
            omitted_problems,
            can_compare: None,
            workflows,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsSuitesSaveParams {
    pub file: String,
    /// The `revision` read with the document; `null` makes a new file and never replaces one.
    pub expected_revision: Option<String>,
    pub document: IndexMap<String, Value>,
}

impl EvalsSuitesSaveParams {
    /// The fields without a default. The others have theirs.
    pub fn new(file: String, document: IndexMap<String, Value>) -> Self {
        Self {
            file,
            expected_revision: None,
            document,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsSuitesSaveResult {
    pub file: String,
    pub revision: String,
    pub document: IndexMap<String, Value>,
    /// As `evals.suites.list` has it now. It may still have problems that stop it from running.
    pub view: EvalSuiteView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsCasesFromRunParams {
    pub run_id: String,
    /// The suite it is for: ids are kept apart from its own, and a check it already makes is not suggested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<IndexMap<String, Value>>,
}

impl EvalsCasesFromRunParams {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String) -> Self {
        Self { run_id, document: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsCasesFromRunResult {
    /// An item for a document's `cases`.
    pub case: EvalsCasesFromRunResultCase,
    pub workflow: EvalsCasesFromRunResultWorkflow,
    /// Inputs the run was given that the case does not hold, and why.
    pub missing: Vec<EvalsCasesFromRunResultMissing>,
    /// What else a person should know before using it.
    pub notes: Vec<String>,
}

/// A file directly in `evals/`.
pub type EvalSuiteFileName = String;

pub type EvalSuiteDocument = IndexMap<String, Value>;

/// Those the caller's scope has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsSuitesChoicesResultWorkflows {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsSuitesChoicesResultAgents {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl EvalsSuitesChoicesResultAgents {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self { id, model: None }
    }
}

/// The questions it may ask a person, with the options an answer can choose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalWorkflowOfferQuestions {
    pub node_id: String,
    pub options: Vec<String>,
}

/// An item for a document's `cases`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsCasesFromRunResultCase {
    pub id: String,
    /// The keys the schema does not name.
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

impl EvalsCasesFromRunResultCase {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self {
            id,
            extra: IndexMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsCasesFromRunResultWorkflow {
    pub id: String,
    pub version: String,
}

/// Inputs the run was given that the case does not hold, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsCasesFromRunResultMissing {
    pub name: String,
    pub message: String,
}

/// `EvalSuiteFileNameSchema`
pub static EVAL_SUITE_FILE_NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 1806);
/// `EvalSuiteDocumentSchema`
pub static EVAL_SUITE_DOCUMENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1807);
/// `Revision`
pub static REVISION_SCHEMA: Schema = Schema::at(&super::GRAPH, 1808);
/// `EvalsSuitesGetParamsSchema`
pub static EVALS_SUITES_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1809);
/// `EvalsSuitesGetResultSchema`
pub static EVALS_SUITES_GET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1810);
/// `EvalsSuitesChoicesParamsSchema`
pub static EVALS_SUITES_CHOICES_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1811);
/// `EvalsSuitesChoicesResultSchema`
pub static EVALS_SUITES_CHOICES_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1816);
/// `EvalWorkflowOfferSchema`
pub static EVAL_WORKFLOW_OFFER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1820);
/// `EvalsSuitesCheckParamsSchema`
pub static EVALS_SUITES_CHECK_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1822);
/// `EvalsSuitesCheckResultSchema`
pub static EVALS_SUITES_CHECK_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1824);
/// `EvalsSuitesSaveParamsSchema`
pub static EVALS_SUITES_SAVE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1826);
/// `EvalsSuitesSaveResultSchema`
pub static EVALS_SUITES_SAVE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1827);
/// `EvalsCasesFromRunParamsSchema`
pub static EVALS_CASES_FROM_RUN_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1829);
/// `EvalsCasesFromRunResultSchema`
pub static EVALS_CASES_FROM_RUN_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1834);
orrery_schema::parsed!(EvalsSuitesGetParams, EVALS_SUITES_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(EvalsSuitesGetResult, EVALS_SUITES_GET_RESULT_SCHEMA);
orrery_schema::parsed!(EvalsSuitesChoicesParams, EVALS_SUITES_CHOICES_PARAMS_SCHEMA);
orrery_schema::parsed!(EvalsSuitesChoicesResult, EVALS_SUITES_CHOICES_RESULT_SCHEMA);
orrery_schema::parsed!(EvalWorkflowOffer, EVAL_WORKFLOW_OFFER_SCHEMA);
orrery_schema::parsed!(EvalsSuitesCheckParams, EVALS_SUITES_CHECK_PARAMS_SCHEMA);
orrery_schema::parsed!(EvalsSuitesCheckResult, EVALS_SUITES_CHECK_RESULT_SCHEMA);
orrery_schema::parsed!(EvalsSuitesSaveParams, EVALS_SUITES_SAVE_PARAMS_SCHEMA);
orrery_schema::parsed!(EvalsSuitesSaveResult, EVALS_SUITES_SAVE_RESULT_SCHEMA);
orrery_schema::parsed!(EvalsCasesFromRunParams, EVALS_CASES_FROM_RUN_PARAMS_SCHEMA);
orrery_schema::parsed!(EvalsCasesFromRunResult, EVALS_CASES_FROM_RUN_RESULT_SCHEMA);
