//! Which definition a run walks.

use std::rc::Rc;
use std::sync::Arc;

use indexmap::IndexSet;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{INLINE_SEP, WorkflowRegistry, inline_workflow_definition, workflow_revision};
use orrery_model::{AgentSelector, AgentSelectorRole, NodeDef, RunOverrides, WorkflowDefinition};
use orrery_run::model::AgentRegistry;

use super::Orchestrator;

/// The id of the definition an inline id (`root::node`) is part of.
pub(super) fn root_id(workflow_id: &str) -> &str {
    workflow_id.split(INLINE_SEP).next().unwrap_or(workflow_id)
}

fn version_collision(definition: &WorkflowDefinition) -> OrreryError {
    let WorkflowDefinition { id, version, .. } = definition;
    let message = format!(
        "workflow '{id}' version {version} differs from the definition already recorded for that version; \
         a recorded version is immutable, so change the workflow's version"
    );
    OrreryError::new(ErrorCode::WorkflowInvalid, message).with_details(json!({ "id": id, "version": version }))
}

/// The part of `root` that an inline id names, or `root` itself for its own id.
fn walk_inline(root: Arc<WorkflowDefinition>, workflow_id: &str) -> Result<Arc<WorkflowDefinition>> {
    if !workflow_id.contains(INLINE_SEP) {
        return Ok(root);
    }
    inline_workflow_definition(&root, workflow_id).map(Arc::new)
}

impl Orchestrator {
    pub(super) fn current_workflows(&self) -> Rc<WorkflowRegistry> {
        match self.generations.get() {
            Some(generations) => generations.current().workflows.clone(),
            None => self.workflows.clone(),
        }
    }

    /// `resolveDefinition`. Inline graphs get ids like `parent::loopNode` or
    /// `parent::parallelNode::branch`.
    pub(super) fn loaded_definition(&self, workflow_id: &str) -> Result<Arc<WorkflowDefinition>> {
        let root = self.current_workflows().get(root_id(workflow_id))?.clone();
        walk_inline(root, workflow_id)
    }

    /// `definitionFor`: the definition a run recorded as `(workflow_id, version)` (#179).
    ///
    /// A run that recorded its definition walks that snapshot, even when the file on disk has since
    /// been edited without a version bump (#330); the file is the fallback for a store that lost it.
    /// A run from before versioning (`stored` false: its `run.created` carries no `workflowStored`)
    /// keeps its old order: the file on disk when it is still at that version, then a stored copy,
    /// then whatever file is current. Anything else, a version neither stored nor on disk, is
    /// `WORKFLOW_VERSION_NOT_FOUND`, naming the versions that do exist, rather than silently running
    /// the newest.
    pub(super) async fn recorded_definition(
        &self,
        workflow_id: &str,
        version: &str,
        stored: bool,
    ) -> Result<Arc<WorkflowDefinition>> {
        let root_id = root_id(workflow_id);
        let live = self.workflows.get(root_id).ok().cloned();
        let at_version = live.clone().filter(|live| live.version == version);
        let kept = async || Ok::<_, OrreryError>(self.stores.workflows.get(root_id, version).await?.map(Arc::new));
        let root = match at_version {
            Some(at_version) if !stored => Some(at_version),
            at_version => kept().await?.or(at_version),
        };
        let root = match root {
            Some(root) => root,
            // Predates versioning: whatever is current, and an unknown workflow is the registry's error.
            None if !stored => self.workflows.get(root_id)?.clone(),
            None => return Err(self.version_not_found(root_id, version, live.as_deref()).await?),
        };
        walk_inline(root, workflow_id)
    }

