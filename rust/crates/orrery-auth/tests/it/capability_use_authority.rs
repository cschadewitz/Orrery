//! The use decision for catalog MCP servers and skills (#337): a run may be given one only while the
//! principal that owns its root holds a current credential with `capabilities.use` and a grant
//! naming that server, as defined now, on the agent's host and endpoint.
//!
//! `packages/daemon/test/capability-use-authority-337.test.ts`. Its second half, how a server's command
//! is found and trusted (`resolveMcpServerCommand`), is in orrery-guards (`tests/capability_use.rs`).

use std::rc::Rc;

use orrery_auth::audit::{AuditSink, MemoryAuditSink};
use orrery_auth::credentials::{IssueOptions, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, PresetName, Principal, local_principal};
use orrery_auth::resources::RunAccess;
use orrery_auth::secret_use::{capability_use_authority, loopback_capability_use};
use orrery_base::{ErrorCode, FakeClock, Json, Result, json};
use orrery_guards::capability_use::{
    CapabilityUse, CapabilityUseCheck, McpServerUse, SkillUse, mcp_server_definition_digest,
};
use orrery_guards::secrets::secret_host_binding;
use orrery_js::date;
use orrery_js::json::{from_value, to_value};
use orrery_model::{Env, HOST_SPEC_SCHEMA, HostSpec, LocalHost};
use pretty_assertions::assert_eq;

use crate::support::{Runs, TokenMode, ci_bot, reasons, records, refusal, run};

/// As the TypeScript writes them into a grant: `secretHostBinding` of this machine, and
/// `mcpServerDefinitionDigest` of `/opt/mcp/gh-mcp` with a secret in its environment, of the same with
/// the command `gh-mcp`, and of `/opt/mcp/db-mcp`.
const LOCAL_BINDING: &str = "h1:0eb5664cd3e70bf0c10f0eaf3cdb76e1";
const DEFINITION: &str = "m1:08ca8527c1b10c6f8bb2d6930ff4ce20";
const BARE: &str = "m1:aff7292a852aef6e7d807fb09f347bac";
const DB: &str = "m1:5df91291d906c36bacd293b06c264e06";

const DIGEST: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const EDITED: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// The `github` server with this command, as a session open finds it now.
fn github_run_as(command: &str) -> McpServerUse {
    let here: HostSpec = LocalHost::new("local".to_owned()).into();
    let env: Env = from_value(json!({ "GITHUB_TOKEN": { "secret": "github-token" } })).unwrap();
    McpServerUse {
        id: "github".to_owned(),
        host_id: "local".to_owned(),
        host_binding: secret_host_binding(&here),
        definition: mcp_server_definition_digest(command, &[], &env),
        trusted_executable: true,
    }
}

fn github() -> McpServerUse {
    github_run_as("/opt/mcp/gh-mcp")
}

fn db() -> McpServerUse {
    McpServerUse {
        id: "db".to_owned(),
        definition: mcp_server_definition_digest("/opt/mcp/db-mcp", &[], &Env::default()),
        ..github()
    }
}

fn untrusted(server: McpServerUse) -> McpServerUse {
    McpServerUse {
        trusted_executable: false,
        ..server
    }
}

fn skill(id: &str, digest: &str) -> CapabilityUse {
    CapabilityUse::Skill(SkillUse {
        id: id.to_owned(),
        digest: digest.to_owned(),
    })
}

/// The grant entry for one server on this machine.
fn entry(id: &str, definition: &str) -> Json {
    json!({ "kind": "mcpServer", "id": id, "host": "local", "binding": LOCAL_BINDING, "definition": definition })
}

/// The refusal of one server whose command may be trusted.
fn no_server(id: &str, host_id: &str) -> Json {
    json!({
        "code": "CONFIG_INVALID",
        "message": format!("MCP server '{id}' on host '{host_id}' is not granted to this run"),
        "details": { "kind": "mcpServer", "id": id, "hostId": host_id, "reason": "unauthorized" },
    })
}

/// The refusal of one whose command may not.
fn no_untrusted_server(id: &str) -> Json {
    let mut refused = no_server(id, "local");
    refused["message"] = json!(format!(
        "MCP server '{id}' on host 'local' is not granted to this run: a grant naming one server covers it only when its command is an absolute, canonical path to an executable that only root or the agent's account can change (see docs/secret-use-authority.md)"
    ));
    refused
}

