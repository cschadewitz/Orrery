/**
 * The `address-feedback` workflow's command, snapshot and candidate nodes (#1852, #453; experimental
 * flag `feedback-triggers`). Design: docs/feedback-triggers.md, "Execution".
 *
 * - `custom:feedback-commands` runs the binding's own `prepare` or `verify` vectors as command
 *   steps (`runCommandStep`, #1180), one after another. The vectors come from the binding the run
 *   was admitted under, never from the workflow, the run's vars or the feedback. Each runs under
 *   the trusted-step grant (`feedbackTrustedCommand`, `CommandOptions.trustedStep`): right before
 *   it runs, the binding is read again through the run as admitted, at the same revision, naming
 *   exactly that argv. No standing allow rule runs it, and a deny in the agent's policy still wins.
 *   A verify command that exits non-zero is a result, not a failure: its output is recorded, the
 *   rest are skipped, and the report says verify did not pass. A command that is refused, or a
 *   prepare that fails, fails the step.
 * - `custom:feedback-snapshot` runs after the agent: it captures what the checkout holds as an
 *   immutable git tree (a private index, no hook, fsmonitor or filter driver, the agent's answer
 *   left out) on exactly the batch's head, and records it. A moved HEAD is refused: the agent
 *   never commits.
 * - Verify never runs in the agent's checkout. Trusted code makes a fresh checkout of exactly the
 *   snapshot's tree on the batch's head, beside the run's own (`feedbackVerifyCheckout`, not one
 *   of the agent's own writable roots), runs the binding's `prepare` there again (its outputs are scratch,
 *   in ignored files), then each verify vector in a session of its own in that checkout. Each
 *   check's grant also requires that checkout to hold exactly the snapshot (HEAD and tree) just
 *   before it runs, and its receipt records its exact `argv`, that `tree`, its `exitCode` and the
 *   tree the checkout held after it (`treeAfter`). A check that changed the files it checked fails
 *   the step. The checkout is removed afterwards; a retry makes it again.
 * - `custom:feedback-candidate` makes the candidate from the snapshot, never from the checkout as
 *   it is later: when every verify vector passed on exactly the snapshot's tree, it writes a commit
 *   of that tree on the batch's head with `git commit-tree`, a fixed identity, the snapshot's
 *   recorded time and trailers naming the batch and the run. Everything it is made of is in the
 *   daemon's own durable run record (the snapshot artifact), so a retry after a crash makes the
 *   very same commit again rather than recognising one by its labels. The commit is pinned under
 *   `refs/orrery/feedback/<run>/candidate`, created only if absent: a ref already there for any
 *   other commit is refused, never adopted. It records the candidate, its tree and parent as the
 *   `feedback-candidate` artifact (`v: 2`), or `candidate: null` with the reason. HEAD, the index
 *   and the working tree are never changed.
 *
 * **Input-bound (`assurance: "input-bound"`, #2150), where the host can bind verify inputs**
 * (`AddressFeedbackSource.verifyIsolation`) and the snapshot holds no submodule: verify does not use
 * that checkout. `verifyBound` writes the snapshot's tree by object id into `<checkout>.verify/work`
 * and proves it file by file, runs prepare there in a namespace of its own (writable, no network),
 * makes the empty scratch directories the operator named (`FeedbackVerifyIsolation.scratch`),
 * proves the tracked files again and digests the whole directory, has a probe show that a verify
 * command's namespace holds it read-only with separate scratch, and runs each verify vector there
 * read-only through the session's decision with its own runner (`verify-inputs.ts`). A receipt
 * records those inputs (`FeedbackVerifyInputs`) and says `input-bound` only when that runner ran
 * the check once, saw the exit code the session reported, and the directory's digest did not
 * change; anything else fails the step. The candidate says `input-bound` only when the verify step
 * and every receipt do, on the same inputs of its tree. The host's system roots are named, not
 * digested.
 *
 * **Provisional, not proof (`assurance: "provisional"`), everywhere else.** Every receipt and
 * every candidate of the checkout path says so, and it is not usable for publication. The verify
 * checkout is writable while the commands run; ignored files they read (prepare's outputs among
 * them) are not bound; and a tree that is the same before and after a command does not show what
 * the command actually read (it may read outside the checkout, or write and put back). A receipt
 * shows only that the command ran in a fresh checkout of the snapshot, isolated from the agent's
 * checkout, with that exit code, and left the tracked files as they were. The candidate artifact
 * is at `v: 2` because of this: a reader that knows only `v: 1` refuses it (C6b's evidence reader
 * then holds the push, `no-candidate`), and a publisher must refuse a provisional candidate. The
 * verify checkout is out of reach of the agent's own sandbox only while no writable root the
 * agent's configuration names contains it. Experimental, not a certified guard.
 */
