//! `serve`: compose the daemon and run it until it is told to stop, from `serveDaemon` in
//! packages/cli/src/commands/index.ts.

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result};

use crate::launcher_watch::{self, LauncherWatch, LauncherWatchOptions, port_given_up};
use crate::program::Context;

const DEFAULT_PORT: u16 = 6722;

pub async fn serve(context: Rc<Context>) -> Result<()> {
    let flags = &context.args.flags;
    let port = port(flags.text("port"))?;
    let host = flags.text("host").unwrap_or("127.0.0.1");
    // A managed Windows daemon ends with its scheduled task, and starts once the one before it has.
    let launcher = context
        .launch
        .stop_with_launcher
        .then(|| LauncherWatch::new(launcher_watch::parent(), LauncherWatchOptions::default()));
    if let Some(launcher) = &launcher {
        let waiting = || {
            context.out(&format!(
                "port {port} is in use; waiting for the daemon before this one to give it up"
            ));
        };
        port_given_up(host, port, waiting).await;
        launcher.look();
    }
    todo!("LEAD: the rest of serveDaemon")
}

/// `--port`, read as JavaScript's `Number` reads it.
fn port(given: Option<&str>) -> Result<u16> {
    let Some(text) = given else { return Ok(DEFAULT_PORT) };
    let number = orrery_js::number::from_string(text);
    if number.fract() == 0.0 && (0.0..=65535.0).contains(&number) {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a whole number in range"
        )]
        return Ok(number as u16);
    }
    Err(OrreryError::new(
        ErrorCode::ConfigInvalid,
        format!("--port must be a port number, got '{text}'"),
    ))
}

/// The loopback URL of a listener on `host`, or `None` when it does not listen on loopback.
pub fn loopback_endpoint(host: &str, port: u16) -> Option<String> {
    match host.trim_start_matches('[').trim_end_matches(']') {
        "127.0.0.1" | "localhost" | "0.0.0.0" => Some(format!("http://127.0.0.1:{port}")),
        "::1" | "::" => Some(format!("http://[::1]:{port}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_port_as_javascript_does() {
        for (text, number) in [
            ("0", 0),
            ("65535", 65535),
            ("", 0),
            (" 80 ", 80),
            ("0x10", 16),
            ("8e3", 8000),
            ("-0", 0),
        ] {
            assert_eq!(port(Some(text)).unwrap(), number, "{text:?}");
        }
        assert_eq!(port(None).unwrap(), DEFAULT_PORT);
        for text in ["65536", "-1", "1.5", "x", "NaN", "Infinity"] {
            assert_eq!(
                port(Some(text)).unwrap_err().message(),
                format!("--port must be a port number, got '{text}'")
            );
        }
    }

    #[test]
    fn names_only_loopback_listeners() {
        assert_eq!(loopback_endpoint("0.0.0.0", 1).as_deref(), Some("http://127.0.0.1:1"));
        assert_eq!(loopback_endpoint("[::1]", 2).as_deref(), Some("http://[::1]:2"));
        assert_eq!(loopback_endpoint("192.168.1.4", 3), None);
    }
}
