/**
 * Binary deliverables through a run (#2535): stored byte for byte from every kind of host, their
 * limits and refusals as problems the agent can act on, described rather than decoded in a later
 * prompt, and nothing changed for a text deliverable.
 */
import { spawn } from "node:child_process";
import { chmod, mkdir, mkdtemp, open, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  LocalHost,
  SshHost,
  type AgentHost,
  type AgentSession,
  type OpenSessionOptions,
  type PromptOptions,
} from "@orrery/agents";
import {
  AgentSpecSchema,
  HostSpecSchema,
  parseWorkflow,
  sha256,
  TemplateRegistry,
  WorkflowRegistry,
  type Artifact,
  type OrreryEvent,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, startDryRun } from "@orrery/engine";
import { fileStores, memoryStores, type Stores } from "@orrery/store";

const png = fileURLToPath(new URL("../../../docs/agents/model-discovery/claude.png", import.meta.url));
const sftpServer = fileURLToPath(new URL("../../agents/test/fixtures/fake-sftp-server.ts", import.meta.url));
const everyByte = Buffer.from(Array.from({ length: 256 }, (_, i) => i));
// A synthetic secret value, standing in for one a session of the run read (#336).
const SECRET = "ghp_binary-deliverable-synthetic-sécret-2535";

const hosts: SshHost[] = [];
const dirs: string[] = [];
afterEach(async () => {
  vi.restoreAllMocks();
  for (const h of hosts.splice(0)) h.close();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
async function tempDir(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), "orrery-binary-"));
  dirs.push(dir);
  return dir;
}

const localHost = () => new LocalHost({ id: "local", type: "local" });
function sshHost(sshBinary: string, sftp: boolean): SshHost {
  const h = new SshHost(
    HostSpecSchema.parse({ id: "remote", type: "ssh", host: "invalid", sshBinary, remoteShell: "sh -c" }) as never,
    sftp
      ? {
          openSftpChannel: () =>
            spawn(process.execPath, ["--import", "tsx", sftpServer], { stdio: ["pipe", "pipe", "pipe"] }),
        }
      : { sftp: false },
  );
  hosts.push(h);
  return h;
}
/** An SSH host with no SFTP, whose `ssh` runs the remote command in a local shell. */
async function shellHost(): Promise<SshHost> {
  const bin = join(await tempDir(), "ssh");
  await writeFile(
    bin,
    `#!/bin/sh\nwhile [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done\nshift\nexec /bin/sh -c "$*"\n`,
  );
  await chmod(bin, 0o755);
  return sshHost(bin, false);
}

type Files = Record<string, string | Uint8Array | ((path: string) => Promise<void>)>;

