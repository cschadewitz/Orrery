//! `permissions.saveJudgedRule` (protocol 2.12, #701): the app's save method for a plain-language rule,
//! over a real config directory. The rule lands in the sidecar as version 4, the effective typed policy
//! `config.get` reports is unchanged, and `config.changed` announces the write. Then `config.set`, which
//! needs the same authority to change such a rule.
//!
//! Ported from packages/daemon/test/save-judged-rule-701.test.ts. Its case over the method table is in
//! orrery-server's tests.

use std::cell::{Cell, RefCell};
use std::fmt::Debug;
use std::path::Path;
use std::rc::Rc;

use orrery_base::{ErrorCode, FakeClock, Json, OrreryError, Result, json};
use orrery_config::{Check, ConfigModel, ConfigModelOptions};
use orrery_guards::permissions::{PolicyLoad, load_effective_permission_policy};
use orrery_js::date;
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::AgentSpec;
use orrery_protocol::{
    ConfigDocument, ConfigSetResult, EffectiveAgentPolicy, PERMISSIONS_SAVE_JUDGED_RULE_PARAMS_SCHEMA,
    PERMISSIONS_SAVE_JUDGED_RULE_RESULT_SCHEMA, PermissionsSaveJudgedRuleResult,
    PermissionsSaveJudgedRuleResultOutcome, ProtocolFault, ProtocolOnlyErrorCode,
};
use orrery_schema::Parse;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

const CONFIG: &str = "version: 1
agents:
  - id: claude
    command: claude-code
    permissions:
      default: ask
";

/// What makes `CONFIG` one with a judged rule.
const JUDGED_IN_CONFIG: &str = r#"      rules:
        - match: { kind: read, scope: workspace }
          judge: { criterion: "Reading the docs." }
"#;

const CONFIG_FILE: &str = "orrery.config.yaml";
const SIDECAR: &str = "orrery.permissions.json";

struct Workspace {
    dir: TempWorkspace,
    model: Rc<ConfigModel>,
}

impl Workspace {
    fn new() -> Self {
        let dir = TempWorkspace::with_config(CONFIG);
        let text = |path: &Path| path.to_str().expect("a path").to_owned();
        let model = ConfigModel::new(ConfigModelOptions {
            config_dir: text(dir.path()),
            config_file: Some(text(&dir.join(CONFIG_FILE))),
            clock: Some(Rc::new(FakeClock::at(at("2026-11-23T12:00:00.000Z")))),
            ..Default::default()
        });
        Workspace { dir, model }
    }

    async fn save(&self, params: Json, authorize: Option<Check>) -> Result<PermissionsSaveJudgedRuleResult> {
        self.model
            .save_judged_rule(from_value(params).expect("params"), authorize)
            .await
    }

    /// `config.set` of a whole document's text.
    async fn set(
        &self,
        document: &str,
        expected_revision: &str,
        text: &str,
        authorize: Option<Check>,
        authorize_judged: Option<Check>,
    ) -> Result<ConfigSetResult> {
        let params = json!({ "document": document, "expectedRevision": expected_revision, "text": text });
        let params = from_value(params).expect("params");
        self.model.set(params, authorize, authorize_judged).await
    }

    /// `config.set` of the sidecar with what this authority says.
    async fn set_sidecar(&self, expected_revision: &str, text: &str, by: &Authority) -> Result<ConfigSetResult> {
        let (plain, judged) = (Some(by.plain()), Some(by.judged()));
        self.set("permissions", expected_revision, text, plain, judged).await
    }

    async fn claude(&self) -> EffectiveAgentPolicy {
        let view = self.model.get(None, true).await.expect("the configuration");
        view.effective.agents["claude"].clone()
    }

    #[track_caller]
    fn wrote_no_sidecar(&self) {
        assert!(!self.dir.join(SIDECAR).exists());
    }

    fn sidecar(&self) -> Json {
        parse(&self.dir.read(SIDECAR)).expect("JSON")
    }

    fn sidecar_rules(&self) -> Json {
        self.sidecar()["agents"]["claude"]["rules"].clone()
    }
}

fn at(iso: &str) -> i64 {
    date::parse(iso).expect("a date")
}

fn rule() -> Json {
    json!({
        "agentId": "claude",
        "match": { "kind": "read", "scope": "workspace" },
        "criterion": "Reading source, tests and docs, but never .env files.",
    })
}

/// `rule()` with these fields in place of its own.
fn rule_with(fields: Json) -> Json {
    let mut rule = rule();
    let (Json::Object(rule_fields), Json::Object(fields)) = (&mut rule, fields) else {
        panic!("both are objects");
    };
    rule_fields.extend(fields);
    rule
}

