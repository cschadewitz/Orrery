//! The server-verified use decision for secret references (#336, part B): a run may receive a
//! value only while the principal that owns its root holds a current credential with
//! `secrets.use` and a grant naming that secret on the host it is bound to.
//!
//! `packages/daemon/test/secret-use-authority-336.test.ts`, whose last case asks at a session that a real
//! orchestrator opens, and what a hook may use (#1950), which `secret_use.rs` decides too.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::EngineSource;
use orrery_auth::audit::{AuditSink, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, Expiry, IssueOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{
    Grant, Permission, PresetName, Principal, ResourceScope, RunScope, SecretGrant, local_principal,
};
use orrery_auth::secret_use::{
    CredentialAuthority, HookSecretUseOptions, SecretUseCheck, hook_secret_use_authority, loopback_secret_use,
    secret_use_authority,
};
use orrery_base::{FakeClock, Json, OrreryError, Promise, Result, json, system_clock};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentRegistry, AgentRegistryConfig, AgentSession, OpenSessionOptions, SecretUse, TurnResult,
};
use orrery_core::config::parse_orrery_config;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{WorkflowRegistry, parse_workflow};
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_guards::secrets::secret_host_binding;
use orrery_hooks::hook_runner::secret_env::HookSecretUse;
use orrery_js::date;
use orrery_js::json::{from_value, stringify};
use orrery_model::{HOST_SPEC_SCHEMA, HostSpec, LocalHost, RunStatus};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::memory_stores;
use orrery_testkit::FakeSession;
use pretty_assertions::{assert_eq, assert_ne};

use crate::support::{TokenMode, Told, ci_bot, reasons, records, refusal, run};

/// `secretHostBinding({ id: "local", type: "local" })`, as the TypeScript writes it into a grant.
const LOCAL_BINDING: &str = "h1:0eb5664cd3e70bf0c10f0eaf3cdb76e1";

/// `use(secret, hostId, hostBinding)`: what a session open asks about, with the binding of now.
fn on(secret: &str, host_id: &str, host_binding: String) -> SecretUse {
    SecretUse {
        secret: secret.to_owned(),
        provider: "env".to_owned(),
        host_id: host_id.to_owned(),
        host_binding,
        agent_id: "claude".to_owned(),
        purpose: None,
        destination: None,
        source_binding: None,
    }
}

fn of(secret: &str) -> SecretUse {
    let here: HostSpec = LocalHost::new("local".to_owned()).into();
    on(secret, "local", secret_host_binding(&here))
}

fn granted(provider: &str, host: &str, binding: &str) -> SecretGrant {
    from_value(json!([{ "secret": "token", "provider": provider, "host": host, "binding": binding }])).unwrap()
}

/// `ci-bot`'s credential with `secrets.use` and this grant.
fn holding(secrets: SecretGrant) -> IssueOptions {
    IssueOptions {
        secrets: Some(secrets),
        ..ci_bot(Permission::SecretsUse)
    }
}

fn holding_token() -> IssueOptions {
    holding(granted("env", "local", LOCAL_BINDING))
}

fn unauthorized(secret: &str, host_id: &str) -> Json {
    json!({
        "code": "CONFIG_INVALID",
        "message": format!("use of secret '{secret}' on host '{host_id}' is not granted to this run"),
        "details": { "secret": secret, "hostId": host_id, "reason": "unauthorized" },
    })
}

struct Fixture {
    mode: TokenMode,
    clock: FakeClock,
    check: SecretUseCheck,
}

impl Fixture {
    fn new() -> Self {
        let clock = FakeClock::at(date::parse("2026-11-22T12:00:00Z").unwrap());
        let mode = TokenMode::new("w", Rc::new(clock.clone()));
        let check = secret_use_authority(mode.authority.clone(), Some(mode.audit.clone()));
        Fixture { mode, clock, check }
    }

    /// `root` is this principal's.
    fn owned_by(principal: &str) -> Self {
        let f = Self::new();
        f.mode.ownership.record("root", principal).unwrap();
        f
    }

    async fn issue(&self, options: IssueOptions) -> String {
        self.mode.credentials.issue(options).await.unwrap().credential.id
    }

    async fn check(&self, run_id: &str, uses: &[SecretUse]) -> Result<()> {
        (self.check)(run_id.to_owned(), uses.to_vec()).await
    }
}

