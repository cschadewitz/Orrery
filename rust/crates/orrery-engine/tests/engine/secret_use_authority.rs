//! A run's session gets a secret only while the owner of the run has a credential that grants it (#336):
//! the decision of the credentials, asked by a real run. From the last case of
//! packages/daemon/test/secret-use-authority-336.test.ts; the decisions themselves are tested in orrery-auth.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::engine::EngineSource;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName};
use orrery_auth::secret_use::{CredentialAuthority, secret_use_authority};
use orrery_base::{Json, Result, json, system_clock};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, SecretUse};
use orrery_guards::secrets::secret_host_binding;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::{HostSpec, LocalHost, RunState, RunStatus};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl, SessionFactory, SessionOrigin};
use orrery_testkit::{FakeSession, local};
use pretty_assertions::assert_eq;

use crate::sessions::{agents_with_secrets, end_turn};
use crate::support::{Engine, starting, workflow};

const VALUE: &str = "ghp_value-that-must-not-be-audited-0123";

const SINGLE: &str = r#"
id: single
name: Single
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: { role: coder }, prompt: "do it" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

/// The host that every step here runs on.
fn binding() -> String {
    let here: HostSpec = LocalHost::new("local".to_owned()).into();
    secret_host_binding(&here)
}

/// Does what `open_acp_session` does: asks for the use, and only then reads the value on the host.
#[derive(Default)]
struct Reading(Rc<RefCell<Vec<&'static str>>>);

#[async_trait(?Send)]
impl SessionFactory for Reading {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let authorize = options.authorize_secret_use.expect("a use check");
        authorize(vec![SecretUse {
            secret: "token".to_owned(),
            provider: "env".to_owned(),
            host_id: options.host.id().to_owned(),
            host_binding: binding(),
            agent_id: options.agent.id.clone(),
            purpose: None,
            destination: None,
            source_binding: None,
        }])
        .await?;
        self.0.borrow_mut().push("token");
        options.on_secret_values.expect("a redactor")(&[VALUE.to_owned()]);
        let mut session = FakeSession::new("sess_1", &options.agent.id);
        session.cwd = options.cwd;
        session.on_prompt = Some(Box::new(|_, _| Box::pin(async { end_turn() })));
        Ok(Rc::new(session))
    }
}

struct Lab {
    engine: Engine,
    ownership: OwnershipStore,
    credentials: Rc<CredentialStore>,
    audit: Rc<MemoryAuditSink>,
    read: Rc<RefCell<Vec<&'static str>>>,
}

fn setup() -> Lab {
    let reading = Reading::default();
    let read = reading.0.clone();
    let engine = Engine::with([workflow(SINGLE)], |options| {
        options.agents = agents_with_secrets(
            json!([{
                "id": "claude",
                "command": "unused",
                "roles": ["coder"],
                "env": { "TOKEN": { "secret": "token" } },
            }]),
            json!({ "token": { "host": "local", "provider": "env", "name": "ORRERY_TOKEN" } }),
        );
        options.session_factory = Rc::new(reading);
    });
    let credentials = Rc::new(CredentialStore::with(None, system_clock()).unwrap());
    let ownership = OwnershipStore::in_memory();
    let audit = Rc::new(MemoryAuditSink::default());
    let control: Rc<dyn OrchestratorControl> = engine.orchestrator.clone();
    let authority = CredentialAuthority::new(EngineSource::new(control), ownership.clone(), credentials.clone());
    let check = secret_use_authority(authority, Some(audit.clone()));
    engine.orchestrator.secret_use.set(Some(check));
    Lab {
        engine,
        ownership,
        credentials,
        audit,
        read,
    }
}

impl Lab {
    /// A run of `owner`, to its end.
    async fn run_of(&self, owner: Option<&str>) -> RunState {
        let orchestrator = &self.engine.orchestrator;
        let run_id = orchestrator.start_run(starting("single", json!({})), None).await;
        let run_id = run_id.unwrap();
        if let Some(owner) = owner {
            self.ownership.record(&run_id, owner).unwrap();
        }
        orchestrator.run(&run_id).await.unwrap()
    }

    /// Gives `ci-bot` a credential that grants the secret on this host.
    async fn grant(&self) -> Issued {
        let mut permissions = PresetName::Client.permissions();
        permissions.push(Permission::SecretsUse);
        let secrets = json!([{ "secret": "token", "provider": "env", "host": "local", "binding": binding() }]);
        let options = IssueOptions {
            principal: "ci-bot".to_owned(),
            permissions: Some(permissions),
            scope: Some(PresetName::Client.scope()),
            secrets: Some(from_value(secrets).unwrap()),
            ..IssueOptions::default()
        };
        self.credentials.issue(options).await.unwrap()
    }

    /// Of which run each decision was, and what it was.
    fn decided(&self) -> Vec<Json> {
        let records = self.audit.records.borrow();
        let audited = to_value(&*records);
        assert!(!stringify(&audited).contains(VALUE));
        let records = audited.as_array().unwrap().iter();
        records
            .map(|record| json!([record["target"]["runId"], record["outcome"]]))
            .collect()
    }
}

#[test]
fn a_session_open_asks_before_the_host_reads_anything_and_no_value_is_audited() {
    local(async {
        let lab = setup();
        let client = IssueOptions {
            principal: "ci-bot".to_owned(),
            preset: Some(PresetName::Client),
            ..IssueOptions::default()
        };
        lab.credentials.issue(client).await.unwrap();
        let denied = lab.run_of(Some("ci-bot")).await.run;
        assert_eq!(denied.status, RunStatus::Failed);
        assert!(lab.read.borrow().is_empty());

        lab.grant().await;
        let allowed = lab.run_of(Some("ci-bot")).await.run;
        assert_eq!(allowed.status, RunStatus::Completed, "{:?}", allowed.error);
        assert_eq!(*lab.read.borrow(), ["token"]);
        assert_eq!(
            lab.decided(),
            [json!([denied.id, "denied"]), json!([allowed.id, "succeeded"])]
        );
    });
}

#[test]
fn a_grant_that_ended_or_is_of_somebody_else_opens_no_session() {
    local(async {
        let lab = setup();
        let issued = lab.grant().await;
        let unowned = lab.run_of(None).await.run;
        let other = lab.run_of(Some("somebody-else")).await.run;
        lab.credentials.revoke(&issued.credential.id).await.unwrap();
        let revoked = lab.run_of(Some("ci-bot")).await.run;
        for run in [&unowned, &other, &revoked] {
            assert_eq!(run.status, RunStatus::Failed);
            let error = stringify(&to_value(&run.error));
            assert!(
                error.contains("use of secret 'token' on host 'local' is not granted to this run"),
                "{error}"
            );
        }
        assert!(lab.read.borrow().is_empty());
        let denied = [&unowned, &other, &revoked].map(|run| json!([run.id, "denied"]));
        assert_eq!(lab.decided(), denied);
    });
}
