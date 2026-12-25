//! Plan signal extractors that plugins added.

use std::rc::Rc;

use orrery_base::{Json, LocalBoxFuture, Result, json};
use orrery_core::plan::PlanSignals;
use orrery_js::json::{stringify, to_value};
use orrery_model::{Artifact, DECISION_INPUT_SCHEMA, DEPENDENCY_REF_SCHEMA, RISK_INPUT_SCHEMA};
use orrery_schema::Schema;
use serde::de::DeserializeOwned;

use super::client::PluginHost;

/// The plan service's `SignalExtractor`, which is a crate above this one.
pub type PluginSignalExtractor = Rc<dyn Fn(&Artifact) -> LocalBoxFuture<'static, Result<Option<PlanSignals>>>>;

/// Extractor `extractor` of the plugin host. One that throws, or whose host has ended, is an error.
pub fn signal_extractor(host: &PluginHost, extractor: u64) -> PluginSignalExtractor {
    let host = host.clone();
    Rc::new(move |artifact| {
        let params = json!({ "extractor": extractor, "artifact": to_value(artifact) });
        let answer = host.call("signals.extract", params, None);
        Box::pin(async move {
            Ok(match answer.await? {
                None | Some(Json::Null) => None,
                Some(found) => Some(read_signals(&found)),
            })
        })
    })
}

/// The signals that can be read. Each of the others becomes an issue, as it does in the plan service.
fn read_signals(found: &Json) -> PlanSignals {
    let mut issues = Vec::new();
    let risks = read_list(found, "risks", &RISK_INPUT_SCHEMA, &mut issues);
    let decisions = read_list(found, "decisions", &DECISION_INPUT_SCHEMA, &mut issues);
    let dependencies = read_list(found, "dependencies", &DEPENDENCY_REF_SCHEMA, &mut issues);
    match found.get("issues") {
        None | Some(Json::Null) => {}
        Some(Json::Array(own)) => issues.extend(own.iter().map(|issue| match issue {
            Json::String(issue) => issue.clone(),
            other => stringify(other),
        })),
        Some(_) => issues.push("issues: not a list".to_owned()),
    }
    PlanSignals {
        risks,
        decisions,
        dependencies,
        issues,
    }
}

fn read_list<T: DeserializeOwned>(found: &Json, list: &str, schema: &Schema, issues: &mut Vec<String>) -> Vec<T> {
    let entries = match found.get(list) {
        None | Some(Json::Null) => return Vec::new(),
        Some(Json::Array(entries)) => entries,
        Some(_) => {
            issues.push(format!("{list}: not a list"));
            return Vec::new();
        }
    };
    let mut read = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        match schema.read(entry) {
            Ok(entry) => read.push(entry),
            Err(error) => {
                let problems = error.issues.iter();
                let problems = problems.map(|issue| format!("{}: {}", issue.dotted(), issue.message));
                issues.push(format!("{list}[{index}]: {}", problems.collect::<Vec<_>>().join("; ")));
            }
        }
    }
    read
}