#[track_caller]
fn refused<T: Debug>(result: Result<T>, code: ErrorCode) {
    let error = result.expect_err("a refusal");
    assert!(error.is(code), "{error:?}");
}

#[track_caller]
fn refused_saying<T: Debug>(result: Result<T>, message: &str) {
    let error = result.expect_err("a refusal");
    assert!(error.message().contains(message), "{error:?}");
}

#[test]
fn saves_the_rule_to_a_version_4_sidecar_stamped_on_the_daemons_clock() {
    local(async {
        let workspace = Workspace::new();
        let hour = 60 * 60 * 1000;
        let saved = workspace.save(rule_with(json!({ "durationMs": hour })), None).await;
        let result = to_value(&saved.expect("saved"));
        assert_eq!(
            PERMISSIONS_SAVE_JUDGED_RULE_RESULT_SCHEMA.parse(&result).unwrap(),
            json!({
                "agentId": "claude",
                "ruleId": "sidecar:0",
                "outcome": "added",
                "expiresAt": "2026-11-23T13:00:00.000Z",
                "asOf": "2026-11-23T12:00:00.000Z",
            })
        );
        assert_eq!(workspace.sidecar()["version"], json!(4));
        assert_eq!(
            workspace.sidecar_rules(),
            json!([{
                "match": rule()["match"],
                "judge": { "criterion": rule()["criterion"] },
                "addedAt": "2026-11-23T12:00:00.000Z",
                "expiresAt": "2026-11-23T13:00:00.000Z",
            }])
        );
        // The session's loader reads it as a judged rule, after nothing typed.
        let agent = json!({ "id": "claude", "command": "x", "permissions": { "default": "ask" } });
        let agent = AgentSpec::parse(&agent).unwrap();
        let clock = FakeClock::at(at("2026-11-23T12:30:00.000Z"));
        let load = PolicyLoad {
            clock: Some(&clock),
            ..Default::default()
        };
        let sidecar = workspace.model.path_of(ConfigDocument::Permissions).to_owned();
        let policy = load_effective_permission_policy(&agent.id, &agent.permissions, &[sidecar], load)
            .await
            .unwrap();
        let ids: Vec<&str> = policy.judged.iter().map(|rule| &*rule.rule_id).collect();
        assert_eq!(ids, ["sidecar:0"]);
    });
}

#[test]
fn leaves_the_typed_effective_policy_as_it_was_and_announces_the_write() {
    local(async {
        let workspace = Workspace::new();
        let before = workspace.claude().await;
        let heard = Rc::new(RefCell::new(Vec::new()));
        let hears = heard.clone();
        let _heard = workspace
            .model
            .on_change(move |change| hears.borrow_mut().push(change.document));
        workspace.save(rule(), None).await.unwrap();
        // The typed rules are as they were; the saved rule is listed apart from them (#701).
        let after = workspace.claude().await;
        assert_eq!(after.rules, before.rules);
        assert_eq!(after.default, before.default);
        assert_eq!(
            to_value(&after.judged),
            json!([{
                "ruleId": "sidecar:0",
                "source": "permissions",
                "match": rule()["match"],
                "criterion": rule()["criterion"],
                "addedAt": "2026-11-23T12:00:00.000Z",
            }])
        );
        assert!(heard.take().contains(&ConfigDocument::Permissions));
        let again = workspace.save(rule(), None).await.unwrap();
        assert_eq!(again.outcome, PermissionsSaveJudgedRuleResultOutcome::AlreadyPresent);
        assert!(heard.borrow().is_empty());
    });
}

#[test]
fn refuses_an_agent_the_configuration_does_not_declare_and_writes_nothing() {
    local(async {
        let workspace = Workspace::new();
        let saved = workspace.save(rule_with(json!({ "agentId": "nobody" })), None).await;
        refused(saved, ErrorCode::AgentNotFound);
        workspace.wrote_no_sidecar();
    });
}

#[test]
fn refuses_a_path_outside_the_workspace() {
    local(async {
        let outside = json!({ "match": { "kind": "read", "path": "../other/secret.txt" } });
        let saved = Workspace::new().save(rule_with(outside), None).await;
        refused(saved, ErrorCode::ConfigInvalid);
    });
}

#[test]
fn refuses_the_same_invalid_rule_through_a_whole_file_config_set() {
    local(async {
        let row = json!({ "match": { "kind": "read", "path": "/etc/passwd" }, "judge": { "criterion": "x" } });
        let text = sidecar_text(&[&row], 4);
        let set = Workspace::new().set("permissions", "", &text, None, None).await;
        refused(set, ErrorCode::ConfigInvalid);
    });
}

