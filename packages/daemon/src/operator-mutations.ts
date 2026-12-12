/** MCP aliases compose existing authenticated services; they own no durable lifecycle. */
import { OrreryError } from "@orrery/core";
import { coordinatorToRecord } from "./coordinator/admit-field.js";
import {
  OperatorMutationContracts,
  type OperatorCommandOutcome,
  type OperatorMutationName,
  type OperatorMutationParams,
} from "@orrery/protocol";
import type { MethodContext, MethodTable } from "./methods.js";
import { newAdmissionFence } from "./admission-retry.js";
import { revisionAuthority } from "./revision-input.js";
import { assertPresentation } from "./operator-commands.js";
import type { AnswerGuard, CancelGuard } from "@orrery/engine";
import type { RetryResult } from "../../core/src/model/admission-retry.js";

const unavailableCommand = () => new OrreryError("RUN_STATE", "Operator command is unavailable");

export interface OperatorMutationComposition {
  /** Refreshes the invocation's original credential. Never accepts caller authority. */
  current(
    invocation: MethodContext,
    method: OperatorMutationName | "operator.liveSession" | "operator.controlSession",
  ): Promise<MethodContext>;
  /** Uses the installed guarded legacy method with current authentication and resource checks. */
  invokeLegacy(
    name: "inputs.answer" | "runs.cancel" | "runs.liveSession" | "runs.controlSession",
    params: unknown,
    invocation: MethodContext,
    expected?: MethodContext["operatorDecisionTarget"],
    cancelGuard?: MethodContext["operatorCancelGuard"],
  ): Promise<unknown>;
}

