/**
 * A command hook's `env` with its secret references read (#1935): one use check before any read,
 * only secrets bound to the daemon's host, none pinned to a destination, never a fallback.
 */
import { describe, expect, it } from "vitest";
import type { SecretsConfig } from "@orrery/core";
import { HookSecretUnavailable, resolveHookSecretEnv, type HookSecrets } from "../src/hook-runner/index.js";

const catalog: SecretsConfig = {
  tok: { host: "local", provider: "env", name: "TOK" },
  file: { host: "local", provider: "file", path: "/etc/x" },
  remote: { host: "build-box", provider: "env", name: "TOK" },
  judge: { host: "local", provider: "env", name: "JUDGE", destination: "https://judge.example" },
};

function secrets(extra: Partial<HookSecrets> = {}) {
  const reads: string[] = [];
  const asked: unknown[] = [];
  const value: HookSecrets = {
    catalog,
    hostId: "local",
    authorize: async (uses) => {
      asked.push(...uses);
    },
    read: async (id) => {
      reads.push(id);
      return `value-of-${id}`;
    },
    ...extra,
  };
  return { value, reads, asked };
}
const ids = { hookId: "h", deliveryId: "d" };

describe("resolveHookSecretEnv", () => {
  it("keeps literals, reads each reference once after one use check", async () => {
    const s = secrets();
    const result = await resolveHookSecretEnv(
      { PLAIN: "x", A: { secret: "tok" }, B: { secret: "tok" }, C: { secret: "file" } },
      { ...ids, secrets: s.value },
    );
    expect(result.env).toEqual({ PLAIN: "x", A: "value-of-tok", B: "value-of-tok", C: "value-of-file" });
    expect(result.values.sort()).toEqual(["value-of-file", "value-of-tok"]);
    expect(s.asked).toEqual([
      { secret: "tok", provider: "env", hostId: "local", hookId: "h", deliveryId: "d" },
      { secret: "file", provider: "file", hostId: "local", hookId: "h", deliveryId: "d" },
    ]);
    expect(s.reads).toEqual(["tok", "file"]);
  });

  it("needs no use check for literals only", async () => {
    expect(await resolveHookSecretEnv({ A: "1" }, ids)).toEqual({ env: { A: "1" }, values: [] });
  });

  it.each([
    ["no use check", undefined, "tok", "unauthorized"],
    ["an undefined secret", secrets().value, "nope", "undefined"],
    ["a secret bound to another host", secrets().value, "remote", "wrong-host"],
    ["a secret pinned to a destination", secrets().value, "judge", "pinned"],
  ] as const)("refuses %s", async (_name, value, id, reason) => {
    await expect(resolveHookSecretEnv({ A: { secret: id } }, { ...ids, secrets: value })).rejects.toMatchObject({
      reason,
      secret: id,
    });
  });

  it("reads nothing when the use check refuses", async () => {
    const s = secrets({
      authorize: () => Promise.reject(new Error("not granted")),
    });
    await expect(resolveHookSecretEnv({ A: { secret: "tok" } }, { ...ids, secrets: s.value })).rejects.toBeInstanceOf(
      HookSecretUnavailable,
    );
    expect(s.reads).toEqual([]);
  });

  it("refuses a value that cannot be read, naming the secret and never a value", async () => {
    const s = secrets({ read: () => Promise.reject(new Error("ENOENT /etc/x")) });
    const error = await resolveHookSecretEnv({ A: { secret: "file" } }, { ...ids, secrets: s.value }).catch(
      (e: unknown) => e,
    );
    expect(error).toMatchObject({ reason: "missing", secret: "file" });
    expect((error as Error).message).not.toContain("/etc/x");
  });
});
