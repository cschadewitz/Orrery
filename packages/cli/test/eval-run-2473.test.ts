/** `orrery eval run|show|resume|cancel|grade|case` (#2473) over real runs: what they ask, print and exit with. */
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { parseEvalSuite, type EvalReport } from "@orrery/core";
import { fileStores, JsonlExperimentJournal } from "@orrery/store";
import { scriptedAgentSpec, type PlaybookInput } from "@orrery/testing";
import { CREDENTIALS_FILE, CredentialStore, LOCAL_TOKEN_FILE, PRESETS } from "@orrery/daemon";
import { evalGate } from "../src/commands/eval-report.js";
import type { EvalRunDeps } from "../src/commands/eval-run.js";
import { evalCommand } from "../src/commands/eval.js";
import { osUserPrincipalId } from "../src/local-secret-use.js";

let dir: string;
const put = (file: string, text: string) => writeFile(join(dir, file), text, "utf8");

/** A gate the suite answers: a trial that needs no agent. */
const GATED = `id: gated
name: Gated
version: "1"
start: begin
nodes:
  begin: { type: start }
  ok: { type: gate, question: Go on?, options: [go, halt] }
  done: { type: end }
  no: { type: end, outcome: failure }
edges:
  - { from: begin, to: ok }
  - { from: ok, to: done, when: "choice == 'go'" }
  - { from: ok, to: no, when: "choice == 'halt'" }
`;
const WRITES = `id: writes
name: Writes
version: "1"
start: begin
nodes:
  begin: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: Write the note.
    completion: { maxAttempts: 1 }
    produces: [{ kind: note, path: .orrery/note.md }]
  done: { type: end }
edges:
  - { from: begin, to: build }
  - { from: build, to: done }
`;
const suite = (id: string, rest: string) => `id: ${id}
target: { workflow: gated }
cases: [{ id: one }]
repeats: 2
workspace: shared
graders: [{ id: ended, type: outcome }]
${rest}`;
const TWO = "variants: [{ id: old }, { id: new }]\n";

async function configure(first: PlaybookInput, workspace: object = { provider: "local" }) {
  const agent = (id: string, playbookJson: PlaybookInput, defaultModel?: string) => ({
    ...scriptedAgentSpec({ playbookJson, stateFile: join(dir, `${id}.json`), promptLog: join(dir, `${id}.log`) }),
    id,
    ...(defaultModel ? { defaultModel } : {}),
  });
  await put(
    "orrery.config.yaml",
    JSON.stringify({
      version: 1,
      workflows: ["gated.yaml", "writes.yaml"],
      templates: ["prompt.md"],
      workspace,
      hosts: [{ id: "local", type: "local" }],
      agents: [
        agent("first", first),
        agent("second", { kinds: { note: [{ body: "poor note" }] } }),
        agent("critic", {}, "strict-1"),
      ],
      roles: { builder: "first", reviewer: "critic" },
    }),
  );
}

beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "evals");
  dir = await mkdtemp(join(tmpdir(), "orrery-eval-run-"));
  await mkdir(join(dir, "evals"));
  await put("gated.yaml", GATED);
  await put("writes.yaml", WRITES);
  await put("prompt.md", "---\nid: ask\nproduces: note\n---\nWrite a note about {{ vars.topic }}.\n");
  await configure({ kinds: { note: [{ body: "good note" }] } });
  await put("evals/passes.yaml", suite("passes", "answers: { ok: go }\n"));
  await put("evals/fails.yaml", suite("fails", "answers: { ok: halt }\n"));
  await put("evals/asks.yaml", suite("asks", ""));
  await put("evals/pair.yaml", suite("pair", `${TWO}answers: { ok: go }\n`));
  const judged = suite("judged", "")
    .replace("workflow: gated", "workflow: writes")
    .replace(
      "graders: [",
      "graders: [{ id: opinion, type: judge, agent: { role: reviewer }, rubric: Is it good?, artifacts: [note] }, ",
    );
  await put("evals/judged.yaml", judged);
  // The same, of a prompt template alone.
  await put(
    "evals/prompt.yaml",
    judged
      .replace("id: judged", "id: prompt")
      .replace("{ workflow: writes }", "{ template: ask, agent: { role: builder } }")
      .replace("{ id: one }", "{ id: one, vars: { topic: rain } }"),
  );
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

