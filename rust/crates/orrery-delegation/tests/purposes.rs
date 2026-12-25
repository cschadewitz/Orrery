//! Enrollment purposes against the answers recorded from the TypeScript
//! (rust/vectors/delegation/purposes.rec.mjs).

use orrery_base::{Json, json};
use orrery_delegation::purposes::*;
use orrery_delegation::receipts::delegation_key;
use orrery_js::json::to_value;
use orrery_protocol::{HelloResult, OperatorDiscovery};
use orrery_schema::Parse;
use orrery_vectors::{Answer, load};
use serde::Deserialize;

#[derive(Deserialize)]
struct Exact {
    principal: String,
}

#[derive(Deserialize)]
struct Proof {
    purpose: EnrollmentPurpose,
    hello: Json,
    discovery: Json,
    workflows: Vec<String>,
    exact: Option<Exact>,
}

#[test]
fn judges_a_proven_credential_as_the_typescript_does() {
    load("delegation/purposes.authority").check(|case| {
        let proof = case.input::<Proof>();
        let why = (purpose_spec(proof.purpose).authority)(&PurposeProof {
            hello: &HelloResult::parse(&proof.hello).unwrap(),
            discovery: &OperatorDiscovery::parse(&proof.discovery).unwrap(),
            workflows: &proof.workflows,
            issued_to: proof.exact.as_ref().map(|exact| exact.principal.as_str()),
        });
        Answer::json(&why)
    });
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Grants {
    purpose: EnrollmentPurpose,
    permissions: Option<Vec<String>>,
    expires_at: Option<String>,
    extra_grants: Vec<String>,
}

#[test]
fn judges_an_issued_credential_as_the_typescript_does() {
    load("delegation/purposes.issued").check(|case| {
        let grants = case.input::<Grants>();
        let why = (purpose_spec(grants.purpose).issued)(&IssuedGrants {
            permissions: grants.permissions.as_deref(),
            expires_at: grants.expires_at.as_deref(),
            extra: &grants.extra_grants,
        });
        Answer::json(&why)
    });
}

#[test]
fn each_purpose_is_what_it_is_in_the_typescript() {
    load("delegation/purposes.spec").check(|case| {
        let purpose = case.input::<EnrollmentPurpose>();
        let spec = purpose_spec(purpose);
        let mut fields = json!({
            "flag": spec.flag,
            "needs": (!spec.needs.is_empty()).then_some(spec.needs),
            "noun": spec.noun,
            "preset": spec.preset.as_str(),
            "takesSaved": spec.takes_saved,
            "bindsDelegations": spec.binds_delegations,
            "scopedToWorkflows": spec.scoped_to_workflows,
            "lifetimeMs": spec.lifetime_ms,
            "renewWithinMs": spec.renew_within_ms,
            "issueArgs": Some(spec.issue_args()).filter(|args| !args.is_empty()),
            "provesWorkspace": spec.proves_workspace.then_some(true),
            "forgetsRefusedIssue": spec.forgets_refused_issue.then_some(true),
            "principalNamesMachine": spec.principal_names_machine.then_some(true),
            "record": purpose_record_name("build-1", purpose),
            "token": purpose_token_file_name("build-1", "AAAAAAAAAAAA", purpose),
        });
        fields.as_object_mut().unwrap().retain(|_, value| !value.is_null());
        Answer::json(&fields)
    });
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct From {
    purpose: EnrollmentPurpose,
    workspace_id: String,
    machine_name: String,
}

#[test]
fn names_the_same_principals() {
    load("delegation/purposes.principal").check(|case| {
        let from = case.input::<From>();
        Answer::json(&issuing_principal(from.purpose, &from.workspace_id, &from.machine_name))
    });
}

#[derive(Deserialize)]
struct Flags {
    purpose: EnrollmentPurpose,
    on: Vec<String>,
}

#[test]
fn names_the_flag_a_purpose_waits_for() {
    load("delegation/purposes.flags").check(|case| {
        let flags = case.input::<Flags>();
        let enabled = assert_purpose_enabled(flags.purpose, |flag| flags.on.iter().any(|on| on == flag));
        Answer::json(&match enabled {
            Ok(()) => Json::Null,
            Err(error) => json!({
                "code": error.code().as_str(),
                "message": error.message(),
                "details": to_value(&error.details()),
            }),
        })
    });
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Generation {
    parent_run_id: String,
    delegation_id: String,
    generation: i64,
}

#[test]
fn keys_each_generation_of_a_delegation_to_its_own_remote_admission() {
    load("delegation/purposes.key").check(|case| {
        let of = case.input::<Generation>();
        Answer::json(&delegation_key(&of.parent_run_id, &of.delegation_id, of.generation))
    });
}