import { execFile } from "node:child_process";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { isDeepStrictEqual, promisify } from "node:util";
import type { TrustedCommandGrant } from "@orrery/agents";
import { z } from "zod";
import {
  AgentSelectorSchema,
  CompletionPolicySchema,
  OrreryError,
  type Artifact,
  type CustomNode,
  type FeedbackBatch,
  type FeedbackBinding,
  type FeedbackReasonCode,
} from "@orrery/core";
import { runCommandStep } from "../executors/agent-step.js";
import {
  completed,
  failed,
  type NodeExecutor,
  type NodeExecutorRegistry,
  type StepContext,
} from "../executors/types.js";
import { CONTAINED, noFilters } from "../workspace/owned-root-worktree.js";
import { FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE } from "./publish/gates.js";
import { feedbackTrustedCommand } from "./trusted-command.js";
import {
  digestFeedbackWork,
  feedbackIsolatedEnv,
  feedbackTreeBindable,
  materializeFeedbackTree,
  prepareFeedbackScratch,
  probeFeedbackVerifyIsolation,
  proveFeedbackTree,
  runFeedbackIsolated,
  type FeedbackTreeGit,
  type FeedbackVerifyIsolation,
} from "./verify-inputs.js";
import {
  admittedFeedbackRun,
  FEEDBACK_PREPARE_KIND,
  FEEDBACK_REPORT_KIND,
  FEEDBACK_VERIFY_KIND,
  FEEDBACK_VERIFY_NODE,
  feedbackVerifyReceiptName,
  refusedFeedbackStep,
  type AddressFeedbackSource,
  type FeedbackReport,
} from "./address-feedback.js";

const exec = promisify(execFile);

/** The artifact kind of the snapshot `custom:feedback-snapshot` records. */
export const FEEDBACK_SNAPSHOT_KIND = "feedback-snapshot";
/** The workflow node that takes the snapshot; only its record counts. */
export const FEEDBACK_SNAPSHOT_NODE = "snapshot";
/** The artifact kind of the candidate record `custom:feedback-candidate` writes. */
export const FEEDBACK_CANDIDATE_KIND = "feedback-candidate";
/** Where the agent's outcome deliverable is written in the checkout; never committed. */
export const feedbackOutcomeDir = (runId: string) => `.orrery/work/feedback/${runId}`;
/**
 * Where a run's verify checkout is made: beside the run's own checkout (`<checkout>.verify`), in
 * the daemon's worktree root, never inside the checkout or a temporary directory the agent may write.
 */
export const feedbackVerifyCheckout = (checkout: string) => `${checkout}.verify`;
/** The ref a run's candidate commit is pinned under, so it stays reachable for the publisher. */
export const feedbackCandidateRef = (runId: string) => `refs/orrery/feedback/${runId}/candidate`;
/** The fixed identity every candidate commit is authored and committed as. */
export const FEEDBACK_COMMIT_IDENTITY = Object.freeze({
  name: "Orrery feedback",
  email: "orrery-feedback@users.noreply.invalid",
});
/** The trailers that name a candidate's batch and run. */
export const FEEDBACK_BATCH_TRAILER = "Orrery-Feedback-Batch";
export const FEEDBACK_RUN_TRAILER = "Orrery-Run";

const GIT_OBJECT = /^[a-f0-9]{40,64}$/;

/**
 * What a verify receipt of the checkout path, and a candidate made from such receipts,
 * establishes: `provisional`, never proof of the inputs a check read, and never enough to publish
 * (see the module comment).
 */
export const FEEDBACK_VERIFY_ASSURANCE = "provisional";
/**
 * What a receipt says when its check ran on independently bound inputs (#2150): the publication
 * gates' `FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE`. Only the bound verify path records it.
 */
export const FEEDBACK_BOUND_VERIFY_ASSURANCE = FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE;
export type FeedbackVerifyAssurance = typeof FEEDBACK_VERIFY_ASSURANCE | typeof FEEDBACK_BOUND_VERIFY_ASSURANCE;

/**
 * What a bound check could read, as its receipt records it (#2150): the snapshot's tree, the
 * digest of the whole work directory it ran on (the tree as written plus prepare's outputs), the
 * prepare vectors that made it, the environment, the host roots it could read (named, not
 * digested), the scratch directories it had, no network, and the bubblewrap that enforced it.
 */
export const FeedbackVerifyInputsSchema = z.strictObject({
  tree: z.string().regex(GIT_OBJECT),
  work: z.string().regex(/^sha256:[0-9a-f]{64}$/),
  prepare: z.array(z.array(z.string())),
  /** Directories of the work directory each check had empty and writable (#453); absent for none. */
  scratch: z.array(z.string()).min(1).optional(),
  env: z.record(z.string(), z.string()),
  hostRoots: z.array(z.string()),
  network: z.literal("none"),
  isolation: z.string().min(1),
});
export type FeedbackVerifyInputs = z.infer<typeof FeedbackVerifyInputsSchema>;

/** The `feedback-snapshot` artifact's data: the tree the agent left, on the batch's head. */
export const FeedbackSnapshotSchema = z.strictObject({
  v: z.literal(1),
  batchId: z.string().min(1),
  runId: z.string().min(1),
  parent: z.string().regex(GIT_OBJECT),
  tree: z.string().regex(GIT_OBJECT),
});
export type FeedbackSnapshot = z.infer<typeof FeedbackSnapshotSchema>;

/**
 * A verify check's receipt: the `feedback-verify` artifact its command step records (`verify-1`,
 * `verify-2`, ... in the binding's order), with the command's output.
 */
