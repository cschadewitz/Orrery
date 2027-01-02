//! The templates and workflows as they are on disk, and what is wrong with them.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result, json, node_path};
use orrery_core::release_assets::{has_release_placeholder, release_assets, without_release_placeholders};
use orrery_core::template::{PromptTemplate, parse_prompt_template, template_references};
use orrery_core::util::frontmatter::parse_front_matter;
use orrery_core::util::glob::expand_patterns;
use orrery_core::util::hash::sha256;
use orrery_core::workflow::{ValidationContext, parse_workflow, validate_workflow};
use orrery_js::json as js;
use orrery_js::string::trim;
use orrery_model::workflow::Graph;
use orrery_model::{DecisionSource, NodeDef, OrreryConfig, SubworkflowRef, WorkflowDefinition};
use orrery_protocol::generated::templates::{
    Identity, TemplateCatalogAssets, TemplateCatalogAssetsSourceAvailable, TemplateCatalogAssignments,
    TemplateCatalogCreateTarget, TemplateCatalogWorkflows, TemplateDiagnosticCode as Code,
};
use orrery_protocol::{ConfigGetResult, TemplateCatalog, TemplateDiagnostic};
use orrery_sys::fs;

use super::{Templates, asset_key, text};
use crate::config_of;
use crate::refusals::invalid;
use crate::workflow_drafts::target::{covered_by, template_create_target};

/// The most templates and workflows that a catalog is made of.
const MAX_ASSETS: usize = 500;

#[derive(Clone, Debug)]
pub(super) struct Source {
    pub key: String,
    pub path: String,
    pub text: String,
    pub revision: String,
    /// `None` when the text is not a template's.
    pub template: Option<PromptTemplate>,
    /// The ids that the template's body includes.
    pub partials: Vec<String>,
    /// It declares nothing in front matter, as a README does not: it is no template, and nothing is
    /// wrong with it.
    pub plain: bool,
}

impl Source {
    pub fn new(key: String, path: String, text: String) -> Self {
        Self {
            key,
            path,
            revision: sha256(&text),
            text,
            template: None,
            partials: Vec::new(),
            plain: false,
        }
    }

    pub fn id(&self) -> Option<&str> {
        self.template.as_ref().map(|template| &*template.id)
    }
}

#[derive(Clone, Debug)]
pub(super) struct WorkflowSource {
    pub key: String,
    pub path: String,
    pub text: String,
    pub revision: String,
    pub workflow: WorkflowDefinition,
}

pub(super) struct Loaded {
    pub view: ConfigGetResult,
    pub config: OrreryConfig,
    pub sources: Vec<Source>,
    pub workflows: Vec<WorkflowSource>,
    /// Configured workflows that could not be parsed, so their template references are unknown.
    pub unparsed_workflows: Vec<String>,
    pub snapshot: TemplateCatalog,
}

impl Loaded {
    pub fn source(&self, key: &str) -> Option<&Source> {
        self.sources.iter().find(|source| source.key == key)
    }

    pub fn has_template(&self, id: &str) -> bool {
        self.sources.iter().any(|source| source.id() == Some(id))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    /// Only `templates.get` (#1235): it also reads a managed server's shipped assets, with
    /// `${ORRERY_RELEASE}` resolved exactly as the daemon resolved it when it loaded them
    /// ([`release_assets`]). Any other `${…}` still refuses.
    Read,
    /// Every command that writes: any `${…}` refuses.
    Write,
}

/// What uses a template, and which configured sources could not be read for uses (#1378): a workflow
/// that does not parse, or another template whose source does not parse. An empty `used_by` proves
/// nothing while `unchecked` is not empty.
pub(super) struct Uses {
    pub used_by: Vec<String>,
    pub unchecked: Vec<String>,
}

/// A step, or a decision's agent source, that can choose a template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    pub path: Vec<String>,
    pub node_id: String,
    pub template_id: Option<String>,
}

impl Selection {
    pub fn key(&self, source: &WorkflowSource) -> String {
        format!("{}:{}", source.key, js::stringify(&self.path))
    }
}

