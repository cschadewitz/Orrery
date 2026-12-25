//! `orrery-daemon mcp --toolset <name>`: the stdio server of a session toolset, which the daemon has an
//! agent's host start beside the agent. The operator's own tools are the CLI's (`orrery mcp`).
//!
//! From packages/cli/src/commands/mcp.ts.

use std::io::Write as _;
use std::rc::Rc;

use orrery_base::{OrreryError, Result};
use orrery_mcp::session_toolset::{DaemonSessionBackend, SessionTokenSource, serve_session_toolset_stdio};
use orrery_model::PEER_COLLABORATION_FLAG;
use orrery_model::features::{feature_enabled, feature_turn_on};
use orrery_protocol::{SESSION_DAEMON_URL_ENV, SessionToolsetName};

use crate::args::Args;

/// A session toolset's feature flag, if it has one: it is refused while the flag is off.
fn toolset_flag(toolset: SessionToolsetName) -> Option<&'static str> {
    match toolset {
        SessionToolsetName::Peers => Some(PEER_COLLABORATION_FLAG),
    }
}

/// What the server is made of. A missing token fails here, before stdio opens.
fn prepare(
    args: &Args,
    endpoint: Option<String>,
    token: SessionTokenSource,
) -> Result<(SessionToolsetName, DaemonSessionBackend)> {
    let invalid = |message: String| OrreryError::new("CONFIG_INVALID", message);
    let named = args.flags.text("toolset").unwrap_or("operator");
    if named == "operator" {
        return Err(invalid("the operator toolset is served by 'orrery mcp'".to_owned()));
    }
    let toolset = SessionToolsetName::parse(named).ok_or_else(|| {
        let names: Vec<_> = SessionToolsetName::ALL.iter().map(|name| name.as_str()).collect();
        invalid(format!(
            "unknown toolset '{named}': use one of operator, {}",
            names.join(", ")
        ))
    })?;
    if let Some(flag) = toolset_flag(toolset)
        && !feature_enabled(flag)
    {
        return Err(invalid(format!("the {named} toolset needs {}", feature_turn_on(flag))));
    }
    let endpoint = args.flags.text("endpoint").map(str::to_owned).or(endpoint);
    let Some(endpoint) = endpoint.filter(|endpoint| !endpoint.is_empty()) else {
        return Err(invalid(format!(
            "orrery mcp needs --endpoint (or {SESSION_DAEMON_URL_ENV})"
        )));
    };
    if args.flags.text("token-env").is_some_and(|name| !name.is_empty()) {
        return Err(invalid(
            "a session toolset takes its token from ORRERY_SESSION_TOKEN".to_owned(),
        ));
    }
    Ok((toolset, DaemonSessionBackend::new(&endpoint, toolset, token.read()?)?))
}

pub async fn mcp(args: Args, token: SessionTokenSource) -> Result<()> {
    let endpoint = std::env::var(SESSION_DAEMON_URL_ENV).ok();
    let (toolset, backend) = prepare(&args, endpoint, token)?;
    // Standard output belongs entirely to MCP.
    // Not `eprintln!`, which panics when standard error is closed.
    let on_error = || _ = writeln!(std::io::stderr(), "Orrery session MCP transport error");
    let (input, output) = (tokio::io::stdin(), tokio::io::stdout());
    serve_session_toolset_stdio(toolset, Rc::new(backend), input, output, on_error).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_model::features::only_features;

    fn refusal(words: &[&str], endpoint: Option<&str>, token: Option<&str>) -> String {
        let args = crate::args::parse(words.iter().map(|word| (*word).to_owned())).unwrap();
        let token =
            SessionTokenSource::take(|name| token.filter(|_| name == "ORRERY_SESSION_TOKEN").map(str::to_owned));
        match prepare(&args, endpoint.map(str::to_owned), token) {
            Ok((toolset, _)) => format!("serves {}", toolset.as_str()),
            Err(error) => error.message().to_owned(),
        }
    }

    #[test]
    fn serves_a_session_toolset_with_its_flag_an_endpoint_and_a_token() {
        let peers = ["mcp", "--toolset", "peers"];
        let url = Some("http://127.0.0.1:6722");
        {
            let _flags = only_features(&[]);
            assert!(refusal(&peers, url, Some("t")).starts_with("the peers toolset needs the experimental"));
        }
        let _flags = only_features(&[PEER_COLLABORATION_FLAG]);
        assert_eq!(refusal(&peers, url, Some("t")), "serves peers");
        assert_eq!(
            refusal(
                &["mcp", "--toolset", "peers", "--endpoint", "http://10.0.0.2:1"],
                url,
                Some("t")
            ),
            "a session toolset reaches only a loopback daemon over HTTP"
        );
        assert_eq!(
            refusal(&peers, None, Some("t")),
            "orrery mcp needs --endpoint (or ORRERY_DAEMON_URL)"
        );
        assert_eq!(
            refusal(&["mcp", "--toolset", "peers", "--token-env", "X"], url, Some("t")),
            "a session toolset takes its token from ORRERY_SESSION_TOKEN"
        );
        assert_eq!(
            refusal(&peers, url, None),
            "a session token is required in ORRERY_SESSION_TOKEN or ORRERY_SESSION_TOKEN_FD"
        );
        assert_eq!(
            refusal(&["mcp", "--toolset", "x"], url, Some("t")),
            "unknown toolset 'x': use one of operator, peers"
        );
        assert_eq!(
            refusal(&["mcp"], url, Some("t")),
            "the operator toolset is served by 'orrery mcp'"
        );
    }
}
