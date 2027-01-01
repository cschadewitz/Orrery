/**
 * `orrery serve --tailnet-ingress <socket>` (#1645): decide whether the daemon may open its
 * tailnet ingress listener (#1644), and say how to point `tailscale serve` at it.
 *
 * The ingress is enabled only when every condition holds; otherwise `orrery serve` refuses to
 * start rather than starting without the listener that was asked for:
 *
 * - the experimental `tailnet-hosts` flag is on;
 * - token authentication (never `--unauthenticated-loopback`);
 * - the running `tailscaled` (which terminates HTTPS for serve) is a vetted release build
 *   (`VETTED_INGRESS_TAILSCALE`) and the CLI is the same release, read with
 *   `tailscale version --daemon --json` from the CLI's fixed install path. A daemon that does
 *   not answer, a development, unrecognized or mismatched build, or a newer release refuses.
 *
 * Orrery never runs `tailscale serve` from the daemon (it is not root, and serve's Unix-socket
 * targets need root): it prints the one command, which the owner or a root setup step runs.
 */
import { OrreryError } from "@orrery/core";
import {
  checkIngressTailscale,
  execRunner,
  TAILSCALE_CLI,
  TAILNET_HTTPS_TURN_ON,
  tailnetHttpsEnabled,
  tailscaleServeArgs,
  type ReadTailnetOptions,
} from "@orrery/protocol/tailnet";

export interface TailnetIngressRequest {
  socketPath: string;
  appCapability?: string | undefined;
  /** The command that points `tailscale serve` at the socket, for the owner to run as root. */
  serveCommand: string;
  /** Set when the tailnet has no HTTPS certificate domain, so serve cannot terminate TLS yet. */
  httpsWarning?: string | undefined;
  /** The tailnet HTTPS name (`CertDomains`) serve answers on, when the tailnet lists one. */
  certDomain?: string | undefined;
}

const HTTPS_WARNING =
  "this tailnet lists no HTTPS certificate domain yet; turn on MagicDNS and HTTPS certificates for the tailnet before running the serve command";

/**
 * The tailnet HTTPS name `tailscale status --json` lists first in `CertDomains`, which it does
 * only when MagicDNS and HTTPS certificates are on for the tailnet; `undefined` when it lists none
 * or does not answer. Its absence is a warning, not a refusal, for the ingress alone: the owner may
 * turn HTTPS on after the daemon starts, and serve itself refuses until then.
 */
async function certDomain(cli: string, options: ReadTailnetOptions): Promise<string | undefined> {
  try {
    const run = await (options.run ?? execRunner)(cli, ["status", "--json"]);
    if (run.kind !== "exited" || run.code !== 0) return undefined;
    const status = JSON.parse(run.stdout) as { CertDomains?: unknown };
    if (!Array.isArray(status.CertDomains)) return undefined;
    const name = status.CertDomains.find((d): d is string => typeof d === "string" && d !== "");
    // A DNS name and nothing else: it becomes the dashboard's ingress origin.
    return name && /^[A-Za-z0-9](?:[A-Za-z0-9.-]{0,251}[A-Za-z0-9])?$/.test(name) ? name.toLowerCase() : undefined;
  } catch {
    return undefined;
  }
}

/**
 * A warning when `tailscale serve status --json` shows Funnel turned on for `<name>:443`, the
 * port the serve command uses; otherwise `undefined`, also when serve does not answer. Advice
 * only: the ingress refuses every Funnel request whatever serve's configuration says.
 */
export async function funnelWarning(name: string, options: ReadTailnetOptions = {}): Promise<string | undefined> {
  const cli = options.cliPath ?? TAILSCALE_CLI[options.platform ?? process.platform] ?? "tailscale";
  try {
    const run = await (options.run ?? execRunner)(cli, ["serve", "status", "--json"]);
    if (run.kind !== "exited" || run.code !== 0) return undefined;
    const status = JSON.parse(run.stdout) as { AllowFunnel?: unknown };
    const allow = status.AllowFunnel;
    if (!allow || typeof allow !== "object") return undefined;
    const on = Object.entries(allow as Record<string, unknown>).some(
      ([key, value]) => value === true && key.toLowerCase() === `${name}:443`,
    );
    return on
      ? `tailscale serve shows Funnel on for ${name}:443, which puts that port on the public internet; the daemon refuses every Funnel request, but turn it off with 'tailscale funnel 443 off'`
      : undefined;
  } catch {
    return undefined;
  }
}

/** Shell-quote one word for display: plain words stay as they are. */
function quote(word: string): string {
  return /^[A-Za-z0-9_./:=@%+-]+$/.test(word) ? word : `'${word.replace(/'/g, `'\\''`)}'`;
}

export async function tailnetIngressRequest(
  flags: Record<string, unknown>,
  options: ReadTailnetOptions = {},
): Promise<TailnetIngressRequest | undefined> {
  const socketPath = flags["tailnet-ingress"];
  const appCapability = flags["tailnet-app-capability"];
  if (socketPath === undefined) {
    if (appCapability !== undefined)
      throw new OrreryError("CONFIG_INVALID", "--tailnet-app-capability needs --tailnet-ingress");
    return undefined;
  }
  if (typeof socketPath !== "string" || socketPath === "")
    throw new OrreryError("CONFIG_INVALID", "--tailnet-ingress needs the path of the ingress socket");
  if (appCapability !== undefined && (typeof appCapability !== "string" || appCapability === ""))
    throw new OrreryError("CONFIG_INVALID", "--tailnet-app-capability needs a capability name");
  if (!tailnetHttpsEnabled(options.features))
    throw new OrreryError(
      "CONFIG_INVALID",
      `--tailnet-ingress needs the tailnet-https feature. ${TAILNET_HTTPS_TURN_ON}`,
    );
  if (flags["unauthenticated-loopback"])
    throw new OrreryError(
      "CONFIG_INVALID",
      "--tailnet-ingress needs token authentication, not --unauthenticated-loopback",
    );
  const check = await checkIngressTailscale(options);
  if (!check.ok) throw new OrreryError("CONFIG_INVALID", `tailnet ingress stays disabled: ${check.detail}`);
  const cli = options.cliPath ?? TAILSCALE_CLI[options.platform ?? process.platform] ?? "tailscale";
  const serveCommand = ["sudo", cli, ...tailscaleServeArgs(socketPath, appCapability)].map(quote).join(" ");
  const name = await certDomain(cli, options);
  return {
    socketPath,
    ...(appCapability ? { appCapability } : {}),
    serveCommand,
    ...(name ? { certDomain: name } : { httpsWarning: HTTPS_WARNING }),
  };
}