fn no_skill(id: &str) -> Json {
    json!({
        "code": "CONFIG_INVALID",
        "message": format!("skill '{id}' is not granted to this run"),
        "details": { "kind": "skill", "id": id, "reason": "unauthorized" },
    })
}

struct Fixture {
    mode: TokenMode,
    check: CapabilityUseCheck,
}

impl Fixture {
    /// `root` is this principal's.
    fn owned_by(principal: &str) -> Self {
        let now = date::parse("2026-11-22T12:00:00Z").unwrap();
        let mode = TokenMode::new("w", Rc::new(FakeClock::at(now)));
        mode.ownership.record("root", principal).unwrap();
        let check = capability_use_authority(mode.authority.clone(), Some(mode.audit.clone()));
        Fixture { mode, check }
    }

    /// `ci-bot`'s credential with `capabilities.use` and this grant.
    async fn issue(&self, capabilities: Json) -> Issued {
        let options = IssueOptions {
            capabilities: Some(from_value(capabilities).unwrap()),
            ..ci_bot(Permission::CapabilitiesUse)
        };
        self.mode.credentials.issue(options).await.unwrap()
    }

    async fn check_all(&self, run_id: &str, uses: Vec<CapabilityUse>) -> Result<()> {
        (self.check)(run_id.to_owned(), uses).await
    }

    /// A session of `root` is about to be given one server.
    async fn check(&self, server: McpServerUse) -> Result<()> {
        self.check_all("root", vec![CapabilityUse::McpServer(server)]).await
    }

    fn last_record(&self) -> Json {
        records(&self.mode.audit).pop().unwrap()
    }
}

#[test]
fn gives_a_run_a_server_its_owners_current_credential_grants_judged_at_the_root() {
    run(async {
        let f = Fixture::owned_by("ci-bot");
        f.issue(json!([entry("github", DEFINITION)])).await;
        for run_id in ["root", "child"] {
            let uses = vec![CapabilityUse::McpServer(github())];
            f.check_all(run_id, uses).await.unwrap();
        }
        let given = |run_id: &str| {
            json!({
                "event": "capability.use",
                "transport": "engine",
                "actor": { "principal": "ci-bot", "kind": "credential" },
                "target": { "runId": run_id, "mcpServers": "github" },
                "outcome": "succeeded",
            })
        };
        assert_eq!(records(&f.mode.audit), [given("root"), given("child")]);
    });
}

#[test]
fn a_run_and_its_child_have_one_root_and_one_owner_on_record() {
    run(async {
        let ownership = OwnershipStore::in_memory();
        ownership.record("root", "ci-bot").unwrap();
        let access = RunAccess::new(Rc::new(Runs("w")), ownership.clone());
        for id in ["root", "child"] {
            let root = access.root(id).await.unwrap();
            assert_eq!((root.root_run_id.as_str(), root.workflow_id.as_str()), ("root", "w"));
        }
        assert_eq!(ownership.owner("root").unwrap().as_deref(), Some("ci-bot"));
        ownership.verify("root", "ci-bot").await.unwrap();
        // A run nobody is recorded as owning.
        assert_eq!(access.root("orphan").await.unwrap().root_run_id, "orphan");
        assert_eq!(ownership.owner("orphan").unwrap(), None);
        let refused = ownership.verify("orphan", "ci-bot").await.unwrap_err();
        assert_eq!(refused.code(), &ErrorCode::RunState);
    });
}