#[test]
fn lets_a_run_use_a_reference_its_owners_current_credential_grants_on_that_host() {
    run(async {
        let f = Fixture::owned_by("ci-bot");
        f.issue(holding_token()).await;
        f.check("root", &[of("token")]).await.unwrap();
        // A child run is judged by its root's owner.
        f.check("child", &[of("token")]).await.unwrap();
        let used = |run_id: &str| {
            json!({
                "event": "secret.use",
                "transport": "engine",
                "actor": { "principal": "ci-bot", "kind": "credential" },
                "target": { "runId": run_id, "secrets": "token" },
                "outcome": "succeeded",
            })
        };
        assert_eq!(records(&f.mode.audit), [used("root"), used("child")]);
    });
}

#[test]
fn refuses_a_reference_outside_the_grant_on_another_host_or_without_secrets_use() {
    run(async {
        let f = Fixture::owned_by("ci-bot");
        f.issue(holding_token()).await;
        assert_eq!(
            refusal(f.check("root", &[of("other")]).await),
            unauthorized("other", "local")
        );
        // The same id, rebound to another host: the grant does not follow it.
        let rebound = SecretUse {
            host_id: "build-box".to_owned(),
            ..of("token")
        };
        assert_eq!(
            refusal(f.check("root", &[rebound]).await),
            unauthorized("token", "build-box")
        );
        // The same host id pointed at another endpoint: the grant does not follow it either.
        let elsewhere = json!({
            "id": "local", "type": "ssh", "host": "elsewhere", "sshArgs": [], "sshBinary": "ssh",
            "remoteShell": "bash -lc", "connectTimeoutMs": 1,
        });
        let moved = secret_host_binding(&HOST_SPEC_SCHEMA.read(&elsewhere).unwrap());
        assert_ne!(moved, LOCAL_BINDING);
        assert_eq!(
            refusal(f.check("root", &[on("token", "local", moved)]).await),
            unauthorized("token", "local")
        );
        // One refused use refuses the open, and is audited once, with every secret it was about.
        assert_eq!(
            refusal(f.check("root", &[of("token"), of("other"), of("other")]).await),
            unauthorized("other", "local")
        );
        assert_eq!(f.mode.audit.records.borrow().len(), 4);
        assert_eq!(
            records(&f.mode.audit)[3],
            json!({
                "event": "secret.use",
                "transport": "engine",
                "actor": { "principal": "ci-bot", "kind": "credential" },
                "target": { "runId": "root", "secrets": "other,token" },
                "outcome": "denied",
                "code": "CONFIG_INVALID",
                "reason": "secret 'other' not granted",
            })
        );

        let g = Fixture::owned_by("viewer");
        g.issue(IssueOptions {
            principal: "viewer".to_owned(),
            preset: Some(PresetName::Client),
            secrets: Some(Grant::All),
            ..IssueOptions::default()
        })
        .await;
        assert_eq!(
            refusal(g.check("root", &[of("token")]).await),
            unauthorized("token", "local")
        );
    });
}

#[test]
fn needs_one_credential_that_covers_the_root_workflow_the_provider_the_host_and_the_reference() {
    run(async {
        let f = Fixture::owned_by("ci-bot");
        let only = |workflow: &str| {
            Some(ResourceScope {
                workflows: Grant::Only(vec![workflow.to_owned()]),
                runs: RunScope::Owned,
                plans: None,
            })
        };
        // Same principal: one credential is scoped to another workflow, another lacks the grant.
        f.issue(IssueOptions {
            scope: only("other"),
            ..holding(Grant::All)
        })
        .await;
        f.issue(ci_bot(Permission::SecretsUse)).await;
        assert_eq!(
            refusal(f.check("root", &[of("token")]).await),
            unauthorized("token", "local")
        );
        // A child of a run in scope is judged by the root's workflow, not its own inline id.
        f.issue(IssueOptions {
            scope: only("w"),
            ..holding(granted("file", "local", LOCAL_BINDING))
        })
        .await;
        // The reference was rebound to another provider: the grant does not follow it.
        assert_eq!(
            refusal(f.check("child", &[of("token")]).await),
            unauthorized("token", "local")
        );
        let from_file = SecretUse {
            provider: "file".to_owned(),
            ..of("token")
        };
        f.check("child", &[from_file]).await.unwrap();
    });
}

