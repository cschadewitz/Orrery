//! The collections that are read from the active configuration: workflows, one workflow's graph and the
//! choices of a launch. The graph of a run is that of the workflow it was admitted with.

use std::rc::Rc;
use std::sync::Arc;

use futures_util::stream::{self, StreamExt as _};
use indexmap::IndexSet;
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_auth::principal::{Permission, Principal, holds, workflow_allowed};
use orrery_base::{ErrorCode, Json, LocalBoxFuture, OrreryError, Result};
use orrery_js::json::{stringify, to_value};
use orrery_model::workflow_inputs::redact_workflow_input_schema;
use orrery_model::{AgentSelector, AgentSelectorRole, OrreryEventPayload, WorkflowDefinition};
use orrery_protocol::generated::operator_reads::{OperatorCollection, OperatorRow};
use orrery_run::generation::GenerationMaterial;
use orrery_store::EventStore;

use super::events::first;
use super::{
    OpenCollection, OperatorCollections, OperatorSnapshot, listed_rows, no_workflow, open_collection, unsupported,
};

/// The definition of one workflow at one version. The flag says that its run keeps its own copy.
pub type DefinitionFor = Rc<dyn Fn(String, String, bool) -> LocalBoxFuture<'static, Result<Arc<WorkflowDefinition>>>>;

/// A pinned, already-authorized definition; no prompts, vars, paths or executable metadata.
pub fn workflow_rows(definition: &WorkflowDefinition) -> Vec<OperatorRow> {
    let mut rows = Vec::new();
    for (id, node) in &definition.nodes {
        let mut row = OperatorRow::new(id.clone(), node.r#type().to_owned());
        row.workflow_id = Some(definition.id.clone());
        row.workflow_version = Some(definition.version.clone());
        rows.push(row);
    }
    for (index, edge) in definition.edges.iter().enumerate() {
        let mut row = OperatorRow::new(format!("edge:{index}"), "edge".to_owned());
        row.from = Some(edge.from.clone());
        row.to = Some(edge.to.clone());
        rows.push(row);
    }
    let schema = definition.input_schema.as_ref().map(redact_workflow_input_schema);
    for (id, field) in schema.into_iter().flat_map(|schema| schema.fields) {
        let mut row = OperatorRow::new(id, "input-declaration".to_owned());
        row.text = Some(stringify(&as_redacted(to_value(&field))));
        rows.push(row);
    }
    rows
}

/// A redacted declaration as the TypeScript daemon writes it: what it may have left out comes last.
fn as_redacted(mut declaration: Json) -> Json {
    let Some(fields) = declaration.as_object_mut() else {
        return declaration;
    };
    for name in ["default", "enum", "items", "properties"] {
        let Some(mut value) = fields.shift_remove(name) else {
            continue;
        };
        match (name, &mut value) {
            ("items", items) => *items = as_redacted(items.take()),
            ("properties", Json::Object(properties)) => {
                properties
                    .values_mut()
                    .for_each(|property| *property = as_redacted(property.take()));
            }
            _ => {}
        }
        fields.insert(name.to_owned(), value);
    }
    declaration
}

fn version_not_found(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::WorkflowVersionNotFound, message)
}

/// All choices in a page come from the same immutable generation; no executable config escapes.
pub fn operator_generation_collections(generations: &Rc<ConfigurationGenerations>) -> OperatorCollections {
    type Rows = fn(&GenerationMaterial, &super::OperatorPageParams, &Principal) -> Result<Vec<Result<OperatorRow>>>;
    let collections: [(OperatorCollection, Rows); 3] = [
        (OperatorCollection::Workflows, |generation, params, _| {
            Ok(workflows(generation, params.workflow_id.as_deref()))
        }),
        (OperatorCollection::Graph, |generation, params, _| {
            graph(generation, params)
        }),
        (OperatorCollection::Choices, |generation, _, principal| {
            Ok(choices(generation, principal))
        }),
    ];
    let opened = |(collection, rows): (OperatorCollection, Rows)| {
        let generations = generations.clone();
        let open = open_collection(move |params, principal| {
            let generations = generations.clone();
            async move {
                let generation = generations.current();
                let rows = rows(&generation, &params, &principal)?;
                let revision = generation.snapshot.id.clone();
                Ok(OperatorSnapshot::new(
                    revision,
                    stream::iter(rows).boxed_local(),
                    move || {
                        let generations = generations.clone();
                        async move { Ok(generations.current().snapshot.id.clone()) }
                    },
                ))
            }
        });
        (collection, open)
    };
    collections.into_iter().map(opened).collect()
}

/// A row that names the generation it is from.
fn row(generation: &GenerationMaterial, id: &str, kind: &str) -> OperatorRow {
    let mut row = OperatorRow::new(id.to_owned(), kind.to_owned());
    row.config_generation = Some(generation.snapshot.id.clone());
    row
}

fn workflows(generation: &GenerationMaterial, wanted: Option<&str>) -> Vec<Result<OperatorRow>> {
    let wanted = wanted.filter(|id| !id.is_empty());
    let workflows = generation.snapshot.workflows.iter();
    workflows
        .filter(|workflow| wanted.is_none_or(|id| id == workflow.id))
        .map(|workflow| {
            let mut row = row(generation, &workflow.id, "workflow");
            row.workflow_id = Some(workflow.id.clone());
            row.workflow_version = Some(workflow.version.clone());
            row.workflow_revision = Some(workflow.revision.clone());
            Ok(row)
        })
        .collect()
}

