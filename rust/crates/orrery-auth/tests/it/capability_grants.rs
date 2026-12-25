//! What a run's owner may be given from the catalog of MCP servers and skills (#337): only what one of
//! that principal's current credentials grants, with `capabilities.use` and a grant naming the server as
//! defined now, on the agent's host and endpoint.
//!
//! Ported from packages/daemon/test/capability-use-authority-337.test.ts, as far as credentials, grants
//! and ownership decide it. The decision made of them (`credentialCapabilityUse` in secret-use.ts), its
//! refusals and its audit records are not ported yet, and nothing here stands in for them. How a
//! server's command is found and trusted is tested in orrery-guards (`tests/capability_use.rs`).

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{
    CapabilityKind, CapabilityUseQuery, Permission, PresetName, capability_grant_covers, grants_every, holds,
    is_unrestricted, local_principal, workflow_allowed,
};
use orrery_auth::resources::{ResourceResolver, RunAccess, RunFacts};
use orrery_base::{ErrorCode, FakeClock, Json, Result, json};
use orrery_js::{date, json as js};
use pretty_assertions::assert_eq;

use crate::support::run;

/// `secretHostBinding` of this machine, and of an SSH host at `elsewhere` that is also called `local`.
const LOCAL_BINDING: &str = "h1:0eb5664cd3e70bf0c10f0eaf3cdb76e1";
const ELSEWHERE: &str = "h1:0f418acb3e24e45c34d91c5a060a1539";
/// `mcpServerDefinitionDigest` of `/opt/mcp/gh-mcp` with a secret in its environment, of the same with
/// the command `/tmp/other` or `gh-mcp`, and of `/opt/mcp/db-mcp`.
const DEFINITION: &str = "m1:08ca8527c1b10c6f8bb2d6930ff4ce20";
const REDEFINED: &str = "m1:e92ebc267751d8c9e2f17e58d6f48c80";
const BARE: &str = "m1:aff7292a852aef6e7d807fb09f347bac";
const DB: &str = "m1:5df91291d906c36bacd293b06c264e06";

const DIGEST: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const EDITED: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SKILL: CapabilityUseQuery<'static> = CapabilityUseQuery::Skill {
    id: "review",
    digest: DIGEST,
};

/// One catalog server a session is about to be given.
#[derive(Clone, Copy)]
struct Server {
    id: &'static str,
    host: &'static str,
    binding: &'static str,
    definition: &'static str,
    trusted: bool,
}

const GITHUB: Server = Server {
    id: "github",
    host: "local",
    binding: LOCAL_BINDING,
    definition: DEFINITION,
    trusted: true,
};

impl From<Server> for CapabilityUseQuery<'static> {
    fn from(server: Server) -> Self {
        CapabilityUseQuery::McpServer {
            id: server.id,
            host_id: server.host,
            host_binding: server.binding,
            definition: server.definition,
            trusted_executable: server.trusted,
        }
    }
}

/// The grant entry for one server on this machine.
fn entry(id: &str, definition: &str) -> Json {
    json!({ "kind": "mcpServer", "id": id, "host": "local", "binding": LOCAL_BINDING, "definition": definition })
}

struct Fixture(CredentialStore);

impl Fixture {
    fn new() -> Self {
        let now = date::parse("2026-11-22T12:00:00Z").unwrap();
        Fixture(CredentialStore::with(None, Rc::new(FakeClock::at(now))).unwrap())
    }

    /// A client's credential for `ci-bot` that also holds `capabilities.use` and this grant.
    async fn issue(&self, capabilities: Json) -> Issued {
        let mut permissions = PresetName::Client.permissions();
        permissions.push(Permission::CapabilitiesUse);
        let options = IssueOptions {
            principal: "ci-bot".to_owned(),
            permissions: Some(permissions),
            scope: Some(PresetName::Client.scope()),
            capabilities: Some(js::from_value(capabilities).unwrap()),
            ..IssueOptions::default()
        };
        self.0.issue(options).await.unwrap()
    }

    /// Whether each current credential of `principal`, in the order they were issued, covers this use.
    fn covering(&self, principal: &str, used: impl Into<CapabilityUseQuery<'static>>) -> Vec<bool> {
        let used = used.into();
        let current = self.0.current_for_principal(principal);
        assert!(current.iter().all(|p| workflow_allowed(&p.scope, "w")));
        let covers =
            |p| holds(p, Permission::CapabilitiesUse) && capability_grant_covers(p.capabilities.as_ref(), used);
        current.iter().map(covers).collect()
    }
}

/// The runs `root`, its child `child`, and `orphan`.
struct Runs;

#[async_trait(?Send)]
impl ResourceResolver for Runs {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        let (workflow_id, parent_run_id) = match run_id {
            "root" | "orphan" => ("w", None),
            "child" => ("w::n", Some("root".to_owned())),
            _ => return Ok(None),
        };
        Ok(Some(RunFacts {
            workflow_id: workflow_id.to_owned(),
            parent_run_id,
            ..RunFacts::default()
        }))
    }
    async fn input_run(&self, _request_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _artifact_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _work_item_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _workflow_id: &str) -> bool {
        true
    }
}

