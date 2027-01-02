/**
 * `files.list` (#2544, protocol 2.196, incubating flag `remote-files`), over real HTTP with real files
 * and real git repositories: a run in a worktree of its own and one in a plain folder, who is told
 * what, and that pages neither repeat nor lose a file. What git is asked, and how a host looks at a
 * path, is `packages/agents/test/workspace-changes-2544.test.ts`'s and `workspace-look-2544.test.ts`'s.
 */
import { execFileSync, spawn } from "node:child_process";
import { realpathSync } from "node:fs";
import { mkdir, mkdtemp, readdir, rename, rm, symlink, unlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { monitorEventLoopDelay } from "node:perf_hooks";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { HostSpecSchema, OrreryError, sha256, type Artifact } from "@orrery/core";
import { localFileSystem, LocalHost, SshHost, type AgentHost, type WorkspaceReads } from "@orrery/agents";
import { GitWorktreeProvider } from "@orrery/engine";
import {
  FILES_LIST_METHOD,
  FilesListResultSchema,
  FilesStatResultSchema,
  PROTOCOL_VERSION,
  type FileEntry,
  type FilesListParams,
  type FilesListResult,
} from "@orrery/protocol";
import { fileStores } from "@orrery/store";
import { delegatedWorkspaces, DelegationReceipts, Snapshots } from "@orrery/daemon";
import { MOBILE_OPERATIONS } from "../src/auth/operations.js";
import { StepRuns } from "../src/delegation/step-runs.js";
import { harness, type Harness } from "./security-harness.js";

const SECRET = "sëcret-hunter2-value";
let dir: string;
let h: Harness;
let reads: WorkspaceReads;
const closing: (() => unknown)[] = [];

const p = (...parts: string[]) => join(dir, ...parts);
const git = (cwd: string, ...args: string[]): string =>
  execFileSync("git", ["-c", "user.name=Test", "-c", "user.email=test@example.com", ...args], {
    cwd,
    encoding: "utf8",
    stdio: "pipe",
  }).trim();

/** This machine, with a copy that must never be asked for: a listing opens no file. */
function localHost(): AgentHost {
  const host = new LocalHost({ id: "local", type: "local" });
  reads = {
    ...localFileSystem.workspace!,
    copy: () => Promise.reject(new Error("a listing copied a file")),
  };
  Object.assign(host.fs, { workspace: { ...reads, look: vi.fn(reads.look), changes: vi.fn(reads.changes) } });
  reads = host.fs.workspace!;
  return host;
}

type Work = NonNullable<Parameters<typeof harness>[3]>;
async function start(host: AgentHost, more: Work = {}): Promise<void> {
  h = await harness(
    {},
    fileStores(p("store")),
    {},
    {
      cwd: p("ws"),
      hosts: [host],
      files: {
        refuse: [p("ws", ".orrery"), p("ws", "orrery.config.yaml")],
        // As when the configuration names two files with a key in them, one through a linked folder.
        named: () => [p("ws", "deploy.key"), `${p("ws")}/at/../key`],
        copies: new Snapshots(p("copies")),
        delegated: delegatedWorkspaces({
          receiptsDir: p("delegations"),
          remotes: () => [],
          ready: () => {
            throw new Error("a listing asked another daemon");
          },
        }),
      },
      ...more,
    },
  );
}

/** Each run without a work item in a git worktree of its own, as `workspace.isolateRoots` gives it. */
async function startInWorktrees(): Promise<string> {
  await mkdir(p("repo", "docs"), { recursive: true });
  git(p("repo"), "init", "-q", "-b", "main");
  await writeFile(p("repo", "kept.txt"), "kept\n");
  await writeFile(p("repo", "edited.txt"), "as it was\n");
  await writeFile(p("repo", "docs", "old.md"), "a text long enough to be found again after it was renamed\n");
  await writeFile(p("repo", ".gitignore"), "*.log\n");
  git(p("repo"), "add", "-A");
  git(p("repo"), "commit", "-qm", "one");
  const host = localHost();
  const provider = new GitWorktreeProvider({
    host,
    repo: p("repo"),
    worktreeRoot: p("trees"),
    isolateRoots: true,
  });
  await start(host, { provider });
  const { workspace } = (await h.orchestrator.getState(h.runs.alice)).run;
  expect(workspace.rootProvisioning?.baseCommit).toBe(git(p("repo"), "rev-parse", "HEAD"));
  return workspace.cwd;
}

beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "remote-files");
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-files-list-")));
  await mkdir(p("ws", "src"), { recursive: true });
  await writeFile(p("ws", "src", "main.ts"), "export {};\n");
  await writeFile(p("ws", "was-there.txt"), "before the run");
});
afterEach(async () => {
  await h?.close();
  for (const close of closing.splice(0)) close();
  await rm(dir, { recursive: true, force: true });
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
});

