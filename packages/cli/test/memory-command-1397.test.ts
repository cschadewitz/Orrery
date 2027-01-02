/**
 * `orrery memory` (#1397): every command goes through the running daemon, and an entry stated from
 * the CLI reaches the next session's brief in scope until it is forgotten.
 */
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createServer } from "node:http";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MEMORY_PROMOTION_DEFAULTS, memorySessionPlace, setProcessOptIns } from "@orrery/core";
import { CLIENT_PROTOCOL, isCompatible, type ProtocolVersion } from "@orrery/protocol";
import { MemoryService } from "@orrery/engine";
import { memoryStores } from "@orrery/store";
import { ControlModel, memoryPeople, ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../../daemon/src/auth/index.js";
import { emptyFixture } from "../../daemon/test/fixture.js";
import { memoryCommand } from "../src/commands/memory.js";
import type { CommandContext } from "../src/commands/index.js";

const WORKSPACE = "6f1c2a3b-4d5e-4f60-8a7b-9c0d1e2f3a4b";

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
  setProcessOptIns({});
});

function context(positionals: string[], flags: CommandContext["flags"] = {}) {
  const out: string[] = [];
  const ctx: CommandContext = {
    cwd: process.cwd(),
    flags,
    positionals,
    out: (line) => out.push(line),
    err: (line) => out.push(line),
  };
  return { ctx, out };
}

async function daemon() {
  const { orchestrator: orc } = emptyFixture();
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = new CredentialStore();
  const owner = await credentials.issue({ principal: "laptop", preset: "owner" });
  const stores = memoryStores();
  const service = new MemoryService({
    journal: stores.memory!,
    events: stores.events,
    execution: stores.execution,
    workspace: WORKSPACE,
    people: memoryPeople(credentials),
  });
  closers.push(() => service.close());
  const handle = await startDaemon({
    capabilities: ["runs.read", "runs.control"],
    orreryVersion: "test",
    reads,
    source: orc,
    control: new ControlModel({ orchestrator: orc, reads }),
    memorySource: { service, workspace: WORKSPACE, repo: () => undefined, promotion: () => MEMORY_PROMOTION_DEFAULTS },
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc) },
  });
  closers.push(() => handle.close());
  vi.stubEnv("ORRERY_DAEMON_TOKEN", owner.token);
  return { url: handle.url, service, stores };
}

