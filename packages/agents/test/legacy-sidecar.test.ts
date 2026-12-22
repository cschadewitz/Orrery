/** The permission sidecar's one move from its old name: no process is ever left with fewer rules. */
// rename-keep-start: the sidecar's name before the rename
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { AgentSpecSchema } from "@orrery/core";
import {
  decidePermission,
  legacySidecarPending,
  loadEffectivePermissionPolicy,
  moveLegacySidecar,
  recordAlwaysDecision,
} from "@orrery/agents";

const DENY = JSON.stringify({
  version: 1,
  agents: { a: { rules: [{ match: { kind: "edit" }, decision: "deny" }] } },
});
const quiet = { warn: () => {} };
let dir: string;
let path: string;
let legacy: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "legacy-sidecar-"));
  path = join(dir, "orrery.permissions.json");
  legacy = join(dir, "orca.permissions.json");
});
afterEach(() => rm(dir, { recursive: true, force: true }));

const request = () => ({
  sessionId: "s",
  toolCall: { toolCallId: "t", kind: "edit" as const, title: "Edit x.ts", locations: [{ path: join(dir, "x.ts") }] },
  options: [],
});
/** What a live session decides on an in-workspace edit, allowed by default, reading `file`. */
async function edit(file: string): Promise<string> {
  const agent = AgentSpecSchema.parse({ id: "a", command: "x" });
  const policy = await loadEffectivePermissionPolicy(agent, [file], () => {});
  return decidePermission(policy, request(), { workspaceCwd: dir });
}

describe("moveLegacySidecar", () => {
  it("keeps a saved denial, across later starts too", async () => {
    await writeFile(legacy, DENY);
    expect(await edit(path)).toBe("allow"); // what the move prevents
    for (let start = 0; start < 2; start++) {
      await moveLegacySidecar(dir, quiet);
      expect(await readFile(path, "utf8")).toBe(DENY);
      expect(await edit(path)).toBe("deny");
      expect(await legacySidecarPending(dir)).toBe(false);
    }
    expect((await readdir(dir)).sort()).toEqual(["orca.permissions.json", "orrery.permissions.json"]);
  });

  it("leaves an older release asking, never allowing, and unable to save there", async () => {
    await writeFile(legacy, DENY);
    await moveLegacySidecar(dir, quiet);
    expect(await edit(legacy)).toBe("ask");
    const closed = await readFile(legacy, "utf8");
    await expect(
      recordAlwaysDecision({
        file: legacy,
        agentId: "a",
        decision: "allow",
        request: request(),
        rules: [{ match: { kind: "edit" }, decision: "allow" }],
      }),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    expect(await readFile(legacy, "utf8")).toBe(closed);
  });

  it("has the denial under both names when it is cut short, and is finished by the next start", async () => {
    await writeFile(legacy, DENY);
    await expect(
      moveLegacySidecar(dir, { ...quiet, beforeClose: () => Promise.reject(new Error("cut short")) }),
    ).rejects.toThrow("cut short");
    expect([await edit(path), await edit(legacy)]).toEqual(["deny", "deny"]);
    expect(await legacySidecarPending(dir)).toBe(true);
    await moveLegacySidecar(dir, quiet);
    expect([await edit(path), await edit(legacy)]).toEqual(["deny", "ask"]);
  });

  it("does not close the old file when it changed after it was copied", async () => {
    await writeFile(legacy, DENY);
    const later = JSON.stringify({ version: 1, agents: {} });
    await expect(
      moveLegacySidecar(dir, { ...quiet, beforeClose: () => writeFile(legacy, later) }),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    expect(await readFile(legacy, "utf8")).toBe(later);
  });

  it("refuses two files that disagree, and a closed one whose rules are gone", async () => {
    await writeFile(legacy, DENY);
    await writeFile(path, JSON.stringify({ version: 1, agents: {} }));
    await expect(moveLegacySidecar(dir, quiet)).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    expect(await readFile(legacy, "utf8")).toBe(DENY);
    await rm(path);
    await moveLegacySidecar(dir, quiet);
    await rm(path);
    await expect(legacySidecarPending(dir)).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });
});
// rename-keep-end
