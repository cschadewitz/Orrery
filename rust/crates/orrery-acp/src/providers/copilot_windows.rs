//! Windows profile ownership, access rules and reparse checks for Copilot CLI (#2258).

use std::time::Duration;

use orrery_base::exec_file::ExecFile;
use orrery_base::node_path::win32;
use orrery_js::string;

/// Windows PowerShell 5.1 exposes the raw NTFS security descriptor without loading a module.
/// Pass the path as data, never as part of the script. Inspect the whole chain in one process.
const INSPECT: &str = include_str!("copilot_windows.ps1");

pub async fn windows_profile_problems(dir: &str, exists: bool) -> Vec<String> {
    let said = match std::env::var("SystemRoot") {
        Ok(root) if win32::is_absolute(&root) => inspect(&root, dir, exists).await,
        // An unavailable or interrupted check must never count as a private profile.
        _ => None,
    };
    match said.as_deref() {
        Some("ok") => Vec::new(),
        Some(problem) => vec![format!("COPILOT_HOME: {problem}")],
        None => vec![format!(
            "COPILOT_HOME: cannot verify Windows permissions for {dir} with Windows PowerShell"
        )],
    }
}

/// What the script said, unless it said nothing or did not run to its end.
async fn inspect(root: &str, dir: &str, exists: bool) -> Option<String> {
    let powershell = win32::join(&[root, "System32", "WindowsPowerShell", "v1.0", "powershell.exe"]);
    let output = ExecFile::new(powershell, ["-NoProfile", "-NonInteractive", "-Command", INSPECT])
        .clear_env()
        .env("SystemRoot", root)
        .env("ORRERY_PROFILE_DIR", dir)
        .env("ORRERY_PROFILE_EXISTS", if exists { "1" } else { "0" })
        .timeout(Duration::from_secs(10))
        .windows_hide()
        .run()
        .await
        .ok()?;
    let said = string::trim(&output.stdout);
    (!said.is_empty()).then(|| said.to_owned())
}
