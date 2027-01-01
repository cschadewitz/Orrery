/**
 * Starting an approved one-off workflow (#2444; incubating flag `one-off-workflows`, which also needs
 * `coordinator`): a graph the coordinator wrote for one task runs without becoming a workflow.
 *
 * - The graph is checked again (`checkOneOffWorkflow`) against the configuration in use, which must
 *   still be the generation the person approved it under. The graph must still have the approved
 *   digest, and every published workflow it can reach, through others too, the approved revision.
 * - It is recorded in the workflow-version store alone, under an id made from the action and the
 *   digest (`oneOffWorkflowId`), so no list, configuration file or generation ever holds it. The
 *   orchestrator refuses such an id on every start but this one (`core/workflow/unlisted.ts`).
 * - The run is admitted through the same retry-safe direct admission `runs.admit` uses, as the
 *   approver, with an authority that grants this one graph (`DirectAdmissionAuthority.oneOff`).
 *
 * The admission's key is the action's id, so an action starts its graph at most once. A second call
 * for an action answers what the first left behind and never goes on with it: a start that was
 * interrupted stays `unknown`, and the approval is not used twice.
 *
 * `refused` is a promise that this action made no run and that none will come of it. Whatever cannot
 * promise that is `unknown`.
 */
import { isDeepStrictEqual } from "node:util";
import {
  checkOneOffWorkflow,
  oneOffDefinition,
  oneOffReach,
  oneOffWorkflowId,
  OrreryError,
  type MutationActor,
  type RunOneOffWorkflowArgs,
  type RunTurnLimit,
} from "@orrery/core";
import { workflowRevision, type ConfigurationGenerations } from "@orrery/engine";
import type { WorkflowVersionStore } from "@orrery/store";
import type {
  DirectAdmissionAuthority,
  DirectAdmissionCommand,
  DirectAdmissionResult,
  RetryResult,
} from "../../../core/src/model/admission-retry.js";
import { directAdmissionAuthority, type AdmissionAuthorities, type AdmissionRetryModel } from "../admission-retry.js";
import { authForbidden } from "../auth/errors.js";
import type { Authorizer } from "../auth/guard.js";
import { holds, type Permission, type Principal } from "../auth/principal.js";

/** What publishing and starting a workflow through the coordinator need today. */
export const ONE_OFF_START_PERMISSIONS = [
  "coordinator.use",
  "config.read",
  "config.write",
  "runs.start",
] as const satisfies readonly Permission[];

export interface OneOffStartInput extends Pick<RunOneOffWorkflowArgs, "task" | "graph" | "inputs"> {
  turnLimit: RunTurnLimit;
  /** The graph's digest and the configuration generation the person approved. */
  graphRevision: string;
  configGeneration: string;
  /** Every published workflow the run can reach, as approved (`checked.workflows`), in any order. */
  workflows: readonly { id: string; version: string; revision: string }[];
  /** Who approved the action. The run is theirs. */
  approver: MutationActor;
  /** The thread and the action that was approved. */
  via: { coordinator: string; action: string };
  /**
   * Asked just before the first write, with nothing awaited in between. Throws when the approval has
   * lapsed or no longer stands; the start is then refused with that error's code and message.
   */
  check: () => void;
}

export type OneOffStartAnswer =
  | { state: "started"; runId: string; operationId: string }
  | { state: "refused"; code: string; message: string }
  | { state: "unknown"; message: string; operationId?: string; runId?: string };

export type OneOffStart = (input: OneOffStartInput) => Promise<OneOffStartAnswer>;

export interface OneOffStartOptions {
  workspaceId: string;
  authorizer: Authorizer;
  /** The approver as their credential stands now. Throws when it is gone. */
  principal(approver: MutationActor): Promise<Principal>;
  admissions: Pick<AdmissionRetryModel, "admitRetry" | "find">;
  generations: Pick<ConfigurationGenerations, "captureUnlisted" | "validationContext">;
  workflows: Pick<WorkflowVersionStore, "put">;
  /** Throws while the daemon admits no new work (`newAdmissionFence`). */
  admissionOpen?: (() => void) | undefined;
}

const UNKNOWN = "the start was interrupted, so whether the one-off workflow runs is not known; look for its run";

