/**
 * `secrets.list` and `secrets.check` (#336, part B2): metadata only, filtered to the caller's
 * grant, checked on the reference's own host without reading the value.
 */
import { spawnSync } from "node:child_process";
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { SshHost, secretHostBinding, type AgentHost } from "@orrery/agents";
import { HostSpecSchema, type HostSpec, type SecretsConfig } from "@orrery/core";
import { LOCAL_PRINCIPAL, PRESETS, UNRESTRICTED, SecretsReadModel, type Principal } from "../src/index.js";

const dirs: string[] = [];
afterEach(async () => {
  vi.unstubAllEnvs();
  await Promise.all(dirs.splice(0).map((d) => rm(d, { recursive: true, force: true })));
});

const LOCAL: HostSpec = { id: "local", type: "local" };
const BOX = HostSpecSchema.parse({ id: "box", type: "ssh", host: "box.example" });

function source(secrets: SecretsConfig, exec: AgentHost["exec"] = async () => ({ code: 0, stdout: "", stderr: "" })) {
  const hosts = new Map<string, AgentHost>(
    [LOCAL, BOX].map((spec) => [
      spec.id,
      // Only the exit status of a probe is asked for; `exec` stands in for the remote shell.
      {
        id: spec.id,
        spec,
        execStatus: async (command: string, o: { timeoutMs: number }) => (await exec(command, o)).code,
      } as unknown as AgentHost,
    ]),
  );
  return () => ({
    secrets: () => secrets,
    hasHost: (id: string) => hosts.has(id),
    host: (id: string) => hosts.get(id)!,
  });
}

const principal = (secrets: Principal["secrets"], configRead = false): Principal => ({
  id: "ci-bot",
  kind: "credential",
  permissions: new Set(["secrets.read", ...(configRead ? (["config.read"] as const) : [])]),
  scope: UNRESTRICTED,
  secrets,
});

const catalog: SecretsConfig = {
  token: { host: "local", provider: "env", name: "ORRERY_T_336", description: "CI token" },
  key: { host: "box", provider: "file", path: "/etc/orrery/key" },
  other: { host: "local", provider: "env", name: "ORRERY_OTHER_336" },
};

describe("secrets.list", () => {
  it("lists every reference for '*', and shows where a value lives only with config.read", () => {
    const model = new SecretsReadModel(source(catalog));
    expect(model.list(principal("*")).secrets).toEqual([
      { id: "key", host: "box", provider: "file" },
      { id: "other", host: "local", provider: "env" },
      { id: "token", host: "local", provider: "env", description: "CI token" },
    ]);
    expect(model.list({ ...LOCAL_PRINCIPAL }).secrets.find((s) => s.id === "key")).toEqual({
      id: "key",
      host: "box",
      provider: "file",
      path: "/etc/orrery/key",
    });
    expect(PRESETS.owner.permissions).toContain("secrets.read");
  });

  it("shows a narrow grant only what it names on the host and endpoint bound now", () => {
    const model = new SecretsReadModel(source(catalog));
    const grant = [
      { secret: "token", provider: "env" as const, host: "local", binding: secretHostBinding(LOCAL) },
      // Granted for another endpoint of `box`: not shown.
      {
        secret: "key",
        provider: "file" as const,
        host: "box",
        binding: secretHostBinding(HostSpecSchema.parse({ id: "box", type: "ssh", host: "old.example" })),
      },
    ];
    expect(model.list(principal(grant)).secrets.map((s) => s.id)).toEqual(["token"]);
    expect(model.list(principal(undefined)).secrets).toEqual([]);
  });
});

