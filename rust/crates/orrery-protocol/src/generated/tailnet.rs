//! Generated from packages/protocol/src/tailnet.ts by rust/schema-export. Do not edit.

/// The workstream's flag (packages/core/src/features.ts).
pub const TAILNET_FLAG: &str = "tailnet-hosts";

/// How a command line or daemon turns the feature on, for a refusal to name. The desktop app has
/// its own switch (Config, App preferences) and says so itself.
pub const TAILNET_TURN_ON: &str = "Turn on the experimental tailnet-hosts feature: experimental: { tailnet-hosts: true } in orrery.config.yaml (the daemon reads it when it starts), or ORRERY_EXPERIMENTAL=tailnet-hosts.";

/// The flag of the daemon's tailnet HTTPS ingress and the app's saved HTTPS connections (#2448).
pub const TAILNET_HTTPS_FLAG: &str = "tailnet-https";

/// How a command line turns `tailnet-https` on, for a refusal to name (see `TAILNET_TURN_ON`).
pub const TAILNET_HTTPS_TURN_ON: &str = "Turn on the experimental tailnet-https feature: experimental: { tailnet-https: true } in orrery.config.yaml, or ORRERY_EXPERIMENTAL=tailnet-https.";

/// The Docker images workstream's flag (#1857), incubating: the proxy socket's route (#1863).
pub const DOCKER_IMAGES_FLAG: &str = "docker-images";

/// The type of [`TAILSCALE_CLI`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TailscaleCli {
    pub linux: &'static str,
    pub win32: &'static str,
}

/// Where the Tailscale CLI is installed, by platform. A fixed path, never a `PATH` lookup, so
/// nothing earlier on the user's `PATH` can stand in for it. Platforms without an entry have no
/// tailnet support yet (the list is hidden there).
pub const TAILSCALE_CLI: TailscaleCli = TailscaleCli {
    linux: "/usr/bin/tailscale",
    win32: "C:\\Program Files\\Tailscale\\tailscale.exe",
};
