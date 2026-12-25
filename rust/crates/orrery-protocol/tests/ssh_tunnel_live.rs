//! The tunnel against a real sshd ("SshTunnel against a real sshd" in
//! packages/protocol/test/remote-access.test.ts). As there, the tests run where
//! `ORRERY_SSH_TUNNEL_TEST` names one: `{"destination":"user@127.0.0.1","sshPort":2222,"identity":
//! "/path/key"}`. The ssh-tunnel workflow sets one up.

use std::rc::Rc;
use std::time::Duration;

use orrery_base::ExecFile;
use orrery_protocol::remote_access::*;
use orrery_testkit::{TempWorkspace, local, until};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Live {
    destination: String,
    ssh_port: Option<i64>,
    identity: String,
}

/// The sshd to test against, where there is one.
fn live() -> Option<Live> {
    let named = std::env::var("ORRERY_SSH_TUNNEL_TEST").ok()?;
    Some(orrery_js::json::from_value(orrery_js::json::parse(&named).unwrap()).unwrap())
}

impl Live {
    fn profile(&self, remote_port: u16) -> ConnectionProfile {
        ConnectionProfile {
            ssh_port: self.ssh_port,
            identity_file: Some(self.identity.clone()),
            remote_port: i64::from(remote_port),
            ..ConnectionProfile::new("live".to_owned(), "Live".to_owned(), self.destination.clone())
        }
    }
}

fn tunnel(profile: ConnectionProfile, pins: &str, change: impl FnOnce(&mut SshTunnelOptions)) -> SshTunnel {
    let mut options = SshTunnelOptions::new(profile, pins);
    options.backoff = Backoff {
        initial_ms: 100,
        max_ms: 500,
    };
    change(&mut options);
    SshTunnel::new(options)
}

