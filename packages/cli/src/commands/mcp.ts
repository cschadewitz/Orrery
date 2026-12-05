/** CLI integration helper. It never bootstraps an owner credential or starts a daemon. */
import { DaemonOperatorBackend, serveOperatorStdio } from "@orrery/integrations/mcp";
import { OrreryError } from "@orrery/core";

export async function mcpCommand(
  options: { endpoint?: string; tokenEnv?: string } = {},
  environment: NodeJS.ProcessEnv = process.env,
) {
  const endpoint = options.endpoint ?? environment.ORRERY_DAEMON_URL;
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
