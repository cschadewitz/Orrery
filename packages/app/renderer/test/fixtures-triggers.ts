/**
 * Feedback-trigger fixtures (#1852) for the Runs surface's Triggers view and Attention: two
 * bindings (one on with a held lane, one suspended over its profile) and the first one's detail,
 * each parsed through the protocol's schema so a shape the daemon no longer sends fails here.
 */
import {
  TriggerDetailViewSchema,
  TriggerSummaryViewSchema,
  type TriggerDetailView,
  type TriggerSummaryView,
  type TriggersListResult,
} from "@orrery/protocol";
import type { ConnectionSnapshot } from "../../src/bridge.js";
import { HELLO } from "./fixtures.js";

export const AT = "2026-12-10T12:00:00.000Z";
const sha = (c: string) => c.repeat(40);
const digest = (c: string) => `sha256:${c.repeat(64)}`;

export const summary: TriggerSummaryView = TriggerSummaryViewSchema.parse({
  bindingId: "fbd_widgets",
  revision: 2,
  provider: "github",
  repositoryId: 4242,
  repositoryName: "acme/widgets",
  state: "enabled",
  workflowId: "wf_fix",
  agentId: "agent_fixer",
  reviewers: [{ id: 7, login: "casey" }],
  omittedReviewers: 0,
  source: { state: "healthy", lastCompleteScanAt: AT, lastScanAt: AT, dropped: 2, saturatedPrs: 0 },
  events: { baseline: 4, accepted: 3, suppressed: 1, superseded: 0, tombstoned: 0 },
  lanes: { held: 1, running: 1, idle: 3 },
});
export const suspended: TriggerSummaryView = {
  ...summary,
  bindingId: "fbd_gadgets",
  repositoryId: 4343,
  repositoryName: "acme/gadgets",
  state: "suspended",
  reason: "profile-changed",
  lanes: {},
};
/** A second binding that can be paused, with no lanes. */
export const tools: TriggerSummaryView = {
  ...summary,
  bindingId: "fbd_tools",
  revision: 5,
  repositoryId: 4444,
  repositoryName: "acme/tools",
  lanes: {},
};
export const detail: TriggerDetailView = TriggerDetailViewSchema.parse({
  ...summary,
  profileDigest: digest("a"),
  protectedBranches: ["main"],
  omittedProtectedBranches: 0,
  limits: { runsPerPr: 1, runsPerRepository: 2, batchesPerPrPerDay: 3, rounds: 4 },
  baseline: { maxPrNumber: 40, completedAt: AT },
  laneViews: [
    {
      prNumber: 41,
      state: "held",
      reason: "protected-path",
      activeBatchId: digest("b"),
      pending: 0,
      rounds: 1,
      batchesToday: 1,
      updatedAt: AT,
      batches: [
        {
          batchId: digest("b"),
          sequence: 1,
          headSha: sha("c"),
          bindingRevision: 2,
          profileDigest: digest("a"),
          ruleVersion: 1,
          sealedAt: AT,
          events: [{ eventId: "fev_1", kind: "review", nativeId: 901 }],
          omittedEvents: 0,
          dispatch: { createdAt: AT, operationId: "op_1", admissionId: "adm_1", runId: "run-gate" },
          effects: [
            {
              effectId: "fef_push",
              kind: "push",
              runId: "run-gate",
              createdAt: AT,
              ref: "refs/heads/feature",
              expectedHead: sha("c"),
              candidate: sha("d"),
              outcome: { outcome: "held", reason: "protected-path", at: AT },
            },
            { effectId: "fef_comment", kind: "comment", runId: "run-gate", createdAt: AT },
          ],
          omittedEffects: 0,
        },
      ],
      olderBatches: false,
    },
  ],
  lanesTotal: 4,
  nextLaneCursor: 41,
});

export const LIST: TriggersListResult = { triggers: [summary, suspended], asOf: AT };
export const READS = ["triggers.list", "triggers.get"];
export const ALL = [...READS, "triggers.setEnabled"];
export const triggersConnection = (methods: readonly string[]): ConnectionSnapshot => ({
  state: "live",
  since: AT,
  orreryVersion: HELLO.orreryVersion,
  capabilities: HELLO.capabilities,
  methods: [...(HELLO.methods ?? []), ...methods],
});
