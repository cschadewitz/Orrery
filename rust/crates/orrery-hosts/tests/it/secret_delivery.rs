//! The hosts' part of packages/agents/test/secrets-336.test.ts: a secret is read by the host as part
//! of starting the agent, never on a command line, never inherited without a reference.
//!
//! A test cannot change its own process's environment, so what a test there stubs is set by the
//! stand-in for ssh here, and the local host reads variables that Cargo sets.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{Json, OrreryError, Result, Signal, json};
use orrery_contracts::agents::model::{
    AgentSpec, EnvValue, SecretRef, SecretSource, SecretSourceEnv, SecretSourceFile, SshHost as SshSpec,
};
use orrery_contracts::agents::{AgentHost, AgentProcessHandle, SecretDelivery, SpawnAgentOptions};
use orrery_hosts::{SshHost, SshHostOptions};
use orrery_js::buffer::to_base64;
use orrery_testkit::{TempWorkspace, local, until};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::local_host::local_host;

const VALUE: &str = "s3cr3t 'quoted' $(not-run) \\ end";
const PLAIN: &str = "boundary-value-0123456789";

fn env(id: &str, name: &str, fills: &[&str]) -> SecretDelivery {
    delivery(id, SecretSource::Env(SecretSourceEnv { name: name.to_owned() }), fills)
}

fn file(id: &str, path: &Path, fills: &[&str]) -> SecretDelivery {
    let path = path.to_str().unwrap().to_owned();
    delivery(id, SecretSource::File(SecretSourceFile { path }), fills)
}

fn delivery(id: &str, source: SecretSource, fills: &[&str]) -> SecretDelivery {
    SecretDelivery {
        id: id.to_owned(),
        source,
        env: fills.iter().map(|name| (*name).to_owned()).collect(),
    }
}

fn options(dir: &TempWorkspace, secrets: Vec<SecretDelivery>, withheld: &[&str]) -> SpawnAgentOptions {
    SpawnAgentOptions {
        cwd: dir.path().to_str().unwrap().to_owned(),
        env: None,
        secrets: Some(secrets),
        withheld_env: Some(withheld.iter().map(|name| (*name).to_owned()).collect()),
    }
}

/// An agent that writes the named variables to `seen`, then echoes the first line it is sent.
fn env_reporter(names: &[&str]) -> AgentSpec {
    let report: Vec<String> = names
        .iter()
        .map(|name| format!(r#"printf '{name}=%s\n' "${{{name}-<unset>}}";"#))
        .collect();
    let script = format!(
        r#"{{ {} }} > seen.part; mv seen.part seen; IFS= read -r l; printf '%s\n' "$l""#,
        report.join(" ")
    );
    AgentSpec {
        command: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), script],
        ..AgentSpec::new("a".to_owned(), Default::default())
    }
}

async fn seen(dir: &TempWorkspace) -> String {
    until(|| dir.join("seen").exists()).await;
    dir.read("seen")
}

async fn never_seen(dir: &TempWorkspace) {
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!dir.join("seen").exists());
}

fn values(proc: &Rc<dyn AgentProcessHandle>) -> Vec<(String, String)> {
    let values = proc.secret_values().unwrap_or_default();
    values.iter().map(|(id, value)| (id.clone(), value.clone())).collect()
}

fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
}

#[test]
fn a_local_value_reaches_only_the_variables_that_reference_it_and_its_source_is_withheld() {
    local(async {
        let dir = TempWorkspace::new();
        let secrets = vec![env("token", "CARGO_PKG_NAME", &["TOKEN"])];
        let proc = local_host()
            .spawn_agent(
                &env_reporter(&["TOKEN", "CARGO_PKG_NAME", "CARGO_PKG_VERSION"]),
                options(&dir, secrets, &["CARGO_PKG_NAME"]),
            )
            .await
            .unwrap();
        assert_eq!(values(&proc), owned(&[("token", "orrery-hosts")]));
        let version = env!("CARGO_PKG_VERSION");
        assert_eq!(
            seen(&dir).await,
            format!("TOKEN=orrery-hosts\nCARGO_PKG_NAME=<unset>\nCARGO_PKG_VERSION={version}\n")
        );
        proc.kill(Signal::KILL).unwrap();
    });
}

