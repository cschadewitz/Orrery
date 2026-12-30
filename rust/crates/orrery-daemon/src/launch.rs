//! What the process that started this one passed on in the environment, for this process alone.

use std::env;
use std::io::BufRead;

use orrery_base::{ErrorCode, Json, OrreryError, Result};
use orrery_hooks::plugin_host::PluginHostProgram;
use orrery_mcp::session_toolset::SessionTokenSource;
use serde::{Deserialize, Serialize};

/// The CLI that `orrery serve` came from, from `ORRERY_DAEMON_HOST` (packages/cli/src/rust-daemon.ts).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliHost {
    /// The Node that ran the CLI, for the parts that stay JavaScript.
    pub node: String,
    /// The module loader flags it ran with.
    pub node_args: Vec<String>,
    /// The CLI's entry file.
    pub cli: String,
    /// The program that runs `config.plugins` (packages/cli/src/plugin-host.ts).
    pub plugin_host: String,
    /// Where the CLI's own files are: the repository, or the directory of the one-file bundle.
    pub assets: String,
    pub version: String,
    /// The addon for new files that the plugin host loads, from `ORRERY_OWNED_FS_ADDON`, which the desktop app sets.
    pub owned_fs_addon: Option<String>,
}

fn invalid_host() -> OrreryError {
    OrreryError::new(
        ErrorCode::ConfigInvalid,
        "ORRERY_DAEMON_HOST is not what 'orrery serve' passes",
    )
}

impl CliHost {
    fn read(host: &Json) -> Result<CliHost> {
        let text = |name: &str| Some(host.get(name)?.as_str()?.to_owned());
        let read = || {
            Some(CliHost {
                node: text("node")?,
                node_args: host
                    .get("nodeArgs")?
                    .as_array()?
                    .iter()
                    .map(|arg| Some(arg.as_str()?.to_owned()))
                    .collect::<Option<_>>()?,
                cli: text("cli")?,
                plugin_host: text("pluginHost")?,
                assets: text("assets")?,
                version: text("version")?,
                owned_fs_addon: None,
            })
        };
        read().ok_or_else(invalid_host)
    }

    pub fn plugin_host_program(&self) -> PluginHostProgram {
        let mut args = self.node_args.clone();
        args.push(self.plugin_host.clone());
        PluginHostProgram {
            node: self.node.clone(),
            args,
            owned_fs_addon: self.owned_fs_addon.clone(),
        }
    }
}

/// The installed plugins that a trusted launcher vouches for, by the digest of their manifest
/// (docs/contracts/installed-plugin-release-v1.md). The plugin host checks them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstalledPluginRelease {
    pub root: String,
    pub manifest_path: String,
    pub manifest_sha256: String,
}

/// Longer than any reference: three strings, two of them paths.
const LONGEST_REFERENCE: u64 = 64 * 1024;

impl InstalledPluginRelease {
    /// The reference that `serveWithInstalledPluginRelease` writes to this program's standard input, one
    /// line of JSON. `host` only says that it is there. The CLI writes `host` itself at every start, so no
    /// flag, configuration or variable that `orrery serve` is given can make a daemon look for one.
    fn read(host: &Json, stdin: impl BufRead) -> Result<Option<InstalledPluginRelease>> {
        match host.get("installedPluginRelease").map(Json::as_str) {
            None => return Ok(None),
            Some(Some("stdin")) => {}
            Some(_) => return Err(invalid_host()),
        }
        let mut line = String::new();
        let read = stdin.take(LONGEST_REFERENCE).read_line(&mut line);
        let reference = read.ok().and_then(|_| orrery_js::json::parse(&line).ok());
        let reference = reference.and_then(|reference| orrery_js::json::from_value(reference).ok());
        reference.map(Some).ok_or_else(|| {
            let message = "standard input does not name the installed plugin release that 'orrery serve' announced";
            OrreryError::new(ErrorCode::ConfigInvalid, message)
        })
    }
}

/// Values meant for one daemon launch. They are out of the environment once taken, so nothing the
/// daemon starts inherits them. An empty value counts as none, as it does in the TypeScript.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    /// `None`: this program was started directly.
    pub host: Option<CliHost>,
    pub installed_plugin_release: Option<InstalledPluginRelease>,
    pub first_run_launch: Option<String>,
    /// The app's request to switch its store's backend (#339), as `parse_store_switch_request` reads it.
    pub store_switch: Option<String>,
    pub update_attempt: Option<String>,
    pub update_launch: Option<String>,
    pub managed_update_control: Option<String>,
    pub managed_update_addon: Option<String>,
    /// End with the process that started this one, and wait for the port of the daemon before it.
    pub stop_with_launcher: bool,
    /// End with the desktop app, which holds the other end of this process's standard input.
    pub stop_with_owner: bool,
    /// End with this process: the CLI, whose child this one is, or the launcher of that CLI.
    pub ends_with: Option<i32>,
    /// For `mcp --toolset <name>`: the one credential it has.
    pub session_token: SessionTokenSource,
}