#[test]
fn checks_authority_before_and_under_the_lock() {
    local(async {
        let workspace = Workspace::new();
        let calls = Rc::new(Cell::new(0));
        let asked = calls.clone();
        let authorize: Check = Rc::new(move || {
            asked.set(asked.get() + 1);
            let revoked = asked.get() > 1;
            Box::pin(async move {
                if revoked {
                    return Err(OrreryError::plain("revoked"));
                }
                Ok(())
            })
        });
        refused_saying(workspace.save(rule(), Some(authorize)).await, "revoked");
        assert_eq!(calls.get(), 2);
        workspace.wrote_no_sidecar();
    });
}

#[test]
fn takes_only_the_kinds_the_judged_lane_can_open_for_and_no_command_over_the_wire() {
    let takes = |fields: Json| {
        PERMISSIONS_SAVE_JUDGED_RULE_PARAMS_SCHEMA
            .safe_parse(&rule_with(fields))
            .is_ok()
    };
    assert!(takes(json!({ "match": { "kind": "read" } })));
    assert!(takes(json!({ "match": { "kind": "search", "pathPrefix": "docs/" } })));
    assert!(!takes(json!({ "match": {} })));
    assert!(!takes(json!({ "match": { "kind": "edit" } })));
    assert!(!takes(json!({ "match": { "kind": "execute" } })));
    assert!(!takes(json!({ "match": { "kind": "read", "command": "cat x" } })));
    assert!(!takes(json!({ "criterion": " " })));
    assert!(!takes(json!({ "durationMs": 91 * 86_400_000_i64 })));
}

// ---------------------------- config.set and judged rules (#701 review: same authority on both routes)

fn typed() -> Json {
    json!({ "match": { "kind": "read", "path": "README.md" }, "decision": "allow" })
}

fn judged() -> Json {
    json!({ "match": { "kind": "read", "scope": "workspace" }, "judge": { "criterion": "Reading the docs." } })
}

fn sidecar_text(rules: &[&Json], version: i64) -> String {
    stringify(&json!({ "version": version, "agents": { "claude": { "rules": rules } } }))
}

/// `config.write` and `config.read`, and a separate judged authority that refuses unless granted.
struct Authority {
    grant: bool,
    judged_calls: Rc<Cell<u32>>,
}

impl Authority {
    fn new(grant: bool) -> Self {
        let judged_calls = Rc::default();
        Authority { grant, judged_calls }
    }

    fn plain(&self) -> Check {
        Rc::new(|| Box::pin(async { Ok(()) }))
    }

    fn judged(&self) -> Check {
        let (grant, calls) = (self.grant, self.judged_calls.clone());
        Rc::new(move || {
            calls.set(calls.get() + 1);
            Box::pin(async move {
                if !grant {
                    return Err(OrreryError::plain("missing-permission:permissions.grant"));
                }
                Ok(())
            })
        })
    }
}

const GRANT: &str = "permissions.grant";

#[test]
fn needs_the_grant_to_add_change_or_remove_a_judged_rule_through_the_whole_document() {
    local(async {
        let workspace = Workspace::new();
        let with_judged = sidecar_text(&[&judged()], 4);
        let without = Authority::new(false);
        refused_saying(workspace.set_sidecar("", &with_judged, &without).await, GRANT);
        workspace.wrote_no_sidecar();

        let owner = Authority::new(true);
        let added = workspace.set_sidecar("", &with_judged, &owner).await.unwrap();
        // Before the lock, then under it before the compare and again before the rename.
        assert!(owner.judged_calls.get() >= 3, "{}", owner.judged_calls.get());

        let revision = &added.document.revision;
        let mut edited = judged();
        edited["judge"]["criterion"] = json!("Reading anything.");
        let edited = sidecar_text(&[&edited], 4);
        refused_saying(workspace.set_sidecar(revision, &edited, &without).await, GRANT);
        let removed = sidecar_text(&[], 1);
        refused_saying(workspace.set_sidecar(revision, &removed, &without).await, GRANT);
        assert_eq!(workspace.sidecar_rules(), json!([judged()]));
    });
}

#[test]
fn keeps_ordinary_grants_and_unrelated_edits_on_config_write_alone_judged_rows_untouched() {
    local(async {
        let workspace = Workspace::new();
        let owner = Authority::new(true);
        let first = workspace.set_sidecar("", &sidecar_text(&[&judged()], 4), &owner).await;
        let revision = first.unwrap().document.revision;
        let without = Authority::new(false);
        let both = sidecar_text(&[&typed(), &judged()], 4);
        workspace.set_sidecar(&revision, &both, &without).await.unwrap();
        assert_eq!(without.judged_calls.get(), 0);
        assert_eq!(workspace.sidecar_rules(), json!([typed(), judged()]));

        // A typed-only sidecar never needs it either.
        let fresh = Workspace::new();
        let typed_only = sidecar_text(&[&typed()], 1);
        fresh.set_sidecar("", &typed_only, &without).await.unwrap();
        assert_eq!(without.judged_calls.get(), 0);
    });
}