export function oneOffStart(options: OneOffStartOptions): OneOffStart {
  return async (input) => {
    const { via, task, graph, inputs, graphRevision } = input;
    const idempotencyKey = `one-off:${via.action}`;
    const actor: MutationActor = {
      principalId: input.approver.principalId,
      ...(input.approver.credentialId !== undefined ? { credentialId: input.approver.credentialId } : {}),
    };
    const oneOff = { task, graphRevision };
    const coordinator = {
      workspaceId: options.workspaceId,
      threadId: via.coordinator,
      actionId: via.action,
      attribution: "verified",
    } as const;

    // The grants beyond `runs.start` are what the start needs. The run, once made, is driven under
    // the same authority as any admitted run.
    let starting = true;
    const principal = async () => {
      const now = await options.principal(input.approver);
      if (
        starting &&
        (now.scope.workflows !== "*" || !ONE_OFF_START_PERMISSIONS.every((permission) => holds(now, permission)))
      )
        throw authForbidden();
      return now;
    };
    const direct: DirectAdmissionAuthority = {
      ...directAdmissionAuthority({
        workspaceId: options.workspaceId,
        actor,
        authorizer: options.authorizer,
        principal,
      }),
      oneOff,
    };
    const authorities: AdmissionAuthorities = {
      principalId: actor.principalId,
      workspaceId: options.workspaceId,
      check: async () => void (await principal()),
      request: () => Promise.reject(new OrreryError("NOT_SUPPORTED", "a one-off workflow submits no requests")),
      direct: async () => direct,
    };
    /** What this action's key already holds; `undefined` when nothing was ever claimed under it. */
    const earlier = async (): Promise<OneOffStartAnswer | undefined> => {
      const found = await options.admissions.find(idempotencyKey, authorities);
      return found.state === "absent" ? undefined : answer(found);
    };
    /**
     * Whether nothing was ever claimed under this action's key, asked without the approver's grants,
     * which may be gone by now. It authorizes no claim it finds, so it says nothing more about one.
     */
    const unclaimed = async (): Promise<boolean> => {
      const authorize = () => Promise.reject(authForbidden());
      try {
        const found = await options.admissions.find(idempotencyKey, {
          ...authorities,
          check: async () => {},
          direct: async () => ({ ...direct, authorize }),
        });
        return found.state === "absent";
      } catch {
        return false;
      }
    };
    /** After a failure: what the key holds, and `refused` only when it is known to hold nothing. */
    const failed = async (error: unknown): Promise<OneOffStartAnswer> => {
      try {
        return (await earlier()) ?? refusal(error);
      } catch {
        return (await unclaimed()) ? refusal(error) : { state: "unknown", message: UNKNOWN };
      }
    };

    try {
      try {
        await principal();
      } catch (error) {
        return await failed(error);
      }
      let before: OneOffStartAnswer | undefined;
      try {
        before = await earlier();
      } catch {
        return { state: "unknown", message: UNKNOWN };
      }
      if (before) return before;

      try {
        options.admissionOpen?.();
        const { definition, launch } = await options.generations.captureUnlisted((material) => {
          if (material.snapshot.id !== input.configGeneration)
            throw new OrreryError(
              "CONFIG_STALE",
              "the configuration changed since this one-off workflow was approved; propose it again",
            );
          const context = options.generations.validationContext(material);
          const checked = checkOneOffWorkflow({ graph, inputs }, context);
          if (!checked.ok) {
            const [first] = checked.validation.errors;
            throw new OrreryError(
              "WORKFLOW_INVALID",
              `the one-off workflow is not valid${first ? `: ${first.path} ${first.message}` : ""}`,
              { errors: checked.validation.errors },
            );
          }
          if (checked.revision !== graphRevision)
            throw new OrreryError("WORKFLOW_INVALID", "this is not the one-off workflow that was approved");
          const reached = oneOffReach(checked.graph, context.workflow).reached.map(({ definition }) => ({
            id: definition.id,
            version: definition.version,
            revision: workflowRevision(definition),
          }));
          if (!isDeepStrictEqual(byId(reached), byId(input.workflows)))
            throw new OrreryError(
              "WORKFLOW_INVALID",
              "a published workflow it runs changed since this one-off workflow was approved; propose it again",
            );
          return oneOffDefinition(checked.graph, { id: oneOffWorkflowId(via.action, graphRevision), task });
        });
        const run = { vars: inputs, coordinator, oneOff, turnLimit: input.turnLimit };
        await launch.validateStartRun({ actor, ...run });
        await principal();
        const command: DirectAdmissionCommand = {
          workflowId: launch.workflow.id,
          workflowVersion: launch.workflow.version,
          expectedWorkflowRevision: launch.workflow.revision,
          expectedConfigGeneration: launch.generationId,
          ...run,
        };
        input.check();
        await options.workflows.put(definition);
        return answer(await options.admissions.admitRetry(command, { idempotencyKey }, direct));
      } catch (error) {
        // From the claim on, a run may exist.
        return await failed(error);
      }
    } finally {
      starting = false;
    }
  };
}

const byId = (workflows: OneOffStartInput["workflows"]) =>
  Object.fromEntries(workflows.map(({ id, version, revision }) => [id, { version, revision }]));

function refusal(error: unknown): OneOffStartAnswer {
  const code = (error as { code?: unknown } | undefined)?.code;
  return typeof code === "string" && error instanceof Error
    ? { state: "refused", code, message: error.message }
    : { state: "refused", code: "RUN_STATE", message: "the one-off workflow could not be started" };
}

function answer(response: RetryResult<unknown>): OneOffStartAnswer {
  const { operationId } = response;
  if (response.state !== "resolved") return { state: "unknown", message: UNKNOWN, operationId };
  const result = response.result as DirectAdmissionResult;
  if (result.state === "accepted") return { state: "started", runId: result.runId, operationId };
  // A `run.admit` hook's refusal is recorded as final by admission: the reserved run never exists.
  if (result.state === "recoverable-failure" && result.failure.code === "HOOK_REFUSED")
    return { state: "refused", code: result.failure.code, message: result.failure.message };
  return {
    state: "unknown",
    message: UNKNOWN,
    operationId,
    ...(result.state === "recoverable-failure" && result.runId !== undefined ? { runId: result.runId } : {}),
  };
}