#[test]
fn refuses_an_owner_that_is_recorded_but_not_durable() {
    run(async {
        let audit: Rc<MemoryAuditSink> = Rc::default();
        let pending = Told {
            verified: false,
            ..Told::owned_by("ci-bot", |id| {
                vec![Principal {
                    id: id.to_owned(),
                    ..local_principal()
                }]
            })
        };
        let check = secret_use_authority(Rc::new(pending), Some(audit.clone()));
        let refused = check("root".to_owned(), vec![of("token")]).await;
        assert_eq!(refusal(refused), unauthorized("token", "local"));
        assert_eq!(reasons(&audit), ["run ownership is not durable"]);

        // So does an ownership file that this owner's record is still on its way to.
        let dir = tempfile::tempdir().unwrap();
        let ownership = OwnershipStore::open(dir.path().join("ownership.json")).unwrap();
        let mode = TokenMode::owned_in(ownership.clone(), "w", Rc::new(FakeClock::new()));
        mode.preset("ci-bot", PresetName::Owner).await;
        let check = secret_use_authority(mode.authority.clone(), Some(mode.audit.clone()));
        ownership.record("root", "ci-bot").unwrap();
        let refused = check("root".to_owned(), vec![of("token")]).await;
        assert_eq!(refusal(refused), unauthorized("token", "local"));
        ownership.flush("root").await.unwrap();
        check("root".to_owned(), vec![of("token")]).await.unwrap();
        assert_eq!(reasons(&mode.audit), ["run ownership is not durable", ""]);
    });
}

#[test]
fn an_ownership_file_that_cannot_be_read_fails_the_decision_with_its_own_error_and_no_record() {
    run(async {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ownership.json");
        let ownership = OwnershipStore::open(&file).unwrap();
        let mode = TokenMode::owned_in(ownership, "w", Rc::new(FakeClock::new()));
        std::fs::write(&file, "not json").unwrap();
        let check = secret_use_authority(mode.authority.clone(), Some(mode.audit.clone()));
        let failed = check("root".to_owned(), vec![of("token")]).await.unwrap_err();
        assert!(!failed.is_orrery());
        assert_eq!(failed.message(), "Unexpected token 'o', \"not json\" is not valid JSON");
        assert!(mode.audit.records.borrow().is_empty());
    });
}

#[test]
fn judges_by_the_runs_owner_only_and_another_principals_grant_never_covers_it() {
    run(async {
        let f = Fixture::owned_by("alice");
        f.mode.preset("alice", PresetName::Client).await;
        f.mode.preset("mallory", PresetName::Owner).await;
        // A run with no recorded owner is refused outright.
        for run_id in ["root", "orphan", "missing"] {
            assert_eq!(
                refusal(f.check(run_id, &[of("token")]).await),
                unauthorized("token", "local")
            );
        }
        let denied = |run_id: &str, reason: &str| {
            json!({
                "event": "secret.use",
                "transport": "engine",
                "target": { "runId": run_id, "secrets": "token" },
                "outcome": "denied",
                "code": "CONFIG_INVALID",
                "reason": reason,
            })
        };
        let mut by_alice = denied("root", "secret 'token' not granted");
        by_alice["actor"] = json!({ "principal": "alice", "kind": "credential" });
        assert_eq!(
            records(&f.mode.audit),
            [
                by_alice,
                denied("orphan", "run has no recorded owner"),
                denied("missing", "run root unavailable"),
            ]
        );
    });
}

#[test]
fn reads_the_owners_credentials_at_every_decision_so_revocation_and_expiry_stop_the_next_one() {
    run(async {
        let f = Fixture::owned_by("ci-bot");
        let id = f.mode.preset("ci-bot", PresetName::Owner).await;
        f.check("root", &[of("token")]).await.unwrap();
        f.mode.credentials.revoke(&id).await.unwrap();
        assert_eq!(
            refusal(f.check("root", &[of("token")]).await),
            unauthorized("token", "local")
        );

        f.issue(IssueOptions {
            principal: "ci-bot".to_owned(),
            preset: Some(PresetName::Owner),
            ttl_ms: Some(60_000),
            ..IssueOptions::default()
        })
        .await;
        f.check("root", &[of("token")]).await.unwrap();
        f.clock.advance(61_000);
        assert_eq!(
            refusal(f.check("root", &[of("token")]).await),
            unauthorized("token", "local")
        );
        assert_eq!(reasons(&f.mode.audit), ["", "no current grant", "", "no current grant"]);
    });
}

