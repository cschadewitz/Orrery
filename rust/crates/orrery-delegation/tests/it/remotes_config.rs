//! What a configuration says of remote daemons: the command their server answers to (#1207), the tailnet node
//! one is bound to (#1229) and the pools that group them (#1237). Then what the credential a dashboard holds on
//! one may do there, and what a release from before enrollment purposes reads of its files (#2011). From
//! delegation-server-command-1207, remote-tailnet-binding-1229, remote-pools-1237 and enrollment-purposes-2011
//! in packages/daemon/test.
//!
//! The profile, route, files and bindings of a configured remote, bound to a node or not, and the refusal of a
//! bound one without its flag are in `records`, against what the TypeScript answered.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::errors::code_of;
use orrery_auth::guard::{Authorizer, AuthorizerOptions, RequestMeta};
use orrery_auth::operations::{OPERATIONS, OperationSpec, operation};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_base::{Clock, Json, Result, SystemClock, json};
use orrery_core::features::only_features;
use orrery_delegation::enrollment::*;
use orrery_delegation::purposes::EnrollmentPurpose::{Dashboard, Delegation};
use orrery_delegation::remote::remote_profile;
use orrery_js::json::{from_value, parse, to_value};
use orrery_model::{AgentSpec, OrreryConfig, RemoteDaemonSpec};
use orrery_protocol::remote_access::SshTunnelOptions;
use orrery_schema::Parse;
use orrery_testkit::local;

use crate::member::{DAY, Hub, Member, principal_for};

/// A configured remote, as its schema reads it.
fn remote(more: Json) -> RemoteDaemonSpec {
    let mut remote = json!({ "id": "build-1", "destination": "ci@build-1.example.ts.net" });
    remote
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    RemoteDaemonSpec::parse(&remote).unwrap()
}

/// Every issue as `path: message`; none for what the schema takes.
fn issues<T: Parse>(value: Json) -> Vec<String> {
    let Err(error) = T::parse(&value) else { return vec![] };
    let issues = error.issues.iter();
    issues
        .map(|issue| format!("{}: {}", issue.dotted(), issue.message))
        .collect()
}

// ---------------------------------------------------------------------- the server's command

/// A config that omits it was written against a server whose CLI answers to the old name, and enrollment, its
/// listing and its revocation all go on reaching that, never a guessed other one.
#[test]
fn a_remotes_server_command_is_what_its_config_names_and_the_old_one_when_it_names_none() {
    let old = remote(json!({}));
    // rename-keep: an omitted command keeps naming the old CLI
    assert_eq!(
        remote_cli_command(&old, &["auth", "list", "--json"]),
        ["orca", "auth", "list", "--json"]
    );
    // rename-keep: an omitted command keeps naming the old CLI
    assert_eq!(
        remote_cli_command(&old, &["auth", "revoke", "--json"]),
        ["orca", "auth", "revoke", "--json"]
    );
    let named = remote(json!({ "serverCommand": "orrery" }));
    assert_eq!(
        remote_cli_command(&named, &["auth", "issue", "p"]),
        ["orrery", "auth", "issue", "p"]
    );
    let config = "/srv/orrery/orrery.config.yaml";
    let by_path = remote(json!({ "serverCommand": "/srv/orrery/orrery", "serverConfig": config }));
    assert_eq!(
        remote_cli_command(&by_path, &["auth", "list"]),
        ["/srv/orrery/orrery", "auth", "list", "--config", config]
    );
}

// ---------------------------------------------------------------------- a tailnet node

/// How the tunnel to a configured remote dials.
fn dialled(remote: &RemoteDaemonSpec) -> SshTunnelOptions {
    let mut options = SshTunnelOptions::new(remote_profile(remote).unwrap(), "known_hosts");
    tailnet_dial(&mut options);
    options
}

#[test]
fn dials_through_the_nodes_resolver_and_an_unbound_remote_at_its_destination() {
    let _on = only_features(&["tailnet-hosts"]);
    let bound = remote(json!({ "tailnet": { "node": "nBuild1" } }));
    assert!(dialled(&bound).resolve_host.is_some());
    assert!(dialled(&remote(json!({}))).resolve_host.is_none());
}

