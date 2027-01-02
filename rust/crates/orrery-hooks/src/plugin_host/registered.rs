//! What the plugins registered, as the host's answer to `start` says it, in the order they did.

use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, OrreryError, Result};
use orrery_core::workflow::read_workflow;
use orrery_js::json::from_value;
use orrery_model::{AgentSpec, CapabilitiesConfig, HostSpec, PromptTemplate, SecretsConfig, WorkflowDefinition};
use orrery_schema::Parse;
use serde::Deserialize;

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Registered {
    /// Every node type the plugins registered or replaced, a changed built-in too, in registry order.
    pub executors: Vec<RegisteredExecutor>,
    templates: Vec<Json>,
    workflows: Vec<Json>,
    pub agents: RegisteredAgents,
    pub human_input: Option<RegisteredHumanInput>,
    pub workspace_provider: Option<RegisteredWorkspaceProvider>,
    /// How many: their ids count from 0.
    pub signal_extractors: u64,
    pub lifecycle: Vec<RegisteredLifecycle>,
    /// Something a plugin registered lives only as long as the host, so the generations admitted with it
    /// do too.
    pub bootstrap_bound: bool,
    /// Something a plugin registered cannot be made again from a record.
    pub unsupported_restoration: bool,
    pub plugin_restoration: Option<Vec<Json>>,
    /// The digest of the plugins' entry modules and what they supply. Absent when one has no local file.
    pub runtime_fingerprint: Option<String>,
}

impl Registered {
    pub fn read(answer: Option<Json>) -> Result<Registered> {
        from_value(answer.unwrap_or_default()).map_err(OrreryError::foreign)
    }

    pub fn templates(&self) -> Result<Vec<PromptTemplate>> {
        checked("template", &self.templates)
    }

    pub fn workflows(&self) -> Result<Vec<WorkflowDefinition>> {
        let read = |raw| read_workflow(raw, &named("workflow", raw));
        self.workflows.iter().map(read).collect()
    }
}

/// What a plugin registered, through the schema that a configuration's goes through: a plugin writes an
/// object by hand, and may leave out every field that has a default.
fn checked<T: Parse>(kind: &str, registered: &[Json]) -> Result<Vec<T>> {
    let read = |raw| {
        T::parse(raw).map_err(|error| {
            OrreryError::new(ErrorCode::ConfigInvalid, format!("{}: {error}", named(kind, raw)))
                .with_cause(OrreryError::foreign(error))
        })
    };
    registered.iter().map(read).collect()
}

fn named(kind: &str, raw: &Json) -> String {
    match raw["id"].as_str() {
        Some(id) => format!("{kind} '{id}' of a plugin"),
        None => format!("a {kind} of a plugin"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RegisteredExecutor {
    /// Names it in calls to the host.
    pub executor: u64,
    #[serde(rename = "type")]
    pub node_type: String,
    pub validates: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredAgents {
    /// New, replaced or changed in place.
    pub hosts: Vec<RegisteredHost>,
    agents: Vec<Json>,
    pub roles: IndexMap<String, String>,
    pub capabilities: Option<RegisteredCapabilities>,
    pub secrets: Option<SecretsConfig>,
}

impl RegisteredAgents {
    pub fn agents(&self) -> Result<Vec<AgentSpec>> {
        checked("agent", &self.agents)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredHost {
    pub id: String,
    pub spec: HostSpec,
    pub exec_status: bool,
    pub delivers_secrets: bool,
    /// Orrery's own class, if it is of one.
    pub own: Option<OwnHost>,
    /// That the host reads and writes bound to a file's identity.
    pub bound: Option<BoundBy>,
    /// That it checks on the remote host itself what a path reaches.
    pub remote_owned: Option<RegisteredRemoteOwned>,
    /// That it reads the files of a run's workspace (#2539).
    pub workspace: Option<RegisteredWorkspace>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OwnHost {
    /// `LocalHost`.
    Local,
    /// `SshHost`.
    Ssh,
}

/// Whose functions for files a host has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoundBy {
    /// Orrery's own functions, untouched.
    Orrery,
    /// What a plugin made of them, or its own.
    Plugin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct RegisteredRemoteOwned {
    /// With all three methods that keep to a file's identity.
    pub bound: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct RegisteredWorkspace {
    pub by: BoundBy,
    /// With what a list of files asks (#2544).
    pub look: bool,
    pub changes: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredCapabilities {
    pub catalog: CapabilitiesConfig,
    pub base_dir: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredHumanInput {
    pub records_answer: bool,
}

/// The provider's name, and which of the optional methods it has.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredWorkspaceProvider {
    pub name: String,
    pub check_ref: bool,
    pub fork_workspace: bool,
    pub validate: bool,
    pub release: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum RegisteredLifecycle {
    On {
        registration: u64,
        event: String,
    },
    Gate {
        registration: u64,
        event: String,
        id: Option<String>,
        #[serde(default)]
        retain_reason: bool,
    },
}

#[cfg(test)]
mod tests {
    use orrery_base::json;

    use super::*;

    #[test]
    fn reads_what_the_host_reports_and_refuses_what_makes_no_sense() {
        let mut report = json!({
            "executors": [{ "executor": 1, "type": "custom:echo", "validates": true }],
            "templates": [], "workflows": [],
            "agents": { "hosts": [], "agents": [], "roles": { "planner": "a" } },
            "humanInput": { "recordsAnswer": false },
            "signalExtractors": 1,
            "lifecycle": [
                { "registration": 1, "kind": "on", "event": "run.finished" },
                { "registration": 2, "kind": "gate", "event": "step.pre", "id": "freeze", "retainReason": true },
            ],
            "bootstrapBound": true, "unsupportedRestoration": true, "runtimeFingerprint": "ab",
        });
        let registered = Registered::read(Some(report.clone())).unwrap();
        assert_eq!(registered.executors[0].node_type, "custom:echo");
        assert_eq!(registered.agents.roles["planner"], "a");
        let gate = RegisteredLifecycle::Gate {
            registration: 2,
            event: "step.pre".to_owned(),
            id: Some("freeze".to_owned()),
            retain_reason: true,
        };
        assert_eq!(registered.lifecycle[1], gate);
        report["bootstrapBound"] = Json::Null;
        assert!(Registered::read(Some(report)).is_err());
        assert!(Registered::read(None).is_err());
    }
}
