/**
 * Files that come back from a delegated run (#2543, incubating flag `remote-files`), between two real
 * `orrery serve` processes: the worker runs the delegated work, the parent takes its files.
 *
 * - Over SSH (where sshd is installed): the parent daemon reaches the worker through a loopback sshd,
 *   and through a proxy behind it that the test controls.
 * - Without SSH: a delegated session in this process, straight through that proxy.
 *
 * Needs `pnpm run build` (it runs the compiled CLI); CI builds before it tests.
 */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readdirSync, writeFileSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { connect, createServer, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentSpecSchema,
  parseOrreryConfig,
  parseWorkflow,
  TemplateRegistry,
  WorkflowRegistry,
  type AgentMedia,
} from "@orrery/core";
import { AgentRegistry, LocalHost, type SessionUpdateEvent } from "@orrery/agents";
import { LocalWorkspaceProvider, Orchestrator } from "@orrery/engine";
import { fileStores } from "@orrery/store";
import {
  DelegationReceipts,
  openDaemonSession,
  type DelegationTransport,
  type OpenDaemonSessionOptions,
} from "@orrery/daemon";
import { CLI_ENTRY, startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";

const FLAG = { ORRERY_INCUBATING: "remote-files" };
const MIB = 1_048_576;
const FILES_AGENT = fileURLToPath(new URL("./fixtures/files-agent.mjs", import.meta.url));
const sha = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex");
const dirs: string[] = [];
const scratch = async (name: string) => {
  const dir = await mkdtemp(join(tmpdir(), `orrery-2543-${name}-`));
  dirs.push(dir);
  return dir;
};
afterAll(async () => {
  for (const dir of dirs) await rm(dir, { recursive: true, force: true });
});

/** A PNG's opening and `size` bytes that repeat nowhere near each other. */
function picture(size: number, seed = 1): Buffer {
  const bytes = Buffer.alloc(size);
  let x = seed;
  for (let i = 0; i < size; i++) bytes[i] = (x = (x * 1_103_515_245 + 12_345) & 0x7fffffff) >> 16;
  Buffer.from("89504e470d0a1a0a", "hex").copy(bytes);
  return bytes;
}

/** What the worker's agent does on its next prompt (`fixtures/files-agent.mjs`). */
interface Script {
  /** By deliverable kind. */
  deliver?: Record<string, Uint8Array | string>;
  /** By path in the workspace. */
  files?: Record<string, Uint8Array | string>;
  images?: Uint8Array[];
  until?: string;
}

interface Worker {
  daemon: TestDaemon;
  script(next: Script): void;
}

const WORKFLOW = `
id: make-files
name: make files
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: { id: maker }
    prompt: "{{ vars.prompt }}"
    produces:
      - { kind: picture, name: picture, path: "out/picture.png", mediaType: image/png, required: false }
      - { kind: report, name: report, path: "out/report.md", required: false }
  done: { type: end }
edges:
  - { from: s, to: work }
  - { from: work, to: done }
`;

/** The worker: a daemon whose one agent writes the files it is told to. */
async function startWorker(name: string, env: Record<string, string> = FLAG): Promise<Worker> {
  const dir = await scratch(name);
  writeFileSync(join(dir, "make-files.yaml"), WORKFLOW);
  const file = join(dir, "script.json");
  const daemon = await startTestDaemon({
    name,
    env,
    config: JSON.stringify({
      version: 1,
      workflows: [join(dir, "*.yaml")],
      templates: [],
      agents: [
        { id: "maker", command: process.execPath, args: [FILES_AGENT, file], permissions: { default: "allow" } },
      ],
    }),
  });
  const base64 = (body: Uint8Array | string) => Buffer.from(body).toString("base64");
  const all = (bodies: Record<string, Uint8Array | string>) =>
    Object.fromEntries(Object.entries(bodies).map(([name, body]) => [name, base64(body)]));
  return {
    daemon,
    script: ({ deliver = {}, files = {}, images = [], until }) =>
      writeFileSync(
        file,
        JSON.stringify({ deliver: all(deliver), files: all(files), images: images.map(base64), until }),
      ),
  };
}

/** A credential the worker issues, with the `client` preset as its CLI has it under `env`. */
function issue(worker: TestDaemon, principal: string, env: Record<string, string> = FLAG): string {
  const out = spawnSync(process.execPath, [CLI_ENTRY, "auth", "issue", principal, "--preset", "client", "--json"], {
    cwd: worker.dir,
    encoding: "utf8",
    env: { PATH: process.env.PATH ?? "", HOME: join(worker.dir, "..", "home"), ...env },
  });
  if (out.status !== 0) throw new Error(`auth issue failed: ${out.stderr}`);
  return (JSON.parse(out.stdout) as { token: string }).token;
}

async function call<T = Record<string, unknown>>(daemon: TestDaemon, method: string, params: unknown): Promise<T> {
  const answer = await daemon.call(method, params);
  if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
  return answer.result as T;
}

/** What the proxy does with one request instead of passing it on. */
type Fate =
  /** Drop the connection: the worker never sees the request. */
  | "cut"
  /** The worker answers, and the connection is dropped in the middle of its answer. */
  | "cut-reply"
  /** Never answer. */
  | "hold"
  | { error: { code: string; message: string } }
  | undefined;

interface Proxy {
  readonly port: number;
  /** Every request, in order, whatever became of it. */
  readonly calls: { method: string; params: Record<string, unknown> }[];
  /** Asked for each request. */
  fate: (method: string, params: Record<string, unknown>) => Fate;
  /** The offsets `files.read` was asked for, in order. */
  offsets(): number[];
  close(): Promise<void>;
}

/** A TCP proxy in front of the worker's port. */
async function proxyTo(port: number): Promise<Proxy> {
  const live = new Set<Socket>();
  const server = createServer((client) => {
    live.add(client);
    const upstream = connect(port, "127.0.0.1");
    let cutReply = false;
    const end = () => {
      live.delete(client);
      client.destroy();
      upstream.destroy();
    };
    client.on("data", (chunk: Buffer) => {
      const text = chunk.toString("utf8");
      const split = text.indexOf("\r\n\r\n");
      let request: { id: unknown; method: string; params: Record<string, unknown> } | undefined;
      try {
        request = JSON.parse(split === -1 ? text : text.slice(split + 4)) as typeof request;
      } catch {
        // Not a whole request in one piece: passed on as it is.
      }
      const fate = request?.method ? proxy.fate(request.method, request.params) : undefined;
      if (request?.method) proxy.calls.push({ method: request.method, params: request.params });
      if (fate === "cut") return end();
      if (fate === "hold") return;
      if (fate === "cut-reply") cutReply = true;
      else if (fate) {
        const body = JSON.stringify({ kind: "response", id: request!.id, ok: false, error: fate.error });
        client.write(
          `HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: ${Buffer.byteLength(body)}\r\n\r\n${body}`,
        );
        return;
      }
      upstream.write(chunk);
    });
    upstream.on("data", (chunk: Buffer) => {
      client.write(cutReply ? chunk.subarray(0, 1_000) : chunk);
      if (cutReply) setTimeout(end, 20);
    });
    for (const socket of [client, upstream]) socket.on("error", end).on("close", end);
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const proxy: Proxy = {
    port: (server.address() as { port: number }).port,
    calls: [],
    fate: () => undefined,
    offsets: () => proxy.calls.filter((c) => c.method === "files.read").map((c) => c.params.offset as number),
    close: () => {
      for (const socket of live) socket.destroy();
      return new Promise((resolve) => server.close(() => resolve()));
    },
  };
  return proxy;
}

describe("through a proxy the test controls", () => {
  let worker: Worker;
  let older: Worker;
  let work: string;
  const tokens = new Map<Worker, string>();
  const bindings = new Map<Worker, OpenDaemonSessionOptions["binding"]>();
  let proxy: Proxy;
  let n = 0;

  beforeAll(async () => {
    work = await scratch("parent");
    [worker, older] = await Promise.all([startWorker("worker"), startWorker("older", {})]);
    for (const w of [worker, older]) {
      // As an enrollment made before the flag was on: it has no `files.read` permission.
      const token = issue(w.daemon, "parent", {});
      const discovery = await w.daemon.call("operator.discover", {}, token);
      const found = (discovery as { result: { principalId: string; target: { workspaceId: string } } }).result;
      tokens.set(w, token);
      bindings.set(w, {
        principalId: found.principalId,
        workspaceId: found.target.workspaceId,
        credentialId: token.split(".")[1]!,
        workflowId: "make-files",
        configGeneration: "generation-1",
        enrollment: "enrollment-1",
        target: "target-1",
      });
    }
  }, 60_000);
  afterAll(async () => {
    await worker?.daemon.close();
    await older?.daemon.close();
  });
  beforeEach(() => vi.stubEnv("ORRERY_INCUBATING", "remote-files"));
  afterEach(async () => {
    vi.unstubAllEnvs();
    await proxy?.close();
  });

  /** A session on `to` through the proxy, as the delegating session factory opens one. */
  function open(to: Worker, extra: Partial<OpenDaemonSessionOptions> = {}) {
    const transport: DelegationTransport = {
      connect: () => connect(proxy.port, "127.0.0.1"),
      failed: () => undefined,
      close: () => Promise.resolve(),
    };
    return openDaemonSession({
      agent: AgentSpecSchema.parse({
        id: "remote",
        type: "orrery-daemon",
        profile: "build-box",
        workflow: "make-files",
      }),
      host: new LocalHost({ id: "local", type: "local" }),
      cwd: work,
      profile: "build-box",
      remoteName: "Build box",
      transport,
      token: tokens.get(to)!,
      receipts: new DelegationReceipts(join(work, "receipts")),
      binding: bindings.get(to)!,
      pollMs: 50,
      ...extra,
    });
  }

  /** One delegated step: its deliverables' paths, what it said, and how it ends. */
  async function step(
    to: Worker,
    options: Partial<OpenDaemonSessionOptions> & { signal?: AbortSignal; pictureType?: string | null } = {},
  ) {
    const { signal, pictureType = "image/png", ...extra } = options;
    proxy = await proxyTo(to.daemon.port);
    const id = `run_files_${++n}`;
    const out = join(work, id);
    const said: SessionUpdateEvent[] = [];
    const prompt = async (attempt = 1) => {
      const session = await open(to, extra);
      session.onUpdate((event) => said.push(event));
      try {
        return await session.prompt("ignored", {
          timeoutMs: 60_000,
          ...(signal ? { signal } : {}),
          turn: {
            runId: id,
            stepRunId: `${id}_step${attempt}`,
            delegationId: `${id}_step1`,
            nodeId: "hand",
            attempt,
            followUp: 0,
            task: "make them",
            deliverables: [
              {
                kind: "picture",
                name: "picture",
                path: join(out, "picture.png"),
                required: true,
                ...(pictureType === null ? {} : { mediaType: pictureType }),
              },
              { kind: "report", name: "report", path: join(out, "report.md"), required: false },
            ],
          },
        });
      } finally {
        await session.close();
      }
    };
    return {
      prompt,
      picture: join(out, "picture.png"),
      report: join(out, "report.md"),
      folder: () => (existsSync(out) ? readdirSync(out).sort() : []),
      said: () => said.map((event) => event.summary?.text ?? "").join(""),
    };
  }

  it("brings a PNG back with the hash the worker recorded, asking for each piece once", async () => {
    const png = picture(3 * MIB + 17);
    worker.script({ deliver: { picture: png, report: "# As text\n" } });
    const s = await step(worker);
    await s.prompt();
    expect(sha(await readFile(s.picture))).toBe(sha(png));
    expect(await readFile(s.report, "utf8")).toBe("# As text\n");
    expect(s.folder()).toEqual(["picture.png", "report.md"]);
    expect(proxy.offsets()).toEqual([0, MIB, 2 * MIB, 3 * MIB]);
    // The very bytes the worker's own record names.
    const { artifacts } = await call<{ artifacts: { name: string; contentHash: string; size: number }[] }>(
      worker.daemon,
      "artifacts.list",
      { limit: 100 },
    );
    expect(artifacts).toContainEqual(expect.objectContaining({ name: "picture", contentHash: sha(png) }));
    expect(s.said()).not.toContain("not brought back");
  }, 60_000);

  it("goes on after a dropped connection where it stopped, and does not start again", async () => {
    const png = picture(4 * MIB);
    worker.script({ deliver: { picture: png } });
    const s = await step(worker);
    const drops: Fate[] = ["cut", "cut-reply"];
    proxy.fate = (method, params) => (method === "files.read" && params.offset === 2 * MIB ? drops.shift() : undefined);
    await s.prompt();
    expect(drops).toEqual([]);
    expect(sha(await readFile(s.picture))).toBe(sha(png));
    // The third piece was asked for three times, smaller each time; the first two only once.
    const reads = proxy.calls.filter((c) => c.method === "files.read").map((c) => c.params);
    expect(proxy.offsets().slice(0, 6)).toEqual([0, MIB, 2 * MIB, 2 * MIB, 2 * MIB, 2 * MIB + MIB / 4]);
    expect(reads.slice(2, 5).map((r) => r.length)).toEqual([MIB, MIB / 2, MIB / 4]);
    expect(new Set(reads.map((r) => r.contentHash))).toEqual(new Set([sha(png)]));
    // It was described once: the same version all along.
    expect(proxy.calls.filter((c) => c.method === "files.stat")).toHaveLength(1);
  }, 60_000);

  it("takes text from an older worker as today, with today's note for the binary file and what to do", async () => {
    older.script({ deliver: { picture: picture(1_000), report: "# As text\n" } });
    const s = await step(older);
    await s.prompt();
    expect(await readFile(s.report, "utf8")).toBe("# As text\n");
    expect(s.folder()).toEqual(["report.md"]);
    expect(s.said()).toContain("Build box: artifact picture was not brought back (binary).\n");
    expect(s.said()).toContain("The Orrery on Build box does not send files.");
    expect(s.said()).toContain("turn on `remote-files` there");
    // Nothing the worker does not know was asked of it.
    expect(proxy.calls.some((c) => c.method.startsWith("files."))).toBe(false);
  }, 60_000);

  it("asks for no file and says only what it said before with the flag off here", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    worker.script({ deliver: { picture: picture(1_000), report: "# As text\n" } });
    const s = await step(worker);
    await s.prompt();
    expect(s.folder()).toEqual(["report.md"]);
    expect(s.said()).toMatch(/Build box: artifact picture was not brought back \(binary\)\.\n$/);
    expect(proxy.calls.some((c) => c.method.startsWith("files."))).toBe(false);
  }, 60_000);

  it("names the worker and what to do when its credential may not read the file", async () => {
    worker.script({ deliver: { picture: picture(1_000) } });
    const s = await step(worker);
    proxy.fate = (method) =>
      method === "files.stat" ? { error: { code: "AUTH_FORBIDDEN", message: "principal p_1 lacks x" } } : undefined;
    await s.prompt();
    expect(s.folder()).toEqual([]);
    expect(s.said()).toContain("credential for Build box may not read files there");
    expect(s.said()).toContain("orrery remote enroll build-box --issue");
    expect(s.said()).not.toContain("p_1");
  }, 60_000);

  it("writes no picture where the step takes text", async () => {
    worker.script({ deliver: { picture: picture(1_000) } });
    const s = await step(worker, { pictureType: null });
    await s.prompt();
    expect(s.folder()).toEqual([]);
    expect(s.said()).toContain("It is image/png, a binary file, and this step takes text there.");
    expect(proxy.calls.some((c) => c.method.startsWith("files."))).toBe(false);
  }, 60_000);

  it("stops at once when the step is cancelled, and leaves nothing behind", async () => {
    worker.script({ deliver: { picture: picture(3 * MIB) } });
    const stop = new AbortController();
    const s = await step(worker, { signal: stop.signal });
    proxy.fate = (method, params) => {
      if (method !== "files.read" || params.offset !== MIB) return undefined;
      setTimeout(() => stop.abort(), 50);
      return "hold";
    };
    const began = Date.now();
    await expect(s.prompt()).rejects.toMatchObject({ code: "CANCELLED" });
    expect(Date.now() - began).toBeLessThan(20_000);
    expect(s.folder()).toEqual([]);
    expect(proxy.offsets()).toEqual([0, MIB]);
  }, 60_000);

  it("gives up on a worker that stops answering, and a retry of the step brings the file over", async () => {
    const png = picture(2 * MIB);
    worker.script({ deliver: { picture: png } });
    const s = await step(worker, { fileStallMs: 1_500, callTimeoutMs: 400 });
    proxy.fate = (method, params) => (method === "files.read" && params.offset === MIB ? "hold" : undefined);
    await expect(s.prompt()).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
      message: expect.stringContaining("Build box stopped sending artifact picture"),
    });
    expect(s.folder()).toEqual([]);
    proxy.fate = () => undefined;
    const admitted = proxy.calls.filter((c) => c.method === "runs.admit").length;
    await s.prompt(2);
    expect(sha(await readFile(s.picture))).toBe(sha(png));
    // The finished run's file, not a second run's.
    expect(proxy.calls.filter((c) => c.method === "runs.admit")).toHaveLength(admitted);
  }, 60_000);

  /** A run of a parent whose one step is delegated: its log's updates and its store. */
  async function parentRun(
    to: Worker,
    extra: Partial<OpenDaemonSessionOptions> = {},
    vars: Record<string, string> = {},
    during: () => Promise<void> = () => Promise.resolve(),
  ) {
    const dir = await scratch("parent-store");
    const stores = fileStores(dir);
    const parent = parseWorkflow(`
id: hand-over
name: Hand over
start: s
inputSchema:
  fields:
    token: { type: string, sensitive: true }
nodes:
  s: { type: start }
  hand: { type: agent, agent: { id: remote }, prompt: "make them" }
  e: { type: end }
edges: [{ from: s, to: hand }, { from: hand, to: e }]
`);
    const agents = [{ id: "remote", type: "orrery-daemon", profile: "build-box", workflow: "make-files" }];
    const orchestrator = new Orchestrator({
      stores,
      agents: AgentRegistry.fromConfig(
        parseOrreryConfig({ agents, remotes: [{ id: "build-box", destination: "build.example" }] }),
      ),
      workflows: new WorkflowRegistry().register(parent),
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider(dir),
      sessionFactory: (o) => open(to, { ...extra, agent: o.agent, host: o.host, cwd: o.cwd }),
    });
    const running = orchestrator.startAndRun({ workflowId: "hand-over", vars });
    await during();
    const state = await running;
    const events = await stores.events.read(state.run.id);
    const updates = events.flatMap((e) => (e.type === "agent.update" ? [e.payload.update] : []));
    return {
      status: state.run.status,
      stores,
      media: updates.flatMap((u) => u.media ?? []),
      omitted: updates.flatMap((u) => u.mediaOmitted ?? []),
      log: JSON.stringify(events),
    };
  }

  /** The media the worker's own log names, newest run first. */
  async function workerMedia(): Promise<AgentMedia[]> {
    const { runs } = await call<{ runs: { id: string }[] }>(worker.daemon, "runs.list", {});
    const { events } = await call<{ events: { payload: { update?: { media?: AgentMedia[] } } }[] }>(
      worker.daemon,
      "runs.events",
      { runId: runs[0]!.id, limit: 500 },
    );
    return events.flatMap((e) => e.payload.update?.media ?? []);
  }

  it("copies the pictures of the remote run's agents into the parent's store, under ids of its own", async () => {
    const [one, two] = [picture(MIB + 5, 7), picture(900, 8)];
    worker.script({ images: [one, two] });
    proxy = await proxyTo(worker.daemon.port);
    const { status, stores, media, omitted, log } = await parentRun(worker);
    expect(status).toBe("completed");
    expect(omitted).toEqual([]);
    expect(media.map(({ mediaType, size, contentHash }) => ({ mediaType, size, contentHash }))).toEqual(
      [one, two].map((b) => ({ mediaType: "image/png", size: b.length, contentHash: sha(b) })),
    );
    for (const bytes of [one, two]) expect(sha((await stores.media!.read(sha(bytes)))!)).toBe(sha(bytes));
    const theirs = await workerMedia();
    expect(theirs.map((m) => m.contentHash)).toEqual([sha(one), sha(two)]);
    // The parent's log names nothing of the worker's.
    for (const { id } of theirs) expect(log).not.toContain(id);
  }, 60_000);

  it("leaves out a picture that holds a value the parent run protects", async () => {
    const token = "tok-2543-sentinel-of-the-parent";
    worker.script({ images: [Buffer.concat([picture(900), Buffer.from(token)])] });
    proxy = await proxyTo(worker.daemon.port);
    const { status, stores, media, omitted, log } = await parentRun(worker, {}, { token });
    expect(status).toBe("completed");
    expect(media).toEqual([]);
    expect(omitted).toEqual([
      { reason: "protected", detail: "A picture was left out: it holds a value this run protects." },
    ]);
    expect(await stores.media!.list()).toEqual([]);
    expect(log).not.toContain(token);
  }, 60_000);

  it("ends the step within the bound when pictures do not come, and says they were left out", async () => {
    worker.script({ images: Array.from({ length: 6 }, (_, i) => picture(900, i + 1)) });
    proxy = await proxyTo(worker.daemon.port);
    let asked = 0;
    proxy.fate = (method) => (method === "files.stat" && asked++ > 0 ? "hold" : undefined);
    const began = Date.now();
    // Any one may take a minute; all of them together, once the run has ended, one second.
    const { status, media, omitted, log } = await parentRun(worker, { mediaMs: { item: 60_000, afterEnd: 1_000 } });
    expect(Date.now() - began).toBeLessThan(30_000);
    expect(status).toBe("completed");
    expect(media).toHaveLength(1);
    expect(omitted).toEqual(
      Array.from({ length: 5 }, () => ({
        reason: "notCopied",
        detail: "A picture was left out: it could not be copied from Build box in time or in one piece.",
      })),
    );
    for (const { id } of (await workerMedia()).slice(1)) expect(log).not.toContain(id);
  }, 60_000);

  it("follows the remote run on while a picture is copied, and gives one copy only so long", async () => {
    const until = join(await scratch("until"), "go");
    worker.script({ images: [picture(900)], until });
    proxy = await proxyTo(worker.daemon.port);
    let release = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    proxy.fate = (method) => {
      if (method !== "files.stat") return undefined;
      release();
      return "hold";
    };
    const { status, omitted } = await parentRun(worker, { mediaMs: { item: 500, afterEnd: 60_000 } }, {}, async () => {
      await held;
      const polls = () => proxy.calls.filter((c) => c.method === "runs.events").length;
      const before = polls();
      await expect.poll(polls).toBeGreaterThan(before + 3);
      writeFileSync(until, "");
    });
    expect(status).toBe("completed");
    expect(omitted).toMatchObject([{ reason: "notCopied" }]);
  }, 60_000);

  it("names no picture with the flag off here, as before", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    worker.script({ images: [picture(900)] });
    proxy = await proxyTo(worker.daemon.port);
    const { status, log } = await parentRun(worker);
    expect(status).toBe("completed");
    expect(log).toContain("[image]");
    expect(log).not.toMatch(/"media/);
    expect(proxy.calls.some((c) => c.method.startsWith("files."))).toBe(false);
  }, 60_000);
});
