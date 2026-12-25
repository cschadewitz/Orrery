//! Enrollment records, journals and configured remotes against the answers recorded from the TypeScript
//! (rust/vectors/delegation/enrollment.rec.mjs).

use orrery_base::{Json, OrreryError, Result, json};
use orrery_core::features::only_features;
use orrery_delegation::enrollment::*;
use orrery_delegation::purposes::{EnrollmentPurpose, purpose_record_name};
use orrery_delegation::remote::*;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::{AgentSpec, RemoteDaemonSpec};
use orrery_testkit::TempWorkspace;
use orrery_vectors::{Answer, load, recorded_here};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct Written {
    purpose: EnrollmentPurpose,
    text: String,
}

/// What reading a file gives, as text: what is written back and digested depends on the order of the keys.
/// Or the error, with the file's directory left out.
fn in_file<T: Serialize>(
    written: &Written,
    suffix: &str,
    reading: impl FnOnce(&str, EnrollmentPurpose) -> Result<T>,
) -> Answer {
    let work = TempWorkspace::new();
    let name = purpose_record_name("box", written.purpose);
    work.write(&format!("{name}{suffix}"), &written.text);
    let file = work.join(&name).display().to_string();
    Answer::json(&match reading(&file, written.purpose) {
        Ok(read) => json!({ "text": stringify(&read) }),
        Err(error) => {
            let dir = work.join("").display().to_string();
            json!({ "code": code(&error), "message": error.message().replace(&dir, "") })
        }
    })
}

#[test]
fn reads_a_record_as_the_typescript_does() {
    load("delegation/enrollment.read").check(|case| in_file(&case.input(), "", read_enrollment));
}

#[test]
fn reads_a_journal_as_the_typescript_does() {
    load("delegation/enrollment.journal").check(|case| in_file(&case.input(), ".pending-revoke", read_pending_revokes));
}

/// Orrery's own code. A schema's error has none.
fn code(error: &OrreryError) -> Option<&str> {
    error.is_orrery().then(|| error.code().as_str())
}

fn refusal(error: &OrreryError) -> Json {
    let mut refusal = json!({ "code": code(error), "message": error.message() });
    if let Some(details) = error.details() {
        refusal["details"] = json!(details);
    }
    refusal
}

fn attempt(result: Result<Json>) -> Answer {
    Answer::json(&result.unwrap_or_else(|error| refusal(&error)))
}

fn agents() -> [AgentSpec; 2] {
    let policy = from_value(json!({ "default": "ask", "rules": [], "allowedPaths": [] })).unwrap();
    let mut agent = AgentSpec::new("a".to_owned(), policy);
    agent.workflow = Some("fix".to_owned());
    let mut other = agent.clone();
    other.prompt_var = Some("task".to_owned());
    other.git_ref = Some("main".to_owned());
    [agent, other]
}

#[test]
fn a_configured_remote_is_what_it_is_in_the_typescript() {
    if !recorded_here("delegation/enrollment") {
        return;
    }
    let _on = only_features(&["tailnet-hosts"]);
    let issued = load("delegation/enrollment.read");
    let issued = issued.cases()[1].input::<Written>();
    let issued: Enrollment = from_value(orrery_js::json::parse(&issued.text).unwrap()).unwrap();
    load("delegation/enrollment.remote").check(|case| {
        let remote = case.input::<RemoteDaemonSpec>();
        attempt(remote_profile(&remote).map(|profile| {
            let files = remote_files("/etc/orrery", &remote);
            json!({
                "profile": profile,
                "route": stringify(&route_of(&profile)),
                "files": {
                    "credentialFile": files.credential_file,
                    "knownHostsFile": files.known_hosts_file,
                    "enrollmentFile": files.enrollment_file,
                },
                "command": remote_cli_command(&remote, &["auth", "list"]),
                "bindings": agents().map(|agent| delegation_binding(&issued, &profile, &agent, "g1")),
            })
        }))
    });
}

#[test]
fn a_tailnet_binding_needs_its_flag() {
    let _on = only_features(&[]);
    load("delegation/enrollment.flag-off")
        .check(|case| attempt(remote_profile(&case.input()).map(|profile| to_value(&profile))));
}

#[test]
fn reads_fingerprints_and_pins_as_the_typescript_does() {
    load("delegation/enrollment.fingerprint")
        .check(|case| attempt(normalize_fingerprint(&case.input::<String>()).map(Json::from)));
    load("delegation/enrollment.pins").check(|case| {
        let work = TempWorkspace::new();
        work.write("known_hosts", &case.input::<String>());
        Answer::json(&pin_fingerprints(&work.join("known_hosts").display().to_string()))
    });
}

#[test]
fn finds_the_token_in_a_saved_credential() {
    load("delegation/enrollment.credential").check(|case| {
        let text = case.input::<String>();
        Answer::json(&json!({ "token": parse_remote_credential(&text), "id": credential_id_of(&text) }))
    });
}