#[test]
fn keeps_a_grant_across_rotation_and_the_owner_preset_grants_every_reference() {
    run(async {
        let f = Fixture::owned_by("ci-bot");
        let id = f.issue(holding_token()).await;
        let rotated = f.mode.credentials.rotate(&id, Expiry::default()).await.unwrap();
        assert_eq!(rotated.credential.secrets, Some(granted("env", "local", LOCAL_BINDING)));
        f.check("root", &[of("token")]).await.unwrap();
        let owner = IssueOptions {
            principal: "someone".to_owned(),
            preset: Some(PresetName::Owner),
            ..IssueOptions::default()
        };
        let owner = f.mode.credentials.issue(owner).await.unwrap().credential;
        assert_eq!(owner.secrets, Some(Grant::All));
        assert!(owner.permissions.contains(&Permission::SecretsUse));
    });
}

#[cfg(unix)]
#[test]
fn refuses_a_host_id_pointed_at_another_endpoint_before_ssh_is_ever_started() {
    use orrery_acp::open_acp_session;
    use orrery_base::ErrorCode;
    use orrery_hosts::create_host;
    use orrery_model::AGENT_SPEC_SCHEMA;

    run(async {
        let dir = tempfile::Builder::new()
            .prefix("orrery-secret-endpoint-")
            .tempdir()
            .unwrap();
        let at = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        let (ssh, started) = (at("ssh"), at("ssh-started"));
        // A shell writes the program: a file that this process had open for writing could still be open
        // in a child of another test when it is run (ETXTBSY).
        let write = r#"printf '#!/bin/sh\ntouch %s\nexit 1\n' "$2" > "$1" && chmod 755 "$1""#;
        let written = std::process::Command::new("sh")
            .args(["-c", write, "sh", &ssh, &started])
            .status();
        assert!(written.unwrap().success());
        let spec = |host: &str| -> HostSpec {
            let spec =
                json!({ "id": "build-box", "type": "ssh", "host": host, "sshBinary": ssh, "remoteShell": "sh -c" });
            HOST_SPEC_SCHEMA.read(&spec).unwrap()
        };
        let f = Rc::new(Fixture::owned_by("ci-bot"));
        // Granted while build-box was old.example.
        let binding = secret_host_binding(&spec("old.example"));
        f.issue(holding(granted("env", "build-box", &binding))).await;
        let open = async |host: &str| {
            let agent = json!({ "id": "claude", "command": "agent", "env": { "T": { "secret": "token" } } });
            let agent = AGENT_SPEC_SCHEMA.read(&agent).unwrap();
            let mut options = OpenSessionOptions::new(create_host(spec(host)), agent, "/");
            let secrets = json!({ "token": { "host": "build-box", "provider": "env", "name": "ORRERY_TOKEN" } });
            options.secrets = Some(from_value(secrets).unwrap());
            let f = f.clone();
            options.authorize_secret_use = Some(Rc::new(move |uses| {
                let f = f.clone();
                Box::pin(async move { f.check("root", &uses).await })
            }));
            open_acp_session(options).await.map(drop)
        };
        let ssh_started = || std::path::Path::new(&started).exists();
        // Same id, new machine: refused at the decision, before the host reads anything.
        assert_eq!(refusal(open("new.example").await), unauthorized("token", "build-box"));
        assert!(!ssh_started());
        // The binding it was granted for still passes the decision and reaches ssh.
        let failed = open("old.example").await.unwrap_err();
        assert!(failed.is(ErrorCode::AgentTransport), "{failed:?}");
        assert!(ssh_started());
    });
}