export function createOperatorMutationMethods(ctx: MethodContext): MethodTable {
  const composition = ctx.operatorMutations;
  if (!composition || !ctx.identity || !ctx.operatorReads) return {};
  /**
   * The command with the coordinator record (#1893), added after the public input was checked: the
   * public command never carries one. Only a call this daemon makes for an approved coordinator
   * action (the guard bound `via`) records one, as `verified`, from `via` alone.
   */
  const withCoordinator = <C extends object>(command: C, invocation: MethodContext) => {
    const coordinator = coordinatorToRecord(undefined, invocation.mutationActor, ctx.identity?.workspaceId);
    return { ...command, ...(coordinator ? { coordinator } : {}) };
  };
  const table: MethodTable = {};
  const add = <N extends OperatorMutationName>(
    name: N,
    action: (params: OperatorMutationParams<N>, invocation: MethodContext) => Promise<unknown>,
  ) => {
    const contract = OperatorMutationContracts[name];
    table[name] = {
      params: contract.params,
      handle: async (raw: unknown, invocation: MethodContext) => {
        const params = contract.params.parse(raw) as OperatorMutationParams<N>;
        const current = await composition.current(invocation, name);
        if (
          params.target.workspaceId !== ctx.identity!.workspaceId ||
          params.target.instanceId !== ctx.identity!.instanceId
        )
          throw new OrreryError("RUN_STATE", "Target changed; discover the deployment again");
        const result = await action(params, current);
        await composition.current(invocation, name);
        return contract.result.parse(result);
      },
    };
  };
  if (
    ctx.control &&
    ctx.requestSubmissions?.canSubmitRetry() &&
    ctx.requestSubmissionAuthority &&
    ctx.admissionRetries
  ) {
    add("operator.submitRequest", (p, call) =>
      ctx.requestSubmissionAuthority!(call).then((authority) =>
        ctx.requestSubmissions!.submitRetry(withCoordinator(p.command, call), authority, p.retry),
      ),
    );
  }
  if (ctx.control && ctx.admissionRetries && ctx.admissionAuthorities) {
    add("operator.admitRun", async (p, call) => {
      const authorities = await ctx.admissionAuthorities!(call);
      return ctx.admissionRetries!.admitRetry(withCoordinator(p.command, call), p.retry, await authorities.direct());
    });
    add("operator.admission", async (p, call) => {
      const authorities = await ctx.admissionAuthorities!(call);
      await ctx.admissionRetries!.refuseCheckpointReceipt(p.operationId, authorities);
      return ctx.admissionRetries!.inspect(p.operationId, authorities);
    });
    add("operator.reconcileAdmission", async (p, call) => {
      const authorities = await ctx.admissionAuthorities!(call);
      // Refused before the effectful reconcile: its result contract has no checkpoint variant.
      await ctx.admissionRetries!.refuseCheckpointReceipt(p.operationId, authorities);
      const response = OperatorMutationContracts["operator.reconcileAdmission"].result.parse(
        await ctx.admissionRetries!.reconcile(p.operationId, authorities, newAdmissionFence(ctx.maintenance)),
      );
      if (response.state === "resolved" && response.result.state === "accepted" && "requestId" in response.result) {
        if (!ctx.requestSubmissions || !ctx.requestSubmissionAuthority)
          throw new OrreryError("NOT_SUPPORTED", "Request execution reconciliation is unavailable");
        const settledAdmission = await ctx.requestSubmissions.reconcile(
          response.result.admissionId,
          await ctx.requestSubmissionAuthority(call),
          call.executionResumeAuthority,
        );
        if (
          settledAdmission.state !== "accepted" ||
          settledAdmission.runId !== response.result.runId ||
          settledAdmission.requestId !== response.result.requestId
        )
          throw new OrreryError("RUN_STATE", "Request admission could not be verified");
      }
      return response;
    });
  }
  const commands = ctx.operatorCommands;
  const commandAuthority = ctx.operatorCommandAuthority;
  /** A keyed command's envelope as the receipt; contention is the admissions' typed refusal. */
  const settled = (response: RetryResult<OperatorCommandOutcome>) => {
    if (response.state !== "resolved")
      throw new OrreryError("RUN_STATE", "The command is in progress", { ...response });
    return {
      ...response.result,
      operationId: response.operationId,
      replayed: response.replayed,
      asOf: new Date().toISOString(),
    };
  };
  const keyed = (retry: { idempotencyKey: string } | undefined) => {
    if (!retry) return undefined;
    if (!commands || !commandAuthority)
      throw new OrreryError("NOT_SUPPORTED", "Retry keys for answers and cancels need the retry journal");
    return retry;
  };
  if (ctx.control) {
    const cancel = (runId: string, reason: string | undefined, call: MethodContext, guard?: CancelGuard) =>
      composition.invokeLegacy(
        "runs.cancel",
        { runId, ...(reason !== undefined ? { reason } : {}) },
        call,
        undefined,
        guard,
      );
    add("operator.cancel", async (p, call) => {
      const retry = keyed(p.retry);
      if (!retry) {
        await cancel(p.runId, p.reason, call);
        return { runId: p.runId, asOf: new Date().toISOString() };
      }
      return settled(
        await commands!.cancel(
          { runId: p.runId, ...(p.reason !== undefined ? { reason: p.reason } : {}) },
          retry,
          await commandAuthority!(call, "runs.control"),
          {
            answer: () => Promise.reject(unavailableCommand()),
            cancel: async (command, guard) => {
              await cancel(command.runId, command.reason, call, guard);
            },
          },
        ),
      );
    });
    if (ctx.reads)
      add("operator.answer", async (p, call) => {
        const decision = p.decision;
        const target = decision.lifetime === "live" ? decision.live : decision;
        const legacy = (guard?: AnswerGuard) =>
          composition.invokeLegacy(
            "inputs.answer",
            {
              runId: target.runId,
              requestId: target.requestId,
              optionId: decision.optionId,
              ...(decision.note !== undefined ? { note: decision.note } : {}),
              ...(decision.lifetime === "live" ? { live: decision.live, resume: true } : { resume: false }),
            },
            call,
            {
              runId: target.runId,
              requestId: target.requestId,
              stepRunId: target.stepRunId,
              // A live answer goes into an agent's turn: a permission ask or its question (#1133).
              kind: decision.lifetime === "live" ? "live" : "decision",
              ...(guard ? { guard } : {}),
            },
          );
        if (decision.lifetime === "live") {
          // A live answer is delivered into a turn that does not outlive its process: there is
          // nothing a retry could recover, so a key is refused rather than journaled (#474).
          if (p.retry) throw new OrreryError("NOT_SUPPORTED", "Retry keys apply to durable decisions, not live asks");
          await legacy();
          return { runId: target.runId, requestId: target.requestId, asOf: new Date().toISOString() };
        }
        const retry = keyed(p.retry);
        if (!retry) {
          await legacy(
            decision.presentationRevision === undefined
              ? undefined
              : {
                  // Under the run's writer lease: the credential as it is now, then the request
                  // as it is now against the revision the caller was shown (#474).
                  beforeAnswer: async (request) => {
                    await composition.current(call, "operator.answer");
                    assertPresentation(decision, request);
                  },
                },
          );
          return { runId: target.runId, requestId: target.requestId, asOf: new Date().toISOString() };
        }
        return settled(
          await commands!.answer(
            {
              runId: decision.runId,
              stepRunId: decision.stepRunId,
              requestId: decision.requestId,
              optionId: decision.optionId,
              ...(decision.note !== undefined ? { note: decision.note } : {}),
              ...(decision.presentationRevision !== undefined
                ? { presentationRevision: decision.presentationRevision }
                : {}),
            },
            retry,
            await commandAuthority!(call, "inputs.answer"),
            {
              answer: async (_command, guard) => {
                await legacy(guard);
              },
              cancel: () => Promise.reject(unavailableCommand()),
            },
          ),
        );
      });
    if (commands && commandAuthority)
      add("operator.commandStatus", async (p, call) => {
        const response = await commands.status(
          p.command,
          p.idempotencyKey,
          await commandAuthority(call, p.command === "answer" ? "inputs.answer" : "runs.control"),
        );
        return { ...response, asOf: new Date().toISOString() };
      });
  }
  if (ctx.continuationAdmissions && ctx.continuationAccess) {
    add("operator.continuation", async (p, call) =>
      ctx.continuationAdmissions!.inspect(p.continuationId, await ctx.continuationAccess!(call)),
    );
    if (ctx.control) {
      add("operator.continueRun", async (p, call) =>
        ctx.continuationAdmissions!.admit(
          {
            runId: p.command.runId,
            expectedBoundary: p.command.expectedBoundary,
            ...(p.command.decision
              ? {
                  decision: {
                    requestId: p.command.decision.requestId,
                    optionId: p.command.decision.optionId,
                    ...(p.command.decision.note !== undefined ? { note: p.command.decision.note } : {}),
                  },
                }
              : {}),
          },
          p.retry,
          await ctx.continuationAccess!(call),
        ),
      );
      add("operator.reconcileContinuation", async (p, call) =>
        ctx.continuationAdmissions!.reconcile(p.continuationId, await ctx.continuationAccess!(call)),
      );
    }
  }
  if (ctx.control && ctx.revisionInputs)
    add("operator.revise", async (p, call) => {
      const { service, access } = await ctx.revisionInputs!(call);
      return service.submit(
        {
          target: p.command.target,
          actionId: p.command.actionId,
          payload: p.command.payload,
          ...(p.command.supersedesRevisionId !== undefined
            ? { supersedesRevisionId: p.command.supersedesRevisionId }
            : {}),
        },
        p.retry,
        revisionAuthority(access),
      );
    });
  return table;
}
