//! packages/daemon/test/ui-catalog-1965.test.ts
//!
//! Agent-designed UI's first two reads over the daemon (#1965): `ui.catalog` and
//! `ui.views.validate` through the real transports and guard, behind the experimental flag
//! `agent-ui` and the permission `ui.read`. Synthetic credentials only.

use std::collections::BTreeSet;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::SubscriptionSource;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialRecord, CredentialStore, granted_permissions};
use orrery_auth::operations::{ResourceKind, operation};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{
    Grant, Permission, PresetName, ResourceScope, RunScope, UI_PERMISSIONS, WORKSPACE_PERMISSIONS,
    owner_preset_permissions,
};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_base::{Json, Result, Subscription, json, system_clock};
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_js::{date, string};
use orrery_model::OrreryEvent;
use orrery_model::features::{FeatureContext, OptIns, feature_enabled_in, only_features};
use orrery_protocol::agent_ui_example::UI_EXAMPLE_SPEC;
use orrery_protocol::agent_ui_limits::UI_LIMITS;
use orrery_protocol::*;
use orrery_server::{MethodSources, methods_for};
use orrery_testkit::{assert_includes, local};

use crate::daemon::{Daemon, Serving, code, fixture, issue, preset, read};

/// Nothing to find: the daemon under test serves no store.
struct NoResources;

#[async_trait(?Send)]
impl ResourceResolver for NoResources {
    async fn run(&self, _run_id: &str) -> Result<Option<RunFacts>> {
        Ok(None)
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
        false
    }
}

/// An engine that never says anything: with a feed, the daemon serves its socket.
struct Quiet;

#[async_trait(?Send)]
impl SubscriptionSource for Quiet {
    fn subscribe(&self, _listener: Rc<dyn Fn(&OrreryEvent)>, _run_id: Option<&str>) -> Subscription {
        Subscription::none()
    }
    async fn events_range(&self, _run_id: &str, _after: Option<i64>, _limit: Option<i64>) -> Result<Vec<OrreryEvent>> {
        Ok(Vec::new())
    }
}

struct Tokens {
    owner: String,
    operator: String,
    viewer: String,
    client: String,
    /// The view grant by name on a restricted scope: an outside agent that may read nothing else.
    designer: String,
}

/// The `agent-ui` flag decides what an owner credential is issued with, so it is set before any is.
fn with(flag: bool, test: impl Future<Output = ()>) {
    let flags: &[&str] = if flag { &["agent-ui"] } else { &[] };
    let _on = only_features(flags);
    local(test);
}

async fn setup(capabilities: &[DaemonCapability]) -> (Daemon, Tokens, Rc<CredentialStore>) {
    let credentials = Rc::new(CredentialStore::in_memory().unwrap());
    let designer = ResourceScope {
        workflows: Grant::Only(vec!["build".to_owned()]),
        runs: RunScope::Owned,
        plans: None,
    };
    let tokens = Tokens {
        owner: preset(&credentials, "laptop", PresetName::Owner).await.token,
        operator: preset(&credentials, "ops", PresetName::Operator).await.token,
        viewer: preset(&credentials, "viewer", PresetName::Viewer).await.token,
        client: preset(&credentials, "bot", PresetName::Client).await.token,
        designer: issue(&credentials, "designer", &[Permission::UiRead], designer)
            .await
            .token,
    };
    let daemon = Daemon::start(Serving {
        sources: &|| {
            let mut sources = MethodSources::new("test", capabilities.to_vec());
            sources.source = Some(Rc::new(Quiet));
            sources
        },
        more: Default::default(),
        credentials: credentials.clone(),
        ownership: OwnershipStore::in_memory(),
        resolver: Rc::new(NoResources),
        audit: Rc::<MemoryAuditSink>::default(),
        views: None,
        clock: system_clock(),
    })
    .await;
    (daemon, tokens, credentials)
}

async fn writing() -> (Daemon, Tokens, Rc<CredentialStore>) {
    setup(&[DaemonCapability::RunsRead, DaemonCapability::RunsControl]).await
}

fn example() -> Json {
    parse(UI_EXAMPLE_SPEC).unwrap()
}

fn lists_both(methods: &[String]) -> bool {
    UI_CATALOG_METHODS
        .iter()
        .all(|method| methods.iter().any(|listed| listed == method))
}

fn lists_either(methods: &[String]) -> bool {
    UI_CATALOG_METHODS
        .iter()
        .any(|method| methods.iter().any(|listed| listed == method))
}

