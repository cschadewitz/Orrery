//! `serve --proxy-socket <socket>` (#1863), from packages/cli/src/commands/proxy-socket.ts: the
//! daemon's second listener for a containerized daemon, which a TLS-terminating sidecar (a
//! Tailscale or Caddy container that shares the socket's directory) fronts. It is the tailnet
//! ingress listener (#1644) under a name that does not assume Tailscale on this host:
//!
//! - behind the incubating `docker-images` flag, not `tailnet-hosts`;
//! - no Tailscale release check here (#1645 reads the local `tailscaled`, which a container does
//!   not have): the sidecar's image is the compose file's pin, and the daemon's rules on the socket
//!   do not trust anything Tailscale-specific (no app capability gate);
//! - token authentication only, and never together with `--tailnet-ingress`.
//!
//! The socket's directory must already exist, owned by the daemon's user with mode 0700; the
//! sidecar must run as root or as the daemon's user, so nothing else can connect.
//!
//! The socket's checks cannot prove the sidecar is private: refusing a request that carries
//! Tailscale's Funnel marker says nothing about a public proxy that never sets it. Private ingress,
//! the forwarded scheme and the forwarded client address are the sidecar's deployment requirements
//! (docs/daemon-security.md); the bearer credential stays mandatory and the only identity.

use std::future::Future;

use orrery_base::{ErrorCode, OrreryError, Promise, Result};
use orrery_core::features::feature_enabled;
use orrery_guards::agent_sandbox_probe::{AgentSandboxStatus, namespace_preflight_line};
use orrery_protocol::DOCKER_IMAGES_FLAG;

use crate::args::Flags;

/// The path of the socket to listen on, or `None` when none was asked for.
pub fn proxy_socket_request(flags: &Flags) -> Result<Option<&str>> {
    let Some(socket_path) = flags.text("proxy-socket") else {
        return Ok(None);
    };
    let refusal = if socket_path.is_empty() {
        "--proxy-socket needs the path of the proxy socket"
    } else if !feature_enabled(DOCKER_IMAGES_FLAG) {
        "--proxy-socket needs the incubating docker-images feature: start the daemon with \
         ORRERY_INCUBATING=docker-images"
    } else if flags.on("unauthenticated-loopback") {
        "--proxy-socket needs token authentication, not --unauthenticated-loopback"
    } else if flags.text("tailnet-ingress").is_some() {
        "--proxy-socket and --tailnet-ingress open the same listener: give one of them"
    } else {
        return Ok(Some(socket_path));
    };
    Err(OrreryError::new(ErrorCode::ConfigInvalid, refusal))
}

/// What the namespace preflight has to say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamespacePreflight {
    pub line: String,
    /// For stderr.
    pub warning: bool,
}

/// The agent namespace preflight at `serve`'s start (#1862): only with the incubating `docker-images`
/// flag and on Linux, otherwise nothing runs and nothing is printed. Started before the daemon listens
/// so its deadline overlaps start-up; the caller awaits it when it prints. A failure is a warning line
/// for stderr. Advisory either way.
pub fn start_namespace_preflight<F>(platform: &str, probe: impl FnOnce() -> F) -> Option<Promise<NamespacePreflight>>
where
    F: Future<Output = AgentSandboxStatus> + 'static,
{
    if !feature_enabled(DOCKER_IMAGES_FLAG) || platform != "linux" {
        return None;
    }
    let probing = probe();
    Some(Promise::start(async move {
        let status = probing.await;
        NamespacePreflight {
            line: namespace_preflight_line(&status),
            warning: matches!(status, AgentSandboxStatus::Unavailable { .. }),
        }
    }))
}

#[cfg(test)]
mod tests {
    use orrery_core::features::only_features;
    use orrery_guards::agent_sandbox_probe::AgentSandboxVia;

    use super::*;

    fn request(words: &[&str]) -> Result<Option<String>> {
        let args = crate::args::parse(words.iter().map(|word| (*word).to_owned())).unwrap();
        proxy_socket_request(&args.flags).map(|path| path.map(str::to_owned))
    }

    #[test]
    fn needs_the_docker_images_feature_only_when_asked_for() {
        let off = only_features(&[]);
        assert_eq!(request(&[]).unwrap(), None);
        let refusal = request(&["--proxy-socket", "/run/orrery/proxy/orrery.sock"]).unwrap_err();
        assert!(refusal.message().contains("docker-images"));
        drop(off);
        let _on = only_features(&["docker-images"]);
        let path = request(&["--proxy-socket", "/run/orrery/proxy/orrery.sock"]).unwrap();
        assert_eq!(path.as_deref(), Some("/run/orrery/proxy/orrery.sock"));
    }

    #[test]
    fn refuses_an_empty_path_the_unauthenticated_mode_and_the_tailnet_ingress_beside_it() {
        let _on = only_features(&["docker-images"]);
        for (words, says) in [
            (&["--proxy-socket="][..], "path"),
            (
                &["--proxy-socket=/s.sock", "--unauthenticated-loopback"],
                "token authentication",
            ),
            (
                &["--proxy-socket=/s.sock", "--tailnet-ingress=/t.sock"],
                "same listener",
            ),
        ] {
            assert!(request(words).unwrap_err().message().contains(says), "{words:?}");
        }
    }

    async fn passed() -> AgentSandboxStatus {
        AgentSandboxStatus::Available {
            via: AgentSandboxVia::Bubblewrap,
        }
    }

    #[test]
    fn probes_nothing_and_prints_nothing_with_the_flag_off_or_off_linux() {
        let probe = || -> std::future::Ready<AgentSandboxStatus> { panic!("nothing to probe for") };
        for others in [&[][..], &["tailnet-hosts"]] {
            let _off = only_features(others);
            assert!(start_namespace_preflight("linux", probe).is_none());
        }
        let _on = only_features(&["docker-images"]);
        assert!(start_namespace_preflight("darwin", probe).is_none());
    }

    #[tokio::test(flavor = "local")]
    async fn prints_the_advisory_preflight_line_with_the_flag_on_and_a_failure_as_a_warning() {
        let _on = only_features(&["docker-images"]);
        let said = start_namespace_preflight("linux", passed).unwrap().await;
        let start = "agent namespace preflight: passed via bubblewrap (advisory: ";
        assert!(said.line.starts_with(start), "{}", said.line);
        assert!(!said.warning);

        let failed = || async {
            AgentSandboxStatus::Unavailable {
                reason: "no root-owned bwrap or unshare in /usr/bin or /bin".to_owned(),
            }
        };
        let said = start_namespace_preflight("linux", failed).unwrap().await;
        let start =
            "agent namespace preflight: failed (no root-owned bwrap or unshare in /usr/bin or /bin) (advisory: ";
        assert!(said.line.starts_with(start), "{}", said.line);
        assert!(said.warning);
    }
}
