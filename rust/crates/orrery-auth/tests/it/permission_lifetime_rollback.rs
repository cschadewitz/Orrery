//! `packages/daemon/test/permission-lifetime-rollback.test.ts`.
//!
//! #702: a rule with a lifetime must never be read by a released 0.7.x binary as a grant with no end.
//! Those releases read version 1 and strip `expiresAt`; this build writes any timed rule as version 3,
//! which they refuse. The released code under test is the port in `released` below.

use std::cell::{Cell, RefCell};
use std::path::Path;

use orrery_base::{Clock, ErrorCode};
use orrery_contracts::acp::RequestPermissionRequest;
use orrery_guards::permissions::{
    AlwaysDecision, PermissionEvalContext, PolicyLoad, RecordAlwaysOptions, ReplacePolicyOptions, SidecarLock,
    decide_permission, load_effective_permission_policy, permission_policy_path, read_permission_policy_file,
    record_always_decision, replace_permission_policy_file,
};
use orrery_guards::policy_call::{PolicyCall, policy_call_from_acp};
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::permission::PermissionPolicy;
use orrery_model::{AGENT_SPEC_SCHEMA, AgentSpec, PermissionDecision};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::support::run;

/// The permission sidecar reader and replace guard exactly as released in 0.7.0 (dc04a72a) and 0.7.1
/// (515fe2b2), which are identical here: a port of
/// `packages/daemon/test/fixtures/released-0.7-permission-reader.ts`, the verbatim copy from that tag. It
/// shows what an older binary does with a sidecar this build writes. Do not update it to match the
/// current code: its whole value is that it does not.
mod released {
    use orrery_base::{ErrorCode, NodeResult, OrreryError, Result};
    use orrery_js::json::{from_value, parse};
    use orrery_model::permission::{
        ConfiguredPermissionPolicy, PermissionPolicy, effective_permission_policy, is_wildcard_permission_rule,
    };
    use orrery_model::{PERMISSION_RULE_SCHEMA, PermissionDecision, PermissionRule};
    use orrery_schema::{Keys, Kind, Node, Object, Rest, Schema};
    use serde_json::{Value, json};

    fn defaulted(of: Schema, value: Value) -> Schema {
        Schema::build(Node::new(Kind::Default { of, value }))
    }

    fn optional_text() -> Schema {
        Schema::build(Node::new(Kind::Optional(Schema::build(Node::new(Kind::String)))))
    }

    fn object(shape: Vec<(&str, Schema)>) -> Schema {
        let shape = shape
            .into_iter()
            .map(|(name, field)| (name.to_owned(), field))
            .collect();
        Schema::build(Node::new(Kind::Object(Object::new(shape, Rest::Dropped))))
    }

    /// `PermissionPolicyFileSchema`.
    fn policy_file_schema() -> Schema {
        let recorded = PERMISSION_RULE_SCHEMA
            .extend("addedAt", optional_text())
            .extend("grantedFor", optional_text());
        let rules = defaulted(Schema::build(Node::new(Kind::Array(recorded))), json!([]));
        let agents = Schema::build(Node::new(Kind::Record {
            key: Schema::build(Node::new(Kind::String)),
            value: object(vec![("rules", rules)]),
            keys: Keys::Any,
        }));
        let version = Schema::build(Node::new(Kind::Literal(vec![json!(1)])));
        object(vec![
            ("version", defaulted(version, json!(1))),
            ("agents", defaulted(agents, json!({}))),
        ])
    }

    /// `None` for a file that is not there.
    fn text_of(file: &str) -> Result<Option<String>> {
        match std::fs::read_to_string(file).node("open", file) {
            Err(error) if error.is_errno("ENOENT") => Ok(None),
            text => text.map(Some),
        }
    }

    pub fn read_permission_policy_file(file: &str) -> Result<Value> {
        let text = text_of(file)?.unwrap_or_default();
        if text.trim().is_empty() {
            return Ok(json!({ "version": 1, "agents": {} }));
        }
        let invalid = |message: &str| OrreryError::new(ErrorCode::ConfigInvalid, format!("{file}: {message}"));
        let raw = parse(&text).map_err(|error| invalid(&error.to_string()))?;
        policy_file_schema()
            .safe_parse(&raw)
            .map_err(|error| invalid(error.issues.first().map_or("invalid", |issue| &issue.message)))
    }

    fn permission_overlay_for(doc: &Value, agent_id: &str) -> Vec<PermissionRule> {
        let rules = doc["agents"].get(agent_id).and_then(|agent| agent["rules"].as_array());
        let rules = rules.into_iter().flatten().map(|rule| {
            from_value::<PermissionRule>(json!({ "match": rule["match"], "decision": rule["decision"] })).unwrap()
        });
        rules.filter(|rule| !is_wildcard_permission_rule(rule)).collect()
    }

