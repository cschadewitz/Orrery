/** Version refusal is a property of the existing-file writer, not just its input parser. */
import { createHash } from "node:crypto";
import { mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  readPermissionPolicyFile,
  recordAlwaysDecision,
  replacePermissionPolicyFile,
  saveJudgedRule,
} from "@orrery/agents";

const roots: string[] = [];
afterEach(async () => {
  await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
});

async function fixture(version: unknown = 2) {
  const root = await mkdtemp(join(tmpdir(), "orrery-writer-compat-"));
  roots.push(root);
  const file = join(root, "orrery.permissions.json");
  // Opaque synthetic restriction: this test does not establish a typed storage schema.
  const bytes = `${JSON.stringify({ version, agents: {}, strictRules: { restriction: "must-survive" } })}\n`;
  await writeFile(file, bytes);
  return { root, file, bytes, revision: createHash("sha256").update(bytes).digest("hex") };
}

const replacement = { version: 1, agents: {} };

describe("permission writer existing-document compatibility", () => {
  it("the existing reader and append writer refuse version 2 and preserve its bytes", async () => {
    const { file, bytes } = await fixture();
    await expect(readPermissionPolicyFile(file)).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    await expect(
      recordAlwaysDecision({
        file,
        agentId: "synthetic-agent",
        request: {
          sessionId: "synthetic-session",
          toolCall: { toolCallId: "synthetic-call", title: "Read", kind: "read" },
          options: [],
        },
        decision: "deny",
      }),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    expect(await readFile(file, "utf8")).toBe(bytes);
  });

  it("refuses a file with rules for an agent called __proto__, and leaves them in it", async () => {
    const { file } = await fixture();
    const deny = { match: { kind: "read" }, decision: "deny" };
    const bytes = `{"version":1,"agents":{"other":{"rules":[]},"__proto__":{"rules":[${JSON.stringify(deny)}]}}}`;
    await writeFile(file, bytes);
    await expect(readPermissionPolicyFile(file)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: `${file}: no agent can be called '__proto__': move these rules to the name the agent has now, or remove them`,
    });
    const saved = { file, agentId: "other", match: { kind: "read", pathPrefix: "docs" } } as const;
    await expect(saveJudgedRule({ ...saved, criterion: "Reading the docs." })).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    const request = {
      sessionId: "s",
      toolCall: { toolCallId: "c", title: "Read", kind: "read" as const },
      options: [],
    };
    await expect(recordAlwaysDecision({ file, agentId: "other", request, decision: "allow" })).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    expect(await readFile(file, "utf8")).toBe(bytes);
    // A person moves them, as for any file that cannot be read.
    await replacePermissionPolicyFile(file, { version: 1, agents: { constructor: { rules: [deny] } } });
    expect(Object.entries((await readPermissionPolicyFile(file)).agents)).toEqual([["constructor", { rules: [deny] }]]);
  });

  it.each([false, true])("refuses replacing version 2 (matching revision: %s)", async (compare) => {
    const { root, file, bytes, revision } = await fixture();
    const authorize = vi.fn(async () => {});
    await expect(
      replacePermissionPolicyFile(file, replacement, {
        ...(compare ? { expectedRevision: revision } : {}),
        authorize,
      }),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    expect(await readFile(file, "utf8")).toBe(bytes);
    expect(await readdir(root)).toEqual(["orrery.permissions.json"]);
    expect(authorize).toHaveBeenCalledTimes(1);
  });

  // 3 is the rule-lifetime version and 4 the judged-rule version this writer reads and writes
  // (#702, #701), so they are not here.
  it.each([0, 5, "2", "3", "4", null])("preserves an unsupported explicit version %j", async (version) => {
    const { file, bytes, revision } = await fixture(version);
    await expect(replacePermissionPolicyFile(file, replacement, { expectedRevision: revision })).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    expect(await readFile(file, "utf8")).toBe(bytes);
  });

  it("still reports stale before checking document compatibility", async () => {
    const { file, bytes } = await fixture();
    await expect(replacePermissionPolicyFile(file, replacement, { expectedRevision: "" })).rejects.toMatchObject({
      code: "CONFIG_STALE",
    });
    expect(await readFile(file, "utf8")).toBe(bytes);
  });

  it.each(["", "{", '{"version":1,"agents":', '{"agents":{}}', '{"version":1,"agents":{}}'])(
    "retains explicit legacy repair/replacement behavior for %j",
    async (bytes) => {
      const { file } = await fixture();
      await writeFile(file, bytes);
      const authorize = vi.fn(async () => {});
      await replacePermissionPolicyFile(file, replacement, {
        expectedRevision: createHash("sha256").update(bytes).digest("hex"),
        authorize,
      });
      expect(await readPermissionPolicyFile(file)).toEqual(replacement);
      expect(authorize).toHaveBeenCalledTimes(2);
    },
  );

  it("does not create a document when original authority is lost", async () => {
    const { file, bytes } = await fixture();
    const authorize = vi.fn(async () => {
      throw new Error("permissions.grant revoked");
    });
    await expect(replacePermissionPolicyFile(file, replacement, { authorize })).rejects.toThrow(
      "permissions.grant revoked",
    );
    expect(await readFile(file, "utf8")).toBe(bytes);
  });
});