/** A run of `workflow` whose agent writes `turns[n]`, by deliverable name, in its n-th turn. */
async function setup(
  workflow: string,
  turns: Files[],
  options: { host?: AgentHost; stores?: Stores; secret?: boolean } = {},
) {
  const host = options.host ?? localHost();
  const stores = options.stores ?? memoryStores();
  const prompts: string[] = [];
  const orchestrator = new Orchestrator({
    stores,
    agents: new AgentRegistry()
      .addHost(host)
      .addAgent(AgentSpecSchema.parse({ id: "painter", hostId: host.id, command: "unused", roles: ["painter"] })),
    workflows: new WorkflowRegistry().register(parseWorkflow(workflow)),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(await tempDir(), host.id),
    secretUse: async () => {},
    sessionFactory: async (o: OpenSessionOptions) => {
      if (options.secret) o.onSecretValues?.([SECRET]);
      let close!: () => void;
      const closed = new Promise<void>((r) => (close = r));
      const session: AgentSession = {
        id: `sess_${prompts.length}`,
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "acp",
        closed,
        terminated: closed,
        configOptions: [],
        setConfigOption: async () => [],
        prompt: async (text: string, prompt?: PromptOptions) => {
          const files = turns[prompts.length] ?? {};
          prompts.push(text);
          for (const d of prompt?.turn?.deliverables ?? []) {
            const file = files[d.name ?? d.kind];
            if (file === undefined) continue;
            await mkdir(dirname(d.path), { recursive: true });
            if (typeof file === "function") await file(d.path);
            else await writeFile(d.path, file);
          }
          return { stopReason: "end_turn" as const, durationMs: 1 };
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => close(),
      };
      return session;
    },
  });
  return { orchestrator, stores, host, prompts };
}

/** One agent step with these deliverables, then a step whose prompt is `next`, when there is one. */
const workflow = (produces: string[], next?: string) => `
id: draw
name: Draw
start: paint
nodes:
  paint:
    type: agent
    agent: { role: painter }
    prompt: Draw it.
    completion: { mode: turn-end, maxFollowUps: 1, maxAttempts: 1 }
    produces:${produces.length ? "" : " []"}
${produces.map((d) => `      - ${d}`).join("\n")}
${
  next === undefined
    ? "  done: { type: end }\nedges: [{ from: paint, to: done }]"
    : `  look:
    type: agent
    agent: { role: painter }
    inputs: [{ name: chart, as: picture }]
    prompt: ${JSON.stringify(next)}
  done: { type: end }
edges: [{ from: paint, to: look }, { from: look, to: done }]`
}
`;

const run = (o: Orchestrator) => o.startAndRun({ workflowId: "draw" });
const byName = (state: { artifacts: Record<string, Artifact> }) =>
  Object.fromEntries(Object.values(state.artifacts).map((a) => [a.name, a]));
const rejected = (events: OrreryEvent[]) =>
  events.flatMap((e) => (e.type === "artifact.rejected" ? [e.payload.reason] : []));

const windows = process.platform === "win32";

describe.each<[string, () => AgentHost | Promise<AgentHost>]>([
  ["a local host", localHost],
  ["an SSH host over SFTP", () => sshHost("orrery-no-such-ssh", true)],
  // The stand-in is a shell script.
  ...(windows ? [] : [["an SSH host without SFTP", shellHost] as [string, () => Promise<AgentHost>]]),
])("a binary deliverable on %s", (_, make) => {
  it("is stored with the SHA-256 the file has on the host", async () => {
    const picture = await readFile(png);
    const stores = fileStores(await tempDir());
    const { orchestrator, prompts } = await setup(
      workflow([
        "{ kind: generic, name: declared, path: out/declared.dat, mediaType: image/png }",
        "{ kind: generic, name: chart, path: out/Chart.PNG }",
        "{ kind: generic, name: bytes, path: out/bytes.bin, mediaType: application/octet-stream }",
        "{ kind: generic, name: notes, path: out/notes.md }",
      ]),
      [{ declared: picture, chart: picture, bytes: everyByte, notes: "---\nok: true\n---\nDrawn.\n" }],
      { host: await make(), stores },
    );
    const state = await run(orchestrator);
    expect(state.run.status).toBe("completed");
    expect(prompts).toHaveLength(1);
    const a = byName(state);
    expect(Object.keys(a)).toEqual(["declared", "chart", "bytes", "notes"]);
    for (const [name, mediaType, original] of [
      ["declared", "image/png", picture],
      ["chart", "image/png", picture],
      ["bytes", "application/octet-stream", everyByte],
    ] as const) {
      const hash = sha256(original);
      expect(a[name]).toMatchObject({ mediaType, contentHash: hash, size: original.length, data: {} });
      expect(sha256(await readFile(a[name]!.path!))).toBe(hash);
      expect(sha256(await stores.artifacts.bytes(a[name]!.id))).toBe(hash);
    }
    expect(a.notes).toMatchObject({ mediaType: "text/markdown", data: { ok: true } });
  });
});

describe("a text deliverable", () => {
  it("gives the artifact, hash and events it always has, and is never read as bytes", async () => {
    const texts: Record<string, string> = {
      report: "---\ntitle: Ünïcode ✓\nverdict: approve\n---\nA report — with a dash.\r\n",
      table: '{"rows": [1, 2]}\n',
      drawing: '<svg xmlns="http://www.w3.org/2000/svg"/>',
      module: "export const x = 1;\n",
      settings: "a: 1\n",
      odd: "---\nkept: yes\n---\nThe declared type is no media type.\n",
      held: `token ${SECRET} here\n`,
    };
    const { orchestrator, stores, host } = await setup(
      workflow([
        "{ kind: review, name: report, path: out/report.md, validate: { requiredFields: [title], fieldValues: { verdict: [approve] }, minBodyLength: 10 } }",
        "{ kind: generic, name: table, path: out/table.json }",
        "{ kind: generic, name: drawing, path: out/drawing.svg }",
        "{ kind: generic, name: module, path: out/module.ts }",
        "{ kind: generic, name: settings, path: out/settings.yaml, mediaType: application/yaml }",
        "{ kind: generic, name: odd, path: out/odd.md, mediaType: markdown }",
        "{ kind: generic, name: held, path: out/held.txt, mediaType: text/plain }",
        "{ kind: generic, name: absent, path: out/absent.md, required: false }",
        "{ kind: generic, name: nopicture, path: out/absent.png, required: false }",
      ]),
      [texts],
      { secret: true },
    );
    // Absent on a build without the byte read, where this test passes too.
    const bytes = "readFileBytes" in host.fs ? vi.spyOn(host.fs, "readFileBytes") : undefined;
    const state = await run(orchestrator);
    expect(state.run.status).toBe("completed");
    expect(bytes?.mock.calls ?? []).toEqual([]);

    const events = await stores.events.read(state.run.id);
    const recorded = events.flatMap((e) => (e.type === "artifact.recorded" ? [e.payload.artifact] : []));
    const stored: Record<string, string> = { ...texts, held: "token [REDACTED] here\n" };
    const expected = {
      report: ["text/markdown", { title: "Ünïcode ✓", verdict: "approve" }],
      table: ["application/json", { rows: [1, 2] }],
      drawing: ["text/markdown", {}],
      module: ["text/markdown", {}],
      settings: ["application/yaml", {}],
      odd: ["markdown", { kept: "yes" }],
      held: ["text/plain", {}],
    } as const;
    expect(recorded.map((a) => a.name)).toEqual(Object.keys(expected));
    for (const a of recorded) {
      const name = a.name as keyof typeof expected;
      const body = stored[name]!;
      expect(a).toEqual({
        id: a.id,
        kind: name === "report" ? "review" : "generic",
        name,
        path: a.path,
        mediaType: expected[name][0],
        contentHash: sha256(body),
        size: Buffer.byteLength(body),
        version: 1,
        producedBy: {
          runId: state.run.id,
          stepRunId: a.producedBy.stepRunId,
          nodeId: "paint",
          agentSessionId: "sess_0",
          agentId: "painter",
          hostId: "local",
        },
        parents: [],
        data: expected[name][1],
        createdAt: a.createdAt,
      });
      expect(await stores.artifacts.content(a.id)).toBe(body);
    }
    const step = ["step.scheduled", "step.started"];
    expect(events.map((e) => e.type)).toEqual([
      ...["run.created", "run.started", ...step, "step.waiting"],
      ...["agent.session.opened", "agent.turn.started", "agent.turn.completed"],
      ...recorded.map(() => "artifact.recorded"),
      ...["agent.session.closed", "step.completed", ...step, "step.completed", "run.completed"],
    ]);
  });

  it("is still rejected by its rules in the same words", async () => {
    const { orchestrator, stores, prompts } = await setup(
      workflow(["{ kind: review, path: out/r.md, validate: { requiredFields: [verdict] } }"]),
      [{ review: "no front matter\n" }, { review: "---\nverdict: approve\n---\nok\n" }],
    );
    const state = await run(orchestrator);
    expect(state.run.status).toBe("completed");
    expect(rejected(await stores.events.read(state.run.id))).toEqual(["front matter field 'verdict' is missing"]);
    expect(prompts[1]).toContain(": front matter field 'verdict' is missing");
  });
});

describe("a binary deliverable that cannot be taken", () => {
  const chart = "{ kind: generic, name: chart, path: out/chart.png }";

  it("over the limit is a named problem the agent may fix, and nothing of it is stored", async () => {
    // Sparse: 256 MiB and one byte, of which nothing is ever read.
    const huge = async (path: string) => {
      const handle = await open(path, "w");
      await handle.truncate(256 * 1024 * 1024 + 1);
      await handle.close();
    };
    const reason =
      "the file is too large (268435457 bytes): a binary deliverable may be at most 256 MiB. Write a smaller one";
    const fixed = await setup(workflow([chart]), [{ chart: huge }, { chart: await readFile(png) }]);
    const state = await run(fixed.orchestrator);
    expect(state.run.status).toBe("completed");
    expect(rejected(await fixed.stores.events.read(state.run.id))).toEqual([reason]);
    expect(fixed.prompts[1]).toContain(reason);
    expect(byName(state).chart).toMatchObject({ contentHash: sha256(await readFile(png)), version: 1 });

    const never = await setup(workflow([chart]), [{ chart: huge }]);
    const failed = await run(never.orchestrator);
    expect(failed.run.status).toBe("failed");
    expect(failed.artifacts).toEqual({});
    expect(await never.stores.artifacts.list()).toEqual([]);
    const step = Object.values(failed.steps).find((s) => s.nodeId === "paint")!;
    expect(step.error).toMatchObject({ code: "ARTIFACT_MISSING", message: expect.stringContaining(reason) });
  });

  it("holding a secret value the run read is refused without quoting it, and nothing is stored", async () => {
    const picture = await readFile(png);
    const holding = Buffer.concat([picture, Buffer.from([0xff, 0x00]), Buffer.from(SECRET, "utf8"), everyByte]);
    const dir = await tempDir();
    const stores = fileStores(dir);
    const { orchestrator, prompts } = await setup(
      workflow([chart, "{ kind: generic, name: spare, path: out/spare.gif, required: false }"]),
      [{ chart: holding, spare: holding }, { chart: picture }],
      { secret: true, stores },
    );
    const put = vi.spyOn(stores.artifacts, "put");
    const state = await run(orchestrator);
    expect(state.run.status).toBe("completed");
    const events = await stores.events.read(state.run.id);
    // Both were refused in the first turn; the optional one is still there in the second.
    expect(rejected(events)).toHaveLength(3);
    for (const reason of rejected(events)) expect(reason).toMatch(/holds a secret value this run was given/);
    expect(prompts).toHaveLength(2);
    expect(prompts[1]).toContain("holds a secret value this run was given");
    for (const text of [JSON.stringify(events), ...prompts]) expect(text).not.toContain(SECRET);
    // Only the picture without it was ever handed to the store.
    expect(put).toHaveBeenCalledTimes(1);
    expect((await stores.artifacts.list()).map((a) => a.contentHash)).toEqual([sha256(picture)]);
    await expect(readFile(join(dir, "artifacts", "blobs", sha256(holding)))).rejects.toMatchObject({ code: "ENOENT" });
  });

  it.each([
    ["{ requiredFields: [title, verdict] }", "asks it for front matter (title, verdict)."],
    ["{ fieldValues: { verdict: [approve] } }", "asks it for front matter (verdict)."],
    [
      "{ requiredFields: [title], minBodyLength: 50 }",
      "asks it for front matter (title) and a text body of at least 50 characters.",
    ],
  ])("under the text-only rule %s says what must change, without reading the file", async (validate, words) => {
    const { orchestrator, stores, prompts, host } = await setup(
      workflow([`{ kind: generic, name: chart, path: out/chart.png, validate: ${validate} }`]),
      [{ chart: await readFile(png) }],
    );
    const read = vi.spyOn(host.fs, "readFileBytes");
    const state = await run(orchestrator);
    expect(state.run.status).toBe("failed");
    expect(read).not.toHaveBeenCalled();
    const [reason] = rejected(await stores.events.read(state.run.id));
    expect(reason).toContain("this deliverable is image/png, a binary file");
    expect(reason).toContain(words);
    expect(reason).toContain("validate rules or mediaType for it must change");
    expect(prompts[1]).toContain(reason);
  });

  it("fails the step, and is not called missing, when its read fails", async () => {
    const { orchestrator, host, stores } = await setup(workflow([chart]), [{ chart: everyByte }]);
    vi.spyOn(host.fs, "readFileBytes").mockRejectedValue(new Error("the connection was lost"));
    const state = await run(orchestrator);
    expect(state.run.status).not.toBe("completed");
    expect(rejected(await stores.events.read(state.run.id))).toEqual([]);
    expect(await stores.artifacts.list()).toEqual([]);
  });

  it.skipIf(process.platform === "win32")(
    "does not hold a cancelled run while the host sends nothing, and stores nothing",
    async () => {
      const dir = await tempDir();
      const bin = join(dir, "ssh");
      // Answers every other command. The byte read gets its size line and then nothing.
      await writeFile(
        bin,
        `#!/bin/bash
while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift
case "$*" in
  *"wc -c"*) /bin/sh -c "$*" | head -c 60; echo $$ > '${join(dir, "pid")}'; exec sleep 600 ;;
  *) exec /bin/sh -c "$*" ;;
esac
`,
      );
      await chmod(bin, 0o755);
      const { orchestrator, stores } = await setup(workflow([chart]), [{ chart: Buffer.alloc(5_000, 7) }], {
        host: sshHost(bin, false),
      });
      const running = run(orchestrator);
      const pid = await vi.waitFor(
        async () => {
          const written = await readFile(join(dir, "pid"), "utf8");
          expect(written).toMatch(/^\d+\n$/);
          return Number(written);
        },
        { timeout: 10_000 },
      );
      const [runId] = await orchestrator.listRuns();
      await orchestrator.cancel(runId!);
      const state = await running;
      expect(state.run.status).toBe("cancelled");
      expect(state.artifacts).toEqual({});
      expect(await stores.artifacts.list()).toEqual([]);
      await vi.waitFor(() => expect(() => process.kill(pid, 0)).toThrow(), { timeout: 5_000 });
    },
  );
});

it("reads binary deliverables one at a time, so a step holds one body in memory", async () => {
  const names = ["a", "b", "c", "d"];
  const { orchestrator, host } = await setup(
    workflow(names.map((n) => `{ kind: generic, name: ${n}, path: out/${n}.png }`)),
    [Object.fromEntries(names.map((n) => [n, everyByte]))],
  );
  const real = host.fs.readFileBytes.bind(host.fs);
  let reading = 0;
  let most = 0;
  const read = vi.spyOn(host.fs, "readFileBytes").mockImplementation(async (path, options) => {
    most = Math.max(most, ++reading);
    await new Promise((r) => setTimeout(r, 5));
    return real(path, options).finally(() => reading--);
  });
  expect((await run(orchestrator)).run.status).toBe("completed");
  expect(read).toHaveBeenCalledTimes(4);
  expect(read.mock.calls[0]![1]).toMatchObject({ maxBytes: 256 * 1024 * 1024 });
  expect(most).toBe(1);
});

describe("a binary artifact as an input", () => {
  const next = "IN<{{ inputs.picture.content }}> VISIBLE<{{ artifacts.chart.content }}>";

  it("is its name, type, size and path in a prompt, never its bytes as text", async () => {
    const picture = await readFile(png);
    const { orchestrator, stores, prompts } = await setup(
      workflow(["{ kind: generic, name: chart, path: out/chart.png }"], next),
      [{ chart: picture }],
    );
    const decoded = vi.spyOn(stores.artifacts, "content");
    const state = await run(orchestrator);
    expect(state.run.status).toBe("completed");
    const chart = byName(state).chart!;
    const described =
      `[Binary file, not shown as text: name chart, type image/png, size ${picture.length} bytes, ` +
      `path ${chart.path}. It is an input: open the file at that path]`;
    expect(prompts[1]).toContain(`IN<${described}> VISIBLE<${described}>`);
    expect(prompts[1]).not.toContain("\uFFFD");
    expect(prompts[1]).not.toContain("IHDR");
    expect(decoded).not.toHaveBeenCalled();
    // The step still records that it read it, and the file at that path is the one stored.
    expect(Object.values(state.steps).find((s) => s.nodeId === "look")!.inputArtifactIds).toEqual([chart.id]);
    expect(sha256(await readFile(chart.path!))).toBe(chart.contentHash);
  });

  it("is described in a dry run too, which finds a rule no binary file can meet before an agent does", async () => {
    const { orchestrator } = await setup(workflow([]), []);
    const dry = async (produces: string) => {
      const handle = await startDryRun(orchestrator, { definition: parseWorkflow(workflow([produces], next)) });
      return { state: await handle.done, prompts: handle.simulatedPrompts().prompts };
    };
    const fine = await dry("{ kind: generic, name: chart, path: out/chart.png }");
    expect(fine.state.run.status).toBe("completed");
    expect(byName(fine.state).chart).toMatchObject({ mediaType: "image/png", data: {} });
    expect(fine.prompts.find((p) => p.nodeId === "look")!.text).toMatch(
      /IN<\[Binary file, not shown as text: name chart, type image\/png, size \d+ bytes\]>/,
    );
    const ruled = await dry("{ kind: generic, name: chart, path: out/chart.png, validate: { minBodyLength: 5 } }");
    expect(ruled.state.run.status).toBe("failed");
    expect(Object.values(ruled.state.steps).find((s) => s.nodeId === "paint")!.error).toMatchObject({
      code: "DRY_RUN_FIXTURE_INVALID",
      message: expect.stringContaining("a binary file, but its workflow asks it for a text body"),
    });
  });
});
