//! The tunnel's rules against the TypeScript (rust/vectors/protocol/remote-access.rec.mjs).

use std::collections::HashMap;

use orrery_base::Result;
use orrery_protocol::remote_access::*;
use orrery_testkit::TempWorkspace;
use orrery_vectors::{Answer, load};
use serde::Deserialize;
use serde_json::{Value, json};

/// A result as the recorder writes one: what was refused is told by its message.
fn told<T: Into<Value>>(result: Result<T>) -> Value {
    match result {
        Ok(value) => value.into(),
        Err(error) => json!({
            "refused": error.message(),
            "command": error.downcast_ref::<RemoteCommandRefused>().is_some(),
        }),
    }
}

#[test]
fn every_refusal_tells_people_what_the_typescript_tells_them() {
    const CODES: [TunnelRefusalCode; 14] = [
        TunnelRefusalCode::SshMissing,
        TunnelRefusalCode::AuthFailed,
        TunnelRefusalCode::HostKeyChanged,
        TunnelRefusalCode::HostKeyMissing,
        TunnelRefusalCode::PinWriteFailed,
        TunnelRefusalCode::Unreachable,
        TunnelRefusalCode::ForwardFailed,
        TunnelRefusalCode::Timeout,
        TunnelRefusalCode::TailnetUnavailable,
        TunnelRefusalCode::TailnetMoved,
        TunnelRefusalCode::TailnetOffline,
        TunnelRefusalCode::ApprovalNeeded,
        TunnelRefusalCode::SshFailed,
        TunnelRefusalCode::Closed,
    ];
    load("protocol/remote-access.message").check(|case| {
        let code = CODES.into_iter().find(|code| code.as_str() == case.input::<String>());
        Answer::json(&TunnelRefusal(code.expect("a known code")).to_string())
    });
}

#[test]
fn reads_what_ssh_says_as_the_typescript_does() {
    load("protocol/remote-access.failure")
        .check(|case| Answer::json(&classify_ssh_failure(&case.input::<String>()).as_str()));
}

#[test]
fn believes_an_approval_link_only_from_the_control_planes_it_was_told() {
    #[derive(Deserialize)]
    struct Input {
        line: String,
        origins: Vec<String>,
    }
    load("protocol/remote-access.approval").check(|case| {
        let input: Input = case.input();
        Answer::json(&login_approval_url(&input.line, &input.origins))
    });
}

#[test]
fn writes_the_same_ssh_arguments() {
    #[derive(Deserialize)]
    struct Input {
        profile: Value,
        port: u16,
        command: Vec<String>,
    }
    load("protocol/remote-access.path").check(|case| Answer::json(&told(ssh_option_path(&case.input::<String>()))));
    load("protocol/remote-access.hops").check(|case| {
        let input: Input = case.input();
        let mut profile = input.profile;
        // What the schema fills in.
        let port = profile["remotePort"].as_i64().unwrap_or(DEFAULT_REMOTE_DAEMON_PORT);
        profile["remotePort"] = json!(port);
        let profile: ConnectionProfile = serde_json::from_value(profile).unwrap();
        let hops = tunnel_hops(&profile, "/pins/lab.known_hosts", input.port);
        Answer::json(&json!({
            "jump": hops.jump.map(|jump| hop_args(&jump).unwrap()),
            "daemon": hop_args(&hops.daemon).unwrap(),
            "command": told(command_args(&hops.daemon, &input.command)),
        }))
    });
}

#[test]
fn reads_pin_files_as_the_typescript_does() {
    #[derive(Deserialize)]
    struct Input {
        files: HashMap<String, String>,
        jump: bool,
    }
    load("protocol/remote-access.pins").check(|case| {
        let input: Input = case.input();
        let dir = TempWorkspace::new();
        for (name, text) in &input.files {
            dir.write(name, text);
        }
        let pins = dir.join("pins").to_str().unwrap().to_owned();
        let state = match pin_state(&pins) {
            PinState::None => "none",
            PinState::Pinned => "pinned",
            PinState::Broken => "broken",
        };
        Answer::json(&(state, tunnel_key_identity(&pins, input.jump)))
    });
}

#[test]
fn tells_a_missing_cli_from_one_that_failed() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Input {
        code: i32,
        server_lines: Vec<String>,
    }
    load("protocol/remote-access.missing").check(|case| {
        let input: Input = case.input();
        Answer::json(&command_not_found(&RemoteResult {
            code: input.code,
            server_lines: input.server_lines,
            ..RemoteResult::default()
        }))
    });
}