type Flags = Record<string, string | boolean>;
async function run(
  positionals: string[],
  flags: Flags = { yes: true },
  deps: EvalRunDeps = { confirm: null },
  seen?: (line: string) => void,
) {
  const out: string[] = [];
  const err: string[] = [];
  const code = await evalCommand(
    {
      cwd: dir,
      flags,
      positionals,
      out: (l) => out.push(l),
      err: (l) => {
        err.push(l);
        seen?.(l);
      },
    },
    deps,
  );
  return { code, text: out.join("\n"), err: err.join("\n") };
}
const journal = () => new JsonlExperimentJournal(join(dir, ".orrery"));
const experiments = () => journal().list();
async function journalFile(id: string) {
  const files = await readdir(join(dir, ".orrery"), { recursive: true });
  return join(
    dir,
    ".orrery",
    files.find((f) => f.includes(id) && f.endsWith(".jsonl"))!,
  );
}
async function startedBySomebodyElse(id: string) {
  const file = await journalFile(id);
  await writeFile(file, (await readFile(file, "utf8")).replace(/os-user-\w+/, "somebody"));
}

/** Gives the person here a credential with this preset, in place of any they had. */
async function credential(preset: "client" | "viewer", workflows?: string[]) {
  const store = new CredentialStore({ file: join(dir, "auth", CREDENTIALS_FILE) });
  for (const { id } of store.list()) await store.revoke(id);
  const { token } = await store.issue({
    principal: osUserPrincipalId(),
    ...(workflows
      ? { permissions: PRESETS[preset].permissions, scope: { workflows, runs: "owned" as const } }
      : { preset }),
  });
  await mkdir(join(dir, "auth"), { recursive: true });
  await writeFile(join(dir, "auth", LOCAL_TOKEN_FILE), token, { mode: 0o600 });
}

/** A judge that passes everything, and what reached it. `ready` runs before it sends, `answered` after. */
function judge(ready = async () => {}, answered = async () => {}) {
  const sent: string[] = [];
  const ask: NonNullable<EvalRunDeps["judge"]> =
    () =>
    async (_agent, question, { beforeSend }) => {
      await ready();
      await beforeSend!();
      sent.push(question.text);
      await answered();
      const usage = { turns: 1, costs: [], costComplete: false };
      return { agentId: "critic", text: JSON.stringify({ reason: "Good.", verdict: "pass", score: null }), usage };
    };
  return { ask, sent };
}