impl Launch {
    /// Take the values out of this process's environment, and the one on its standard input. From then on
    /// Windows looks for no program in the current directory, neither for this process nor for what it starts:
    /// that is often a checkout, which may hold a `git.exe` of its own. The TypeScript has this from the
    /// Agent SDK, which sets the variable when it is loaded.
    ///
    /// # Safety
    ///
    /// No other thread may run yet: the environment is not safe to change beside a reader.
    #[expect(unsafe_code)]
    pub unsafe fn take() -> Result<Launch> {
        let take = |name: &str| {
            let value = env::var(name).ok();
            // SAFETY: the caller promises that this is the only thread.
            unsafe { env::remove_var(name) };
            value
        };
        // SAFETY: as above.
        unsafe { env::set_var("NoDefaultCurrentDirectoryInExePath", "1") };
        Launch::read(take, std::io::stdin().lock())
    }

    fn read(mut take: impl FnMut(&str) -> Option<String>, stdin: impl BufRead) -> Result<Launch> {
        let session_token = SessionTokenSource::take(&mut take);
        let mut take = |name| take(name).filter(|value| !value.is_empty());
        let owned_fs_addon = take("ORRERY_OWNED_FS_ADDON");
        let host = take("ORRERY_DAEMON_HOST");
        let launch = Launch {
            host: None,
            installed_plugin_release: None,
            first_run_launch: take("ORRERY_FIRST_RUN_LAUNCH"),
            store_switch: take("ORRERY_STORE_SWITCH"),
            update_attempt: take("ORRERY_UPDATE_ATTEMPT"),
            update_launch: take("ORRERY_UPDATE_LAUNCH"),
            managed_update_control: take("ORRERY_MANAGED_UPDATE_CONTROL"),
            managed_update_addon: take("ORRERY_MANAGED_UPDATE_ADDON"),
            stop_with_launcher: take("ORRERY_STOP_WITH_LAUNCHER").as_deref() == Some("1"),
            stop_with_owner: take("ORRERY_STOP_WITH_OWNER").as_deref() == Some("1"),
            ends_with: None,
            session_token,
        };
        let Some(host) = host else { return Ok(launch) };
        let host = orrery_js::json::parse(&host).map_err(|_| invalid_host())?;
        Ok(Launch {
            ends_with: (host.get("endsWith").and_then(Json::as_i64)).and_then(|process| process.try_into().ok()),
            host: Some(CliHost {
                owned_fs_addon,
                ..CliHost::read(&host)?
            }),
            installed_plugin_release: InstalledPluginRelease::read(&host, stdin)?,
            ..launch
        })
    }

    /// The release version, as `hello.orreryVersion` reports it.
    pub fn version(&self) -> &str {
        self.host.as_ref().map_or(env!("ORRERY_VERSION"), |host| &host.version)
    }
}

/// Give the standard streams back their blocking mode. Node may have changed it before it put this
/// program in its place, and a write that would block is an error here.
#[cfg(unix)]
pub fn blocking_stdio() {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    fn block(stream: impl std::os::fd::AsFd) {
        if let Ok(flags) = fcntl_getfl(&stream)
            && flags.contains(OFlags::NONBLOCK)
        {
            _ = fcntl_setfl(&stream, flags - OFlags::NONBLOCK);
        }
    }
    block(std::io::stdin());
    block(std::io::stdout());
    block(std::io::stderr());
}

#[cfg(not(unix))]
pub fn blocking_stdio() {}

/// Keep the file or directory that a launcher gave as standard input, open for as long as this process
/// runs and out of reach of what it starts.
///
/// It is locked: one writer per state volume (docker/server/entrypoint), one lifetime per server
/// installation (tools/deploy/orrery-release.py). Node, which this program replaces, passes on the standard
/// streams alone, and the lock lasts until the last process that has the file has ended.
#[cfg(unix)]
pub fn keep_lock_on_stdin() {
    use rustix::fs::{FileType, fstat};
    let stdin = std::io::stdin();
    let kind = fstat(&stdin).map(|stat| FileType::from_raw_mode(stat.st_mode));
    if !matches!(kind, Ok(FileType::RegularFile | FileType::Directory)) {
        return;
    }
    // Where a step fails, standard input stays as it is and the lock with it.
    if let Ok(kept) = rustix::io::fcntl_dupfd_cloexec(&stdin, 3) {
        std::mem::forget(kept);
        if let Ok(null) = std::fs::File::open("/dev/null") {
            _ = rustix::stdio::dup2_stdin(null);
        }
    }
}