const list = async (params: Partial<FilesListParams> = {}, token = h.tokens.alice): Promise<FilesListResult> => {
  const answer = await h.rpc(token, FILES_LIST_METHOD, { runId: h.runs.alice, ...params });
  expect(answer.body.error).toBeUndefined();
  return FilesListResultSchema.parse(answer.body.result);
};
const failure = async (params: Partial<FilesListParams>, token = h.tokens.alice) =>
  (await h.rpc(token, FILES_LIST_METHOD, { runId: h.runs.alice, ...params })).body.error;
/** Every page to the last. */
async function all(params: Partial<FilesListParams> = {}, token = h.tokens.alice, between?: () => Promise<unknown>) {
  const entries: FileEntry[] = [];
  let page = await list(params, token);
  const pages = [page];
  entries.push(...page.entries);
  while (page.nextCursor !== undefined) {
    await between?.();
    page = await list({ ...params, cursor: page.nextCursor }, token);
    pages.push(page);
    entries.push(...page.entries);
  }
  return { entries, pages, last: page };
}
/** An entry in short: where it is, how it came to be listed, and the step where that is known. */
const short = ({ dir: folder, name, source, stepRunId }: FileEntry): string =>
  `${source} ${folder ? `${folder}/` : ""}${name}${stepRunId ? ` by ${stepRunId}` : ""}`;

const STEP = "step-one";
const OTHER = "step-two";
let calls = 0;
/** What an agent reports of one tool call, from its start to its end. */
async function tool(
  paths: string[],
  more: { kind?: string; status?: string; stepRunId?: string; runId?: string } = {},
): Promise<void> {
  const { kind = "edit", status = "completed", stepRunId = STEP, runId = h.runs.alice } = more;
  const toolCallId = `call-${++calls}`;
  const update = (body: object) =>
    h.append({ type: "agent.update", runId, payload: { stepRunId, sessionId: "s", update: body } } as never);
  await update({ kind: "tool_call", toolCallId, toolKind: kind, status: "pending", locations: paths });
  await update({ kind: "tool_call_update", toolCallId, status });
}
let versions = 0;
async function deliver(name: string, path?: string, stepRunId = STEP): Promise<string> {
  const id = `art-${++versions}`;
  const artifact: Artifact = {
    id,
    kind: "report",
    name,
    ...(path === undefined ? {} : { path }),
    mediaType: "text/markdown",
    contentHash: sha256(id),
    size: id.length,
    version: versions,
    producedBy: { runId: h.runs.alice, stepRunId },
    parents: [],
    data: {},
    createdAt: h.clock.isoNow(),
  };
  await h.stores.artifacts.put(artifact, id);
  await h.append({ type: "artifact.recorded", runId: h.runs.alice, payload: { stepRunId, artifact } });
  return id;
}
const picture = (name: string, stepRunId = STEP) =>
  h.append({
    type: "agent.update",
    runId: h.runs.alice,
    payload: {
      stepRunId,
      sessionId: "s",
      update: {
        kind: "agent_message_chunk",
        text: "[image]",
        media: [{ id: `media-${name}`, mediaType: "image/png", size: 3, contentHash: sha256(name), name }],
      },
    },
  } as never);
const session = (stepRunId: string, cwd: string) =>
  h.append({
    type: "agent.session.opened",
    runId: h.runs.alice,
    payload: { stepRunId, sessionId: `s-${stepRunId}`, agentId: "claude", hostId: "local", cwd },
  } as never);
/** Makes the steps' ids ones of the run. */
const steps = async (...ids: string[]) => {
  const state = await h.orchestrator.getState(h.runs.alice);
  const [any] = Object.values(state.steps);
  vi.spyOn(h.orchestrator, "getState").mockImplementation(async () => ({
    ...state,
    steps: { ...state.steps, ...Object.fromEntries(ids.map((id) => [id, { ...any!, id }])) },
  }));
};
/** Makes the step one that another daemon ran: by the run it became there, or only by what was asked of it. */
const handOver = (stepRunId: string, known: "run" | "receipt") => {
  const parentRunId = h.runs.alice;
  const as = { workspaceId: "w", principalId: "alice" };
  if (known === "run")
    return new StepRuns(p("delegations")).record({ parentRunId, stepRunId, profile: "box", remoteRunId: "r", ...as });
  const binding = { ...as, credentialId: "c", workflowId: "x", configGeneration: "g", enrollment: "e", target: "t" };
  const receipt = { parentRunId, delegationId: stepRunId, profile: "box", generation: 0, key: "k", binding };
  new DelegationReceipts(p("delegations")).write({ ...receipt, state: "submitting" });
};
const protect = async (secret: string) => {
  const { execution } = h.stores;
  const sensitivity = { sensitiveNames: [], secrets: [secret] };
  if (await execution.getInputs(h.runs.alice)) return execution.addSensitivity(h.runs.alice, sensitivity);
  await execution.putInputs({
    runId: h.runs.alice,
    workflowId: "gated",
    workflowVersion: "1",
    vars: {},
    ...sensitivity,
  });
};

