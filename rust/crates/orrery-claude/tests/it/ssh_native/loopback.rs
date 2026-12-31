//! A throwaway sshd for the current user on loopback, as `loopbackSshd({ commands: true })` in
//! packages/testing/src/two-daemons.ts starts one: a fresh pinned host key, and a client key that may run
//! commands and nothing else. The client reads only a generated configuration, so no ambient `~/.ssh/config`,
//! agent or control socket takes part.

use std::io::Write as _;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_contracts::agents::model::SshHost as SshSpec;
use orrery_hosts::ssh_host::{SshHost, SshHostOptions};

use crate::support::{TempDir, chmod};

const SSHD: &str = "/usr/sbin/sshd";

pub struct LoopbackSshd {
    dir: TempDir,
    listener: Child,
    user: String,
}

impl LoopbackSshd {
    /// An sshd that takes logins; none where none is installed, unless this run must have one.
    pub fn start() -> Option<Self> {
        if !Path::new(SSHD).exists() {
            let required = std::env::var("ORRERY_REQUIRE_SSHD").is_ok_and(|value| value == "1");
            assert!(!required, "ORRERY_REQUIRE_SSHD=1 but {SSHD} is not installed");
            // Straight to the stream: what a passing test prints is not shown.
            let _ = writeln!(
                std::io::stderr(),
                "nothing tested: no {SSHD}; set ORRERY_REQUIRE_SSHD=1 to require it"
            );
            return None;
        }
        let dir = TempDir::new();
        let user = orrery_sys::os::user_info().unwrap().username;
        let port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        write_keys(&dir, port);
        write_configs(&dir, port, &user);
        let listener = Command::new(SSHD)
            .args(["-D", "-f", &dir.join("sshd_config"), "-E", &dir.join("sshd.log")])
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let mut sshd = Self { dir, listener, user };
        sshd.accepts_a_login();
        Some(sshd)
    }

    fn accepts_a_login(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while let Err(why) = run("ssh", &["-F", &self.dir.join("ssh_config"), "127.0.0.1", "true"]) {
            let exited = self.listener.try_wait().unwrap();
            if exited.is_some() || Instant::now() > deadline {
                let log = std::fs::read_to_string(self.dir.join("sshd.log")).unwrap_or_default();
                panic!("sshd takes no login ({exited:?}): {why}\n{log}");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Where its files are, which is in the arguments of every `ssh` to it.
    pub fn dir(&self) -> &str {
        self.dir.path()
    }

    /// This sshd as an agent host.
    pub fn host(&self, id: &str) -> SshSpec {
        let mut spec = SshSpec::new(id.to_owned(), "127.0.0.1".to_owned());
        spec.user = Some(self.user.clone());
        spec.ssh_args = vec!["-F".to_owned(), self.dir.join("ssh_config")];
        spec
    }

    /// From now on no new connection can be made; one that is up stays up.
    pub fn stop_listening(&mut self) {
        // An error is one that has ended already.
        let _ = self.listener.kill();
        self.listener.wait().unwrap();
    }
}

impl Drop for LoopbackSshd {
    fn drop(&mut self) {
        self.stop_listening();
    }
}

/// An agent host without its SFTP session, which these tests do not use.
pub fn over(spec: SshSpec) -> Rc<SshHost> {
    let options = SshHostOptions {
        sftp: false,
        ..SshHostOptions::default()
    };
    Rc::new(SshHost::new(spec, options))
}

/// Runs a command to its end, within five seconds.
fn run(command: &str, args: &[&str]) -> Result<(), String> {
    let ended = Command::new("timeout")
        .args(["5", command])
        .args(args)
        .output()
        .unwrap();
    if ended.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&ended.stderr);
    Err(format!("{command}: {}: {}", ended.status, said.trim()))
}

/// The host's key, which the client trusts for this port and nothing else, and the client's, which opens a
/// command but no forwarding, agent or terminal.
fn write_keys(dir: &TempDir, port: u16) {
    for (file, comment) in [("hostkey", "orrery-fixture-host"), ("client", "orrery-fixture-client")] {
        let file = dir.join(file);
        run(
            "ssh-keygen",
            &["-q", "-t", "ed25519", "-N", "", "-C", comment, "-f", &file],
        )
        .unwrap();
    }
    let public = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap();
    write_private(dir, "authorized_keys", &format!("restrict {}", public("client.pub")));
    let host = public("hostkey.pub");
    let host: Vec<&str> = host.split(' ').take(2).collect();
    write_private(dir, "known_hosts", &format!("[127.0.0.1]:{port} {}\n", host.join(" ")));
}

fn write_configs(dir: &TempDir, port: u16, user: &str) {
    let root = dir.path();
    // The keys live in a temporary directory whose parents this user does not own, hence no StrictModes.
    dir.write(
        "sshd_config",
        &format!(
            "Port {port}
ListenAddress 127.0.0.1
HostKey {root}/hostkey
PidFile {root}/sshd.pid
AuthorizedKeysFile {root}/authorized_keys
AllowUsers {user}
PubkeyAuthentication yes
PasswordAuthentication no
KbdInteractiveAuthentication no
StrictModes no
AllowTcpForwarding local
PermitOpen 127.0.0.1:*
AllowAgentForwarding no
AllowStreamLocalForwarding no
X11Forwarding no
PermitTunnel no
PermitTTY no
PermitUserEnvironment no
"
        ),
    );
    write_private(
        dir,
        "ssh_config",
        &format!(
            "Host 127.0.0.1
  HostName 127.0.0.1
  Port {port}
  User {user}
  IdentityFile {root}/client
  IdentitiesOnly yes
  IdentityAgent none
  AddKeysToAgent no
  ForwardAgent no
  ForwardX11 no
  ControlMaster no
  ControlPath none
  ControlPersist no
  BatchMode yes
  PasswordAuthentication no
  KbdInteractiveAuthentication no
  StrictHostKeyChecking yes
  UserKnownHostsFile {root}/known_hosts
  GlobalKnownHostsFile /dev/null
  UpdateHostKeys no
  CheckHostIP no
  ProxyCommand none
  ProxyJump none
  PermitLocalCommand no
  ConnectTimeout 5
  ServerAliveInterval 5
  ServerAliveCountMax 2
  LogLevel ERROR
"
        ),
    );
}

fn write_private(dir: &TempDir, file: &str, text: &str) {
    let path = dir.write(file, text);
    chmod(&path, 0o600);
}
