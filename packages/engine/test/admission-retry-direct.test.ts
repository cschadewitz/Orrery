import { afterEach, describe, expect, it, vi } from "vitest";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { execFileSync } from "node:child_process";
import { readdir, readFile } from "node:fs/promises";
import { LocalHost } from "@orrery/agents";
import { GitWorktreeProvider } from "../src/workspace/git-worktree.js";
import { OrreryError } from "@orrery/core";
import { FileExecutionStore } from "@orrery/store";
import { FileRetryClaimStore } from "../../store/src/admission-retry-store.js";
import { RegisteredRetryClaims } from "../src/admission-retry.js";
import { DirectAdmissionService, type DirectCapturedLaunch } from "../src/direct-admission.js";
import type { LaunchSelection } from "../src/configuration-generation.js";
import { readAdmissionExecutionStatus } from "../src/admission-execution.js";
import { submissionFixture } from "./request-submission-fixture.js";
import type {
  DirectAdmissionAuthority,
  DirectAdmissionCommand,
  GitRefAllowance,
} from "../../core/src/model/admission-retry.js";
const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
async function fixture(
  failAt?: "inputs" | "created" | "ownership" | "publication",
  isolated = false,
  allowedRefs: string[] = ["refs/heads/*"],
) {
  const f = submissionFixture();
  const dir = await mkdtemp(join(tmpdir(), "orrery-direct-"));
  dirs.push(dir);
  if (isolated) {
    execFileSync("git", ["init", "-q", "-b", "main"], {
      cwd: dir,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    execFileSync(
      "git",
      ["-c", "user.name=test", "-c", "user.email=test@example.invalid", "commit", "--allow-empty", "-qm", "base"],
      { cwd: dir, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] },
    );
    f.orc.workspaceProvider = new GitWorktreeProvider({
      host: new LocalHost({ id: "local", type: "local" }),
      repo: dir,
      worktreeRoot: join(dir, "trees"),
      isolateRoots: true,
      allowedRefs,
    });
  }
  const faults = {
    conflict: () => new OrreryError("RUN_STATE", "conflict"),
    limit: () => new OrreryError("RUN_STATE", "limit"),
  };
  const store = new FileRetryClaimStore({ storeDir: dir, execution: new FileExecutionStore(dir), faults });
  const claims = new RegisteredRetryClaims(store, faults);
  let fail = true;
  if (failAt === "publication") {
    const append = f.stores.events.append.bind(f.stores.events);
    vi.spyOn(f.stores.events, "append").mockImplementation(async (event) => {
      if (event.type === "run.created") throw new Error("before publication");
      return append(event);
    });
  }
  await f.ready();
  const baseLaunch = await f.generations.captureLaunch({ purpose: "workflow", workflowId: "program" });
  if (failAt === "inputs") {
    const putInputs = f.stores.execution.putInputs.bind(f.stores.execution);
    vi.spyOn(f.stores.execution, "putInputs").mockImplementation(async (inputs) => {
      await putInputs(inputs);
      if (fail && inputs.runId.startsWith("run_")) {
        fail = false;
        throw new Error("crash");
      }
    });
  }
  const start = vi.fn<DirectCapturedLaunch["startRun"]>(async (options) => {
    const runId = await baseLaunch.startRun(options);
    if (fail && failAt === "created") {
      fail = false;
      throw new Error("crash");
    }
    return runId;
  });
  const launch: DirectCapturedLaunch = { ...baseLaunch, startRun: start };
  const capture = vi.fn(async (_selection: LaunchSelection) => launch),
    restore = vi.fn(async () => launch);
  const authority: DirectAdmissionAuthority = {
    workspaceId: f.authority.workspaceId,
    actor: f.authority.actor,
    authorize: async () => {},
    verifyRunAdmitted: (runId) => f.authority.verifyRunAdmitted!(runId),
    onRunAdmitted: vi.fn(async (id) => {
      if (fail && failAt === "ownership") {
        fail = false;
        throw new Error("crash");
      }
      await f.authority.onRunAdmitted(id);
    }),
  };
  const service = new DirectAdmissionService({
    orchestrator: f.orc,
    retries: claims,
    captureLaunch: capture,
    restoreLaunch: restore,
  });
  const scope = {
    principalId: authority.actor.principalId,
    workspaceId: authority.workspaceId,
    authorize: async () => {
      await authority.authorize({ workflowId: "program" });
    },
  };
  return { ...f, dir, claims, service, authority, start, capture, restore, scope };
}
it("admits a direct run without fabricating a Request or driving execution; retries retain identity", async () => {
  const f = await fixture();
  const first = await f.service.admitRun({ workflowId: "program" }, { idempotencyKey: "intent" }, f.authority);
  expect(first).toMatchObject({ state: "resolved", result: { state: "accepted" } });
  expect(await f.stores.requests.list()).toEqual([]);
  const ids = await f.orc.listRuns();
  expect(ids).toHaveLength(1);
  expect((await f.orc.getState(ids[0]!)).run.status).toBe("created");
  expect(f.owners.get(ids[0]!)).toBe("owner");
  await f.orc.run(ids[0]!);
  const events = (await f.orc.events(ids[0]!)).length;
  expect(
    await f.service.admitRun({ workflowId: "program", vars: {} }, { idempotencyKey: "intent" }, f.authority),
  ).toEqual({ ...first, replayed: true });
  expect((await f.orc.events(ids[0]!)).length).toBe(events);
  // Fresh validation and preparation each capture; accepted replay does neither.
  expect(f.capture).toHaveBeenCalledTimes(2);
  expect(f.start).toHaveBeenCalledTimes(1);
});

it("takes a generation from before a restart only from the coordinator's approved action (#2677)", async () => {
  const f = await fixture();
  const command = { workflowId: "program", expectedConfigGeneration: "gen" };
  const ask = async (attribution?: "verified" | "caller-reported") => {
    const from = {
      workspaceId: "11111111-1111-4111-8111-111111111111",
      threadId: "thr_01JZZZZZZZZZZZZZZZZZZZZZZZ",
      actionId: "act_1",
    };
    f.capture.mockClear();
    const asked = attribution ? { ...command, coordinator: { ...from, attribution } } : command;
    await f.service.admitRun(asked, { idempotencyKey: attribution ?? "person" }, f.authority);
    return f.capture.mock.calls.map(([selection]) => selection.acrossRestart);
  };
  expect(await ask()).toEqual([false, false]);
  // Another daemon's coordinator, through the credential it holds here, is a client like any other.
  expect(await ask("caller-reported")).toEqual([false, false]);
  expect(await ask("verified")).toEqual([true, true]);
});

it("records an admission's turn limit with the run (#2443), and a replay must state the same one", async () => {
  vi.stubEnv("ORRERY_INCUBATING", "one-off-workflows");
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  try {
    const f = await fixture();
    const command = { workflowId: "program", turnLimit: { max: 7 } };
    const first = await f.service.admitRun(command, { idempotencyKey: "limited" }, f.authority);
    expect(first).toMatchObject({ state: "resolved", result: { state: "accepted" } });
    const [runId] = await f.orc.listRuns();
    expect(await f.orc.turnLimitState(runId!)).toEqual({ max: 7, allowed: 7, used: 0, stopped: false });
    expect(await f.service.admitRun(command, { idempotencyKey: "limited" }, f.authority)).toMatchObject({
      replayed: true,
    });
    await expect(
      f.service.admitRun({ ...command, turnLimit: { max: 8 } }, { idempotencyKey: "limited" }, f.authority),
    ).rejects.toMatchObject({ message: "conflict" });
  } finally {
    vi.unstubAllEnvs();
  }
});

it("isolated duplicate admissions retain one workspace and never repeat execution after acknowledgement loss", async () => {
  const f = await fixture(undefined, true);
  const command = {
    workflowId: "program",
    vars: { repo: "/untrusted", workspace: "/untrusted", branchPrefix: "untrusted/" },
  };
  const first = await f.service.admitRun(command, { idempotencyKey: "owned-root" }, f.authority);
  expect(first).toMatchObject({ state: "resolved", result: { state: "accepted" } });
  const [runId] = await f.orc.listRuns();
  const workspace = (await f.orc.getState(runId!)).run.workspace;
  expect(workspace.cwd).toBe(join(f.dir, "trees", runId!));
  expect(workspace.branch).toBe(`orrery/roots/${runId}`);
  const duplicate = await Promise.all(
    [1, 2].map(() => f.service.admitRun(command, { idempotencyKey: "owned-root" }, f.authority)),
  );
  expect(duplicate).toEqual([
    { ...first, replayed: true },
    { ...first, replayed: true },
  ]);
  await f.orc.run(runId!);
  await f.orc.run(runId!);
  expect((await f.orc.events(runId!)).filter((event) => event.type === "run.started")).toHaveLength(1);
  expect(f.start).toHaveBeenCalledTimes(1);
  expect(await f.stores.requests.list()).toEqual([]);
  expect(await f.stores.workItems.list()).toEqual([]);
});

it("names a base branch the repository does not have, and reserves nothing for the run (#2673)", async () => {
  const f = await fixture(undefined, true);
  const workspaces = (baseBranch?: string) =>
    new GitWorktreeProvider({
      host: new LocalHost({ id: "local", type: "local" }),
      repo: f.dir,
      worktreeRoot: join(f.dir, "trees"),
      isolateRoots: true,
      ...(baseBranch !== undefined ? { baseBranch } : {}),
    });
  const admit = () => f.service.admitRun({ workflowId: "program" }, { idempotencyKey: "base" }, f.authority);
  f.orc.workspaceProvider = workspaces("mian");
  await expect(admit()).rejects.toMatchObject({
    code: "CONFIG_INVALID",
    message: expect.stringMatching(/base branch 'mian' was not found in its repository.*workspace\.baseBranch/),
    details: { path: "workspace.baseBranch", baseBranch: "mian" },
  });
  expect(f.start).not.toHaveBeenCalled();
  expect(await f.orc.listRuns()).toEqual([]);
  // Nothing was claimed: the same key starts the run once the branch is put right.
  f.orc.workspaceProvider = workspaces();
  expect(await admit()).toMatchObject({ state: "resolved", result: { state: "accepted" } });
});

it("keeps exact owned receipt and private-input guard after provisioning but before publication", async () => {
  const f = await fixture("publication", true);
  const first = await f.service.admitRun({ workflowId: "program" }, { idempotencyKey: "failed-root" }, f.authority);
  if (first.state !== "resolved" || first.result.state !== "recoverable-failure") throw new Error("expected failure");
  const runId = first.result.runId!;
  const receiptPath = join(f.dir, ".git", "orca-root-workspaces", `${runId}.json`); // rename-keep: persisted name kept on purpose
  const receipt = await readFile(receiptPath, "utf8");
  expect(JSON.parse(receipt)).toMatchObject({ runId, repo: f.dir, path: join(f.dir, "trees", runId) });
  expect(await f.stores.execution.getInputs(runId)).toBeDefined();
  const result = await f.service.withRetryAuthority(f.authority, () => f.claims.reconcile(first.operationId, f.scope));
  expect(result).toMatchObject({ operationId: first.operationId, result: { state: "recoverable-failure", runId } });
  expect(await readFile(receiptPath, "utf8")).toBe(receipt);
  expect(f.start).toHaveBeenCalledTimes(1);
  expect(await f.orc.listRuns()).toEqual([]);
});
it("reconciles original run after ownership interruption", async () => {
  const boundary = "ownership";
  const f = await fixture(boundary);
  const first = await f.service.admitRun({ workflowId: "program" }, { idempotencyKey: "intent" }, f.authority);
  expect(first).toMatchObject({ state: "resolved", result: { state: "recoverable-failure" } });
  const result = await f.service.withRetryAuthority(f.authority, () => f.claims.reconcile(first.operationId, f.scope));
  expect(result).toMatchObject({ state: "resolved", result: { state: "accepted" } });
  expect(f.start).toHaveBeenCalledTimes(1);
  expect(f.restore).not.toHaveBeenCalled();
  expect(await f.orc.listRuns()).toHaveLength(1);
});
it("does not repeat uncertain workspace provisioning after private input persistence", async () => {
  const f = await fixture("inputs");
  const first = await f.service.admitRun({ workflowId: "program" }, { idempotencyKey: "intent" }, f.authority);
  const result = await f.service.withRetryAuthority(f.authority, () => f.claims.reconcile(first.operationId, f.scope));
  expect(result).toMatchObject({ state: "resolved", result: { state: "recoverable-failure" } });
  expect(f.start).toHaveBeenCalledTimes(1);
  expect(await f.orc.listRuns()).toEqual([]);
});

it("finishes a policy publish interrupted after the root was created, from the reservation (#2151)", async () => {
  const f = await fixture("created");
  const first = await f.service.admitRun({ workflowId: "program" }, { idempotencyKey: "intent" }, f.authority);
  if (first.state !== "resolved" || first.result.state !== "recoverable-failure" || !first.result.runId)
    throw new Error(JSON.stringify(first));
  const runId = first.result.runId;
  // The root exists with its creation alone and no policy: nothing may attach to it yet.
  expect(await f.stores.events.lastSeq(runId)).toBe(0);
  expect(await f.stores.execution.getGeneration(`admission-execution-intent:${runId}`)).toBeDefined();
  expect(await readAdmissionExecutionStatus(f.stores, runId)).toEqual({ state: "unknown" });
  // Reconciling publishes the policy reserved before the run existed and accepts the same run.
  const reconciled = await f.service.withRetryAuthority(f.authority, () =>
    f.claims.reconcile(first.operationId, f.scope),
  );
  expect(reconciled).toMatchObject({
    operationId: first.operationId,
    state: "resolved",
    result: { state: "accepted", runId },
  });
  expect(await f.service.admitRun({ workflowId: "program" }, { idempotencyKey: "intent" }, f.authority)).toEqual({
    ...reconciled,
    replayed: true,
  });
  expect(f.start).toHaveBeenCalledTimes(1);
  expect(f.restore).not.toHaveBeenCalled();
  expect(await f.orc.listRuns()).toEqual([runId]);
  const done = await f.orc.run(runId);
  expect(done.run.status, JSON.stringify(done.run.error)).toBe("completed");
});

it("keeps a root created without a reservation unaccepted: no policy is written after the fact", async () => {
  const f = await fixture("created");
  // As a worker from before #2151 admits: it writes no reservation.
  const put = f.stores.execution.putGeneration.bind(f.stores.execution);
  const spy = vi.spyOn(f.stores.execution, "putGeneration").mockImplementation(async (id, value) => {
    if (!id.startsWith("admission-execution-intent:")) await put(id, value);
  });
  const first = await f.service.admitRun({ workflowId: "program" }, { idempotencyKey: "intent" }, f.authority);
  if (first.state !== "resolved" || first.result.state !== "recoverable-failure" || !first.result.runId)
    throw new Error(JSON.stringify(first));
  const runId = first.result.runId;
  spy.mockRestore();
  const reconciled = await f.service.withRetryAuthority(f.authority, () =>
    f.claims.reconcile(first.operationId, f.scope),
  );
  expect(reconciled).toMatchObject({ state: "resolved", result: { state: "recoverable-failure", runId } });
  expect(await f.stores.execution.getGeneration(`admission-execution-policy:${runId}`)).toBeUndefined();
  expect(await readAdmissionExecutionStatus(f.stores, runId)).toEqual({ state: "unknown" });
  expect(f.start).toHaveBeenCalledTimes(1);
});
it("still accepts a root whose policy was published without a reservation", async () => {
  const f = await fixture("ownership");
  const first = await f.service.admitRun({ workflowId: "program" }, { idempotencyKey: "intent" }, f.authority);
  expect(first).toMatchObject({ state: "resolved", result: { state: "recoverable-failure" } });
  // As a worker from before #2151 left it: the policy published, no reservation beside it.
  const get = f.stores.execution.getGeneration.bind(f.stores.execution);
  vi.spyOn(f.stores.execution, "getGeneration").mockImplementation(async (id) =>
    id.startsWith("admission-execution-intent:") ? undefined : get(id),
  );
  const reconciled = await f.service.withRetryAuthority(f.authority, () =>
    f.claims.reconcile(first.operationId, f.scope),
  );
  expect(reconciled).toMatchObject({ state: "resolved", result: { state: "accepted" } });
  expect(f.start).toHaveBeenCalledTimes(1);
});
it("refuses a reservation that names another binding, even with the root created", async () => {
  const f = await fixture("created");
  const put = f.stores.execution.putGeneration.bind(f.stores.execution);
  const spy = vi.spyOn(f.stores.execution, "putGeneration").mockImplementation(async (id, value) => {
    const intent = value as { binding: Record<string, unknown> };
    await put(
      id,
      id.startsWith("admission-execution-intent:")
        ? { ...intent, binding: { ...intent.binding, workspaceId: "another-workspace" } }
        : value,
    );
  });
  const first = await f.service.admitRun({ workflowId: "program" }, { idempotencyKey: "intent" }, f.authority);
  if (first.state !== "resolved" || first.result.state !== "recoverable-failure" || !first.result.runId)
    throw new Error(JSON.stringify(first));
  spy.mockRestore();
  const reconciled = await f.service.withRetryAuthority(f.authority, () =>
    f.claims.reconcile(first.operationId, f.scope),
  );
  expect(reconciled).toMatchObject({ state: "resolved", result: { state: "recoverable-failure" } });
  expect(await f.stores.execution.getGeneration(`admission-execution-policy:${first.result.runId}`)).toBeUndefined();
});

it("records a stated origin on the admitted run, and a key replayed with another origin conflicts (#883)", async () => {
  const f = await fixture();
  const origin = {
    workspaceId: "8c1f2d3e-0a4b-4c5d-8e6f-7a8b9c0d1e2f",
    runId: "run_01JD0000000000000000000000",
    stepRunId: "step_01JD0000000000000000000000",
  };
  const first = await f.service.admitRun({ workflowId: "program", origin }, { idempotencyKey: "origin" }, f.authority);
  expect(first).toMatchObject({ state: "resolved", result: { state: "accepted" } });
  const runId = (first as { result: { runId: string } }).result.runId;
  expect((await f.orc.getState(runId)).run.origin).toEqual(origin);
  // The same key and origin replay the admission; another origin is another command.
  await expect(
    f.service.admitRun({ workflowId: "program", origin }, { idempotencyKey: "origin" }, f.authority),
  ).resolves.toMatchObject({ replayed: true });
  await expect(
    f.service.admitRun(
      { workflowId: "program", origin: { ...origin, runId: "run_01JD0000000000000000000009" } },
      { idempotencyKey: "origin" },
      f.authority,
    ),
  ).rejects.toThrow("conflict");
  expect(await f.orc.listRuns()).toHaveLength(1);
  // Execution's first-attachment fence checks the origin the admission recorded.
  await f.orc.run(runId);
  const after = (await f.orc.getState(runId)).run;
  expect(after).toMatchObject({ status: "completed" });
});

it("refuses a named git ref the workspace cannot check out, before anything is admitted (#883)", async () => {
  const f = await fixture();
  await expect(
    f.service.admitRun({ workflowId: "program", gitRef: "refs/heads/feature" }, { idempotencyKey: "ref" }, f.authority),
  ).rejects.toMatchObject({ code: "NOT_SUPPORTED", details: { gitRef: "refs/heads/feature" } });
  expect(await f.orc.listRuns()).toEqual([]);
  expect(f.start).not.toHaveBeenCalled();
});

const git = (cwd: string, ...args: string[]) =>
  execFileSync("git", args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
/** An isolated-roots fixture whose `origin` has `refs/heads/feature`, and a way to move it. */
async function refFixture(allowedRefs?: string[]) {
  const f = await fixture(undefined, true, allowedRefs);
  const upstream = join(f.dir, "..", `${f.dir.split("/").pop()}-upstream.git`);
  dirs.push(upstream);
  git(f.dir, "clone", "-q", "--bare", f.dir, upstream);
  git(upstream, "branch", "feature", "main");
  git(f.dir, "remote", "add", "origin", upstream);
  const original = git(upstream, "rev-parse", "feature");
  const moved = git(
    f.dir,
    "-c",
    "user.name=test",
    "-c",
    "user.email=test@example.invalid",
    "commit-tree",
    "HEAD^{tree}",
    "-p",
    "HEAD",
    "-m",
    "moved",
  );
  git(f.dir, "push", "-q", "origin", `${moved}:refs/heads/moved-source`);
  const moveTo = (commit: string) => git(upstream, "update-ref", "refs/heads/feature", commit);
  const receipts = () => readdir(join(f.dir, ".git", "orca-root-workspaces")).catch(() => [] as string[]); // rename-keep: persisted name kept on purpose
  return { ...f, upstream, original, moved, moveTo, receipts };
}

it("admits a root run on its own checkout of a named git ref, and attaches it (#883)", async () => {
  const f = await fixture(undefined, true);
  const run = git;
  const upstream = join(f.dir, "..", `${f.dir.split("/").pop()}-upstream.git`);
  dirs.push(upstream);
  run(f.dir, "clone", "-q", "--bare", f.dir, upstream);
  run(upstream, "branch", "feature", "main");
  run(f.dir, "remote", "add", "origin", upstream);
  const admitted = await f.service.admitRun(
    { workflowId: "program", gitRef: "refs/heads/feature" },
    { idempotencyKey: "ref-ok" },
    f.authority,
  );
  expect(admitted).toMatchObject({ state: "resolved", result: { state: "accepted" } });
  const runId = (admitted as { result: { runId: string } }).result.runId;
  const workspace = (await f.orc.getState(runId)).run.workspace;
  const head = run(upstream, "rev-parse", "feature");
  expect(workspace.rootProvisioning).toMatchObject({ runId, ref: "refs/heads/feature", refObject: head });
  expect(run(workspace.cwd, "rev-parse", "HEAD")).toBe(head);
  await f.orc.run(runId);
  const after = (await f.orc.getState(runId)).run;
  expect(after).toMatchObject({ status: "completed" });
});

it("refuses a run whose ref moved after runs.admit checked it, finally, never checking out the new commit (#883, #956)", async () => {
  const f = await refFixture();
  const provider = f.orc.workspaceProvider as GitWorktreeProvider;
  const checkRef = provider.checkRef.bind(provider);
  let checks = 0;
  vi.spyOn(provider, "checkRef").mockImplementation(async (ref) => {
    const object = await checkRef(ref);
    // The intake check and the reserved preparation's check pass; then the ref moves on the
    // remote before creation provisions it.
    if (++checks === 2) f.moveTo(f.moved);
    return object;
  });
  const admitted = await f.service.admitRun(
    { workflowId: "program", gitRef: "refs/heads/feature" },
    { idempotencyKey: "ref-moved" },
    f.authority,
  );
  // A distinct, final failure naming the ref (#956), not an incomplete admission to reconcile.
  const final = {
    state: "recoverable-failure",
    failure: { code: "GIT_REF_MOVED", message: expect.stringContaining("refs/heads/feature") },
  };
  expect(admitted).toMatchObject({ state: "resolved", result: final });
  // Creation was asked for exactly the object admission pinned, and refused the moved ref.
  expect(f.start).toHaveBeenCalledTimes(1);
  expect(f.start.mock.calls[0]![0]).toMatchObject({ gitRef: "refs/heads/feature", gitRefObject: f.original });
  expect(await f.orc.listRuns()).toEqual([]);
  expect(await f.receipts()).toEqual([]);
  // Reconciling answers the same refusal and creates nothing, even once the ref is back where
  // it was pinned: the reserved run is never created under this key.
  const reconcile = () =>
    f.service.withRetryAuthority(f.authority, () => f.claims.reconcile(admitted.operationId, f.scope));
  expect(await reconcile()).toMatchObject({ state: "resolved", result: final });
  f.moveTo(f.original);
  expect(await reconcile()).toMatchObject({ state: "resolved", result: final });
  expect(f.start).toHaveBeenCalledTimes(1);
  // Admitting again under the same key replays it too.
  expect(
    await f.service.admitRun(
      { workflowId: "program", gitRef: "refs/heads/feature" },
      { idempotencyKey: "ref-moved" },
      f.authority,
    ),
  ).toMatchObject({ state: "resolved", result: final });
  // Across a rollback to a worker that does not read the refusal (#956 review): the record is
  // the reserved run's private inputs, which every reserving version already treats as "never
  // create this run here". Its recovery answers only the reconcile failure ...
  const reserved = (admitted as { result: { runId: string } }).result.runId;
  const unaware = vi.spyOn(f.service as unknown as { refused(): Promise<unknown> }, "refused");
  unaware.mockResolvedValue(undefined);
  expect(await reconcile()).toMatchObject({
    state: "resolved",
    result: { state: "recoverable-failure", runId: reserved, failure: { code: "RUN_STATE" } },
  });
  unaware.mockRestore();
  expect(f.start).toHaveBeenCalledTimes(1);
  // ... and its creation of the reserved run, the one path that could make it, refuses.
  await expect(f.orc.startRun({ workflowId: "program", admissionRunId: reserved })).rejects.toMatchObject({
    code: "RUN_STATE",
  });
  expect(await f.orc.listRuns()).toEqual([]);
  // Back on this version, reconciling answers the final refusal again.
  expect(await reconcile()).toMatchObject({ state: "resolved", result: final });
  expect(await f.orc.listRuns()).toEqual([]);
  f.moveTo(f.moved);
  // A new admission checks again, and pins what the ref names now.
  const fresh = await f.service.admitRun(
    { workflowId: "program", gitRef: "refs/heads/feature" },
    { idempotencyKey: "ref-moved-again" },
    f.authority,
  );
  expect(fresh).toMatchObject({ state: "resolved", result: { state: "accepted" } });
  const runId = (fresh as { result: { runId: string } }).result.runId;
  const workspace = (await f.orc.getState(runId)).run.workspace;
  expect(workspace.rootProvisioning).toMatchObject({ baseCommit: f.moved, refObject: f.moved });
});

it("refuses finally when the ref is found moved only when provisioning fetches it (#956)", async () => {
  const f = await refFixture();
  const provider = f.orc.workspaceProvider as GitWorktreeProvider;
  const checkRef = provider.checkRef.bind(provider);
  let checks = 0;
  vi.spyOn(provider, "checkRef").mockImplementation(async (ref) => {
    const object = await checkRef(ref);
    // Every check before creation passes, creation's own included; the ref moves on the remote
    // after that, so only the fetch while provisioning sees it.
    if (++checks === 3) f.moveTo(f.moved);
    return object;
  });
  const admitted = await f.service.admitRun(
    { workflowId: "program", gitRef: "refs/heads/feature" },
    { idempotencyKey: "ref-moved-at-fetch" },
    f.authority,
  );
  const final = {
    state: "recoverable-failure",
    failure: { code: "GIT_REF_MOVED", message: expect.stringContaining("after it was checked") },
  };
  expect(admitted).toMatchObject({ state: "resolved", result: final });
  expect(checks).toBe(3);
  const reserved = (admitted as { result: { runId: string } }).result.runId;
  // Creation got as far as the run's own private inputs record; no run was created.
  expect(await f.orc.stores.execution.getInputs(reserved)).toMatchObject({ runId: reserved, workflowId: "program" });
  expect(await f.orc.listRuns()).toEqual([]);
  expect(f.start).toHaveBeenCalledTimes(1);
  // Same-key reconciliation and replay answer the same final refusal, even with the ref back.
  const reconcile = () =>
    f.service.withRetryAuthority(f.authority, () => f.claims.reconcile(admitted.operationId, f.scope));
  expect(await reconcile()).toMatchObject({ state: "resolved", result: final });
  f.moveTo(f.original);
  expect(await reconcile()).toMatchObject({ state: "resolved", result: final });
  expect(
    await f.service.admitRun(
      { workflowId: "program", gitRef: "refs/heads/feature" },
      { idempotencyKey: "ref-moved-at-fetch" },
      f.authority,
    ),
  ).toMatchObject({ state: "resolved", result: final });
  expect(f.start).toHaveBeenCalledTimes(1);
  // A worker that does not read the refusal still never creates the run: the run's own inputs
  // record is the existing fence.
  const unaware = vi.spyOn(f.service as unknown as { refused(): Promise<unknown> }, "refused");
  unaware.mockResolvedValue(undefined);
  expect(await reconcile()).toMatchObject({
    state: "resolved",
    result: { state: "recoverable-failure", runId: reserved, failure: { code: "RUN_STATE" } },
  });
  unaware.mockRestore();
  await expect(f.orc.startRun({ workflowId: "program", admissionRunId: reserved })).rejects.toMatchObject({
    code: "RUN_STATE",
  });
  expect(await reconcile()).toMatchObject({ state: "resolved", result: final });
  expect(f.start).toHaveBeenCalledTimes(1);
  expect(await f.orc.listRuns()).toEqual([]);
});

it("recovers an admission interrupted before its workspace receipt from the pinned ref object (#883)", async () => {
  const f = await refFixture();
  // Interrupted after the admission material is reserved, before creation provisions anything.
  f.start.mockImplementationOnce(async () => {
    throw new Error("crash");
  });
  const first = await f.service.admitRun(
    { workflowId: "program", gitRef: "refs/heads/feature" },
    { idempotencyKey: "ref-recover" },
    f.authority,
  );
  expect(first).toMatchObject({ state: "resolved", result: { state: "recoverable-failure" } });
  expect(await f.receipts()).toEqual([]);
  const reconcile = () =>
    f.service.withRetryAuthority(f.authority, () => f.claims.reconcile(first.operationId, f.scope));
  // Recovery admits exactly the pinned object while the ref still names it.
  expect(await reconcile()).toMatchObject({ state: "resolved", result: { state: "accepted" } });
  expect(f.start.mock.calls.at(-1)![0]).toMatchObject({ gitRefObject: f.original });
  const [runId] = await f.orc.listRuns();
  const workspace = (await f.orc.getState(runId!)).run.workspace;
  expect(workspace.rootProvisioning).toMatchObject({
    ref: "refs/heads/feature",
    refObject: f.original,
    baseCommit: f.original,
  });
  expect(git(workspace.cwd, "rev-parse", "HEAD")).toBe(f.original);
  await f.orc.run(runId!);
  expect((await f.orc.getState(runId!)).run).toMatchObject({ status: "completed" });
});

it("reports a refusal it could not record as the reconcilable failure, and decides again on reconcile (#956)", async () => {
  const f = await refFixture();
  const provider = f.orc.workspaceProvider as GitWorktreeProvider;
  const checkRef = provider.checkRef.bind(provider);
  let checks = 0;
  vi.spyOn(provider, "checkRef").mockImplementation(async (ref) => {
    const object = await checkRef(ref);
    if (++checks === 2) f.moveTo(f.moved);
    return object;
  });
  // The refusal's record cannot be written this once.
  const { execution } = f.orc.stores;
  const put = execution.putInputs.bind(execution);
  let failNext = false;
  vi.spyOn(execution, "putInputs").mockImplementation(async (inputs) => {
    if (failNext || inputs.workflowId !== "orca:refused-admission") return put(inputs); // rename-keep: persisted name kept on purpose
    failNext = true;
    throw new OrreryError("RUN_STATE", "protected execution record or key could not be written safely");
  });
  const admitted = await f.service.admitRun(
    { workflowId: "program", gitRef: "refs/heads/feature" },
    { idempotencyKey: "ref-moved-unrecorded" },
    f.authority,
  );
  // Not final: nothing durable says so.
  expect(admitted).toMatchObject({
    state: "resolved",
    result: { state: "recoverable-failure", failure: { code: "RUN_STATE" } },
  });
  // The ref is still moved: reconciling refuses it again, records it, and that is final.
  const again = await f.service.withRetryAuthority(f.authority, () =>
    f.claims.reconcile(admitted.operationId, f.scope),
  );
  expect(again).toMatchObject({
    state: "resolved",
    result: { state: "recoverable-failure", failure: { code: "GIT_REF_MOVED" } },
  });
  expect(f.start).toHaveBeenCalledTimes(2);
  expect(await f.orc.listRuns()).toEqual([]);
});

it("refuses finally when the ref moves before an interrupted admission is recovered (#956)", async () => {
  const f = await refFixture();
  f.start.mockImplementationOnce(async () => {
    throw new Error("crash");
  });
  const first = await f.service.admitRun(
    { workflowId: "program", gitRef: "refs/heads/feature" },
    { idempotencyKey: "ref-recover-moved" },
    f.authority,
  );
  // An interruption is not final: it is reconciled.
  expect(first).toMatchObject({
    state: "resolved",
    result: { state: "recoverable-failure", failure: { code: "RUN_STATE" } },
  });
  const reconcile = () =>
    f.service.withRetryAuthority(f.authority, () => f.claims.reconcile(first.operationId, f.scope));
  // The ref moves before recovery: recovery refuses the moved ref, and that is final.
  f.moveTo(f.moved);
  const final = { state: "recoverable-failure", failure: { code: "GIT_REF_MOVED" } };
  expect(await reconcile()).toMatchObject({ state: "resolved", result: final });
  expect(f.start.mock.calls.at(-1)![0]).toMatchObject({ gitRefObject: f.original });
  const calls = f.start.mock.calls.length;
  f.moveTo(f.original);
  expect(await reconcile()).toMatchObject({ state: "resolved", result: final });
  expect(f.start.mock.calls.length).toBe(calls);
  expect(await f.orc.listRuns()).toEqual([]);
  expect(await f.receipts()).toEqual([]);
});

it("refuses an origin that is not canonical ids before anything is claimed or admitted (#883)", async () => {
  const f = await fixture();
  for (const origin of [
    { workspaceId: "workspace", runId: "run_01JD0000000000000000000000" },
    { workspaceId: "8c1f2d3e-0a4b-4c5d-8e6f-7a8b9c0d1e2f", runId: "private-token-value" },
  ])
    await expect(
      f.service.admitRun({ workflowId: "program", origin }, { idempotencyKey: "bad-origin" }, f.authority),
    ).rejects.toMatchObject({ code: "WORKFLOW_INPUT_INVALID" });
  expect(await f.orc.listRuns()).toEqual([]);
});

it("records a run.admit refusal as the admission's final HOOK_REFUSED, writing nothing of the run (#1940)", async () => {
  const f = await fixture();
  const asked: string[] = [];
  f.orc.lifecycleGates = {
    has: (name) => name === "run.admit",
    decide: async (event) => {
      asked.push(event.name);
      return { decision: "block", decidedBy: { gateId: "freeze", failed: false }, answers: [], failures: [] } as never;
    },
  };
  const admitted = await f.service.admitRun({ workflowId: "program" }, { idempotencyKey: "hook-refused" }, f.authority);
  const final = {
    state: "recoverable-failure",
    failure: { code: "HOOK_REFUSED", message: "run.admit gate freeze refused the run" },
  };
  expect(admitted).toMatchObject({ state: "resolved", result: final });
  expect(asked).toEqual(["run.admit"]);
  expect(await f.orc.listRuns()).toEqual([]);
  // Reconciling answers the same refusal and asks no gate again: the reserved run is never created.
  const reconcile = () =>
    f.service.withRetryAuthority(f.authority, () => f.claims.reconcile(admitted.operationId, f.scope));
  expect(await reconcile()).toMatchObject({ state: "resolved", result: final });
  expect(asked).toEqual(["run.admit"]);
  expect(await f.orc.listRuns()).toEqual([]);
});

describe("an expected ref object and a per-admission ref allowance (#1852)", () => {
  const ref = "refs/heads/feature";
  it("admits only while the ref names the expected object, and pins exactly it", async () => {
    const f = await refFixture();
    const admitted = await f.service.admitRun(
      { workflowId: "program", gitRef: ref, expectedGitRefObject: f.original },
      { idempotencyKey: "expected-ok" },
      f.authority,
    );
    expect(admitted).toMatchObject({ state: "resolved", result: { state: "accepted" } });
    const runId = (admitted as { result: { runId: string } }).result.runId;
    expect((await f.orc.getState(runId)).run.workspace.rootProvisioning).toMatchObject({
      ref,
      refObject: f.original,
      baseCommit: f.original,
    });
  });

  it("refuses finally when the ref names another object, even after it moves back to the expected one", async () => {
    const f = await refFixture();
    f.moveTo(f.moved);
    const command = { workflowId: "program", gitRef: ref, expectedGitRefObject: f.original };
    const admitted = await f.service.admitRun(command, { idempotencyKey: "expected-moved" }, f.authority);
    const final = {
      state: "recoverable-failure",
      failure: { code: "GIT_REF_MOVED", message: expect.stringContaining(ref) },
    };
    expect(admitted).toMatchObject({ state: "resolved", result: final });
    // Nothing was created or provisioned: creation was never asked for.
    expect(f.start).not.toHaveBeenCalled();
    expect(await f.orc.listRuns()).toEqual([]);
    expect(await f.receipts()).toEqual([]);
    // Final for the key: the same command replays the refusal, and so does reconciling, even
    // with the ref back on the expected object.
    f.moveTo(f.original);
    expect(await f.service.admitRun(command, { idempotencyKey: "expected-moved" }, f.authority)).toMatchObject({
      state: "resolved",
      result: final,
    });
    expect(
      await f.service.withRetryAuthority(f.authority, () => f.claims.reconcile(admitted.operationId, f.scope)),
    ).toMatchObject({ state: "resolved", result: final });
    expect(f.start).not.toHaveBeenCalled();
    expect(await f.orc.listRuns()).toEqual([]);
    // Another expected object under the same key is a different command: a conflict, no run.
    await expect(
      f.service.admitRun(
        { ...command, expectedGitRefObject: f.moved },
        { idempotencyKey: "expected-moved" },
        f.authority,
      ),
    ).rejects.toThrow("conflict");
  });

  it("refuses an expected object without a ref, or one that is not a full object id, before claiming", async () => {
    const f = await refFixture();
    for (const command of [
      { workflowId: "program", expectedGitRefObject: f.original },
      { workflowId: "program", gitRef: ref, expectedGitRefObject: f.original.slice(0, 12) },
      { workflowId: "program", gitRef: ref, expectedGitRefObject: f.original.toUpperCase() },
    ])
      await expect(
        f.service.admitRun(command, { idempotencyKey: "expected-invalid" }, f.authority),
      ).rejects.toMatchObject({ code: "WORKFLOW_INPUT_INVALID" });
    expect(await f.orc.listRuns()).toEqual([]);
  });

  it("allows the run's own ref beyond workspace.allowedRefs only for the admission whose authority names it", async () => {
    const f = await refFixture(["refs/heads/main"]);
    const command = { workflowId: "program", gitRef: ref, expectedGitRefObject: f.original };
    // The administrator's list does not allow it, and a caller cannot widen it.
    await expect(f.service.admitRun(command, { idempotencyKey: "plain" }, f.authority)).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
      details: { gitRef: ref },
    });
    // An allowance for some other ref, a pattern, or another object allows nothing and admits nothing.
    for (const gitRefAllowance of [
      { ref: "refs/heads/other", object: f.original },
      { ref: "refs/heads/*", object: f.original },
      { ref, object: f.moved },
    ])
      await expect(
        f.service.admitRun(command, { idempotencyKey: "other" }, { ...f.authority, gitRefAllowance }),
      ).rejects.toMatchObject({ code: "RUN_STATE" });
    expect(f.start).not.toHaveBeenCalled();
    // Trusted composition names exactly this ref and object for this admission.
    const allowance = { ref, object: f.original };
    const trusted = { ...f.authority, gitRefAllowance: allowance };
    const admitted = await f.service.admitRun(command, { idempotencyKey: "trusted" }, trusted);
    expect(admitted).toMatchObject({ state: "resolved", result: { state: "accepted" } });
    expect(f.start.mock.calls[0]![0]).toMatchObject({
      gitRef: ref,
      gitRefObject: f.original,
      allowedGitRef: allowance,
    });
    const runId = (admitted as { result: { runId: string } }).result.runId;
    expect((await f.orc.getState(runId)).run.workspace.rootProvisioning).toMatchObject({ ref, refObject: f.original });
    expect(await f.service.admitRun(command, { idempotencyKey: "trusted" }, trusted)).toEqual({
      ...admitted,
      replayed: true,
    });
    // A replay is answered only under the same allowance: not without it, not with another object.
    for (const authority of [f.authority, { ...f.authority, gitRefAllowance: { ref, object: f.moved } }])
      await expect(f.service.admitRun(command, { idempotencyKey: "trusted" }, authority)).rejects.toMatchObject({
        code: "RUN_STATE",
      });
    // The allowance was for that admission: the next one without it is refused again.
    await expect(f.service.admitRun(command, { idempotencyKey: "after" }, f.authority)).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
    expect(await f.orc.listRuns()).toEqual([runId]);
  });

  it("refuses a ref-only allowance, and an allowance for a command without its expected object, before claiming", async () => {
    const f = await refFixture(["refs/heads/main"]);
    const allowance = { ref, object: f.original };
    const cases: [DirectAdmissionCommand, unknown][] = [
      // The pre-#1852-review shape: the ref alone, with or without an expected object on the command.
      [{ workflowId: "program", gitRef: ref, expectedGitRefObject: f.original }, ref],
      [{ workflowId: "program", gitRef: ref }, ref],
      // An allowance whose object is missing, abbreviated, or not lowercase.
      [{ workflowId: "program", gitRef: ref, expectedGitRefObject: f.original }, { ref }],
      [
        { workflowId: "program", gitRef: ref, expectedGitRefObject: f.original },
        { ref, object: f.original.slice(0, 12) },
      ],
      [
        { workflowId: "program", gitRef: ref, expectedGitRefObject: f.original },
        { ref, object: f.original.toUpperCase() },
      ],
      // A full allowance, but the command does not expect its object: the ref would admit whatever it names.
      [{ workflowId: "program", gitRef: ref }, allowance],
      // An allowance with nothing to allow.
      [{ workflowId: "program" }, allowance],
    ];
    for (const [i, [command, gitRefAllowance]] of cases.entries())
      await expect(
        f.service.admitRun(
          command,
          { idempotencyKey: `ref-only-${i}` },
          {
            ...f.authority,
            gitRefAllowance: gitRefAllowance as GitRefAllowance,
          },
        ),
      ).rejects.toMatchObject({ code: "RUN_STATE" });
    expect(f.capture).toHaveBeenCalled();
    expect(f.start).not.toHaveBeenCalled();
    expect(await f.orc.listRuns()).toEqual([]);
    expect(await f.receipts()).toEqual([]);
    // Nothing was claimed: each key is still free for the exact pair.
    const admitted = await f.service.admitRun(
      { workflowId: "program", gitRef: ref, expectedGitRefObject: f.original },
      { idempotencyKey: "ref-only-0" },
      { ...f.authority, gitRefAllowance: allowance },
    );
    expect(admitted).toMatchObject({ state: "resolved", result: { state: "accepted" } });
  });

  it("refuses finally, creating nothing, when an allowed ref no longer names the allowance's object", async () => {
    const f = await refFixture(["refs/heads/main"]);
    f.moveTo(f.moved);
    const trusted = { ...f.authority, gitRefAllowance: { ref, object: f.original } };
    const command = { workflowId: "program", gitRef: ref, expectedGitRefObject: f.original };
    const admitted = await f.service.admitRun(command, { idempotencyKey: "allowed-moved" }, trusted);
    expect(admitted).toMatchObject({
      state: "resolved",
      result: { state: "recoverable-failure", failure: { code: "GIT_REF_MOVED" } },
    });
    expect(f.start).not.toHaveBeenCalled();
    expect(await f.orc.listRuns()).toEqual([]);
    expect(await f.receipts()).toEqual([]);
  });

  it("never creates or provisions a run from an allowance with a pin other than its object", async () => {
    const f = await refFixture(["refs/heads/main"]);
    f.moveTo(f.moved);
    // Below admission too: the orchestrator and the provider take the allowance only with its own object.
    await expect(
      f.orc.startRun({
        workflowId: "program",
        gitRef: ref,
        gitRefObject: f.moved,
        allowedGitRef: { ref, object: f.original },
      }),
    ).rejects.toMatchObject({ code: "RUN_STATE" });
    await expect(
      f.orc.workspaceProvider.provision({
        runId: "run_00000000-0000-4000-8000-000000000001",
        workflowId: "program",
        gitRef: ref,
        gitRefObject: f.moved,
        allowedGitRef: { ref, object: f.original },
      }),
    ).rejects.toThrow("allowance is for another object");
    expect(await f.orc.listRuns()).toEqual([]);
    expect(await f.receipts()).toEqual([]);
  });

  it("recovers an interrupted allowed admission only under an authority that carries the same allowance", async () => {
    const f = await refFixture(["refs/heads/main"]);
    const trusted = { ...f.authority, gitRefAllowance: { ref, object: f.original } };
    f.start.mockImplementationOnce(async () => {
      throw new Error("crash");
    });
    const first = await f.service.admitRun(
      { workflowId: "program", gitRef: ref, expectedGitRefObject: f.original },
      { idempotencyKey: "allowed-recover" },
      trusted,
    );
    expect(first).toMatchObject({ state: "resolved", result: { state: "recoverable-failure" } });
    const reconcile = (authority: DirectAdmissionAuthority) =>
      f.service.withRetryAuthority(authority, () => f.claims.reconcile(first.operationId, f.scope));
    // Without the allowance, or with the same ref but another object, recovery creates nothing;
    // it stays reconcilable.
    for (const authority of [f.authority, { ...f.authority, gitRefAllowance: { ref, object: f.moved } }])
      expect(await reconcile(authority)).toMatchObject({
        state: "resolved",
        result: { state: "recoverable-failure", failure: { code: "RUN_STATE" } },
      });
    expect(f.start).toHaveBeenCalledTimes(1);
    expect(await f.orc.listRuns()).toEqual([]);
    expect(await reconcile(trusted)).toMatchObject({ state: "resolved", result: { state: "accepted" } });
    expect(f.start.mock.calls.at(-1)![0]).toMatchObject({
      gitRefObject: f.original,
      allowedGitRef: { ref, object: f.original },
    });
    const [runId] = await f.orc.listRuns();
    expect((await f.orc.getState(runId!)).run.workspace.rootProvisioning).toMatchObject({ ref, refObject: f.original });
  });
});