describe("the files of a run in a git worktree", () => {
  it.each(["run", "receipt"] as const)(
    "are not those of a step another daemon ran that named none, known by its %s",
    async (known) => {
      const ws = await startInWorktrees();
      await steps(STEP, OTHER);
      handOver(OTHER, known);
      await writeFile(join(ws, "edited.txt"), "changed here\n");
      await writeFile(join(ws, "out.md"), "brought back\n");
      await deliver("out", join(ws, "out.md"), OTHER);
      await picture("shot.png", OTHER);
      const delivered = [`media shot.png by ${OTHER}`, `artifact out.md by ${OTHER}`];
      const why = expect.stringContaining("Files of a step that another daemon ran are not listed") as string;
      const isTold = async () => {
        vi.mocked(reads.look!).mockClear();
        vi.mocked(reads.changes!).mockClear();
        const theirs = await list({ stepRunId: OTHER });
        expect(theirs.entries.map(short)).toEqual(delivered);
        expect(theirs.incomplete).toEqual(why);
        expect(reads.look).not.toHaveBeenCalled();
        expect(reads.changes).not.toHaveBeenCalled();
        const whole = await list();
        expect(whole.entries.map(short)).toEqual([...delivered, "changed edited.txt"]);
        expect(whole.incomplete).toEqual(why);
        const local = await list({ stepRunId: STEP });
        expect(local.entries.map(short)).toEqual(["changed edited.txt"]);
        expect(local.incomplete).toBeUndefined();
      };
      await isTold();

      // What is on record cannot be read any more: that it was handed over is known all the same.
      const records = known === "run" ? p("delegations", "steps") : p("delegations");
      const names = (await readdir(records)).filter((name) => name.endsWith(".json"));
      expect(names).toHaveLength(1);
      await writeFile(join(records, names[0]!), "{");
      await isTold();

      // A file it delivered to a folder of its own does not hide the run's file of that name.
      await session(OTHER, p("apart"));
      await deliver("edited", p("apart", "edited.txt"), OTHER);
      expect((await list()).entries.map(short)).toContain("changed edited.txt");
    },
  );

  it("are what its tools wrote and what git calls changed since it began, each once and by path", async () => {
    const ws = await startInWorktrees();
    expect(await list()).toEqual({ entries: [] });
    // Written by a file tool, committed by a command, made by a command, renamed, ignored, deleted.
    await writeFile(join(ws, "edited.txt"), "edited");
    await tool([join(ws, "edited.txt")]);
    await writeFile(join(ws, "committed.txt"), "c");
    git(ws, "mv", "docs/old.md", "docs/new.md");
    git(ws, "add", "-A");
    git(ws, "commit", "-qm", "two");
    await mkdir(join(ws, "charts"));
    await writeFile(join(ws, "charts", "one.png"), "not really a picture");
    await writeFile(join(ws, "ignored-by-git.log"), "i");
    await tool([join(ws, "ignored-by-git.log")]);
    await writeFile(join(ws, "never-mentioned.log"), "n");
    await unlink(join(ws, "kept.txt"));
    const { entries, incomplete, nextCursor, withheld } = await list();
    expect({ incomplete, nextCursor, withheld }).toEqual({});
    expect(entries.map(short)).toEqual([
      "changed charts/one.png",
      "changed committed.txt",
      "changed docs/new.md",
      `written edited.txt by ${STEP}`,
      `written ignored-by-git.log by ${STEP}`,
    ]);
    expect(entries[0]).toEqual({
      ref: { kind: "workspace", runId: h.runs.alice, path: "charts/one.png" },
      name: "one.png",
      dir: "charts",
      mediaType: "image/png",
      size: 20,
      source: "changed",
      at: expect.stringMatching(/^\d{4}-/),
    });
    // Another run's checkout has none of it.
    expect((await list({ runId: h.runs.bob }, h.tokens.bob)).entries).toEqual([]);
  });

  it("do not have what a link leads to, what is elsewhere, or what is in another repository", async () => {
    const ws = await startInWorktrees();
    await writeFile(p("outside.txt"), "SECRET");
    await symlink(p("outside.txt"), join(ws, "link.txt"));
    await symlink("edited.txt", join(ws, "inner-link.txt"));
    await tool([join(ws, "link.txt"), p("outside.txt"), "/etc/passwd"]);
    await mkdir(join(ws, "inner"));
    git(join(ws, "inner"), "init", "-q");
    await writeFile(join(ws, "inner", "a.txt"), "a");
    const { entries, incomplete } = await list();
    expect(entries).toEqual([]);
    expect(incomplete).toBe("Files in submodules and in repositories inside the folder are not listed.");
  });

  it("are what the tools wrote when git cannot compare, and the answer says that some may be missing", async () => {
    const ws = await startInWorktrees();
    await writeFile(join(ws, "written.txt"), "w");
    await tool([join(ws, "written.txt")]);
    await rm(join(ws, ".git"));
    const { entries, incomplete } = await list();
    expect(entries.map(short)).toEqual([`written written.txt by ${STEP}`]);
    expect(incomplete).toMatch(/^Git could not compare the folder with the commit the run began at/);
    await rename(ws, `${ws}-away`);
    expect(await list()).toEqual({ entries: [], incomplete: expect.stringMatching(/not there any more/) as string });
  });

  it("come a page at a time when there are 10,000, each once, without holding up the daemon", async () => {
    const ws = await startInWorktrees();
    const expected = new Set<string>();
    for (let folder = 0; folder < 50; folder++) {
      await mkdir(join(ws, `d${folder}`));
      const names = Array.from({ length: 200 }, (_, n) => `d${folder}/file-${n}.txt`);
      await Promise.all(names.map((name) => writeFile(join(ws, name), "x")));
      for (const name of names) expected.add(name);
    }
    const delay = monitorEventLoopDelay({ resolution: 5 });
    delay.enable();
    const { entries, pages } = await all({ limit: 200 });
    delay.disable();
    const paths = entries.map((entry) => (entry.ref.kind === "workspace" ? entry.ref.path : ""));
    expect(paths).toHaveLength(10_000);
    expect(new Set(paths)).toEqual(expected);
    expect(paths).toEqual([...paths].sort());
    expect(pages.length).toBeLessThanOrEqual(51);
    // No page looks at more files than it holds.
    for (const [request] of vi.mocked(reads.look!).mock.calls) expect(request.paths.length).toBeLessThanOrEqual(201);
    // The longest time the daemon did nothing else, with room for a slow machine.
    expect(delay.max / 1e6).toBeLessThan(500);
    // git is asked for all of them on each of the 50 pages.
  }, 120_000);
});

