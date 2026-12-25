//! Which permission documents are taken and what is read in them, held to what the TypeScript's
//! schemas say. A field read more loosely here would widen a rule.

use orrery_model::permission::ConfiguredPermissionPolicy;
use orrery_model::{
    PERMISSION_POLICY_FILE_SCHEMA, PERMISSION_POLICY_SCHEMA, PermissionPolicyFile,
    SIDECAR_JUDGED_PERMISSION_RULE_SCHEMA, SidecarJudgedPermissionRule,
};
use orrery_vectors::Answer;
use serde::Serialize;
use serde_json::Value;

fn check<T: Serialize>(name: &str, read: impl Fn(&Value) -> Option<T>) {
    orrery_vectors::load(&format!("guards/permission-documents.{name}"))
        .check_values(|case| Answer::json(&read(&case.input())));
}

#[test]
fn takes_the_configured_rules_the_typescript_takes() {
    check("configured", |value| {
        PERMISSION_POLICY_SCHEMA.read::<ConfiguredPermissionPolicy>(value).ok()
    });
}

#[test]
fn takes_the_saved_judged_rules_the_typescript_takes() {
    check("judged", |value| {
        SIDECAR_JUDGED_PERMISSION_RULE_SCHEMA
            .read::<SidecarJudgedPermissionRule>(value)
            .ok()
    });
}

#[test]
fn takes_the_sidecar_files_the_typescript_takes() {
    check("file", |value| {
        PERMISSION_POLICY_FILE_SCHEMA.read::<PermissionPolicyFile>(value).ok()
    });
}
