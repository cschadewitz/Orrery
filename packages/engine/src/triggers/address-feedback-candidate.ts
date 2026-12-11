/**
 * The `address-feedback` workflow's command, snapshot and candidate nodes (#1852, #453; incubating
 * flag `feedback-triggers`). Design: docs/feedback-triggers.md, "Execution".
 *
 * - `custom:feedback-commands` runs the binding's own `prepare` or `verify` vectors as command
 *   steps (`runCommandStep`, #1180) in the agent's sandbox, one after another. The vectors come
 *   from the binding the run was admitted under, never from the workflow, the run's vars or the
 *   feedback. Each runs under a per-run grant (`CommandOptions.grant`): right before it runs, the
 *   run is checked again as admitted, under the same binding revision, for exactly that argv. No
 *   standing allow rule runs it, and a deny in the agent's policy still wins. A verify command
 *   that exits non-zero is a result, not a failure: its output is recorded, the rest are skipped,
 *   and the report says verify did not pass. A command that is refused, or a prepare that fails,
 *   fails the step.
 * - `custom:feedback-snapshot` runs after the agent: it captures what the checkout holds as an
 *   immutable git tree (a private index, no hook, fsmonitor or filter driver, the agent's answer
 *   left out) on exactly the batch's head, and records it. A moved HEAD is refused: the agent
 *   never commits. Verify then checks that the checkout is exactly that tree before and after its
 *   commands, and says which tree it verified (`tree`, null when the checkout changed meanwhile).
 * - `custom:feedback-candidate` makes the candidate from the snapshot, never from the checkout as
 *   it is later: when every verify vector passed on exactly the snapshot's tree, it writes a commit
 *   of that tree on the batch's head with `git commit-tree`, a fixed identity, the snapshot's
 *   recorded time and trailers naming the batch and the run. Everything it is made of is in the
 *   daemon's own durable run record (the snapshot artifact), so a retry after a crash makes the
 *   very same commit again rather than recognising one by its labels. The commit is pinned under
 *   `refs/orrery/feedback/<run>/candidate`, created only if absent: a ref already there for any
 *   other commit is refused, never adopted. It records the candidate, its tree and parent as the
 *   `feedback-candidate` artifact, which is what the publisher reads; or `candidate: null` with the
 *   reason. HEAD, the index and the working tree are never changed.
 *
 * Incubating, not a certified guard: the tree binding covers files git tracks or would add, not
 * ignored files the commands may read, and the checkout is compared, not isolated.
 */
import { execFile } from "node:child_process";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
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
import {
  admittedFeedbackRun,
  FEEDBACK_REPORT_KIND,
  FEEDBACK_VERIFY_KIND,
  FEEDBACK_VERIFY_NODE,
  feedbackVerifyReceiptName,
  refusedFeedbackStep,
  type AddressFeedbackSource,
  type FeedbackReport,
} from "./address-feedback.js";

const exec = promisify(execFile);

/** The artifact kind of each prepare command's result. */
export const FEEDBACK_PREPARE_KIND = "feedback-prepare";
/** The artifact kind of the snapshot `custom:feedback-snapshot` records. */
export const FEEDBACK_SNAPSHOT_KIND = "feedback-snapshot";
/** The workflow node that takes the snapshot; only its record counts. */
export const FEEDBACK_SNAPSHOT_NODE = "snapshot";
/** The artifact kind of the candidate record `custom:feedback-candidate` writes. */
export const FEEDBACK_CANDIDATE_KIND = "feedback-candidate";
/** Where the agent's outcome deliverable is written in the checkout; never committed. */
export const feedbackOutcomeDir = (runId: string) => `.orrery/work/feedback/${runId}`;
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

/** The `feedback-snapshot` artifact's data: the tree the agent left, on the batch's head. */
export const FeedbackSnapshotSchema = z.strictObject({
  v: z.literal(1),
  batchId: z.string().min(1),
  runId: z.string().min(1),
  parent: z.string().regex(GIT_OBJECT),
  tree: z.string().regex(GIT_OBJECT),
});
export type FeedbackSnapshot = z.infer<typeof FeedbackSnapshotSchema>;

/** The `feedback-candidate` artifact's data. */
export interface FeedbackCandidate {
  v: 1;
  batchId: string;
  runId: string;
  /** The parent every candidate has: the batch's head. */
  parent: string;
  /** The snapshot's tree: what verify checked and what the candidate holds. */
  tree: string;
  /** The commit to publish, or null when there is none (`reason` says why). */
  candidate: string | null;
  reason?: Extract<FeedbackReasonCode, "no-candidate" | "verify-failed" | "candidate-mismatch">;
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
const sameArgv = (a: readonly string[], b: readonly string[]) =>
  a.length === b.length && a.every((word, i) => word === b[i]);
const vectorsOf = (binding: FeedbackBinding, vectors: "prepare" | "verify"): readonly (readonly string[])[] =>
  vectors === "prepare" ? (binding.prepare ? [binding.prepare] : []) : binding.verify;

/** Git in the run's checkout: no hook, fsmonitor, submodule recursion, prompt or user configuration. */
async function git(
  ctx: StepContext,
  args: readonly string[],
  options: { filters?: readonly string[]; index?: string; env?: NodeJS.ProcessEnv } = {},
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
    { cwd: ctx.workspace.cwd, env, timeout: 120_000, killSignal: "SIGKILL", maxBuffer: 16 * 1024 * 1024 },
  );
  return result.stdout.trim();
}

const headOf = (ctx: StepContext) => git(ctx, ["rev-parse", "--verify", "--end-of-options", "HEAD^{commit}"]);

/**
 * The tree the checkout holds now, on `parent`: every file git tracks or would add, the agent's
 * answer left out, staged in a private index (the checkout's own index is not read or changed).
 */