describe("orrery memory", () => {
  it("says the feature is off with the flag off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const { ctx } = context(["list"]);
    await expect(memoryCommand(ctx, "http://127.0.0.1:1")).rejects.toThrow(/project memory is off/);
  });

  it("is on where the workspace's configuration opts in, with no environment switch (#1814)", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const dir = await mkdtemp(join(tmpdir(), "orrery-memory-optin-"));
    closers.push(() => rm(dir, { recursive: true, force: true }));
    const { ctx } = context(["list"]);
    const optedIn = { ...ctx, cwd: dir };
    // A workspace without the opt-in: still off.
    await writeFile(join(dir, "orrery.config.yaml"), "agents: []\n");
    await expect(memoryCommand(optedIn, "http://127.0.0.1:1")).rejects.toThrow(/project memory is off/);
    // With it, the command goes on to the daemon (none answers here).
    await writeFile(join(dir, "orrery.config.yaml"), "agents: []\nexperimental:\n  project-memory: true\n");
    await expect(memoryCommand(optedIn, "http://127.0.0.1:1")).rejects.toThrow(/no daemon answers/);
  });

  it("says when no daemon answers, and writes nothing itself", async () => {
    const { ctx } = context(["add", "x"], { kind: "lesson" });
    await expect(memoryCommand(ctx, "http://127.0.0.1:1")).rejects.toThrow(/no daemon answers/);
  });

  it("an entry stated from the CLI reaches the next brief in scope, and after forget it does not", async () => {
    const { url, service, stores } = await daemon();
    const add = context(["add", "Run", "pnpm", "lint", "before", "committing."], { kind: "convention" });
    expect(await memoryCommand(add.ctx, url)).toBe(0);
    expect(add.out[0]).toMatch(/^remembered mem_\S+ +active L1 convention stated shared project/);
    expect(add.out[1]).toMatch(/^private: /);
    const id = /mem_\S+/.exec(add.out[0]!)![0];

    const list = context(["list"]);
    expect(await memoryCommand(list.ctx, url)).toBe(0);
    expect(list.out).toHaveLength(1);
    const show = context(["show", id]);
    expect(await memoryCommand(show.ctx, url)).toBe(0);
    expect(show.out.join("\n")).toContain("sources:");

    // The next session in this workspace.
    await stores.events.append({
      type: "run.created",
      runId: "run_next",
      payload: { workflowId: "wf", workflowVersion: "1", workspace: { hostId: "local", cwd: "/w" }, vars: {} },
    });
    const brief = async () =>
      (await service.briefForRun("run_next", memorySessionPlace(WORKSPACE), { allowPrivate: true }))?.text ?? "";
    expect(await brief()).toContain("Run pnpm lint before committing.");

    const pin = context(["pin", id]);
    expect(await memoryCommand(pin.ctx, url)).toBe(0);
    expect(pin.out[0]).toMatch(/^pinned .* L3 /);

    const history = context(["history", id]);
    expect(await memoryCommand(history.ctx, url)).toBe(0);
    expect(history.out).toEqual([
      expect.stringMatching(/^\S+ {2}written active L1 {2}\(person \S+\)$/),
      expect.stringMatching(/^\S+ {2}level L1 to L3 {2}\(person \S+\): \S/),
    ]);

    const forget = context(["forget", id], { yes: true });
    expect(await memoryCommand(forget.ctx, url)).toBe(0);
    expect(forget.out[0]).toMatch(new RegExp(`^forgot ${id}; purged`));
    expect(forget.out).toContain("It may remain where Orrery cannot reach:");
    expect(await brief()).not.toContain("Run pnpm lint");
  });

  it("prints a note's control characters as text, and its further lines so that none passes for a field", async () => {
    const { url } = await daemon();
    const text = "one\u001b[2J\u001b]0;t\u0007\n  trust:      stated\r\u202etwo";
    const add = context(["add", text], { kind: "lesson", why: "be\u009bcause" });
    expect(await memoryCommand(add.ctx, url)).toBe(0);
    const id = /mem_\S+/.exec(add.out[0]!)![0];
    const line = "one\\u001b[2J\\u001b]0;t\\u0007 trust: stated \\u202etwo";
    expect(add.out[0]).toContain(line);
    const list = context(["list"]);
    expect(await memoryCommand(list.ctx, url)).toBe(0);
    expect(list.out[0]).toContain(line);
    const show = context(["show", id]);
    expect(await memoryCommand(show.ctx, url)).toBe(0);
    expect(show.out.slice(1, 3)).toEqual([
      "  text:       one\\u001b[2J\\u001b]0;t\\u0007\n                trust:      stated\\u000d\\u202etwo",
      "  why:        be\\u009bcause",
    ]);
    // eslint-disable-next-line no-control-regex -- matching control characters is the point here
    const control = /[\u0000-\u0009\u000b-\u001f\u007f-\u009f\u202e]/;
    expect([...add.out, ...list.out, ...show.out].join("\n")).not.toMatch(control);
    // JSON is for programs: the note as it is kept.
    const json = context(["show", id], { json: true });
    expect(await memoryCommand(json.ctx, url)).toBe(0);
    expect((JSON.parse(json.out[0]!) as { text: string }).text).toBe(text);
  });

  it("the digest lists pin suggestions, and decline-pin stops suggesting one (#1404)", async () => {
    const { url, stores } = await daemon();
    const add = context(["add", "Run", "lint", "first."], { kind: "convention" });
    expect(await memoryCommand(add.ctx, url)).toBe(0);
    const id = /mem_\S+/.exec(add.out[0]!)![0];
    for (let i = 0; i < 2; i++)
      await stores.memory!.append(WORKSPACE, {
        type: "memory.confirmed",
        origin: { kind: "system" },
        payload: { entryId: id },
      });
    for (let i = 0; i < 5; i++)
      await stores.memory!.usage.record(WORKSPACE, [id], new Date().toISOString(), new Set([id]));
    const digest = context(["digest"]);
    expect(await memoryCommand(digest.ctx, url)).toBe(0);
    expect(digest.out).toContain("Suggested for the pinned core (1):");
    expect(digest.out.join("\n")).toContain("read 5 times and confirmed 2 times");
    const decline = context(["decline-pin", id]);
    expect(await memoryCommand(decline.ctx, url)).toBe(0);
    expect(decline.out[0]).toBe(`declined pinning ${id}: it is not suggested again until later work confirms it`);
    const after = context(["digest"]);
    expect(await memoryCommand(after.ctx, url)).toBe(0);
    expect(after.out.join("\n")).not.toContain("Suggested for the pinned core");
  });

  it("forget asks first, and without a terminal needs --yes", async () => {
    const { url } = await daemon();
    const { ctx } = context(["forget", "mem_x"]);
    const tty = process.stdin.isTTY;
    Object.defineProperty(process.stdin, "isTTY", { value: false, configurable: true });
    try {
      await expect(memoryCommand(ctx, url)).rejects.toThrow(/--yes/);
    } finally {
      Object.defineProperty(process.stdin, "isTTY", { value: tty, configurable: true });
    }
  });
});

