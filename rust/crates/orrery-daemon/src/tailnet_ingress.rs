//! `serve --tailnet-ingress <socket>` (#1645), from packages/cli/src/commands/tailnet-ingress.ts: decide
//! whether the daemon may open its tailnet ingress listener (#1644), and say how to point
//! `tailscale serve` at it.
//!
//! The ingress is enabled only when every condition holds; otherwise `serve` refuses to start rather
//! than starting without the listener that was asked for:
//!
//! - the experimental `tailnet-https` flag is on;
//! - token authentication (never `--unauthenticated-loopback`);
//! - the running `tailscaled` (which terminates HTTPS for serve) is a vetted release build and the CLI
//!   is the same release, read with `tailscale version --daemon --json` from the CLI's fixed install
//!   path. A daemon that does not answer, a development, unrecognized or mismatched build, or a newer
//!   release refuses.
//!
//! Orrery never runs `tailscale serve` from the daemon (it is not root, and serve's Unix-socket targets
//! need root): it prints the one command, which the owner or a root setup step runs.

use orrery_base::{ErrorCode, Json, OrreryError, Result};
use orrery_js::json;
use orrery_protocol::tailnet::{
    TAILNET_HTTPS_TURN_ON, TailscaleClient, TailscaleRun, check_ingress_tailscale, tailscale_serve_args,
};

use crate::args::Flags;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TailnetIngressRequest {
    pub socket_path: String,
    pub app_capability: Option<String>,
    /// The command that points `tailscale serve` at the socket, for the owner to run as root.
    pub serve_command: String,
    /// The tailnet HTTPS name (`CertDomains`) serve answers on, when the tailnet lists one. Without it
    /// serve cannot terminate TLS yet, which [`HTTPS_WARNING`] says.
    pub cert_domain: Option<String>,
}

pub const HTTPS_WARNING: &str = "this tailnet lists no HTTPS certificate domain yet; turn on MagicDNS and HTTPS certificates for the tailnet before running the serve command";

fn cli(client: &TailscaleClient) -> &str {
    client.cli.as_deref().unwrap_or("tailscale")
}

/// What the CLI answers to a command that prints JSON; `None` when it fails or prints something else.
async fn ask(client: &TailscaleClient, args: &[&str]) -> Option<Json> {
    match (client.run)(cli(client), args).await {
        TailscaleRun::Exited { code: 0, stdout } => json::parse(&stdout).ok(),
        _ => None,
    }
}

/// The tailnet HTTPS name `tailscale status --json` lists first in `CertDomains`, which it does only
/// when MagicDNS and HTTPS certificates are on for the tailnet; `None` when it lists none or does not
/// answer. Its absence is a warning, not a refusal, for the ingress alone: the owner may turn HTTPS on
/// after the daemon starts, and serve itself refuses until then.
async fn cert_domain(client: &TailscaleClient) -> Option<String> {
    let status = ask(client, &["status", "--json"]).await?;
    let domains = status.get("CertDomains")?.as_array()?;
    let name = domains.iter().filter_map(Json::as_str).find(|name| !name.is_empty())?;
    is_dns_name(name).then(|| name.to_ascii_lowercase())
}

/// A DNS name and nothing else: it becomes the dashboard's ingress origin.
fn is_dns_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let ends_well = |byte: Option<&u8>| byte.is_some_and(u8::is_ascii_alphanumeric);
    bytes.len() <= 253
        && ends_well(bytes.first())
        && ends_well(bytes.last())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

/// A warning when `tailscale serve status --json` shows Funnel turned on for `<name>:443`, the port the
/// serve command uses; `None` otherwise, also when serve does not answer. Advice only: the ingress
/// refuses every Funnel request whatever serve's configuration says.
pub async fn funnel_warning(name: &str, client: &TailscaleClient) -> Option<String> {
    let status = ask(client, &["serve", "status", "--json"]).await?;
    let port = format!("{name}:443");
    let allow = status.get("AllowFunnel")?.as_object()?;
    let on = allow
        .iter()
        .any(|(key, value)| *value == Json::Bool(true) && key.to_lowercase() == port);
    on.then(|| {
        format!(
            "tailscale serve shows Funnel on for {port}, which puts that port on the public internet; the daemon refuses every Funnel request, but turn it off with 'tailscale funnel 443 off'"
        )
    })
}

