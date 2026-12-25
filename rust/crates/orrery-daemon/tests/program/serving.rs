//! packages/cli/test/runtime-auth.test.ts, "token-mode serve": who may call the daemon, as a program. The
//! rest of that suite is the command line's own.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use orrery_auth::bootstrap::open_auth_directory;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::PresetName;
use orrery_base::{Json, json};
use orrery_js::json::stringify;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::daemon::{Daemon, program, ran};

const CONFIG: &str = "workflows: []\ntemplates: []\n";

fn names(list: &Json) -> Vec<&str> {
    let list = list.as_array().unwrap().iter();
    list.map(|name| name.as_str().unwrap()).collect()
}

#[test]
fn asks_for_a_token_by_default_and_prints_only_where_it_is() {
    let workspace = TempWorkspace::with_config(CONFIG);
    let daemon = Daemon::serve(&workspace, &[]);
    let file = workspace.join("auth/local-client.token");
    let token = daemon.token();
    assert!(token.starts_with("orca1."));
    let line = format!("authentication: token; local token file: {}", file.display());
    assert_eq!(daemon.said.last(), Some(&line));
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&file), mode(&workspace.join("auth"))), (0o600, 0o700));
    assert_eq!(workspace.read("auth/.gitignore"), "*\n");

    let (status, refused) = daemon.hello(None);
    assert_eq!((status, &refused["error"]["code"]), (401, &json!("AUTH_REQUIRED")));
    let hello = daemon.hello(Some(&token)).1;
    assert!(names(&hello["result"]["methods"]).contains(&"workflows.validateInputs"));
    let agents = daemon.call("agents.list", Some(&token), json!({})).1;
    assert_eq!(agents["ok"], json!(true), "{agents}");

    let (status, written) = daemon.stop();
    assert_eq!(status.code(), Some(0));
    assert!(!written.contains(&token));
}

#[test]
fn a_read_only_daemon_checks_inputs_for_whoever_signs_in_and_starts_nothing() {
    let workspace = TempWorkspace::with_config(CONFIG);
    let daemon = Daemon::serve(&workspace, &["--read-only"]);
    let token = daemon.token();
    let hello = daemon.hello(Some(&token)).1["result"].take();
    let methods = names(&hello["methods"]);
    assert!(methods.contains(&"workflows.validateInputs"));
    assert!(!methods.contains(&"runs.start"));
    assert!(!names(&hello["capabilities"]).contains(&"runs.control"));
    let start = daemon
        .call("runs.start", Some(&token), json!({ "workflowId": "any" }))
        .1;
    assert_eq!(start["error"]["code"], json!("PROTOCOL_METHOD"));
}

#[test]
fn goes_without_authentication_only_when_told_to_and_only_on_loopback() {
    let workspace = TempWorkspace::with_config(CONFIG);
    let daemon = Daemon::serve(&workspace, &["--unauthenticated-loopback"]);
    assert!(!workspace.join("auth/local-client.token").exists());
    assert_eq!(daemon.hello(None).1["ok"], json!(true));
    assert!(daemon.said.join("\n").contains("explicit unauthenticated loopback"));
    drop(daemon);

    let exposed = [
        "serve",
        "--port",
        "0",
        "--host",
        "0.0.0.0",
        "--unauthenticated-loopback",
    ];
    let (code, said, error) = ran(program(&workspace).args(exposed));
    assert_eq!(code, Some(1));
    assert!(error.contains("loopback-only"), "{error}");
    assert!(!said.contains("listening on"), "{said}");
}

#[test]
fn a_viewer_is_not_offered_a_ping_and_an_unknown_token_nothing_at_all() {
    let workspace = TempWorkspace::with_config(CONFIG);
    let daemon = Daemon::serve(&workspace, &[]);
    let viewer = local(async {
        let auth = open_auth_directory(&workspace.join("auth")).unwrap();
        let viewer = IssueOptions {
            principal: "observer".to_owned(),
            preset: Some(PresetName::Viewer),
            ..IssueOptions::default()
        };
        auth.credentials.issue(viewer).await.unwrap().token
    });
    let hello = daemon.hello(Some(&viewer)).1["result"].take();
    let methods = names(&hello["methods"]);
    assert!(methods.contains(&"agents.list") && !methods.contains(&"agents.ping"));
    let ping = json!({ "agentId": "never-spawn" });
    let refused = daemon.call("agents.ping", Some(&viewer), ping.clone()).1;
    assert_eq!(refused["error"]["code"], json!("AUTH_FORBIDDEN"));

    let unknown = format!("orca1.aaaaaaaaaaaa.{}", "b".repeat(43));
    for (method, params) in [("hello", json!({})), ("agents.ping", ping)] {
        let (status, refused) = daemon.call(method, Some(&unknown), params);
        assert_eq!((status, &refused["error"]["code"]), (401, &json!("AUTH_INVALID")));
        assert!(!stringify(&refused).contains(&unknown));
    }
    let written = daemon.stop().1;
    assert!(!written.contains(&unknown) && !written.contains(&viewer));
}