/// The distinct codes of a list of issues or warnings.
fn codes_of(issues: &Json) -> BTreeSet<&str> {
    issues
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| issue["code"].as_str().unwrap())
        .collect()
}

fn names(list: &Json) -> BTreeSet<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect()
}

mod with_the_agent_ui_flag_off {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn lists_neither_method_and_answers_neither_even_to_the_owner() {
        with(false, async {
            let (daemon, tokens, _) = writing().await;
            assert!(!lists_either(&daemon.methods_of(&tokens.owner).await));
            // The owner credential was issued without the grant, so the guard refuses before dispatch.
            for method in UI_CATALOG_METHODS {
                let params = if *method == UI_VIEWS_VALIDATE_METHOD {
                    json!({ "spec": {} })
                } else {
                    json!({})
                };
                let answer = daemon.call(&tokens.owner, method, params).await;
                assert_eq!(answer["ok"], json!(false));
                assert_eq!(code(&answer), "AUTH_FORBIDDEN");
            }
            daemon.close().await;
        });
    }

    #[test]
    fn answers_an_unknown_method_to_a_credential_that_holds_the_grant_by_name() {
        with(false, async {
            let (daemon, tokens, _) = writing().await;
            assert!(!lists_either(&daemon.methods_of(&tokens.designer).await));
            let answer = daemon.call(&tokens.designer, UI_CATALOG_METHOD, json!({})).await;
            assert_eq!(answer["ok"], json!(false));
            assert_eq!(code(&answer), "PROTOCOL_METHOD");
            daemon.close().await;
        });
    }

    #[test]
    fn issues_an_owner_credential_without_the_grant() {
        let granted = |flags: &[&str]| {
            let _on = only_features(flags);
            owner_preset_permissions().contains(&Permission::UiRead)
        };
        assert!(!granted(&[]));
        assert!(granted(&["agent-ui"]));
        // Another feature's flag does not bring it, nor does the incubating switch since promotion.
        assert!(!granted(&["tailnet-hosts"]));
        let env = |name: &str| match name {
            "ORRERY_EXPERIMENTAL" => Some("tailnet-hosts".to_owned()),
            "ORRERY_INCUBATING" => Some("agent-ui".to_owned()),
            _ => None,
        };
        let context = FeatureContext {
            env: Some(&env),
            opt_ins: Some(&OptIns::new()),
        };
        assert!(!feature_enabled_in("agent-ui", &context));
        // No preset holds it as written: only the owner's, as issued with the flag on.
        for preset in [
            PresetName::Owner,
            PresetName::Operator,
            PresetName::Viewer,
            PresetName::Client,
        ] {
            assert!(!preset.permissions().contains(&Permission::UiRead));
        }
    }
}

mod ui_catalog {
    use super::*;
    use pretty_assertions::assert_eq;

    /// `UI_LIMITS` as it is on the wire: every field its type has, under its TypeScript name.
    fn limits() -> Json {
        let text = format!("{UI_LIMITS:?}");
        let fields = text.strip_prefix("UiLimits { ").unwrap().strip_suffix(" }").unwrap();
        let fields = fields.split(", ").map(|field| {
            let (name, limit) = field.split_once(": ").unwrap();
            let mut words = name.split('_');
            let mut name = words.next().unwrap().to_owned();
            for word in words {
                name.extend(word[..1].chars().map(|first| first.to_ascii_uppercase()));
                name.push_str(&word[1..]);
            }
            (name, json!(limit.parse::<i64>().unwrap()))
        });
        Json::Object(fields.collect())
    }

    #[test]
    fn answers_the_owner_with_the_registries_this_build_enforces() {
        with(true, async {
            let (daemon, tokens, _) = writing().await;
            assert!(lists_both(&daemon.methods_of(&tokens.owner).await));
            let answer = daemon.call(&tokens.owner, UI_CATALOG_METHOD, json!({})).await;
            assert_eq!(answer["ok"], json!(true), "{answer:#}");
            let mut catalog = read(&UI_CATALOG_RESULT_SCHEMA, &answer["result"]);
            let as_of = catalog.as_object_mut().unwrap().shift_remove("asOf").unwrap();
            assert!(date::parse(as_of.as_str().unwrap()).is_some());
            assert_eq!(catalog, to_value(orrery_protocol::ui_catalog()));
            assert_eq!(catalog["limits"], limits());
            let sources = catalog["sources"].as_array().unwrap();
            let sources: BTreeSet<&str> = sources.iter().map(|source| source["id"].as_str().unwrap()).collect();
            assert_eq!(sources, UI_DATA_SOURCES.iter().map(|source| source.id).collect());
            // The example it hands an agent is a spec it would accept.
            let valid = validate_ui_spec(&catalog["example"], NewerMinor::Refuse).unwrap();
            assert!(valid.warnings.is_empty());
            assert_eq!(catalog["example"], example());
            daemon.close().await;
        });
    }

