//! What the process that started this one passed on in the environment, for this process alone.

use std::env;

use orrery_base::{Json, OrreryError, Result};
use orrery_mcp::session_toolset::SessionTokenSource;

/// The CLI that `orrery serve` came from, from `ORRERY_DAEMON_HOST` (packages/cli/src/rust-daemon.ts).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliHost {
    /// The Node that ran the CLI, for the parts that stay JavaScript.
    pub node: String,
    /// The module loader flags it ran with.
    pub node_args: Vec<String>,
    /// The CLI's entry file.
    pub cli: String,
    /// Where the CLI's own files are: the repository, or the directory of the one-file bundle.
    pub assets: String,
    pub version: String,
}

impl CliHost {
    fn parse(text: &str) -> Result<CliHost> {
        let invalid = || OrreryError::new("CONFIG_INVALID", "ORRERY_DAEMON_HOST is not what 'orrery serve' passes");
        let host: Json = orrery_js::json::parse(text).map_err(|_| invalid())?;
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
                assets: text("assets")?,
                version: text("version")?,
            })
        };
        read().ok_or_else(invalid)
    }
}

/// Values meant for one daemon launch. They are out of the environment once taken, so nothing the
/// daemon starts inherits them. An empty value counts as none, as it does in the TypeScript.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    /// `None`: this program was started directly.
    pub host: Option<CliHost>,
    pub first_run_launch: Option<String>,
    /// The app's request to switch its store's backend (#339), as `parse_store_switch_request` reads it.
    pub store_switch: Option<String>,
    pub update_attempt: Option<String>,
    pub update_launch: Option<String>,
    pub managed_update_control: Option<String>,
    pub managed_update_addon: Option<String>,
    /// End with the process that started this one.
    pub stop_with_launcher: bool,
    /// For `mcp --toolset <name>`: the one credential it has.
    pub session_token: SessionTokenSource,
}

impl Launch {
    /// Take the values out of this process's environment.
    ///
    /// # Safety
    ///
    /// No other thread may run yet: the environment is not safe to change beside a reader.
    #[expect(unsafe_code)]
    pub unsafe fn take() -> Result<Launch> {
        Launch::read(|name| {
            let value = env::var(name).ok();
            // SAFETY: the caller promises that this is the only thread.
            unsafe { env::remove_var(name) };
            value
        })
    }

    fn read(mut take: impl FnMut(&str) -> Option<String>) -> Result<Launch> {
        // The addon is a Node library. What it does is built into this program.
        take("ORRERY_OWNED_FS_ADDON");
        let session_token = SessionTokenSource::take(&mut take);
        let mut take = |name| take(name).filter(|value| !value.is_empty());
        let host = take("ORRERY_DAEMON_HOST");
        let launch = Launch {
            host: None,
            first_run_launch: take("ORRERY_FIRST_RUN_LAUNCH"),
            store_switch: take("ORRERY_STORE_SWITCH"),
            update_attempt: take("ORRERY_UPDATE_ATTEMPT"),
            update_launch: take("ORRERY_UPDATE_LAUNCH"),
            managed_update_control: take("ORRERY_MANAGED_UPDATE_CONTROL"),
            managed_update_addon: take("ORRERY_MANAGED_UPDATE_ADDON"),
            stop_with_launcher: take("ORRERY_STOP_WITH_LAUNCHER").as_deref() == Some("1"),
            session_token,
        };
        Ok(Launch {
            host: host.as_deref().map(CliHost::parse).transpose()?,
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

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn takes_every_value_once() {
        let mut env = HashMap::from([
            ("ORRERY_STOP_WITH_LAUNCHER", "1"),
            ("ORRERY_UPDATE_ATTEMPT", ""),
            ("ORRERY_OWNED_FS_ADDON", "/addon.node"),
            ("ORRERY_STORE_SWITCH", "sqlite:ab"),
            (
                "ORRERY_DAEMON_HOST",
                r#"{"node":"/n","nodeArgs":["--import","tsx"],"cli":"/c","assets":"/a","version":"1.2.3"}"#,
            ),
            ("PATH", "p"),
        ]);
        let launch = Launch::read(|name| env.remove(name).map(str::to_owned)).unwrap();
        assert_eq!(env, HashMap::from([("PATH", "p")]));
        assert!(launch.stop_with_launcher);
        assert_eq!(
            (launch.update_attempt.as_deref(), launch.store_switch.as_deref()),
            (None, Some("sqlite:ab"))
        );
        assert_eq!(launch.version(), "1.2.3");
        assert_eq!(launch.host.unwrap().node_args, ["--import", "tsx"]);
    }

    #[test]
    fn knows_the_release_it_was_built_from() {
        let manifest = include_str!("../../../../package.json");
        assert!(manifest.contains(&format!("\"version\": \"{}\"", Launch::default().version())));
    }

    #[test]
    fn refuses_a_host_it_cannot_read() {
        let read =
            |text: &'static str| Launch::read(move |name| (name == "ORRERY_DAEMON_HOST").then(|| text.to_owned()));
        assert!(read("{}").is_err() && read("nonsense").is_err());
        assert_eq!(read("").unwrap(), Launch::default());
    }
}
