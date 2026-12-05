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
  TAILNET_TURN_ON,
  tailnetEnabled,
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
}

/**
 * Whether `tailscale status --json` lists a certificate domain (`CertDomains`), which it does
 * only when MagicDNS and HTTPS certificates are on for the tailnet. A warning, not a refusal:
 * the owner may turn HTTPS on after the daemon starts, and serve itself refuses until then.
 */
async function httpsWarning(cli: string, options: ReadTailnetOptions): Promise<string | undefined> {
  const warning =
    "this tailnet lists no HTTPS certificate domain yet; turn on MagicDNS and HTTPS certificates for the tailnet before running the serve command";
  try {
    const run = await (options.run ?? execRunner)(cli, ["status", "--json"]);
    if (run.kind !== "exited" || run.code !== 0) return warning;
    const status = JSON.parse(run.stdout) as { CertDomains?: unknown };
    return Array.isArray(status.CertDomains) && status.CertDomains.some((d) => typeof d === "string" && d !== "")
      ? undefined
      : warning;
  } catch {
    return warning;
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
  if (!tailnetEnabled(options.features))
    throw new OrreryError("CONFIG_INVALID", `--tailnet-ingress needs the tailnet-hosts feature. ${TAILNET_TURN_ON}`);
  if (flags["unauthenticated-loopback"])
    throw new OrreryError(
      "CONFIG_INVALID",
      "--tailnet-ingress needs token authentication, not --unauthenticated-loopback",
    );
  const check = await checkIngressTailscale(options);
  if (!check.ok) throw new OrreryError("CONFIG_INVALID", `tailnet ingress stays disabled: ${check.detail}`);
  const cli = options.cliPath ?? TAILSCALE_CLI[options.platform ?? process.platform] ?? "tailscale";
  const serveCommand = ["sudo", cli, ...tailscaleServeArgs(socketPath, appCapability)].map(quote).join(" ");
  const warning = await httpsWarning(cli, options);
  return {
    socketPath,
    ...(appCapability ? { appCapability } : {}),
    serveCommand,
    ...(warning ? { httpsWarning: warning } : {}),
  };
}
