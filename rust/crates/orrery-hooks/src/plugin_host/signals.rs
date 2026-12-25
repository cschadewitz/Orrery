//! Plan signal extractors that plugins added. The plan asks them in the middle of taking in an artifact,
//! so the daemon's thread waits for the answer.

use std::rc::Rc;

use orrery_base::{Json, Logger, json};
use orrery_core::plan::{PlanSignals, SignalArtifact, SignalExtractor};
use orrery_js::json::{stringify, to_value};
use orrery_model::{DECISION_INPUT_SCHEMA, DEPENDENCY_REF_SCHEMA, RISK_INPUT_SCHEMA};
use orrery_schema::Schema;
use serde::de::DeserializeOwned;

use super::client::PluginHost;

/// Extractor `extractor` of the plugin host.
///
/// In the TypeScript an extractor that throws fails the step whose artifact it was given. A
/// [`SignalExtractor`] cannot fail, so the error becomes an issue of the artifact, which the run records
/// as a rejected signal, and is logged. Nothing of it is taken into the plan.
pub fn signal_extractor(host: &PluginHost, extractor: u64, logger: Rc<dyn Logger>) -> SignalExtractor {
    let host = host.clone();
    Rc::new(move |artifact| {
        let SignalArtifact { kind, name, data } = artifact;
        let artifact = json!({ "kind": kind, "name": name, "data": to_value(data) });
        match host.call_sync(
            "signals.extract",
            json!({ "extractor": extractor, "artifact": artifact }),
        ) {
            Ok(None | Some(Json::Null)) => None,
            Ok(Some(found)) => Some(read_signals(&found)),
            Err(error) => {
                let message = error.message();
                logger.error(
                    "a plugin's signal extractor failed",
                    json!({ "kind": kind, "name": name, "error": message }),
                );
                Some(PlanSignals {
                    issues: vec![format!("a plugin's signal extractor failed: {message}")],
                    ..PlanSignals::default()
                })
            }
        }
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
