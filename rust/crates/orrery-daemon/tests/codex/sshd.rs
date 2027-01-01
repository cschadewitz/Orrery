//! A throwaway loopback sshd: a fresh pinned host key, a client key of its own, and a client that
//! reads only a generated config, so no ambient `~/.ssh/config`, agent or control socket takes part.
//!
//! The boundary is the current user on this machine, not a second machine: sshd logs in as the same
//! account. So both ends are here, and a test can look at every process of either.
//!
//! From `loopbackSshd({ commands: true })` in packages/testing/src/two-daemons.ts.

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use orrery_contracts::agents::SshHost as SshSpec;
use orrery_hosts::ssh_host::{SshHost, SshHostOptions};
use orrery_protocol::remote_access::ephemeral_loopback_port;
use tempfile::TempDir;

use crate::support::text;

const SSHD: &str = "/usr/sbin/sshd";
const READY: Duration = Duration::from_secs(20);

pub struct LoopbackSshd {
    sshd: Child,
    dir: TempDir,
    user: String,
}

impl LoopbackSshd {
    /// `None` where there is no sshd, unless `ORRERY_REQUIRE_SSHD=1` says the run must have it.
    pub fn start() -> Option<LoopbackSshd> {
        Self::serving(false)
    }

    /// `start`, whether or not with the SFTP subsystem (sshd's own `internal-sftp`). Without it a client
    /// is refused SFTP.
    pub fn serving(sftp: bool) -> Option<LoopbackSshd> {
        if !Path::new(SSHD).exists() {
            let required = std::env::var("ORRERY_REQUIRE_SSHD").is_ok_and(|value| value == "1");
            assert!(!required, "ORRERY_REQUIRE_SSHD=1 but {SSHD} is not installed");
            println!("skipped: no {SSHD}; set ORRERY_REQUIRE_SSHD=1 to require it");
            return None;
        }
        let dir = tempfile::Builder::new()
            .prefix("orrery-sshd-")
            .tempdir()
            .expect("a temporary directory");
        let user = run("id", &["-un"]).expect("a user").trim().to_owned();
        let port = ephemeral_loopback_port().expect("a free port");
        let at = |name: &str| text(&dir.path().join(name));
        for key in ["hostkey", "client"] {
            run(
                "ssh-keygen",
                &["-q", "-t", "ed25519", "-N", "", "-C", key, "-f", &at(key)],
            )
            .expect("a key");
        }
        let public = |key: &str| fs::read_to_string(at(&format!("{key}.pub"))).expect("a public key");
        // The key runs commands, as an SSH execution host needs (#336), and can do nothing else.
        fs::write(at("authorized_keys"), format!("restrict {}", public("client"))).expect("authorized keys");
        // The client trusts the generated host key, for this port, and nothing else.
        fs::write(at("known_hosts"), format!("[127.0.0.1]:{port} {}", public("hostkey"))).expect("known hosts");
        let mut server = vec![
            format!("Port {port}"),
            "ListenAddress 127.0.0.1".to_owned(),
            format!("HostKey {}", at("hostkey")),
            format!("PidFile {}", at("sshd.pid")),
            format!("AuthorizedKeysFile {}", at("authorized_keys")),
            format!("AllowUsers {user}"),
            "PubkeyAuthentication yes".to_owned(),
            "PasswordAuthentication no".to_owned(),
            "KbdInteractiveAuthentication no".to_owned(),
            // The keys live in a temp directory whose parents this user does not own.
            "StrictModes no".to_owned(),
            "AllowTcpForwarding local".to_owned(),
            "PermitOpen 127.0.0.1:*".to_owned(),
            "AllowAgentForwarding no".to_owned(),
            "AllowStreamLocalForwarding no".to_owned(),
            "X11Forwarding no".to_owned(),
            "PermitTunnel no".to_owned(),
            "PermitTTY no".to_owned(),
            "PermitUserEnvironment no".to_owned(),
        ];
        if sftp {
            server.push("Subsystem sftp internal-sftp".to_owned());
        }
        fs::write(at("sshd_config"), server.join("\n") + "\n").expect("sshd's config");
        let client = [
            "Host 127.0.0.1".to_owned(),
            "HostName 127.0.0.1".to_owned(),
            format!("Port {port}"),
            format!("User {user}"),
            format!("IdentityFile {}", at("client")),
            "IdentitiesOnly yes".to_owned(),
            "IdentityAgent none".to_owned(),
            "AddKeysToAgent no".to_owned(),
            "ForwardAgent no".to_owned(),
            "ForwardX11 no".to_owned(),
            "ControlMaster no".to_owned(),
            "ControlPath none".to_owned(),
            "ControlPersist no".to_owned(),
            "BatchMode yes".to_owned(),
            "PasswordAuthentication no".to_owned(),
            "KbdInteractiveAuthentication no".to_owned(),
            "StrictHostKeyChecking yes".to_owned(),
            format!("UserKnownHostsFile {}", at("known_hosts")),
            "GlobalKnownHostsFile /dev/null".to_owned(),
            "UpdateHostKeys no".to_owned(),
            "CheckHostIP no".to_owned(),
            "ProxyCommand none".to_owned(),
            "ProxyJump none".to_owned(),
            "PermitLocalCommand no".to_owned(),
            "ConnectTimeout 5".to_owned(),
            "ServerAliveInterval 5".to_owned(),
            "ServerAliveCountMax 2".to_owned(),
            "LogLevel ERROR".to_owned(),
        ];
        fs::write(at("ssh_config"), client.join("\n") + "\n").expect("the client's config");
        // -D: it stays in the foreground, so this process owns it.
        let sshd = Command::new(SSHD)
            .args(["-D", "-f", &at("sshd_config"), "-E", &at("sshd.log")])
            .stdin(Stdio::null())
            .spawn()
            .expect("sshd");
        let mut started = LoopbackSshd { sshd, dir, user };
        started.accepts_a_login();
        Some(started)
    }

