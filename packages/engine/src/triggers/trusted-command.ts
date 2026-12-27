/**
 * The grant a feedback trigger's trusted `prepare` or `verify` step gives its command step (#449;
 * experimental flag `feedback-triggers`, #1852), in place of an allow rule in the agent's policy.
 * Design: docs/feedback-triggers.md, "Profile digest".
 *
 * The grant is scoped to one execution: the session runs the command only in the run it names
 * and only for exactly its argv (`TrustedCommandGrant` in @orrery/agents), and `confirm` re-reads
 * the binding just before the command runs. It holds only while the binding the run was admitted
 * under still exists, is enabled, is at the revision the batch was sealed under, and still names
 * this argv as its `prepare` or one of its `verify` vectors. Anything else refuses the command,
 * so a disable, an unenrollment or any change to the binding stops the commands of runs it
 * admitted earlier. Nothing is written anywhere, so nothing outlives the run.
 */
import type { FeedbackArgv, FeedbackBinding } from "@orrery/core";

/** The binding a run was admitted under, as its sealed batch records it. */
export interface FeedbackAdmittedBinding {
  readonly bindingId: string;
  readonly bindingRevision: number;
}

const sameArgv = (a: readonly string[], b: FeedbackArgv) =>
  a.length === b.length && a.every((word, index) => word === b[index]);

/** Why `argv` may not run as `role` for a run admitted under `admitted`, or undefined when it may. */
export function feedbackTrustedCommandProblem(input: {
  admitted: FeedbackAdmittedBinding;
  /** The binding as it reads now. */
  binding: FeedbackBinding | undefined;
  role: "prepare" | "verify";
  argv: readonly string[];
}): string | undefined {
  const { admitted, binding, role, argv } = input;
  if (!binding || binding.bindingId !== admitted.bindingId) return `binding ${admitted.bindingId} is gone`;
  if (binding.revision !== admitted.bindingRevision)
    return `binding ${admitted.bindingId} is at revision ${binding.revision}, not ${admitted.bindingRevision}`;
  if (binding.state !== "enabled") return `binding ${admitted.bindingId} is ${binding.state}`;
  const vectors = role === "prepare" ? (binding.prepare ? [binding.prepare] : []) : binding.verify;
  if (!vectors.some((vector) => sameArgv(argv, vector)))
    return `binding ${admitted.bindingId} has no such ${role} command`;
  return undefined;
}

/**
 * The grant for `runCommandStep`'s `trusted` option: `confirm` re-reads the binding with
 * `readBinding` and checks it with `feedbackTrustedCommandProblem`. A read that throws refuses.
 */
export function feedbackTrustedCommand(input: {
  admitted: FeedbackAdmittedBinding;
  role: "prepare" | "verify";
  argv: readonly string[];
  readBinding: () => Promise<FeedbackBinding | undefined>;
}): { source: string; confirm(): Promise<boolean> } {
  const argv = [...input.argv];
  return {
    source: `feedback-trigger:${input.admitted.bindingId}@${input.admitted.bindingRevision}`,
    confirm: async () =>
      feedbackTrustedCommandProblem({
        admitted: input.admitted,
        binding: await input.readBinding(),
        role: input.role,
        argv,
      }) === undefined,
  };
}
