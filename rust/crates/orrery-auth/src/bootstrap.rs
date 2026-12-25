//! The local bootstrap path: how a client on the daemon's own machine gets a credential
//! without anyone copying a token around.
//!
//! At startup the daemon issues a fresh `owner` credential, revokes the one it issued last
//! time, and writes the token to `<authDir>/local-client.token`, readable by its owner alone.
//! A local client - the CLI, the desktop app's main process, an update supervisor - running as
//! the same user reads that file and sends the token. A process running as another user
//! cannot, which is the boundary loopback alone never gave. A client that is refused after
//! the daemon restarts re-reads the file once; that is the rotation working.
//!
//! Everything in the directory is the daemon's: the credentials file (hashes only), the
//! ownership map, the audit log and the token. It is created `0700` with a `.gitignore` of `*`
//! so a workspace under version control does not pick any of it up.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use orrery_base::Result;

use crate::audit::FileAuditSink;
use crate::credentials::{CredentialStore, IssueOptions, parse_token};
use crate::ownership::OwnershipStore;
use crate::principal::PresetName;
use crate::private_file;

pub const LOCAL_TOKEN_FILE: &str = "local-client.token";
pub const CREDENTIALS_FILE: &str = "credentials.json";
pub const OWNERSHIP_FILE: &str = "ownership.json";
pub const AUDIT_FILE: &str = "audit.jsonl";
/// The principal the bootstrap credential speaks for.
pub const LOCAL_OWNER: &str = "local-owner";

#[derive(Clone)]
pub struct AuthDirectory {
    pub dir: PathBuf,
    pub credentials: Rc<CredentialStore>,
    pub ownership: OwnershipStore,
    pub audit: Rc<FileAuditSink>,
    pub token_file: PathBuf,
}

/// Open (creating if needed) the daemon's auth directory and the three stores in it.
pub fn open_auth_directory(dir: &Path) -> Result<AuthDirectory> {
    private_file::create_dir(dir)?;
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        private_file::write(&ignore, "*\n")?;
    }
    Ok(AuthDirectory {
        dir: dir.to_owned(),
        credentials: Rc::new(CredentialStore::open(dir.join(CREDENTIALS_FILE))?),
        ownership: OwnershipStore::open(dir.join(OWNERSHIP_FILE))?,
        audit: Rc::new(FileAuditSink::new(dir.join(AUDIT_FILE))?),
        token_file: dir.join(LOCAL_TOKEN_FILE),
    })
}

/// Issue this start's local owner credential and write its token file. Every earlier
/// bootstrap credential is revoked first, so at most one is ever live. Returns the credential's id.
pub async fn bootstrap_local_owner(auth: &AuthDirectory) -> Result<String> {
    let opts = IssueOptions {
        principal: LOCAL_OWNER.to_owned(),
        label: Some("local client bootstrap".to_owned()),
        preset: Some(PresetName::Owner),
        ..IssueOptions::default()
    };
    auth.credentials.bootstrap(opts, &auth.token_file).await
}

/// Read a local client token: the client half of the bootstrap path. `None` when the
/// file is absent or does not hold a token - never the file's contents in an error.
pub fn read_local_token(token_file: &Path) -> Option<String> {
    let text = private_file::read(token_file).ok()?;
    let token = orrery_js::string::trim(&text);
    parse_token(token).map(|_| token.to_owned())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use orrery_base::in_flight::settled_within;
    use pretty_assertions::assert_eq;
    use tokio::task::LocalSet;

    use super::*;
    use crate::audit::{AuditEvent, AuditOutcome, AuditRecord, AuditSink as _, AuditTransport};

    const LINES: usize = 50;

    #[tokio::test]
    async fn what_was_recorded_last_is_on_disk_before_the_daemon_ends() {
        let dir = tempfile::tempdir().unwrap();
        let work = async {
            let opened = open_auth_directory(dir.path()).unwrap();
            for at in 0..LINES {
                opened.audit.record(AuditRecord::new(
                    at.to_string(),
                    AuditEvent::SessionClosed,
                    AuditTransport::Engine,
                    AuditOutcome::Succeeded,
                ));
            }
            opened.ownership.record("run", "alice").unwrap();
            assert!(settled_within(Duration::from_secs(20)).await);
        };
        LocalSet::new().run_until(work).await;
        let read = |name| std::fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!(read(AUDIT_FILE).lines().count(), LINES);
        assert!(read(OWNERSHIP_FILE).contains("alice"));
    }
}