    fn accepts_a_login(&mut self) {
        let deadline = Instant::now() + READY;
        let config = self.file("ssh_config");
        while let Err(refused) = run("ssh", &["-F", &config, "127.0.0.1", "true"]) {
            let exited = self.sshd.try_wait().expect("sshd's state");
            if exited.is_some() || Instant::now() > deadline {
                // An sshd that refused to start (a bad config, root without /run/sshd) says why here.
                let log = fs::read_to_string(self.file("sshd.log")).unwrap_or_default();
                panic!("sshd takes no login (it exited: {exited:?}): {refused}\n{log}");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn file(&self, name: &str) -> String {
        text(&self.dir.path().join(name))
    }

    /// This machine, over SSH.
    pub fn spec(&self) -> SshSpec {
        let mut spec = SshSpec::new("loopback".to_owned(), "127.0.0.1".to_owned());
        spec.user = Some(self.user.clone());
        spec.ssh_args = vec!["-F".to_owned(), self.file("ssh_config")];
        spec
    }

    /// This machine, over SSH commands alone.
    pub fn host(&self) -> SshHost {
        let options = SshHostOptions {
            sftp: false,
            ..SshHostOptions::default()
        };
        SshHost::new(self.spec(), options)
    }
}

impl Drop for LoopbackSshd {
    fn drop(&mut self) {
        let _ = self.sshd.kill();
        let _ = self.sshd.wait();
    }
}

/// What a program that succeeds prints, or what a failed one complains of.
fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let ran = Command::new(program).args(args).stdin(Stdio::null()).output();
    let ran = ran.map_err(|error| format!("{program}: {error}"))?;
    let printed = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    match ran.status.success() {
        true => Ok(printed(&ran.stdout)),
        false => Err(format!("{program}: {}: {}", ran.status, printed(&ran.stderr))),
    }
}

/// `/proc/<pid>/<file>` of every process on this machine. One that is gone, or not ours to read,
/// is left out.
pub fn of_every_process(file: &str) -> Vec<(u32, String)> {
    let entries = fs::read_dir("/proc").expect("the processes").flatten();
    let read = entries.filter_map(|entry| {
        let pid = entry.file_name().to_str()?.parse().ok()?;
        let content = fs::read(entry.path().join(file)).ok()?;
        Some((pid, String::from_utf8_lossy(&content).into_owned()))
    });
    read.collect()
}