#[test]
fn does_not_follow_a_redefined_server_another_host_or_endpoint_or_a_grant_without_capabilities_use() {
    run(async {
        let f = Fixture::owned_by("ci-bot");
        f.issue(json!([entry("github", DEFINITION)])).await;
        f.check(github()).await.unwrap();
        let named_db = McpServerUse {
            id: "db".to_owned(),
            ..github()
        };
        assert_eq!(refusal(f.check(named_db).await), no_server("db", "local"));
        assert_eq!(
            f.last_record(),
            json!({
                "event": "capability.use",
                "transport": "engine",
                "actor": { "principal": "ci-bot", "kind": "credential" },
                "target": { "runId": "root", "mcpServers": "db" },
                "outcome": "denied",
                "code": "CONFIG_INVALID",
                "reason": "MCP server 'db' not granted",
            })
        );
        let redefined = github_run_as("/tmp/other");
        assert_eq!(refusal(f.check(redefined).await), no_server("github", "local"));
        let on_a_box = McpServerUse {
            host_id: "box".to_owned(),
            ..github()
        };
        assert_eq!(refusal(f.check(on_a_box).await), no_server("github", "box"));
        let elsewhere = json!({ "id": "local", "type": "ssh", "host": "elsewhere" });
        let elsewhere = McpServerUse {
            host_binding: secret_host_binding(&HOST_SPEC_SCHEMA.read(&elsewhere).unwrap()),
            ..github()
        };
        assert_eq!(refusal(f.check(elsewhere).await), no_server("github", "local"));
        // A grant alone, without the permission, gives nothing.
        let g = Fixture::owned_by("viewer");
        let viewer = IssueOptions {
            principal: "viewer".to_owned(),
            preset: Some(PresetName::Viewer),
            capabilities: Some(Grant::All),
            ..IssueOptions::default()
        };
        g.mode.credentials.issue(viewer).await.unwrap();
        assert_eq!(refusal(g.check(github()).await), no_server("github", "local"));
    });
}

#[test]
fn needs_one_credential_that_grants_the_whole_selected_set_and_disjoint_grants_do_not_combine() {
    run(async {
        let f = Fixture::owned_by("ci-bot");
        let both = || vec![CapabilityUse::McpServer(github()), CapabilityUse::McpServer(db())];
        f.issue(json!([entry("github", DEFINITION)])).await;
        // Neither is wholly granted yet: the refusal names the one that no credential covers.
        assert_eq!(refusal(f.check_all("root", both()).await), no_server("db", "local"));
        assert_eq!(f.last_record()["reason"], "MCP server 'db' not granted");
        f.issue(json!([entry("db", DB)])).await;
        // Each server alone is granted, by one credential or the other...
        f.check(github()).await.unwrap();
        f.check(db()).await.unwrap();
        // ...but no single credential grants both, so the set is refused.
        assert_eq!(refusal(f.check_all("root", both()).await), no_server("github", "local"));
        let refused = f.last_record();
        assert_eq!(refused["reason"], "no single credential grants the whole set");
        assert_eq!(refused["target"], json!({ "runId": "root", "mcpServers": "db,github" }));
        f.issue(json!([entry("github", DEFINITION), entry("db", DB)])).await;
        f.check_all("root", both()).await.unwrap();
        assert_eq!(f.mode.audit.records.borrow().len(), 5);
    });
}

#[test]
fn covers_a_command_found_by_path_or_working_directory_or_an_untrusted_executable_only_with_a_wildcard() {
    run(async {
        let f = Fixture::owned_by("ci-bot");
        let bare = || untrusted(github_run_as("gh-mcp"));
        f.issue(json!([entry("github", BARE)])).await;
        assert_eq!(refusal(f.check(bare()).await), no_untrusted_server("github"));
        // A grant naming an absolute command covers it only while its executable is trusted there.
        f.issue(json!([entry("github", DEFINITION)])).await;
        f.check(github()).await.unwrap();
        assert_eq!(
            refusal(f.check(untrusted(github())).await),
            no_untrusted_server("github")
        );
        let g = Fixture::owned_by("owner");
        g.mode.preset("owner", PresetName::Owner).await;
        g.check(bare()).await.unwrap();
    });
}

#[test]
fn grants_a_skill_by_its_exact_content_and_takes_servers_and_skills_as_one_set() {
    run(async {
        let f = Fixture::owned_by("ci-bot");
        f.issue(json!([
            entry("github", DEFINITION),
            { "kind": "skill", "id": "review", "digest": DIGEST },
        ]))
        .await;
        let set = vec![CapabilityUse::McpServer(github()), skill("review", DIGEST)];
        f.check_all("root", set).await.unwrap();
        assert_eq!(
            f.last_record()["target"],
            json!({ "runId": "root", "mcpServers": "github", "skills": "review" })
        );
        // An edited skill has another digest: not covered.
        for (id, digest) in [("review", EDITED), ("other", DIGEST)] {
            assert_eq!(
                refusal(f.check_all("root", vec![skill(id, digest)]).await),
                no_skill(id)
            );
            let refused = f.last_record();
            assert_eq!(refused["target"], json!({ "runId": "root", "skills": id }));
            assert_eq!(refused["reason"], json!(format!("skill '{id}' not granted")));
        }
    });
}