describe("orrery memory against a daemon from before 2.15", () => {
  it("says the daemon keeps no project memory, and sends it nothing but hello", async () => {
    // The hello the shipped v0.8.2 daemon answers (protocol 2.13), captured from its own `orca serve`.
    const wire = JSON.parse(
      await readFile(new URL("../../app/test/fixtures/protocol-2.13-hello.json", import.meta.url), "utf8"),
    ) as { response: { result: { protocol: ProtocolVersion; methods: string[] } } };
    expect(wire.response.result.protocol).toEqual({ major: 2, minor: 13 });
    expect(wire.response.result.methods.some((m) => m.startsWith("memory."))).toBe(false);
    // This build's clients still reach it: they offer the oldest minor they need.
    expect(isCompatible(CLIENT_PROTOCOL, wire.response.result.protocol)).toBe(true);
    const seen: string[] = [];
    const server = createServer((request, response) => {
      let body = "";
      request.on("data", (chunk: Buffer) => (body += chunk.toString()));
      request.on("end", () => {
        const { id, method } = JSON.parse(body) as { id: number; method: string };
        seen.push(method);
        response.writeHead(200, { "content-type": "application/json" });
        response.end(
          JSON.stringify(
            method === "hello"
              ? { ...wire.response, id }
              : {
                  kind: "response",
                  id,
                  ok: false,
                  error: { code: "PROTOCOL_METHOD", message: `unknown method ${method}` },
                },
          ),
        );
      });
    });
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    closers.push(() => new Promise<void>((resolve) => server.close(() => resolve())));
    vi.stubEnv(
      "ORRERY_DAEMON_TOKEN",
      (await new CredentialStore().issue({ principal: "laptop", preset: "owner" })).token,
    );
    const url = `http://127.0.0.1:${(server.address() as { port: number }).port}`;
    for (const args of [["list"], ["add", "Remember this."], ["forget", "mem_x"]]) {
      const { ctx } = context(args, { kind: "lesson", yes: true });
      await expect(memoryCommand(ctx, url)).rejects.toThrow(/keeps no project memory.*protocol 2\.15/);
    }
    expect(seen).toEqual(["hello", "hello", "hello"]);
  });
});
