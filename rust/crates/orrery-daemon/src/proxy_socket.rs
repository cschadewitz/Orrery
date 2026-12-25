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

use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_core::features::feature_enabled;

use crate::args::Flags;

const DOCKER_IMAGES_FLAG: &str = "docker-images";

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

#[cfg(test)]
mod tests {
    use orrery_core::features::only_features;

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
}