/// The step that a path is in, without the words that every such path has.
pub(super) fn step_name<'a>(path: impl IntoIterator<Item = &'a str>) -> String {
    let named: Vec<&str> = path
        .into_iter()
        .filter(|part| !matches!(*part, "nodes" | "graph"))
        .collect();
    named.join("::")
}

/// Canonical graph paths include inline graphs and decision-agent instruction choices.
pub(super) fn selections(workflow: &WorkflowDefinition) -> Vec<Selection> {
    let mut found = Vec::new();
    select(workflow.into(), &["nodes"], &mut found);
    found
}

fn select(graph: Graph<'_>, prefix: &[&str], found: &mut Vec<Selection>) {
    for (id, node) in graph.nodes {
        let path = [prefix, &[id.as_str()]].concat();
        let mut chooses = |rest: &[&str], template: &Option<String>| {
            let at = [&path[..], rest].concat();
            found.push(Selection {
                path: at.into_iter().map(str::to_owned).collect(),
                node_id: step_name(path.iter().copied()),
                template_id: template.clone().filter(|id| !id.is_empty()),
            });
        };
        match node {
            NodeDef::Agent(node) => chooses(&[], &node.template),
            NodeDef::Decision(node) => {
                if let DecisionSource::Agent(source) = &node.source {
                    chooses(&["source"], &source.template);
                }
            }
            NodeDef::Loop(node) => nested(&node.body, &path, &["body"], found),
            NodeDef::Parallel(node) => {
                for (key, branch) in node.branches.iter().flatten() {
                    nested(branch, &path, &["branches", key], found);
                }
                if let Some(body) = node.for_each.as_ref().and_then(|each| each.body.as_ref()) {
                    nested(body, &path, &["forEach", "body"], found);
                }
            }
            _ => {}
        }
    }
}

fn nested(reference: &SubworkflowRef, path: &[&str], suffix: &[&str], found: &mut Vec<Selection>) {
    if let SubworkflowRef::Graph(inline) = reference {
        select(
            (&inline.graph).into(),
            &[path, suffix, &["graph", "nodes"]].concat(),
            found,
        );
    }
}

fn diagnostic(key: Option<&str>, code: Code, message: impl Into<String>) -> TemplateDiagnostic {
    TemplateDiagnostic {
        key: key.map(str::to_owned),
        ..TemplateDiagnostic::new(code, message.into())
    }
}

pub(super) fn about(source: &Source, code: Code, message: impl Into<String>) -> TemplateDiagnostic {
    diagnostic(Some(&source.key), code, message)
}

/// Reads the source's template. Diagnostics are fixed prose: parser errors may contain arbitrary
/// rejected source.
fn parse_source(source: &mut Source, edited: bool) -> Option<(Code, &'static str)> {
    const UNREADABLE: (Code, &str) = (
        Code::FrontMatter,
        "Declare a valid ID and front matter; check template directives and expressions.",
    );
    source.template = None;
    source.partials = Vec::new();
    source.plain = !edited && parse_front_matter(&source.text).is_ok_and(|document| document.data.is_empty());
    if source.plain {
        return None;
    }
    let Ok(template) = parse_prompt_template(&source.text, None) else {
        return Some(UNREADABLE);
    };
    if trim(&template.id).is_empty() {
        return Some((Code::MissingId, "Declare a non-empty template ID in front matter."));
    }
    let Ok(partials) = template_references(&template.body) else {
        return Some(UNREADABLE);
    };
    source.partials = partials;
    source.template = Some(template);
    None
}

