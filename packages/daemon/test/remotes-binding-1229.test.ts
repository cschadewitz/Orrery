/**
 * `remotes.binding` and `remotes.enroll`'s `expect` (#1229): enrollment is held to the remote the
 * person reviewed. A remote whose entry, credential file, saved credential or pins changed since
 * its binding was read is refused inertly: no tunnel opened, no host contacted, no credential
 * parsed, saved or issued, nothing written. The tunnel seam throws, and the principal (asked only
 * when the remote is to issue a credential) is counted.
 */
import { chmodSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { RemoteDaemonSpecSchema, type OrreryConfig, type RemoteDaemonSpec } from "@orrery/core";
import {
  RemotesBindingResultSchema,
  RemotesEnrollParamsSchema,
  RemotesTailnetBindingResultSchema,
} from "@orrery/protocol";
import { remotesModel, type RemotesSource } from "../src/index.js";
import { methodsFor } from "../src/methods.js";

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const KEY = `SHA256:${"A".repeat(43)}`;
const token = (id: string) => `orca1.${id}.${"s".repeat(43)}`;

function source(remotes: RemoteDaemonSpec[], onCredentialCheck?: RemotesSource["onCredentialCheck"]) {
  const dir = mkdtempSync(join(tmpdir(), "orrery-remotes-binding-"));
  dirs.push(dir);
  const config = {
    remotes,
    agents: [{ id: "b", type: "orrery-daemon", profile: "build-box", workflow: "build" }],
  } as unknown as Pick<OrreryConfig, "remotes" | "agents">;
  let principals = 0;
  let tunnels = 0;
  const s: RemotesSource = {
    configDir: dir,
    config: () => config,
    receiptsDir: join(dir, ".orrery", "delegations"),
    principal: async () => {
      principals++;
      return "delegate-test";
    },
    admitted: () => true,
    tunnel: () => {
      tunnels++;
      throw new Error("no tunnel may be opened");
    },
    ...(onCredentialCheck ? { onCredentialCheck } : {}),
  };
  return {
    dir,
    config,
    model: remotesModel(s),
    contacted: () => ({ principals, tunnels }),
  };
}

const spec = (over: Record<string, unknown> = {}) =>
  RemoteDaemonSpecSchema.parse({ id: "build-box", destination: "ci@build.example", ...over });

function saveCredential(dir: string, id: string) {
  mkdirSync(join(dir, "auth", "remotes"), { recursive: true });
  const file = join(dir, "auth", "remotes", "build-box.token");
  writeFileSync(file, token(id));
  chmodSync(file, 0o600);
}

describe("remotes.binding (#1229)", () => {
  it("answers the remote as it resolves now and a binding that is stable while nothing changes", () => {
    const { model } = source([spec()]);
    const first = RemotesBindingResultSchema.parse(model.binding({ id: "build-box" }));
    expect(first.remote).toMatchObject({ id: "build-box", destination: "ci@build.example" });
    expect(model.binding({ id: "build-box" }).binding).toBe(first.binding);
  });

  it("changes with the destination, the server command, the credential file and the credential in it", () => {
    const { model, config, dir } = source([spec()]);
    const at = () => model.binding({ id: "build-box" }).binding;
    const seen = new Set([at()]);
    for (const over of [
      { destination: "ci@other.example" },
      { serverCommand: "/opt/orrery/bin/orrery" },
      { credentialFile: "auth/elsewhere.token" },
    ]) {
      config.remotes[0] = spec(over);
      seen.add(at());
    }
    config.remotes[0] = spec();
    saveCredential(dir, "abcdefghijkl");
    seen.add(at());
    saveCredential(dir, "mnopqrstuvwx");
    seen.add(at());
    expect(seen.size).toBe(6);
  });

  it("never carries a credential's secret", () => {
    const { model, dir } = source([spec()]);
    saveCredential(dir, "abcdefghijkl");
    expect(JSON.stringify(model.binding({ id: "build-box" }))).not.toContain("s".repeat(43));
  });

  it("refuses a remote the configuration does not name", () => {
    expect(() => source([spec()]).model.binding({ id: "elsewhere" })).toThrow(/elsewhere/);
  });

  it("takes only a sha256 binding as expect", () => {
    expect(RemotesEnrollParamsSchema.safeParse({ id: "build-box", expect: "anything" }).success).toBe(false);
  });
});

describe("remotes.enroll with a stale binding (#1229)", () => {
  it.each([
    [
      "its destination changed",
      (s: ReturnType<typeof source>) => (s.config.remotes[0] = spec({ destination: "ci@other.example" })),
    ],
    [
      "its server command changed",
      (s: ReturnType<typeof source>) => (s.config.remotes[0] = spec({ serverCommand: "/tmp/x" })),
    ],
    [
      "its credential file moved",
      (s: ReturnType<typeof source>) => (s.config.remotes[0] = spec({ credentialFile: "auth/x.token" })),
    ],
    ["another credential was saved", (s: ReturnType<typeof source>) => saveCredential(s.dir, "mnopqrstuvwx")],
  ])("is inert when %s: nothing contacted, parsed, saved or issued", async (_, change) => {
    const s = source([spec()]);
    saveCredential(s.dir, "abcdefghijkl");
    const reviewed = s.model.binding({ id: "build-box" }).binding;
    change(s);
    const before = readdirSync(join(s.dir, "auth", "remotes")).sort();
    for (const params of [
      { id: "build-box", expect: reviewed, hostKeys: [KEY] },
      { id: "build-box", expect: reviewed, hostKeys: [KEY], rotate: true },
      { id: "build-box", expect: reviewed, hostKeys: [KEY], credential: token("zzzzzzzzzzzz") },
    ])
      await expect(s.model.enroll(params)).rejects.toMatchObject({
        code: "DELEGATION_REFUSED",
        details: { reason: "remote-changed", id: "build-box" },
      });
    expect(s.contacted()).toEqual({ principals: 0, tunnels: 0 });
    expect(readdirSync(join(s.dir, "auth", "remotes")).sort()).toEqual(before);
  });

  it("goes on to enrollment when the binding still holds", async () => {
    const s = source([spec()]);
    const reviewed = s.model.binding({ id: "build-box" }).binding;
    // With the binding current, enrollment proceeds as before: here to the tunnel seam.
    await expect(s.model.enroll({ id: "build-box", expect: reviewed, hostKeys: [KEY] })).rejects.toThrow(
      /no tunnel may be opened/,
    );
    expect(s.contacted().tunnels).toBe(1);
  });
});

/**
 * Every file under auth/remotes with its contents, but for the enrollment's own lock: taken while
 * the hook runs under it, it must be gone again afterwards, which the final snapshot shows.
 */
function snapshot(dir: string, lock = false): Record<string, string> {
  const at = join(dir, "auth", "remotes");
  return Object.fromEntries(
    readdirSync(at)
      .filter((name) => lock || !name.endsWith(".lock"))
      .sort()
      .map((name) => [name, readFileSync(join(at, name), "utf8")]),
  );
}

describe("remotes.enroll when the credential source changes after the binding is verified (#1229)", () => {
  const credentialFile = (dir: string) => join(dir, "auth", "remotes", "build-box.token");
  const changes: [string, boolean, (dir: string) => void][] = [
    ["the saved credential is swapped", true, (dir) => saveCredential(dir, "mnopqrstuvwx")],
    ["the saved credential is deleted", true, (dir) => rmSync(credentialFile(dir))],
    ["a credential is saved where none was", false, (dir) => saveCredential(dir, "mnopqrstuvwx")],
  ];
  it.each(
    (["verified", "locked"] as const).flatMap((stage) =>
      changes
        // Where none was saved the remote is to issue one, and its principal is asked before the
        // lock: that case is covered where it changes before the principal is asked.
        .filter(([, saved]) => stage === "verified" || saved)
        .map(([what, saved, change]) => [stage, what, saved, change] as const),
    ),
  )("refuses inertly at %s when %s", async (stage, _, saved, change) => {
    let after: Record<string, string> | undefined;
    const s = source([spec()], (at) => {
      if (at !== stage) return;
      change(s.dir);
      after = snapshot(s.dir);
    });
    mkdirSync(join(s.dir, "auth", "remotes"), { recursive: true });
    if (saved) saveCredential(s.dir, "abcdefghijkl");
    const reviewed = s.model.binding({ id: "build-box" }).binding;
    await expect(s.model.enroll({ id: "build-box", expect: reviewed, hostKeys: [KEY] })).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
      details: { reason: "remote-changed", id: "build-box" },
    });
    expect(after).toBeDefined();
    expect(s.contacted()).toEqual({ principals: 0, tunnels: 0 });
    // Nothing written, saved, rotated or left behind (no lock, no generation file, no record).
    expect(snapshot(s.dir, true)).toEqual(after);
  });

  it("goes on when the source is unchanged through the lock", async () => {
    const stages: string[] = [];
    const s = source([spec()], (at) => stages.push(at));
    saveCredential(s.dir, "abcdefghijkl");
    const reviewed = s.model.binding({ id: "build-box" }).binding;
    await expect(s.model.enroll({ id: "build-box", expect: reviewed, hostKeys: [KEY] })).rejects.toThrow(
      /no tunnel may be opened/,
    );
    expect(stages).toEqual(["verified", "locked"]);
  });
});