#[test]
fn needs_the_grant_for_a_judged_rule_written_into_the_config_file_too() {
    local(async {
        let workspace = Workspace::new();
        let without = Authority::new(false);
        let current = workspace.model.read(ConfigDocument::Config).await.unwrap();
        let text = format!("{CONFIG}{JUDGED_IN_CONFIG}");
        let (plain, judged) = (Some(without.plain()), Some(without.judged()));
        let set = workspace.set("config", &current.revision, &text, plain, judged).await;
        refused_saying(set, GRANT);
        assert_eq!(workspace.dir.read(CONFIG_FILE), CONFIG);
    });
}

/// JSON writes these limits as `null`, which the judge reads as its default.
#[test]
fn needs_the_grant_to_turn_a_judge_limit_that_is_no_number_into_its_default() {
    local(async {
        let text = |limit: &str| {
            format!(
                "{CONFIG}review:\n  plainRules:\n    enabled: true\n    \
                 judge: {{ provider: {{ kind: acp }}, limits: {{ maxCallsPerDay: {limit} }} }}\n"
            )
        };
        let limits = [".inf", "-.inf", ".nan", "null"];
        for (from, to) in limits.iter().flat_map(|from| limits.map(|to| (*from, to))) {
            let workspace = Workspace::new();
            workspace.dir.write(CONFIG_FILE, &text(from));
            let current = workspace.model.read(ConfigDocument::Config).await.unwrap();
            let without = Authority::new(false);
            let (plain, judged) = (Some(without.plain()), Some(without.judged()));
            let next = format!("{}# edited\n", text(to));
            let set = workspace.set("config", &current.revision, &next, plain, judged).await;
            if from == to {
                assert!(set.unwrap().written, "{from}");
                assert_eq!(without.judged_calls.get(), 0);
            } else {
                refused_saying(set, GRANT);
                assert_eq!(workspace.dir.read(CONFIG_FILE), text(from), "{from} to {to}");
            }
        }
    });
}

#[test]
fn needs_the_grant_to_repair_an_unreadable_sidecar_into_one_with_judged_rules_not_into_one_without() {
    local(async {
        let workspace = Workspace::new();
        // A judged row in a version-3 file: the reader refuses the file, so no judged rule is in force.
        let unreadable = sidecar_text(&[&typed(), &judged()], 3);
        workspace.dir.write(SIDECAR, &unreadable);
        let before = workspace.model.read(ConfigDocument::Permissions).await.unwrap();
        let without = Authority::new(false);
        // Same row text, now readable: that brings a judged rule into force.
        let readable = sidecar_text(&[&typed(), &judged()], 4);
        refused_saying(
            workspace.set_sidecar(&before.revision, &readable, &without).await,
            GRANT,
        );
        assert_eq!(workspace.dir.read(SIDECAR), unreadable);
        // Repaired to typed rules only: nothing judged comes into force, so config.write is enough.
        let typed_only = sidecar_text(&[&typed()], 1);
        workspace
            .set_sidecar(&before.revision, &typed_only, &without)
            .await
            .unwrap();
        assert_eq!(without.judged_calls.get(), 1);
        assert_eq!(workspace.sidecar_rules(), json!([typed()]));
    });
}

#[test]
fn fences_a_config_write_against_the_file_it_replaces_so_a_stale_ordinary_edit_cannot_drop_a_judged_change() {
    local(async {
        let workspace = Workspace::new();
        let config_file = workspace.dir.join(CONFIG_FILE);
        let with_judged = format!("{CONFIG}{JUDGED_IN_CONFIG}");
        let current = workspace.model.read(ConfigDocument::Config).await.unwrap();
        // A judged change lands after this write was decided under the lock and before its rename.
        let (calls, lands) = (Cell::new(0), with_judged.clone());
        let plain: Check = Rc::new(move || {
            calls.set(calls.get() + 1);
            if calls.get() == 4 {
                std::fs::write(&config_file, &lands).expect("the judged change");
            }
            Box::pin(async { Ok(()) })
        });
        let judged: Check = Rc::new(|| Box::pin(async { Ok(()) }));
        let text = format!("{CONFIG}# an ordinary edit\n");
        let set = workspace
            .set("config", &current.revision, &text, Some(plain), Some(judged))
            .await;
        let error = set.expect_err("a refusal");
        let fault = ProtocolFault::of(&error).unwrap_or_else(|| panic!("{error:?}"));
        assert_eq!(fault.code, ProtocolOnlyErrorCode::ConfigStale);
        assert_eq!(workspace.dir.read(CONFIG_FILE), with_judged);
    });
}