#[test]
fn a_local_file_is_read_whole_without_one_trailing_newline_and_a_missing_source_spawns_nothing() {
    local(async {
        let dir = TempWorkspace::new();
        let token = dir.write("token", "line one\nline two\n\n");
        let host = local_host();
        let spawn = async |secret| {
            let options = options(&dir, vec![secret], &[]);
            host.spawn_agent(&env_reporter(&["T"]), options).await
        };
        let proc = spawn(file("t", &token, &["T"])).await.unwrap();
        assert_eq!(values(&proc), owned(&[("t", "line one\nline two\n")]));
        seen(&dir).await;
        std::fs::remove_file(dir.join("seen")).unwrap();

        let absent = dir.join("absent");
        let error = spawn(file("t", &absent, &["T"])).await.err().unwrap();
        assert_eq!(
            error.message(),
            format!(
                "secret 't' is unavailable: file {} does not exist or cannot be read on host 'local'",
                absent.display()
            )
        );
        assert_eq!(error.detail("reason"), Some(&json!("missing")));
        // Cargo sets this one, and it is empty: orrery-hosts has no pre-release version.
        let error = spawn(env("t", "CARGO_PKG_VERSION_PRE", &["T"])).await.err().unwrap();
        assert_eq!(
            error.message(),
            "secret 't' is unavailable: environment variable CARGO_PKG_VERSION_PRE is not set on host 'local'"
        );
        let not_text = dir.join("not-text");
        std::fs::write(&not_text, [0x61, 0xff, 0x62]).unwrap();
        let error = spawn(file("t", &not_text, &["T"])).await.err().unwrap();
        assert!(error.message().ends_with("is not UTF-8 text"), "{}", error.message());
        never_seen(&dir).await;
        proc.kill(Signal::KILL).unwrap();
    });
}

fn quoted(value: &str) -> String {
    orrery_contracts::agents::shell_quote(value)
}

/// An `ssh` stand-in: records its arguments, prints a login banner, then runs the remote command the
/// way sshd does, by joining everything after `--` into one string for a shell. `env` is set on the
/// "remote" machine.
fn fake_ssh(dir: &TempWorkspace, env: &[(&str, &str)]) -> SshHost {
    let exports: String = env
        .iter()
        .map(|(name, value)| format!("export {name}={}\n", quoted(value)))
        .collect();
    let argv = dir.join("argv");
    ssh_host(&dir.script(
        "ssh",
        &format!(
            r#"printf '%s\n' "$@" >> "{}"
while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift
{exports}printf 'Welcome to the build box (no newline)'
exec /bin/sh -c "$*""#,
            argv.display()
        ),
    ))
}

fn ssh_host(binary: &Path) -> SshHost {
    let mut spec = SshSpec::new("build-box".to_owned(), "build.example".to_owned());
    spec.ssh_binary = binary.to_str().unwrap().to_owned();
    spec.remote_shell = "sh -c".to_owned();
    let options = SshHostOptions {
        sftp: false,
        ..SshHostOptions::default()
    };
    SshHost::new(spec, options)
}

#[test]
fn reads_and_delivers_in_the_agents_own_connection_never_in_argv_and_output_flows_after_it() {
    local(async {
        let dir = TempWorkspace::new();
        let remote = [
            ("ORRERY_REMOTE_TOKEN", VALUE),
            ("ORRERY_REMOTE_OTHER", "withheld-value"),
        ];
        let host = fake_ssh(&dir, &remote);
        let secret = dir.write("file-secret", "from a file\r\n");
        let names = [
            "TOKEN",
            "FROM_FILE",
            "PLAIN",
            "ORRERY_REMOTE_TOKEN",
            "ORRERY_REMOTE_OTHER",
        ];
        let mut agent = env_reporter(&names);
        agent.env.insert("PLAIN".to_owned(), EnvValue::String("p".to_owned()));
        agent.env.insert(
            "REF".to_owned(),
            EnvValue::SecretRef(SecretRef {
                secret: "token".to_owned(),
            }),
        );
        let secrets = vec![
            env("token", "ORRERY_REMOTE_TOKEN", &["TOKEN"]),
            file("file", &secret, &["FROM_FILE"]),
            file("mcp-only", &secret, &[]),
        ];
        let withheld = ["ORRERY_REMOTE_TOKEN", "ORRERY_REMOTE_OTHER"];
        let proc = host
            .spawn_agent(&agent, options(&dir, secrets, &withheld))
            .await
            .unwrap();
        assert_eq!(
            values(&proc),
            owned(&[("token", VALUE), ("file", "from a file"), ("mcp-only", "from a file")])
        );
        let mut stdio = proc.stdio().unwrap().unwrap();
        stdio.stdin.write_all(b"ping\n").await.unwrap();
        let mut line = String::new();
        BufReader::new(stdio.stdout).read_line(&mut line).await.unwrap();
        assert_eq!(line, "ping\n");
        assert_eq!(
            seen(&dir).await,
            format!(
                "TOKEN={VALUE}\nFROM_FILE=from a file\nPLAIN=p\nORRERY_REMOTE_TOKEN=<unset>\nORRERY_REMOTE_OTHER=<unset>\n"
            )
        );
        let argv = dir.read("argv");
        let encoded = to_base64(VALUE.as_bytes());
        for needle in ["s3cr3t", &encoded, "from a file", "withheld-value"] {
            assert!(!argv.contains(needle), "{needle}");
        }
    });
}