/// What is wrong with the templates and the workflows' use of them. Each message names its file. The
/// source at `edited` must be a template; any other without front matter is left alone (#2685).
pub(super) fn catalog_diagnostics(
    sources: &mut [Source],
    workflows: &[WorkflowSource],
    display: &dyn Fn(&str) -> String,
    edited: Option<&str>,
) -> Vec<TemplateDiagnostic> {
    let about =
        |source: &Source, code, message: &str| about(source, code, format!("{}: {message}", display(&source.path)));
    let mut errors = Vec::new();
    for source in &mut *sources {
        if let Some((code, message)) = parse_source(source, edited == Some(&*source.key)) {
            errors.push(about(source, code, message));
        }
    }
    let sources = &*sources;
    let mut by_id: HashMap<&str, &Source> = HashMap::new();
    for source in sources {
        let Some(id) = source.id() else { continue };
        if by_id.insert(id, source).is_some() {
            errors.push(about(
                source,
                Code::DuplicateId,
                "Template ID is already declared. Change one ID and its consumers.",
            ));
        }
    }
    let mut includes = Includes {
        by_id: &by_id,
        visiting: HashSet::new(),
        visited: HashSet::new(),
        errors: &mut errors,
        about: &about,
    };
    for source in sources {
        includes.visit(source);
    }
    for source in sources {
        let Some(template) = &source.template else { continue };
        let Some((_, base)) = template.id.split_once('/') else {
            continue;
        };
        let Some(base) = by_id.get(base).and_then(|source| source.template.as_ref()) else {
            continue;
        };
        if template.requires.iter().any(|kind| !base.requires.contains(kind)) || template.produces != base.produces {
            errors.push(about(
                source,
                Code::Compatibility,
                "Pack override requires additional context or changes the produced artifact kind. Keep the base \
                 instruction contract.",
            ));
        }
    }
    let context = ValidationContext {
        has_template: Some(Rc::new(|id: &str| by_id.contains_key(id))),
        ..ValidationContext::default()
    };
    for source in workflows {
        if !validate_workflow(&source.workflow, &context).ok {
            errors.push(diagnostic(
                None,
                Code::Reference,
                format!(
                    "{}: A configured workflow is invalid or references a missing template. Repair its instruction \
                     selection.",
                    display(&source.path)
                ),
            ));
        }
    }
    errors
}

/// The keys of every source that the one at `key` depends on: itself, the templates it includes,
/// theirs in turn, and any that declares the same ID as one of them.
pub(super) fn dependencies<'a>(key: &str, sources: &'a [Source]) -> HashSet<&'a str> {
    let mut found = HashSet::new();
    let mut next: Vec<&Source> = sources.iter().filter(|source| source.key == key).collect();
    while let Some(source) = next.pop() {
        if !found.insert(&*source.key) {
            continue;
        }
        let Some(own) = source.id() else { continue };
        let uses = |id: &str| id == own || source.partials.iter().any(|partial| partial == id);
        next.extend(sources.iter().filter(|other| other.id().is_some_and(uses)));
    }
    found
}

/// The first of `errors` about a source that is one of `own`.
pub(super) fn about_one_of<'a>(
    errors: &'a [TemplateDiagnostic],
    own: &HashSet<&str>,
) -> Option<&'a TemplateDiagnostic> {
    errors
        .iter()
        .find(|error| error.key.as_deref().is_some_and(|key| own.contains(key)))
}

/// `errors` without those that were there `before` (#2685): another file that was already broken does
/// not stop an edit. Those of `own`, which the edited template depends on, always stay.
pub(super) fn without_standing(
    errors: &[TemplateDiagnostic],
    mut before: Vec<TemplateDiagnostic>,
    own: &HashSet<&str>,
) -> Vec<TemplateDiagnostic> {
    let new = errors.iter().filter(|error| {
        if error.key.as_deref().is_some_and(|key| own.contains(key)) {
            return true;
        }
        let stood = before
            .iter()
            .position(|stood| (&stood.key, &stood.code, &stood.message) == (&error.key, &error.code, &error.message));
        stood.map(|at| before.swap_remove(at)).is_none()
    });
    new.cloned().collect()
}

/// Follows the templates' includes, for one that is missing or that comes back to itself.
struct Includes<'a> {
    by_id: &'a HashMap<&'a str, &'a Source>,
    visiting: HashSet<&'a str>,
    visited: HashSet<&'a str>,
    errors: &'a mut Vec<TemplateDiagnostic>,
    about: &'a dyn Fn(&Source, Code, &str) -> TemplateDiagnostic,
}

