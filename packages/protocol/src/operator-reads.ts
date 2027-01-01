/** Bounded, allowlisted operator projections. Registration is an integrator-owned seam. */
import { z } from "zod";
import { ElicitationFormSchema, RunOverridesSchema, SubmissionCommandSchema } from "@orrery/core/schemas";
import { ValidationResultSchema, WorkflowInputSchemaViewSchema } from "./workflow-inputs.js";
import { LiveInputViewSchema } from "./live-input.js";
import { LEGACY_VERSION_SHAPE, readingLegacyVersion } from "./legacy-wire.js";
import { DISPLAY_STATUSES, DisplayStatusSchema } from "./status.js";

export const OPERATOR_PAGE_SIZE = 50;
export const OPERATOR_MAX_PAGE_SIZE = 100;
export const OPERATOR_MAX_RESULT_BYTES = 256 * 1024;
export const OPERATOR_CONTENT_BYTES = 16 * 1024;
/** Bytes in one operator row; a larger row is replaced by its identity and `omitted`. */
export const OPERATOR_ROW_BYTES = 12 * 1024;
/**
 * Marks an agent question (#1133) whose row is over `OPERATOR_ROW_BYTES`: its form and live
 * target are left out, so it cannot be answered here and is answered in the app.
 */
export const OPERATOR_QUESTION_IN_APP = "question-answer-in-app";
export const OperatorIdSchema = z.string().min(1).max(512);
export const OperatorTargetSchema = z.strictObject({ workspaceId: z.uuid(), instanceId: z.uuid() });
export const OperatorScopeSchema = z.object({
  runs: z.enum(["owned", "all"]),
  workflows: z.union([z.literal("*"), z.array(OperatorIdSchema).max(100)]),
  /**
   * The permissions this principal holds, as a client before 2.195 knows them: without those added
   * since (`PERMISSIONS_ADDED_AFTER_2_194`), because its schema refuses a list of more than 32 and an
   * owner with every flag on held exactly that many.
   */
  permissions: z.array(z.string().max(80)).max(32),
  /** Every permission it holds (2.195, #2539). Absent from an older daemon: `discoveredPermissions`. */
  allPermissions: z.array(z.string().max(80)).max(128).optional(),
});
export const OperatorDiscoverySchema = readingLegacyVersion(
  z.object({
    ...LEGACY_VERSION_SHAPE,
    target: OperatorTargetSchema,
    protocol: z.object({ major: z.number().int(), minor: z.number().int() }),
    /** The release the daemon runs. Sent under its old name too (legacy-wire.ts). */
    orreryVersion: z.string().max(100),
    principalId: OperatorIdSchema,
    authentication: z.literal("credential"),
    scope: OperatorScopeSchema,
    /**
     * The methods this principal may call, as a client before 2.37 knows them: every permitted
     * method except those added after 2.36 (`DISCOVERY_ADDED_AFTER_2_36`), so the list stays within
     * the 100 an earlier client's schema accepts. A complete, authorized set, never a truncation.
     */
    operations: z.array(z.string().max(80)).max(100),
    /**
     * Every method this principal may call (2.37, #1378). Absent from an older daemon. A client
     * reads it through `discoveredOperations`, which falls back to `operations`.
     */
    allOperations: z.array(z.string().max(80)).max(256).optional(),
    /**
     * Those of them that take the optional `protocol` parameter naming the protocol the caller reads
     * the host snapshot in, as `hello.hostReadingMethods` lists them (2.200, #1819). Absent from a
     * daemon without the parameter, which refuses it.
     */
    hostReadingMethods: z.array(z.string().max(80)).max(20).optional(),
    collections: z.array(z.string().max(80)).max(20),
    asOf: z.iso.datetime(),
  }),
);
export type OperatorDiscovery = z.infer<typeof OperatorDiscoverySchema>;

/**
 * Methods added after protocol 2.36, which `operations` leaves out so a client from before 2.37
 * can still parse discovery for a full grant (its schema caps the list at 100). Every new method
 * goes here, behind a flag or not: one that is missing makes discovery fail for an owner, and the
 * app cannot connect without it. `packages/cli/test/discovery-every-flag.test.ts` starts a daemon
 * with every flag on and fails when the legacy list differs from the one with every flag off.
 */
