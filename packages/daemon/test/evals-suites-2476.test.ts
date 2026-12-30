/**
 * Writing suites over the daemon (#2476, protocol 2.177), through the real transport and guard, over
 * real files. Synthetic credentials only.
 */
import { mkdir, mkdtemp, readFile, readdir, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry } from "@orrery/agents";
import {
  type OrreryError,
  parseOrreryConfig,
  parsePromptTemplate,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
} from "@orrery/core";
import { ConfigModel, ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { LocalWorkspaceProvider, Orchestrator } from "@orrery/engine";
import {
  EVALS_EDIT_METHODS,
  EvalsCasesFromRunResultSchema,
  EvalsSuitesCheckResultSchema,
  EvalsSuitesChoicesResultSchema,
  EvalsSuitesGetResultSchema,
  EvalsSuitesSaveResultSchema,
  PROTOCOL_VERSION,
} from "@orrery/protocol";
import { fileStores, JsonlExperimentJournal } from "@orrery/store";
import { scriptedAgentSpec } from "@orrery/testing";
import { CredentialStore, MemoryAuditSink, orchestratorResolver, OwnershipStore } from "../src/auth/index.js";
import type { EvalsCaller } from "../src/evals/access.js";
import type { EvalsService } from "../src/evals/service.js";
import { EvalSuitesService } from "../src/evals/suites.js";

const SECRET = "synthetic-protected-value";
type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; message: string; details?: Record<string, any> };
};