impl<'a> Includes<'a> {
    fn visit(&mut self, source: &'a Source) {
        let Some(id) = source.id() else { return };
        if self.visited.contains(id) {
            return;
        }
        if !self.visiting.insert(id) {
            self.errors.push((self.about)(
                source,
                Code::Reference,
                "Partial references form a cycle. Remove the recursive exact-ID reference.",
            ));
            return;
        }
        for partial in &source.partials {
            match self.by_id.get(&**partial).copied() {
                Some(partial) => self.visit(partial),
                None => self.errors.push((self.about)(
                    source,
                    Code::Reference,
                    "An exact-ID partial is missing. Register that ID; partials do not use pack fallback.",
                )),
            }
        }
        self.visiting.remove(id);
        self.visited.insert(id);
    }
}

fn not_supported(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::NotSupported, message)
}

impl Templates {
    /// The catalog as configured.
    pub(super) async fn loaded(&self, target: &Identity, mode: Mode) -> Result<Loaded> {
        let view = self.options.host.read_config().await?;
        let Some(generation) = view.generation.as_ref().map(|status| status.active_generation.clone()) else {
            return Err(not_supported("Template authoring needs configuration generations."));
        };
        let config = config_of(&view)?;
        let (mut templates, mut workflows) = (config.templates.clone(), config.workflows.clone());
        let all = || config.templates.iter().chain(&config.workflows);
        let unresolved = |pattern: &String| match mode {
            Mode::Read => without_release_placeholders(pattern).contains("${"),
            Mode::Write => pattern.contains("${"),
        };
        if all().any(unresolved) {
            return Err(not_supported(
                "Managed release assets require concrete configured paths.",
            ));
        }
        if mode == Mode::Read && all().any(|pattern| has_release_placeholder(pattern)) {
            let resolved = fs::blocking(move || release_assets(&templates, &workflows)).await;
            let resolved =
                resolved.map_err(|_| not_supported("Managed release assets require a concrete managed release."))?;
            (templates, workflows) = (resolved.templates, resolved.workflows);
        }
        let template_paths = self.expanded(&templates).await?;
        let workflow_paths = self.expanded(&workflows).await?;
        if template_paths.len() + workflow_paths.len() > MAX_ASSETS {
            return Err(invalid("Asset catalog exceeds the authoring bound."));
        }
        let mut sources = Vec::with_capacity(template_paths.len());
        for path in template_paths {
            let text = text(&path).await?;
            sources.push(Source::new(asset_key(&path), path, text));
        }
        let mut errors = Vec::new();
        let mut read = Vec::new();
        let mut unparsed_workflows = Vec::new();
        let mut digests = Vec::with_capacity(workflow_paths.len());
        for path in workflow_paths {
            let text = text(&path).await?;
            let (key, revision) = (asset_key(&path), sha256(&text));
            digests.push([key.clone(), revision.clone()]);
            match parse_workflow(&text, &path) {
                Ok(workflow) => read.push(WorkflowSource {
                    key,
                    path,
                    text,
                    revision,
                    workflow,
                }),
                Err(_) => {
                    let message =
                        "A configured workflow cannot be parsed. Repair its source before template publication.";
                    errors.push(diagnostic(
                        None,
                        Code::Invalid,
                        format!("{}: {message}", self.display(&path)),
                    ));
                    unparsed_workflows.push(path);
                }
            }
        }
        errors.extend(catalog_diagnostics(
            &mut sources,
            &read,
            &|path| self.display(path),
            None,
        ));
        let config_revision = view.config.revision.clone();
        let revisions: Vec<_> = sources.iter().map(|source| [&source.key, &source.revision]).collect();
        let (assignments, assets) = catalog(&sources, &read);
        let mut snapshot = TemplateCatalog::new(
            target.clone(),
            sha256(&js::stringify(&json!([config_revision, revisions, digests]))),
            sha256(&js::stringify(&json!([config_revision, digests]))),
            config_revision,
            generation,
            assets,
            assignments,
            read.iter()
                .map(|WorkflowSource { workflow, .. }| TemplateCatalogWorkflows {
                    id: workflow.id.clone(),
                    version: workflow.version.clone(),
                })
                .collect(),
            errors,
        );
        // Where a new template goes (#1379). `covered` is for one directly in the folder; a nested
        // id is checked exactly at create, which names the pattern to add.
        match template_create_target(&templates, self.base_dir())? {
            Err(reason) => snapshot.create_refused = Some(reason.to_owned()),
            Ok(place) => {
                let probe = node_path::posix::join(&[&place.folder, "new-template.md"]);
                let covered = covered_by(&templates, &probe, self.base_dir())?;
                snapshot.create_target = Some(TemplateCatalogCreateTarget {
                    pattern: (!covered).then(|| any_template_in(&place.folder)),
                    ..TemplateCatalogCreateTarget::new(place.folder, covered)
                });
            }
        }
        Ok(Loaded {
            view,
            config,
            sources,
            workflows: read,
            unparsed_workflows,
            snapshot,
        })
    }