export interface FeedbackVerifyCheck {
  /** The exact argv that ran. */
  argv: string[];
  /** The tree the verify checkout held, on the batch's head, just before the command ran: the snapshot's. */
  tree: string;
  /** The tree it held once the command exited; null when it could not be read. */
  treeAfter: string | null;
  exitCode: number;
  /**
   * `provisional`: not proof of the inputs the command read, and not usable for publication.
   * `input-bound`: it ran on exactly `inputs`, read-only (the bound path, #2150).
   */
  assurance: FeedbackVerifyAssurance;
  /** Set with `input-bound` only. */
  inputs?: FeedbackVerifyInputs;
}

/**
 * The `feedback-candidate` artifact's data. `v: 2`: the candidate is provisional (`assurance`), so a
 * reader that knows only `v: 1` must refuse it rather than publish it.
 */
export interface FeedbackCandidate {
  v: 2;
  batchId: string;
  runId: string;
  /** The parent every candidate has: the batch's head. */
  parent: string;
  /** The snapshot's tree: what verify checked and what the candidate holds. */
  tree: string;
  /** The commit to publish, or null when there is none (`reason` says why). */
  candidate: string | null;
  reason?: Extract<FeedbackReasonCode, "no-candidate" | "verify-failed" | "candidate-mismatch">;
  /**
   * `input-bound` only when every receipt is, on the same inputs of this tree; otherwise
   * `provisional`, and this candidate is not publishable.
   */
  assurance: FeedbackVerifyAssurance;
}

export interface FeedbackCommandsNode extends CustomNode {
  type: "custom:feedback-commands";
  /** Which of the binding's vectors this step runs. */
  vectors: "prepare" | "verify";
  /** The agent whose sandbox runs them (the address step's agent). */
  agent: unknown;
}
export interface FeedbackSnapshotNode extends CustomNode {
  type: "custom:feedback-snapshot";
}
export interface FeedbackCandidateNode extends CustomNode {
  type: "custom:feedback-candidate";
}

const NodeFieldsSchema = z.object({ vectors: z.enum(["prepare", "verify"]), agent: AgentSelectorSchema });
const refuse = (message: string) => new OrreryError("RUN_STATE", message);
const vectorsOf = (binding: FeedbackBinding, vectors: "prepare" | "verify"): readonly (readonly string[])[] =>
  vectors === "prepare" ? (binding.prepare ? [binding.prepare] : []) : binding.verify;

/** Git in the run's checkout: no hook, fsmonitor, submodule recursion, prompt or user configuration. */
async function git(
  ctx: StepContext,
  args: readonly string[],
  options: { filters?: readonly string[]; index?: string; env?: NodeJS.ProcessEnv; cwd?: string } = {},
): Promise<string> {
  const env: NodeJS.ProcessEnv = {
    PATH: process.env.PATH,
    LANG: "C",
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_CONFIG_GLOBAL: "/dev/null",
    GIT_TERMINAL_PROMPT: "0",
    GIT_AUTHOR_NAME: FEEDBACK_COMMIT_IDENTITY.name,
    GIT_AUTHOR_EMAIL: FEEDBACK_COMMIT_IDENTITY.email,
    GIT_COMMITTER_NAME: FEEDBACK_COMMIT_IDENTITY.name,
    GIT_COMMITTER_EMAIL: FEEDBACK_COMMIT_IDENTITY.email,
    ...(options.index ? { GIT_INDEX_FILE: options.index } : {}),
    ...options.env,
  };
  const result = await exec(
    "git",
    [
      ...CONTAINED,
      "-c",
      "commit.gpgSign=false",
      "-c",
      "core.autocrlf=false",
      "-c",
      "core.fsync=committed",
      ...(options.filters ?? []),
      ...args,
    ],
    {
      cwd: options.cwd ?? ctx.workspace.cwd,
      env,
      timeout: 120_000,
      killSignal: "SIGKILL",
      maxBuffer: 16 * 1024 * 1024,
    },
  );
  return result.stdout.trim();
}

const headOf = (ctx: StepContext, cwd?: string) =>
  git(ctx, ["rev-parse", "--verify", "--end-of-options", "HEAD^{commit}"], cwd ? { cwd } : {});

/**
 * The tree a checkout (the run's, or `cwd`) holds now, on `parent`: every file git tracks or would
 * add, the agent's answer left out, staged in a private index (the checkout's own index is not
 * read or changed).
 */
