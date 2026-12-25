//! What an SSH host sends, against what the TypeScript sends.

use orrery_base::json;
use orrery_contracts::agents::model::{SecretSource, SshHost as SshSpec};
use orrery_contracts::agents::{SecretDelivery, shell_quote};
use orrery_hosts::ssh_owned_helper::owned_helper_command;
use orrery_hosts::ssh_owned_helper_script::OWNED_FS_HELPER_SCRIPT;
use orrery_hosts::{SshHost, SshHostOptions, secret_preamble};
use orrery_vectors::{Answer, load};
use serde::Deserialize;

#[test]
fn quotes_for_a_shell() {
    load("hosts/ssh.quote").check(|case| Answer::json(&shell_quote(&case.input::<String>())));
}

#[test]
fn builds_the_arguments_of_ssh() {
    #[derive(Deserialize)]
    struct Input {
        spec: SshSpec,
        script: String,
    }
    load("hosts/ssh.args").check(|case| {
        let Input { spec, script } = case.input();
        let host = SshHost::new(spec, SshHostOptions::default());
        Answer::json(&json!({
            "base": host.base_args(), "sftp": host.sftp_args(), "remote": host.remote_command(&script),
        }))
    });
}

#[test]
fn writes_the_secret_preamble() {
    #[derive(Deserialize)]
    struct Delivery {
        id: String,
        source: SecretSource,
        env: Vec<String>,
    }
    #[derive(Deserialize)]
    struct Input {
        deliveries: Vec<Delivery>,
        withheld: Vec<String>,
    }
    load("hosts/ssh.preamble").check(|case| {
        let Input { deliveries, withheld } = case.input();
        let deliveries: Vec<SecretDelivery> = deliveries
            .into_iter()
            .map(|Delivery { id, source, env }| SecretDelivery { id, source, env })
            .collect();
        Answer::json(&secret_preamble(&deliveries, &withheld))
    });
}

#[test]
fn sends_the_same_helper() {
    load("hosts/ssh.helper").check(|_| {
        Answer::json(&json!({
            "command": owned_helper_command(shell_quote), "script": OWNED_FS_HELPER_SCRIPT,
        }))
    });
}