#[test]
fn stops_at_the_next_decision_once_the_credential_is_revoked_and_refuses_unowned_runs() {
    run(async {
        let f = Fixture::owned_by("ci-bot");
        let issued = f.issue(json!([entry("github", DEFINITION)])).await;
        f.check(github()).await.unwrap();
        f.mode.credentials.revoke(&issued.credential.id).await.unwrap();
        assert!(f.mode.credentials.current_for_principal("ci-bot").is_empty());
        assert_eq!(refusal(f.check(github()).await), no_server("github", "local"));
        let orphan = f.check_all("orphan", vec![CapabilityUse::McpServer(github())]);
        assert_eq!(refusal(orphan.await), no_server("github", "local"));
        assert_eq!(
            reasons(&f.mode.audit),
            ["", "no current grant", "run has no recorded owner"]
        );
        // With nothing to name, the refusal and the record name nothing.
        assert_eq!(
            refusal(f.check_all("orphan", Vec::new()).await),
            json!({
                "code": "CONFIG_INVALID",
                "message": "catalog capabilities are not granted to this run",
                "details": { "reason": "unauthorized" },
            })
        );
        assert_eq!(
            f.last_record()["target"],
            json!({ "runId": "orphan", "mcpServers": "" })
        );
    });
}

#[test]
fn never_lets_a_wildcard_for_one_kind_grant_the_other() {
    run(async {
        // A server-only wildcard: the stored "*" that `--mcp-server '*'` first wrote, and its
        // explicit entry. Neither grants a skill.
        for capabilities in [json!("*"), json!([{ "kind": "mcpServer", "any": true }])] {
            let f = Fixture::owned_by("ci-bot");
            f.issue(capabilities).await;
            f.check(untrusted(github())).await.unwrap();
            assert_eq!(
                refusal(f.check_all("root", vec![skill("review", DIGEST)]).await),
                no_skill("review")
            );
        }
        // And every skill grants no server.
        let f = Fixture::owned_by("ci-bot");
        f.issue(json!([{ "kind": "skill", "any": true }])).await;
        f.check_all("root", vec![skill("review", DIGEST)]).await.unwrap();
        assert_eq!(refusal(f.check(github()).await), no_server("github", "local"));
    });
}

#[test]
fn is_granted_everything_by_the_owner_preset_and_loopback_mode_and_nothing_by_other_presets() {
    run(async {
        assert_eq!(
            to_value(&PresetName::Owner.capabilities()),
            json!([{ "kind": "mcpServer", "any": true }, { "kind": "skill", "any": true }])
        );
        for preset in [PresetName::Operator, PresetName::Viewer, PresetName::Client] {
            assert_eq!(preset.capabilities(), None);
        }
        let audit: Rc<MemoryAuditSink> = Rc::default();
        for log in [None, Some(audit.clone() as Rc<dyn AuditSink>)] {
            let check = loopback_capability_use(local_principal(), log).unwrap();
            let uses = vec![CapabilityUse::McpServer(github()), skill("review", DIGEST)];
            check("any".to_owned(), uses).await.unwrap();
        }
        assert_eq!(audit.records.borrow().len(), 1);
        // Only for a principal that is granted both kinds, everywhere.
        let servers_only = Principal {
            capabilities: Some(Grant::All),
            ..local_principal()
        };
        let narrowed = Principal {
            scope: PresetName::Client.scope(),
            ..local_principal()
        };
        for principal in [servers_only, narrowed] {
            let Err(refused) = loopback_capability_use(principal, None) else {
                panic!("not refused")
            };
            assert_eq!(
                refused.message(),
                "loopback capability use needs an unrestricted principal granted every capability"
            );
        }
    });
}
