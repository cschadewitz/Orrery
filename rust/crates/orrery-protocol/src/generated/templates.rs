//! Generated from packages/protocol/src/templates.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_js::regexp::RegExp;
use orrery_schema::Schema;
use orrery_schema::SchemaTable;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;
use std::sync::LazyLock;

use super::config::ConfigApplyResult;

/// A new template's id (#1379): nested names, no pack override, at most 128 characters.
pub static TEMPLATE_CREATE_ID: LazyLock<&RegExp> =
    LazyLock::new(|| orrery_js::regexp!(r"^[A-Za-z0-9][A-Za-z0-9_-]*(?:\/[A-Za-z0-9][A-Za-z0-9_-]*)*$", ""));

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub workspace_id: String,
    pub instance_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateDiagnostic {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub code: TemplateDiagnosticCode,
    pub message: String,
}

impl TemplateDiagnostic {
    /// The fields without a default. The others have theirs.
    pub fn new(code: TemplateDiagnosticCode, message: String) -> Self {
        Self {
            key: None,
            code,
            message,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateCatalog {
    pub target: Identity,
    pub catalog_revision: String,
    /// Config and workflow source fence, independent of instruction-source saves.
    pub context_revision: String,
    pub config_revision: String,
    pub generation: String,
    pub assets: Vec<TemplateCatalogAssets>,
    pub assignments: Vec<TemplateCatalogAssignments>,
    pub workflows: Vec<TemplateCatalogWorkflows>,
    pub errors: Vec<TemplateDiagnostic>,
    /// Protocol 2.33 (#1379): where `templates.create` saves a new template. `folder` is relative
    /// to the configuration directory and `/`-separated; `covered` says a configured `templates`
    /// pattern registers a new file directly in it, and `pattern` is the one to add when none does.
    /// A nested id (`review/security`) is checked exactly by `templates.create`. Absent,
    /// with `createRefused` saying why, when new templates cannot be created here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub create_target: Option<TemplateCatalogCreateTarget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub create_refused: Option<String>,
}

impl TemplateCatalog {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        target: Identity,
        catalog_revision: String,
        context_revision: String,
        config_revision: String,
        generation: String,
        assets: Vec<TemplateCatalogAssets>,
        assignments: Vec<TemplateCatalogAssignments>,
        workflows: Vec<TemplateCatalogWorkflows>,
        errors: Vec<TemplateDiagnostic>,
    ) -> Self {
        Self {
            target,
            catalog_revision,
            context_revision,
            config_revision,
            generation,
            assets,
            assignments,
            workflows,
            errors,
            create_target: None,
            create_refused: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateReadParams {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSourceCandidate {
    pub target: Identity,
    pub key: String,
    pub expected_source_revision: String,
    pub expected_catalog_revision: String,
    pub expected_config_generation: String,
    pub draft_sequence: i64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSourceReview {
    pub candidate_revision: String,
    pub errors: Vec<TemplateDiagnostic>,
    pub compatibility: TemplateSourceReviewCompatibility,
    pub changes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplatePreviewParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<TemplateSourceCandidate>,
    pub target: Identity,
    pub expected_catalog_revision: String,
    pub expected_config_generation: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
    pub fixtures: TemplatePreviewParamsFixtures,
}

impl TemplatePreviewParams {
    /// The fields without a default. The others have theirs.
    pub fn new(
        target: Identity,
        expected_catalog_revision: String,
        expected_config_generation: String,
        id: String,
        fixtures: TemplatePreviewParamsFixtures,
    ) -> Self {
        Self {
            candidate: None,
            target,
            expected_catalog_revision,
            expected_config_generation,
            id,
            pack: None,
            fixtures,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplatePreview {
    pub requested_id: String,
    pub resolved_id: String,
    pub fallback: bool,
    pub partial_ids: Vec<String>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSaveParams {
    pub candidate: TemplateSourceCandidate,
    pub candidate_revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSaveResult {
    pub candidate_revision: String,
    pub snapshot: TemplateCatalog,
}

impl Serialize for TemplateSaveResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "saved")?;
        map.serialize_entry("candidateRevision", &self.candidate_revision)?;
        map.serialize_entry("snapshot", &self.snapshot)?;
        map.end()
    }
}

impl TemplateSaveResult {
    pub const STATUS: &'static str = "saved";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateVariantParams {
    pub target: Identity,
    pub key: String,
    pub expected_source_revision: String,
    pub expected_catalog_revision: String,
    pub expected_config_generation: String,
    pub pack: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateVariantResult {
    pub key: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateCreateParams {
    pub target: Identity,
    pub expected_catalog_revision: String,
    pub expected_config_generation: String,
    pub id: String,
    pub name: String,
    /// Copy the body and metadata of a catalog source; absent is a skeleton.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<TemplateCreateParamsFrom>,
}

impl TemplateCreateParams {
    /// The fields without a default. The others have theirs.
    pub fn new(
        target: Identity,
        expected_catalog_revision: String,
        expected_config_generation: String,
        id: String,
        name: String,
    ) -> Self {
        Self {
            target,
            expected_catalog_revision,
            expected_config_generation,
            id,
            name,
            from: None,
        }
    }
}

/// The pending source a `templates.save` with `expectedSourceRevision` of the empty digest
/// creates. `path` is where, relative to the configuration directory and `/`-separated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateCreateResult {
    pub key: String,
    pub path: String,
    pub text: String,
}

/// Protocol 2.37 (#1378): delete a saved prompt template's file. `validateOnly` reviews it: the
/// path, and every step and template that uses it. A delete that would leave a use dangling is
/// refused with those uses named; nothing updates them for the caller. Like a save, the deletion
/// takes effect for launches once the catalog is applied (`templates.publish`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateDeleteParams {
    pub target: Identity,
    pub expected_catalog_revision: String,
    pub expected_config_generation: String,
    pub key: String,
    pub expected_source_revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validate_only: Option<bool>,
}

impl TemplateDeleteParams {
    /// The fields without a default. The others have theirs.
    pub fn new(
        target: Identity,
        expected_catalog_revision: String,
        expected_config_generation: String,
        key: String,
        expected_source_revision: String,
    ) -> Self {
        Self {
            target,
            expected_catalog_revision,
            expected_config_generation,
            key,
            expected_source_revision,
            validate_only: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateDeleteResult {
    pub written: bool,
    /// Relative to the configuration directory, `/`-separated.
    pub path: String,
    /// `workflow:step` and `template:id` uses; a delete is refused while any remain.
    pub used_by: Vec<String>,
    /// Configured workflows and other templates that could not be parsed, so could not be checked
    /// for uses. An empty `usedBy` means unused only when this is empty too; a delete is refused
    /// otherwise.
    pub unchecked: Vec<String>,
    pub snapshot: TemplateCatalog,
}

/// Protocol 2.41 (#1606): rename a saved prompt template's id, updating everything that names it
/// in the same reviewed change: each workflow step and decision-agent source that selects it
/// (that workflow is published at its next version), every `{{> id}}` partial include of it in
/// other templates and in workflow text, and its own front matter. `validateOnly` is the review
/// and returns the `reviewToken` the rename must name. The rename activates one configuration
/// generation and puts every file back if activation refuses it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateRenameParams {
    pub target: Identity,
    pub expected_catalog_revision: String,
    pub expected_config_generation: String,
    pub key: String,
    pub expected_source_revision: String,
    pub new_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validate_only: Option<bool>,
}

impl TemplateRenameParams {
    /// The fields without a default. The others have theirs.
    pub fn new(
        target: Identity,
        expected_catalog_revision: String,
        expected_config_generation: String,
        key: String,
        expected_source_revision: String,
        new_id: String,
    ) -> Self {
        Self {
            target,
            expected_catalog_revision,
            expected_config_generation,
            key,
            expected_source_revision,
            new_id,
            review_token: None,
            validate_only: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateRenameResult {
    pub renamed: bool,
    pub id: String,
    pub new_id: String,
    /// The file now, and where the renamed template is saved: `\<newId>.md` in the same templates
    /// folder when the file is named for its id, that folder exists and a configured pattern takes
    /// it, else the same file. Both relative to the configuration directory, `/`-separated.
    pub path: String,
    pub new_path: String,
    /// What the rename rewrites: `workflow:step` for a step or decision-agent source that selects
    /// it, `template:id` for a template that includes it, `text:workflow:step` for a partial include
    /// of it in a workflow's own text (an inline prompt, a question). Uses of `usedBy`'s shapes.
    pub updates: Vec<String>,
    /// As a delete's: configured workflows and templates that do not parse. A rename is refused while any remain.
    pub unchecked: Vec<String>,
    /// Workflows with an unpublished draft that names this template, or that could not be read to
    /// check. The rename does not rewrite drafts; reconcile them after it.
    pub drafts: Vec<String>,
    /// Binds the rename to this review: the catalog, the generation and every finding above.
    pub review_token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apply: Option<ConfigApplyResult>,
    pub snapshot: TemplateCatalog,
}

impl TemplateRenameResult {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        renamed: bool,
        id: String,
        new_id: String,
        path: String,
        new_path: String,
        updates: Vec<String>,
        unchecked: Vec<String>,
        drafts: Vec<String>,
        review_token: String,
        snapshot: TemplateCatalog,
    ) -> Self {
        Self {
            renamed,
            id,
            new_id,
            path,
            new_path,
            updates,
            unchecked,
            drafts,
            review_token,
            apply: None,
            snapshot,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplatePublicationParams {
    pub target: Identity,
    pub expected_catalog_revision: String,
    pub expected_config_revision: String,
    pub expected_config_generation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validate_only: Option<bool>,
}

impl TemplatePublicationParams {
    /// The fields without a default. The others have theirs.
    pub fn new(
        target: Identity,
        expected_catalog_revision: String,
        expected_config_revision: String,
        expected_config_generation: String,
    ) -> Self {
        Self {
            target,
            expected_catalog_revision,
            expected_config_revision,
            expected_config_generation,
            validate_only: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateAssignmentParams {
    pub target: Identity,
    pub expected_catalog_revision: String,
    pub expected_config_generation: String,
    pub key: String,
    pub expected_source_revision: String,
    pub template_id: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validate_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate_revision: Option<String>,
}

impl TemplateAssignmentParams {
    /// The fields without a default. The others have theirs.
    pub fn new(
        target: Identity,
        expected_catalog_revision: String,
        expected_config_generation: String,
        key: String,
        expected_source_revision: String,
        template_id: String,
        version: String,
    ) -> Self {
        Self {
            target,
            expected_catalog_revision,
            expected_config_generation,
            key,
            expected_source_revision,
            template_id,
            version,
            validate_only: None,
            candidate_revision: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateAssignmentResult {
    pub written: bool,
    pub candidate_revision: String,
    pub snapshot: TemplateCatalog,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateHistoryParams {
    pub target: Identity,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct TemplateHistoryResult {
    pub entries: Vec<TemplateHistoryResultEntries>,
}

impl Serialize for TemplateHistoryResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("entries", &self.entries)?;
        map.serialize_entry("scope", "acknowledged-local-revisions")?;
        map.end()
    }
}

impl TemplateHistoryResult {
    pub const SCOPE: &'static str = "acknowledged-local-revisions";
}

orrery_schema::string_enum! {
    pub enum TemplateDiagnosticCode {
        DuplicateId = "duplicate-id",
        MissingId = "missing-id",
        FrontMatter = "front-matter",
        Reference = "reference",
        Compatibility = "compatibility",
        Invalid = "invalid",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateCatalogAssets {
    pub key: String,
    pub id: String,
    pub revision: String,
    pub version: String,
    pub requires: Vec<String>,
    pub partials: Vec<String>,
    pub used_by: Vec<String>,
    pub source: TemplateCatalogAssetsSource,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum TemplateCatalogAssetsSource {
    Available(TemplateCatalogAssetsSourceAvailable),
    Withheld(TemplateCatalogAssetsSourceWithheld),
}

impl<'de> Deserialize<'de> for TemplateCatalogAssetsSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("available") => types::read(value).map(Self::Available),
            Some("withheld") => types::read(value).map(Self::Withheld),
            _ => Err(types::unknown_tag("TemplateCatalogAssetsSource", "state", &value)),
        }
    }
}

impl TemplateCatalogAssetsSource {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Available(_) => "available",
            Self::Withheld(_) => "withheld",
        }
    }
}

impl From<TemplateCatalogAssetsSourceAvailable> for TemplateCatalogAssetsSource {
    fn from(value: TemplateCatalogAssetsSourceAvailable) -> Self {
        Self::Available(value)
    }
}

impl From<TemplateCatalogAssetsSourceWithheld> for TemplateCatalogAssetsSource {
    fn from(value: TemplateCatalogAssetsSourceWithheld) -> Self {
        Self::Withheld(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct TemplateCatalogAssetsSourceAvailable {
    pub text: String,
}

impl Serialize for TemplateCatalogAssetsSourceAvailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "available")?;
        map.serialize_entry("text", &self.text)?;
        map.end()
    }
}

impl TemplateCatalogAssetsSourceAvailable {
    pub const STATE: &'static str = "available";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct TemplateCatalogAssetsSourceWithheld {}

impl Serialize for TemplateCatalogAssetsSourceWithheld {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "withheld")?;
        map.end()
    }
}

impl TemplateCatalogAssetsSourceWithheld {
    pub const STATE: &'static str = "withheld";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateCatalogAssignments {
    pub key: String,
    pub workflow_id: String,
    pub node_id: String,
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template_id: Option<String>,
}

impl TemplateCatalogAssignments {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String, workflow_id: String, node_id: String, revision: String) -> Self {
        Self {
            key,
            workflow_id,
            node_id,
            revision,
            template_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateCatalogWorkflows {
    pub id: String,
    pub version: String,
}

/// Protocol 2.33 (#1379): where `templates.create` saves a new template. `folder` is relative
/// to the configuration directory and `/`-separated; `covered` says a configured `templates`
/// pattern registers a new file directly in it, and `pattern` is the one to add when none does.
/// A nested id (`review/security`) is checked exactly by `templates.create`. Absent,
/// with `createRefused` saying why, when new templates cannot be created here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateCatalogCreateTarget {
    pub folder: String,
    pub covered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
}

impl TemplateCatalogCreateTarget {
    /// The fields without a default. The others have theirs.
    pub fn new(folder: String, covered: bool) -> Self {
        Self {
            folder,
            covered,
            pattern: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum TemplateSourceReviewCompatibility {
        Compatible = "compatible",
        Incompatible = "incompatible",
        Unavailable = "unavailable",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplatePreviewParamsFixtures {
    pub values: IndexMap<String, Value>,
    pub artifacts: IndexMap<String, String>,
}

/// Copy the body and metadata of a catalog source; absent is a skeleton.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateCreateParamsFrom {
    pub key: String,
    pub expected_source_revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateHistoryResultEntries {
    pub revision: String,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
}

impl TemplateHistoryResultEntries {
    /// The fields without a default. The others have theirs.
    pub fn new(revision: String, at: String) -> Self {
        Self {
            revision,
            at,
            generation: None,
        }
    }
}

/// `identity`
pub static IDENTITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2427);
/// `revision`
pub static REVISION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2428);
/// `text`
pub static TEXT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2429);
/// `TemplateDiagnosticSchema`
pub static TEMPLATE_DIAGNOSTIC_SCHEMA: Schema = Schema::at(&super::GRAPH, 2431);
/// `TemplateCatalogSchema`
pub static TEMPLATE_CATALOG_SCHEMA: Schema = Schema::at(&super::GRAPH, 2445);
/// `TemplateReadParamsSchema`
pub static TEMPLATE_READ_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2446);
/// `TemplateCandidateSchema`
pub static TEMPLATE_CANDIDATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2447);
/// `TemplateReviewSchema`
pub static TEMPLATE_REVIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2449);
/// `TemplatePreviewParamsSchema`
pub static TEMPLATE_PREVIEW_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2455);
/// `TemplatePreviewSchema`
pub static TEMPLATE_PREVIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2456);
/// `TemplateSaveParamsSchema`
pub static TEMPLATE_SAVE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2457);
/// `TemplateSaveResultSchema`
pub static TEMPLATE_SAVE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2459);
/// `TemplateVariantParamsSchema`
pub static TEMPLATE_VARIANT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2460);
/// `TemplateVariantResultSchema`
pub static TEMPLATE_VARIANT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2461);
/// `TemplateCreateParamsSchema`
pub static TEMPLATE_CREATE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2465);
/// `TemplateCreateResultSchema`
pub static TEMPLATE_CREATE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2466);
/// `TemplateDeleteParamsSchema`
pub static TEMPLATE_DELETE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2467);
/// `TemplateDeleteResultSchema`
pub static TEMPLATE_DELETE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2468);
/// `TemplateRenameParamsSchema`
pub static TEMPLATE_RENAME_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2469);
/// `TemplateRenameResultSchema`
pub static TEMPLATE_RENAME_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2470);
/// `TemplatePublicationParamsSchema`
pub static TEMPLATE_PUBLICATION_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2471);
/// `TemplateAssignmentParamsSchema`
pub static TEMPLATE_ASSIGNMENT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2472);
/// `TemplateAssignmentResultSchema`
pub static TEMPLATE_ASSIGNMENT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2473);
/// `TemplateHistoryParamsSchema`
pub static TEMPLATE_HISTORY_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2474);
/// `TemplateHistoryResultSchema`
pub static TEMPLATE_HISTORY_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2480);
/// `TEMPLATE_METHOD_CONTRACTS`
pub static TEMPLATE_METHOD_CONTRACTS: SchemaTable = SchemaTable::new(&[
    ("templates.get/params", &super::GRAPH, 2446),
    ("templates.get/result", &super::GRAPH, 2445),
    ("templates.validate/params", &super::GRAPH, 2447),
    ("templates.validate/result", &super::GRAPH, 2449),
    ("templates.preview/params", &super::GRAPH, 2455),
    ("templates.preview/result", &super::GRAPH, 2456),
    ("templates.variant/params", &super::GRAPH, 2460),
    ("templates.variant/result", &super::GRAPH, 2461),
    ("templates.create/params", &super::GRAPH, 2465),
    ("templates.create/result", &super::GRAPH, 2466),
    ("templates.save/params", &super::GRAPH, 2457),
    ("templates.save/result", &super::GRAPH, 2459),
    ("templates.assign/params", &super::GRAPH, 2472),
    ("templates.assign/result", &super::GRAPH, 2473),
    ("templates.publish/params", &super::GRAPH, 2471),
    ("templates.publish/result", &super::GRAPH, 444),
    ("templates.history/params", &super::GRAPH, 2474),
    ("templates.history/result", &super::GRAPH, 2480),
    ("templates.delete/params", &super::GRAPH, 2467),
    ("templates.delete/result", &super::GRAPH, 2468),
    ("templates.rename/params", &super::GRAPH, 2469),
    ("templates.rename/result", &super::GRAPH, 2470),
]);
orrery_schema::parsed!(Identity, IDENTITY_SCHEMA);
orrery_schema::parsed!(TemplateDiagnostic, TEMPLATE_DIAGNOSTIC_SCHEMA);
orrery_schema::parsed!(TemplateCatalog, TEMPLATE_CATALOG_SCHEMA);
orrery_schema::parsed!(TemplateReadParams, TEMPLATE_READ_PARAMS_SCHEMA);
orrery_schema::parsed!(TemplateSourceCandidate, TEMPLATE_CANDIDATE_SCHEMA);
orrery_schema::parsed!(TemplateSourceReview, TEMPLATE_REVIEW_SCHEMA);
orrery_schema::parsed!(TemplatePreviewParams, TEMPLATE_PREVIEW_PARAMS_SCHEMA);
orrery_schema::parsed!(TemplatePreview, TEMPLATE_PREVIEW_SCHEMA);
orrery_schema::parsed!(TemplateSaveParams, TEMPLATE_SAVE_PARAMS_SCHEMA);
orrery_schema::parsed!(TemplateSaveResult, TEMPLATE_SAVE_RESULT_SCHEMA);
orrery_schema::parsed!(TemplateVariantParams, TEMPLATE_VARIANT_PARAMS_SCHEMA);
orrery_schema::parsed!(TemplateVariantResult, TEMPLATE_VARIANT_RESULT_SCHEMA);
orrery_schema::parsed!(TemplateCreateParams, TEMPLATE_CREATE_PARAMS_SCHEMA);
orrery_schema::parsed!(TemplateCreateResult, TEMPLATE_CREATE_RESULT_SCHEMA);
orrery_schema::parsed!(TemplateDeleteParams, TEMPLATE_DELETE_PARAMS_SCHEMA);
orrery_schema::parsed!(TemplateDeleteResult, TEMPLATE_DELETE_RESULT_SCHEMA);
orrery_schema::parsed!(TemplateRenameParams, TEMPLATE_RENAME_PARAMS_SCHEMA);
orrery_schema::parsed!(TemplateRenameResult, TEMPLATE_RENAME_RESULT_SCHEMA);
orrery_schema::parsed!(TemplatePublicationParams, TEMPLATE_PUBLICATION_PARAMS_SCHEMA);
orrery_schema::parsed!(TemplateAssignmentParams, TEMPLATE_ASSIGNMENT_PARAMS_SCHEMA);
orrery_schema::parsed!(TemplateAssignmentResult, TEMPLATE_ASSIGNMENT_RESULT_SCHEMA);
orrery_schema::parsed!(TemplateHistoryParams, TEMPLATE_HISTORY_PARAMS_SCHEMA);
orrery_schema::parsed!(TemplateHistoryResult, TEMPLATE_HISTORY_RESULT_SCHEMA);
