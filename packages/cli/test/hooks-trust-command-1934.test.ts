/** #1934: `orrery hooks pending`, `orrery hooks trust <ref>` and `orrery hooks revoke <ref>`, against the store. */
import { chmod, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { openHookTrustStore } from "@orrery/store";
import { commands, type CommandContext } from "../src/commands/index.js";

const posixOnly = it.skipIf(process.platform === "win32");
let dir: string;

beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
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

/** `hooks trust <ref>` without digests: the review, and the flags that trust exactly it. */
async function review(ref: string): Promise<{ out: string[]; flags: Record<string, string> }> {
  const { context, out } = ctx(["trust", ref]);
  expect(await commands.hooks!.run(context)).toBe(1);
  const command = out.find((line) => line.startsWith("  to trust it: "))!;
  const flags: Record<string, string> = {};
  for (const [, name, value] of command.matchAll(/--(\w+) (\S+)/g))
    flags[name!] = value!.startsWith('"') ? (JSON.parse(value!) as string) : value!;
  return { out, flags };
}

describe("orrery hooks (#1934)", () => {
  posixOnly(
    "trust <ref> alone reviews and trusts nothing; naming the reviewed digests trusts exactly that",
    async () => {
      const program = join(dir, "config", "hooks", "notify.sh");
      const { out, flags } = await review("daemon/notify");
      expect(out[0]).toBe("daemon/notify  not trusted (untrusted)");
      expect(out[1]).toMatch(/^ {2}definition {3}sha256:[0-9a-f]{64}$/);
      expect(out[2]).toMatch(new RegExp(`^  program {6}${program}  sha256:[0-9a-f]{64}$`));
      expect(out[3]).toBe(`  interpreter  ${await realpath("/bin/sh")}`);
      expect(Object.keys(flags)).toEqual(["definition", "program", "interpreter"]);
      expect(await store().records()).toEqual([]);
      await expect(readFile(join(dir, "config", "auth", "audit.jsonl"))).rejects.toMatchObject({ code: "ENOENT" });

      const { context, out: trusted } = ctx(["trust", "daemon/notify"], flags);
      expect(await commands.hooks!.run(context)).toBe(0);
      const [record] = await store().records();
      expect(record!.ref).toBe("daemon/notify");
      expect(record!.programDigest).toBe(flags.program);
      expect(trusted).toEqual([
        "trusted daemon/notify",
        `  program      ${program}  ${record!.programDigest}`,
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
    },
  );

  posixOnly("a program changed after its review is not trusted with the old digests", async () => {
    const { flags } = await review("daemon/notify");
    await writeFile(join(dir, "config", "hooks", "notify.sh"), "#!/bin/sh\necho changed after review\n");
    const stale = ctx(["trust", "daemon/notify"], flags);
    expect(await commands.hooks!.run(stale.context)).toBe(1);
    expect(stale.err[0]).toMatch(
      /^not trusted daemon\/notify: daemon\/notify is not what was reviewed \(programDigest differ\)/,
    );
    expect(await store().records()).toEqual([]);
    await vi.waitFor(async () =>
      expect((await auditLines()).map((l) => [l.operation, l.outcome, l.code])).toEqual([
        ["hooks.trust", "failed", "REVISION_STALE"],
      ]),
    );
  });

  posixOnly("pending reviews every hook not trusted now and trusts nothing; revoke ends trust", async () => {
    expect(
      await commands.hooks!.run(ctx(["trust", "daemon/notify"], (await review("daemon/notify")).flags).context),
    ).toBe(0);
    // Edited after trust: pending again, with the one never trusted.
    await writeFile(join(dir, "config", "hooks", "notify.sh"), "#!/bin/sh\necho edited\n");
    const pending = ctx(["pending"]);
    expect(await commands.hooks!.run(pending.context)).toBe(0);
    expect(pending.out.filter((line) => line.startsWith("daemon/"))).toEqual([
      "daemon/notify  not trusted (program-changed)",
      "daemon/audit  not trusted (untrusted)",
    ]);
    expect(pending.out.filter((line) => line.startsWith("  to trust it: orrery hooks trust "))).toHaveLength(2);
    expect((await store().records()).map((r) => r.ref)).toEqual(["daemon/notify"]);
    expect(
      await commands.hooks!.run(ctx(["trust", "daemon/notify"], (await review("daemon/notify")).flags).context),
    ).toBe(0);
    expect(
      await commands.hooks!.run(ctx(["trust", "daemon/audit"], (await review("daemon/audit")).flags).context),
    ).toBe(0);
    const nothing = ctx(["pending"]);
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
    expect(await commands.hooks!.run(ctx(["trust"]).context)).toBe(1);
    expect(await commands.hooks!.run(ctx(["pending", "daemon/notify"]).context)).toBe(1);
    expect(await commands.hooks!.run(ctx(["show"]).context)).toBe(1);
    await expect(
      commands.hooks!.run(ctx(["trust", "daemon/notify"], { program: "sha256:" + "0".repeat(64) }).context),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    await expect(commands.hooks!.run(ctx(["trust", "daemon/notify"]).context)).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
    await expect(readFile(join(dir, "config", ".orrery", "hooks", "trust.json"))).rejects.toMatchObject({
      code: "ENOENT",
    });
  });
});