async function checkoutTree(ctx: StepContext, parent: string): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), "orrery-feedback-index-"));
  const index = join(dir, "index");
  try {
    const filters = await noFilters(ctx.workspace.cwd);
    await git(ctx, ["read-tree", "--end-of-options", `${parent}^{tree}`], { filters, index });
    await git(ctx, ["add", "--all", "--", ".", `:(exclude,top)${feedbackOutcomeDir(ctx.run.id)}`], {
      filters,
      index,
    });
    return await git(ctx, ["write-tree"], { filters, index });
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

/** Whether the checkout is exactly `snapshot`: HEAD on its parent and the same tree. */
async function holds(ctx: StepContext, snapshot: FeedbackSnapshot): Promise<boolean> {
  return (await headOf(ctx)) === snapshot.parent && (await checkoutTree(ctx, snapshot.parent)) === snapshot.tree;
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

/** `custom:feedback-commands`: run the binding's prepare or verify vectors as command steps. */
export function feedbackCommandsExecutor(
  source: AddressFeedbackSource | undefined,
): NodeExecutor<FeedbackCommandsNode> {
  return {
    type: "custom:feedback-commands",
    async execute(ctx) {
      let vectors: "prepare" | "verify",
        argvs: readonly (readonly string[])[],
        agent: z.infer<typeof AgentSelectorSchema>,
        revision: number,
        snapshot: FeedbackSnapshot | undefined;
      try {
        const fields = NodeFieldsSchema.safeParse(ctx.node);
        if (!fields.success)
          throw new OrreryError("WORKFLOW_INVALID", "a feedback commands step names its vectors and agent");
        const { binding, batch } = await admittedFeedbackRun(ctx, source);
        ({ vectors, agent } = fields.data);
        if (vectors === "verify" && ctx.nodeId !== FEEDBACK_VERIFY_NODE)
          throw new OrreryError(
            "WORKFLOW_INVALID",
            `the verify vectors run only in the '${FEEDBACK_VERIFY_NODE}' step`,
          );
        argvs = vectorsOf(binding, vectors);
        revision = binding.revision;
        // Verify checks the snapshot's tree: the checkout must hold exactly it before anything runs.
        if (vectors === "verify") {
          ownCheckout(ctx);
          snapshot = snapshotOf(ctx, batch).data;
          if (!(await holds(ctx, snapshot))) throw refuse("the checkout changed after it was snapshotted");
        }
      } catch (error) {
        return refusedFeedbackStep(error);
      }
      const completion = CompletionPolicySchema.parse({ mode: "turn-end", maxFollowUps: 0, maxAttempts: 1 });
      const artifactIds: string[] = [];
      // The tree verify checked: the snapshot's, if the checkout still holds exactly it afterwards.
      const verified = async () => (snapshot && (await holds(ctx, snapshot)) ? snapshot.tree : null);
      for (const [index, argv] of argvs.entries()) {
        const ran = await runCommandStep(ctx, {
          agent,
          command: {
            run: [...argv],
            kind: vectors === "verify" ? FEEDBACK_VERIFY_KIND : FEEDBACK_PREPARE_KIND,
            name: vectors === "verify" ? feedbackVerifyReceiptName(index) : `prepare-${index + 1}`,
          },
          completion,
          // Per run, per command: the run as admitted, the same binding revision, exactly this argv.
          grant: {
            argv: [...argv],
            authorize: async (command) => {
              try {
                const now = await admittedFeedbackRun(ctx, source);
                const expected = vectorsOf(now.binding, vectors)[index];
                return (
                  now.binding.revision === revision &&
                  expected !== undefined &&
                  sameArgv(expected, argv) &&
                  sameArgv(command, argv)
                );
              } catch {
                return false;
              }
            },
          },
        });
        if (ran.kind === "completed") {
          artifactIds.push(...ran.artifacts.map((artifact) => artifact.id));
          continue;
        }
        // A verify command that ran and exited non-zero is the answer "verify did not pass"; its
        // output is recorded. Anything else (refused, a prepare that failed, a store error) fails
        // the step, and a command that may have changed the checkout is not run again.
        if (vectors === "verify" && ran.error.code === "COMMAND_FAILED") {
          const artifactId = ran.error.details?.["artifactId"];
          if (typeof artifactId === "string") artifactIds.push(artifactId);
          return completed({ artifactIds, data: { ran: index + 1, passed: false, tree: await verified() } });
        }
        return failed(ran.error.code, ran.error.message, ran.error.details, false);
      }
      return completed({
        artifactIds,
        data: { ran: argvs.length, passed: true, ...(vectors === "verify" ? { tree: await verified() } : {}) },
      });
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
        const record = async (candidate: string | null, reason?: FeedbackCandidate["reason"]) => {
          const data: FeedbackCandidate = {
            v: 1,
            batchId: batch.batchId,
            runId: ctx.run.id,
            parent,
            tree,
            candidate,
            ...(reason ? { reason } : {}),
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
          return completed({ artifactIds: [artifact.id], data: { candidate, ...(reason ? { reason } : {}) } });
        };
        if (report.verifyPassed !== true) return await record(null, "verify-failed");
        // Verify must have checked exactly the snapshot's tree, and found the checkout unchanged after.
        const verifiedTree = (completedStep(ctx, FEEDBACK_VERIFY_NODE)?.result?.data as { tree?: unknown } | undefined)
          ?.tree;
        if (verifiedTree !== tree) return await record(null, "candidate-mismatch");
        if (tree === (await git(ctx, ["rev-parse", "--verify", "--end-of-options", `${parent}^{tree}`])))
          return await record(null, "no-candidate");
        const commit = await candidateCommit(ctx, batch, snapshot);
        await pinCandidate(ctx, commit);
        return await record(commit);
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
