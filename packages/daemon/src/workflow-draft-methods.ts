/**
 * The `workflowDrafts.*` methods (#180). Like template authoring they sit on the
 * configuration model and its authority: reading a draft is a configuration read, and every
 * other method - opening one included, since it writes a file - is a configuration write,
 * present only when the daemon is writable.
 */
import { OrreryError } from "@orrery/core";
import { WORKFLOW_DRAFT_METHOD_CONTRACTS } from "@orrery/protocol";
import type { MethodContext, MethodTable } from "./methods.js";
import type { DraftCaller } from "./workflow-drafts.js";

/**
 * The legacy loopback transport has no principal; it is owner-authorized, and its drafts are
 * filed under one fixed owner. An authenticated call always carries the guard's actor.
 */
const LOCAL_OWNER = "local";

function service(ctx: MethodContext): {
  model: NonNullable<MethodContext["config"]>["workflowDrafts"];
  caller: DraftCaller;
} {
  if (!ctx.config?.canApply || !ctx.identity)
    throw new OrreryError(
      "NOT_SUPPORTED",
      "Workflow drafts require a workspace identity and configuration generations.",
    );
  const authority = ctx.configurationAuthority ?? (async () => {});
  return {
    model: ctx.config.workflowDrafts,
    caller: {
      principalId: ctx.mutationActor?.principalId ?? LOCAL_OWNER,
      read: () => authority(false),
      write: () => authority(true),
      ...(ctx.coordinatorDraftInstance ? { instance: ctx.coordinatorDraftInstance } : {}),
    },
  };
}

export function workflowDraftMethods(writable: boolean): MethodTable {
  const contracts = WORKFLOW_DRAFT_METHOD_CONTRACTS;
  const table: MethodTable = {
    "workflowDrafts.get": {
      params: contracts["workflowDrafts.get"].params,
      handle: (params, ctx) => {
        const s = service(ctx);
        return s.model.get(params.workflowId, s.caller);
      },
    },
    "workflowDrafts.listNew": {
      params: contracts["workflowDrafts.listNew"].params,
      handle: (_params, ctx) => {
        const s = service(ctx);
        return s.model.listNew(s.caller);
      },
    },
  };
  if (writable)
    Object.assign(table, {
      "workflowDrafts.open": {
        params: contracts["workflowDrafts.open"].params,
        handle: (params, ctx) => {
          const s = service(ctx);
          return s.model.open(params.workflowId, s.caller);
        },
      },
      "workflowDrafts.create": {
        params: contracts["workflowDrafts.create"].params,
        handle: (params, ctx) => {
          const s = service(ctx);
          const { from } = params;
          if (from?.kind !== "run") return s.model.create(params, s.caller);
          const reads = ctx.reads;
          if (!reads) throw new OrreryError("NOT_SUPPORTED", "this daemon serves no runs to save a workflow from");
          // A copy of what a run did, so the caller must be able to read that run, at each check of
          // its authority and again just before the draft is written.
          const write = async () => {
            await s.caller.write();
            await ctx.runReadAuthority?.(from.runId);
          };
          return s.model.create(params, { ...s.caller, write }, () => reads.oneOffRunDefinition(from.runId));
        },
      },
      "workflowDrafts.apply": {
        params: contracts["workflowDrafts.apply"].params,
        handle: (params, ctx) => {
          const s = service(ctx);
          return s.model.apply(params, s.caller);
        },
      },
      "workflowDrafts.undo": {
        params: contracts["workflowDrafts.undo"].params,
        handle: (params, ctx) => {
          const s = service(ctx);
          return s.model.undo(params, s.caller);
        },
      },
      "workflowDrafts.redo": {
        params: contracts["workflowDrafts.redo"].params,
        handle: (params, ctx) => {
          const s = service(ctx);
          return s.model.redo(params, s.caller);
        },
      },
      "workflowDrafts.review": {
        params: contracts["workflowDrafts.review"].params,
        handle: (params, ctx) => {
          const s = service(ctx);
          return s.model.review(params, s.caller);
        },
      },
      "workflowDrafts.publish": {
        params: contracts["workflowDrafts.publish"].params,
        handle: (params, ctx) => {
          const s = service(ctx);
          return s.model.publish(params, s.caller);
        },
      },
      "workflowDrafts.dryRun": {
        params: contracts["workflowDrafts.dryRun"].params,
        handle: async (params, ctx) => {
          if (!ctx.control) throw new OrreryError("NOT_SUPPORTED", "this daemon is read-only: it does not drive runs");
          const s = service(ctx);
          const { definition, revision, admit } = await s.model.dryRunSource(params, s.caller);
          const authorize = ctx.dryRunAuthority ? () => ctx.dryRunAuthority!(params.workflowId) : undefined;
          return ctx.control.dryRun(definition, revision, params, ctx.mutationActor, {
            ...(authorize ? { authorize } : {}),
            // A covered dry run (#1891) is admitted under the draft's lock, against the live draft:
            // the person's authority, then the approval's check with the draft as it is then, then
            // the run is made, before any editor can replace or change the draft.
            ...(s.caller.instance ? { admit } : {}),
            ...(ctx.attributeStartedRun ? { attributeStartedRun: ctx.attributeStartedRun } : {}),
          });
        },
      },
      "workflowDrafts.discard": {
        params: contracts["workflowDrafts.discard"].params,
        handle: (params, ctx) => {
          const s = service(ctx);
          return s.model.discard(params, s.caller);
        },
      },
      "workflowDrafts.deleteWorkflow": {
        params: contracts["workflowDrafts.deleteWorkflow"].params,
        handle: (params, ctx) => {
          const s = service(ctx);
          return s.model.deleteWorkflow(params, s.caller);
        },
      },
      "workflowDrafts.renameWorkflow": {
        params: contracts["workflowDrafts.renameWorkflow"].params,
        handle: (params, ctx) => {
          const s = service(ctx);
          return s.model.renameWorkflow(params, s.caller);
        },
      },
    } satisfies MethodTable);
  return table;
}