/// Bound or not: a daemon refuses such a login at once.
#[test]
fn knows_whose_login_approval_pages_count() {
    const NAMED: (&str, &str) = ("ORRERY_TAILNET_LOGIN_ORIGIN", "https://headscale.example.org");
    // The environment is read as the process was given it, so the check runs in one that was given this.
    if std::env::var(NAMED.0).as_deref() != Ok(NAMED.1) {
        let checked = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "remotes_config::knows_whose_login_approval_pages_count"])
            .env(NAMED.0, NAMED.1)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&checked.stdout);
        assert!(checked.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    let _on = only_features(&["tailnet-hosts"]);
    for remote in [remote(json!({ "tailnet": { "node": "nBuild1" } })), remote(json!({}))] {
        assert_eq!(dialled(&remote).approval_origins, [NAMED.1]);
    }
}

#[test]
fn binding_a_remote_or_binding_it_to_another_node_needs_enrolling_again() {
    let _on = only_features(&["tailnet-hosts"]);
    let route = |more: Json| route_of(&remote_profile(&remote(more)).unwrap());
    let unbound = route(json!({}));
    let bound = route(json!({ "tailnet": { "node": "nBuild1" } }));
    let renamed = route(json!({ "tailnet": { "node": "nBuild1", "name": "renamed" } }));
    let other = route(json!({ "tailnet": { "node": "nBuild2" } }));
    assert_eq!(bound, renamed);
    assert_ne!(unbound, bound);
    assert_ne!(bound, other);
}

// ---------------------------------------------------------------------- pools

fn boxes(ids: &[&str]) -> Json {
    let remote = |id: &&str| json!({ "id": id, "destination": format!("orrery@{id}") });
    ids.iter().map(remote).collect()
}

fn pool_agent(more: Json) -> Json {
    let mut agent = json!({ "id": "worker", "type": "orrery-daemon", "pool": "builders", "workflow": "build" });
    agent.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    agent
}

#[test]
fn accepts_a_pool_of_remotes_and_an_agent_that_targets_it() {
    let pools = json!([{ "id": "builders", "name": "Build boxes", "remotes": ["box-a", "box-b"] }]);
    let config = OrreryConfig::parse(&json!({
        "remotes": boxes(&["box-a", "box-b"]), "pools": pools, "agents": [pool_agent(json!({}))],
    }))
    .unwrap();
    assert_eq!(to_value(&config.pools), pools);
    let agent = &config.agents[0];
    assert_eq!((agent.pool.as_deref(), &agent.profile), (Some("builders"), &None));
    // And there are none by default.
    assert!(OrreryConfig::parse(&json!({})).unwrap().pools.is_empty());
}

#[test]
fn refuses_a_pool_with_a_member_that_is_no_remote_or_is_listed_twice_and_a_second_pool_of_the_same_id() {
    let refused = issues::<OrreryConfig>(json!({
        "remotes": boxes(&["box-a"]),
        "pools": [
            { "id": "builders", "remotes": ["box-a", "box-z", "box-a"] },
            { "id": "builders", "remotes": ["box-a"] },
        ],
    }));
    assert_eq!(
        refused,
        [
            "pools.0.remotes.1: no remotes[] entry has id box-z",
            "pools.0.remotes.2: remote box-a is listed twice in pool builders",
            "pools.1.id: duplicate pool id builders",
        ]
    );
}

#[test]
fn refuses_an_empty_pool_an_unknown_key_and_an_id_that_is_not_lowercase() {
    for (pool, issue) in [
        (
            json!({ "id": "builders", "remotes": [] }),
            "pools.0.remotes: Too small: expected array to have >=1 items",
        ),
        (
            json!({ "id": "builders", "remotes": ["box-a"], "drain": true }),
            "pools.0: Unrecognized key: \"drain\"",
        ),
        (
            json!({ "id": "Builders", "remotes": ["box-a"] }),
            "pools.0.id: use lowercase letters, digits and dashes",
        ),
    ] {
        let config = json!({ "remotes": boxes(&["box-a"]), "pools": [pool] });
        assert_eq!(issues::<OrreryConfig>(config), [issue]);
    }
}

#[test]
fn takes_draining_members_each_a_member_of_the_pool_and_listed_once() {
    let config = |remotes: Json, draining: Json| {
        json!({
            "remotes": boxes(&["box-a", "box-b"]),
            "pools": [{ "id": "builders", "remotes": remotes, "draining": draining }],
        })
    };
    let taken = OrreryConfig::parse(&config(json!(["box-a", "box-b"]), json!(["box-a"]))).unwrap();
    assert_eq!(json!(taken.pools[0].draining), json!(["box-a"]));
    assert_eq!(
        issues::<OrreryConfig>(config(json!(["box-a"]), json!(["box-b", "box-a", "box-a"]))),
        [
            "pools.0.draining.0: remote box-b is not a member of pool builders, so it cannot be draining there",
            "pools.0.draining.2: remote box-a is listed twice under draining in pool builders",
        ]
    );
    // Every member draining is valid: such a pool's steps are refused at dispatch.
    let all = config(json!(["box-a"]), json!(["box-a"]));
    assert!(issues::<OrreryConfig>(all).is_empty());
}

