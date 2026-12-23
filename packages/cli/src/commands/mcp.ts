/** CLI integration helper. It never bootstraps an owner credential or starts a daemon. */
import {
  DaemonOperatorBackend,
  DaemonSessionBackend,
  serveOperatorStdio,
  serveSessionToolsetStdio,
  takeSessionToken,
} from "@orrery/integrations/mcp";
import { featureEnabled, featureTurnOn, OrreryError, PEER_COLLABORATION_FLAG } from "@orrery/core";
import { isSessionToolsetName, SESSION_TOOLSET_NAMES } from "@orrery/protocol";

/** The toolsets `--toolset` takes: the operator's (the default), and the session toolsets. */
export const MCP_TOOLSETS = ["operator", ...SESSION_TOOLSET_NAMES] as const;

/** A session toolset's feature flag, if it has one: it is refused while the flag is off. */
const TOOLSET_FLAGS: Readonly<Record<string, string>> = { peers: PEER_COLLABORATION_FLAG };

export async function mcpCommand(
  options: { endpoint?: string; tokenEnv?: string; toolset?: string } = {},
  environment: NodeJS.ProcessEnv = process.env,
) {
  const endpoint = options.endpoint ?? environment.ORRERY_DAEMON_URL;
  const toolset = options.toolset ?? "operator";
  if (toolset !== "operator") {
    if (!isSessionToolsetName(toolset))
      throw new OrreryError("CONFIG_INVALID", `unknown toolset '${toolset}': use one of ${MCP_TOOLSETS.join(", ")}`);
    const flag = TOOLSET_FLAGS[toolset];
    if (flag && !featureEnabled(flag))
      throw new OrreryError("CONFIG_INVALID", `the ${toolset} toolset needs ${featureTurnOn(flag)}`);
    if (!endpoint) throw new OrreryError("CONFIG_INVALID", "orrery mcp needs --endpoint (or ORRERY_DAEMON_URL)");
    if (options.tokenEnv)
      throw new OrreryError("CONFIG_INVALID", "a session toolset takes its token from ORRERY_SESSION_TOKEN");
    // Before stdio opens: a missing token fails here, and the token leaves the environment.
    const backend = new DaemonSessionBackend({ endpoint, toolset, token: takeSessionToken(environment) });
    return serveSessionToolsetStdio(toolset, backend);
  }
  const tokenEnv = options.tokenEnv ?? "ORRERY_MCP_TOKEN";
  if (!endpoint || !environment[tokenEnv])
    throw new OrreryError(
      "CONFIG_INVALID",
      "orrery mcp requires --endpoint (or ORRERY_DAEMON_URL) and an explicit credential in ORRERY_MCP_TOKEN (or --token-env)",
    );
  const backend = new DaemonOperatorBackend({ endpoint, credential: async () => environment[tokenEnv] ?? "" });
  await backend.call("discover", {}); // fail before opening stdio for an identity-less/unsupported daemon
  return serveOperatorStdio(backend);
}
