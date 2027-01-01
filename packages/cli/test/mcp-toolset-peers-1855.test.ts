/** `orrery mcp --toolset peers` (#1855): refused unless the flag is on, the toolset is known and a session token is given. */
import { afterEach, expect, it, vi } from "vitest";
import { mcpCommand } from "../src/commands/mcp.js";

afterEach(() => vi.unstubAllEnvs());

it("refuses an unknown toolset, the peers toolset with the flag off, and a missing session token", async () => {
  const env = { ORRERY_DAEMON_URL: "http://127.0.0.1:6722" };
  vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration");
  await expect(mcpCommand({ toolset: "everything" }, { ...env })).rejects.toThrow(/unknown toolset/);
  await expect(mcpCommand({ toolset: "peers" }, { ...env })).rejects.toThrow(/session token is required/);
  await expect(mcpCommand({ toolset: "peers", tokenEnv: "X" }, { ...env, X: "y" })).rejects.toThrow(
    /ORRERY_SESSION_TOKEN/,
  );
  await expect(
    mcpCommand({ toolset: "peers", endpoint: "http://10.1.2.3:6722" }, { ORRERY_SESSION_TOKEN: "orsess1.a.b" }),
  ).rejects.toThrow(/loopback/);
  vi.stubEnv("ORRERY_EXPERIMENTAL", "");
  await expect(mcpCommand({ toolset: "peers" }, { ...env, ORRERY_SESSION_TOKEN: "orsess1.a.b" })).rejects.toThrow(
    /peer-collaboration/,
  );
});
