/** Authorized app projections and protected handles; execution keys and ciphertext stay in main. */
import type { OperatorRow, WorkflowInputSchemaView } from "@orrery/protocol";
import type {
  CheckoutEvidence,
  EditorTarget,
  LaunchReview,
  LaunchSelectionProvenance,
  RetainedLaunch,
} from "./configuration-launch-contract.js";

export interface GuidedWorkflowBinding {
  id: string;
  name: string;
  version: string;
  revision: string;
  inputSchema?: WorkflowInputSchemaView;
  selectionProvenance?: LaunchSelectionProvenance;
}
export interface GuidedLaunchSnapshot {
  target: EditorTarget;
  endpointId: string;
  principalId: string;
  activeGeneration: string;
  operations: readonly string[];
  checkout: CheckoutEvidence;
  workflows: readonly GuidedWorkflowBinding[];
  /** Why `workflows` is empty (#2425): a sentence for the person. Absent when it lists any. */
  workflowsReason?: string;
  /**
   * Set when the connection is not this app's own daemon on this computer, so nothing new can be
   * launched from here (#2425): where it goes, as a person knows it.
   */
  elsewhere?: string;
  /** Authorized choices from one active generation; absence disables optional override editing. */
  choices?: readonly OperatorRow[];
}
export interface ProtectedGuidedLaunch {
  intent: RetainedLaunch;
  review: LaunchReview;
}