fn graph(generation: &GenerationMaterial, params: &super::OperatorPageParams) -> Result<Vec<Result<OperatorRow>>> {
    let version = params.workflow_version.as_ref().filter(|version| !version.is_empty());
    let mut definitions = generation.snapshot.workflow_definitions.iter().flatten();
    let definition = definitions.find(|definition| {
        Some(&definition.id) == params.workflow_id.as_ref()
            && version.is_none_or(|version| *version == definition.version)
    });
    let definition =
        definition.ok_or_else(|| version_not_found("Selected workflow is not available in the active generation"))?;
    Ok(workflow_rows(definition).into_iter().map(Ok).collect())
}

fn choices(generation: &GenerationMaterial, principal: &Principal) -> Vec<Result<OperatorRow>> {
    let mut rows = Vec::new();
    let agents = generation.agents.list_agents();
    for agent in &agents {
        let mut choice = row(generation, &agent.id, "agent");
        choice.agent_id = Some(agent.id.clone());
        rows.push(Ok(choice));
        for (index, model) in agent.models.iter().flatten().enumerate() {
            let mut choice = row(generation, &format!("{}:model:{index}", agent.id), "model");
            choice.agent_id = Some(agent.id.clone());
            choice.model_id = Some(model.id.clone());
            choice.source = Some("declared".to_owned());
            rows.push(Ok(choice));
        }
    }
    let configured = generation.agents.list_roles();
    let of_agents = agents.iter().flat_map(|agent| &agent.roles);
    let roles: IndexSet<&String> = configured.keys().chain(of_agents).collect();
    for role in roles {
        let selector = AgentSelector::Role(AgentSelectorRole { role: role.clone() });
        rows.push(generation.agents.resolve(&selector).map(|resolved| {
            let is_configured = configured.contains_key(role);
            let mut choice = row(generation, role, "role");
            choice.agent_id = Some(resolved.agent.id.clone());
            choice.source = Some(if is_configured { "configuration" } else { "agent.roles" }.to_owned());
            choice
        }));
    }
    for template in &generation.snapshot.templates {
        let mut choice = row(generation, &template.id, "template");
        choice.template_id = Some(template.id.clone());
        rows.push(Ok(choice));
    }
    for pack in generation.templates.packs() {
        let mut choice = row(generation, &pack, "template-pack");
        choice.template_pack = Some(pack);
        rows.push(Ok(choice));
    }
    let of_items = &generation.snapshot.config.program.item_workflow;
    for workflow in &generation.snapshot.workflows {
        if !holds(principal, Permission::WorkflowsRead) || !workflow_allowed(&principal.scope, &workflow.id) {
            continue;
        }
        let is_configured = workflow.id == *of_items;
        let mut choice = row(generation, &workflow.id, "item-workflow");
        choice.workflow_id = Some(workflow.id.clone());
        choice.workflow_version = Some(workflow.version.clone());
        choice.workflow_revision = Some(workflow.revision.clone());
        choice.source = Some(if is_configured { "configuration" } else { "available" }.to_owned());
        rows.push(Ok(choice));
    }
    rows
}

/// Resolve exactly the workflow pinned by an authorized run, even after active config changes. A page that
/// names no run is `active`'s.
pub fn operator_pinned_graph(
    events: Rc<dyn EventStore>,
    definition_for: DefinitionFor,
    active: Option<OpenCollection>,
) -> OpenCollection {
    open_collection(move |params, principal| {
        let (events, definition_for, active) = (events.clone(), definition_for.clone(), active.clone());
        async move {
            let Some(run_id) = params.run_id.clone().filter(|run_id| !run_id.is_empty()) else {
                return active.ok_or_else(unsupported)?(params, principal).await;
            };
            let no_run = || OrreryError::new(ErrorCode::RunNotFound, "Run is unavailable");
            let first_event = first(&*events, &run_id).await?.ok_or_else(no_run)?;
            let OrreryEventPayload::RunCreated(created) = &first_event.payload else {
                return Err(no_run());
            };
            if !workflow_allowed(&principal.scope, &created.workflow_id) {
                return Err(no_workflow());
            }
            let differs = |wanted: &Option<String>, pinned: &str| {
                wanted
                    .as_ref()
                    .is_some_and(|wanted| !wanted.is_empty() && wanted != pinned)
            };
            if differs(&params.workflow_id, &created.workflow_id)
                || differs(&params.workflow_version, &created.workflow_version)
            {
                return Err(version_not_found("Selection differs from the run's pinned workflow"));
            }
            let (id, version) = (created.workflow_id.clone(), created.workflow_version.clone());
            let definition = definition_for(id, version, created.workflow_stored).await?;
            let provenance = created.provenance.as_ref();
            let pinned = provenance.map_or(&created.workflow_version, |provenance| &provenance.workflow.revision);
            let first_id = first_event.id.clone();
            let revision = format!("{first_id}:{pinned}");
            let rows = listed_rows(workflow_rows(&definition));
            Ok(OperatorSnapshot::new(revision.clone(), rows, move || {
                let (events, run_id) = (events.clone(), run_id.clone());
                let (first_id, revision) = (first_id.clone(), revision.clone());
                async move {
                    let current = first(&*events, &run_id).await?;
                    let same = current.is_some_and(|current| current.id == first_id);
                    Ok(if same { revision } else { "changed".to_owned() })
                }
            }))
        }
    })
}