#[test]
fn drops_exactly_one_trailing_newline_from_a_remote_file_as_a_local_host_does() {
    local(async {
        let dir = TempWorkspace::new();
        let host = fake_ssh(&dir, &[]);
        let secret = dir.write("s", "two\n\n");
        let agent = AgentSpec {
            command: "true".to_owned(),
            ..AgentSpec::new("a".to_owned(), Default::default())
        };
        let options = options(&dir, vec![file("s", &secret, &[])], &[]);
        let proc = host.spawn_agent(&agent, options).await.unwrap();
        assert_eq!(values(&proc), owned(&[("s", "two\n")]));
    });
}

#[test]
fn refuses_a_missing_remote_value_before_the_agent_starts_with_no_local_fallback() {
    local(async {
        let dir = TempWorkspace::new();
        let host = fake_ssh(&dir, &[]);
        let spawn = async |secret| {
            let options = options(&dir, vec![secret], &[]);
            host.spawn_agent(&env_reporter(&[]), options).await.err().unwrap()
        };
        let error = spawn(env("t", "ORRERY_UNSET_REMOTE", &["T"])).await;
        assert_eq!(
            error.message(),
            "secret 't' is unavailable: environment variable ORRERY_UNSET_REMOTE is not set on host 'build-box'"
        );
        assert_eq!(error.detail("reason"), Some(&json!("missing")));
        assert_eq!(error.detail("hostId"), Some(&json!("build-box")));
        let error = spawn(file("f", &dir.join("absent"), &["F"])).await;
        assert_eq!(error.detail("secret"), Some(&json!("f")));
        assert_eq!(error.detail("reason"), Some(&json!("missing")));
        assert!(!dir.join("seen").exists());
    });
}

#[test]
fn refuses_a_name_that_is_not_one_before_connecting_and_a_connection_that_ends_early() {
    local(async {
        let dir = TempWorkspace::new();
        let agent = AgentSpec {
            command: "x".to_owned(),
            ..AgentSpec::new("a".to_owned(), Default::default())
        };
        let nowhere = ssh_host(Path::new("orrery-no-such-ssh-binary"));
        let secrets = |fills: &str| options(&dir, vec![env("t", "OK", &[fills])], &[]);
        let error = nowhere.spawn_agent(&agent, secrets("A;rm")).await.err().unwrap();
        assert_eq!(
            error.message(),
            "environment variable name 'A;rm' cannot carry a secret"
        );
        let host = ssh_host(&dir.script("ssh", "exit 255"));
        let error = host.spawn_agent(&agent, secrets("T")).await.err().unwrap();
        assert_eq!(error.code().as_str(), "AGENT_TRANSPORT");
        assert_eq!(
            error.message(),
            "the connection to host 'build-box' ended (exit 255) before the agent started"
        );
    });
}

/// A fake ssh whose remote shell traces every command (as a login profile that turned on `xtrace`
/// would) into `stderr`, after running `setup` in that same shell. It runs the script it is sent
/// (`sh -c '<script>'`) itself, so the trace covers the preamble.
fn tracing_ssh(dir: &TempWorkspace, shell: &str, setup: &str) -> SshHost {
    ssh_host(&dir.script(
        "ssh",
        &format!(
            r#"while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift 3
export ORRERY_REMOTE_TOKEN={PLAIN} ORRERY_REMOTE_OTHER={PLAIN}
eval "script=$1"
exec {shell} -x -c "{setup}$script" 2>>"{}""#,
            dir.join("stderr").display()
        ),
    ))
}

/// The shells of these that this machine has.
fn shells() -> Vec<&'static str> {
    let runs = |shell: &&str| {
        let ran = std::process::Command::new(shell).args(["-c", "true"]).status();
        ran.is_ok_and(|status| status.success())
    };
    ["/bin/sh", "bash", "dash"].into_iter().filter(runs).collect()
}

async fn spawn_with_token(dir: &TempWorkspace, host: &SshHost) -> Result<Rc<dyn AgentProcessHandle>> {
    let secrets = vec![env("token", "ORRERY_REMOTE_TOKEN", &["TOKEN"])];
    let withheld = ["ORRERY_REMOTE_TOKEN", "ORRERY_REMOTE_OTHER"];
    let options = options(dir, secrets, &withheld);
    host.spawn_agent(&env_reporter(&["TOKEN"]), options).await
}