#[cfg(not(unix))]
pub fn keep_lock_on_stdin() {}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    const NOTHING: &[u8] = b"";

    #[test]
    fn takes_every_value_once() {
        let mut env = HashMap::from([
            ("ORRERY_STOP_WITH_LAUNCHER", "1"),
            ("ORRERY_STOP_WITH_OWNER", "1"),
            ("ORRERY_UPDATE_ATTEMPT", ""),
            ("ORRERY_OWNED_FS_ADDON", "/addon.node"),
            ("ORRERY_STORE_SWITCH", "sqlite:ab"),
            (
                "ORRERY_DAEMON_HOST",
                r#"{"node":"/n","nodeArgs":["--import","tsx"],"cli":"/c","pluginHost":"/p","assets":"/a","version":"1.2.3"}"#,
            ),
            ("PATH", "p"),
        ]);
        let launch = Launch::read(|name| env.remove(name).map(str::to_owned), NOTHING).unwrap();
        assert_eq!(env, HashMap::from([("PATH", "p")]));
        assert!(launch.stop_with_launcher && launch.stop_with_owner && launch.ends_with.is_none());
        assert_eq!(
            (launch.update_attempt.as_deref(), launch.store_switch.as_deref()),
            (None, Some("sqlite:ab"))
        );
        assert_eq!(launch.version(), "1.2.3");
        assert_eq!(launch.installed_plugin_release, None);
        let program = launch.host.unwrap().plugin_host_program();
        assert_eq!(
            (program.node.as_str(), program.args),
            ("/n", ["--import", "tsx", "/p"].map(str::to_owned).to_vec())
        );
        assert_eq!(program.owned_fs_addon.as_deref(), Some("/addon.node"));
    }

    fn host(installed: &str) -> String {
        format!(r#"{{"node":"n","nodeArgs":[],"cli":"c","pluginHost":"p","assets":"a","version":"1"{installed}}}"#)
    }

    /// Start with `host` in the environment and `stdin` on standard input.
    fn launched(host: &str, stdin: &str) -> Result<Launch> {
        Launch::read(
            |name| (name == "ORRERY_DAEMON_HOST").then(|| host.to_owned()),
            stdin.as_bytes(),
        )
    }

    #[test]
    fn reads_an_installed_plugin_release_only_from_standard_input_and_only_when_announced() {
        let announced = host(r#","installedPluginRelease":"stdin""#);
        let reference = r#"{"root":"/r","manifestPath":"m.json","manifestSha256":"ab"}"#;
        let launch = launched(&announced, &format!("{reference}\nmore")).unwrap();
        let release = launch.installed_plugin_release.unwrap();
        assert_eq!(
            (&*release.root, &*release.manifest_path, &*release.manifest_sha256),
            ("/r", "m.json", "ab")
        );
        assert_eq!(launched(&host(""), reference).unwrap().installed_plugin_release, None);
        for stdin in ["", "\n", "nonsense", r#"{"root":"/r"}"#] {
            let refused = launched(&announced, stdin).unwrap_err();
            assert!(refused.is(ErrorCode::ConfigInvalid), "{stdin:?}");
        }
        // The variable itself never holds the reference.
        for given in [reference, "true", r#""file""#] {
            assert!(launched(&host(&format!(r#","installedPluginRelease":{given}"#)), reference).is_err());
        }
    }

    #[test]
    fn follows_the_cli_it_is_a_child_of_without_a_launcher_of_its_own() {
        let launch = launched(&host(r#","endsWith":4711"#), "").unwrap();
        assert_eq!((launch.ends_with, launch.stop_with_launcher), (Some(4711), false));
        assert_eq!(launched(&host(""), "").unwrap().ends_with, None);
    }

    #[test]
    fn knows_the_release_it_was_built_from() {
        let manifest = include_str!("../../../../package.json");
        assert!(manifest.contains(&format!("\"version\": \"{}\"", Launch::default().version())));
    }

    #[test]
    fn refuses_a_host_it_cannot_read() {
        assert!(launched("{}", "").is_err() && launched("nonsense", "").is_err());
        assert_eq!(launched("", "").unwrap(), Launch::default());
    }
}
