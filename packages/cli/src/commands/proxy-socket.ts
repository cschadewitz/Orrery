/**
 * `orrery serve --proxy-socket <socket>` (#1863): the daemon's second listener for a
 * containerized daemon, which a TLS-terminating sidecar (a Tailscale or Caddy container that
 * shares the socket's directory) fronts. It is the tailnet ingress listener (#1644) under a
 * name that does not assume Tailscale on this host:
 *
 * - behind the incubating `docker-images` flag, not `tailnet-hosts`;
 * - no Tailscale release check here (#1645 reads the local `tailscaled`, which a container
 *   does not have): the sidecar's image is the compose file's pin, and the daemon's rules on
 *   the socket do not trust anything Tailscale-specific (no app capability gate);
 * - token authentication only, and never together with `--tailnet-ingress`.
 *
 * The socket's directory must already exist, owned by the daemon's user with mode 0700; the
 * sidecar runs as root or as the daemon's user, so nothing else can connect.
 */
import { featureEnabled, OrreryError } from "@orrery/core";

export const DOCKER_IMAGES_FLAG = "docker-images";

export interface ProxySocketRequest {
  socketPath: string;
}

export function proxySocketRequest(
  flags: Record<string, unknown>,
  env: Readonly<Record<string, string | undefined>> = process.env,
): ProxySocketRequest | undefined {
  const socketPath = flags["proxy-socket"];
  if (socketPath === undefined) return undefined;
  if (typeof socketPath !== "string" || socketPath === "")
    throw new OrreryError("CONFIG_INVALID", "--proxy-socket needs the path of the proxy socket");
  if (!featureEnabled(DOCKER_IMAGES_FLAG, { env }))
    throw new OrreryError(
      "CONFIG_INVALID",
      "--proxy-socket needs the incubating docker-images feature: start the daemon with ORRERY_INCUBATING=docker-images",
    );
  if (flags["unauthenticated-loopback"])
    throw new OrreryError(
      "CONFIG_INVALID",
      "--proxy-socket needs token authentication, not --unauthenticated-loopback",
    );
  if (flags["tailnet-ingress"] !== undefined)
    throw new OrreryError(
      "CONFIG_INVALID",
      "--proxy-socket and --tailnet-ingress open the same listener: give one of them",
    );
  return { socketPath };
}
