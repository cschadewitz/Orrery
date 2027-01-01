//! Load workflow definitions from YAML/JSON text or files.

use std::sync::Arc;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, OrreryError, Result, node_path};
use orrery_js::json::{self, Value};
use orrery_model::{WORKFLOW_DEFINITION_SCHEMA, WorkflowDefinition};
use serde_json::json;

use super::validate::{ValidationContext, validate_workflow};
use crate::util::fs::read_text;
use crate::util::glob::expand_patterns;
use crate::util::yaml;

/// A workflow file's text as the document [`parse_workflow`] reads, before the schema: JSON for a
/// `.json` source, YAML otherwise. `WORKFLOW_INVALID` when it does not parse.
pub fn parse_workflow_document(text: &str, source_name: &str) -> Result<Value> {
    let parsed = if source_name.ends_with(".json") {
        json::parse(text).map_err(OrreryError::foreign)
    } else {
        yaml::parse(text)
    };
    parsed.map_err(|error| {
        let message = format!("cannot parse {source_name}: {}", error.message());
        OrreryError::new(ErrorCode::WorkflowInvalid, message)
            .with_details(json!({}))
            .with_cause(error)
    })
}

/// `source_name` is only for messages, `<inline>` where there is no file.
pub fn parse_workflow(text: &str, source_name: &str) -> Result<WorkflowDefinition> {
    read_workflow(&parse_workflow_document(text, source_name)?, source_name)
}

/// A workflow that is a document already. `source_name` is only for messages.
pub fn read_workflow(raw: &Value, source_name: &str) -> Result<WorkflowDefinition> {
    WORKFLOW_DEFINITION_SCHEMA.read(raw).map_err(|error| {
        let issues = error.issues.iter().map(|issue| {
            let path: Vec<String> = issue.path.iter().map(ToString::to_string).collect();
            json!({ "path": path.join("."), "message": issue.message })
        });
        let message = format!("{source_name} does not match the workflow schema");
        OrreryError::new(ErrorCode::WorkflowInvalid, message)
            .with_details(json!({ "issues": issues.collect::<Vec<_>>() }))
    })
}

pub fn load_workflow_file(file: &str, context: &ValidationContext<'_>) -> Result<WorkflowDefinition> {
    let definition = parse_workflow(&read_text(file)?, node_path::basename(file))?;
    let result = validate_workflow(&definition, context);
    if result.ok {
        return Ok(definition);
    }
    Err(
        OrreryError::new(ErrorCode::WorkflowInvalid, format!("{file} failed validation"))
            .with_details(json!({ "errors": result.errors, "warnings": result.warnings })),
    )
}

/// Load every workflow matched by `patterns` (relative ones resolved against `base_dir`) into a
/// registry.
pub fn load_workflows(patterns: &[String], base_dir: &str) -> Result<WorkflowRegistry> {
    let mut registry = WorkflowRegistry::default();
    for file in expand_patterns(patterns, base_dir)? {
        registry.register(parse_workflow(&read_text(&file)?, &file)?);
    }
    Ok(registry)
}

/// The definitions of one configuration, by id.
#[derive(Clone, Debug, Default)]
pub struct WorkflowRegistry {
    definitions: IndexMap<String, Arc<WorkflowDefinition>>,
}

impl WorkflowRegistry {
    pub fn register(&mut self, definition: impl Into<Arc<WorkflowDefinition>>) -> &mut Self {
        let definition = definition.into();
        self.definitions.insert(definition.id.clone(), definition);
        self
    }

    pub fn has(&self, id: &str) -> bool {
        self.definitions.contains_key(id)
    }

    pub fn get(&self, id: &str) -> Result<&Arc<WorkflowDefinition>> {
        self.definitions.get(id).ok_or_else(|| {
            let known: Vec<&String> = self.definitions.keys().collect();
            OrreryError::new(ErrorCode::WorkflowNotFound, format!("workflow '{id}' not registered"))
                .with_details(json!({ "known": known }))
        })
    }

    pub fn list(&self) -> impl ExactSizeIterator<Item = &Arc<WorkflowDefinition>> {
        self.definitions.values()
    }
}