export const DISCOVERY_ADDED_AFTER_2_36: readonly string[] = [
  "templates.delete",
  "workflowDrafts.deleteWorkflow",
  "workflowDrafts.renameWorkflow",
  "templates.rename",
  // Main's 2.15-2.21 methods, merged into this branch after its 2.36: a 2.36 client of the held
  // config branch knows none of them, and with them `operations` passes 100 for a full grant.
  "memory.list",
  "memory.get",
  "memory.add",
  "memory.supersede",
  "memory.pin",
  "memory.unpin",
  "memory.forget",
  "memory.digest",
  "memory.accept",
  "memory.reject",
  "memory.undo",
  "memory.declinePin",
  "memory.history",
  "remotes.binding",
  "remotes.tailnetBinding",
  // Main's live session controls (2.70, #1144, #1181) and Claude file restore (#1139), merged
  // into this branch with the Codex app-server and Claude Agent SDK landings.
  "runs.liveSession",
  "runs.controlSession",
  "runs.restoreFiles",
  // Older than 2.36, but no preset held it until the owner preset took host telemetry (#491).
  // With it the owner's legacy list passes 100, so a client before 2.37 sees it only through a
  // daemon that does not mount it; current clients read it from `allOperations`.
  "operator.hostResources",
  // Keyed command lookup (2.125, #474).
  "operator.commandStatus",
  // The coordinator's thread methods (2.83, #1880; incubating flag `coordinator`).
  "coordinator.threads.list",
  "coordinator.threads.get",
  "coordinator.threads.open",
  "coordinator.threads.close",
  "coordinator.send",
  "coordinator.cancelTurn",
  "coordinator.stop",
  "coordinator.tools.list",
  "coordinator.tools.call",
  // The action gate (2.85, #1885; incubating flag `coordinator`).
  "coordinator.actions.list",
  "coordinator.actions.decide",
  // Mandates (2.88, #1894; incubating flag `coordinator`).
  "coordinator.mandates.list",
  "coordinator.mandates.revoke",
  // A person's cancel of a watch from the thread view (2.91, #1895; incubating flag `coordinator`).
  "coordinator.watches.cancel",
  // The operator's live session methods (2.86, #1887; incubating flag `coordinator`).
  "operator.liveSession",
  "operator.controlSession",
  // The coordinator's linked daemons (2.89, #1898; incubating flag `coordinator`).
  "coordinator.daemons.list",
  // The app relay (2.90, #1903; incubating flag `coordinator`), the socket's own.
  "coordinator.relay.offer",
  "coordinator.relay.result",
  "coordinator.relay.credential",
  // A coordinator thread as a principal participant in peer collaboration (2.104, #1890;
  // experimental flags `peer-collaboration` and `coordinator`).
  "peers.join",
  "peers.send",
  "peers.inbox",
  "peers.ack",
  // The daemon dashboard's reads (2.92, #2004), answered only with the `daemon-dashboard` flag on.
  "dashboard.session",
  "dashboard.overview",
  // Its row reads (2.93, #2005), on the same terms.
  "dashboard.runs",
  "dashboard.run",
  "dashboard.attention",
  "dashboard.agents",
  // Its invalidations (2.94, #2007), on the same terms.
  "dashboard.watch",
  // A hub's members (2.96, #2012): listed only by a daemon with the flag on that reads members.
  "dashboard.fleet",
  // The owner's dashboard methods (2.98, #2017), on the same terms: status, and listing and
  // revoking browser sessions. Never a browser session's.
  "dashboard.status",
  "dashboard.sessions.list",
  "dashboard.sessions.revoke",
  // Approve-in-app sign-in (2.99, #2018), on the same terms and only on a daemon that writes:
  // the waiting requests, and approving or denying one. Never a browser session's.
  "dashboard.signin.pending",
  "dashboard.signin.approve",
  "dashboard.signin.deny",
  // Agent-designed UI (#1963, incubating flag `agent-ui`), from 2.140 on.
  "ui.catalog",
  "ui.views.validate",
  "ui.views.list",
  "ui.views.get",
  "ui.views.save",
  "ui.views.activate",
  "ui.views.pin",
  "ui.views.unpin",
  "ui.views.rename",
  "ui.views.delete",
  "ui.data.query",
  "ui.feedback.list",
  "ui.feedback.add",
  "ui.feedback.resolve",
  // Peer collaboration (#373, experimental flag `peer-collaboration`): an operator's reads and
  // steering, and the delegation bridge's calls.
  "peers.participants.list",
  "peers.messages.list",
  "peers.messages.get",
  "peers.messages.cancel",
  "peers.steer",
  "peers.bridge.participants",
  "peers.bridge.mirror",
  "peers.bridge.closeMirror",
  "peers.bridge.claim",
  "peers.bridge.confirm",
  "peers.bridge.release",
  "peers.bridge.send",
  "peers.bridge.counterparts",
  // Hooks (experimental flag `hooks`).
  "hooks.list",
  "hooks.get",
  "hooks.trust",
  "hooks.revoke",
  "hooks.test",
  "hooks.deliveries.list",
  "hooks.deliveries.retry",
  // Paired devices, the owner's side (incubating flag `mobile-companion`).
  "devices.pairBegin",
  "devices.pairConfirm",
  "devices.list",
  "devices.rename",
  "devices.revoke",
  "devices.setPolicy",
  "devices.setMode",
  // Feedback triggers and their intake (experimental flag `feedback-triggers`).
  "triggers.list",
  "triggers.get",
  "triggers.setEnabled",
  "triggers.settleEffect",
  "intake.list",
  "intake.get",
  // Evals (2.174, 2.175, #2474), behind the incubating flag `evals`.
  "evals.suites.list",
  "evals.experiments.list",
  "evals.experiments.get",
  "evals.trials.list",
  "evals.plan",
  "evals.start",
  "evals.cancel",
  "evals.regrade",
  "evals.suites.get",
  "evals.suites.choices",
  "evals.suites.check",
  "evals.suites.save",
  "evals.cases.fromRun",
  // A run's files in pieces (#2534, incubating flag `remote-files`).
  "files.stat",
  "files.read",
  // Their list (2.196, #2544), on the same terms.
  "files.list",
  // The dashboard's files of a run (2.197, #2547): with that flag and `daemon-dashboard` both on.
  "dashboard.files",
  // The usage ledger (incubating flag `usage-ledger`).
  "usage.summary",
];
/** The legacy `operations` field: the permitted methods an earlier client knows. */
export function legacyOperations(all: readonly string[]): string[] {
  return all.filter((method) => !DISCOVERY_ADDED_AFTER_2_36.includes(method));
}
/** What a discovering client may call: `allOperations` from 2.37 on, else `operations`. */
export function discoveredOperations(discovery: Pick<OperatorDiscovery, "operations" | "allOperations">): string[] {
  return discovery.allOperations ?? discovery.operations;
}
/** Permissions added after protocol 2.194, which `scope.permissions` leaves out. Every new one goes here. */
export const PERMISSIONS_ADDED_AFTER_2_194: readonly string[] = ["files.read"];
/** The legacy `scope.permissions` field: the held permissions an earlier client's schema has room for. */
export function legacyPermissions(all: readonly string[]): string[] {
  return all.filter((permission) => !PERMISSIONS_ADDED_AFTER_2_194.includes(permission));
}
/** What a discovering client holds: `scope.allPermissions` from 2.195 on, else `scope.permissions`. */
export function discoveredPermissions(discovery: Pick<OperatorDiscovery, "scope">): string[] {
  return discovery.scope.allPermissions ?? discovery.scope.permissions;
}
export type OperatorTarget = z.infer<typeof OperatorTargetSchema>;
export const OperatorCollectionSchema = z.enum([
  "runs",
  "steps",
  "children",
  "events",
  "inputs",
  "artifacts",
  "workflows",
  "graph",
  "requests",
  "items",
  "provenance",
  "choices",
  // Protocol 2.84 (#1882), the reads a coordinator needs; a daemon pages them only with the
  // incubating `coordinator` flag on, and lists them in discovery's `collections` only then.
  "agents",
  "plans",
  "planItems",
  "schedule",
]);
export type OperatorCollection = z.infer<typeof OperatorCollectionSchema>;
/**
 * Page filters added in protocol 2.84 (#1882), and the collections that take each. A daemon
 * refuses one given to any other collection, and all of them while its `coordinator` flag is off.
 */
