//! Which permission documents are taken and what is read in them, held to what the TypeScript's
//! schemas say. A field read more loosely here would widen a rule.

use orrery_model::permission_types::{ConfiguredPermissionPolicy, PermissionPolicyFile, SidecarJudgedPermissionRule};
use orrery_vectors::Answer;
use serde::Serialize;
use serde_json::Value;

fn check<T: Serialize>(name: &str, read: impl Fn(&Value) -> Option<T>) {
    orrery_vectors::load(&format!("guards/permission-documents.{name}"))
        .check_values(|case| Answer::json(&read(&case.input())));
}

#[test]
fn takes_the_configured_rules_the_typescript_takes() {
    check("configured", ConfiguredPermissionPolicy::safe_parse);
}

#[test]
fn takes_the_saved_judged_rules_the_typescript_takes() {
    check("judged", |value| SidecarJudgedPermissionRule::safe_parse(value).ok());
}

#[test]
fn takes_the_sidecar_files_the_typescript_takes() {
    check("file", |value| PermissionPolicyFile::safe_parse(value).ok());
}