    /// `selectDefinition`: the definition a new run of `workflow_id` would be admitted on, and the one
    /// a preflight validates against (#330), so the two cannot disagree.
    ///
    /// With a `version`: the copy the workflow-version store kept for it, else the loaded file when it
    /// is at that version (a workflow that has never run). Anything else is
    /// `WORKFLOW_VERSION_NOT_FOUND`, never the latest instead.
    ///
    /// Without one: the loaded file, provided that a stored definition of the same version, if any, is
    /// the same content. A version is immutable once a run has recorded it, so an edit that kept the
    /// version is `WORKFLOW_INVALID` here rather than a new run silently starting on a definition its
    /// resume would not find.
    ///
    /// `workflows`: the registry to look in, by default the one new runs start on.
    pub async fn select_definition(
        &self,
        workflow_id: &str,
        version: Option<&str>,
        workflows: Option<Rc<WorkflowRegistry>>,
    ) -> Result<Arc<WorkflowDefinition>> {
        let workflows = workflows.unwrap_or_else(|| self.current_workflows());
        if let Some(version) = version {
            let live = workflows.get(workflow_id).ok();
            if let Some(kept) = self.stores.workflows.get(workflow_id, version).await? {
                return Ok(Arc::new(kept));
            }
            return match live {
                Some(live) if live.version == version => Ok(live.clone()),
                live => Err(self
                    .version_not_found(workflow_id, version, live.map(|live| &**live))
                    .await?),
            };
        }
        let live = workflows.get(workflow_id)?.clone();
        let kept = self.stores.workflows.get(&live.id, &live.version).await?;
        if kept.is_some_and(|kept| workflow_revision(&kept) != workflow_revision(&live)) {
            return Err(version_collision(&live));
        }
        Ok(live)
    }

    async fn version_not_found(
        &self,
        root_id: &str,
        version: &str,
        live: Option<&WorkflowDefinition>,
    ) -> Result<OrreryError> {
        let mut available = IndexSet::<String>::from_iter(self.stores.workflows.versions(root_id).await?);
        available.extend(live.map(|live| live.version.clone()));
        let available = Vec::from_iter(available);
        let known = if available.is_empty() {
            "no version of it exists".to_owned()
        } else {
            format!("available: {}", available.join(", "))
        };
        let message = format!("workflow '{root_id}' version {version} is neither stored nor on disk; {known}");
        Ok(OrreryError::new(ErrorCode::WorkflowVersionNotFound, message)
            .with_details(json!({ "id": root_id, "version": version, "available": available })))
    }

    /// Keep the definition a run is starting on, so it can be resumed after the file changes. True when
    /// the store holds the run's root definition at this version afterwards. The store is write-once,
    /// so when this call did not write it (an earlier run did, or another process won a race to the
    /// first write) what is there is read back and must be this same content.
    pub(super) async fn record_definition(&self, definition: &WorkflowDefinition) -> Result<bool> {
        let WorkflowDefinition { id, version, .. } = definition;
        let workflows = &self.stores.workflows;
        if id.contains(INLINE_SEP) {
            // A nested graph is part of its root's file; the root was kept when the parent started.
            return Ok(workflows.get(root_id(id), version).await?.is_some());
        }
        if workflows.put(definition).await? {
            return Ok(true);
        }
        match workflows.get(id, version).await? {
            Some(kept) if workflow_revision(&kept) == workflow_revision(definition) => Ok(true),
            _ => Err(version_collision(definition)),
        }
    }
}

/// The `{ role }` a custom node's own `agent` field holds.
fn role_selector(selector: &Json) -> Option<AgentSelector> {
    let role = selector.as_object()?.get("role")?;
    let role = role.as_str().map_or_else(|| role.to_string(), str::to_owned);
    Some(AgentSelector::Role(AgentSelectorRole { role }))
}

/// Refuse a selection record before the run exists (#186): every agent it names must be configured,
/// and every role the workflow's own nodes ask for must be filled under it, rather than failing on
/// the first step that needs the agent.
pub(super) fn validate_overrides(
    definition: &WorkflowDefinition,
    overrides: &RunOverrides,
    agents: &Rc<AgentRegistry>,
    workflows: &WorkflowRegistry,
    templates: &TemplateRegistry,
) -> Result<()> {
    agents.validate_overrides(overrides)?;
    if overrides.item_workflow.as_ref().is_some_and(|id| !workflows.has(id)) {
        let message = "Selected item workflow is unavailable";
        return Err(OrreryError::new(ErrorCode::WorkflowNotFound, message));
    }
    if overrides
        .template_pack
        .as_ref()
        .is_some_and(|pack| !templates.packs().contains(pack))
    {
        let message = "Selected template pack is unavailable";
        return Err(OrreryError::new(ErrorCode::TemplateNotFound, message));
    }
    let scoped = agents.with_overrides(Some(overrides));
    for node in definition.nodes.values() {
        let selector = match node {
            NodeDef::Agent(node) => Some(node.agent.clone()),
            NodeDef::Custom(node) => node.extra.get("agent").and_then(role_selector),
            _ => None,
        };
        if let Some(selector @ AgentSelector::Role(_)) = &selector {
            scoped.resolve(selector)?;
        }
    }
    Ok(())
}