/// Shell-quote one word for display: plain words stay as they are.
fn quote(word: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"_./:=@%+-".contains(&b);
    if !word.is_empty() && word.bytes().all(plain) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// The ingress the flags ask for, or `None` when none was asked for. `https` says whether the
/// `tailnet-https` flag is on.
pub async fn tailnet_ingress_request(
    flags: &Flags,
    https: bool,
    client: &TailscaleClient,
) -> Result<Option<TailnetIngressRequest>> {
    let refuse = |message: &str| Err(OrreryError::new(ErrorCode::ConfigInvalid, message));
    let app_capability = flags.text("tailnet-app-capability");
    let Some(socket_path) = flags.text("tailnet-ingress") else {
        return match app_capability {
            Some(_) => refuse("--tailnet-app-capability needs --tailnet-ingress"),
            None => Ok(None),
        };
    };
    if socket_path.is_empty() {
        return refuse("--tailnet-ingress needs the path of the ingress socket");
    }
    if app_capability == Some("") {
        return refuse("--tailnet-app-capability needs a capability name");
    }
    if !https {
        return refuse(&format!(
            "--tailnet-ingress needs the tailnet-https feature. {TAILNET_HTTPS_TURN_ON}"
        ));
    }
    if flags.on("unauthenticated-loopback") {
        return refuse("--tailnet-ingress needs token authentication, not --unauthenticated-loopback");
    }
    if let Err(detail) = check_ingress_tailscale(client).await {
        return refuse(&format!("tailnet ingress stays disabled: {detail}"));
    }
    let mut command = vec!["sudo".to_owned(), cli(client).to_owned()];
    command.extend(tailscale_serve_args(socket_path, app_capability));
    Ok(Some(TailnetIngressRequest {
        socket_path: socket_path.to_owned(),
        app_capability: app_capability.map(str::to_owned),
        serve_command: command.iter().map(|word| quote(word)).collect::<Vec<_>>().join(" "),
        cert_domain: cert_domain(client).await,
    }))
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use orrery_base::json;
    use orrery_core::features::{FeatureContext, only_features};
    use orrery_protocol::tailnet::tailnet_https_enabled;
    use orrery_testkit::local;
    use pretty_assertions::assert_eq;

    use super::*;

    const SOCKET: &str = "/srv/orrery/run/ingress.sock";

    fn version(cli: &str, daemon: &str) -> Json {
        json!({ "majorMinorPatch": cli, "short": cli, "daemonLong": daemon })
    }

    /// A Linux host whose CLI answers `version` and, for everything else, `status`.
    fn host(version: Json, status: Json) -> TailscaleClient {
        TailscaleClient {
            exists: Rc::new(|_| true),
            run: Rc::new(move |_, args| {
                let answer = if args[0] == "version" { &version } else { &status };
                let stdout = answer.to_string();
                Box::pin(async { TailscaleRun::Exited { code: 0, stdout } })
            }),
            ..TailscaleClient::on("linux")
        }
    }

    fn vetted(status: Json) -> TailscaleClient {
        host(version("1.104.6", "1.104.6-tabc1234def"), status)
    }

    fn listed() -> TailscaleClient {
        vetted(json!({ "CertDomains": ["box.tail1234.ts.net"] }))
    }

    fn request(words: &[&str], https: bool, client: &TailscaleClient) -> Result<Option<TailnetIngressRequest>> {
        let args = crate::args::parse(words.iter().map(|word| (*word).to_owned())).unwrap();
        local(tailnet_ingress_request(&args.flags, https, client))
    }

    fn refusal(words: &[&str], https: bool, client: &TailscaleClient) -> String {
        request(words, https, client).unwrap_err().message().to_owned()
    }

    #[test]
    fn is_off_without_the_flag() {
        assert_eq!(request(&[], true, &listed()).unwrap(), None);
        assert_eq!(
            refusal(&["--tailnet-app-capability", "example.com/cap/x"], true, &listed()),
            "--tailnet-app-capability needs --tailnet-ingress"
        );
    }

    #[test]
    fn answers_the_socket_and_the_root_serve_command_on_a_vetted_host() {
        let words = [
            "--tailnet-ingress",
            SOCKET,
            "--tailnet-app-capability",
            "example.com/cap/orrery",
        ];
        assert_eq!(
            request(&words, true, &listed()).unwrap(),
            Some(TailnetIngressRequest {
                socket_path: SOCKET.to_owned(),
                app_capability: Some("example.com/cap/orrery".to_owned()),
                serve_command: "sudo /usr/bin/tailscale serve --bg --https=443 --accept-app-caps=example.com/cap/orrery unix:/srv/orrery/run/ingress.sock".to_owned(),
                cert_domain: Some("box.tail1234.ts.net".to_owned()),
            })
        );
    }

    #[test]
    fn names_no_domain_when_the_tailnet_has_none_that_is_a_dns_name() {
        for domains in [
            json!(null),
            json!([]),
            json!([""]),
            json!(["a b"]),
            json!(["-a.ts.net"]),
            json!("a"),
        ] {
            let client = vetted(json!({ "CertDomains": domains }));
            let request = request(&["--tailnet-ingress", SOCKET], true, &client).unwrap().unwrap();
            assert_eq!(request.cert_domain, None, "{domains}");
        }
    }

    #[test]
    fn quotes_a_socket_path_with_spaces_in_the_printed_command() {
        let words = ["--tailnet-ingress", "/srv/my orrery's/ingress.sock"];
        assert_eq!(
            request(&words, true, &listed()).unwrap().unwrap().serve_command,
            r"sudo /usr/bin/tailscale serve --bg --https=443 'unix:/srv/my orrery'\''s/ingress.sock'"
        );
    }

    #[test]
    fn refuses_without_the_feature_with_the_unauthenticated_mode_or_on_an_unvetted_release() {
        let words = ["--tailnet-ingress", SOCKET];
        assert!(refusal(&words, false, &listed()).contains("tailnet-https"));
        assert_eq!(
            refusal(
                &["--tailnet-ingress", SOCKET, "--unauthenticated-loopback"],
                true,
                &listed()
            ),
            "--tailnet-ingress needs token authentication, not --unauthenticated-loopback"
        );
        for (release, daemon) in [
            ("1.102.0", "1.102.0-tabc1234def"),
            // 1.106's build stamp is one this Orrery does not read: still said as the release it is.
            ("1.106.6", "1.106.6-1-tbd219a182"),
        ] {
            let message = refusal(&words, true, &host(version(release, daemon), json!({})));
            let expected = format!("tailnet ingress stays disabled: Tailscale {release} is not vetted");
            assert!(message.starts_with(&expected), "{message}");
        }
        let absent = TailscaleClient {
            exists: Rc::new(|_| false),
            ..listed()
        };
        assert!(refusal(&words, true, &absent).contains("not installed"));
    }

    #[test]
    fn the_flag_it_was_part_of_still_turns_it_on() {
        let _off = only_features(&[]);
        for (named, on) in [("tailnet-https", true), ("tailnet-hosts", true), ("hooks", false)] {
            let env = |name: &str| (name == "ORRERY_EXPERIMENTAL").then(|| named.to_owned());
            let context = FeatureContext {
                env: Some(&env),
                ..FeatureContext::default()
            };
            assert_eq!(tailnet_https_enabled(&context), on, "{named}");
        }
    }

    #[test]
    fn warns_of_a_funnel_on_the_port_that_serve_uses() {
        let warning = |status: Json| local(funnel_warning("box.ts.net", &vetted(status)));
        let on = warning(json!({ "AllowFunnel": { "Box.ts.net:443": true } })).unwrap();
        assert!(on.contains("Funnel on for box.ts.net:443"), "{on}");
        for status in [
            json!({ "AllowFunnel": { "box.ts.net:443": false } }),
            json!({ "AllowFunnel": { "box.ts.net:8443": true } }),
            json!({ "AllowFunnel": null }),
            json!([]),
        ] {
            assert_eq!(warning(status), None);
        }
    }
}
