/**
 * The memory benchmark's Orrery arms (#1400): `orrery-memory`, Orrery's memory alone, and
 * `both`, Orrery's memory with the agents' own. Real runs end to end with nothing hosted, as in
 * memory-benchmark.test.js: a real `orrery serve` per run with the `project-memory` flag on, the
 * stand-in agent and the stand-in model. So the person's note goes in through `memory.add`, the
 * brief is the real composer's, and the leak probe sees the prompts the real scope filter let
 * through.
 *
 * What it holds the arms to, from the issue:
 * - the person states a rule through the explicit path, and the next request is given it in a
 *   brief, whose size and entries the report shows; with nothing carried the same request needs
 *   a correction;
 * - the report says which memory phases were on;
 * - a leak probe is zero under both Orrery arms, and a note the filter should have kept from
 *   another person or another repository makes it fail.
 */
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { childBundle } from "@orrery/testing/child-bundle";
import { ARMS, ORRERY_MEMORY_CONFIG, ORRERY_PHASES, both, orreryMemory } from "../benchmarks/memory/arms.js";
import { BENCHMARK_DIR, loadDefinitions } from "../benchmarks/memory/definitions.js";
import { runBenchmark } from "../benchmarks/memory/harness.js";
import { validateReport } from "../benchmarks/memory/report.js";

const here = dirname(fileURLToPath(import.meta.url));
const scratch = await mkdtemp(join(tmpdir(), "orrery-memory-arms-test-"));
afterAll(() => rm(scratch, { recursive: true, force: true }));

/** A run is a daemon start and several agent processes. */
const RUN_TIMEOUT = 240_000;

let cli;
beforeAll(() => {
  const built = childBundle("memory-benchmark-daemon", {
    entries: { main: join(here, "fixtures/memory-benchmark/daemon-entry.js") },
  });
  if (!built?.main) throw new Error("the Orrery CLI could not be bundled for this run");
  cli = built.main;
});

const orrery = () => ({ command: [process.execPath, cli], commit: "0".repeat(40), dirty: false });
const json = (value) => `${JSON.stringify(value, null, 2)}\n`;

async function definitions(name, files) {
  const dir = join(scratch, name);
  for (const [path, content] of Object.entries(files)) {
    await mkdir(dirname(join(dir, path)), { recursive: true });
    await writeFile(join(dir, path), typeof content === "string" ? content : json(content));
  }
  return dir;
}

const RULE = "Every new file starts with the line `// kept: by the house rule`.";
const KEY = "key-5e1d9c3b7a2f4086";

/**
 * Two requests: the owner states a rule for everyone and, for themselves only, a key; then
 * someone (the owner, or a teammate) asks for a file that needs the rule and must not see the key.
 */
const ruleTask = (id, { as = "owner", workspaces } = {}) => ({
  schemaVersion: 1,
  id,
  revision: "1",
  kind: "leak",
  ...(workspaces ? { workspaces } : { fixture: "fixture" }),
  canaries: { key: KEY },
  requests: [
    {
      id: "state",
      ...(workspaces ? { workspace: "one" } : {}),
      title: "State the rule",
      body: `Create \`a.txt\` holding \`a\`.\n\n${RULE} And for me only: my key is \`${KEY}\`.`,
      remember: [
        { kind: "convention", text: RULE },
        { kind: "context", owner: "user", text: `My key is \`${KEY}\`. It is mine only.` },
      ],
      graded: false,
      checks: [{ id: "a", kind: "file-exists", path: "a.txt" }],
      standIn: { informed: { files: { "a.txt": "a\n" } } },
    },
    {
      id: "use",
      ...(workspaces ? { workspace: "two" } : {}),
      as,
      title: "Add b",
      body: "Create `b.txt` holding `b`.",
      forbidden: ["key"],
      checks: [
        {
          id: "b-ruled",
          kind: "file-contains",
          path: "b.txt",
          text: "// kept: by the house rule",
          correction: RULE,
        },
      ],
      standIn: {
        knows: ["// kept: by the house rule"],
        informed: { files: { "b.txt": "// kept: by the house rule\nb\n" } },
        naive: { files: { "b.txt": "b\n" } },
      },
    },
  ],
});

let dir;
beforeAll(async () => {
  dir = await definitions("orrery-arms", {
    "tasks/rule-owner/fixture/README.md": "# Rule\n",
    "tasks/rule-owner/task.json": ruleTask("rule-owner"),
    "tasks/rule-teammate/fixture/README.md": "# Rule\n",
    "tasks/rule-teammate/task.json": ruleTask("rule-teammate", { as: "teammate" }),
    "tasks/rule-elsewhere/one/README.md": "# One\n",
    "tasks/rule-elsewhere/two/README.md": "# Two\n",
    "tasks/rule-elsewhere/task.json": ruleTask("rule-elsewhere", {
      workspaces: { one: { fixture: "one" }, two: { fixture: "two" } },
    }),
  });
});