const closers: (() => Promise<unknown> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_INCUBATING", "evals"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const greets = parseWorkflow(`
id: greets
name: Greets
version: '2'
start: start
inputs: {}
inputSchema:
  fields:
    name: { type: string, required: true, description: Who to greet }
    token: { type: string, sensitive: true, default: ${SECRET} }
nodes:
  start: { type: start }
  ask: { type: gate, question: Good?, options: [ok, no] }
  done: { type: end }
edges:
  - { from: start, to: ask }
  - { from: ask, to: done, when: 'true' }
`);
const quick = parseWorkflow(`
id: quick
name: Quick
version: '1'
start: start
inputSchema:
  fields: { name: { type: string } }
nodes: { start: { type: start }, done: { type: end } }
edges: [{ from: start, to: done }]
`);

async function setup(options: { readOnly?: boolean; folder?: boolean } = {}) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-suites-"));
  closers.push(() => rm(dir, { recursive: true, force: true, maxRetries: 5 }));
  await mkdir(join(dir, "repo"));
  if (options.folder !== false) await mkdir(join(dir, "evals"));
  const agent = scriptedAgentSpec({ playbookJson: { kinds: {} }, stateFile: join(dir, "s.json") });
  const cfg = parseOrreryConfig({
    hosts: [{ id: "local", type: "local" }],
    agents: [{ ...agent, id: "first", roles: ["builder"], defaultModel: "small-1" }],
    roles: { critic: "first" },
  });
  const stores = fileStores(join(dir, "store"));
  const templates = new TemplateRegistry();
  for (const id of ["reply", "strict/reply"])
    templates.register(parsePromptTemplate(`---\nid: ${id}\n---\nAnswer: {{vars.question}}\n`));
  const orchestrator = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(cfg),
    workflows: new WorkflowRegistry().register(greets).register(quick),
    templates,
    logger: silentLogger,
    workspaceProvider: new LocalWorkspaceProvider(join(dir, "repo")),
  });
  const credentials = new CredentialStore();
  const ownership = new OwnershipStore(join(dir, "ownership.json"));
  const audit = new MemoryAuditSink();
  const reads = new ReadModel({ orchestrator });
  const daemon = await startDaemon({
    capabilities: ["runs.read"],
    orreryVersion: "test",
    reads,
    source: orchestrator,
    config: new ConfigModel({ configDir: dir }),
    ...(options.readOnly ? {} : { control: new ControlModel({ orchestrator, reads }) }),
    evalsSource: {
      orchestrator,
      generations: undefined as never,
      journal: new JsonlExperimentJournal(join(dir, "store")),
      configDir: dir,
    },
    auth: { mode: "token", credentials, ownership, resolver: orchestratorResolver(orchestrator), audit },
  });
  closers.push(async () => {
    await daemon.stopEvals?.();
    await daemon.close();
  });
  const as =
    (token: string) =>
    async (method: string, params: unknown = {}): Promise<Answer> => {
      const response = await fetch(`${daemon.url}/rpc`, {
        method: "POST",
        headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
        body: JSON.stringify({ kind: "request", id: 1, method, params }),
      });
      return (await response.json()) as Answer;
    };
  const issue = async (preset: "owner" | "operator" | "viewer" | "client", scope?: { workflows: string[] }) =>
    as((await credentials.issue({ principal: `p-${preset}`, preset, ...(scope ? { scope } : {}) } as never)).token);
  const path = (file: string) => join(dir, "evals", file);
  return {
    dir,
    issue,
    audit,
    orchestrator,
    ownership,
    write: (file: string, text: string) => writeFile(path(file), text),
    text: (file: string) => readFile(path(file), "utf8"),
    files: () => readdir(join(dir, "evals")),
  };
}

const HAND = `# Written by hand.
id: hand
cases:
  - vars: { name: Ada } # first
    id: ada
target: { workflow: greets }
graders: [{ id: ended, type: outcome }]
answers: { ask: ok }
`;
const suite = (id: string, more: Record<string, unknown> = {}) => ({
  id,
  target: { workflow: "greets" },
  cases: [{ id: "a", vars: { name: "Ada" } }],
  graders: [{ id: "ended", type: "outcome" }],
  answers: { ask: "ok" },
  ...more,
});

describe("evals.suites.get and save", () => {
  it("changes a hand-written suite and keeps its comments and order", async () => {
    const w = await setup();
    const call = await w.issue("owner");
    await w.write("hand.yaml", HAND);
    const got = EvalsSuitesGetResultSchema.parse((await call("evals.suites.get", { file: "hand.yaml" })).result);
    // As written: no default is filled in.
    expect(Object.keys(got.document)).toEqual(["id", "cases", "target", "graders", "answers"]);
    const document = { ...got.document, repeats: 5 };
    const answer = await call("evals.suites.save", { file: "hand.yaml", expectedRevision: got.revision, document });
    const saved = EvalsSuitesSaveResultSchema.parse(answer.result);
    expect(await w.text("hand.yaml")).toBe(`${HAND}repeats: 5\n`);
    expect(saved.document).toEqual(document);
    expect(saved.view).toMatchObject({ suite: { id: "hand", trials: 5 }, problems: [] });
    expect(
      w.audit.records.some((r) => r.operation === "evals.suites.save" && JSON.stringify(r).includes("hand.yaml")),
    ).toBe(true);
    // What it answers is what the next save is made against.
    const next = { file: "hand.yaml", expectedRevision: saved.revision, document: got.document };
    expect((await call("evals.suites.save", next)).ok).toBe(true);
    expect(await w.text("hand.yaml")).toBe(HAND);
  });

  it("opens, checks and saves a suite that tests a prompt, and says which values a case lacks", async () => {
    const w = await setup();
    const call = await w.issue("owner");
    const text = `id: words # by hand
target: { template: reply, agent: { role: builder } }
variants:
  - { id: now }
  - { id: strict, overrides: { templatePack: strict } } # the other pack
cases:
  - { id: late, vars: { question: 40 days? } }
  - { id: empty } # nothing given yet
graders:
  - { id: limit, type: text, artifact: result, contains: 30 days }
`;
    await w.write("words.yaml", text);
    const { revision, document } = EvalsSuitesGetResultSchema.parse(
      (await call("evals.suites.get", { file: "words.yaml" })).result,
    );
    const check = async (doc: unknown) =>
      EvalsSuitesCheckResultSchema.parse(
        (await call("evals.suites.check", { file: "words.yaml", document: doc })).result,
      );
    const before = await check(document);
    expect(before).toMatchObject({ savable: true, workflows: [], warnings: [] });
    expect(new Set(before.problems.map(({ path }) => path))).toEqual(new Set(["cases.1.vars.question"]));

    const cases = [(document["cases"] as unknown[])[0], { id: "empty", vars: { question: "A gift?" } }];
    const filled = { ...document, cases };
    expect((await check(filled)).problems).toEqual([]);
    const saved = await call("evals.suites.save", {
      file: "words.yaml",
      expectedRevision: revision,
      document: filled,
    });
    expect(EvalsSuitesSaveResultSchema.parse(saved.result).view.problems).toEqual([]);
    // One line of the file changed, and it kept its comment.
    const [was, now] = [text.split("\n"), (await w.text("words.yaml")).split("\n")];
    const changed = now.filter((line, i) => line !== was[i]);
    expect(now).toHaveLength(was.length);
    expect(changed).toEqual([expect.stringMatching(/A gift\?.* # nothing given yet$/)]);
    expect(EvalsSuitesSaveResultSchema.parse(saved.result).document).toEqual(filled);
  });

  it("refuses to overwrite someone else's change, or a file that is there already", async () => {
    const w = await setup();
    const call = await w.issue("owner");
    await w.write("hand.yaml", HAND);
    const { revision, document } = (await call("evals.suites.get", { file: "hand.yaml" })).result!;
    await w.write("hand.yaml", `${HAND}repeats: 9\n`);
    const save = { file: "hand.yaml", expectedRevision: revision, document: { ...(document as object), repeats: 2 } };
    expect((await call("evals.suites.save", save)).error?.code).toBe("REVISION_STALE");
    const fresh = { file: "hand.yaml", expectedRevision: null, document: suite("hand") };
    expect((await call("evals.suites.save", fresh)).error?.code).toBe("EVAL_INVALID");
    // The same id under another extension would stop both.
    const twin = { file: "hand.yml", expectedRevision: null, document: suite("hand") };
    expect((await call("evals.suites.save", twin)).error?.message).toContain("already used by hand.yaml");
    expect(await w.text("hand.yaml")).toBe(`${HAND}repeats: 9\n`);
    await rm(join(w.dir, "evals", "hand.yaml"));
    expect((await call("evals.suites.save", save)).error?.code).toBe("REVISION_STALE");
    expect(await w.files()).toEqual([]);
  });

  it("never replaces a file with a new suite, whatever id it is sent with", async () => {
    const w = await setup();
    await w.write("hand.yaml", HAND);
    const call = await w.issue("owner");
    // The third is a new file, which is named after its id too.
    for (const [file, id] of [
      ["hand.yaml", "other-unused-id"],
      ["hand.yaml", "hand"],
      ["new.yaml", "other-unused-id"],
    ] as const) {
      const answer = await call("evals.suites.save", { file, expectedRevision: null, document: suite(id) });
      expect(answer.error, `${file} ${id}`).toMatchObject({ code: "EVAL_INVALID", details: { reason: "id" } });
    }
    expect(await w.text("hand.yaml")).toBe(HAND);
    expect(await w.files()).toEqual(["hand.yaml"]);
  });

  it("does not let a caller who sees one workflow replace another's suite, or read of it", async () => {
    const w = await setup();
    await w.write("hand.yaml", HAND);
    // No credential limited to a workflow can hold `config.write` today, so this asks the service itself.
    const caller = {
      actor: { principalId: "p-quick" },
      readsAll: false,
      reads: (workflows?: string[]) => workflows?.every((id) => id === "quick") ?? false,
      requirePerson: () => {},
      requirePermissions: () => {},
    } as unknown as EvalsCaller;
    const suites = new EvalSuitesService(
      { orchestrator: w.orchestrator, configDir: w.dir },
      { checker: async () => () => ({ errors: [], warnings: [] }) } as unknown as EvalsService,
      { exclusive: (command) => command() },
    );
    for (const id of ["other-unused-id", "hand"]) {
      const document = suite(id, { target: { workflow: "quick" }, answers: {} });
      const refused = await suites
        .save({ file: "hand.yaml", expectedRevision: null, document }, caller)
        .catch((error: OrreryError) => error);
      expect(refused).toMatchObject({ code: "EVAL_INVALID", details: { reason: "id" } });
      expect(JSON.stringify([(refused as OrreryError).message, refused])).not.toMatch(/greets|sha256/);
    }
    expect(await w.text("hand.yaml")).toBe(HAND);
    expect(await w.files()).toEqual(["hand.yaml"]);
  });

  it("makes a JSON suite again as JSON when its file has gone", async () => {
    const w = await setup();
    const call = await w.issue("owner");
    await w.write("hand.json", JSON.stringify(suite("hand")));
    const got = EvalsSuitesGetResultSchema.parse((await call("evals.suites.get", { file: "hand.json" })).result);
    const document = { ...got.document, repeats: 5 };
    await rm(join(w.dir, "evals", "hand.json"));
    const save = (expectedRevision: string | null) =>
      call("evals.suites.save", { file: "hand.json", expectedRevision, document });
    expect((await save(got.revision)).error?.code).toBe("REVISION_STALE");
    const saved = EvalsSuitesSaveResultSchema.parse((await save(null)).result);
    expect(saved.document).toEqual(document);
    expect(JSON.parse(await w.text("hand.json"))).toEqual(document);
    const again = EvalsSuitesGetResultSchema.parse((await call("evals.suites.get", { file: "hand.json" })).result);
    expect(again).toEqual({ file: "hand.json", revision: saved.revision, document });
  });

  it("makes the folder with the first suite, and leaves nothing else behind", async () => {
    const w = await setup({ folder: false });
    const call = await w.issue("owner");
    const answer = await call("evals.suites.save", {
      file: "new.yaml",
      expectedRevision: null,
      document: suite("new"),
    });
    expect(answer.error).toBeUndefined();
    expect(await w.files()).toEqual(["new.yaml"]);
    const listed = await call("evals.suites.list");
    expect(listed.result).toMatchObject({ suites: [{ file: "new.yaml", problems: [] }] });
  });

  it("lets one of two people who save at once win, and tells the other", async () => {
    const w = await setup();
    const call = await w.issue("owner");
    await w.write("hand.yaml", HAND);
    const { revision, document } = (await call("evals.suites.get", { file: "hand.yaml" })).result!;
    const answers = await Promise.all(
      [2, 3, 4].map((repeats) =>
        call("evals.suites.save", {
          file: "hand.yaml",
          expectedRevision: revision,
          document: { ...(document as object), repeats },
        }),
      ),
    );
    expect(answers.filter((a) => a.ok)).toHaveLength(1);
    expect(answers.flatMap((a) => a.error?.code ?? [])).toEqual(["REVISION_STALE", "REVISION_STALE"]);
  });

  it("saves a suite that cannot run yet, and not one that is no suite", async () => {
    const w = await setup();
    const call = await w.issue("owner");
    const missing = suite("half", { target: { workflow: "gone" } });
    const saved = await call("evals.suites.save", { file: "half.yaml", expectedRevision: null, document: missing });
    expect(saved.result).toMatchObject({ view: { problems: [{ path: "target.workflow" }] } });
    const none = await call("evals.suites.save", { file: "x.yaml", expectedRevision: null, document: { id: "x" } });
    expect(none.error).toMatchObject({ code: "EVAL_INVALID", details: { reason: "format" } });
    expect(await w.files()).toEqual(["half.yaml"]);
  });

  it("never writes or shows a protected value", async () => {
    const w = await setup();
    const call = await w.issue("owner");
    const cases = [{ id: "a", vars: { name: "Ada", token: SECRET } }];
    const refused = await call("evals.suites.save", {
      file: "p.yaml",
      expectedRevision: null,
      document: suite("p", { cases }),
    });
    expect(refused.error).toMatchObject({ details: { reason: "protected", issues: [{ path: "cases.0.vars.token" }] } });
    expect(await w.files()).toEqual([]);
    await w.write("q.yaml", JSON.stringify(suite("q", { cases })));
    const shown = await call("evals.suites.get", { file: "q.yaml" });
    expect(shown.error).toMatchObject({ details: { reason: "protected" } });
    await w.write("broken.yaml", `id: [${SECRET}`);
    const broken = await call("evals.suites.get", { file: "broken.yaml" });
    expect(broken.error).toMatchObject({ details: { reason: "unreadable" } });
    const checked = await call("evals.suites.check", { document: suite("p", { cases }) });
    expect(JSON.stringify([refused, shown, broken, checked, w.audit.records])).not.toContain(SECRET);
  });

  it("stays in the folder", async () => {
    const w = await setup();
    const call = await w.issue("owner");
    for (const file of ["../x.yaml", "a/b.yaml", ".x.yaml", "x.txt", "..\\x.yaml", ""])
      expect((await call("evals.suites.get", { file })).ok, file).toBe(false);
    await writeFile(join(w.dir, "outside.yaml"), HAND.replace("id: hand", "id: link"));
    await symlink(join(w.dir, "outside.yaml"), join(w.dir, "evals", "link.yaml"));
    expect((await call("evals.suites.get", { file: "link.yaml" })).error).toMatchObject({
      details: { reason: "file" },
    });
    await rm(join(w.dir, "evals"), { recursive: true });
    await mkdir(join(w.dir, "elsewhere"));
    await symlink(join(w.dir, "elsewhere"), join(w.dir, "evals"));
    const save = { file: "new.yaml", expectedRevision: null, document: suite("new") };
    expect((await call("evals.suites.save", save)).error).toMatchObject({ details: { reason: "folder" } });
    expect(await readdir(join(w.dir, "elsewhere"))).toEqual([]);
  });
});

describe("evals.suites.check and choices", () => {
  it("says what is missing in a draft, where, and what its workflow offers", async () => {
    const w = await setup();
    const call = await w.issue("owner");
    const draft = {
      id: "new",
      target: { workflow: "greets" },
      cases: [{ id: "" }],
      graders: [{ id: "t", type: "text" }],
    };
    const answer = EvalsSuitesCheckResultSchema.parse((await call("evals.suites.check", { document: draft })).result);
    expect(answer.savable).toBe(false);
    expect(answer.problems).toEqual(
      expect.arrayContaining([
        { path: "cases.0.id", message: "is needed" },
        { path: "graders.0.artifact", message: "is needed" },
      ]),
    );
    expect(answer.workflows).toMatchObject([
      { id: "greets", version: "2", versions: ["2"], questions: [{ nodeId: "ask", options: ["ok", "no"] }] },
    ]);
    expect(answer.workflows[0]!.inputSchema!.fields["token"]).toEqual({ type: "string", sensitive: true });
  });

  it("finds what a whole suite would be refused for, and a taken id", async () => {
    const w = await setup();
    const call = await w.issue("owner");
    await w.write("hand.yaml", HAND);
    const document = suite("hand", { cases: [{ id: "a" }] });
    const answer = await call("evals.suites.check", { document });
    expect(answer.result).toMatchObject({ savable: false, problems: [{ path: "id" }, { path: "cases.0.vars.name" }] });
    const own = await call("evals.suites.check", { document, file: "hand.yaml" });
    expect(own.result).toMatchObject({ savable: true, canCompare: false, problems: [{ path: "cases.0.vars.name" }] });
  });

  it("names what a suite can use", async () => {
    const w = await setup();
    const call = await w.issue("owner");
    expect(EvalsSuitesChoicesResultSchema.parse((await call("evals.suites.choices")).result)).toEqual({
      workflows: [
        { id: "greets", name: "Greets" },
        { id: "quick", name: "Quick" },
      ],
      templates: ["reply"],
      packs: ["strict"],
      agents: [{ id: "first", model: "small-1" }],
      roles: ["builder", "critic"],
    });
  });
});

describe("evals.cases.fromRun", () => {
  it("makes a case of a finished run, apart from the draft's own", async () => {
    const w = await setup();
    const call = await w.issue("owner");
    const runId = await w.orchestrator.startRun({ workflowId: "quick", vars: { name: "Ada" } });
    await w.orchestrator.run(runId);
    const id = `run-${runId.slice(-6).toLowerCase()}`;
    const document = { cases: [{ id }], graders: [] };
    const answer = await call("evals.cases.fromRun", { runId, document });
    const made = EvalsCasesFromRunResultSchema.parse(answer.result);
    expect(made).toMatchObject({
      case: { id: `${id}-2`, vars: { name: "Ada" }, graders: [{ type: "outcome" }] },
      workflow: { id: "quick", version: "1" },
      missing: [],
    });
    expect((await call("evals.cases.fromRun", { runId: "run_none" })).ok).toBe(false);
  });
});

describe("who may write a suite", () => {
  it("is a person with the configuration's own permission, for workflows they may see", async () => {
    const w = await setup();
    await w.write("hand.yaml", HAND);
    const calls: [string, unknown][] = [
      ["evals.suites.get", { file: "hand.yaml" }],
      ["evals.suites.choices", {}],
      ["evals.suites.check", { document: suite("n") }],
      ["evals.suites.save", { file: "n.yaml", expectedRevision: null, document: suite("n") }],
    ];
    for (const preset of ["viewer", "client"] as const) {
      const call = await w.issue(preset);
      for (const [method, params] of calls)
        expect((await call(method, params)).error?.code, `${preset} ${method}`).toBe("AUTH_FORBIDDEN");
    }
    expect(await w.files()).toEqual(["hand.yaml"]);
  });

  it("is nobody on a daemon that only reads, and the methods are listed where they work", async () => {
    const listed = async (w: Awaited<ReturnType<typeof setup>>) => {
      const hello = await (await w.issue("owner"))("hello", { client: "test", protocol: PROTOCOL_VERSION });
      return (hello.result!["methods"] as string[]).filter((m) =>
        (EVALS_EDIT_METHODS as readonly string[]).includes(m),
      );
    };
    expect(await listed(await setup({ readOnly: true }))).toEqual([]);
    expect((await listed(await setup())).sort()).toEqual([...EVALS_EDIT_METHODS].sort());
  });
});