    /// The released session passes `on_unreadable`, so an unreadable file is skipped with later allows
    /// capped.
    pub fn load_effective_permission_policy(
        agent: (&str, &ConfiguredPermissionPolicy),
        files: &[&str],
        on_unreadable: impl Fn(&str),
    ) -> PermissionPolicy {
        let (id, permissions) = agent;
        let mut overlays: Vec<Vec<PermissionRule>> = Vec::new();
        let mut readable = None;
        for file in files {
            match read_permission_policy_file(file) {
                Ok(doc) => overlays.push(permission_overlay_for(&doc, id)),
                Err(_) => {
                    on_unreadable(file);
                    let before = permissions.rules.len() + overlays.iter().map(Vec::len).sum::<usize>();
                    readable.get_or_insert(before);
                }
            }
        }
        let layers: Vec<_> = overlays.iter().map(Vec::as_slice).collect();
        let mut policy = effective_permission_policy(permissions, &layers);
        let Some(cap_from) = readable else { return policy };
        let cap = |decision: &mut PermissionDecision| {
            if *decision == PermissionDecision::Allow {
                *decision = PermissionDecision::Ask;
            }
        };
        cap(&mut policy.default);
        policy.rules[cap_from..]
            .iter_mut()
            .for_each(|rule| cap(&mut rule.decision));
        policy
    }

    /// Run under the lock by both released writers' replace path before writing.
    pub fn refuse_unsupported_policy_replacement(file: &str) -> Result<()> {
        let Some(text) = text_of(file)? else { return Ok(()) };
        let Ok(raw) = parse(&text) else { return Ok(()) };
        match raw.as_object().and_then(|raw| raw.get("version")) {
            Some(version) if *version != json!(1) => Err(OrreryError::new(
                ErrorCode::ConfigInvalid,
                format!("{file}: refusing to replace an unsupported permission document version"),
            )),
            _ => Ok(()),
        }
    }
}

const HOUR: i64 = 60 * 60 * 1000;

fn t0() -> i64 {
    orrery_js::date::parse("2026-11-23T10:00:00.000Z").unwrap()
}

fn iso(at: i64) -> String {
    orrery_js::date::to_iso_string(at)
}

struct At(Cell<i64>);

impl Clock for At {
    fn now(&self) -> i64 {
        self.0.get()
    }
}

struct Workspace {
    dir: TempDir,
    file: String,
    agent: AgentSpec,
}

impl Workspace {
    fn new() -> Self {
        let dir = tempfile::Builder::new().prefix("orrery-lifetime-").tempdir().unwrap();
        // The default policy (no `default:`), so an in-workspace edit is allowed by the floor.
        let agent = json!({ "id": "claude", "command": "claude-code-acp" });
        Workspace {
            file: permission_policy_path(dir.path().to_str().unwrap()),
            dir,
            agent: AGENT_SPEC_SCHEMA.read(&agent).unwrap(),
        }
    }

    fn cwd(&self) -> String {
        self.dir.path().to_str().unwrap().to_owned()
    }

    fn call(&self, kind: &str, path: &str) -> PolicyCall {
        let location = self.dir.path().join(path);
        let title = format!("{kind} {path}");
        let request = json!({
            "sessionId": "s",
            "toolCall": { "toolCallId": "t", "title": title, "kind": kind, "locations": [{ "path": location }] },
            "options": [{ "optionId": "once", "name": "Allow once", "kind": "allow_once" }],
        });
        policy_call_from_acp(&from_value::<RequestPermissionRequest>(request).unwrap())
    }

    /// What somebody who answers "always" writes.
    fn always(&self, kind: &str, path: &str, decision: AlwaysDecision) -> RecordAlwaysOptions {
        RecordAlwaysOptions {
            file: self.file.clone(),
            agent_id: self.agent.id.clone(),
            request: self.call(kind, path),
            decision,
            workspace_cwd: Some(self.cwd()),
            expires_at: None,
            rules: None,
            now: None,
            lock: SidecarLock::default(),
        }
    }

    fn bytes(&self) -> String {
        std::fs::read_to_string(&self.file).unwrap()
    }

    fn version(&self) -> Value {
        parse(&self.bytes()).unwrap()["version"].clone()
    }

    fn decide(&self, policy: &PermissionPolicy, kind: &str, path: &str) -> PermissionDecision {
        let scope = PermissionEvalContext {
            workspace_cwd: Some(self.cwd()),
            protected_paths: None,
        };
        decide_permission(policy, &self.call(kind, path), Some(&scope))
    }

    /// The policy this build evaluates at that moment.
    async fn policy_at(&self, now: i64) -> PermissionPolicy {
        let clock = At(Cell::new(now));
        let load = PolicyLoad {
            clock: Some(&clock),
            ..PolicyLoad::default()
        };
        let files = [self.file.clone()];
        load_effective_permission_policy(&self.agent.id, &self.agent.permissions, &files, load)
            .await
            .unwrap()
    }
}