describe.each(["judged", "prompt"])("losing the permission to start runs, in suite %s", (name) => {
  const yes = async () => true;
  const reduce = async () => {
    await credential("viewer");
    return true;
  };
  // What a command says once the credential it began with is gone.
  const forbidden = { message: "local client authority is unavailable" };
  const rounds = async (id: string) => (await journal().state(id))!.trials.map((t) => t.round);

  it("while the question stands there starts no experiment and grades nothing", async () => {
    await credential("client");
    const { ask, sent } = judge();
    await expect(run(["run", name], {}, { confirm: reduce, judge: ask })).rejects.toMatchObject(forbidden);
    expect(await experiments()).toEqual([]);

    await credential("client");
    expect((await run(["run", name], {}, { confirm: yes, judge: ask })).code).toBe(0);
    expect(sent).toHaveLength(2);
    const [id] = await experiments();
    const before = await journal().read(id!);
    await expect(run(["grade", id!], {}, { confirm: reduce, judge: ask })).rejects.toMatchObject(forbidden);
    expect(sent).toHaveLength(2);
    expect(await journal().read(id!)).toEqual(before);
  });

  it("just before a judge is sent anything keeps it from being sent, in run, resume and grade", async () => {
    await credential("client");
    const refused = judge(() => credential("viewer"));
    await expect(run(["run", name], { yes: true }, { judge: refused.ask })).rejects.toMatchObject(forbidden);
    const [id] = await experiments();
    expect(await rounds(id!)).toEqual([0, 0]);
    expect((await journal().state(id!))!.ended).toBeUndefined();

    await credential("client");
    await expect(run(["resume", id!], {}, { judge: refused.ask })).rejects.toMatchObject(forbidden);
    expect(refused.sent).toEqual([]);

    await credential("client");
    const open = judge();
    expect((await run(["resume", id!], {}, { judge: open.ask })).code).toBe(0);
    expect(await rounds(id!)).toEqual([1, 1]);
    await expect(run(["grade", id!], { yes: true }, { judge: refused.ask })).rejects.toMatchObject(forbidden);
    expect(refused.sent).toEqual([]);
    expect(await rounds(id!)).toEqual([1, 1]);
  });

  it("between two trials starts no more of them, and still allows a cancel", async () => {
    await credential("client");
    const { ask, sent } = judge(undefined, () => credential("viewer"));
    await expect(run(["run", name], { yes: true }, { judge: ask })).rejects.toMatchObject(forbidden);
    expect(sent).toHaveLength(1);
    const [id] = await experiments();
    // The answer that was paid for is kept.
    expect(await rounds(id!)).toEqual([1, 0]);
    expect((await journal().state(id!))!.trials.map((t) => t.attempt)).toEqual([1, 0]);
    expect((await run(["cancel", id!], {})).code).toBe(0);
    expect((await journal().state(id!))!.ended?.outcome).toBe("cancelled");
  });

  it("between two trials graded again asks about no more of them", async () => {
    await credential("client");
    await run(["run", name], { yes: true }, { judge: judge().ask });
    const [id] = await experiments();
    const { ask, sent } = judge(undefined, () => credential("viewer"));
    await expect(run(["grade", id!], { yes: true }, { judge: ask })).rejects.toMatchObject(forbidden);
    expect(sent).toHaveLength(1);
    expect(await rounds(id!)).toEqual([2, 1]);
  });
});

