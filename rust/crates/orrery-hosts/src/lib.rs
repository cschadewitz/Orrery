//! Local and SSH hosts, SFTP, the remote file helper, secret delivery and the agent registry.
//!
//! Piece: HOSTS. See rust/PORTING.md.

#[cfg(test)]
mod fake_sftp_server;
#[cfg(test)]
mod file_bytes_tests;
pub mod local_host;
pub mod sftp;
mod ssh_file_bytes;
mod ssh_file_system;
pub mod ssh_host;
pub mod ssh_owned_fs;
pub mod ssh_owned_helper;
pub mod ssh_owned_helper_script;
mod ssh_workspace_look;
mod ssh_workspace_read;
mod ssh_write_bytes;
mod until_aborted;
pub mod workspace_changes;
pub mod workspace_look;
pub mod workspace_read;
#[cfg(test)]
mod write_bytes_tests;

use std::rc::Rc;

use orrery_contracts::agents::AgentHost;
use orrery_contracts::agents::model::HostSpec;

pub use local_host::{LocalFileSystem, LocalHost, read_local_secret};
pub use ssh_host::{SshHost, SshHostOptions, secret_preamble};

/// `createHost`: the host a spec describes.
pub fn create_host(spec: HostSpec) -> Rc<dyn AgentHost> {
    match spec {
        HostSpec::Local(spec) => Rc::new(LocalHost::new(spec)),
        HostSpec::Ssh(spec) => Rc::new(SshHost::new(spec, SshHostOptions::default())),
    }
}
