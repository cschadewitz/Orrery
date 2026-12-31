//! What the ported tests share.
#![allow(dead_code)]

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::Clock;
use orrery_contracts::acp::RequestPermissionRequest;
use orrery_guards::permissions::{
    PermissionEvalContext, PolicyLoad, decide_permission, load_effective_permission_policy,
};
use orrery_guards::policy_call::{PolicyCall, policy_call_from_acp};
use orrery_js::json;
use orrery_model::permission::{ConfiguredPermissionPolicy, PermissionPolicy};
use orrery_model::{PERMISSION_POLICY_SCHEMA, PermissionDecision, PermissionRule};
pub use serde_json::{Value, json};

#[allow(unused_imports)]
pub use orrery_model::PermissionDecision::{Allow, Ask, Deny};

/// The ask an agent sends, with the options `permissions.test.ts` uses.
pub fn request(kind: &str, title: &str, paths: &[&str]) -> RequestPermissionRequest {
    let locations: Vec<_> = paths.iter().map(|path| json!({ "path": path })).collect();
    acp(json!({
        "sessionId": "s",
        "toolCall": { "toolCallId": "t", "title": title, "kind": kind, "locations": locations },
        "options": [
            { "optionId": "once", "name": "Allow once", "kind": "allow_once" },
            { "optionId": "always", "name": "Allow always", "kind": "allow_always" },
        ],
    }))
}

pub fn acp(value: Value) -> RequestPermissionRequest {
    json::from_value(value).expect("a permission request")
}

pub fn call(kind: &str, title: &str, paths: &[&str]) -> PolicyCall {
    policy_call_from_acp(&request(kind, title, paths))
}

pub fn rules(value: Value) -> Vec<PermissionRule> {
    json::from_value(value).expect("typed rules")
}

pub fn configured(value: Value) -> ConfiguredPermissionPolicy {
    PERMISSION_POLICY_SCHEMA.read(&value).expect("a configured policy")
}

/// An evaluated policy of nothing but these rules.
pub fn policy(default: PermissionDecision, value: Value) -> PermissionPolicy {
    PermissionPolicy {
        default,
        rules: rules(value),
        ..Default::default()
    }
}

pub fn within(cwd: &str) -> PermissionEvalContext {
    PermissionEvalContext {
        workspace_cwd: Some(cwd.to_owned()),
        protected_paths: None,
    }
}

pub fn decide(policy: &PermissionPolicy, call: &PolicyCall, cwd: &str) -> PermissionDecision {
    decide_permission(policy, call, Some(&within(cwd)))
}

/// The policy of an agent whose configuration says `permissions`, with these sidecars.
pub async fn load(agent: &str, permissions: Value, files: &[&str]) -> PermissionPolicy {
    try_load(agent, permissions, files, PolicyLoad::default())
        .await
        .expect("a policy")
}

pub async fn try_load(
    agent: &str,
    permissions: Value,
    files: &[&str],
    load: PolicyLoad<'_>,
) -> orrery_base::Result<PermissionPolicy> {
    let files: Vec<_> = files.iter().map(|file| (*file).to_owned()).collect();
    load_effective_permission_policy(agent, &configured(permissions), &files, load).await
}

/// `Date.parse`.
pub fn at(iso: &str) -> i64 {
    orrery_js::date::parse(iso).expect("a date")
}

/// A clock a test sets.
#[derive(Clone, Default)]
pub struct Hand(pub Rc<Cell<i64>>);

impl Clock for Hand {
    fn now(&self) -> i64 {
        self.0.get()
    }
}

/// A directory of the test's own, gone with it.
pub struct Dir(tempfile::TempDir);

impl Dir {
    pub fn new() -> Self {
        Dir(tempfile::Builder::new()
            .prefix("orrery-guards-")
            .tempdir()
            .expect("a directory"))
    }

    pub fn path(&self) -> &str {
        self.0.path().to_str().expect("a text path")
    }

    /// `join(dir, name)`, without folding.
    pub fn at(&self, name: &str) -> String {
        let name = name.replace('/', std::path::MAIN_SEPARATOR_STR);
        format!("{}{}{name}", self.path(), std::path::MAIN_SEPARATOR)
    }

    pub fn write(&self, name: &str, text: impl AsRef<[u8]>) -> String {
        let path = self.at(name);
        if let Some(parent) = std::path::Path::new(&path).parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(&path, text).expect("write");
        path
    }

    pub fn mkdir(&self, name: &str) -> String {
        let path = self.at(name);
        std::fs::create_dir_all(&path).expect("mkdir");
        path
    }

    #[cfg(unix)]
    pub fn link(&self, target: &str, name: &str) -> String {
        let path = self.at(name);
        std::os::unix::fs::symlink(target, &path).expect("symlink");
        path
    }
}

pub fn read(path: &str) -> String {
    std::fs::read_to_string(path).expect("a file")
}

/// Runs a test the way the daemon runs everything: on one thread, inside a `LocalSet`.
pub async fn local<T>(work: impl Future<Output = T>) -> T {
    tokio::task::LocalSet::new().run_until(work).await
}