#[test]
fn allows_every_reference_in_loopback_compatibility_mode() {
    run(async {
        let elsewhere = on("x", "build-box", LOCAL_BINDING.to_owned());
        let audit: Rc<MemoryAuditSink> = Rc::default();
        for log in [None, Some(audit.clone() as Rc<dyn AuditSink>)] {
            let check = loopback_secret_use(local_principal(), log).unwrap();
            check("anything".to_owned(), vec![of("token"), elsewhere.clone()])
                .await
                .unwrap();
        }
        assert_eq!(audit.records.borrow().len(), 1);
        // Only for a principal that may use everything everywhere.
        let named = Principal {
            secrets: Some(granted("env", "local", LOCAL_BINDING)),
            ..local_principal()
        };
        let narrowed = Principal {
            scope: PresetName::Client.scope(),
            ..local_principal()
        };
        for principal in [named, narrowed] {
            let Err(refused) = loopback_secret_use(principal, None) else {
                panic!("not refused")
            };
            assert_eq!(
                refused.message(),
                "loopback secret use needs an unrestricted principal granted every reference"
            );
        }
    });
}

const VALUE: &str = "ghp_value-that-must-not-be-audited-0123";

/// Opens a session as the drivers do: the use of the agent's secret is decided, then the host reads it.
#[derive(Default)]
struct Reading {
    read: RefCell<Vec<&'static str>>,
}

#[async_trait(?Send)]
impl SessionFactory for Reading {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let authorize = options.authorize_secret_use.as_ref();
        let authorize = authorize.ok_or_else(|| OrreryError::plain("no decision to ask for"))?;
        let used = SecretUse {
            agent_id: options.agent.id.clone(),
            ..on("token", options.host.id(), LOCAL_BINDING.to_owned())
        };
        authorize(vec![used]).await?;
        self.read.borrow_mut().push("token");
        if let Some(on_secret_values) = &options.on_secret_values {
            on_secret_values(&[VALUE.to_owned()]);
        }
        let mut session = FakeSession::new("sess_1", &options.agent.id);
        session.cwd = options.cwd;
        session.terminated = Some(Promise::resolved(Ok(())));
        session.on_prompt = Some(Box::new(|_, _| {
            Box::pin(async { Ok(TurnResult::new(StopReason::EndTurn, 1)) })
        }));
        Ok(Rc::new(session))
    }
}

/// An orchestrator with one agent, which has a secret in its environment.
fn orchestrator(sessions: Rc<Reading>) -> Rc<Orchestrator> {
    let config = parse_orrery_config(&json!({
        "secrets": { "token": { "host": "local", "provider": "env", "name": "ORRERY_TOKEN" } },
        "agents": [{
            "id": "claude", "command": "unused", "roles": ["coder"], "env": { "TOKEN": { "secret": "token" } },
        }],
    }))
    .unwrap();
    let agents = AgentRegistryConfig {
        hosts: config.hosts,
        agents: config.agents,
        roles: config.roles,
        capabilities: config.capabilities,
        secrets: config.secrets,
    };
    let agents = AgentRegistry::from_config(agents, system_clock(), None, orrery_hosts::create_host).unwrap();
    let mut workflows = WorkflowRegistry::default();
    let single = "
id: single
name: Single
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: { role: coder }, prompt: \"do it\" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
";
    workflows.register(parse_workflow(single, "workflow").unwrap());
    let here = std::env::current_dir().unwrap();
    Orchestrator::new(OrchestratorOptions {
        workspace_provider: Some(Rc::new(LocalWorkspaceProvider::new(here.to_str().unwrap()))),
        ..OrchestratorOptions::new(
            memory_stores(None),
            Rc::new(agents),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            sessions,
        )
    })
}

