//! Issuing a credential whose scope names its plans (#366): the second half of
//! packages/daemon/test/plan-scope-366.test.ts. What such a credential may do is orrery-server's test.

use std::path::Path;

use orrery_auth::credentials::{CredentialError, CredentialStore, Expiry, IssueOptions};
use orrery_auth::principal::{Grant, PresetName, PrincipalKind, RunScope};
use orrery_auth::{Permission, Principal, ResourceScope, holds};
use orrery_js::json::{json, parse_slice, to_value};
use pretty_assertions::assert_eq;
use serde::Deserialize;

use crate::support::run;

const PLAN_GRANTS: [Permission; 2] = [Permission::PlanRead, Permission::PlanWrite];

/// Every workflow, these runs, and only the plan `sso`.
fn sso_only(runs: RunScope) -> ResourceScope {
    ResourceScope {
        plans: Some(Grant::Only(vec!["sso".to_owned()])),
        ..every_plan(runs)
    }
}

fn every_plan(runs: RunScope) -> ResourceScope {
    ResourceScope {
        workflows: Grant::All,
        runs,
        plans: None,
    }
}

fn to(principal: &str, permissions: Vec<Permission>, scope: ResourceScope) -> IssueOptions {
    IssueOptions {
        principal: principal.to_owned(),
        permissions: Some(permissions),
        scope: Some(scope),
        ..IssueOptions::default()
    }
}

/// The credential record as every reader before #366 parsed it, copied here so the rollback
/// check does not move with the current schema: a scope of `workflows` and `runs` only, and
/// fields it does not name dropped.
#[derive(Deserialize)]
struct PreviousFile {
    version: i64,
    credentials: Vec<PreviousRecord>,
}

#[derive(Deserialize)]
struct PreviousRecord {
    id: String,
    principal: String,
    permissions: Vec<String>,
    scope: PreviousScope,
}

#[derive(Debug, PartialEq, Deserialize)]
struct PreviousScope {
    workflows: PreviousWorkflows,
    runs: PreviousRuns,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum PreviousRuns {
    All,
    Owned,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(untagged)]
enum PreviousWorkflows {
    Every(String),
    Named(Vec<String>),
}

impl PreviousFile {
    fn read(file: &Path) -> Self {
        let text = std::fs::read(file).unwrap();
        let read: PreviousFile = orrery_js::json::from_value(parse_slice(&text).unwrap()).unwrap();
        assert_eq!(read.version, 1);
        read
    }

    fn credential(&self, id: &str) -> &PreviousRecord {
        self.credentials.iter().find(|record| record.id == id).unwrap()
    }
}

impl PreviousRecord {
    fn permissions(&self) -> Vec<&str> {
        self.permissions.iter().map(String::as_str).collect()
    }

    /// Who the reader takes the credential's holder to be.
    fn principal(&self) -> Principal {
        let runs = match self.scope.runs {
            PreviousRuns::All => RunScope::All,
            PreviousRuns::Owned => RunScope::Owned,
        };
        Principal {
            id: self.principal.clone(),
            kind: PrincipalKind::Credential,
            credential_id: Some(format!("cred-{}", self.principal)),
            permissions: self
                .permissions
                .iter()
                .map(|name| Permission::parse(name).unwrap())
                .collect(),
            scope: every_plan(runs),
            secrets: None,
            capabilities: None,
            disclosures: None,
            feedback_secrets: None,
            expires_at: None,
            device: None,
            mobile_permissions: None,
        }
    }
}

#[test]
fn grants_the_plan_permissions_to_a_scope_that_names_its_plans_and_nothing_else_workspace_wide() {
    run(async {
        let store = CredentialStore::in_memory().unwrap();
        let mut permissions = PresetName::Client.permissions();
        permissions.extend(PLAN_GRANTS);
        let issued = store
            .issue(to("bot", permissions, sso_only(RunScope::Owned)))
            .await
            .unwrap();
        let scope = json!({ "workflows": "*", "runs": "owned", "plans": ["sso"] });
        assert_eq!(to_value(&issued.credential.scope), scope);

        let refused = async |permissions: Vec<Permission>, scope: ResourceScope| {
            let refusal = store.issue(to("bot", permissions, scope)).await.unwrap_err();
            refusal.downcast_ref::<CredentialError>().unwrap().0.clone()
        };
        refused(vec![Permission::PlanRead], every_plan(RunScope::Owned)).await;
        let wide = vec![Permission::PlanRead, Permission::ConfigRead];
        let refusal = refused(wide, sso_only(RunScope::All)).await;
        assert!(refusal.contains("config.read"), "{refusal}");
    });
}

#[test]
fn is_read_by_a_daemon_from_before_366_as_holding_no_plan_grant_and_other_credentials_survive() {
    run(async {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("credentials.json");
        let store = CredentialStore::open(&file).unwrap();
        let viewer = IssueOptions {
            principal: "viewer".to_owned(),
            preset: Some(PresetName::Viewer),
            ..IssueOptions::default()
        };
        let plain = store.issue(viewer).await.unwrap();
        let mut permissions = vec![Permission::RunsRead, Permission::WorkflowsRead];
        permissions.extend(PLAN_GRANTS);
        let scoped = store
            .issue(to("lead", permissions, sso_only(RunScope::All)))
            .await
            .unwrap();
        // This reader: the plan grants, for the plan scope.
        let now = store.authenticate(&scoped.token).unwrap();
        let mut held: Vec<&str> = now.permissions.iter().map(|p| p.as_str()).collect();
        held.sort_unstable();
        assert_eq!(held, ["plan.read", "plan.write", "runs.read", "workflows.read"]);
        assert!(!holds(&now, Permission::PlanRead));

        // The previous reader: the same file parses, the plan list is gone, and so are the grants.
        let previous = PreviousFile::read(&file);
        let lead = previous.credential(&scoped.credential.id);
        let everything = PreviousScope {
            workflows: PreviousWorkflows::Every("*".to_owned()),
            runs: PreviousRuns::All,
        };
        assert_eq!(lead.scope, everything);
        let mut kept = lead.permissions();
        kept.sort_unstable();
        assert_eq!(kept, ["runs.read", "workflows.read"]);
        let as_read = lead.principal();
        assert!(!holds(&as_read, Permission::PlanRead));
        assert!(!holds(&as_read, Permission::PlanWrite));
        // Existing credentials are untouched.
        let viewer = PresetName::Viewer.permissions();
        let viewer: Vec<&str> = viewer.iter().map(|p| p.as_str()).collect();
        assert_eq!(previous.credential(&plain.credential.id).permissions(), viewer);

        // A rotation keeps the grants, still stored apart.
        let rotated = store.rotate(&scoped.credential.id, Expiry::default()).await.unwrap();
        let after = store.authenticate(&rotated.token).unwrap();
        assert!(after.permissions.contains(&Permission::PlanWrite));
        let reread = PreviousFile::read(&file);
        let rotated = reread.credential(&rotated.credential.id).permissions();
        assert!(!rotated.contains(&"plan.read"), "{rotated:?}");
    });
}