describe("the files of a run in a plain folder", () => {
  beforeEach(() => start(localHost()));
  const NO_START = "No commit was recorded for where the run began";

  it("are those its file tools wrote, and the answer says that others may be missing", async () => {
    await writeFile(p("ws", "src", "new.ts"), "n");
    await tool([p("ws", "src", "new.ts")]);
    await tool(["src/main.ts"], { stepRunId: OTHER });
    // A command made it: nothing knows.
    await writeFile(p("ws", "by-a-command.txt"), "c");
    const { entries, incomplete, withheld } = await list();
    expect(entries.map(short)).toEqual([`written src/main.ts by ${OTHER}`, `written src/new.ts by ${STEP}`]);
    expect(incomplete).toContain(NO_START);
    expect(withheld).toBeUndefined();
    expect(entries[0]!.ref).toEqual({ kind: "workspace", runId: h.runs.alice, path: "src/main.ts" });
    // It is no listing of the folder, and nothing was opened or copied.
    expect(await readdir(p("copies")).catch(() => [])).toEqual([]);
  });

  it("have only what a finished call of a kind that writes named", async () => {
    for (const name of ["a", "b", "c", "d", "e"]) await writeFile(p("ws", name), name);
    await tool([p("ws", "a")], { kind: "create" });
    await tool([p("ws", "b")], { kind: "read" });
    await tool([p("ws", "c")], { status: "failed" });
    await tool([p("ws", "d")], { status: "in_progress" });
    await tool([p("ws", "gone")]);
    await tool([p("ws", "src"), p("ws")]);
    expect((await list()).entries.map(short)).toEqual([`written a by ${STEP}`]);
    // What came since is on the next listing.
    await tool([p("ws", "e")]);
    expect((await list()).entries.map(short)).toEqual([`written a by ${STEP}`, `written e by ${STEP}`]);
  });

  it("begin with what was delivered and returned, newest first, and have a delivered file once", async () => {
    await writeFile(p("ws", "src", "report.md"), "r");
    await writeFile(p("ws", "plan.md"), "p");
    await tool([p("ws", "src", "report.md"), p("ws", "plan.md")]);
    await deliver("report", p("ws", "src", "report.md"));
    await picture("shot.png");
    await deliver("plan", p("ws", "first-plan.md"));
    const plan = await deliver("plan", p("ws", "plan.md"));
    await deliver("elsewhere", p("outside", "note.md"));
    const { entries } = await list();
    expect(entries.map(short)).toEqual([
      `artifact elsewhere.md by ${STEP}`,
      `artifact plan.md by ${STEP}`,
      `media shot.png by ${STEP}`,
      `artifact src/report.md by ${STEP}`,
    ]);
    expect(entries[1]!.ref).toEqual({ kind: "artifact", artifactId: plan });
    expect(entries[2]!.ref).toEqual({ kind: "media", runId: h.runs.alice, mediaId: "media-shot.png" });
  });

  it("are where a step was told to put them, and not in the folder of its attempt", async () => {
    // As `planDeliverables` places what a step hands in: under the run and the step, by the file.
    const attempt = (stepRunId: string) => p("ws", "out", ".orrery-attempts", h.runs.alice, stepRunId, "plan.md");
    for (const stepRunId of [STEP, OTHER]) {
      await mkdir(dirname(attempt(stepRunId)), { recursive: true });
      await writeFile(attempt(stepRunId), "p");
      await tool([attempt(stepRunId)], { stepRunId });
      await deliver("plan", attempt(stepRunId), stepRunId);
    }
    // The version before it was handed in as well: it is no other file of the folder.
    expect((await list()).entries.map(short)).toEqual([`artifact out/plan.md by ${OTHER}`]);
  });

  it("have a file once that was reached by its own path and through a link", async () => {
    await symlink("src", p("ws", "linked"));
    await writeFile(p("ws", "src", "other.ts"), "o");
    await tool([p("ws", "linked", "main.ts"), p("ws", "src", "main.ts"), p("ws", "linked", "other.ts")]);
    const { entries } = await list();
    expect(entries.map((entry) => entry.ref)).toEqual([
      { kind: "workspace", runId: h.runs.alice, path: "src/other.ts" },
      { kind: "workspace", runId: h.runs.alice, path: "src/main.ts" },
    ]);
  });

  it("leave out Orrery's own files without a word, and names that cannot be sent with one", async () => {
    await mkdir(p("ws", ".orrery"));
    await writeFile(p("ws", ".orrery", "log"), "SECRET");
    await writeFile(p("ws", "orrery.config.yaml"), "SECRET");
    await writeFile(p("ws", "deploy.key"), "SECRET");
    await writeFile(p("ws", "ok.txt"), "ok");
    await mkdir(p("ws", "src", "inner"));
    await symlink("src/inner", p("ws", "at"));
    await writeFile(p("ws", "src", "key"), "SECRET");
    await tool([".orrery/log", "orrery.config.yaml", "deploy.key", "src/key", "ok.txt"].map((path) => p("ws", path)));
    const before = await list();
    expect(before.entries.map(short)).toEqual([`written ok.txt by ${STEP}`]);
    expect(before.incomplete).not.toMatch(/names/);

    await protect(SECRET);
    await writeFile(p("ws", "two\nlines.txt"), "");
    await writeFile(p("ws", `${SECRET}.txt`), "");
    await tool([p("ws", "two\nlines.txt"), p("ws", `${SECRET}.txt`)]);
    const answer = await h.rpc(h.tokens.alice, FILES_LIST_METHOD, { runId: h.runs.alice, limit: 1 });
    const { entries, incomplete } = await list();
    expect(entries.map(short)).toEqual([`written ok.txt by ${STEP}`]);
    expect(incomplete).toMatch(/Some files are not listed because of what is in their names\.$/);
    expect(JSON.stringify(answer.body)).not.toContain("hunter2");
  });
});