describe("secrets.check", () => {
  it("checks a local variable and file without returning a value", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-secrets-check-"));
    dirs.push(dir);
    await writeFile(join(dir, "full"), "v");
    await writeFile(join(dir, "empty"), "");
    const model = new SecretsReadModel(
      source({
        ...catalog,
        full: { host: "local", provider: "file", path: join(dir, "full") },
        empty: { host: "local", provider: "file", path: join(dir, "empty") },
        absent: { host: "local", provider: "file", path: join(dir, "absent") },
      }),
    );
    const all = principal("*");
    vi.stubEnv("ORRERY_T_336", "the-value");
    vi.stubEnv("ORRERY_OTHER_336", "");
    const token = await model.check(all, "token");
    expect(token).toEqual({ id: "token", host: "local", available: true });
    expect(JSON.stringify(token)).not.toContain("the-value");
    expect(await model.check(all, "other")).toEqual({
      id: "other",
      host: "local",
      available: false,
      reason: "missing",
    });
    expect((await model.check(all, "full")).available).toBe(true);
    expect((await model.check(all, "empty")).reason).toBe("missing");
    expect((await model.check(all, "absent")).reason).toBe("missing");
  });

  it("runs one quiet test on an SSH host, and reports a host that does not answer", async () => {
    const commands: string[] = [];
    let code: number | null = 0;
    const model = new SecretsReadModel(
      source(catalog, async (command) => {
        commands.push(command);
        if (code === null) throw new Error("connection refused");
        return { code, stdout: "", stderr: "" };
      }),
    );
    const all = principal("*");
    expect(await model.check(all, "key")).toEqual({ id: "key", host: "box", available: true });
    expect(commands[0]).toMatch(/^\{ set \+xv && exec 2>\/dev\/null; \} \|\| exit 4; /);
    expect(commands[0]).toContain("test -s '/etc/orrery/key'");
    code = 3;
    expect((await model.check(all, "key")).reason).toBe("missing");
    code = 255;
    expect((await model.check(all, "key")).reason).toBe("unreachable");
    code = null;
    expect((await model.check(all, "key")).reason).toBe("unreachable");
  });

  it.each(["sh", "bash", "dash"].filter((sh) => spawnSync(sh, ["-c", "true"]).status === 0))(
    "probes an SSH host's exported variable without the value leaving the shell (%s -x)",
    async (shell) => {
      const value = "probe-value-0123456789";
      let seen = "";
      // The probe runs in a real login-like shell with tracing on, as a profile might leave it.
      const exec: AgentHost["exec"] = async (command) => {
        const run = spawnSync(shell, ["-x", "-c", `${prefix}${command}`], {
          env: { PATH: process.env.PATH, ORRERY_SET: value, ORRERY_EMPTY: "" },
          encoding: "utf8",
        });
        // The fixture's own setup assignment is traced too; only the probe's output counts.
        if (!prefix) seen += run.stdout + run.stderr;
        return { code: run.status, stdout: run.stdout, stderr: run.stderr };
      };
      let prefix = "";
      const model = new SecretsReadModel(
        source(
          {
            set: { host: "box", provider: "env", name: "ORRERY_SET" },
            empty: { host: "box", provider: "env", name: "ORRERY_EMPTY" },
            unset: { host: "box", provider: "env", name: "ORRERY_UNSET" },
            local: { host: "box", provider: "env", name: "ORRERY_SHELL_ONLY" },
          },
          exec,
        ),
      );
      const all = principal("*");
      expect((await model.check(all, "set")).available).toBe(true);
      expect((await model.check(all, "empty")).reason).toBe("missing");
      expect((await model.check(all, "unset")).reason).toBe("missing");
      // A shell variable that is not exported is not what delivery reads: not present.
      prefix = "ORRERY_SHELL_ONLY=shell-only-value; ";
      expect((await model.check(all, "local")).reason).toBe("missing");
      prefix = "";
      expect(seen).not.toContain(value);
    },
  );

  it("treats a reference outside the grant as not found, and never checks it", async () => {
    const exec = vi.fn(async () => ({ code: 0, stdout: "", stderr: "" }));
    const model = new SecretsReadModel(source(catalog, exec));
    const grant = [{ secret: "token", provider: "env" as const, host: "local", binding: secretHostBinding(LOCAL) }];
    await expect(model.check(principal(grant), "key")).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      details: { secret: "key", reason: "not-found" },
    });
    await expect(model.check(principal("*"), "nope")).rejects.toMatchObject({ details: { reason: "not-found" } });
    expect(exec).not.toHaveBeenCalled();
  });

  it("bounds remote checks in flight: an excess check is busy and starts no SSH process", async () => {
    if (process.platform === "win32") return;
    const dir = await mkdtemp(join(tmpdir(), "orrery-secrets-bound-"));
    dirs.push(dir);
    // A stand-in `ssh` that counts each start and holds it until the test lets go.
    const ssh = join(dir, "ssh");
    const count = join(dir, "count");
    const gate = join(dir, "go");
    await writeFile(
      ssh,
      `#!/bin/sh\necho started >> '${count}'\nwhile [ ! -e '${gate}' ]; do sleep 0.02; done\nprintf '%0100000d' 0\nexit 0\n`,
    );
    await chmod(ssh, 0o755);
    const spec = HostSpecSchema.parse({ id: "box", type: "ssh", host: "box.example", sshBinary: ssh });
    const host = new SshHost(spec as never, { sftp: false });
    const model = new SecretsReadModel(
      () => ({
        secrets: () => ({ key: { host: "box", provider: "file", path: "/etc/orrery/key" } }),
        hasHost: (id) => id === "box",
        host: () => host,
      }),
      2,
    );
    const all = principal("*");
    const first = [model.check(all, "key"), model.check(all, "key")];
    // Both slots are taken: the next ones answer at once, and start nothing.
    await vi.waitFor(async () => expect((await readFile(count, "utf8")).trim().split("\n")).toHaveLength(2));
    expect(await Promise.all([model.check(all, "key"), model.check(all, "key")])).toEqual([
      { id: "key", host: "box", available: false, reason: "busy" },
      { id: "key", host: "box", available: false, reason: "busy" },
    ]);
    expect((await readFile(count, "utf8")).trim().split("\n")).toHaveLength(2);
    await writeFile(gate, "");
    // A probe's exit status is all that is read, however much it prints.
    expect(await Promise.all(first)).toEqual([
      { id: "key", host: "box", available: true },
      { id: "key", host: "box", available: true },
    ]);
    // The slots are free again.
    expect(await model.check(all, "key")).toEqual({ id: "key", host: "box", available: true });
    expect((await readFile(count, "utf8")).trim().split("\n")).toHaveLength(3);
  });

  it("does not probe a host that cannot answer with an exit status alone", async () => {
    const exec = vi.fn(async () => ({ code: 0, stdout: "", stderr: "" }));
    const model = new SecretsReadModel(() => ({
      secrets: () => ({ key: { host: "box", provider: "file", path: "/etc/orrery/key" } }),
      hasHost: () => true,
      host: () => ({ id: "box", spec: BOX, exec }) as unknown as AgentHost,
    }));
    expect(await model.check(principal("*"), "key")).toEqual({
      id: "key",
      host: "box",
      available: false,
      reason: "unreachable",
    });
    expect(exec).not.toHaveBeenCalled();
  });
});