export const OPERATOR_PAGE_FILTERS_2_84 = {
  status: ["runs"],
  planId: ["plans", "planItems", "schedule"],
  itemId: ["schedule"],
} as const satisfies Record<string, readonly OperatorCollection[]>;
export type OperatorPageFilter2_84 = keyof typeof OPERATOR_PAGE_FILTERS_2_84;
export const OperatorPageParamsSchema = z.strictObject({
  target: OperatorTargetSchema,
  collection: OperatorCollectionSchema,
  runId: OperatorIdSchema.optional(),
  workflowId: OperatorIdSchema.optional(),
  workflowVersion: OperatorIdSchema.optional(),
  stepRunId: OperatorIdSchema.optional(),
  requestId: OperatorIdSchema.optional(),
  /** `runs` only (2.84): keep the runs whose display status is one of these. */
  status: z.array(DisplayStatusSchema).min(1).max(DISPLAY_STATUSES.length).optional(),
  /** `plans` (one plan), `planItems` and `schedule` (required there): a plan's id or key (2.84). */
  planId: OperatorIdSchema.optional(),
  /** `schedule` only (2.84): one work item, by id or slug, with the scheduler's account of it. */
  itemId: OperatorIdSchema.optional(),
  cursor: z.string().min(1).max(2048).optional(),
  limit: z.number().int().min(1).max(OPERATOR_MAX_PAGE_SIZE).default(OPERATOR_PAGE_SIZE),
});
export type OperatorPageParams = z.infer<typeof OperatorPageParamsSchema>;
/** Text here must come from the public sensitivity projection, never protected execution material. */
export const OperatorRowSchema = z.object({
  id: OperatorIdSchema,
  kind: z.string().min(1).max(100),
  runId: OperatorIdSchema.optional(),
  stepRunId: OperatorIdSchema.optional(),
  nodeId: OperatorIdSchema.optional(),
  workflowId: OperatorIdSchema.optional(),
  workflowVersion: OperatorIdSchema.optional(),
  workflowRevision: OperatorIdSchema.optional(),
  configGeneration: OperatorIdSchema.optional(),
  parentRunId: OperatorIdSchema.optional(),
  childRunId: OperatorIdSchema.optional(),
  requestId: OperatorIdSchema.optional(),
  workItemId: OperatorIdSchema.optional(),
  artifactId: OperatorIdSchema.optional(),
  agentId: OperatorIdSchema.optional(),
  modelId: OperatorIdSchema.optional(),
  templateId: OperatorIdSchema.optional(),
  templatePack: OperatorIdSchema.optional(),
  source: z.string().max(100).optional(),
  from: OperatorIdSchema.optional(),
  to: OperatorIdSchema.optional(),
  seq: z.number().int().nonnegative().optional(),
  attempt: z.number().int().nonnegative().optional(),
  status: z.string().max(100).optional(),
  errorCode: z.string().max(100).optional(),
  at: z.string().max(100).optional(),
  text: z.string().optional(),
  options: z
    .array(z.object({ id: OperatorIdSchema, label: z.string(), destructive: z.boolean().optional() }))
    .optional(),
  live: LiveInputViewSchema.optional(),
  /** A durable gate's presentation revision (2.125, #474), as `OpenInputView.presentationRevision`. */
  presentationRevision: OperatorIdSchema.optional(),
  /**
   * An agent's question (#1133): the form its live answer must fit, as the run recorded it.
   * The answer is `encodeElicitationAnswer`'s JSON, sent as `operator.answer`'s `optionId`.
   * A daemon from before this field sends none, and an older client strips it.
   */
  form: ElicitationFormSchema.optional(),
  version: z.number().int().positive().optional(),
  mediaType: z.string().max(200).optional(),
  size: z.number().int().nonnegative().optional(),
  contentHash: OperatorIdSchema.optional(),
  expectedBoundary: OperatorIdSchema.optional(),
  // Protocol 2.84 (#1882): fields of the agent, plan and schedule rows. A 2.83 client strips them.
  planId: OperatorIdSchema.optional(),
  /** A work item's slug, or a plan's, decision's or risk's key. */
  slug: OperatorIdSchema.optional(),
  /** The host an agent is spawned on: `local`, or a configured host's id. */
  hostId: OperatorIdSchema.optional(),
  /** Where the scheduler put a work item: `ready`, `running`, `waiting`, `held`, `unschedulable`, `done`, `failed`. */
  classification: z.string().max(100).optional(),
  /** A work item's open-risk exposure, or a risk's own level. */
  riskLevel: z.string().max(100).optional(),
  /**
   * Work items the row names: those a work item depends on, those a decision blocks, those a
   * risk affects. At most 100; past that `omitted` says `more-work-items`.
   */
  workItemIds: z.array(OperatorIdSchema).max(100).optional(),
  /** Named counts: a plan's items per classification, an agent's or the daemon's sessions. */
  counts: z.record(z.string().max(100), z.number().int().nonnegative()).optional(),
  /** The scheduler's own lines for why a work item is where it is (untrusted plan text). */
  reasons: z.array(z.string().max(2000)).max(64).optional(),
  omitted: z.array(z.string().max(100)).max(32).optional(),
});
export type OperatorRow = z.infer<typeof OperatorRowSchema>;
export const OperatorPageResultSchema = z.object({
  target: OperatorTargetSchema,
  items: z.array(OperatorRowSchema).max(OPERATOR_MAX_PAGE_SIZE),
  asOf: z.iso.datetime(),
  revision: OperatorIdSchema,
  nextCursor: z.string().max(2048).optional(),
  truncated: z.boolean(),
  restartRequired: z.boolean(),
});
export type OperatorPageResult = z.infer<typeof OperatorPageResultSchema>;
export const OperatorConfigSchema = z.object({
  target: OperatorTargetSchema,
  activeGeneration: OperatorIdSchema,
  activeRevision: OperatorIdSchema,
  savedRevision: OperatorIdSchema,
  state: z.enum(["active", "pending", "restart-required", "invalid"]),
  asOf: z.iso.datetime(),
});
export const OperatorPreflightParamsSchema = z.strictObject({
  target: OperatorTargetSchema,
  purpose: z.enum(["request", "workflow"]),
  workflowId: OperatorIdSchema.optional(),
  workflowVersion: OperatorIdSchema.optional(),
  expectedWorkflowRevision: OperatorIdSchema.optional(),
  expectedConfigGeneration: OperatorIdSchema.optional(),
  vars: z.record(z.string(), z.unknown()).default({}),
  overrides: RunOverridesSchema.optional(),
  /** Public draft fields; the server supplies the provisional Request identity and defaults. */
  request: SubmissionCommandSchema.pick({ title: true, body: true, source: true, labels: true }).optional(),
});
const OperatorLaunchChoiceSchema = z.object({ value: OperatorIdSchema, source: z.string().min(1).max(100) });
/** Resolved metadata only: no host, prompt, partial body, input value or executable configuration. */
export const OperatorLaunchSelectionSchema = z.object({
  nodeId: OperatorIdSchema,
  role: OperatorIdSchema.optional(),
  agent: OperatorLaunchChoiceSchema,
  model: OperatorLaunchChoiceSchema.optional(),
  template: OperatorLaunchChoiceSchema.extend({ revision: OperatorIdSchema.optional() }).optional(),
  /**
   * The step's resolved MCP servers and skills (#335): ids, the scope each came from, and a
   * skill's version and content digest. Never a definition, argument or environment value.
   * Optional within protocol 2: a daemon from before #335 sends none.
   */
  capabilities: z
    .object({
      mcpServers: z.array(z.object({ id: OperatorIdSchema, source: z.string().min(1).max(512) })).max(200),
      skills: z
        .array(
          z.object({
            id: OperatorIdSchema,
            source: z.string().min(1).max(512),
            version: OperatorIdSchema.optional(),
            digest: OperatorIdSchema.optional(),
          }),
        )
        .max(200),
    })
    .optional(),
});
export type OperatorLaunchSelection = z.infer<typeof OperatorLaunchSelectionSchema>;
export const OperatorPreflightResultSchema = z.object({
  target: OperatorTargetSchema,
  workflowId: OperatorIdSchema,
  workflowVersion: OperatorIdSchema,
  expectedWorkflowRevision: OperatorIdSchema,
  expectedConfigGeneration: OperatorIdSchema,
  validation: ValidationResultSchema,
  /** Exact checked declaration; null confirms no declaration, absent is a legacy peer. */
  inputSchema: WorkflowInputSchemaViewSchema.nullable().optional(),
  selections: z.array(OperatorLaunchSelectionSchema).max(1000).optional(),
  itemWorkflow: OperatorLaunchChoiceSchema.optional(),
  templatePack: OperatorLaunchChoiceSchema.optional(),
  asOf: z.iso.datetime(),
});
export const OperatorArtifactParamsSchema = z.strictObject({
  target: OperatorTargetSchema,
  runId: OperatorIdSchema,
  artifactId: OperatorIdSchema,
  maxBytes: z.number().int().positive().max(OPERATOR_CONTENT_BYTES).default(OPERATOR_CONTENT_BYTES),
});
export const OperatorArtifactResultSchema = z.object({
  target: OperatorTargetSchema,
  artifact: OperatorRowSchema,
  text: z.string().optional(),
  omitted: z.enum(["binary", "tooLarge", "sensitive"]).optional(),
  asOf: z.iso.datetime(),
});
export const OPERATOR_METHODS = [
  "operator.discover",
  "operator.page",
  "operator.config",
  "operator.preflight",
  "operator.artifact",
  "operator.hostResources",
] as const;
