/**
 * The `address-feedback` workflow's command and candidate nodes (#1852, #453; incubating flag
 * `feedback-triggers`). Design: docs/feedback-triggers.md, "Execution".
 *
 * - `custom:feedback-commands` runs the binding's own `prepare` or `verify` vectors as command
 *   steps (`runCommandStep`, #1180) in the agent's sandbox, one after another. The vectors come
 *   from the binding the run was admitted under, never from the workflow, the run's vars or the
 *   feedback, and run only on the explicit allow rules enrollment writes. A verify command that
 *   exits non-zero is a result, not a failure: its output is recorded, the rest are skipped, and
 *   the report says verify did not pass. A command that is refused, or a prepare that fails, fails
 *   the step: the checkout cannot be trusted to have been checked.
 * - `custom:feedback-candidate` commits what the agent changed, as trusted daemon code, when the
 *   report says every verify vector passed: staged in the run's own checkout with no hook,
 *   fsmonitor or filter driver, committed with a fixed author and committer and trailers naming
 *   the batch and the run, on exactly the batch's head. The agent never commits. It records the
 *   candidate and its parent as the `feedback-candidate` artifact, which is what the publisher
 *   reads; or `candidate: null` with the reason when there is nothing to publish.
 */
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { z } from "zod";
import {
  AgentSelectorSchema,
  CompletionPolicySchema,
  OrreryError,
  type CustomNode,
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
  refusedFeedbackStep,
  type AddressFeedbackSource,
  type FeedbackReport,
} from "./address-feedback.js";

const exec = promisify(execFile);

/** The artifact kind of each prepare command's result. */
export const FEEDBACK_PREPARE_KIND = "feedback-prepare";
/** The artifact kind of the candidate record `custom:feedback-candidate` writes. */
export const FEEDBACK_CANDIDATE_KIND = "feedback-candidate";
/** Where the agent's outcome deliverable is written in the checkout; never committed. */
export const feedbackOutcomeDir = (runId: string) => `.orrery/work/feedback/${runId}`;
/** The fixed identity every candidate commit is authored and committed as. */
export const FEEDBACK_COMMIT_IDENTITY = Object.freeze({
  name: "Orrery feedback",
  email: "orrery-feedback@users.noreply.invalid",
});
/** The trailers that name a candidate's batch and run. */
export const FEEDBACK_BATCH_TRAILER = "Orrery-Feedback-Batch";
export const FEEDBACK_RUN_TRAILER = "Orrery-Run";

