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

/** One for every prompt an agent is sent: an agent step, or a decision an agent makes. */
const CheckedAgentSchema = z.strictObject({
  path: z.string().min(1),
  agentId: z.string().min(1),
  hostId: z.string().min(1),
  model: z.string().min(1).optional(),
  shell: OneOffShellSchema,
});

/**
 * One for every gate and every decision a person makes. `automatic` is null when only a person can
 * answer. Otherwise the gate answers itself with `option` (an option's id) whenever the expression
 * `when` holds, and nobody is asked: a card shows both, and never counts it as a stop for a person.
 * Either kind may also sit on a route the run does not take.
 */
const CheckedQuestionSchema = z.strictObject({
  path: z.string().min(1),
  automatic: z.strictObject({ when: z.string().min(1), option: z.string().min(1) }).nullable(),
});

/**
 * A published workflow the run can reach. What a one-off graph may not hold, this may: `extras`
 * names each such thing by its field (`command`, `hooks`, `secretEnv`, `capabilities`, `fork`,
 * `subagents`, ...), or `plugin` for a plugin step and `secretInput` for an input. It is an open
 * list, so a card shows a name it does not know as it is. Paths begin `workflow(<id>)`.
 */
const CheckedWorkflowSchema = z.strictObject({
  id: z.string().min(1),
  name: z.string().min(1),
  version: z.string().min(1),
  revision: z.string().min(1),
  agents: z.array(CheckedAgentSchema),
  questions: z.array(CheckedQuestionSchema),
  /** The published workflows it runs in turn. Each has an entry of its own. */
  runs: z.array(z.string().min(1)),
  extras: z.array(z.strictObject({ path: z.string().min(1), what: z.string().min(1) })),
});

/**
 * What the graph alone does not say, as the daemon read it when the action was proposed. The card
 * draws this beside the graph. The start is refused if the graph's digest, the configuration
 * generation or the revision of any workflow in `workflows` is no longer this. `path` is where in
 * the graph, as the check's issues name places.
 *
 * A card must not say that no command or hook is involved because the graph has none:
 *
 * - `workflows` may, and says so in `extras`.
 * - Hooks set in the configuration, not in a workflow, run for one-off runs as for any other, and
 *   are not listed here.
 * - An agent runs its own shell commands, as far as `shell` says.
 */
export const CoordinatorCheckedOneOffSchema = z
  .strictObject({
    graphRevision: OneOffRevisionSchema,
    configGeneration: z.string().min(1),
    /** The limit the run starts with: the proposed one, or the configured default. */
    turnLimit: RunTurnLimitSchema,
    agents: z.array(
      CheckedAgentSchema.extend({
        /** The template's whole text, for a step that names one instead of a prompt of its own. */
        template: z.strictObject({ id: z.string().min(1), text: z.string() }).optional(),
      }),
    ),
    questions: z.array(CheckedQuestionSchema),
    /** One for every place the graph itself runs a published workflow, by its id. */
    runs: z.array(z.strictObject({ path: z.string().min(1), id: z.string().min(1) })),
    /** Every published workflow the run can reach, through others too, once each. */
    workflows: z.array(CheckedWorkflowSchema),
  })
  .superRefine((checked, ctx) => {
    const listed = new Set(checked.workflows.map((w) => w.id));
    if (listed.size !== checked.workflows.length)
      ctx.addIssue({ code: "custom", path: ["workflows"], message: "lists a workflow twice" });
    const named = [...checked.runs.map((r) => r.id), ...checked.workflows.flatMap((w) => w.runs)];
    for (const id of new Set(named))
      if (!listed.has(id))
        ctx.addIssue({ code: "custom", path: ["workflows"], message: `does not list '${id}', which would run` });
  });
export type CoordinatorCheckedOneOff = z.infer<typeof CoordinatorCheckedOneOffSchema>;

/** The whole arguments of a proposed `run_one_off_workflow` action, as its card reads them. */
export const CoordinatorOneOffActionArgsSchema = RunOneOffWorkflowArgsSchema.extend({
  [COORDINATOR_CHECKED_ONE_OFF_KEY]: CoordinatorCheckedOneOffSchema,
});
export type CoordinatorOneOffActionArgs = z.infer<typeof CoordinatorOneOffActionArgsSchema>;
