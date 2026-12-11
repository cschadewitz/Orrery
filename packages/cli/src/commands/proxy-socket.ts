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
 * sidecar must run as root or as the daemon's user, so nothing else can connect.
 *
 * The socket's checks cannot prove the sidecar is private: refusing a request that carries
 * Tailscale's Funnel marker says nothing about a public proxy that never sets it. Private
 * ingress, the forwarded scheme and the forwarded client address are the sidecar's deployment
 * requirements (docs/daemon-security.md); the bearer credential stays mandatory and the only
 * identity.
 */
import { namespacePreflightLine, type AgentSandboxStatus } from "@orrery/agents";
import { featureEnabled, OrreryError } from "@orrery/core";
import { DOCKER_IMAGES_FLAG } from "@orrery/protocol/tailnet";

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

/** What the namespace preflight needs from its caller; tests pass their own. */
export interface NamespacePreflightContext {
  env?: Readonly<Record<string, string | undefined>> | undefined;
  platform?: NodeJS.Platform | undefined;
  probe(this: void): Promise<AgentSandboxStatus>;
}

/**
 * The agent namespace preflight at `orrery serve` start (#1862): only with the incubating
 * `docker-images` flag and on Linux, otherwise nothing runs and nothing is printed. Started
 * before the daemon listens so its deadline overlaps start-up; the caller awaits it when it
 * prints. A failure is a warning line for stderr. Advisory either way.
 */
export function startNamespacePreflight(
  context: NamespacePreflightContext,
): Promise<{ line: string; warning: boolean }> | undefined {
  if (!featureEnabled(DOCKER_IMAGES_FLAG, { env: context.env ?? process.env })) return undefined;
  if ((context.platform ?? process.platform) !== "linux") return undefined;
  return context.probe().then((status) => ({ line: namespacePreflightLine(status), warning: !status.available }));
}
