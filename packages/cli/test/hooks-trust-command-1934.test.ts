/** #1934: `orrery hooks trust <ref>|--pending` and `orrery hooks revoke <ref>`, against the store. */
import { chmod, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { openHookTrustStore } from "@orrery/store";
import { commands, type CommandContext } from "../src/commands/index.js";

const posixOnly = it.skipIf(process.platform === "win32");
let dir: string;

beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "hooks");
  dir = await realpath(await mkdtemp(join(tmpdir(), "orrery-hooks-command-")));
  const config = join(dir, "config");
  await mkdir(join(config, "hooks"), { recursive: true });
  await mkdir(join(config, "workflows"));
  await mkdir(join(dir, "workspace"));
  for (const name of ["notify.sh", "audit.sh"]) {
    await writeFile(join(config, "hooks", name), `#!/bin/sh\necho ${name}\n`);
    await chmod(join(config, "hooks", name), 0o755);
  }
  await writeFile(
    join(config, "orrery.config.yaml"),
    `version: 3
templates: []
workspace: { provider: local, root: ${JSON.stringify(join(dir, "workspace"))} }
hooks:
  list:
    - { id: notify, event: run.finished, command: { program: "\${ORRERY_HOOKS_DIR}/notify.sh", interpreter: /bin/sh, args: [--arg-canary] } }
    - { id: audit, event: run.started, command: { program: "\${ORRERY_HOOKS_DIR}/audit.sh" } }
`,
  );
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

function ctx(positionals: string[], flags: CommandContext["flags"] = {}) {
  const out: string[] = [];
  const err: string[] = [];
  const context: CommandContext = {
    cwd: join(dir, "config"),
    flags,
    positionals,
    out: (line) => out.push(line),
    err: (line) => err.push(line),
  };
  return { context, out, err };
}

const store = () => openHookTrustStore(join(dir, "config", ".orrery"));

async function auditLines(): Promise<Record<string, unknown>[]> {
  const file = join(dir, "config", "auth", "audit.jsonl");
  return (await readFile(file, "utf8"))
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line) as Record<string, unknown>);
}

describe("orrery hooks (#1934)", () => {
  posixOnly("trusts one hook, shows what will run, and audits ids and digests only", async () => {
    const { context, out } = ctx(["trust", "daemon/notify"]);
    expect(await commands.hooks!.run(context)).toBe(0);
    const [record] = await store().records();
    expect(record!.ref).toBe("daemon/notify");
    expect(out).toEqual([
      "trusted daemon/notify",
      `  program      ${join(dir, "config", "hooks", "notify.sh")}  ${record!.programDigest}`,
      `  interpreter  ${record!.interpreterPath}`,
    ]);
    await vi.waitFor(async () => expect(await auditLines()).toHaveLength(1));
    const [line] = await auditLines();
    expect(line).toMatchObject({
      event: "operation",
      transport: "local",
      operation: "hooks.trust",
      actor: { kind: "local" },
      target: { ref: "daemon/notify", trustHash: record!.trustHash, programDigest: record!.programDigest },
      outcome: "succeeded",
    });
    expect(JSON.stringify(line)).not.toMatch(/notify\.sh|arg-canary|\/bin\/sh/);
  });

  posixOnly("--pending trusts every hook not trusted now; revoke ends it", async () => {
    expect(await commands.hooks!.run(ctx(["trust", "daemon/notify"]).context)).toBe(0);
    // Edited after trust: pending again, with the one never trusted.
    await writeFile(join(dir, "config", "hooks", "notify.sh"), "#!/bin/sh\necho edited\n");
    const pending = ctx(["trust"], { pending: true });
    expect(await commands.hooks!.run(pending.context)).toBe(0);
    expect(pending.out.filter((line) => line.startsWith("trusted"))).toEqual([
      "trusted daemon/notify",
      "trusted daemon/audit",
    ]);
    const nothing = ctx(["trust"], { pending: true });
    expect(await commands.hooks!.run(nothing.context)).toBe(0);
    expect(nothing.out).toEqual(["no hook is waiting for trust"]);
    const revoke = ctx(["revoke", "daemon/audit"]);
    expect(await commands.hooks!.run(revoke.context)).toBe(0);
    expect(revoke.out).toEqual(["revoked daemon/audit"]);
    expect((await store().records()).map((r) => r.ref)).toEqual(["daemon/notify"]);
    const again = ctx(["revoke", "daemon/audit"]);
    expect(await commands.hooks!.run(again.context)).toBe(1);
    expect(again.err).toEqual(["daemon/audit was not trusted"]);
  });

  posixOnly("refuses an undeclared hook, a misuse, and everything with the flag off", async () => {
    const unknown = ctx(["trust", "daemon/missing"]);
    expect(await commands.hooks!.run(unknown.context)).toBe(1);
    expect(unknown.err).toEqual(["no hook daemon/missing is declared in this workspace's configuration or workflows"]);
    expect(await commands.hooks!.run(ctx(["trust", "daemon/notify"], { pending: true }).context)).toBe(1);
    expect(await commands.hooks!.run(ctx(["show"]).context)).toBe(1);
    vi.stubEnv("ORRERY_INCUBATING", "");
    await expect(commands.hooks!.run(ctx(["trust", "daemon/notify"]).context)).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
    await expect(readFile(join(dir, "config", ".orrery", "hooks", "trust.json"))).rejects.toMatchObject({
      code: "ENOENT",
    });
  });
});