#[test]
fn decides_at_a_real_session_open_before_the_host_reads_anything_and_audits_no_value() {
    run(async {
        let sessions = Rc::new(Reading::default());
        let orchestrator = orchestrator(sessions.clone());
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let ownership = OwnershipStore::in_memory();
        let audit: Rc<MemoryAuditSink> = Rc::default();
        let engine = EngineSource::new(orchestrator.clone());
        let authority = CredentialAuthority::new(engine, ownership.clone(), credentials.clone());
        let check = secret_use_authority(authority, Some(audit.clone()));
        orchestrator.secret_use.set(Some(check));
        let start = async || {
            let single = StartRunOptions {
                workflow_id: Some("single".to_owned()),
                ..StartRunOptions::default()
            };
            let run_id = orchestrator.start_run(single, None).await.unwrap();
            ownership.record(&run_id, "ci-bot").unwrap();
            run_id
        };

        let denied = start().await;
        let client = IssueOptions {
            principal: "ci-bot".to_owned(),
            preset: Some(PresetName::Client),
            ..IssueOptions::default()
        };
        credentials.issue(client).await.unwrap();
        let refused = orchestrator.run(&denied).await.unwrap().run;
        assert_eq!(refused.status, RunStatus::Failed);
        assert!(sessions.read.borrow().is_empty());

        credentials.issue(holding_token()).await.unwrap();
        let allowed = start().await;
        let completed = orchestrator.run(&allowed).await.unwrap().run;
        assert_eq!(completed.status, RunStatus::Completed, "{:?}", completed.error);
        assert_eq!(*sessions.read.borrow(), ["token"]);
        let decided = records(&audit);
        let outcomes: Vec<_> = decided
            .iter()
            .map(|record| (record["target"]["runId"].as_str(), record["outcome"].as_str()))
            .collect();
        assert_eq!(
            outcomes,
            [(Some(&*denied), Some("denied")), (Some(&*allowed), Some("succeeded"))]
        );
        assert!(!stringify(&decided).contains(VALUE));
    });
}

// ------------------------------------------------------------ a hook's own references (#1950)

fn by_hook(secret: &str) -> HookSecretUse {
    HookSecretUse {
        secret: secret.to_owned(),
        provider: "env",
        host_id: "local".to_owned(),
        hook_id: "notify".to_owned(),
        delivery_id: "d".repeat(250),
    }
}

/// The host binding is asked for at each decision, and so are the owner's credentials.
#[test]
fn a_hook_uses_only_what_the_daemon_owner_is_granted_now_on_the_host_as_it_is_bound_now() {
    run(async {
        let mode = TokenMode::new("w", Rc::new(FakeClock::new()));
        let bound = Rc::new(RefCell::new(Some(LOCAL_BINDING.to_owned())));
        let reads = Rc::new(Cell::new(0));
        let (credentials, binding, read) = (mode.credentials.clone(), bound.clone(), reads.clone());
        let authorize = hook_secret_use_authority(HookSecretUseOptions {
            owner: "ci-bot".to_owned(),
            principals: Rc::new(move |id| {
                read.set(read.get() + 1);
                credentials.current_for_principal(id)
            }),
            host_binding: Rc::new(move |host_id| binding.borrow().clone().filter(|_| host_id == "local")),
            audit: Some(mode.audit.clone()),
        });
        let refused = json!({
            "code": "CONFIG_INVALID",
            "message": "use of secret references is not granted to this run",
            "details": { "reason": "unauthorized" },
        });
        // Another principal's grant never counts.
        mode.preset("mallory", PresetName::Owner).await;
        assert_eq!(refusal(authorize(vec![by_hook("token")]).await), refused);
        mode.credentials.issue(holding_token()).await.unwrap();
        authorize(vec![by_hook("token")]).await.unwrap();
        let two = vec![by_hook("token"), by_hook("other")];
        assert_eq!(refusal(authorize(two).await), refused);
        // The host is gone from the configuration, or is another machine now.
        for now in [None, Some("h1:0f418acb3e24e45c34d91c5a060a1539".to_owned())] {
            bound.replace(now);
            assert_eq!(refusal(authorize(vec![by_hook("token")]).await), refused);
        }
        assert_eq!(reads.get(), 5);
        let record = |secrets: &str, reason: Option<&str>| {
            let mut record = json!({
                "event": "secret.use",
                "transport": "engine",
                "actor": { "principal": "ci-bot", "kind": "credential" },
                "target": { "hook": "notify", "delivery": "d".repeat(200), "secrets": secrets },
                "outcome": "succeeded",
            });
            if let Some(reason) = reason {
                record["outcome"] = json!("denied");
                record["code"] = json!("CONFIG_INVALID");
                record["reason"] = json!(reason);
            }
            record
        };
        let token = "secret 'token' not granted to the owner";
        assert_eq!(
            records(&mode.audit),
            [
                record("token", Some("no current grant")),
                record("token", None),
                record("other,token", Some("secret 'other' not granted to the owner")),
                record("token", Some(token)),
                record("token", Some(token)),
            ]
        );
    });
}