describe("the files of one step", () => {
  it("in a folder it shares are its own and what git calls changed, without what another step wrote", async () => {
    const ws = await startInWorktrees();
    for (const name of ["mine.txt", "theirs.txt", "their-report.md", "by-a-command.txt"])
      await writeFile(join(ws, name), name);
    await tool([join(ws, "mine.txt")]);
    await tool([join(ws, "theirs.txt")], { stepRunId: OTHER });
    await deliver("their report", join(ws, "their-report.md"), OTHER);
    await deliver("my report", join(ws, "my-report.md"));
    await steps(STEP, OTHER);
    expect((await list({ stepRunId: STEP })).entries.map(short)).toEqual([
      `artifact my report.md by ${STEP}`,
      // Nothing says which step the command was of.
      "changed by-a-command.txt",
      `written mine.txt by ${STEP}`,
    ]);
    expect((await list({ stepRunId: "no-such-step" })).entries).toEqual([]);
  });

  it("in a folder it had to itself are named through the step, on its list and on the run's", async () => {
    const ws = await startInWorktrees();
    await mkdir(p("fork"));
    await writeFile(p("fork", "forked.txt"), "f");
    await writeFile(join(ws, "in-the-run.txt"), "r");
    await steps(STEP, OTHER);
    await session(STEP, p("fork"));
    await tool([p("fork", "forked.txt"), join(ws, "in-the-run.txt")]);
    await tool([join(ws, "theirs.txt")], { stepRunId: OTHER });
    const forked = { kind: "workspace", runId: h.runs.alice, stepRunId: STEP, path: "forked.txt" };
    for (const params of [{}, { stepRunId: STEP }]) {
      const { entries, incomplete } = await list(params);
      expect(entries.map(short)).toEqual([`written in-the-run.txt by ${STEP}`, `written forked.txt by ${STEP}`]);
      expect(entries[1]!.ref).toEqual(forked);
      expect(incomplete).toBe(
        "Files that a command made or changed in a folder that a step had to itself are not listed.",
      );
    }
  });
});