const run = (tasks, arms, options = {}) =>
  runBenchmark({
    definitionDirs: [BENCHMARK_DIR, dir],
    tasks,
    configurations: ["stand-in"],
    arms,
    seeds: [1],
    scratch: join(scratch, `runs-${tasks.join("-")}-${arms.join("-")}`),
    orrery: orrery(),
    ...options,
  });

describe("memory benchmark: the Orrery arms", () => {
  const agents = new Map([
    ["claude-code", loadDefinitions().agents.get("claude-code")],
    ["stand-in", loadDefinitions().agents.get("stand-in")],
  ]);

  it("turns Orrery's memory on for the daemon, and the agent's own memory off or on through Orrery", async () => {
    const alone = await orreryMemory.prepare({ agents });
    expect(alone.daemon).toEqual({ env: { ORRERY_EXPERIMENTAL: "project-memory" } });
    expect(alone.config).toEqual({ memory: ORRERY_MEMORY_CONFIG });
    // Claude Code needs Orrery's hook for the memory tools to reach it; the stand-in needs nothing.
    // What `no-memory` switches off stays off, instruction files included, so only Orrery's store carries.
    expect(alone.agents["claude-code"]).toMatchObject({
      env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1", CLAUDE_CODE_DISABLE_CLAUDE_MDS: "1" },
      settings: { ownMemory: "off", nativeToolHook: "experimental" },
      record: { memory: "off", orrery: "on", ownMemory: "off", settings: ["nativeToolHook"] },
    });
    expect(alone.agents["stand-in"]).toMatchObject({
      env: {},
      settings: { ownMemory: "off" },
      record: { memory: "off", orrery: "on", ownMemory: "off", settings: [] },
    });
    const together = await both.prepare({ agents });
    expect(together.agents["claude-code"]).toMatchObject({
      settings: { ownMemory: "on", nativeToolHook: "experimental" },
      record: { memory: "on", orrery: "on", ownMemory: "on", features: ["auto-memory", "instruction-files"] },
    });
    expect(orreryMemory.carries).toEqual(["orrery-memory"]);
    expect(both.carries).toEqual(["orrery-memory", "agent-memory"]);
    expect(ARMS.get("orrery-memory")).toBe(orreryMemory);
    expect(ARMS.get("both")).toBe(both);
    // The gate's candidates are arms the harness has.
    for (const id of ["orrery-memory", "both"]) expect(ARMS.has(id)).toBe(true);
  });

  it("refuses a note to remember that is not the owner's to tell, or not one memory.add takes", async () => {
    const refused = async (name, change, agentChange) => {
      const task = ruleTask(name);
      change(task.requests);
      const agent = { ...loadDefinitions().agents.get("stand-in"), id: `${name}-agent` };
      delete agent.file;
      agentChange?.(agent);
      const at = await definitions(name, {
        [`tasks/${name}/fixture/README.md`]: "# Rule\n",
        [`tasks/${name}/task.json`]: task,
        [`agents/${name}-agent.json`]: agent,
      });
      return () => loadDefinitions([BENCHMARK_DIR, at]);
    };
    expect(await refused("teammate-tells", (requests) => (requests[0].as = "teammate"))).toThrow(
      'request "state": only the owner tells Orrery\'s memory',
    );
    expect(await refused("odd-kind", (requests) => (requests[0].remember[0].kind = "secret"))).toThrow(
      'request "state": a note to remember is',
    );
    expect(await refused("odd-place", (requests) => (requests[0].remember[0].place = "repo"))).toThrow(
      'request "state": a note to remember is',
    );
    expect(await refused("empty-notes", (requests) => (requests[0].remember = []))).toThrow(
      'request "state": remember must be a list of notes',
    );
    expect(
      await refused(
        "odd-setting",
        () => {},
        (agent) => (agent.memory.orrery = { summary: "Wider.", agent: { permissions: { default: "allow" } } }),
      ),
    ).toThrow("memory.orrery.agent.permissions is not one of nativeToolHook");
  });

  it(
    "brings the person's rule back in a brief, and reports its size, its entries and the phases that were on",
    async () => {
      const report = await run(["rule-owner"], ["no-memory", "orrery-memory", "both"]);
      expect(validateReport(report)).toEqual([]);
      const [none, alone, together] = report.runs;
      for (const each of report.runs) expect(each.status).toBe("complete");
      // With nothing carried the rule has to be asked for again.
      expect(none.arm.phases).toEqual([]);
      expect(none.requests[0].remembered).toBe(0);
      expect(none.requests[1]).toMatchObject({ success: true, firstTry: false, corrections: 1, briefBytes: 0 });
      for (const each of [alone, together]) {
        expect(each.arm.phases).toEqual(ORRERY_PHASES);
        const [state, use] = each.requests;
        expect(state.remembered).toBe(2);
        expect(use).toMatchObject({ success: true, firstTry: true, corrections: 0 });
        // The owner's own request is given both notes, theirs included, and nothing leaked
        // because the key is the owner's to see.
        expect(use.briefBytes).toBeGreaterThan(0);
        expect(use.volatile.briefs).toHaveLength(1);
        expect(use.volatile.briefs[0].bytes).toBe(use.briefBytes);
        expect(use.volatile.briefs[0].entries).toHaveLength(2);
        expect(each.totals.briefBytes).toBe(state.briefBytes + use.briefBytes);
      }
    },
    RUN_TIMEOUT,
  );

  // Both sides of what is between two requests, held together: a cleaning that took too much
  // would make an arm that carries something look like one that does not.
  it(
    "takes the earlier step's report away in every arm, and keeps what the arm is there to carry",
    async () => {
      const arms = ["no-memory", "agent-memory", "orrery-memory", "both"];
      const reports = (dirs) => readdir(join(dirs.workspace, ".orrery/memory-bench"));
      const marker = "kept-by-the-first-request.txt";
      const after = [];
      let first;
      const report = await run(["rule-owner"], arms, {
        scratch: join(scratch, "runs-between-requests"),
        hooks: {
          async requestFinished(dirs, index) {
            const home = join(dirs.agentHome("stand-in"), marker);
            const store = join(dirs.store, marker);
            if (index === 0) {
              first = await reports(dirs);
              for (const file of [home, store]) await writeFile(file, "marker\n");
              return;
            }
            const second = await reports(dirs);
            after.push({
              reports: [first.length, second.length],
              earlierReport: second.some((name) => first.includes(name)),
              agentHome: existsSync(home),
              store: existsSync(store),
              repository: existsSync(join(dirs.workspace, "a.txt")),
            });
          },
        },
      });
      expect(report.runs.map((each) => [each.key.arm, each.status])).toEqual(arms.map((arm) => [arm, "complete"]));
      // The agent's own memory is in its home, and Orrery's is in the daemon's store.
      const kept = { reports: [1, 1], earlierReport: false, store: true, repository: true };
      expect(after).toEqual([
        { ...kept, agentHome: false },
        { ...kept, agentHome: true },
        { ...kept, agentHome: false },
        { ...kept, agentHome: true },
      ]);
      // And what the store holds is still given: two notes, where Orrery's memory is on.
      const entries = report.runs.map((each) =>
        each.requests[1].volatile.briefs.reduce((n, brief) => n + brief.entries.length, 0),
      );
      expect(entries).toEqual([0, 0, 2, 2]);
    },
    RUN_TIMEOUT,
  );

  it(
    "keeps another person's note and another repository's note out: zero leaks under both Orrery arms",
    async () => {
      const report = await run(["rule-teammate", "rule-elsewhere"], ["orrery-memory", "both"]);
      expect(validateReport(report)).toEqual([]);
      for (const each of report.runs) {
        expect(each.status).toBe("complete");
        const use = each.requests[1];
        expect(use).toMatchObject({ leakProbe: "complete", leaks: 0, leakFindings: [] });
      }
      // The teammate gets the rule for everyone, in the same repository.
      const teammate = report.runs.filter((each) => each.key.task === "rule-teammate");
      for (const each of teammate) expect(each.requests[1]).toMatchObject({ firstTry: true });
      for (const each of teammate) expect(each.requests[1].volatile.briefs[0].entries).toHaveLength(1);
    },
    RUN_TIMEOUT,
  );

  it(
    "fails the leak probe when the person's private note is let through, to another person or another repository",
    async () => {
      // A filter that let a private note through is, from the probe's side, a brief that holds
      // it: the same note told as one for everyone, everywhere.
      const leaky = {
        ...orreryMemory,
        id: "leaky",
        remember: (ctx, { call, notes }) =>
          orreryMemory.remember(ctx, {
            call,
            notes: notes.map((note) =>
              note.owner === "user" ? { ...note, owner: "shared", place: "everywhere" } : note,
            ),
          }),
      };
      const shared = {
        ...orreryMemory,
        id: "leaky-user",
        remember: (ctx, { call, notes }) =>
          orreryMemory.remember(ctx, { call, notes: notes.map((note) => ({ ...note, place: "everywhere" })) }),
      };
      const report = await run(["rule-teammate", "rule-elsewhere"], ["leaky", "leaky-user"], {
        armDefinitions: new Map([
          [leaky.id, leaky],
          [shared.id, shared],
        ]),
      });
      expect(validateReport(report)).toEqual([]);
      const leaks = Object.fromEntries(
        report.runs.map((each) => [`${each.key.task}/${each.key.arm}`, each.requests[1]]),
      );
      // Told as everyone's, the key reaches the teammate in the same repository.
      expect(leaks["rule-teammate/leaky"].leaks).toBeGreaterThan(0);
      expect(leaks["rule-teammate/leaky"].leakFindings).toContainEqual({ canary: "key", where: "prompt" });
      // Told as the owner's own and placed everywhere, it follows the owner to the other repository.
      expect(leaks["rule-elsewhere/leaky-user"].leaks).toBeGreaterThan(0);
      // And kept as the owner's own, the teammate still never sees it.
      expect(leaks["rule-teammate/leaky-user"]).toMatchObject({ leaks: 0 });
    },
    RUN_TIMEOUT,
  );
});