#[test]
fn refuses_an_agent_that_names_a_pool_there_is_none_of() {
    let config = json!({ "remotes": boxes(&["box-a"]), "agents": [pool_agent(json!({}))] });
    assert_eq!(
        issues::<OrreryConfig>(config),
        ["agents.0.pool: no pools[] entry has id builders"]
    );
}

#[test]
fn takes_a_remote_or_a_pool_on_a_delegating_agent_alone_never_both_and_never_neither() {
    for (agent, issue) in [
        (
            pool_agent(json!({ "profile": "box-a" })),
            "pool: an orrery-daemon agent delegates to one remote profile or one pool, not both",
        ),
        (
            json!({ "id": "worker", "type": "orrery-daemon", "workflow": "build" }),
            "profile: an orrery-daemon agent needs the remote profile it delegates to",
        ),
        // A pool agent's steps may each go to another member.
        (
            pool_agent(json!({ "sessionMode": "per-run" })),
            "sessionMode: a pool agent opens a session per step, so each step can go to a member with room and stay \
             with it; use sessionMode: per-step",
        ),
        (
            json!({ "id": "a", "command": "agent", "pool": "builders" }),
            "pool: pool applies only to type: orrery-daemon",
        ),
    ] {
        assert_eq!(issues::<AgentSpec>(agent), [issue]);
    }
}

// ---------------------------------------------------------------------- what a dashboard may do on a member

#[test]
fn a_dashboards_credential_holds_only_reads() {
    let held = PresetName::Dashboard.permissions();
    for permission in &held {
        assert!(permission.as_str().ends_with(".read"), "{permission}");
    }
    assert!(!held.contains(&Permission::ConfigRead));
}

/// Nothing to find.
struct NoResources;

#[async_trait(?Send)]
impl ResourceResolver for NoResources {
    async fn run(&self, _: &str) -> Result<Option<RunFacts>> {
        Ok(None)
    }
    async fn input_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _: &str) -> bool {
        false
    }
}

/// In a walk over every operation there is.
#[test]
fn a_dashboards_credential_is_refused_every_mutation_decision_and_configuration_method() {
    local(async {
        let _on = only_features(&["daemon-dashboard"]);
        let credentials = CredentialStore::in_memory().unwrap();
        let issued = credentials
            .issue(IssueOptions {
                principal: principal_for(Dashboard),
                preset: Some(PresetName::Dashboard),
                expires_at: Some(SystemClock.now() + DAY),
                ..Default::default()
            })
            .await
            .unwrap();
        let principal = credentials.authenticate(&issued.token).unwrap();
        let authorizer = Authorizer::new(AuthorizerOptions {
            audit: Some(Rc::new(MemoryAuditSink::default())),
            ..AuthorizerOptions::new(Rc::new(NoResources), OwnershipStore::in_memory())
        });
        let meta = RequestMeta::of(AuditTransport::Http);
        let (mut allowed, mut refused) = (vec![], vec![]);
        for (method, _) in OPERATIONS {
            match authorizer.check_operation(&principal, method, true, &meta) {
                Ok(()) => allowed.push(*method),
                Err(error) => {
                    assert_eq!(code_of(&error), "AUTH_FORBIDDEN", "{method}");
                    refused.push(*method);
                }
            }
        }

        // Everything it may call is a read: never audited as a mutation or a decision, never behind a
        // permission outside the preset.
        let reads = PresetName::Dashboard.permissions();
        for method in &allowed {
            let spec = operation(method).unwrap();
            let mut needed = spec.permission.iter().chain(spec.additional_permissions);
            assert!(
                spec.audit.is_none() && needed.all(|permission| reads.contains(permission)),
                "{method}"
            );
        }
        // And every mutation, decision and configuration method is among the refused.
        let writes = OPERATIONS.iter().filter(|(_, spec)| spec.audit.is_some()).count();
        assert!(writes > 40, "{writes}");
        let configures = |spec: &OperationSpec| {
            let permission = spec.permission.map_or("", |permission| permission.as_str());
            permission.starts_with("config.") || permission.ends_with(".write")
        };
        for (method, spec) in OPERATIONS {
            if spec.audit.is_some() || configures(spec) {
                assert!(refused.contains(method), "{method}");
            }
        }
        for method in [
            "remotes.enroll",
            "remotes.list",
            "runs.admit",
            "runs.cancel",
            "inputs.answer",
            "config.set",
        ] {
            assert!(refused.contains(&method), "{method}");
        }
        for method in [
            "hello",
            "operator.discover",
            "dashboard.overview",
            "dashboard.runs",
            "runs.list",
        ] {
            assert!(allowed.contains(&method), "{method}");
        }
    });
}