    async fn expanded(&self, patterns: &[String]) -> Result<Vec<String>> {
        let (patterns, base_dir) = (patterns.to_vec(), self.base_dir().to_owned());
        fs::blocking(move || expand_patterns(&patterns, &base_dir)).await
    }

    pub(super) fn uses(&self, loaded: &Loaded, key: &str) -> Uses {
        let asset = loaded.snapshot.assets.iter().find(|asset| asset.key == key);
        let others = loaded.sources.iter().filter(|source| source.key != key);
        let unread = others
            .filter(|source| source.template.is_none() && !source.plain)
            .map(|source| &source.path);
        Uses {
            used_by: asset.map(|asset| asset.used_by.clone()).unwrap_or_default(),
            unchecked: loaded
                .unparsed_workflows
                .iter()
                .chain(unread)
                .map(|path| self.display(path))
                .collect(),
        }
    }
}

/// The pattern that takes every template in a folder and below it.
pub(super) fn any_template_in(folder: &str) -> String {
    match folder {
        "." => "**/*.md".to_owned(),
        folder => format!("{folder}/**/*.md"),
    }
}

/// Which step uses which template, and every template with what uses it.
fn catalog(
    sources: &[Source],
    workflows: &[WorkflowSource],
) -> (Vec<TemplateCatalogAssignments>, Vec<TemplateCatalogAssets>) {
    let mut assignments = Vec::new();
    for source in workflows {
        for selection in selections(&source.workflow) {
            let key = selection.key(source);
            assignments.push(TemplateCatalogAssignments {
                template_id: selection.template_id,
                ..TemplateCatalogAssignments::new(
                    key,
                    source.workflow.id.clone(),
                    selection.node_id,
                    source.revision.clone(),
                )
            });
        }
    }
    let mut included: HashMap<&str, Vec<String>> = HashMap::new();
    for source in sources {
        let Some(id) = source.id() else { continue };
        for partial in &source.partials {
            included.entry(partial).or_default().push(format!("template:{id}"));
        }
    }
    // A file that is no template is not offered as one.
    let assets = sources.iter().filter(|source| !source.plain).map(|source| {
        let id = source.id();
        let steps = assignments
            .iter()
            .filter(|step| step.template_id.is_some() && step.template_id.as_deref() == id)
            .map(|step| format!("{}:{}", step.workflow_id, step.node_id));
        let includes = included.get(id.unwrap_or_default()).into_iter().flatten().cloned();
        let template = source.template.as_ref();
        TemplateCatalogAssets {
            key: source.key.clone(),
            revision: source.revision.clone(),
            id: id.unwrap_or_default().to_owned(),
            version: template.map(|template| template.version.clone()).unwrap_or_default(),
            requires: template.map(|template| template.requires.clone()).unwrap_or_default(),
            partials: source.partials.clone(),
            used_by: steps.chain(includes).collect(),
            source: TemplateCatalogAssetsSourceAvailable {
                text: source.text.clone(),
            }
            .into(),
        }
    });
    let assets = assets.collect();
    (assignments, assets)
}
