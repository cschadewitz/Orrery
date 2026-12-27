// `orrery triggers ...` (#449; experimental `feedback-triggers`, #1852): enrollment and the
// binding's kill switches from the CLI, with the provider and profile check injected.
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setProcessOptIns } from "@orrery/core";
import { enterStoreFormat, FileFeedbackBindingStore, STORE_FORMAT_EPOCH, STORE_FORMAT_FILE } from "@orrery/store";
import { issueTriggerPrincipal, openAuthDirectory } from "@orrery/daemon";
import {
  DEFAULT_TRIGGERS_DEPS,
  githubEnrollmentDirectory,
  parseArgv,
  triggersCommand,
  type TriggersCommandDeps,
} from "../src/commands/triggers.js";
import type { CommandContext } from "../src/commands/index.js";

const digest = `sha256:${"d".repeat(64)}`;
let dir: string;
let out: string[];

const deps: TriggersCommandDeps = {
  directory: async () => ({
    repository: async (fullName) => ({ id: 7001, fullName }),
    user: async (login) => ({ id: login === "reviewer-a" ? 5001 : 5002, login }),
    tokenAccount: async () => ({ id: 6001, login: "bot" }),
    label: async (_repo, name) => ({ id: 3001, name }),
  }),
  checkProfile: () => async () => ({ profileDigest: digest }),
};

beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-triggers-"));
  out = [];
  await writeFile(
    join(dir, "orrery.config.yaml"),
    [
      "version: 1",
      "workflows: []",
      "templates: []",
      "secrets:",
      '  gh-read: { host: local, provider: env, name: GH_READ, destination: "https://api.github.com", purpose: feedback-source }',
      '  gh-write: { host: local, provider: env, name: GH_WRITE, destination: "https://api.github.com", purpose: feedback-publisher }',
      "  plain: { host: local, provider: env, name: PLAIN }",
      "",
    ].join("\n"),
  );
  vi.stubEnv("ORRERY_EXPERIMENTAL", "feedback-triggers");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  setProcessOptIns({});
  await rm(dir, { recursive: true, force: true });
});

const run = (positionals: string[], flags: CommandContext["flags"] = {}, with_ = deps) =>
  triggersCommand({ cwd: dir, flags, positionals, out: (line) => out.push(line), err: () => {} }, with_);

const enrollFlags = {
  reviewer: ["reviewer-a", "reviewer-b"],
  "source-secret": "gh-read",
  "publish-secret": "gh-write",
  agent: ["codex"],
  verify: ['["pnpm","test"]', '["pnpm","run","lint"]'],
  "protected-branch": ["deploy/*"],
};