    #[test]
    fn answers_the_same_over_the_socket() {
        with(true, async {
            let (daemon, tokens, _) = writing().await;
            let mut http = daemon.call(&tokens.owner, UI_CATALOG_METHOD, json!({})).await;
            let mut socket = daemon.over_socket(&tokens.owner, UI_CATALOG_METHOD, json!({})).await;
            assert_eq!(socket["ok"], json!(true));
            for answer in [&mut http, &mut socket] {
                assert!(answer["result"].as_object_mut().unwrap().remove("asOf").is_some());
            }
            assert_eq!(socket["result"], http["result"]);
            daemon.close().await;
        });
    }

    #[test]
    fn refuses_params_it_does_not_take() {
        with(true, async {
            let (daemon, tokens, _) = writing().await;
            let params = json!({ "verbose": true });
            let answer = daemon.call(&tokens.owner, UI_CATALOG_METHOD, params).await;
            assert_eq!(answer["ok"], json!(false));
            assert_eq!(code(&answer), "PROTOCOL_MESSAGE");
            daemon.close().await;
        });
    }

    #[test]
    fn is_refused_to_a_credential_without_ui_read_and_no_bounded_preset_holds_it() {
        with(true, async {
            let (daemon, tokens, _) = writing().await;
            for token in [&tokens.operator, &tokens.viewer, &tokens.client] {
                assert!(!lists_either(&daemon.methods_of(token).await));
                let answer = daemon.call(token, UI_CATALOG_METHOD, json!({})).await;
                assert_eq!(answer["ok"], json!(false));
                assert_eq!(code(&answer), "AUTH_FORBIDDEN");
                let params = json!({ "spec": example() });
                let validate = daemon.call(token, UI_VIEWS_VALIDATE_METHOD, params).await;
                assert_eq!(code(&validate), "AUTH_FORBIDDEN");
            }
            daemon.close().await;
        });
    }

    #[test]
    fn answers_a_restricted_credential_that_holds_ui_read_by_name_and_nothing_more() {
        with(true, async {
            let (daemon, tokens, _) = writing().await;
            let methods = daemon.methods_of(&tokens.designer).await;
            assert!(lists_both(&methods));
            let catalog = daemon.call(&tokens.designer, UI_CATALOG_METHOD, json!({})).await;
            assert_eq!(catalog["ok"], json!(true));
            // The grant reads no run, plan or agent: every source's own method stays refused.
            for source in UI_DATA_SOURCES {
                assert!(
                    !methods.iter().any(|method| method == source.method),
                    "{}",
                    source.method
                );
                let answer = daemon.call(&tokens.designer, source.method, json!({})).await;
                assert_eq!(answer["ok"], json!(false), "{}", source.method);
                assert_eq!(code(&answer), "AUTH_FORBIDDEN", "{}", source.method);
            }
            daemon.close().await;
        });
    }

    #[test]
    fn is_answered_by_a_read_only_daemon() {
        with(true, async {
            let (daemon, tokens, _) = setup(&[DaemonCapability::RunsRead]).await;
            assert!(lists_both(&daemon.methods_of(&tokens.owner).await));
            let catalog = daemon.call(&tokens.owner, UI_CATALOG_METHOD, json!({})).await;
            assert_eq!(catalog["ok"], json!(true));
            let params = json!({ "spec": example() });
            let validate = daemon.call(&tokens.owner, UI_VIEWS_VALIDATE_METHOD, params).await;
            assert_eq!(validate["ok"], json!(true));
            daemon.close().await;
        });
    }
}

mod ui_views_validate {
    use super::*;
    use pretty_assertions::assert_eq;

    /// What the method answers, which is always a result and not an error.
    async fn validate(daemon: &Daemon, tokens: &Tokens, spec: Json, about: &str) -> Json {
        let params = json!({ "spec": spec });
        let answer = daemon.call(&tokens.owner, UI_VIEWS_VALIDATE_METHOD, params).await;
        assert_eq!(answer["ok"], json!(true), "{about}");
        read(&UI_VIEWS_VALIDATE_RESULT_SCHEMA, &answer["result"])
    }