describe("a caller of `files.list`", () => {
  it("without the rights to a workspace sees artifacts and pictures only, and is told the rest is withheld", async () => {
    await start(localHost());
    await writeFile(p("ws", "written.txt"), "w");
    await tool([p("ws", "written.txt")]);
    await deliver("report");
    await picture("shot.png");
    const { token } = await h.credentials.issue({
      principal: "alice",
      permissions: ["runs.read", "artifacts.read"],
      scope: { workflows: "*", runs: "owned" },
    });
    vi.mocked(reads.look!).mockClear();
    const answer = await list({}, token);
    expect(answer.entries.map(({ source }) => source)).toEqual(["media", "artifact"]);
    expect(answer).toMatchObject({ withheld: true });
    expect(answer.incomplete).toBeUndefined();
    expect(JSON.stringify(answer)).not.toContain("written.txt");
    expect(reads.look).not.toHaveBeenCalled();
    // On every page, and with the rights the file is there.
    expect(await list({ limit: 1 }, token)).toMatchObject({ withheld: true, nextCursor: expect.any(String) as string });
    expect((await list()).entries.map(({ source }) => source)).toEqual(["media", "artifact", "written"]);
    // A cursor of a caller with the rights gives one without them nothing more.
    const cursor = (await list({ limit: 2 })).nextCursor!;
    expect(await list({ cursor }, token)).toEqual({ entries: [], withheld: true });
  });

  it("needs `artifacts.read`, and hears of a run it may not see what it hears of one that is not there", async () => {
    await start(localHost());
    expect((await failure({}, h.tokens.runsOnly))?.code).toBe("AUTH_FORBIDDEN");
    const hidden = await failure({ runId: h.runs.bob });
    const nowhere = await failure({ runId: "run-that-is-not" });
    expect(hidden).toEqual({
      ...nowhere,
      message: nowhere!.message.replace("run-that-is-not", h.runs.bob),
      details: { runId: h.runs.bob },
    });
    expect(hidden?.code).toBe("RUN_NOT_FOUND");
    for (const runId of ["../store", "a/b", ".."])
      expect((await failure({ runId }, h.tokens.owner))?.code).toBe("RUN_NOT_FOUND");
  });

  it("is written to the audit log once a minute for each run, with no name of a file", async () => {
    await start(localHost());
    await writeFile(p("ws", "named-in-no-log.txt"), "w");
    await tool([p("ws", "named-in-no-log.txt")]);
    const listings = () => h.audit.records.filter((record) => record.operation === FILES_LIST_METHOD);
    for (let n = 0; n < 3; n++) await all({ limit: 1 });
    expect(listings()).toEqual([
      expect.objectContaining({ event: "operation", outcome: "succeeded", target: { runId: h.runs.alice } }),
    ]);
    await list({ runId: h.runs.alice }, h.tokens.owner);
    await list({ runId: h.runs.bob }, h.tokens.owner);
    expect(listings().map(({ actor, target }) => [actor?.principal, target?.runId])).toEqual([
      ["alice", h.runs.alice],
      ["owner", h.runs.alice],
      ["owner", h.runs.bob],
    ]);
    expect(JSON.stringify(h.audit.records)).not.toContain("named-in-no-log");
    // Every refusal is, as of any method.
    await failure({ runId: h.runs.bob });
    await failure({ runId: h.runs.bob });
    expect(listings().filter(({ event }) => event === "authz.denied")).toHaveLength(2);
  });

  it("is no phone and no dashboard page, and without the flag nobody", async () => {
    await start(localHost());
    expect(Object.keys(MOBILE_OPERATIONS)).not.toContain(FILES_LIST_METHOD);
    const methods = async () =>
      (
        (await h.rpc(h.tokens.alice, "hello", { client: "test", protocol: PROTOCOL_VERSION })).body.result as {
          methods: string[];
        }
      ).methods;
    expect(await methods()).toContain(FILES_LIST_METHOD);
    await h.close();
    vi.stubEnv("ORRERY_INCUBATING", "");
    await start(localHost());
    expect(await methods()).not.toContain(FILES_LIST_METHOD);
    expect((await failure({}))?.code).toBe("PROTOCOL_METHOD");
  });
});