#[test]
fn a_run_and_its_child_are_judged_at_the_root_by_the_owner_on_record() {
    run(async {
        let ownership = OwnershipStore::in_memory();
        ownership.record("root", "ci-bot").unwrap();
        let access = RunAccess::new(Rc::new(Runs), ownership.clone());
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
fn a_grant_does_not_follow_a_redefined_server_another_host_or_endpoint_or_hold_without_capabilities_use() {
    run(async {
        let f = Fixture::new();
        f.issue(json!([entry("github", DEFINITION)])).await;
        assert_eq!(f.covering("ci-bot", GITHUB), [true]);
        let others = [
            Server { id: "db", ..GITHUB },
            Server {
                definition: REDEFINED,
                ..GITHUB
            },
            Server { host: "box", ..GITHUB },
            Server {
                binding: ELSEWHERE,
                ..GITHUB
            },
        ];
        for other in others {
            assert_eq!(f.covering("ci-bot", other), [false]);
        }
        // A grant alone, without the permission, gives nothing.
        let viewer = IssueOptions {
            principal: "viewer".to_owned(),
            preset: Some(PresetName::Viewer),
            capabilities: Some(js::from_value(json!("*")).unwrap()),
            ..IssueOptions::default()
        };
        f.0.issue(viewer).await.unwrap();
        assert_eq!(f.covering("viewer", GITHUB), [false]);
    });
}

#[test]
fn disjoint_grants_leave_no_single_credential_that_covers_the_whole_selected_set() {
    run(async {
        let f = Fixture::new();
        let db = Server {
            id: "db",
            definition: DB,
            ..GITHUB
        };
        f.issue(json!([entry("github", DEFINITION)])).await;
        f.issue(json!([entry("db", DB)])).await;
        // Each server alone is granted, by one credential or the other, and no credential grants both.
        assert_eq!(f.covering("ci-bot", GITHUB), [true, false]);
        assert_eq!(f.covering("ci-bot", db), [false, true]);
        f.issue(json!([entry("github", DEFINITION), entry("db", DB)])).await;
        assert_eq!(f.covering("ci-bot", GITHUB), [true, false, true]);
        assert_eq!(f.covering("ci-bot", db), [false, true, true]);
    });
}

#[test]
fn covers_a_command_found_by_path_or_working_directory_or_an_untrusted_executable_only_with_a_wildcard() {
    run(async {
        let f = Fixture::new();
        let bare = Server {
            definition: BARE,
            trusted: false,
            ..GITHUB
        };
        f.issue(json!([entry("github", BARE)])).await;
        assert_eq!(f.covering("ci-bot", bare), [false]);
        // A grant naming an absolute command covers it only while its executable is trusted there.
        f.issue(json!([entry("github", DEFINITION)])).await;
        assert_eq!(f.covering("ci-bot", GITHUB), [false, true]);
        let untrusted = Server {
            trusted: false,
            ..GITHUB
        };
        assert_eq!(f.covering("ci-bot", untrusted), [false, false]);
        let owner = IssueOptions {
            principal: "owner".to_owned(),
            preset: Some(PresetName::Owner),
            ..IssueOptions::default()
        };
        f.0.issue(owner).await.unwrap();
        assert_eq!(f.covering("owner", bare), [true]);
    });
}

#[test]
fn grants_a_skill_by_its_exact_content_beside_the_servers_of_the_same_credential() {
    run(async {
        let f = Fixture::new();
        f.issue(json!([
            entry("github", DEFINITION),
            { "kind": "skill", "id": "review", "digest": DIGEST },
        ]))
        .await;
        assert_eq!(f.covering("ci-bot", GITHUB), [true]);
        assert_eq!(f.covering("ci-bot", SKILL), [true]);
        // An edited skill has another digest: not covered.
        for (id, digest) in [("review", EDITED), ("other", DIGEST)] {
            assert_eq!(f.covering("ci-bot", CapabilityUseQuery::Skill { id, digest }), [false]);
        }
    });
}

#[test]
fn a_revoked_credential_covers_nothing_from_the_next_look_on() {
    run(async {
        let f = Fixture::new();
        let issued = f.issue(json!([entry("github", DEFINITION)])).await;
        assert_eq!(f.covering("ci-bot", GITHUB), [true]);
        f.0.revoke(&issued.credential.id).await.unwrap();
        assert!(f.0.current_for_principal("ci-bot").is_empty());
    });
}

#[test]
fn never_lets_a_wildcard_for_one_kind_grant_the_other() {
    run(async {
        // A server-only wildcard: the stored "*" that `--mcp-server '*'` first wrote, and its
        // explicit entry. Neither grants a skill.
        for capabilities in [json!("*"), json!([{ "kind": "mcpServer", "any": true }])] {
            let f = Fixture::new();
            f.issue(capabilities).await;
            let untrusted = Server {
                trusted: false,
                ..GITHUB
            };
            assert_eq!(f.covering("ci-bot", untrusted), [true]);
            assert_eq!(f.covering("ci-bot", SKILL), [false]);
        }
        // And every skill grants no server.
        let f = Fixture::new();
        f.issue(json!([{ "kind": "skill", "any": true }])).await;
        assert_eq!(f.covering("ci-bot", SKILL), [true]);
        assert_eq!(f.covering("ci-bot", GITHUB), [false]);
    });
}

#[test]
fn everything_is_granted_by_the_owner_preset_and_to_the_loopback_principal_and_nothing_by_other_presets() {
    assert_eq!(
        js::to_value(&PresetName::Owner.capabilities()),
        json!([{ "kind": "mcpServer", "any": true }, { "kind": "skill", "any": true }])
    );
    for preset in [PresetName::Operator, PresetName::Viewer, PresetName::Client] {
        assert_eq!(preset.capabilities(), None);
    }
    // What `loopbackCapabilityUse` requires of its principal, and a use it allows.
    let local = local_principal();
    let grant = local.capabilities.as_ref();
    assert!(grants_every(grant, CapabilityKind::McpServer) && grants_every(grant, CapabilityKind::Skill));
    assert!(is_unrestricted(&local.scope) && holds(&local, Permission::CapabilitiesUse));
    assert!(capability_grant_covers(grant, GITHUB.into()));
}