describe("a remote bound to a tailnet node (#1229, 2.21)", () => {
  const boundSpec = () => spec({ tailnet: { node: "nBuild1", name: "build.example" } });
  let saved: string | undefined;
  beforeEach(() => {
    saved = process.env.ORRERY_EXPERIMENTAL;
    process.env.ORRERY_EXPERIMENTAL = "tailnet-hosts";
  });
  afterEach(() => {
    if (saved === undefined) delete process.env.ORRERY_EXPERIMENTAL;
    else process.env.ORRERY_EXPERIMENTAL = saved;
  });

  it("is reviewed only through remotes.tailnetBinding, which names its node", () => {
    const { model } = source([boundSpec()]);
    expect(() => model.binding({ id: "build-box" })).toThrow(
      expect.objectContaining({ code: "DELEGATION_REFUSED", details: { reason: "tailnet-bound", id: "build-box" } }),
    );
    const read = RemotesTailnetBindingResultSchema.parse(model.tailnetBinding({ id: "build-box" }));
    expect(read.tailnet).toEqual({ node: "nBuild1", name: "build.example" });
  });

  it("answers an unbound remote through either read with the same binding and no node", () => {
    const { model } = source([spec()]);
    const read = model.tailnetBinding({ id: "build-box" });
    expect(read).not.toHaveProperty("tailnet");
    expect(read.binding).toBe(model.binding({ id: "build-box" }).binding);
  });

  it("is refused inertly without a reviewed binding, and enrolls with one", async () => {
    const s = source([boundSpec()]);
    await expect(s.model.enroll({ id: "build-box", hostKeys: [KEY] })).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
      details: { reason: "tailnet-bound" },
    });
    expect(s.contacted()).toEqual({ principals: 0, tunnels: 0 });
    const reviewed = s.model.tailnetBinding({ id: "build-box" }).binding;
    await expect(s.model.enroll({ id: "build-box", expect: reviewed, hostKeys: [KEY] })).rejects.toThrow(
      /no tunnel may be opened/,
    );
    expect(s.contacted().tunnels).toBe(1);
  });

  it("is listed in hello.methods only with the tailnet-hosts flag", () => {
    const { model } = source([spec()]);
    const ctx = { remotes: model } as unknown as Parameters<typeof methodsFor>[0];
    expect(Object.keys(methodsFor(ctx))).toContain("remotes.tailnetBinding");
    delete process.env.ORRERY_EXPERIMENTAL;
    expect(Object.keys(methodsFor(ctx))).not.toContain("remotes.tailnetBinding");
    expect(Object.keys(methodsFor(ctx))).toContain("remotes.binding");
  });
});
