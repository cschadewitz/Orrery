/** Typed IPC surface for workflow drafts (#180); the renderer's visual editor (#181) calls it. */
import type { z } from "zod";
import type { WORKFLOW_DRAFT_METHOD_CONTRACTS } from "@orrery/protocol";
import type { BridgeResult } from "./bridge.js";
import type { WorkflowStarter } from "./workflow-starters.js";
export type WorkflowDraftMethodName = keyof typeof WORKFLOW_DRAFT_METHOD_CONTRACTS;
export interface WorkflowDraftBridge {
  /** `expected`: the connection the asking screen was opened on; main refuses the call on any other. */
  call<M extends WorkflowDraftMethodName>(
    method: M,
    params: z.input<(typeof WORKFLOW_DRAFT_METHOD_CONTRACTS)[M]["params"]>,
    expected?: string,
  ): Promise<BridgeResult<z.output<(typeof WORKFLOW_DRAFT_METHOD_CONTRACTS)[M]["result"]>>>;
  /**
   * The standard workflows this build ships as starters (#1377), with their templates and
   * roles. This app's own files, not a daemon call; empty when they cannot be read.
   */
  starters?: () => Promise<readonly WorkflowStarter[]>;
}
