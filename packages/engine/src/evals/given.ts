/**
 * `custom:eval-given` (#2472): records the artifacts a case gives a prompt template, before the step
 * that uses it, so the template reads them as it reads any earlier step's. Only the workflow Orrery
 * writes for a prompt target has this step: in any other it is refused when the workflow is checked.
 */
import { z } from "zod";
import { EVAL_GIVEN_NODE, EVAL_GIVEN_VAR, evalGivenKind, unlistedWorkflowKind } from "@orrery/core";
import { completed, failed, type NodeExecutor } from "../executors/types.js";

const Given = z.record(z.string(), z.string());

export const evalGivenExecutor: NodeExecutor = {
  type: EVAL_GIVEN_NODE,
  validate: () => ({ errors: [{ message: `'${EVAL_GIVEN_NODE}' is only for the workflows Orrery writes for evals` }] }),
  async execute(ctx) {
    const { run } = ctx.run.state;
    if (!run.evalTrial || unlistedWorkflowKind(run.workflowId) !== "eval-prompt")
      return failed("NOT_SUPPORTED", `'${EVAL_GIVEN_NODE}' runs only in an eval's own trial`, undefined, false, "none");
    // A case may give none when another one does.
    const given = Given.parse(run.vars[EVAL_GIVEN_VAR] ?? {});
    const artifactIds: string[] = [];
    for (const [name, text] of Object.entries(given))
      artifactIds.push(
        (await ctx.recordArtifact({ kind: evalGivenKind(name), name, path: "", required: true }, text)).id,
      );
    return completed({ artifactIds });
  },
};