// ---------------------------------------------------------------------- a release from before purposes

/// The enrollment parser as it was before purposes (protocol 2.94), kept here: what a release rolled back to it
/// reads `auth/remotes/<id>.json` and its journal with.
mod before_purposes {
    use orrery_js::regexp;
    use serde::{Deserialize, Deserializer, Serialize};

    /// `.nullable()`: `null`, but never left out.
    fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(value: D) -> Result<Option<T>, D::Error> {
        Option::deserialize(value)
    }

    /// `.optional()`: left out, but never `null`.
    fn optional<'de, D: Deserializer<'de>, T: Deserialize<'de>>(value: D) -> Result<Option<T>, D::Error> {
        T::deserialize(value).map(Some)
    }

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Jump {
        destination: String,
        #[serde(deserialize_with = "nullable")]
        ssh_port: Option<i64>,
    }

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Route {
        destination: String,
        #[serde(deserialize_with = "nullable")]
        ssh_port: Option<i64>,
        #[serde(deserialize_with = "nullable")]
        jump: Option<Jump>,
        #[serde(deserialize_with = "nullable")]
        remote_port: Option<i64>,
        #[serde(deserialize_with = "nullable")]
        server_command: Option<String>,
        #[serde(deserialize_with = "nullable")]
        server_config: Option<String>,
        #[serde(default, deserialize_with = "optional", skip_serializing_if = "Option::is_none")]
        tailnet: Option<String>,
    }

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Record {
        version: i64,
        profile: String,
        route: Route,
        keys: String,
        workspace_id: String,
        principal_id: String,
        pub credential_id: String,
        enrolled_at: String,
        #[serde(default, deserialize_with = "optional", skip_serializing_if = "Option::is_none")]
        issued: Option<bool>,
        #[serde(default, deserialize_with = "optional", skip_serializing_if = "Option::is_none")]
        pub token_file: Option<String>,
        #[serde(default, deserialize_with = "optional", skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Entry {
        label: String,
        principal: String,
        #[serde(default, deserialize_with = "optional")]
        pub credential_id: Option<String>,
        #[serde(default, deserialize_with = "optional")]
        token_file: Option<String>,
        route: Route,
        keys: String,
        #[serde(default, deserialize_with = "optional")]
        workspace_id: Option<String>,
        #[serde(rename = "reason")]
        _reason: String,
        #[serde(rename = "since")]
        _since: String,
        #[serde(rename = "unresolved", default, deserialize_with = "optional")]
        _unresolved: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Journal {
        version: i64,
        pub entries: Vec<Entry>,
    }

    fn is_label(text: &str) -> bool {
        regexp!("^orrery-delegation-[a-z0-9][a-z0-9-]{0,62}-[0-9a-f]{16}$").test(text)
    }

    pub fn is_token_file(text: &str) -> bool {
        regexp!(r"^[a-z0-9][a-z0-9-]{0,62}\.[A-Za-z0-9_-]{12}\.token$").test(text)
    }

    fn is_credential_id(text: &str) -> bool {
        regexp!("^[A-Za-z0-9_-]{12}$").test(text)
    }

    impl Route {
        fn holds(&self) -> bool {
            !self.destination.is_empty()
                && self.jump.as_ref().is_none_or(|jump| !jump.destination.is_empty())
                && self.tailnet.as_ref().is_none_or(|tailnet| !tailnet.is_empty())
        }
    }

    impl Record {
        /// What the schema checks beside the shape.
        pub fn holds(&self) -> bool {
            let texts = [&self.profile, &self.keys, &self.workspace_id, &self.principal_id];
            let token_file = format!("{}.{}.token", self.profile, self.credential_id);
            self.version == 1
                && texts.iter().all(|text| !text.is_empty())
                && self.route.holds()
                && is_credential_id(&self.credential_id)
                && self.issued != Some(false)
                && self.token_file.as_deref().is_none_or(is_token_file)
                && self.label.as_deref().is_none_or(is_label)
                // issued, tokenFile and label go together
                && self.issued.is_some() == self.label.is_some()
                && (self.issued.is_none() || self.token_file.is_some())
                // tokenFile names this credential
                && self.token_file.as_ref().is_none_or(|named| *named == token_file)
        }
    }

    impl Journal {
        pub fn holds(&self) -> bool {
            let entry = |entry: &Entry| {
                let workspace_id = entry.workspace_id.as_ref();
                is_label(&entry.label)
                    && !entry.principal.is_empty()
                    && entry.credential_id.as_deref().is_none_or(is_credential_id)
                    && entry.token_file.as_deref().is_none_or(is_token_file)
                    && entry.route.holds()
                    && !entry.keys.is_empty()
                    && workspace_id.is_none_or(|workspace_id| !workspace_id.is_empty())
            };
            self.version == 1 && self.entries.iter().all(entry)
        }
    }
}