/// A stand-in daemon on the remote loopback, which is this machine's: it answers every connection
/// with what it was asked.
async fn daemon() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    orrery_base::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            orrery_base::spawn(async move {
                let mut asked = vec![0; 1024];
                while let Ok(n @ 1..) = socket.read(&mut asked).await {
                    let answer = [b"orrery: ", &asked[..n]].concat();
                    if socket.write_all(&answer).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

/// Ask over one new connection, and read the answer to its end.
async fn ask(tunnel: &SshTunnel, question: &str) -> String {
    let mut connection = tunnel.connect().unwrap();
    connection.write_all(question.as_bytes()).await.unwrap();
    connection.shutdown().await.unwrap();
    let mut answer = String::new();
    connection.read_to_string(&mut answer).await.unwrap();
    answer
}

async fn refused(tunnel: SshTunnel) -> TunnelRefusalCode {
    let error = tunnel.open().await.unwrap_err();
    error.downcast_ref::<TunnelRefusal>().expect("a refusal").0
}

fn pins(dir: &TempWorkspace) -> String {
    dir.join("live.known_hosts").to_str().unwrap().to_owned()
}

#[test]
fn pins_on_first_connect_carries_each_connection_on_its_own_ssh_and_refuses_a_changed_key() {
    let Some(live) = live() else { return };
    local(async {
        let dir = TempWorkspace::new();
        let (pins, port) = (pins(&dir), daemon().await);
        let open = || tunnel(live.profile(port), &pins, |_| {});
        let first = open();
        first.open().await.unwrap();
        assert_eq!(pin_state(&pins), PinState::Pinned);
        assert_eq!(first.pinned_keys(), Some(tunnel_key_identity(&pins, false)));
        let (one, other) = tokio::join!(ask(&first, "one"), ask(&first, "other"));
        assert_eq!([one, other], ["orrery: one", "orrery: other"]);

        // Dropping one connection ends its ssh only; the next is a fresh stream.
        let mut doomed = first.connect().unwrap();
        doomed.write_all(b"x").await.unwrap();
        let mut read = [0; 9];
        doomed.read_exact(&mut read).await.unwrap();
        drop(doomed);
        assert_eq!(first.state(), TunnelState::Open);
        assert_eq!(ask(&first, "next").await, "orrery: next");
        first.close().await;

        // The pinned key is now enforced: swap in a different key for the same host entry.
        let pinned = std::fs::read_to_string(&pins).unwrap();
        let alias = pinned.split_whitespace().next().unwrap();
        let other = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
        std::fs::write(&pins, format!("{alias} {other}\n")).unwrap();
        assert_eq!(refused(open()).await, TunnelRefusalCode::HostKeyChanged);

        // An enrolled pin that is emptied or deleted fails closed.
        std::fs::write(&pins, "").unwrap();
        assert_eq!(refused(open()).await, TunnelRefusalCode::HostKeyMissing);
        std::fs::remove_file(&pins).unwrap();
        assert_eq!(refused(open()).await, TunnelRefusalCode::HostKeyMissing);
    });
}

#[test]
fn opens_a_pinned_only_tunnel_only_once_another_connect_has_pinned_the_server() {
    let Some(live) = live() else { return };
    local(async {
        let dir = TempWorkspace::new();
        let (pins, port) = (pins(&dir), daemon().await);
        let open = |pinned_only| tunnel(live.profile(port), &pins, |options| options.pinned_only = pinned_only);
        assert_eq!(refused(open(true)).await, TunnelRefusalCode::HostKeyMissing);
        assert_eq!(pin_state(&pins), PinState::None);
        let first = open(false);
        first.open().await.unwrap();
        first.close().await;
        let watching = open(true);
        watching.open().await.unwrap();
        assert_eq!(ask(&watching, "one").await, "orrery: one");
        watching.close().await;
    });
}

#[test]
fn runs_a_command_whose_standard_input_ends_and_carries_a_long_answer_whole() {
    let Some(live) = live() else { return };
    local(async {
        let dir = TempWorkspace::new();
        let tunnel = tunnel(live.profile(daemon().await), &pins(&dir), |_| {});
        tunnel.open().await.unwrap();
        // `node -` runs its standard input: it ends at once only if that does.
        let empty = tunnel.exec(&["node".to_owned(), "-".to_owned()], 60_000).await.unwrap();
        assert_eq!((empty.code, empty.stdout.as_str()), (0, ""));
        let version = tunnel.exec(&["node".to_owned(), "--version".to_owned()], 60_000).await;
        assert!(version.unwrap().stdout.starts_with('v'));
        let missing = tunnel.exec(&["orrery-no-such-cli".to_owned()], 60_000).await.unwrap();
        assert!(command_not_found(&missing), "{missing:?}");

        let mut connection = tunnel.connect().unwrap();
        let sent = "0123456789abcdef".repeat(64 * 1024);
        let (mut read, mut write) = tokio::io::split(&mut connection);
        let mut received = String::new();
        let send = async {
            write.write_all(sent.as_bytes()).await.unwrap();
            write.shutdown().await.unwrap();
        };
        let (_, got) = tokio::join!(send, read.read_to_string(&mut received));
        got.unwrap();
        assert_eq!(received.replace("orrery: ", "").len(), sent.len());
        assert_eq!(received.replace("orrery: ", ""), sent);
        tunnel.close().await;
    });
}

#[test]
fn refuses_failed_auth_a_missing_ssh_and_a_server_that_is_not_there() {
    let Some(live) = live() else { return };
    local(async {
        let dir = TempWorkspace::new();
        let (pins, profile) = (pins(&dir), live.profile(daemon().await));
        let nowhere = dir.join("none").to_str().unwrap().to_owned();
        let keyless = ConnectionProfile {
            identity_file: Some(nowhere.clone()),
            ..profile.clone()
        };
        assert_eq!(
            refused(tunnel(keyless, &pins, |_| {})).await,
            TunnelRefusalCode::AuthFailed
        );
        let without_ssh = tunnel(profile.clone(), &pins, |options| {
            let ssh = options.spawn.clone();
            options.spawn = Rc::new(move |_, args, stdin| ssh(&nowhere, args, stdin));
        });
        assert_eq!(refused(without_ssh).await, TunnelRefusalCode::SshMissing);
        let away = ConnectionProfile {
            ssh_port: Some(i64::from(ephemeral_loopback_port().unwrap())),
            ..profile
        };
        assert_eq!(
            refused(tunnel(away, &pins, |_| {})).await,
            TunnelRefusalCode::Unreachable
        );
    });
}

#[test]
fn ignores_every_ssh_config_the_effective_settings_are_orrerys() {
    let Some(live) = live() else { return };
    local(async {
        let dir = TempWorkspace::new();
        let pins = pins(&dir);
        let args = hop_args(&tunnel_hops(&live.profile(6722), &pins, 0).daemon).unwrap();
        // `ssh -G` prints the configuration ssh would use for exactly these arguments, then exits.
        let carried = args.iter().position(|arg| arg == "-W").unwrap();
        let mut asked = vec!["-G".to_owned()];
        asked.extend(
            args[..carried]
                .iter()
                .chain(&args[carried + 2..])
                .filter(|arg| *arg != "-v")
                .cloned(),
        );
        let printed = ExecFile::new("ssh", asked).run().await.unwrap().stdout;
        let setting = |name: &str| -> Vec<&str> {
            let lines = printed.lines().filter_map(|line| line.split_once(' '));
            lines.filter(|(key, _)| *key == name).map(|(_, value)| value).collect()
        };
        for (name, value) in [
            ("stricthostkeychecking", "accept-new"),
            ("batchmode", "yes"),
            ("exitonforwardfailure", "yes"),
            ("hostkeyalias", "orca-live"), // rename-keep: the alias pins were made under, kept
            ("forwardagent", "no"),
            ("permitlocalcommand", "no"),
        ] {
            assert_eq!(setting(name), [value], "{name}");
        }
        // A user config's LocalForward would show here: none applies.
        for name in [
            "localforward",
            "remoteforward",
            "dynamicforward",
            "proxycommand",
            "localcommand",
        ] {
            assert_eq!(setting(name), [""; 0], "{name}");
        }
        // Both known-hosts sources are the pin file and nothing else.
        for name in ["userknownhostsfile", "globalknownhostsfile"] {
            assert_eq!(setting(name).join(" ").replace('\\', "/"), pins.replace('\\', "/"));
        }
    });
}

#[test]
fn reaches_the_server_through_an_app_owned_jump_host_with_its_own_pin() {
    let Some(live) = live() else { return };
    local(async {
        let dir = TempWorkspace::new();
        let pins = pins(&dir);
        let mut profile = live.profile(daemon().await);
        profile.jump = Some(ConnectionProfileJump {
            ssh_port: live.ssh_port,
            identity_file: Some(live.identity.clone()),
            ..ConnectionProfileJump::new(live.destination.clone())
        });
        let tunnel = tunnel(profile, &pins, |_| {});
        tunnel.open().await.unwrap();
        assert_eq!(ask(&tunnel, "far").await, "orrery: far");
        let read = |file: &str| std::fs::read_to_string(file).unwrap();
        assert!(read(&pins).starts_with("orca-live ")); // rename-keep: the alias pins were made under, kept
        assert!(read(&format!("{pins}.jump")).starts_with("orca-live-jump ")); // rename-keep: the alias pins were made under, kept
        tunnel.close().await;
    });
}

#[test]
fn a_missing_remote_daemon_is_no_fault_of_the_tunnel() {
    let Some(live) = live() else { return };
    // The Windows OpenSSH server never refuses the channel to a closed port: a request there just
    // times out.
    if cfg!(windows) {
        return;
    }
    local(async {
        let dir = TempWorkspace::new();
        let nothing = ephemeral_loopback_port().unwrap();
        let tunnel = Rc::new(tunnel(live.profile(nothing), &pins(&dir), |_| {}));
        tunnel.open().await.unwrap();
        let ended = Rc::new(std::cell::Cell::new(false));
        orrery_base::spawn({
            let (tunnel, ended) = (tunnel.clone(), ended.clone());
            async move {
                let mut connection = tunnel.connect().unwrap();
                let mut read = Vec::new();
                let _ = connection.read_to_end(&mut read).await;
                ended.set(read.is_empty());
            }
        });
        until(|| ended.get()).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(tunnel.state(), TunnelState::Open);
        tunnel.close().await;
    });
}