describe("orrery eval run", () => {
  it("says how many trials there are and asks, and starts none on a no", async () => {
    const asked: string[] = [];
    const confirm = async (question: string) => {
      asked.push(question);
      return false;
    };
    const { code, text, err } = await run(["run", "judged"], {}, { confirm });
    expect(code).toBe(1);
    expect(asked).toEqual(["Start 1 case x 1 variant x 2 repeats = 2 trials?"]);
    // The judge as the engine pinned it, model included, and what it is sent, before the question.
    expect(err).toMatch(/opinion.*critic.*strict-1.*note/s);
    expect(err).toContain("may be charged and made again, so the reported cost is not a cap on the bill");
    expect(text).toBe("");
    expect(await experiments()).toEqual([]);
  });

  it("needs --yes without a terminal, and refuses before recording anything", async () => {
    await expect(run(["run", "passes"], {})).rejects.toThrow("--yes");
    expect(await experiments()).toEqual([]);
  });

  it("runs what a person agreed to, and prints a Markdown report", async () => {
    const { code, text, err } = await run(["run", "pair"], {}, { confirm: async () => true });
    expect(code).toBe(0);
    expect(text).toMatch(/^# Eval: pair$/m);
    expect(text).toMatch(/\| old \(baseline\) +\| 100% /);
    expect(text).toMatch(/\| one +\| 2\/2 +\| 2\/2 +\|/);
    expect(text).toContain("shared one workspace");
    const [id] = await experiments();
    expect(err).toContain(`experiment ${id}`);
    expect(err).toContain("[4/4]");
  });

  it("prints only JSON on stdout with --json", async () => {
    const { code, text } = await run(["run", "passes"], { yes: true, json: true });
    expect(code).toBe(0);
    expect(JSON.parse(text)).toMatchObject({
      experimentId: (await experiments())[0],
      ended: { outcome: "completed" },
      gate: { outcome: "met" },
      report: { complete: true },
      trials: [{ status: "finished" }, { status: "finished" }],
    });
  });

  it("exits by what the options ask for", async () => {
    const rate = { yes: true, "min-pass-rate": "0.8" };
    expect((await run(["run", "passes"], rate)).code).toBe(0);
    const failed = await run(["run", "fails"], rate);
    expect(failed.code).toBe(2);
    expect(failed.text).toContain("baseline passed 0%");
    // Nobody answers the gate, so every trial needs a person and could have gone either way.
    const asks = await run(["run", "asks"], rate);
    expect(asks.code).toBe(4);
    expect(asks.text).toMatch(/needs a person \(run `run_/);
    expect((await run(["run", "pair"], { yes: true, "not-worse": true })).code).toBe(4);
    // Without the options, trials that failed are a finished experiment like any other.
    expect((await run(["run", "fails"])).code).toBe(0);
  });

  it("exits 5 when cancelled part way", async () => {
    const signals = { cancel: AbortSignal.abort(), stop: new AbortController().signal };
    const { code, text } = await run(["run", "passes"], { yes: true }, { signals });
    expect(code).toBe(5);
    expect(text).toContain("Incomplete");
  });

  it("exits 1 for a suite that is not valid here, and starts none of it", async () => {
    await put("evals/passes.yaml", suite("passes", "").replace("gated", "missing"));
    const { code, text } = await run(["run", "passes"]);
    expect(code).toBe(1);
    expect(text).toContain("FAIL passes");
    await put("evals/passes.yaml", "id: passes\n");
    expect((await run(["run", "evals/passes.yaml"])).code).toBe(1);
    expect(await experiments()).toEqual([]);
  });

  it.each(["judged", "prompt"])("asks nobody who may not start runs here, nor grades or resumes %s", async (name) => {
    await run(["run", name]);
    const [id] = await experiments();
    // The same person as started it, whose credential no longer allows starting runs.
    await credential("viewer");
    const confirm = vi.fn(async () => true);
    for (const args of [
      ["run", name],
      ["grade", id!],
      ["resume", id!],
    ])
      await expect(run(args, {}, { confirm }), args[0]).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    expect(confirm).not.toHaveBeenCalled();
    expect(await experiments()).toEqual([id]);
    expect((await journal().state(id!))!.trials.map((t) => t.round)).toEqual([1, 1]);
  });

  it("refuses an experiment that names no workflow, whose authority nobody could check", async () => {
    const { ask, sent } = judge();
    await run(["run", "judged"], { yes: true }, { judge: ask });
    const [id] = await experiments();
    expect(sent).toHaveLength(2);
    const file = await journalFile(id!);
    const [created, ...rest] = (await readFile(file, "utf8")).split("\n");
    const event = JSON.parse(created!);
    event.pins.workflows = {};
    const confirm = vi.fn(async () => true);
    const deps = { confirm, judge: ask };
    const refused = "does not say which workflows";

    await writeFile(file, [JSON.stringify(event), ...rest].join("\n"));
    const graded = await journal().read(id!);
    for (const flags of [{}, { yes: true }] as Flags[])
      await expect(run(["grade", id!], flags, deps)).rejects.toThrow(refused);
    expect(await journal().read(id!)).toEqual(graded);

    // And one that has not begun.
    await writeFile(file, `${JSON.stringify(event)}\n`);
    await expect(run(["resume", id!], {}, deps)).rejects.toThrow(refused);
    expect(await journal().read(id!)).toHaveLength(1);
    expect(confirm).not.toHaveBeenCalled();
    expect(sent).toHaveLength(2);
  });

  it("holds a credential limited to named workflows to them, which a prompt template's are not", async () => {
    await credential("client", ["writes"]);
    const deps = { confirm: vi.fn(async () => true), judge: judge().ask };
    await expect(run(["run", "prompt"], {}, deps)).rejects.toThrow("not registered");
    await expect(run(["run", "passes"], {}, deps)).rejects.toThrow("not registered");
    expect(deps.confirm).not.toHaveBeenCalled();
    expect(await experiments()).toEqual([]);
    expect((await run(["run", "judged"], {}, deps)).code).toBe(0);
  });

  it("runs a prompt template with no workflow of its own, and makes a case of its run", async () => {
    const { ask, sent } = judge();
    const { code, text, err } = await run(["run", "prompt"], {}, { confirm: async () => true, judge: ask });
    expect(code, text).toBe(0);
    expect(err).toContain("ask");
    expect(text).toMatch(/\| 100% /);
    expect(sent).toHaveLength(2);
    const { trials } = (await journal().state((await experiments())[0]!))!;
    const made = JSON.parse((await run(["case", trials[0]!.runId!], { json: true })).text);
    expect(made.case.vars).toEqual({ topic: "rain" });
  });

  it("refuses options it cannot judge before anything is spent", async () => {
    for (const rate of ["80", "-0.1", "", "most"])
      await expect(run(["run", "passes"], { yes: true, "min-pass-rate": rate })).rejects.toThrow("from 0 to 1");
    await expect(run(["run", "passes"], { yes: true, "not-worse": true })).rejects.toThrow("only one");
    expect(await experiments()).toEqual([]);
  });

  it("lets a trial's agent use a secret as any run started here does", async () => {
    vi.stubEnv("ORRERY_EVAL_TOKEN", "value-only-the-agent-gets");
    const config = JSON.parse(await readFile(join(dir, "orrery.config.yaml"), "utf8"));
    config.secrets = { token: { host: "local", provider: "env", name: "ORRERY_EVAL_TOKEN" } };
    config.agents[0].env.TOKEN = { secret: "token" };
    await put("orrery.config.yaml", JSON.stringify(config));
    await put("evals/passes.yaml", suite("passes", "").replace("workflow: gated", "workflow: writes"));
    const { code, text } = await run(["run", "passes"], { yes: true, "min-pass-rate": "1" });
    expect(code, text).toBe(0);
    const audit = await readFile(join(dir, "auth", "audit.jsonl"), "utf8");
    expect(audit).toContain('"outcome":"succeeded"');
    expect(audit).not.toContain("value-only-the-agent-gets");
  });

  it.skipIf(process.platform !== "linux")("compares agents' work, each trial in its own checkout", async () => {
    const repo = join(dir, "repo");
    await mkdir(repo);
    const git = (...args: string[]) =>
      execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args], { cwd: repo });
    git("init", "-q", "-b", "main");
    await writeFile(join(repo, "seed.txt"), "one");
    git("add", ".");
    git("commit", "-qm", "one");
    await configure(
      { kinds: { note: [{ body: "good note" }] } },
      {
        provider: "git-worktree",
        repo,
        worktreeRoot: join(dir, "trees"),
        isolateRoots: true,
        allowedRefs: ["refs/heads/*"],
      },
    );
    await put(
      "evals/notes.yaml",
      `id: notes
target: { workflow: writes }
cases: [{ id: a }, { id: b }, { id: c }]
variants: [{ id: old }, { id: new, overrides: { roles: { builder: second } } }]
repeats: 2
graders: [{ id: good, type: text, artifact: note, contains: good }]
limits: { concurrency: 3 }
`,
    );
    const { code, text } = await run(["run", "notes"], { yes: true, "not-worse": true });
    expect(text).toMatch(/\| old \(baseline\) +\| 100% /);
    expect(text).toMatch(/\| new +\| 0% /);
    expect(text).toMatch(/- a\.new\.1 failed \(run `run_[\w-]+`\): good failed/);
    expect(code).toBe(2);
  });
});

describe("an experiment that was left", () => {
  /** One whose process stopped before its first trial. */
  const left = async (name = "passes") => {
    const signals = { cancel: new AbortController().signal, stop: AbortSignal.abort() };
    const { code, err } = await run(["run", name], { yes: true }, { signals });
    expect(code).toBe(5);
    const [id] = await experiments();
    expect(err).toContain(`orrery eval resume ${id}`);
    return id!;
  };

  it("goes on with resume", async () => {
    const id = await left();
    expect((await run(["show"], {})).text).toMatch(new RegExp(`^${id}  passes  not ended  0/2 trials  `));
    expect((await run(["show", id], {})).code).toBe(0);
    expect((await run(["show", id], { "min-pass-rate": "1" })).code).toBe(5);
    expect((await run(["resume", id], { "min-pass-rate": "1" })).code).toBe(0);
    expect((await run(["show", id], { "min-pass-rate": "1" })).code).toBe(0);
  });

  it.each(["passes", "prompt"])("is not resumed or cancelled by somebody else: %s", async (name) => {
    const id = await left(name);
    await startedBySomebodyElse(id);
    const before = await journal().read(id);
    for (const command of ["resume", "cancel"])
      await expect(run([command, id])).rejects.toMatchObject({
        code: "RUN_STATE",
        message: expect.stringContaining("somebody else"),
      });
    expect(await journal().read(id)).toEqual(before);
  });

  it("ends with cancel, once", async () => {
    const id = await left();
    expect(await run(["cancel", id], {})).toMatchObject({ code: 0, text: `experiment ${id}: cancelled` });
    expect((await journal().state(id))!.cancelling?.actor.principalId).toMatch(/^os-user-/);
    expect(await run(["cancel", id], {})).toMatchObject({ code: 1, err: `experiment ${id} already ended: cancelled` });
  });
});

describe("an experiment another process runs", () => {
  it("is stopped by a cancel from here", async () => {
    await configure({ kinds: { note: [{ body: "good note", delayMs: 1_000 }] } });
    const text = suite("slow", "").replace("workflow: gated", "workflow: writes").replace("repeats: 2", "repeats: 20");
    await put("evals/slow.yaml", text);
    const going = run(["run", "slow"]);
    let id: string | undefined;
    await vi.waitFor(
      async () => {
        [id] = await experiments();
        expect((await journal().state(id!))!.trials[0]!.runId).toBeDefined();
      },
      { timeout: 20_000 },
    );
    const { code, text: said } = await run(["cancel", id!], {});
    expect(code).toBe(0);
    expect(said).toContain("cancelling");
    expect((await going).code).toBe(5);
    expect((await journal().state(id!))!.ended?.outcome).toBe("cancelled");
  });
});

describe("a trial's run another process holds", () => {
  it("is named, and the experiment stays open until it is let go", async () => {
    const stop = new AbortController();
    const signals = { cancel: new AbortController().signal, stop: stop.signal };
    await run(["run", "passes"], { yes: true }, { signals }, (line) => {
      if (line.includes("started, run")) stop.abort();
    });
    const [id] = await experiments();
    const runId = (await journal().state(id!))!.trials[0]!.runId!;
    expect((await journal().state(id!))!.trials[0]!.status).toBeUndefined();
    const { leases } = fileStores(join(dir, ".orrery"));
    const lease = await leases.acquire({ resource: `run:${runId}`, holder: "someone-else", ttlMs: 600_000 });

    const held = `another process is using run ${runId}`;
    await expect(run(["resume", id!])).rejects.toMatchObject({
      code: "RUN_LEASED",
      message: expect.stringMatching(`${held}.*not finished.*orrery eval resume ${id}`),
    });
    await expect(run(["cancel", id!])).rejects.toThrow(held);
    await leases.release(lease);
    expect(await run(["cancel", id!])).toMatchObject({ code: 0, text: `experiment ${id}: cancelled` });
  });
});

describe("orrery eval show", () => {
  it("lists experiments, a damaged one among them, and writes nothing", async () => {
    expect(await run(["show"], {})).toMatchObject({ code: 0, text: "no experiments" });
    expect(existsSync(join(dir, ".orrery"))).toBe(false);
    await run(["run", "passes"]);
    await run(["run", "fails"]);
    const [first] = await experiments();
    const file = (await readdir(join(dir, ".orrery"), { recursive: true })).find(
      (f) => f.includes(first!) && f.endsWith(".jsonl"),
    )!;
    await writeFile(join(dir, ".orrery", file), "not json\n{}\n");
    const { code, text } = await run(["show"], { json: true });
    expect(code).toBe(0);
    const rows = JSON.parse(text).experiments;
    expect(rows).toHaveLength(2);
    expect(rows.filter((r: { error?: string }) => r.error)).toEqual([
      { experimentId: first, error: expect.any(String) },
    ]);
  });

  it("says which step of a trial's run failed and why, until the run is gone", async () => {
    // It never writes the note its step must produce.
    await configure({ kinds: { note: [{ skip: true }] } });
    await put("evals/passes.yaml", suite("passes", "").replace("workflow: gated", "workflow: writes"));
    const ran = await run(["run", "passes"]);
    const [id] = await experiments();
    const files = async () => {
      const found = await readdir(join(dir, ".orrery"), { recursive: true });
      return found.sort();
    };
    const before = await files();
    const { text } = await run(["show", id!], {});
    expect(await files()).toEqual(before);
    expect(ran.text).toBe(text);
    const line = text.split("\n").find((l) => l.startsWith("- one.baseline.1 "))!;
    expect(line).toMatch(/its run ended in failure; step `build`: `[^`]*note[^`]*`/);
    const { runFailures } = JSON.parse((await run(["show", id!], { json: true })).text);
    expect(runFailures["one.baseline.1"]).toEqual({ step: "build", error: expect.stringContaining("note") });

    const runId = (await journal().state(id!))!.trials[0]!.runId!;
    for (const file of before.filter((f) => f.includes(runId)))
      await rm(join(dir, ".orrery", file), { recursive: true, force: true });
    const gone = (await run(["show", id!], {})).text;
    expect(gone).toContain("- one.baseline.1 failed");
    expect(gone.split("\n").find((l) => l.startsWith("- one.baseline.1 "))).not.toContain("step");
  });

  it("refuses an experiment there is not", async () => {
    await expect(run(["show", "exp_01ARZ3NDEKTSV4RRFFQ69G5FAV"], {})).rejects.toThrow("no experiment");
  });
});

describe("orrery eval grade", () => {
  it("grades finished trials again without running them, and asks nobody when there is no judge", async () => {
    await run(["run", "passes"]);
    const [id] = await experiments();
    const before = (await journal().state(id!))!;
    expect((await run(["grade", id!, "one.baseline.2"], {})).code).toBe(0);
    const after = (await journal().state(id!))!;
    expect(after.trials.map((t) => [t.runId, t.round])).toEqual([
      [before.trials[0]!.runId, 1],
      [before.trials[1]!.runId, 2],
    ]);
    await expect(run(["grade", id!, "nope"], {})).rejects.toThrow("no trial nope");
  });

  it("names the judge and asks before it is sent anything again", async () => {
    await run(["run", "judged"]);
    const [id] = await experiments();
    const { code, err } = await run(["grade", id!], {}, { confirm: async () => false });
    expect(code).toBe(1);
    expect(err).toMatch(/opinion.*critic.*strict-1/s);
    expect((await journal().state(id!))!.trials.map((t) => t.round)).toEqual([1, 1]);
    await expect(run(["grade", id!], {})).rejects.toThrow("--yes");
  });
});

describe("grading somebody else's experiment again", () => {
  it.each(["judged", "prompt"])("is refused before the question, any judge or any record, for %s", async (name) => {
    // Starting the judge's agent leaves a file behind.
    const mark = join(dir, "judge-started");
    const config = JSON.parse(await readFile(join(dir, "orrery.config.yaml"), "utf8"));
    config.agents[2].command = process.execPath;
    config.agents[2].args = ["-e", "require('fs').writeFileSync(process.argv[1], '')", mark];
    await put("orrery.config.yaml", JSON.stringify(config));
    await run(["run", name]);
    expect(existsSync(mark)).toBe(true);
    await rm(mark);

    const [id] = await experiments();
    await startedBySomebodyElse(id!);
    const before = await journal().read(id!);
    const confirm = vi.fn(async () => true);
    for (const flags of [{}, { yes: true }] as Flags[])
      await expect(run(["grade", id!], flags, { confirm })).rejects.toThrow("somebody else");
    expect(confirm).not.toHaveBeenCalled();
    expect(existsSync(mark)).toBe(false);
    expect(await journal().read(id!)).toEqual(before);
  });
});

describe("orrery eval case", () => {
  it("prints a finished run as a case a suite accepts, and leaves the suite alone", async () => {
    await run(["run", "passes"]);
    const { trials } = (await journal().state((await experiments())[0]!))!;
    const file = await readFile(join(dir, "evals/passes.yaml"), "utf8");
    const { code, text } = await run(["case", trials[0]!.runId!], { json: true, suite: "passes" });
    expect(code).toBe(0);
    const made = JSON.parse(text);
    expect(() => parseEvalSuite(JSON.stringify({ ...baseSuite, cases: [made.case] }))).not.toThrow();
    expect((await run(["case", trials[0]!.runId!], { suite: "passes" })).text).toBe(made.text.trimEnd());
    expect(await readFile(join(dir, "evals/passes.yaml"), "utf8")).toBe(file);
  });
});
const baseSuite = { id: "s", target: { workflow: "gated" }, graders: [{ id: "ended", type: "outcome" }] };

describe("what a gate makes of a report", () => {
  const counts = (passed: number, failed: number, ungraded = 0) => ({
    counts: { planned: 10, passed, failed, ungraded, needsPerson: 0, notRun: 0, unfinished: 0 },
  });
  const report = (variants: object[], verdicts: string[] = [], complete = true) =>
    ({
      complete,
      state: complete ? "completed" : "cost-limit",
      variants: variants.map((v, i) => ({ variantId: `v${i}`, baseline: i === 0, ...v })),
      comparisons: verdicts.map((verdict, i) => ({
        variantId: `v${i + 1}`,
        baselineId: "v0",
        verdict,
        counts: { trials: 10, passes: 5, baseTrials: 10, basePasses: 5 },
      })),
    }) as unknown as EvalReport;
  const outcome = (r: EvalReport, gate: Parameters<typeof evalGate>[1]) => evalGate(r, gate).outcome;

  it("judges a rate only where trials with no pass or fail cannot change the answer", () => {
    const gate = { minPassRate: 0.8 };
    expect(outcome(report([counts(8, 2)]), gate)).toBe("met");
    expect(outcome(report([counts(7, 3)]), gate)).toBe("failed");
    expect(outcome(report([counts(7, 2, 1)]), gate)).toBe("not-clear");
    expect(outcome(report([counts(0, 0, 10)]), { minPassRate: 0 })).toBe("met");
  });

  it("leaves the baseline out, puts a failure over not clear, and incomplete over both", () => {
    const gate = { minPassRate: 0.8 };
    expect(outcome(report([counts(0, 10), counts(9, 1)]), gate)).toBe("met");
    expect(outcome(report([counts(9, 1), counts(7, 2, 1), counts(0, 10)]), gate)).toBe("failed");
    expect(outcome(report([counts(9, 1), counts(0, 10), counts(7, 2, 1)]), gate)).toBe("failed");
    expect(outcome(report([counts(0, 10)], [], false), gate)).toBe("incomplete");
  });
});