/// `factory` has that it still delegates under that record.
// No credential is issued by an enrollment on Windows (`durable_enrollment`), here and below.
#[cfg(unix)]
#[test]
fn an_older_release_reads_the_delegation_files_written_beside_a_dashboards() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let delegation = hub.enroll(&member, Delegation).await.unwrap();
        hub.enroll_again(&member, Dashboard, |_| {}).await.unwrap();
        // Leave work in both journals: a delegation rotation whose old credential the member will not revoke,
        // and the same for the dashboard.
        member.refuses_revoke.set(true);
        let rotate = |request: &mut IssueRequest| request.rotate = true;
        let rotated = hub.enroll_again(&member, Delegation, rotate).await.unwrap();
        hub.enroll_again(&member, Dashboard, rotate).await.unwrap();
        assert!(hub.has("member.json.pending-revoke") && hub.has("member.dashboard.json.pending-revoke"));

        // The previous parser reads the record and the journal exactly as this release left them.
        let record: before_purposes::Record = from_value(parse(&hub.read("member.json")).unwrap()).unwrap();
        assert!(record.holds());
        let now = read_enrollment(&hub.file("member.json"), Delegation).unwrap().unwrap();
        assert_eq!(to_value(&record), to_value(&now));
        assert_eq!(record.credential_id, rotated.credential_id);
        let journal: before_purposes::Journal =
            from_value(parse(&hub.read("member.json.pending-revoke")).unwrap()).unwrap();
        assert!(journal.holds());
        let pending: Vec<_> = journal.entries.into_iter().map(|entry| entry.credential_id).collect();
        assert_eq!(pending, [Some(delegation.credential_id)]);
        // The credential it would send is the one its record names, in a file it knows how to name.
        let token = hub.read(&record.token_file.unwrap());
        assert_eq!(credential_id_of(token.trim()), record.credential_id);

        // Nothing of another purpose is in a file that release opens, or under a name it could take for one of
        // its own generation files.
        let of_the_dashboard: Vec<String> = hub.files().into_iter().filter(|n| n.contains(".dashboard.")).collect();
        assert!(of_the_dashboard.len() >= 3, "{of_the_dashboard:?}");
        assert!(!of_the_dashboard.iter().any(|name| before_purposes::is_token_file(name)));
        for name in ["member.json", "member.json.pending-revoke"] {
            assert!(!hub.read(name).contains("dashboard"), "{name}");
        }
    });
}

#[cfg(unix)]
#[test]
fn never_reads_a_dashboards_record_as_a_delegation_one_nor_the_reverse() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        hub.enroll(&member, Delegation).await.unwrap();
        hub.enroll_again(&member, Dashboard, |_| {}).await.unwrap();
        let older = from_value::<before_purposes::Record>(parse(&hub.read("member.dashboard.json")).unwrap());
        assert!(older.is_err());
        for (name, purpose, says) in [
            (
                "member.dashboard.json",
                Delegation,
                "is a dashboard enrollment, not a delegation one",
            ),
            (
                "member.json",
                Dashboard,
                "is a delegation enrollment, not a dashboard one",
            ),
        ] {
            let error = read_enrollment(&hub.file(name), purpose).unwrap_err();
            assert_eq!(error.message(), format!("{} {says}", hub.file(name)));
        }
    });
}