    #[test]
    fn accepts_every_valid_fixture_and_answers_the_spec_it_read() {
        with(true, async {
            let (daemon, tokens, _) = writing().await;
            let manifest = fixture("manifest.json");
            for case in manifest["valid"].as_array().unwrap() {
                let file = case["file"].as_str().unwrap();
                let spec = fixture(file);
                let result = validate(&daemon, &tokens, spec.clone(), file).await;
                assert_eq!(result["valid"], json!(true), "{file}");
                assert_eq!(result["spec"], spec, "{file}");
                let mut warned: Vec<&str> = result["warnings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|warning| warning["code"].as_str().unwrap())
                    .collect();
                warned.sort_unstable();
                let mut expected: Vec<&str> = case["warnings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|warning| warning.as_str().unwrap())
                    .collect();
                expected.sort_unstable();
                assert_eq!(warned, expected, "{file}");
            }
            daemon.close().await;
        });
    }

    #[test]
    fn answers_every_invalid_fixture_with_its_issue_codes_as_a_result_and_not_an_error() {
        with(true, async {
            let (daemon, tokens, _) = writing().await;
            let manifest = fixture("manifest.json");
            let invalid = manifest["invalid"].as_array().unwrap();
            assert!(invalid.len() > 40);
            for case in invalid {
                let file = case["file"].as_str().unwrap();
                let result = validate(&daemon, &tokens, fixture(file), file).await;
                assert_eq!(result["valid"], json!(false), "{file}");
                assert_eq!(codes_of(&result["issues"]), names(&case["codes"]), "{file}");
                for issue in result["issues"].as_array().unwrap() {
                    assert!(!issue["message"].as_str().unwrap().is_empty(), "{file}");
                }
            }
            daemon.close().await;
        });
    }

    #[test]
    fn answers_the_same_over_the_socket() {
        with(true, async {
            let (daemon, tokens, _) = writing().await;
            let over_socket = async |spec: Json| {
                let params = json!({ "spec": spec });
                let answer = daemon
                    .over_socket(&tokens.owner, UI_VIEWS_VALIDATE_METHOD, params)
                    .await;
                read(&UI_VIEWS_VALIDATE_RESULT_SCHEMA, &answer["result"])
            };
            let good = over_socket(example()).await;
            assert_includes(&good, json!({ "valid": true, "warnings": [] }));
            let bad = over_socket(fixture("invalid/unknown-kind-button.json")).await;
            assert_includes(&bad, json!({ "valid": false }));
            daemon.close().await;
        });
    }

    #[test]
    fn treats_what_it_is_given_as_data_a_spec_that_is_not_one_is_an_answer() {
        with(true, async {
            let (daemon, tokens, _) = writing().await;
            for spec in [
                Json::Null,
                json!(7),
                json!("{}"),
                json!([]),
                json!({ "root": { "kind": "script", "src": "https://example.invalid/x.js" } }),
            ] {
                let about = stringify(&spec);
                let result = validate(&daemon, &tokens, spec, &about).await;
                assert_eq!(result["valid"], json!(false), "{about}");
            }
            // A spec past the size limit is refused by the limit, without its content being read back.
            let mut big = example();
            big["summary"] = json!("x".repeat(UI_LIMITS.spec_bytes as usize));
            let result = validate(&daemon, &tokens, big, "too large").await;
            assert_includes(&result, json!({ "valid": false, "issues": [{ "code": "too-large" }] }));
            assert!(string::len(&stringify(&result)) < 1000);
            daemon.close().await;
        });
    }

    #[test]
    fn refuses_params_beside_the_spec() {
        with(true, async {
            let (daemon, tokens, _) = writing().await;
            let params = json!({ "spec": example(), "save": true });
            let answer = daemon.call(&tokens.owner, UI_VIEWS_VALIDATE_METHOD, params).await;
            assert_eq!(answer["ok"], json!(false));
            assert_eq!(code(&answer), "PROTOCOL_MESSAGE");
            daemon.close().await;
        });
    }
}

mod the_ui_read_grant {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn is_what_both_methods_need_and_writes_nothing() {
        for method in UI_CATALOG_METHODS {
            let operation = operation(method).unwrap();
            assert_eq!(operation.permission, Some(Permission::UiRead), "{method}");
            assert_eq!(operation.resource, ResourceKind::Nothing, "{method}");
            assert!(operation.additional_permissions.is_empty(), "{method}");
            assert_eq!(operation.audit, None, "{method}");
            assert!(DISCOVERY_ADDED_AFTER_2_36.contains(method), "{method}");
        }
        // `legacyOperations`, which leaves with the operator reads: the methods an earlier client knows.
        let known = [UI_CATALOG_METHODS, &["runs.list"]].concat();
        let known: Vec<&str> = known
            .into_iter()
            .filter(|method| !DISCOVERY_ADDED_AFTER_2_36.contains(method))
            .collect();
        assert_eq!(known, ["runs.list"]);
        assert!(UI_PERMISSIONS.contains(&Permission::UiRead));
        // Not workspace-wide: it shows nothing of the workspace, so a restricted scope may hold it.
        for permission in UI_PERMISSIONS {
            assert!(!WORKSPACE_PERMISSIONS.contains(permission));
        }
    }

    #[test]
    fn names_for_every_data_source_a_method_the_daemon_guards_under_the_same_permission() {
        for source in UI_DATA_SOURCES {
            let operation = operation(source.method).unwrap_or_else(|| panic!("{}", source.id));
            let permission = operation.permission.map(Permission::as_str);
            assert_eq!(permission, Some(source.permission), "{}", source.id);
            // A view reads; no source goes through a method the daemon audits as a change.
            assert_eq!(operation.audit, None, "{}", source.id);
        }
    }

    /// A listed credential as its record, for what is asked of a record: the secret is not listed.
    fn record(credentials: &CredentialStore, principal: &str) -> CredentialRecord {
        let info = credentials
            .list()
            .into_iter()
            .find(|info| info.principal == principal)
            .unwrap();
        let mut record = to_value(&info);
        record["secretSha256"] = json!("0".repeat(64));
        from_value(record).unwrap()
    }

    #[test]
    fn is_kept_apart_from_a_records_permissions_so_an_earlier_release_still_reads_the_file() {
        with(true, async {
            let (daemon, _, credentials) = writing().await;
            daemon.close().await;
            let ui_read = Permission::UiRead;
            let owner = record(&credentials, "laptop");
            let designer = record(&credentials, "designer");
            for record in [&owner, &designer] {
                assert!(!record.permissions.contains(&ui_read));
                assert!(record.ui_permissions.as_ref().unwrap().contains(&ui_read));
                assert!(granted_permissions(record).contains(&ui_read));
            }
            assert_eq!(designer.ui_permissions, Some(vec![ui_read]));
            // A record that names it only in `permissions` (hand-edited) grants nothing by it.
            // (Only the ui grant is asserted: with other flags on, the owner's other grant fields stay.)
            let hand_edited = granted_permissions(&CredentialRecord {
                permissions: vec![Permission::RunsRead, ui_read],
                ui_permissions: None,
                ..owner
            });
            assert!(hand_edited.contains(&Permission::RunsRead));
            assert!(!hand_edited.contains(&ui_read));
            let viewer = record(&credentials, "viewer");
            assert_eq!(viewer.ui_permissions, None);
            assert!(!granted_permissions(&viewer).contains(&ui_read));
        });
    }

    #[test]
    fn reads_a_record_that_names_a_ui_grant_this_build_does_not_know_as_holding_none_by_it() {
        // What a build before the grants were split wrote for an owner: `ui.write` is no longer a name.
        let stored = json!({
            "id": "old000000001",
            "principal": "laptop",
            "secretSha256": "0".repeat(64),
            "permissions": ["runs.read"],
            "scope": { "workflows": "*", "runs": "all" },
            "uiPermissions": ["ui.read", "ui.write", "ui.everything"],
            "createdAt": "2026-12-01T00:00:00.000Z",
        });
        // The file is still read, and the unknown names grant nothing: no write of any kind.
        let parsed: CredentialRecord = from_value(stored).unwrap();
        assert_eq!(parsed.ui_permissions, Some(vec![Permission::UiRead]));
        assert_eq!(granted_permissions(&parsed), [Permission::RunsRead, Permission::UiRead]);
    }

    #[test]
    fn mounts_nothing_on_a_daemon_without_reads() {
        let _on = only_features(&["agent-ui"]);
        let table = methods_for(&Rc::new(MethodSources::new("0.0.0", Vec::new())));
        assert_eq!(table.keys().collect::<Vec<_>>(), ["hello"]);
    }
}