describe("the pages of `files.list`", () => {
  it("neither repeat nor lose a file that did not change while others came, went and were delivered", async () => {
    const ws = await startInWorktrees();
    const stay = Array.from({ length: 30 }, (_, n) => `stays-${String(n).padStart(2, "0")}.txt`);
    for (const name of stay) await writeFile(join(ws, name), name);
    await tool(stay.filter((_, n) => n % 3 === 0).map((name) => join(ws, name)));
    for (let n = 0; n < 5; n++) await deliver(`delivered ${n}`);
    let round = 0;
    const { entries } = await all({ limit: 4 }, h.tokens.alice, async () => {
      round++;
      await writeFile(join(ws, `a-new-${round}.txt`), "");
      await writeFile(join(ws, `z-new-${round}.txt`), "");
      await rm(join(ws, `a-new-${round - 1}.txt`), { force: true });
      await deliver(`delivered later ${round}`);
      // One that was not listed yet is delivered meanwhile: this listing goes on with it as it was.
      if (round === 2) await deliver("delivered later", join(ws, "stays-29.txt"));
    });
    const names = entries.map(({ name }) => name);
    expect(names.filter((name) => name.startsWith("stays-"))).toEqual(stay);
    expect(names.filter((name) => name.startsWith("delivered"))).toEqual(
      [4, 3, 2, 1, 0].map((n) => `delivered ${n}.md`),
    );
    expect(new Set(names).size).toBe(names.length);
  });

  it("stop at the next one when the credential is revoked in between", async () => {
    await start(localHost());
    for (const name of ["a.txt", "b.txt"]) await writeFile(p("ws", name), name);
    await tool(["a.txt", "b.txt"].map((name) => p("ws", name)));
    const { nextCursor } = await list({ limit: 1 });
    await h.credentials.revoke(h.ids.alice);
    expect(await failure({ cursor: nextCursor! })).toMatchObject({ code: "AUTH_INVALID" });
  });

  it("go on only from a cursor this daemon gave for the same run and step", async () => {
    await start(localHost());
    for (const name of ["a.txt", "b.txt", `${SECRET}.txt`]) await writeFile(p("ws", name), name);
    await tool(["a.txt", "b.txt"].map((name) => p("ws", name)));
    const { nextCursor } = await list({ limit: 1 });
    expect((await list({ cursor: nextCursor! })).entries.map(({ name }) => name)).toEqual(["b.txt"]);
    // It holds the name of the last file looked at, and says nothing of it.
    expect(Buffer.from(nextCursor!, "base64url").toString("latin1")).not.toContain("a.txt");
    const broken = Buffer.from(nextCursor!, "base64url");
    broken[broken.length - 1]! ^= 1;
    for (const params of [
      { cursor: nextCursor!, stepRunId: Object.keys((await h.orchestrator.getState(h.runs.alice)).steps)[0] },
      { cursor: broken.toString("base64url") },
      { cursor: "eyJ1cFRvIjoxfQ" },
      { cursor: "x" },
      { cursor: nextCursor!.slice(0, 12) },
    ])
      expect(await failure(params)).toMatchObject({ code: "PROTOCOL_MESSAGE" });
    expect(
      (await h.rpc(h.tokens.owner, FILES_LIST_METHOD, { runId: h.runs.bob, cursor: nextCursor })).body.error?.code,
    ).toBe("PROTOCOL_MESSAGE");
  });

  it("hold at most 200 entries", async () => {
    await start(localHost());
    expect((await failure({ limit: 201 }))?.code).toBe("PROTOCOL_MESSAGE");
  });
});

