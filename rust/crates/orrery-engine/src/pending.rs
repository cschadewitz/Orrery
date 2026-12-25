//! Stand-ins for the host contract until HOSTS pushes `orrery_contracts::agents::host`. Delete a
//! stand-in when the real one lands.

use async_trait::async_trait;
use orrery_base::Result;

#[derive(Clone, Debug, Default)]
pub struct HostExecOptions {
    pub cwd: Option<String>,
    pub stdin: Option<String>,
    pub timeout_ms: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct ExecResult {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[async_trait(?Send)]
pub trait HostFileSystem {
    async fn exists(&self, path: &str) -> Result<bool>;
    async fn mkdirp(&self, path: &str) -> Result<()>;
}

#[async_trait(?Send)]
pub trait AgentHost {
    fn id(&self) -> &str;
    /// `host instanceof LocalHost`.
    fn is_local(&self) -> bool;
    fn fs(&self) -> &dyn HostFileSystem;
    async fn exec(&self, command: &str, options: HostExecOptions) -> Result<ExecResult>;
    fn join_path(&self, parts: &[&str]) -> String;
}

/// POSIX single-quote escaping for commands sent through a shell.
pub fn shell_quote(text: &str) -> String {
    if orrery_js::regexp!(r"^[A-Za-z0-9_\-./=:@%+]+$").test(text) {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}