/** The `feedback-candidate` artifact's data. */
export interface FeedbackCandidate {
  v: 1;
  batchId: string;
  runId: string;
  /** The parent every candidate has: the batch's head. */
  parent: string;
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
export interface FeedbackCandidateNode extends CustomNode {
  type: "custom:feedback-candidate";
}

const NodeFieldsSchema = z.object({ vectors: z.enum(["prepare", "verify"]), agent: AgentSelectorSchema });

/** `custom:feedback-commands`: run the binding's prepare or verify vectors as command steps. */
export function feedbackCommandsExecutor(
  source: AddressFeedbackSource | undefined,
): NodeExecutor<FeedbackCommandsNode> {
  return {
    type: "custom:feedback-commands",
    async execute(ctx) {
      let vectors: "prepare" | "verify",
        argvs: readonly (readonly string[])[],
        agent: z.infer<typeof AgentSelectorSchema>;
      try {
        const fields = NodeFieldsSchema.safeParse(ctx.node);
        if (!fields.success)
          throw new OrreryError("WORKFLOW_INVALID", "a feedback commands step names its vectors and agent");
        const { binding } = await admittedFeedbackRun(ctx, source);
        ({ vectors, agent } = fields.data);
        argvs = vectors === "prepare" ? (binding.prepare ? [binding.prepare] : []) : binding.verify;
      } catch (error) {
        return refusedFeedbackStep(error);
      }
      const completion = CompletionPolicySchema.parse({ mode: "turn-end", maxFollowUps: 0, maxAttempts: 1 });
      const artifactIds: string[] = [];
      for (const [index, argv] of argvs.entries()) {
        const ran = await runCommandStep(ctx, {
          agent,
          command: {
            run: [...argv],
            kind: vectors === "verify" ? FEEDBACK_VERIFY_KIND : FEEDBACK_PREPARE_KIND,
            name: `${vectors}-${index + 1}`,
          },
          completion,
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
          return completed({ artifactIds, data: { ran: index + 1, passed: false } });
        }
        return failed(ran.error.code, ran.error.message, ran.error.details, false);
      }
      return completed({ artifactIds, data: { ran: argvs.length, passed: true } });
    },
  };
}

/** Git in the run's checkout: no hook, fsmonitor, submodule recursion, prompt or user configuration. */
async function git(ctx: StepContext, filters: readonly string[], ...args: string[]): Promise<string> {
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
  };
  const result = await exec(
    "git",
    [...CONTAINED, "-c", "commit.gpgSign=false", "-c", "core.autocrlf=false", ...filters, ...args],
    { cwd: ctx.workspace.cwd, env, timeout: 120_000, killSignal: "SIGKILL", maxBuffer: 16 * 1024 * 1024 },
  );
  return result.stdout.trim();
}

/** A commit's parents, author, committer and trailers, read back from the object itself. */
async function describeCommit(ctx: StepContext, commit: string) {
  const parents = (await git(ctx, [], "rev-list", "--parents", "-n", "1", commit, "--")).split(" ").slice(1);
  const who = await git(ctx, [], "log", "-1", "--format=%an%x00%ae%x00%cn%x00%ce", commit, "--");
  const trailers = await git(ctx, [], "log", "-1", "--format=%(trailers:only,unfold)", commit, "--");
  return { parents, who: who.split("\0"), trailers: trailers.split("\n").filter(Boolean) };
}

/** Whether `commit` is this run's candidate for this batch: exactly as `custom:feedback-candidate` makes one. */
async function isOwnCandidate(ctx: StepContext, commit: string, batchId: string, parent: string): Promise<boolean> {
  const { parents, who, trailers } = await describeCommit(ctx, commit);
  const { name, email } = FEEDBACK_COMMIT_IDENTITY;
  return (
    parents.length === 1 &&
    parents[0] === parent &&
    who.join("\0") === [name, email, name, email].join("\0") &&
    trailers.includes(`${FEEDBACK_BATCH_TRAILER}: ${batchId}`) &&
    trailers.includes(`${FEEDBACK_RUN_TRAILER}: ${ctx.run.id}`)
  );
}

/** `custom:feedback-candidate`: commit the tested change as trusted code, or record why there is none. */
export function feedbackCandidateExecutor(
  source: AddressFeedbackSource | undefined,
): NodeExecutor<FeedbackCandidateNode> {
  return {
    type: "custom:feedback-candidate",
    async execute(ctx) {
      try {
        const { batch } = await admittedFeedbackRun(ctx, source);
        if (ctx.workspace.rootProvisioning?.runId !== ctx.run.id)
          throw new OrreryError("RUN_STATE", "the run has no checkout of its own to commit in");
        const [reportArtifact] = await ctx.resolveInputs([{ kind: FEEDBACK_REPORT_KIND, required: true }]);
        if (reportArtifact!.producedBy.runId !== ctx.run.id)
          throw new OrreryError("RUN_STATE", "the report was not written by this run");
        const report = reportArtifact!.data as unknown as Partial<FeedbackReport>;
        if (report.batchId !== batch.batchId || report.headSha !== batch.headSha)
          throw new OrreryError("RUN_STATE", "the report is not for this run's batch");
        const parent = batch.headSha;
        const record = async (candidate: string | null, reason?: FeedbackCandidate["reason"]) => {
          const data: FeedbackCandidate = {
            v: 1,
            batchId: batch.batchId,
            runId: ctx.run.id,
            parent,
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
            { parents: [reportArtifact!.id], json: data },
          );
          return completed({ artifactIds: [artifact.id], data: { candidate, ...(reason ? { reason } : {}) } });
        };
        const head = await git(ctx, [], "rev-parse", "--verify", "--end-of-options", "HEAD^{commit}");
        if (head !== parent) {
          // A retry after a crash between the commit and its record finds its own candidate;
          // anything else moved the checkout (the agent never commits): nothing is published.
          if (await isOwnCandidate(ctx, head, batch.batchId, parent)) return await record(head);
          return await record(null, "candidate-mismatch");
        }
        if (report.verifyPassed !== true) return await record(null, "verify-failed");
        const filters = await noFilters(ctx.workspace.cwd);
        await git(ctx, filters, "add", "--all", "--", ".", `:(exclude,top)${feedbackOutcomeDir(ctx.run.id)}`);
        const staged = await git(ctx, filters, "diff", "--cached", "--name-only", "-z", "--no-renames");
        if (!staged.length) return await record(null, "no-candidate");
        await git(
          ctx,
          filters,
          "commit",
          "--quiet",
          "--no-verify",
          "--no-edit",
          "--cleanup=verbatim",
          "-m",
          `Address review feedback (batch ${batch.sequence} on pull request #${batch.lane.prNumber})`,
          "-m",
          `${FEEDBACK_BATCH_TRAILER}: ${batch.batchId}\n${FEEDBACK_RUN_TRAILER}: ${ctx.run.id}`,
        );
        const candidate = await git(ctx, [], "rev-parse", "--verify", "--end-of-options", "HEAD^{commit}");
        // Read back from the object: exactly one parent, the batch's head, and our identity.
        if (!(await isOwnCandidate(ctx, candidate, batch.batchId, parent)))
          throw new OrreryError("RUN_STATE", "the candidate commit is not what was committed");
        return await record(candidate);
      } catch (error) {
        // It may have staged or committed; repeating it is safe (it adopts its own candidate).
        const refusal = refusedFeedbackStep(error);
        return refusal.kind === "failed" ? { ...refusal, effect: "repeatable" } : refusal;
      }
    },
  };
}

/** Bind the command and candidate nodes in `registry` to `source`; unbound, they refuse to run. */
export function bindAddressFeedbackCandidate(registry: NodeExecutorRegistry, source: AddressFeedbackSource): void {
  registry.register(feedbackCommandsExecutor(source)).register(feedbackCandidateExecutor(source));
}
