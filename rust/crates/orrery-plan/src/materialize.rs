//! Program-level custom nodes: the "level above" the SDLC loop.
//!
//! - `custom:materialize-work-items`: turn a `decomposition` artifact into WorkItem records and publish them as
//!   vars.
//!
//! Dispatching them is *not* a custom node: the program workflow fans out over `vars.leafWorkItems` with a
//! plain `parallel` node whose `forEach` carries the item key, its `dependsOn` and its `workItemId`. One
//! fan-out engine, one join, and the work-item status falls out of the child-run events the container already
//! records (see work_items.rs).
//!
//! This node is a `custom:*` node on purpose: it shows how a plugin extends the node vocabulary without
//! touching the core schema.
//!
//! It is the *request-scoped* original. The plan-aware successors (`custom:plan-register`,
//! `custom:plan-dispatch`, ...) in executors/ track dependencies, risks and decisions across requests; the
//! shipped `workflows/program.yaml` uses those.

use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{ErrorCode, Result};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_js::json::{json, to_value};
use orrery_model::planning::{DependencyTargetKind, parse_dependency_ref};
use orrery_model::{Decomposition, NodeDef, RequestStatus, WorkItem};
use orrery_run::model::NodeValidation;
use orrery_run::step::{NodeExecutor, StepContext, StepOutcome};
use orrery_schema::Parse as _;

use crate::executors::{artifact_named_or_of_kind, completed, issue_lines, set_vars};
use crate::generated::MaterializeWorkItemsNode;
use crate::node_validation::{invalid_node, parse_node, validate_node};
use crate::service::new_work_item;

pub struct MaterializeWorkItemsExecutor;

fn invalid_artifact(message: String) -> StepOutcome {
    StepOutcome::failed(ErrorCode::ArtifactInvalid, message).with_details(json!({}))
}

#[async_trait(?Send)]
impl NodeExecutor for MaterializeWorkItemsExecutor {
    fn node_type(&self) -> &str {
        MaterializeWorkItemsNode::TYPE
    }

    fn validate(&self, node: &NodeDef) -> Option<NodeValidation> {
        Some(validate_node::<MaterializeWorkItemsNode>(node))
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let ctx = &*ctx;
        let node: MaterializeWorkItemsNode = match parse_node(ctx.node()) {
            Ok(node) => node,
            Err(issues) => return Ok(invalid_node(ctx, &issues)),
        };
        let source = artifact_named_or_of_kind(ctx, &node.artifact, &node.artifact).await?;
        let parsed = match Decomposition::parse(&to_value(&source.artifact.data)) {
            Ok(parsed) => parsed,
            Err(error) => {
                let message = format!("decomposition artifact is not valid: {}", issue_lines(&error));
                return Ok(invalid_artifact(message));
            }
        };
        let request = ctx.run().request().await?;
        let request_id = request.as_ref().map_or(&ctx.run().id, |request| &request.id).clone();
        let now = ctx.clock().iso_now();
        let mut by_slug: IndexMap<String, WorkItem> = IndexMap::new();
        for item in &parsed.items {
            let id = new_id_at(IdPrefix::WorkItem, ctx.clock().now().try_into().unwrap_or(0));
            let work_item = new_work_item(item, id, item.slug.clone(), &request_id, &now);
            by_slug.insert(item.slug.clone(), work_item);
        }
        for item in &parsed.items {
            let parent = item.parent.as_ref().and_then(|parent| by_slug.get(parent));
            if let Some(parent_id) = parent.map(|parent| parent.id.clone())
                && let Some(work_item) = by_slug.get_mut(&item.slug)
            {
                work_item.parent_id = Some(parent_id);
            }
            for dependency in &item.depends_on {
                let reference = match parse_dependency_ref(dependency) {
                    Ok(reference) => reference,
                    Err(error) => {
                        let message = format!("work item '{}': {}", item.slug, error.message());
                        return Ok(invalid_artifact(message));
                    }
                };
                if reference.target_kind == DependencyTargetKind::WorkItem && !by_slug.contains_key(&reference.key) {
                    let message = format!("work item '{}' depends on unknown '{}'", item.slug, reference.key);
                    return Ok(invalid_artifact(message));
                }
            }
        }
        let work_items: Vec<WorkItem> = by_slug.into_values().collect();
        ctx.stores().work_items.put_many(work_items.clone()).await?;
        if let Some(mut request) = request {
            request.status = RequestStatus::InProgress;
            request.updated_at = now;
            ctx.stores().requests.put(request).await?;
        }
        // Only leaves are dispatched: an epic/feature is done when its children are. Published as a var so the
        // fan-out stays plain YAML (`forEach.items: vars.leafWorkItems`).
        let parents: HashSet<&String> = work_items.iter().filter_map(|item| item.parent_id.as_ref()).collect();
        let leaves: Vec<&WorkItem> = work_items.iter().filter(|item| !parents.contains(&item.id)).collect();
        set_vars(
            ctx,
            json!({ "workItems": to_value(&work_items), "leafWorkItems": to_value(&leaves) }),
        )
        .await?;
        let slugs: Vec<&str> = work_items.iter().map(|item| item.slug.as_str()).collect();
        Ok(completed(json!({
            "count": work_items.len(),
            "leaves": leaves.len(),
            "slugs": slugs,
        })))
    }
}