describe("the host of a run", () => {
  it.runIf(process.platform === "linux")("may be an SSH host, with the same answer", async () => {
    const bootstrap =
      'import sys;n=int(sys.stdin.buffer.readline());exec(compile(sys.stdin.buffer.read(n),"orrery-owned-fs","exec"))';
    const host = new SshHost(
      HostSpecSchema.parse({ id: "local", type: "ssh", host: "invalid", sshBinary: "orrery-no-such-ssh" }) as never,
      {
        sftp: false,
        openOwnedHelper: () => spawn("python3", ["-I", "-u", "-c", bootstrap], { stdio: ["pipe", "pipe", "pipe"] }),
      },
    );
    closing.push(() => host.close());
    await start(host);
    await symlink("/etc/passwd", p("ws", "out"));
    await mkdir(p("ws", "src", "inner"));
    await symlink("src/inner", p("ws", "at"));
    await writeFile(p("ws", "src", "key"), "SECRET");
    await tool([p("ws", "src", "main.ts"), p("ws", "out"), p("ws", "nothing"), p("ws", "src", "key")]);
    const { entries } = await list();
    expect(entries.map(short)).toEqual([`written src/main.ts by ${STEP}`]);
    const answer = await h.rpc(h.tokens.alice, "files.stat", { ref: entries[0]!.ref });
    expect(FilesStatResultSchema.parse(answer.body.result).file).toMatchObject({ size: entries[0]!.size });
  });

  it("that serves no file of a workspace has none on the list, and the answer says so", async () => {
    const host = new SshHost(
      HostSpecSchema.parse({ id: "local", type: "ssh", host: "invalid", sshBinary: "orrery-no-such-ssh" }) as never,
      { ownedHelper: false },
    );
    closing.push(() => host.close());
    await start(host);
    await deliver("report");
    await tool([p("ws", "src", "main.ts")]);
    const { entries, incomplete } = await list();
    expect(entries.map(short)).toEqual([`artifact report.md by ${STEP}`]);
    expect(incomplete).toMatch(/cannot look into the folder the run worked in/);
  });

  it("is asked whether it serves files of a folder before git is run there, also when no tool wrote any", async () => {
    const ws = await startInWorktrees();
    const { look, changes } = reads;
    const none = async (why: RegExp) => {
      vi.mocked(changes!).mockClear();
      expect(await list()).toEqual({ entries: [], incomplete: expect.stringMatching(why) });
      expect(changes).not.toHaveBeenCalled();
    };
    // Nothing changed: an empty list that is whole.
    expect(await list()).toEqual({ entries: [] });
    expect(changes).toHaveBeenLastCalledWith(expect.objectContaining({ rootMayBeLink: false }), expect.anything());
    vi.mocked(look!).mockResolvedValueOnce({ outcome: "unsupported", detail: "not here" });
    await none(/cannot look into the folder the run worked in/);
    // All that a tool wrote is filtered by name, and git has a file to name.
    await writeFile(join(ws, "made.txt"), "m");
    await tool([join(ws, "a\nb.txt")]);
    vi.mocked(look!).mockResolvedValueOnce({ outcome: "unsupported", detail: "not here" });
    await none(/cannot look into the folder the run worked in/);
    expect((await list()).entries.map(short)).toEqual(["changed made.txt"]);
    // A link that took the folder's place, to another checkout with changes, and then nothing there.
    await rename(ws, `${ws}-was`);
    await symlink(p("repo"), ws);
    await writeFile(p("repo", "elsewhere.txt"), "e");
    await none(/The folder the run worked in is not there any more/);
    await unlink(ws);
    await none(/The folder the run worked in is not there any more/);
  });

  it("that cannot open a folder takes only the files there off the list, and names no path", async () => {
    await start(localHost());
    await deliver("report");
    const long = p("n".repeat(300));
    await steps(STEP, OTHER);
    await tool([p("ws", "src", "main.ts")]);
    await session(OTHER, long);
    await tool([join(long, "a.txt")], { stepRunId: OTHER });
    const { entries, incomplete } = await list();
    expect(entries.map(short)).toEqual([`artifact report.md by ${STEP}`, `written src/main.ts by ${STEP}`]);
    expect(incomplete).toMatch(/A folder the run worked in could not be read/);
    expect(incomplete).not.toContain(dir);
  });

  it("that gives a time no date has lists the file without one", async () => {
    await start(localHost());
    await tool([p("ws", "src", "main.ts"), p("ws", "was-there.txt")]);
    const { look } = reads;
    vi.mocked(look!).mockImplementation(async (request) => {
      const answer = await localFileSystem.workspace!.look!(request);
      if (answer.outcome === "looked" && answer.files[0]) answer.files[0] = { ...answer.files[0], changedAt: 9e15 };
      return answer;
    });
    const { entries } = await list();
    expect(entries.map(({ name, at }) => [name, at === undefined])).toEqual([
      ["main.ts", true],
      ["was-there.txt", false],
    ]);
  });

  it("that does not answer takes only its own files off the list", async () => {
    await start(localHost());
    await deliver("report");
    await tool([p("ws", "src", "main.ts")]);
    vi.mocked(reads.look!).mockRejectedValue(new OrreryError("AGENT_TRANSPORT", `lost ${p("ws")}`));
    const { entries, incomplete } = await list();
    expect(entries.map(short)).toEqual([`artifact report.md by ${STEP}`]);
    expect(incomplete).toMatch(/The host the run worked on did not answer/);
    expect(incomplete).not.toContain(dir);
  });
});