#[test]
fn a_timed_rule_is_refused_by_the_released_reader_which_then_asks_and_survives_the_round_trip() {
    use PermissionDecision::{Allow, Ask, Deny};
    run(async {
        let workspace = Workspace::new();
        let file = &workspace.file;
        // A permanent deny and a timed allow, both written by this build.
        record_always_decision(workspace.always("edit", "secret.ts", AlwaysDecision::Deny))
            .await
            .unwrap();
        assert_eq!(workspace.version(), json!(1));
        record_always_decision(RecordAlwaysOptions {
            expires_at: Some(iso(t0() + HOUR)),
            now: Some(t0()),
            ..workspace.always("fetch", "build.out", AlwaysDecision::Allow)
        })
        .await
        .unwrap();
        let bytes = workspace.bytes();
        assert_eq!(workspace.version(), json!(3));

        // 0.7.x reopening the workspace: the file is unreadable to it...
        let refused = released::read_permission_policy_file(file).unwrap_err();
        assert_eq!(refused.code(), &ErrorCode::ConfigInvalid);
        // ...so its session skips it and caps every later allow to ask: the timed allow is not a
        // permanent one there, and the floor's in-workspace edit allow is asked rather than given.
        let skipped = RefCell::new(Vec::new());
        let agent = (workspace.agent.id.as_str(), &workspace.agent.permissions);
        let older = released::load_effective_permission_policy(agent, std::slice::from_ref(&file.as_str()), |file| {
            skipped.borrow_mut().push(file.to_owned());
        });
        assert_eq!(*skipped.borrow(), std::slice::from_ref(file));
        assert_eq!(workspace.decide(&older, "fetch", "build.out"), Ask);
        assert_eq!(workspace.decide(&older, "edit", "other.ts"), Ask);
        // Its writers cannot erase the lifetime: the replace guard refuses, and its "always" append
        // reads the file first, which fails as above.
        let refused = released::refuse_unsupported_policy_replacement(file).unwrap_err();
        assert_eq!(refused.code(), &ErrorCode::ConfigInvalid);
        assert_eq!(workspace.bytes(), bytes);

        // Back on this build: everything is still there, lifetime included.
        let doc = read_permission_policy_file(file).await.unwrap();
        let rules = &doc.agents[&workspace.agent.id].rules;
        let lifetimes: Vec<_> = rules.iter().map(|rule| rule.expires_at()).collect();
        assert_eq!(lifetimes, [None, Some("2026-11-23T11:00:00.000Z")]);
        let (now, later) = (workspace.policy_at(t0()).await, workspace.policy_at(t0() + HOUR).await);
        assert_eq!(workspace.decide(&now, "fetch", "build.out"), Allow);
        assert_eq!(workspace.decide(&later, "fetch", "build.out"), Ask);
        assert_eq!(workspace.decide(&now, "edit", "secret.ts"), Deny);
    });
}

#[test]
fn goes_back_to_version_1_when_the_last_timed_rule_is_removed_so_0_7_x_reads_the_file_again() {
    run(async {
        let workspace = Workspace::new();
        let file = &workspace.file;
        let id = workspace.agent.id.as_str();
        record_always_decision(RecordAlwaysOptions {
            expires_at: Some(iso(orrery_base::SystemClock.now() + HOUR)),
            ..workspace.always("fetch", "build.out", AlwaysDecision::Allow)
        })
        .await
        .unwrap();
        assert_eq!(workspace.version(), json!(3));
        let mut doc = to_value(&read_permission_policy_file(file).await.unwrap());
        for rule in doc["agents"][id]["rules"].as_array_mut().unwrap() {
            assert!(rule.as_object_mut().unwrap().shift_remove("expiresAt").is_some());
        }
        // A client may still send the version it read; the writer stamps the one the content needs.
        assert_eq!(doc["version"], json!(3));
        replace_permission_policy_file(file, &doc, ReplacePolicyOptions::default())
            .await
            .unwrap();
        assert_eq!(workspace.version(), json!(1));
        let read = released::read_permission_policy_file(file).unwrap();
        assert_eq!(read["agents"][id]["rules"].as_array().unwrap().len(), 1);
    });
}

#[test]
fn refuses_a_version_1_file_carrying_expires_at_the_one_shape_0_7_x_would_read_as_permanent() {
    run(async {
        let workspace = Workspace::new();
        let file = &workspace.file;
        let document = json!({
            "version": 1,
            "agents": {
                "claude": {
                    "rules": [{
                        "match": { "kind": "execute", "titlePattern": "^make$" },
                        "decision": "allow",
                        "expiresAt": "2000-01-01T00:00:00.000Z",
                    }],
                },
            },
        });
        std::fs::write(Path::new(file), stringify(&document)).unwrap();
        // The hazard, shown on the released reader: the lifetime is stripped and the grant stands.
        let read = released::read_permission_policy_file(file).unwrap();
        let rule = &read["agents"]["claude"]["rules"][0];
        assert_eq!(rule["decision"], json!("allow"));
        assert_eq!(rule.get("expiresAt"), None);
        // This build refuses the file rather than agree with either reading.
        let refused = read_permission_policy_file(file).await.unwrap_err();
        assert_eq!(refused.code(), &ErrorCode::ConfigInvalid);
    });
}