async function checkoutTree(ctx: StepContext, parent: string, cwd = ctx.workspace.cwd): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), "orrery-feedback-index-"));
  const index = join(dir, "index");
  try {
    const filters = await noFilters(cwd);
    await git(ctx, ["read-tree", "--end-of-options", `${parent}^{tree}`], { filters, index, cwd });
    await git(ctx, ["add", "--all", "--", ".", `:(exclude,top)${feedbackOutcomeDir(ctx.run.id)}`], {
      filters,
      index,
      cwd,
    });
    return await git(ctx, ["write-tree"], { filters, index, cwd });
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

/** Whether a checkout (the run's, or `cwd`) is exactly `snapshot`: HEAD on its parent and the same tree. */
async function holds(ctx: StepContext, snapshot: FeedbackSnapshot, cwd?: string): Promise<boolean> {
  return (
    (await headOf(ctx, cwd)) === snapshot.parent && (await checkoutTree(ctx, snapshot.parent, cwd)) === snapshot.tree
  );
}

/** Remove the run's verify checkout, and its registration, if there is one. */
async function dropVerifyCheckout(ctx: StepContext, dir: string): Promise<void> {
  await git(ctx, ["worktree", "remove", "--force", "--force", "--end-of-options", dir]).catch(() => undefined);
  await rm(dir, { recursive: true, force: true });
}

/**
 * A fresh checkout of exactly `snapshot` (HEAD detached on its parent, the index and files its
 * tree) beside the run's own, made by trusted code with no hook, fsmonitor or filter driver. A
 * leftover from an earlier attempt is removed first, never reused.
 */
async function makeVerifyCheckout(ctx: StepContext, snapshot: FeedbackSnapshot): Promise<string> {
  const dir = feedbackVerifyCheckout(ctx.workspace.cwd);
  await dropVerifyCheckout(ctx, dir);
  const filters = await noFilters(ctx.workspace.cwd);
  await git(
    ctx,
    ["worktree", "add", "--force", "--detach", "--no-checkout", "--end-of-options", dir, snapshot.parent],
    {
      filters,
    },
  );
  await git(ctx, ["read-tree", "--reset", "-u", "--end-of-options", snapshot.tree], { filters, cwd: dir });
  if (!(await holds(ctx, snapshot, dir))) throw refuse("the verify checkout does not hold the snapshot");
  return dir;
}

function ownCheckout(ctx: StepContext): void {
  if (ctx.workspace.rootProvisioning?.runId !== ctx.run.id) throw refuse("the run has no checkout of its own");
}

/** The one completed step of `nodeId` in this run, not reused from another run; undefined if none. */
function completedStep(ctx: StepContext, nodeId: string) {
  const steps = Object.values(ctx.run.state.steps).filter(
    (step) => step.nodeId === nodeId && step.status === "completed",
  );
  if (steps.length > 1 || steps[0]?.reusedFrom !== undefined)
    throw refuse(`the run's '${nodeId}' step did not complete exactly once here`);
  return steps[0];
}

/** The snapshot this run's snapshot step recorded for `batch`, from the run's own record. */
function snapshotOf(ctx: StepContext, batch: FeedbackBatch): { data: FeedbackSnapshot; artifact: Artifact } {
  const step = completedStep(ctx, FEEDBACK_SNAPSHOT_NODE);
  const ids = step?.result?.artifactIds ?? [];
  const artifact = ids.length === 1 ? ctx.run.state.artifacts[ids[0]!] : undefined;
  const parsed = FeedbackSnapshotSchema.safeParse(artifact?.data);
  if (
    !step ||
    !artifact ||
    artifact.kind !== FEEDBACK_SNAPSHOT_KIND ||
    artifact.producedBy.runId !== ctx.run.id ||
    artifact.producedBy.stepRunId !== step.id ||
    !parsed.success ||
    parsed.data.batchId !== batch.batchId ||
    parsed.data.runId !== ctx.run.id ||
    parsed.data.parent !== batch.headSha
  )
    throw refuse("the run has no snapshot of its own for its batch");
  return { data: parsed.data, artifact };
}

/** A trusted step's grant for `argv`, re-checked with `also` when given, run by `run` when given. */
type Trusted = (
  role: "prepare" | "verify",
  argv: readonly string[],
  also?: () => Promise<boolean>,
  run?: TrustedCommandGrant["run"],
) => { source: string; confirm(): Promise<boolean>; run?: TrustedCommandGrant["run"] };

/** Git over the run's repository for `verify-inputs.ts`, with its filter drivers off. */
const treeGit =
  (ctx: StepContext, filters: readonly string[]): FeedbackTreeGit =>
  (args, options = {}) =>
    git(ctx, args, { filters, ...(options.index ? { index: options.index } : {}) });

/**
 * The runner for one command on the bound work directory, and its own record: it runs at most
 * once, and `record` says whether it did and what exit code it saw (the session's report of the
 * command is held to it).
 */
function boundRunner(isolation: FeedbackVerifyIsolation, work: string, writable: boolean, argv: readonly string[]) {
  const record: { runs: number; exitCode?: number } = { runs: 0 };
  const env = feedbackIsolatedEnv();
  const run: NonNullable<TrustedCommandGrant["run"]> = async ({ signal, timeoutMs }) => {
    if (record.runs++ > 0) throw refuse("a bound command runs only once");
    const result = await runFeedbackIsolated(isolation, {
      work,
      writable,
      argv,
      env,
      ...(signal ? { signal } : {}),
      ...(timeoutMs ? { timeoutMs } : {}),
    });
    record.exitCode = result.exitCode;
    return { exitCode: result.exitCode, stdout: result.stdout, stderr: result.stderr };
  };
  return { record, run, env };
}

/** The exit code a command step reported: 0, or a failure's, or undefined when it did not exit. */
const exitOf = (ran: Awaited<ReturnType<typeof runCommandStep>>): number | undefined =>
  ran.kind === "completed"
    ? 0
    : ran.error.code === "COMMAND_FAILED" && typeof ran.error.details?.["exitCode"] === "number"
      ? ran.error.details["exitCode"]
      : undefined;

/**
 * Verify on bound inputs (#2150; see `verify-inputs.ts`): the snapshot's tree written by object id
 * into `<checkout>.verify/work` and proved; prepare run there (writable, no network) and the
 * tracked files proved again; the whole directory digested; a probe showing a verify command's
 * namespace holds it read-only; then each verify vector run there read-only, through the
 * session's decision with this code's own runner. A check's receipt is `input-bound` only when
 * that runner ran it once and saw the exit code the session reported, and the work directory's
 * digest is unchanged after it. Anything else fails the step; nothing falls back to provisional
 * once this path has begun.
 */
async function verifyBound(
  ctx: StepContext,
  o: {
    isolation: FeedbackVerifyIsolation;
    binding: FeedbackBinding;
    agent: z.infer<typeof AgentSelectorSchema>;
    completion: z.infer<typeof CompletionPolicySchema>;
    snapshot: FeedbackSnapshot;
    trusted: Trusted;
  },
) {
  const { isolation, binding, agent, completion, snapshot, trusted } = o;
  const base = feedbackVerifyCheckout(ctx.workspace.cwd);
  const work = join(base, "work");
  const workspace = { ...ctx.workspace, cwd: work };
  let tg: FeedbackTreeGit;
  try {
    tg = treeGit(ctx, await noFilters(ctx.workspace.cwd));
    await dropVerifyCheckout(ctx, base);
    await mkdir(base, { mode: 0o700 });
    await materializeFeedbackTree(tg, snapshot.tree, work);
  } catch (error) {
    await dropVerifyCheckout(ctx, base);
    const refusal = refusedFeedbackStep(error);
    return refusal.kind === "failed" ? { ...refusal, effect: "repeatable" as const } : refusal;
  }
  try {
    const prepare = vectorsOf(binding, "prepare");
    for (const [index, argv] of prepare.entries()) {
      const bound = boundRunner(isolation, work, true, argv);
      const ran = await runCommandStep(ctx, {
        agent,
        command: { run: [...argv], kind: FEEDBACK_PREPARE_KIND, name: `verify-prepare-${index + 1}` },
        completion,
        workspace,
        trusted: trusted("prepare", argv, undefined, bound.run),
      });
      if (ran.kind === "failed") return failed(ran.error.code, ran.error.message, ran.error.details, false);
      if (bound.record.runs !== 1 || bound.record.exitCode !== 0)
        return failed("RUN_STATE", "a prepare command did not run on the bound verify inputs", {}, false);
    }
    // What a verify command can read of the project: the tree as written and prepare's outputs.
    let inputs: FeedbackVerifyInputs;
    try {
      const scratch = isolation.scratch ?? [];
      await prepareFeedbackScratch(work, scratch, { git: tg, tree: snapshot.tree });
      await proveFeedbackTree(tg, snapshot.tree, work, "tracked");
      inputs = {
        tree: snapshot.tree,
        work: await digestFeedbackWork(work),
        prepare: prepare.map((argv) => [...argv]),
        ...(scratch.length ? { scratch: [...scratch] } : {}),
        env: feedbackIsolatedEnv(),
        hostRoots: [
          ...isolation.hostRoots.map((root) => (root.link !== undefined ? `${root.path} -> ${root.link}` : root.path)),
          ...isolation.covered.map((path) => `${path} (covered, empty)`),
        ],
        network: "none",
        isolation: isolation.version,
      };
      await probeFeedbackVerifyIsolation(isolation, work);
    } catch (error) {
      return refusedFeedbackStep(error);
    }
    const artifactIds: string[] = [];
    for (const [index, argv] of binding.verify.entries()) {
      const bound = boundRunner(isolation, work, false, argv);
      let unchanged = false;
      const ran = await runCommandStep(ctx, {
        agent,
        command: { run: [...argv], kind: FEEDBACK_VERIFY_KIND, name: feedbackVerifyReceiptName(index) },
        completion,
        workspace,
        trusted: trusted("verify", argv, undefined, bound.run),
        receipt: async () => {
          unchanged = (await digestFeedbackWork(work).catch(() => undefined)) === inputs.work;
          const bindable = unchanged && bound.record.runs === 1;
          const receipt: Omit<FeedbackVerifyCheck, "exitCode"> = {
            argv: [...argv],
            tree: snapshot.tree,
            treeAfter: unchanged ? snapshot.tree : null,
            ...(bindable
              ? { assurance: FEEDBACK_BOUND_VERIFY_ASSURANCE, inputs }
              : { assurance: FEEDBACK_VERIFY_ASSURANCE }),
          };
          return receipt;
        },
      });
      const artifactId =
        ran.kind === "completed"
          ? ran.artifacts[0]?.id
          : ran.error.code === "COMMAND_FAILED"
            ? ran.error.details?.["artifactId"]
            : undefined;
      if (typeof artifactId !== "string")
        return ran.kind === "failed"
          ? failed(ran.error.code, ran.error.message, ran.error.details, false)
          : failed("RUN_STATE", "a verify check recorded no receipt", {}, false);
      artifactIds.push(artifactId);
      // The session's report is held to what this code's runner saw.
      if (bound.record.runs !== 1 || bound.record.exitCode === undefined || exitOf(ran) !== bound.record.exitCode)
        return failed(
          "RUN_STATE",
          `verify check ${index + 1} did not run on the bound verify inputs`,
          { artifactId },
          false,
        );
      if (!unchanged)
        return failed(
          "RUN_STATE",
          `the bound verify inputs changed during verify check ${index + 1}`,
          { artifactId },
          false,
        );
      if (ran.kind === "failed")
        return completed({
          artifactIds,
          data: {
            ran: index + 1,
            passed: false,
            tree: snapshot.tree,
            assurance: FEEDBACK_BOUND_VERIFY_ASSURANCE,
            inputs,
          },
        });
    }
    return completed({
      artifactIds,
      data: {
        ran: artifactIds.length,
        passed: true,
        tree: snapshot.tree,
        assurance: FEEDBACK_BOUND_VERIFY_ASSURANCE,
        inputs,
      },
    });
  } finally {
    await dropVerifyCheckout(ctx, base);
  }
}

/** `custom:feedback-commands`: run the binding's prepare or verify vectors as command steps. */
export function feedbackCommandsExecutor(
  source: AddressFeedbackSource | undefined,
): NodeExecutor<FeedbackCommandsNode> {
  return {
    type: "custom:feedback-commands",
    async execute(ctx) {
      let vectors: "prepare" | "verify",
        binding: FeedbackBinding,
        agent: z.infer<typeof AgentSelectorSchema>,
        snapshot: FeedbackSnapshot | undefined;
      try {
        const fields = NodeFieldsSchema.safeParse(ctx.node);
        if (!fields.success)
          throw new OrreryError("WORKFLOW_INVALID", "a feedback commands step names its vectors and agent");
        const admitted = await admittedFeedbackRun(ctx, source);
        binding = admitted.binding;
        ({ vectors, agent } = fields.data);
        if (vectors === "verify" && ctx.nodeId !== FEEDBACK_VERIFY_NODE)
          throw new OrreryError(
            "WORKFLOW_INVALID",
            `the verify vectors run only in the '${FEEDBACK_VERIFY_NODE}' step`,
          );
        if (vectors === "verify") {
          ownCheckout(ctx);
          snapshot = snapshotOf(ctx, admitted.batch).data;
        }
      } catch (error) {
        return refusedFeedbackStep(error);
      }
      const completion = CompletionPolicySchema.parse({ mode: "turn-end", maxFollowUps: 0, maxAttempts: 1 });
      // Per run, per command: the binding read again through the run as admitted, at the same
      // revision, naming exactly this argv (B3's trusted-step grant), and `also` when given.
      const trusted: Trusted = (role, argv, also, run) => {
        const grant = feedbackTrustedCommand({
          admitted: { bindingId: binding.bindingId, bindingRevision: binding.revision },
          role,
          argv,
          readBinding: async () => (await admittedFeedbackRun(ctx, source)).binding,
        });
        const confirmed = also ? { ...grant, confirm: async () => (await grant.confirm()) && (await also()) } : grant;
        return run ? { ...confirmed, run } : confirmed;
      };
      if (!snapshot) {
        // Prepare, in the run's own checkout before the agent.
        const artifactIds: string[] = [];
        for (const [index, argv] of vectorsOf(binding, "prepare").entries()) {
          const ran = await runCommandStep(ctx, {
            agent,
            command: { run: [...argv], kind: FEEDBACK_PREPARE_KIND, name: `prepare-${index + 1}` },
            completion,
            trusted: trusted("prepare", argv),
          });
          // A command that ran may have changed the checkout, so a failed one is not run again.
          if (ran.kind === "failed") return failed(ran.error.code, ran.error.message, ran.error.details, false);
          artifactIds.push(...ran.artifacts.map((artifact) => artifact.id));
        }
        return completed({ artifactIds, data: { ran: artifactIds.length, passed: true } });
      }
      // Verify on bound inputs where this host can bind them (#2150), and the tree can be.
      const checked = snapshot;
      const isolation = source?.verifyIsolation;
      if (isolation) {
        const bindable = await noFilters(ctx.workspace.cwd)
          .then((filters) => feedbackTreeBindable(treeGit(ctx, filters), checked.tree))
          .catch(() => false);
        if (bindable)
          return await verifyBound(ctx, { isolation, binding, agent, completion, snapshot: checked, trusted });
      }
      // Otherwise in a fresh checkout of exactly the snapshot, never in the agent's: provisional.
      let dir: string;
      try {
        dir = await makeVerifyCheckout(ctx, checked);
      } catch (error) {
        const refusal = refusedFeedbackStep(error);
        return refusal.kind === "failed" ? { ...refusal, effect: "repeatable" } : refusal;
      }
      const workspace = { ...ctx.workspace, cwd: dir };
      const intact = () => holds(ctx, checked, dir).catch(() => false);
      try {
        for (const [index, argv] of vectorsOf(binding, "prepare").entries()) {
          const ran = await runCommandStep(ctx, {
            agent,
            command: { run: [...argv], kind: FEEDBACK_PREPARE_KIND, name: `verify-prepare-${index + 1}` },
            completion,
            workspace,
            trusted: trusted("prepare", argv),
          });
          if (ran.kind === "failed") return failed(ran.error.code, ran.error.message, ran.error.details, false);
        }
        const artifactIds: string[] = [];
        for (const [index, argv] of binding.verify.entries()) {
          let treeAfter: string | null = null;
          const ran = await runCommandStep(ctx, {
            agent,
            command: { run: [...argv], kind: FEEDBACK_VERIFY_KIND, name: feedbackVerifyReceiptName(index) },
            completion,
            workspace,
            // It runs only on exactly the snapshot: checked again just before the command does.
            trusted: trusted("verify", argv, intact),
            receipt: async () => {
              treeAfter = await checkoutTree(ctx, checked.parent, dir).catch(() => null);
              const receipt: Omit<FeedbackVerifyCheck, "exitCode"> = {
                argv: [...argv],
                tree: checked.tree,
                treeAfter,
                assurance: FEEDBACK_VERIFY_ASSURANCE,
              };
              return receipt;
            },
          });
          const artifactId =
            ran.kind === "completed"
              ? ran.artifacts[0]?.id
              : ran.error.code === "COMMAND_FAILED"
                ? ran.error.details?.["artifactId"]
                : undefined;
          // Anything but a check that ran and exited (refused, a store error) fails the step, and a
          // command that may have changed the checkout is not run again.
          if (typeof artifactId !== "string")
            return ran.kind === "failed"
              ? failed(ran.error.code, ran.error.message, ran.error.details, false)
              : failed("RUN_STATE", "a verify check recorded no receipt", {}, false);
          artifactIds.push(artifactId);
          // A check that changed the files it checked leaves the next one nothing verified to run on.
          if (treeAfter !== checked.tree)
            return failed(
              "RUN_STATE",
              `verify check ${index + 1} changed the snapshot it checked`,
              { artifactId, tree: checked.tree, treeAfter },
              false,
            );
          // A verify command that exited non-zero is the answer "verify did not pass".
          if (ran.kind === "failed")
            return completed({
              artifactIds,
              data: { ran: index + 1, passed: false, tree: checked.tree, assurance: FEEDBACK_VERIFY_ASSURANCE },
            });
        }
        return completed({
          artifactIds,
          data: { ran: artifactIds.length, passed: true, tree: checked.tree, assurance: FEEDBACK_VERIFY_ASSURANCE },
        });
      } finally {
        await dropVerifyCheckout(ctx, dir);
      }
    },
  };
}

/** `custom:feedback-snapshot`: record the tree the agent left, on exactly the batch's head. */
export function feedbackSnapshotExecutor(
  source: AddressFeedbackSource | undefined,
): NodeExecutor<FeedbackSnapshotNode> {
  return {
    type: "custom:feedback-snapshot",
    async execute(ctx) {
      try {
        const { batch } = await admittedFeedbackRun(ctx, source);
        ownCheckout(ctx);
        if (ctx.nodeId !== FEEDBACK_SNAPSHOT_NODE)
          throw new OrreryError(
            "WORKFLOW_INVALID",
            `the snapshot is taken only in the '${FEEDBACK_SNAPSHOT_NODE}' step`,
          );
        // The agent never commits: a HEAD anywhere else has no explanation, and nothing is published.
        if ((await headOf(ctx)) !== batch.headSha) throw refuse("the checkout's HEAD is not the batch's head");
        const data: FeedbackSnapshot = {
          v: 1,
          batchId: batch.batchId,
          runId: ctx.run.id,
          parent: batch.headSha,
          tree: await checkoutTree(ctx, batch.headSha),
        };
        const artifact = await ctx.recordArtifact(
          { kind: FEEDBACK_SNAPSHOT_KIND, name: "snapshot", path: "", mediaType: "application/json", required: true },
          JSON.stringify(data),
          { parents: [], json: data },
        );
        return completed({ artifactIds: [artifact.id], data: { tree: data.tree } });
      } catch (error) {
        // It writes only a private index and objects: repeating it is safe.
        const refusal = refusedFeedbackStep(error);
        return refusal.kind === "failed" ? { ...refusal, effect: "repeatable" } : refusal;
      }
    },
  };
}

/**
 * The candidate commit for `snapshot`: a pure function of the daemon's own record (tree, parent,
 * the snapshot's recorded time, batch and run), so making it again gives the same object id.
 * Read back from the object: exactly those headers and that message, nothing else (no signature,
 * no encoding header).
 */
async function candidateCommit(
  ctx: StepContext,
  batch: FeedbackBatch,
  snapshot: { data: FeedbackSnapshot; artifact: Artifact },
): Promise<string> {
  const seconds = Math.floor(Date.parse(snapshot.artifact.createdAt) / 1000);
  if (!Number.isSafeInteger(seconds) || seconds < 0) throw refuse("the snapshot has no usable time");
  const date = `${seconds} +0000`;
  const title = `Address review feedback (batch ${batch.sequence} on pull request #${batch.lane.prNumber})`;
  const trailers = `${FEEDBACK_BATCH_TRAILER}: ${batch.batchId}\n${FEEDBACK_RUN_TRAILER}: ${ctx.run.id}`;
  const { tree, parent } = snapshot.data;
  const commit = await git(ctx, ["commit-tree", tree, "-p", parent, "-m", title, "-m", trailers], {
    env: { GIT_AUTHOR_DATE: date, GIT_COMMITTER_DATE: date },
  });
  const { name, email } = FEEDBACK_COMMIT_IDENTITY;
  const expected = [
    `tree ${tree}`,
    `parent ${parent}`,
    `author ${name} <${email}> ${date}`,
    `committer ${name} <${email}> ${date}`,
    "",
    title,
    "",
    trailers,
  ].join("\n");
  if (!GIT_OBJECT.test(commit) || (await git(ctx, ["cat-file", "commit", commit])) !== expected)
    throw refuse("the candidate commit is not what was asked for");
  return commit;
}

/** Pin `commit` as the run's candidate: create the ref only if absent; any other commit there is refused. */
async function pinCandidate(ctx: StepContext, commit: string): Promise<void> {
  const ref = feedbackCandidateRef(ctx.run.id);
  const existing = await git(ctx, ["rev-parse", "--verify", "--quiet", "--end-of-options", ref]).catch(() => "");
  if (existing) {
    if (existing !== commit) throw refuse("another commit is pinned as this run's candidate");
    return;
  }
  await git(ctx, ["update-ref", "--no-deref", ref, commit, ""]);
}

/** `custom:feedback-candidate`: commit the tested tree as trusted code, or record why there is none. */
export function feedbackCandidateExecutor(
  source: AddressFeedbackSource | undefined,
): NodeExecutor<FeedbackCandidateNode> {
  return {
    type: "custom:feedback-candidate",
    async execute(ctx) {
      try {
        const { batch } = await admittedFeedbackRun(ctx, source);
        ownCheckout(ctx);
        const [reportArtifact] = await ctx.resolveInputs([{ kind: FEEDBACK_REPORT_KIND, required: true }]);
        if (reportArtifact!.producedBy.runId !== ctx.run.id) throw refuse("the report was not written by this run");
        const report = reportArtifact!.data as unknown as Partial<FeedbackReport>;
        if (report.batchId !== batch.batchId || report.headSha !== batch.headSha)
          throw refuse("the report is not for this run's batch");
        const snapshot = snapshotOf(ctx, batch);
        const { parent, tree } = snapshot.data;
        // Nothing here moves HEAD, so a HEAD anywhere else has no explanation.
        if ((await headOf(ctx)) !== parent) throw refuse("the checkout's HEAD is not the batch's head");
        const record = async (
          candidate: string | null,
          reason?: FeedbackCandidate["reason"],
          assurance: FeedbackVerifyAssurance = FEEDBACK_VERIFY_ASSURANCE,
        ) => {
          const data: FeedbackCandidate = {
            v: 2,
            batchId: batch.batchId,
            runId: ctx.run.id,
            parent,
            tree,
            candidate,
            ...(reason ? { reason } : {}),
            assurance,
          };
          const artifact = await ctx.recordArtifact(
            {
              kind: FEEDBACK_CANDIDATE_KIND,
              name: "candidate",
              path: "",
              mediaType: "application/json",
              required: true,
            },
            JSON.stringify(data),
            { parents: [reportArtifact!.id, snapshot.artifact.id], json: data },
          );
          return completed({
            artifactIds: [artifact.id],
            data: { candidate, ...(reason ? { reason } : {}), assurance },
          });
        };
        if (report.verifyPassed !== true) return await record(null, "verify-failed");
        // Verify must have checked exactly the snapshot's tree: every receipt says it ran on it and
        // left it as it was.
        const verified = completedStep(ctx, FEEDBACK_VERIFY_NODE)?.result?.data as
          { tree?: unknown; assurance?: unknown; inputs?: unknown } | undefined;
        const verifiedTree = verified?.tree;
        const receipts = (report.verify ?? []).map(
          (receipt) => ctx.run.state.artifacts[receipt.artifactId]?.data as Partial<FeedbackVerifyCheck> | undefined,
        );
        if (
          verifiedTree !== tree ||
          receipts.length === 0 ||
          receipts.some(
            (receipt) =>
              receipt?.tree !== tree ||
              receipt.treeAfter !== tree ||
              (receipt.assurance !== FEEDBACK_VERIFY_ASSURANCE &&
                receipt.assurance !== FEEDBACK_BOUND_VERIFY_ASSURANCE),
          )
        )
          return await record(null, "candidate-mismatch");
        if (tree === (await git(ctx, ["rev-parse", "--verify", "--end-of-options", `${parent}^{tree}`])))
          return await record(null, "no-candidate");
        const commit = await candidateCommit(ctx, batch, snapshot);
        await pinCandidate(ctx, commit);
        // Input-bound only when the verify step and every receipt say so, on the same inputs of this tree.
        const stepInputs =
          verified?.assurance === FEEDBACK_BOUND_VERIFY_ASSURANCE
            ? FeedbackVerifyInputsSchema.safeParse(verified.inputs)
            : undefined;
        const bound =
          stepInputs?.success === true &&
          stepInputs.data.tree === tree &&
          receipts.every((receipt) => {
            const inputs = FeedbackVerifyInputsSchema.safeParse(receipt?.inputs);
            return (
              receipt?.assurance === FEEDBACK_BOUND_VERIFY_ASSURANCE &&
              inputs.success &&
              isDeepStrictEqual(inputs.data, stepInputs.data)
            );
          });
        return await record(commit, undefined, bound ? FEEDBACK_BOUND_VERIFY_ASSURANCE : FEEDBACK_VERIFY_ASSURANCE);
      } catch (error) {
        // Repeating it is safe: it makes the same commit again, and pins nothing else.
        const refusal = refusedFeedbackStep(error);
        return refusal.kind === "failed" ? { ...refusal, effect: "repeatable" } : refusal;
      }
    },
  };
}

/** Bind the command, snapshot and candidate nodes in `registry` to `source`; unbound, they refuse to run. */
export function bindAddressFeedbackCandidate(registry: NodeExecutorRegistry, source: AddressFeedbackSource): void {
  registry
    .register(feedbackCommandsExecutor(source))
    .register(feedbackSnapshotExecutor(source))
    .register(feedbackCandidateExecutor(source));
}