fn assert_no_value(text: &str) {
    assert!(!text.contains(PLAIN), "{text}");
    assert!(!text.contains(&to_base64(PLAIN.as_bytes())), "{text}");
}

#[test]
fn keeps_values_and_their_encoding_out_of_a_tracing_shells_diagnostics() {
    for shell in shells() {
        local(async {
            let dir = TempWorkspace::new();
            let host = tracing_ssh(&dir, shell, "");
            let proc = spawn_with_token(&dir, &host).await.unwrap();
            assert_eq!(values(&proc), owned(&[("token", PLAIN)]));
            assert_eq!(seen(&dir).await, format!("TOKEN={PLAIN}\n"), "{shell}");
            let stderr = dir.read("stderr");
            assert!(stderr.contains("set +xv"), "{shell}");
            assert_no_value(&stderr);
        });
    }
}

fn reason(error: &OrreryError) -> Option<&str> {
    error.detail("reason").and_then(Json::as_str)
}

#[test]
fn stops_before_the_agent_starts_when_the_environment_cannot_be_set_or_withheld() {
    for shell in shells() {
        for setup in ["readonly TOKEN; ", "readonly ORRERY_REMOTE_OTHER; "] {
            local(async {
                let dir = TempWorkspace::new();
                let host = tracing_ssh(&dir, shell, setup);
                let error = spawn_with_token(&dir, &host).await.err().unwrap();
                assert_eq!(error.code().as_str(), "AGENT_TRANSPORT", "{shell} {setup}");
                // bash reports the failed builtin; dash exits on it, which is fail-closed too.
                if shell == "bash" {
                    assert_eq!(reason(&error), Some("environment"), "{setup}");
                }
                assert_no_value(&format!("{error:?}"));
                assert!(!dir.join("seen").exists(), "{shell} {setup}");
                assert_no_value(&std::fs::read_to_string(dir.join("stderr")).unwrap_or_default());
            });
        }
    }
}

/// A remote `base64` that prints `output` instead of encoding, and exits with `status`.
fn broken_encoder(dir: &TempWorkspace, output: &str, status: i32) -> String {
    let encoder = format!("cat >/dev/null\nprintf '%s' '{output}'\nexit {status}");
    let encoder = dir.script("bin/base64", &encoder);
    format!("PATH={}:$PATH; ", encoder.parent().unwrap().display())
}

#[test]
fn does_not_start_the_agent_when_the_encoder_is_broken() {
    let canonical = to_base64(PLAIN.as_bytes());
    let cases = [
        ("", 0, "environment"),
        ("!!not*base64", 0, "report"),
        // Exactly what a working encoder prints for this value, but with a failing status.
        (&canonical, 1, "environment"),
    ];
    for (output, status, expected) in cases {
        local(async {
            let dir = TempWorkspace::new();
            let setup = broken_encoder(&dir, output, status);
            let host = tracing_ssh(&dir, "/bin/sh", &setup);
            let error = spawn_with_token(&dir, &host).await.err().unwrap();
            assert_eq!(error.code().as_str(), "AGENT_TRANSPORT");
            assert_eq!(reason(&error), Some(expected), "{output} {status}");
            never_seen(&dir).await;
        });
    }
}

#[test]
fn does_not_start_the_agent_when_the_value_is_not_utf_8_text_that_round_trips() {
    // Disposable bytes: a stray continuation byte, and an encoded UTF-16 surrogate.
    for bytes in [&[0x61, 0xff, 0x62][..], &[0x61, 0xed, 0xa0, 0x80]] {
        local(async {
            let dir = TempWorkspace::new();
            let host = tracing_ssh(&dir, "/bin/sh", "");
            std::fs::write(dir.join("not-text"), bytes).unwrap();
            let secrets = vec![file("bin", &dir.join("not-text"), &["TOKEN"])];
            let agent = env_reporter(&["TOKEN"]);
            let started = host.spawn_agent(&agent, options(&dir, secrets, &[])).await;
            assert_eq!(reason(&started.err().unwrap()), Some("report"));
            never_seen(&dir).await;
        });
    }
}

#[test]
fn answers_a_command_for_its_exit_status_alone() {
    local(async {
        let dir = TempWorkspace::new();
        let host = fake_ssh(&dir, &[]);
        let status = host.exec_status().unwrap();
        assert_eq!(status.exec_status("echo unseen; exit 3", 5_000).await.unwrap(), Some(3));
        assert_eq!(status.exec_status("sleep 7", 50).await.unwrap(), None);
    });
}