describe("orrery triggers", () => {
  it("refuses every subcommand while the flag is off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    for (const sub of ["enroll", "list", "disable", "enable", "unenroll"])
      await expect(run([sub])).rejects.toMatchObject({
        code: "NOT_SUPPORTED",
        message: /experimental: \{ feedback-triggers: true \}/,
      });
  });

  it("is on where the workspace's configuration opts in, with no environment switch", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const file = join(dir, "orrery.config.yaml");
    await writeFile(file, `${await readFile(file, "utf8")}experimental: { feedback-triggers: true }\n`);
    expect(await run(["list"])).toBe(0);
  });

  it("enrolls a repository into the bindings file, enrolling, and lists it", async () => {
    expect(await run(["enroll", "github", "acme/widgets"], enrollFlags)).toBe(0);
    const [binding] = await FileFeedbackBindingStore.forConfigDir(dir).list();
    expect(binding).toMatchObject({
      state: "enrolling",
      repositoryId: 7001,
      reviewers: [
        { id: 5001, login: "reviewer-a" },
        { id: 5002, login: "reviewer-b" },
      ],
      sourceSecret: "gh-read",
      publishSecret: "gh-write",
      workflowId: "address-feedback",
      agentId: "codex",
      verify: [
        ["pnpm", "test"],
        ["pnpm", "run", "lint"],
      ],
      protectedBranches: ["main", "release/*", "deploy/*"],
      profileDigest: digest,
    });
    expect(out.join("\n")).toMatch(/nothing is dispatched until the daemon has taken/);
    // Its trigger principal is in the workspace's credentials file, which the daemon re-reads.
    const credential = openAuthDirectory(join(dir, "auth")).credentials.list()[0]!;
    expect(binding!.principal).toEqual({ id: `feedback-trigger.${binding!.bindingId}`, credentialId: credential.id });
    expect(credential.scope).toEqual({ workflows: ["address-feedback"], runs: "owned" });
    // With the token grant for exactly its two secrets, each as the catalog pins it (#2152).
    expect(credential.feedbackSecrets?.map((g) => [g.secret, g.purpose, g.destination])).toEqual([
      ["gh-read", "feedback-source", "https://api.github.com"],
      ["gh-write", "feedback-publisher", "https://api.github.com"],
    ]);
    out = [];
    expect(await run(["list"])).toBe(0);
    expect(out[0]).toContain(`${binding!.bindingId}  acme/widgets (#7001)  enrolling`);
    out = [];
    expect(await run(["list"], { json: true })).toBe(0);
    expect(JSON.parse(out.join("\n"))).toEqual([binding]);
  });

  it("refuses secrets that are not configured, or one secret for both roles", async () => {
    await expect(
      run(["enroll", "github", "acme/widgets"], { ...enrollFlags, "source-secret": "nope" }),
    ).rejects.toThrow(/'nope' is not a configured secret/);
    await expect(
      run(["enroll", "github", "acme/widgets"], { ...enrollFlags, "publish-secret": "gh-read" }),
    ).rejects.toThrow(/two different secrets/);
  });

  it("refuses a secret the daemon could not read for its use, before anything is stored (#2152)", async () => {
    await expect(
      run(["enroll", "github", "acme/widgets"], { ...enrollFlags, "publish-secret": "plain" }),
    ).rejects.toThrow(/'plain' cannot be a feedback trigger token \(not-pinned\)/);
    // Each pinned for the other role is the wrong purpose.
    await expect(
      run(["enroll", "github", "acme/widgets"], {
        ...enrollFlags,
        "source-secret": "gh-write",
        "publish-secret": "gh-read",
      }),
    ).rejects.toThrow(/cannot be a feedback trigger token \(wrong-purpose\)/);
    expect(await FileFeedbackBindingStore.forConfigDir(dir).list()).toEqual([]);
    expect(openAuthDirectory(join(dir, "auth")).credentials.list()).toEqual([]);
  });

  it("takes command vectors only as JSON arrays of strings", () => {
    expect(parseArgv("verify", '["make","check"]')).toEqual(["make", "check"]);
    for (const text of ["make check", "[]", '[""]', '["a",1]', '{"a":1}'])
      expect(() => parseArgv("verify", text)).toThrow(/JSON array of strings/);
  });

  it("disables, enables and unenrolls by binding id", async () => {
    await run(["enroll", "github", "acme/widgets"], enrollFlags);
    const store = FileFeedbackBindingStore.forConfigDir(dir);
    const [binding] = await store.list();
    const id = binding!.bindingId;
    // The daemon's baseline would do this; the test stands in for it.
    await store.update(id, binding!.revision, (b) => ({
      ...b,
      state: "enabled",
      baseline: { maxPrNumber: 1, completedAt: "2026-12-10T12:00:00Z" },
    }));
    await expect(run(["unenroll", id])).rejects.toThrow(/disable it first/);
    expect(await run(["disable", id])).toBe(0);
    expect((await store.get(id))!.state).toBe("disabled");
    expect(await run(["enable", id])).toBe(0);
    expect((await store.get(id))!.state).toBe("enabled");
    await run(["disable", id]);
    expect(await run(["unenroll", id])).toBe(0);
    expect(await store.list()).toEqual([]);
    expect(openAuthDirectory(join(dir, "auth")).credentials.list()[0]!.revokedAt).toBeDefined();
  });

  it("revokes, on unenroll, a trigger credential an earlier partial enrollment left behind", async () => {
    // A credential for a binding that no longer exists: an exit between two files.
    const { credentials } = openAuthDirectory(join(dir, "auth"));
    await issueTriggerPrincipal(credentials, {
      bindingId: "fb-0000000000000009",
      workflowId: "address-feedback",
      repositoryName: "acme/gone",
    });
    await run(["enroll", "github", "acme/widgets"], enrollFlags);
    const [binding] = await FileFeedbackBindingStore.forConfigDir(dir).list();
    expect(await run(["unenroll", binding!.bindingId])).toBe(0);
    expect(credentials.list().filter((r) => !r.revokedAt)).toEqual([]);
    expect(out.join("\n")).toMatch(/Revoked 1 trigger credential/);
  });

  it("enrolls through GitHub with the source token from this process's environment", async () => {
    const seen: { url: string; auth: string | null; method: string }[] = [];
    const answers: Record<string, unknown> = {
      "/repos/acme/widgets": {
        id: 7001,
        node_id: "R_1",
        name: "widgets",
        full_name: "acme/widgets",
        owner: { id: 9, login: "acme", type: "Organization" },
        private: true,
        fork: false,
        default_branch: "main",
      },
      "/users/reviewer-a": { id: 5001, login: "reviewer-a", type: "User" },
      "/users/reviewer-b": { id: 5002, login: "reviewer-b", type: "User" },
      "/user": { id: 6001, login: "bot", type: "User" },
      "/repositories/7001/labels/no%20bot": { id: 3001, node_id: "LA_1", name: "no bot" },
    };
    const fetch = (async (input: string | URL | Request, init?: RequestInit) => {
      const url = new URL(input instanceof Request ? input.url : input);
      seen.push({
        url: url.href,
        auth: new Headers(init?.headers).get("authorization"),
        method: init?.method ?? "GET",
      });
      const body = answers[url.pathname];
      return new Response(JSON.stringify(body ?? { message: "Not Found" }), {
        status: body ? 200 : 404,
        headers: { "content-type": "application/json" },
      });
    }) as typeof globalThis.fetch;
    vi.stubEnv("GH_READ", "read-token-value");
    const github: TriggersCommandDeps = {
      ...deps,
      directory: async ({ config, sourceSecret }) =>
        githubEnrollmentDirectory({ config: config as never, sourceSecret }, { fetch }),
    };
    expect(await run(["enroll", "github", "acme/widgets"], { ...enrollFlags, "opt-out-label": "no bot" }, github)).toBe(
      0,
    );
    const [binding] = await FileFeedbackBindingStore.forConfigDir(dir).list();
    expect(binding).toMatchObject({
      repositoryId: 7001,
      tokenAccountId: 6001,
      optOutLabelId: 3001,
      reviewers: [
        { id: 5001, login: "reviewer-a" },
        { id: 5002, login: "reviewer-b" },
      ],
    });
    expect(seen.map((r) => new URL(r.url).pathname)).toContain("/repositories/7001/labels/no%20bot");
    expect(seen.map((r) => r.method)).toEqual(seen.map(() => "GET"));
    expect(seen.every((r) => r.url.startsWith("https://api.github.com/"))).toBe(true);
    expect(seen.every((r) => r.auth === "Bearer read-token-value")).toBe(true);
  });

  it("stamps the store it creates, so a first serve after enrollment opens it in place (#2326)", async () => {
    expect(await run(["enroll", "github", "acme/widgets"], enrollFlags)).toBe(0);
    const { loadConfig } = await import("../src/bootstrap.js");
    const { config, configDir } = await loadConfig(dir, undefined);
    const storeDir = join(configDir, config.storeDir);
    const marker = JSON.parse(await readFile(join(storeDir, STORE_FORMAT_FILE), "utf8")) as { epoch: string };
    expect(marker.epoch).toBe(STORE_FORMAT_EPOCH);
    // What `serve` does at start: opens in place, no carryover asked for.
    await expect(enterStoreFormat(storeDir, { appVersion: "test", mode: "write" })).resolves.toBeDefined();
  });

  it("refuses enrollment, storing nothing, when the source token is not in the environment", async () => {
    vi.stubEnv("GH_READ", undefined);
    await expect(run(["enroll", "github", "acme/widgets"], enrollFlags, DEFAULT_TRIGGERS_DEPS)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringMatching(/'gh-read' is not set in this process's environment/),
    });
    expect(await FileFeedbackBindingStore.forConfigDir(dir).list()).toEqual([]);
  });

  it("reads only a secret pinned for feedback-source, and only for the GitHub API", async () => {
    vi.stubEnv("GH_WRITE", "write-token-value");
    const fetch = vi.fn(async () => new Response("{}", { status: 200 })) as unknown as typeof globalThis.fetch;
    const config = (await import("../src/bootstrap.js")).loadConfig;
    const { config: loaded } = await config(dir, undefined);
    const wrong = githubEnrollmentDirectory({ config: loaded, sourceSecret: "gh-write" }, { fetch });
    await expect(wrong.tokenAccount()).rejects.toMatchObject({ message: expect.stringMatching(/wrong-purpose/) });
    const elsewhere = githubEnrollmentDirectory(
      { config: loaded, sourceSecret: "gh-read" },
      { fetch, baseUrl: "https://github.example.invalid/api/v3" },
    );
    vi.stubEnv("GH_READ", "read-token-value");
    await expect(elsewhere.tokenAccount()).rejects.toMatchObject({
      message: expect.stringMatching(/wrong-destination/),
    });
    expect(fetch).not.toHaveBeenCalled();
  });
});
