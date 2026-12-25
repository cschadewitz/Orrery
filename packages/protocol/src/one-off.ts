/**
 * One-off workflows on the wire (#2440, protocol 2.179; incubating flag `one-off-workflows`, which
 * also needs `coordinator`). No new daemon method: the coordinator has two tools, and the approval
 * card reads the proposed action from `coordinator.actions.list`.
 *
 * - `check_one_off_workflow` takes a whole graph and its inputs and answers
 *   `CheckOneOffWorkflowResultSchema`. It stores nothing.
 * - `run_one_off_workflow` proposes an action. Its arguments are the agent's
 *   (`RunOneOffWorkflowArgsSchema`) with the daemon's own reading of them under
 *   `COORDINATOR_CHECKED_ONE_OFF_KEY`, so the approval's `argsDigest` binds both.
 * - The run it starts carries `oneOff` and `turnLimit` on its row (`runs.ts`).
 */
import { z } from "zod";
import { OneOffRevisionSchema, RunOneOffWorkflowArgsSchema, RunTurnLimitSchema } from "@orrery/core/schemas";
import { ValidationResultSchema } from "./workflow-inputs.js";

export {
  CHECK_ONE_OFF_WORKFLOW_TOOL,
  CheckOneOffWorkflowArgsSchema,
  ONE_OFF_DEFAULT_MAX_TURNS,
  ONE_OFF_WORKFLOWS_FLAG,
  RUN_ONE_OFF_WORKFLOW_TOOL,
  RUN_TURN_LIMIT_MAX,
  RunOneOffWorkflowArgsSchema,
  type CheckOneOffWorkflowArgs,
  type RunOneOffWorkflowArgs,
} from "@orrery/core/schemas";

/**
 * What a check answers. An issue's path is where it is in the arguments:
 * `graph.nodes.fix.body.graph.nodes.build.prompt`. `guards` is there exactly when
 * `validation.ok` is: the graph's digest, and the configuration generation it was checked against.
 */
export const CheckOneOffWorkflowResultSchema = z
  .object({
    validation: ValidationResultSchema,
    guards: z.object({ graphRevision: OneOffRevisionSchema, configGeneration: z.string().min(1) }).optional(),
    asOf: z.iso.datetime(),
  })
  .refine((r) => r.validation.ok === (r.guards !== undefined), { message: "guards come with a valid graph only" });
export type CheckOneOffWorkflowResult = z.infer<typeof CheckOneOffWorkflowResultSchema>;

/** The key of a `run_one_off_workflow` action's arguments that holds the daemon's reading of them. */
export const COORDINATOR_CHECKED_ONE_OFF_KEY = "checked";

/**
 * Whether an agent may run shell commands without asking a person, under the rules in force when
 * the graph was proposed: `any` command, `some` (a rule allows certain ones), `none`, or `unknown`,
 * which a card shows as something to be careful about and never as `none`.
 */
export const OneOffShellSchema = z.enum(["any", "some", "none", "unknown"]);
export type OneOffShell = z.infer<typeof OneOffShellSchema>;

/**
 * What the graph alone does not say, as the daemon read it when the action was proposed. The card
 * draws this beside the graph; the start is refused if the graph's digest or the configuration
 * generation is no longer this. `path` is where in the graph, as the check's issues name places.
 */
export const CoordinatorCheckedOneOffSchema = z.strictObject({
  graphRevision: OneOffRevisionSchema,
  configGeneration: z.string().min(1),
  /** The limit the run starts with: the proposed one, or the configured default. */
  turnLimit: RunTurnLimitSchema,
  /** One for every prompt an agent is sent: each agent step, and each decision an agent makes. */
  agents: z.array(
    z.strictObject({
      path: z.string().min(1),
      agentId: z.string().min(1),
      hostId: z.string().min(1),
      model: z.string().min(1).optional(),
      shell: OneOffShellSchema,
      /** The template's whole text, for a step that names one instead of a prompt of its own. */
      template: z.strictObject({ id: z.string().min(1), text: z.string() }).optional(),
    }),
  ),
  /** One for every place the graph runs a published workflow. */
  workflows: z.array(
    z.strictObject({
      path: z.string().min(1),
      id: z.string().min(1),
      name: z.string().min(1),
      version: z.string().min(1),
      revision: z.string().min(1),
    }),
  ),
});
export type CoordinatorCheckedOneOff = z.infer<typeof CoordinatorCheckedOneOffSchema>;

/** The whole arguments of a proposed `run_one_off_workflow` action, as its card reads them. */
export const CoordinatorOneOffActionArgsSchema = RunOneOffWorkflowArgsSchema.extend({
  [COORDINATOR_CHECKED_ONE_OFF_KEY]: CoordinatorCheckedOneOffSchema,
});
export type CoordinatorOneOffActionArgs = z.infer<typeof CoordinatorOneOffActionArgsSchema>;
