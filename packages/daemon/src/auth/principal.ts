/**
 * Who a caller is once the transport has verified them, and what they may do.
 *
 * A principal is always made here, on the server, from a verified credential record or from
 * the explicit loopback compatibility mode. Nothing a caller sends - a params field, a header,
 * a subscription id - ever names one. Three things are kept apart on purpose:
 *
 * - **Authentication** (credentials.ts, transport.ts) decides *which* principal this is.
 * - **Operation authorization** (operations.ts) decides whether that principal may call a
 *   method at all: a permission name per operation, deny by default.
 * - **Resource authorization** (resources.ts, guard.ts) decides which runs, workflows and
 *   artifacts the call may see or touch: a scope per principal.
 */
import { z } from "zod";
import { featureEnabled } from "@orrery/core";

/**
 * The operation grants. Each daemon method needs exactly one of these (operations.ts has the
 * inventory); a credential holds a list of them. They are deliberately coarser than methods
 * - a client is granted "read runs", not "call runs.events" - and deliberately finer than
 * "read" and "write": answering a gate, writing a standing permission rule, and editing the
 * configuration are each their own grant, because each is a different thing to trust a
 * client with.
 */
export const PERMISSIONS = [
  /** Advisory host aggregate telemetry (#491): in the owner, client and dashboard presets only. */
  "host.telemetry.read",
  /** runs.list/get/events, inputs.list, claims.list, and run notifications on a socket. */
  "runs.read",
  /** artifacts.list/get: artifact metadata and bodies. */
  "artifacts.read",
  /** workflows.list/get and workflows.changed. */
  "workflows.read",
  /** runs.start, and the reserved workflows.validateInputs preflight. */
  "runs.start",
  /** runs.resume and runs.cancel. */
  "runs.control",
  /** inputs.answer for one gate or permission ask: a one-time answer. */
  "inputs.answer",
  /** inputs.answer with `always`: writing a standing permission rule to the sidecar. */
  "permissions.grant",
  /** claims.release. */
  "claims.release",
  /** The nine plan reads and plan.changed; plan-scoped principals hold it for their plans (#366). */
  "plan.read",
  /** dependencies.waive, decisions.decide, decisions.reopen, risks.update. */
  "plan.write",
  /** agents.list and agent.changed. */
  "agents.read",
  /** agents.ping: spawns an agent to shake hands with it. */
  "agents.ping",
  /** config.get, which returns the configuration's unredacted bytes, and config.changed. */
  "config.read",
  /** config.set. */
  "config.write",
  /** The update coordinator's maintenance method. */
  "daemon.maintenance",
  /** secrets.list and secrets.check: secret reference metadata, never a value (#336). */
  "secrets.read",
  /** The principal's runs may receive values for the references its `secrets` grant names (#336). */
  "secrets.use",
  /** The principal's runs may be given the catalog MCP servers its `capabilities` grant names (#337). */
  "capabilities.use",
  /** Project memory reads (#1395, experimental flag `project-memory`); never in the bounded client preset. */
  "memory.read",
  /** Project memory writes (#1395): add, supersede, pin, unpin, forget; never in the bounded client preset. */
  "memory.write",
  /**
   * Pair, list, rename, revoke and set the policy of mobile devices (#472, experimental flag
   * `mobile-companion`). The owner preset's only, and only while the flag is on.
   */
  "devices.manage",
  /**
   * The coordinator (#1880, incubating flag `coordinator`): open, read, talk in and close one's own
   * threads, cancel a turn, stop the coordinator; never in the bounded client preset.
   */
  "coordinator.use",
  /** Feedback trigger reads (#1852, experimental flag `feedback-triggers`): triggers.list/get and triggers.changed. */
  "triggers.read",
  /** Feedback trigger mutations (#1852): pause and resume a binding. Nothing answers under it in 2.79. */
  "triggers.manage",
  /**
   * Agent-designed UI reads (#1965, #1967, #1972; incubating flag `agent-ui`): the catalog, the
   * validator, and the caller's own views with `ui.changed` and the comments on them. A view's
   * data is never read under this grant. Never in the bounded client preset.
   */
  "ui.read",
  /**
   * Agent-designed UI proposals (#1967): `ui.views.save`, which adds a draft or a revision to
   * the caller's own views and moves nothing a person sees. With `ui.read` it is all a proposer
   * holds (an outside agent's credential, the coordinator's gateway). Never in the bounded
   * client preset.
   */
  "ui.propose",
  /**
   * Agent-designed UI decisions (#1967, #1972): activate, pin, unpin, rename, delete, comment and
   * resolve a comment. The person's own authority over their views; a save or a comment is
   * recorded as a person's only on a call that holds it.
   * Never given to a proposer, and never in the bounded client preset.
   */
  "ui.manage",
  /**
   * Agent-designed UI data (#1968): `ui.data.query`, which has the daemon resolve the bindings of
   * a stored revision of the caller's own view. The viewer's authority, apart from `ui.read` on
   * purpose: reading the catalog, the validator and a view's spec never carries the right to see
   * what the view shows. Each binding is then read as the caller under the grant its own source
   * names. Never given to a proposer, and never in the bounded client preset.
   */
  "ui.data.read",
  /**
   * Trusting and revoking hooks (#1934, experimental flag `hooks`): what lets a hook's program run on
   * the daemon's host. Owner preset only, and only with the flag on; never in the bounded client preset.
   */
  "hooks.trust",
  /**
   * The principal's runs may collaborate as peers (#373, experimental flag `peer-collaboration`):
   * their agent steps may join collaboration groups and exchange messages. Issued only while the
   * flag is on, and counted only while it is on (`grantedPermissions`). Stored here; the peer
   * service is what asks for it at each operation.
   */
  "peers.use",
  /**
   * The principal may itself be a participant in a collaboration scope (#1890, protocol 2.104;
   * experimental flags `peer-collaboration` and `coordinator`): its coordinator threads may join a
   * run's collaboration as it, read their inbox and send. Issued and counted only while both flags
   * are on. A different trust from `peers.use`, which covers the principal's own runs.
   */
  "peers.participate",
  /**
   * Reading a file in the workspace of a run the principal may see (#2539, incubating flag
   * `remote-files`), besides `runs.read`: far more than the artifacts a run chose to record, so it
   * is a grant of its own. In the owner, operator and client presets only while the flag is on, and
   * counted only while it is on. Never in the viewer, dashboard or coordinator preset.
   */
  "files.read",
] as const;
export type Permission = (typeof PERMISSIONS)[number];
export const PermissionSchema = z.enum(PERMISSIONS);

/**
 * Project memory's grants (#1395). A credential gets them with the owner preset only while the
 * `project-memory` flag is on (`ownerPresetPermissions`): a release from before them refuses a
 * credentials file that names a permission it does not know, so a credential issued with the
 * flag off must not hold them. Promoting the flag needs that downgrade answered first.
 */
export const MEMORY_PERMISSIONS: readonly Permission[] = ["memory.read", "memory.write"];

/**
 * Device administration's grant (#472). Issued with the owner preset only while the
 * `mobile-companion` flag is on, and stored apart from `permissions` (`devicePermissions` in
 * credentials.ts), for the reason the memory grants are: a release from before it refuses a
 * credentials file that names a permission it does not know.
 */
export const DEVICE_ADMIN_PERMISSIONS: readonly Permission[] = ["devices.manage"];

/**
 * The coordinator's grant (#1880), held back from the owner preset like the memory grants: only
 * while the `coordinator` flag is on, because a release from before it refuses a credentials file
 * naming it. Promoting the flag needs that downgrade answered first.
 */
export const COORDINATOR_PERMISSIONS: readonly Permission[] = ["coordinator.use"];

/**
 * Feedback triggers' grants (#1852), on the same terms as `MEMORY_PERMISSIONS`: with the owner
 * preset only while `feedback-triggers` is on, and stored apart from `permissions`
 * (`triggerPermissions`) so a release from before them reads the file and grants neither.
 */
export const TRIGGER_PERMISSIONS: readonly Permission[] = ["triggers.read", "triggers.manage"];

/**
 * Agent-designed UI's grants (#1965). Like the memory grants, a credential gets them with the
 * owner preset only while the `agent-ui` flag is on, and a record keeps them apart from
 * `permissions` (`uiPermissions`), so a release from before them still reads the file. Unlike
 * them they are not workspace-wide: they cover only the caller's own views, and what a view
 * shows is read as its caller, so a restricted scope may hold them.
 */
export const UI_PERMISSION_NAMES = [
  "ui.read",
  "ui.propose",
  "ui.manage",
  "ui.data.read",
] as const satisfies readonly Permission[];
export const UI_PERMISSIONS: readonly Permission[] = UI_PERMISSION_NAMES;

/**
 * All a proposer holds of the view grants (ADR 0016, "Authority"): read the catalog and the
 * principal's own views, and add a draft or a revision. A credential issued with these and
 * without `UI_OWNER_PERMISSIONS` cannot keep, switch, pin, rename or delete a view, or have one's
 * data resolved, through any method, and what it saves is recorded as an agent's.
 */
export const UI_PROPOSER_PERMISSIONS: readonly Permission[] = ["ui.read", "ui.propose"];

/** What only the person's own credential holds: the decisions about a view, and its data. */
export const UI_OWNER_PERMISSIONS: readonly Permission[] = ["ui.manage", "ui.data.read"];

/**
 * The hooks grant (#1934), like the memory grants: in the owner preset only while the `hooks` flag
 * is on, and stored apart from `permissions` (`hookPermissions`) so a release from before it
 * still reads the credentials file.
 */
export const HOOK_PERMISSIONS: readonly Permission[] = ["hooks.trust"];

/**
 * Peer collaboration's grant (#373). Like the memory grants it is kept in a field of its own on a
 * credential (`peerPermissions`) and given by the owner preset only while `peer-collaboration`
 * is on, so a release from before it still reads the credentials file. It is not a workspace
 * grant: a restricted principal's own runs may collaborate.
 */
export const PEER_PERMISSIONS: readonly Permission[] = ["peers.use"];

/**
 * A principal may itself be a participant (#1890; reserved by #373, ADR 0013 "Compatibility with a
 * daemon-level coordinator"). A different trust from `peers.use`. Kept in a field of its own on a
 * credential (`participatePermissions`), so a release from before it reads the file and grants
 * none; issued and counted only while both `peer-collaboration` and `coordinator` are on
 * (`peerParticipationEnabled`).
 */
export const PEER_PARTICIPATE_PERMISSION = "peers.participate";
export const PEER_PARTICIPATE_PERMISSIONS: readonly Permission[] = [PEER_PARTICIPATE_PERMISSION];

/** Whether principal participation (#1890) is on: both its flags. */
export function peerParticipationEnabled(): boolean {
  return featureEnabled("peer-collaboration") && featureEnabled("coordinator");
}

/** The incubating flag a run's files are behind (#2533). */
export const REMOTE_FILES_FLAG = "remote-files";

/**
 * The workspace file grant (#2539). Like the memory grants it is kept in a field of its own on a
 * credential (`filePermissions`), so a release from before it still reads the credentials file and
 * grants none. It is not a workspace-wide grant: it covers the runs the principal may see, so a
 * restricted scope may hold it.
 */
export const FILE_PERMISSIONS: readonly Permission[] = ["files.read"];

/** The presets that carry `FILE_PERMISSIONS`, only while `remote-files` is on. */
const FILE_PRESETS: readonly string[] = ["owner", "operator", "client"];

/** Grants a flag adds to the owner preset, which `PRESETS.owner` itself therefore leaves out. */
const FLAGGED_PERMISSIONS: readonly Permission[] = [
  ...MEMORY_PERMISSIONS,
  ...DEVICE_ADMIN_PERMISSIONS,
  ...COORDINATOR_PERMISSIONS,
  ...TRIGGER_PERMISSIONS,
  ...UI_PERMISSIONS,
  ...HOOK_PERMISSIONS,
  ...PEER_PERMISSIONS,
  ...PEER_PARTICIPATE_PERMISSIONS,
  ...FILE_PERMISSIONS,
];

/**
 * The owner preset's permissions as issued now: the memory grants only with `project-memory` on,
 * device administration only with `mobile-companion` on, the coordinator's only with
 * `coordinator` on, the trigger grants only with `feedback-triggers` on, the view grants only
 * with `agent-ui` on, the hooks grant only with `hooks` on, the peer grant only with
 * `peer-collaboration` on, `peers.participate` only with both `peer-collaboration` and
 * `coordinator` on (#1890), and the workspace file grant only with `remote-files` on (#2539).
 */
export function ownerPresetPermissions(): Permission[] {
  return [
    ...PRESETS.owner.permissions,
    ...(featureEnabled("project-memory") ? MEMORY_PERMISSIONS : []),
    ...(featureEnabled("mobile-companion") ? DEVICE_ADMIN_PERMISSIONS : []),
    ...(featureEnabled("coordinator") ? COORDINATOR_PERMISSIONS : []),
    ...(featureEnabled("feedback-triggers") ? TRIGGER_PERMISSIONS : []),
    ...(featureEnabled("agent-ui") ? UI_PERMISSIONS : []),
    ...(featureEnabled("hooks") ? HOOK_PERMISSIONS : []),
    ...(featureEnabled("peer-collaboration") ? PEER_PERMISSIONS : []),
    ...(peerParticipationEnabled() ? PEER_PARTICIPATE_PERMISSIONS : []),
    ...presetFilePermissions("owner"),
  ];
}

/** The workspace file grant of `preset` as issued now (`FILE_PRESETS`): none with the flag off. */
function presetFilePermissions(preset: string): readonly Permission[] {
  return FILE_PRESETS.includes(preset) && featureEnabled(REMOTE_FILES_FLAG) ? FILE_PERMISSIONS : [];
}

/**
 * What a credential issued from `preset` holds now: the preset's own list and what a flag that is
 * on adds to it. `PRESETS` alone is only the part no flag decides.
 */
export function presetPermissions(preset: PresetName): Permission[] {
  if (preset === "owner") return ownerPresetPermissions();
  if (preset === "coordinator") return coordinatorPresetPermissions();
  return [...PRESETS[preset].permissions, ...presetFilePermissions(preset)];
}

/**
 * What a device credential may hold (#472). These are not `Permission`s on purpose: no preset,
 * no `--permission` flag and no operation outside `MOBILE_OPERATIONS` (operations.ts) can name
 * one, and a principal that is not a device never holds one.
 *
 * - `mobile.pair`: the single-use pairing credential's only grant.
 * - `mobile.read`: the mobile read contract, once the read facade serves it.
 * - `mobile.command`: the device credential's own command grant (#476). Only the owner's
 *   `devices.setPolicy` or `devices.setMode` with `commands` adds it to the enrollment's
 *   credential, and `read-only` takes it away. With the enrollment's policy, it lets that credential act, by itself, with
 *   exactly the permission a served kind needs (`inputs.answer` or `runs.control`), within its
 *   own scope (mobile-commands.ts `deviceCommandPrincipal`). It is never a `Permission`, and
 *   never reaches another credential of the person.
 */
export const MOBILE_PERMISSIONS = ["mobile.read", "mobile.command", "mobile.pair"] as const;
export type MobilePermission = (typeof MOBILE_PERMISSIONS)[number];
export const MobilePermissionSchema = z.enum(MOBILE_PERMISSIONS);

/** The enrollment a device credential is bound to. `audience` is what fences it (guard.ts). */
export const DeviceBindingSchema = z.object({
  enrollmentId: z.string().regex(/^[A-Za-z0-9][A-Za-z0-9_-]{7,63}$/),
  audience: z.literal("mobile"),
});
export type DeviceBinding = z.infer<typeof DeviceBindingSchema>;

/**
 * The coordinator preset's permissions as issued now (#1890): its reads, and `peers.participate`
 * (which #1853 reserved for it) only with both of its flags on. On the daemon that issues it, the
 * grant lets nothing participate by itself: a principal participant is only ever a coordinator
 * thread of that daemon, so a linked daemon's coordinator holding it reaches no peer method there.
 */
export function coordinatorPresetPermissions(): Permission[] {
  return [...PRESETS.coordinator.permissions, ...(peerParticipationEnabled() ? PEER_PARTICIPATE_PERMISSIONS : [])];
}

/**
 * Permissions over things that belong to the whole workspace rather than to a run: the
 * configuration, the plan (which links runs across every owner), the agent registry (whose
 * health view names what is claimed), standing permission rules and admission. A principal
 * whose resource scope is restricted cannot hold them - they would show it, or let it change,
 * what its scope hides - so a credential that asks for one is refused at issue and the check
 * refuses it again at call time.
 */
export const WORKSPACE_PERMISSIONS: readonly Permission[] = [
  "permissions.grant",
  "plan.read",
  "plan.write",
  "agents.read",
  "agents.ping",
  "config.read",
  "config.write",
  "daemon.maintenance",
  "secrets.read",
  "memory.read",
  "memory.write",
  "devices.manage",
  "coordinator.use",
  "triggers.read",
  "triggers.manage",
  "hooks.trust",
];

/**
 * Which resources a principal's grants apply to.
 *
 * `workflows` limits everything by the *root* workflow id: the workflows it may list, read
 * and launch, and the runs it may see (a run's access is its root run's, so a child running a
 * sub-workflow is reachable exactly when its parent is). `runs` says whether it sees every run
 * of those workflows (`all`) or only the runs it started itself, and their descendants
 * (`owned`). Runs that predate authentication have no owner, so only an `all` principal sees
 * them.
 *
 * `plans` (#366) limits the plan methods to the plans it names, each by id or key. Absent is
 * `"*"`, which is what every record issued before it meant. A list makes the scope restricted
 * (workspace grants are refused) and is the only way a restricted scope holds a plan grant.
 */
export const ResourceScopeSchema = z.object({
  workflows: z.union([z.literal("*"), z.array(z.string().min(1))]),
  runs: z.enum(["all", "owned"]),
  plans: z.union([z.literal("*"), z.array(z.string().min(1))]).optional(),
});
export type ResourceScope = z.infer<typeof ResourceScopeSchema>;

export const UNRESTRICTED: ResourceScope = { workflows: "*", runs: "all" };

/**
 * The secret references a principal may use (#336): every one (`*`), or each id together
 * with its provider, the host it is bound to and that host's endpoint binding. A grant does
 * not follow an id the config rebinds to another host or provider, nor a host id pointed at
 * another endpoint. See docs/secret-use-authority.md.
 */
export const SecretGrantSchema = z.union([
  z.literal("*"),
  z.array(
    z
      .object({
        secret: z.string().regex(/^[A-Za-z0-9][A-Za-z0-9._-]*$/),
        provider: z.enum(["env", "file"]),
        host: z.string().min(1),
        /** The host's endpoint binding when granted (`secretHostBinding`). */
        binding: z.string().regex(/^h1:[0-9a-f]{32}$/),
        /**
         * #701: a grant for a secret pinned to a destination is a review-judge grant for that
         * one destination. It never covers delivery to an agent, and an entry without these
         * (an agent grant) never covers a judge's use.
         */
        purpose: z.literal("review-judge").optional(),
        destination: z.string().min(1).optional(),
        /**
         * A review-judge grant's source binding (`secretSourceBinding`): the variable the value
         * is read from. Rotating the value there is covered; pointing the id elsewhere is not.
         */
        source: z
          .string()
          .regex(/^s1:[0-9a-f]{32}$/)
          .optional(),
      })
      .strict()
      .refine(
        (g) =>
          (g.purpose === undefined) === (g.destination === undefined) &&
          (g.purpose === undefined) === (g.source === undefined),
        { message: "a review-judge grant names its destination and source, and only such a grant does" },
      ),
  ),
]);
export type SecretGrant = z.infer<typeof SecretGrantSchema>;

/**
 * The feedback-trigger tokens (#1852, experimental) a principal may have Orrery read for it: each
 * entry one secret, pinned to one destination for one purpose (`feedback-source` to read the
 * provider, `feedback-publisher` to publish), on one host with its endpoint binding, read from one
 * source (`secretSourceBinding`). There is no wildcard, and `secrets: "*"` does not cover these
 * uses. Kept apart from `secrets` so a release from before it drops the field and reads the record
 * as granting none, instead of refusing the whole credentials file over a purpose it does not know.
 */
export const FeedbackSecretGrantSchema = z.array(
  z
    .object({
      secret: z.string().regex(/^[A-Za-z0-9][A-Za-z0-9._-]*$/),
      provider: z.literal("env"),
      host: z.string().min(1),
      binding: z.string().regex(/^h1:[0-9a-f]{32}$/),
      purpose: z.enum(["feedback-source", "feedback-publisher"]),
      destination: z.string().min(1),
      source: z.string().regex(/^s1:[0-9a-f]{32}$/),
    })
    .strict(),
);
export type FeedbackSecretGrant = z.infer<typeof FeedbackSecretGrantSchema>;
export type FeedbackSecretGrantEntry = FeedbackSecretGrant[number];

/** Whether `grant` names exactly this use: every field equal. */
export function feedbackGrantCovers(grant: FeedbackSecretGrant | undefined, use: FeedbackSecretGrantEntry): boolean {
  return (grant ?? []).some(
    (g) =>
      g.secret === use.secret &&
      g.provider === use.provider &&
      g.host === use.host &&
      g.binding === use.binding &&
      g.purpose === use.purpose &&
      g.destination === use.destination &&
      g.source === use.source,
  );
}

/**
 * Whether `grant` covers one use: that secret, read by that provider, on that host, for that
 * purpose. An agent use carries no purpose; a review-judge use (#701) carries its destination,
 * and only an entry for the same purpose and destination covers it. `*` covers every use.
 */
export function grantCovers(
  grant: SecretGrant | undefined,
  use: {
    secret: string;
    provider: string;
    hostId: string;
    hostBinding: string;
    purpose?: "review-judge" | undefined;
    destination?: string | undefined;
    sourceBinding?: string | undefined;
  },
): boolean {
  if (grant === undefined) return false;
  return (
    grant === "*" ||
    grant.some(
      (g) =>
        g.secret === use.secret &&
        g.provider === use.provider &&
        g.host === use.hostId &&
        g.binding === use.hostBinding &&
        g.purpose === use.purpose &&
        g.destination === use.destination &&
        g.source === use.sourceBinding,
    )
  );
}

/**
 * What a principal's runs may send to a plain-rule review judge (#701): the owner's approval that
 * the evidence of an action may be disclosed to one destination, through one provider
 * configuration, in one wire format. Each entry is exactly the disclosure query a prepared judge
 * asks for (`plainRuleDisclosureQuery` in `@orrery/agents`), so a changed destination, provider,
 * model, prompt or wire format is not covered until it is granted again. There is no wildcard.
 */
/** The request schemas a disclosure grant may name: `PLAIN_RULE_REQUEST_SCHEMAS` in `@orrery/agents`. */
export const JUDGE_DISCLOSURE_REQUEST_SCHEMAS = [
  "orca-plain-rule-request/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
  "orca-plain-rule-request/edit/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
  "orca-plain-rule-request/mcp/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
  "orca-plain-rule-request/command/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
  "orca-plain-rule-request/network/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
  "orca-plain-rule-request/outside-path/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
  "orca-plain-rule-request/plan/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
  "orca-plain-rule-request/elicitation/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
  "orca-plain-rule-request/prompt/v1", // rename-keep: judge wire format named in issued disclosure grants and hashed into the provider version
] as const;

export const DisclosureGrantSchema = z.array(
  z
    .object({
      purpose: z.literal("review-judge"),
      destination: z.string().min(1).max(2048),
      providerVersion: z.string().regex(/^plain-rule-provider\/v1:sha256:[0-9a-f]{64}$/),
      // One entry per class the owner lets a judge see (#701 per-kind switches): reads and searches,
      // and the experimental edit, MCP and command classes, each its own wire format and grant.
      requestSchema: z.enum(JUDGE_DISCLOSURE_REQUEST_SCHEMAS),
    })
    .strict(),
);
export type DisclosureGrant = z.infer<typeof DisclosureGrantSchema>;
export type DisclosureGrantEntry = DisclosureGrant[number];

/** Whether `grant` names exactly this disclosure: same purpose, destination, provider version and wire format. */
export function disclosureGrantEntry(
  grant: DisclosureGrant | undefined,
  query: { purpose: string; destination: string; providerVersion: string; requestSchema: string },
): DisclosureGrantEntry | undefined {
  return grant?.find(
    (g) =>
      g.purpose === query.purpose &&
      g.destination === query.destination &&
      g.providerVersion === query.providerVersion &&
      g.requestSchema === query.requestSchema,
  );
}

/**
 * The catalog capabilities a principal's runs may be given (#337). A list of entries, each of
 * one kind: an MCP server id together with the host it runs on, that host's endpoint binding
 * and the server's definition digest when granted; a skill id with its content digest; or
 * every entry of one kind (`{ kind, any: true }`). A grant does not follow an id the config
 * points at another command, nor a host id pointed at another endpoint, nor an edited skill.
 *
 * The bare `"*"` keeps the meaning `--mcp-server '*'` first gave it: every catalog **MCP
 * server**, and no skill. A wildcard never crosses kinds by itself: a credential is given
 * every skill only by an explicit `{ kind: "skill", any: true }` entry. See
 * docs/secret-use-authority.md.
 */
export const CapabilityGrantSchema = z.union([
  z.literal("*"),
  z.array(
    z.union([
      z.object({ kind: z.enum(["mcpServer", "skill"]), any: z.literal(true) }).strict(),
      z.discriminatedUnion("kind", [
        z
          .object({
            kind: z.literal("mcpServer"),
            id: z.string().regex(/^[A-Za-z0-9][A-Za-z0-9._-]*$/),
            host: z.string().min(1),
            binding: z.string().regex(/^h1:[0-9a-f]{32}$/),
            /** `mcpServerDefinitionDigest` of the definition when granted. */
            definition: z.string().regex(/^m1:[0-9a-f]{32}$/),
          })
          .strict(),
        z
          .object({
            kind: z.literal("skill"),
            id: z.string().regex(/^[A-Za-z0-9][A-Za-z0-9._-]*$/),
            /** The skill's content digest when granted: an edited skill is not covered. */
            digest: z.string().regex(/^sha256:[0-9a-f]{64}$/),
          })
          .strict(),
      ]),
    ]),
  ),
]);
export type CapabilityGrant = z.infer<typeof CapabilityGrantSchema>;

/** Every catalog MCP server and every catalog skill, each kind named explicitly. */
export const EVERY_CAPABILITY: CapabilityGrant = [
  { kind: "mcpServer", any: true },
  { kind: "skill", any: true },
];

/** Whether `grant` gives every entry of `kind`. The bare `"*"` gives every server only. */
export function grantsEvery(grant: CapabilityGrant | undefined, kind: "mcpServer" | "skill"): boolean {
  if (grant === undefined) return false;
  if (grant === "*") return kind === "mcpServer";
  return grant.some((g) => g.kind === kind && "any" in g);
}

/**
 * Whether `principal` may be the one an `mcp` hook uses catalog server `server` as (#1943), checked
 * when the hook is trusted: it holds `capabilities.use` and its grant names the server (by id, or
 * every server). The full check of one use, the definition and host included, is made again at
 * every call (`capabilityGrantCovers`).
 */
export function hookServerNamed(principal: Principal, server: string): boolean {
  const grant = principal.capabilities;
  return (
    holds(principal, "capabilities.use") &&
    (grantsEvery(grant, "mcpServer") ||
      (Array.isArray(grant) && grant.some((g) => g.kind === "mcpServer" && "id" in g && g.id === server)))
  );
}

/**
 * Whether `grant` covers one use. A server: that id, defined that way, on that host and
 * endpoint, and only when its command was checked on that host to be a trusted executable
 * (`TRUSTED_EXECUTABLE_POLICY` in `@orrery/agents`: an absolute, canonical, administrator-owned
 * path), so the definition pinned names the program itself rather than whatever a `PATH`
 * search, a working directory, a symbolic link or a writable directory turns up. A skill:
 * that id with exactly that content digest.
 */
export function capabilityGrantCovers(
  grant: CapabilityGrant | undefined,
  use:
    | {
        kind: "mcpServer";
        id: string;
        hostId: string;
        hostBinding: string;
        definition: string;
        trustedExecutable: boolean;
      }
    | { kind: "skill"; id: string; digest: string },
): boolean {
  if (grant === undefined) return false;
  if (grantsEvery(grant, use.kind)) return true;
  if (grant === "*") return false;
  if (use.kind === "skill")
    return grant.some((g) => g.kind === "skill" && "digest" in g && g.id === use.id && g.digest === use.digest);
  return (
    use.trustedExecutable &&
    grant.some(
      (g) =>
        g.kind === "mcpServer" &&
        "definition" in g &&
        g.id === use.id &&
        g.host === use.hostId &&
        g.binding === use.hostBinding &&
        g.definition === use.definition,
    )
  );
}

/** Every workflow, every run and every plan: the scope that skips resource checks entirely. */
export function isUnrestricted(scope: ResourceScope): boolean {
  return runsUnrestricted(scope) && (scope.plans ?? "*") === "*";
}

/**
 * Every workflow and every run, whatever the plan scope says. The run checks only ask this:
 * a plan list narrows the plans, not the runs.
 */
export function runsUnrestricted(scope: ResourceScope): boolean {
  return scope.workflows === "*" && scope.runs === "all";
}

/** Whether the scope names its plans, so the plan methods check each plan against it (#366). */
export function plansRestricted(scope: ResourceScope): scope is ResourceScope & { plans: string[] } {
  return Array.isArray(scope.plans);
}

/** Whether a plan, known by its id and key, is in the scope. An entry may name either. */
export function planAllowed(scope: ResourceScope, plan: { id: string; key: string }): boolean {
  return !plansRestricted(scope) || scope.plans.includes(plan.id) || scope.plans.includes(plan.key);
}

/** The grants a plan-scoped principal may hold, for its own plans only. */
export const PLAN_PERMISSIONS: readonly Permission[] = ["plan.read", "plan.write"];

export interface Principal {
  /** Stable across credential rotation: ownership and audit are recorded against this. */
  readonly id: string;
  readonly kind: "credential" | "local";
  /** The credential that authenticated this call, for audit and revocation. Never the secret. */
  readonly credentialId?: string | undefined;
  readonly permissions: ReadonlySet<Permission>;
  readonly scope: ResourceScope;
  /** The secret references this principal may use; none when absent (#336). */
  readonly secrets?: SecretGrant | undefined;
  /** The catalog capabilities this principal's runs may be given; none when absent (#337). */
  readonly capabilities?: CapabilityGrant | undefined;
  /** What this principal's runs may disclose to a plain-rule review judge; none when absent (#701). */
  readonly disclosures?: DisclosureGrant | undefined;
  /** The feedback-trigger tokens Orrery may read for this principal; none when absent (#1852). */
  readonly feedbackSecrets?: FeedbackSecretGrant | undefined;
  /** When the credential behind this principal expires, if it does (ISO). */
  readonly expiresAt?: string | undefined;
  /**
   * Set when the credential is a device's (#472). Such a principal holds no `Permission` at all
   * and may call only the methods in `MOBILE_OPERATIONS`, each under one of `mobilePermissions`.
   */
  readonly device?: DeviceBinding | undefined;
  /** A device principal's grants; absent on every other principal. */
  readonly mobilePermissions?: ReadonlySet<MobilePermission> | undefined;
}

/**
 * Whether the principal holds `permission`, with the workspace rule applied: a restricted
 * principal never holds a workspace-wide permission, whatever its record says.
 */
export function holds(principal: Principal, permission: Permission): boolean {
  // A device holds none, whatever its record says: its audience is the mobile table alone.
  if (principal.device) return false;
  if (!principal.permissions.has(permission)) return false;
  return !WORKSPACE_PERMISSIONS.includes(permission) || isUnrestricted(principal.scope);
}

/**
 * Whether the principal holds a plan grant for the plan methods (#366): as `holds` says, or,
 * for a scope that names its plans, from its record alone. Each call is then checked against
 * the plan it names. Use it only where that per-plan check follows.
 */
export function holdsPlan(principal: Principal, permission: Permission): boolean {
  if (holds(principal, permission)) return true;
  if (principal.device) return false;
  return (
    PLAN_PERMISSIONS.includes(permission) && principal.permissions.has(permission) && plansRestricted(principal.scope)
  );
}

/** Whether a device principal holds a mobile grant. Never true for any other principal. */
export function holdsMobile(principal: Principal, permission: MobilePermission): boolean {
  return principal.device !== undefined && principal.mobilePermissions?.has(permission) === true;
}

/** The root of an inline graph id (`parent::node`) - what a workflow allowlist names. */
export function rootWorkflowId(workflowId: string): string {
  return workflowId.split("::")[0]!;
}

export function workflowAllowed(scope: ResourceScope, workflowId: string): boolean {
  return scope.workflows === "*" || scope.workflows.includes(rootWorkflowId(workflowId));
}

/**
 * Named grant sets, expanded when a credential is issued so a record always says exactly
 * what it grants. A later change to a preset changes no existing credential.
 */
export const PRESETS = {
  /**
   * Everything, including advisory host telemetry (#491): the owner already sees every run, and the
   * daemon machine's load is what it needs before launching more. Local bootstrap credential.
   */
  owner: {
    permissions: PERMISSIONS.filter((p) => !FLAGGED_PERMISSIONS.includes(p)),
    scope: UNRESTRICTED,
    secrets: "*",
    capabilities: EVERY_CAPABILITY,
  },
  /** Drive and watch every run, plan and agent; no configuration, standing rules or admission. */
  operator: {
    permissions: [
      "runs.read",
      "artifacts.read",
      "workflows.read",
      "runs.start",
      "runs.control",
      "inputs.answer",
      "claims.release",
      "plan.read",
      "plan.write",
      "agents.read",
      "agents.ping",
    ],
    scope: UNRESTRICTED,
  },
  /** Watch everything except the configuration's raw bytes; change nothing. */
  viewer: {
    permissions: ["runs.read", "artifacts.read", "workflows.read", "plan.read", "agents.read"],
    scope: UNRESTRICTED,
  },
  /**
   * A browser signed in to the daemon dashboard (#2010, experimental flag `daemon-dashboard`): the
   * viewer's grants plus the daemon machine's advisory host telemetry (#491), which the
   * dashboard's host panel shows. It changes nothing. Every name in it is one the releases before
   * the dashboard already know, so a record issued from it stays readable by them.
   */
  dashboard: {
    permissions: ["runs.read", "artifacts.read", "workflows.read", "plan.read", "agents.read", "host.telemetry.read"],
    scope: UNRESTRICTED,
  },
  /**
   * A bounded client - an adapter or a bot: launch workflows and steer and answer the runs it
   * launched, and see nothing else of the workspace. It may read the daemon machine's advisory
   * CPU, memory and disk (#490), so it can tell whether the machine has room before it launches.
   * Narrow `workflows` at issue time to bound it further.
   */
  client: {
    permissions: [
      "runs.read",
      "artifacts.read",
      "workflows.read",
      "runs.start",
      "runs.control",
      "inputs.answer",
      "host.telemetry.read",
    ],
    scope: { workflows: "*", runs: "owned" },
  },
  /**
   * A coordinator on another daemon (#1897, incubating flag `coordinator`): the credential this
   * daemon issues when another workspace's coordinator enrolls it as a linked daemon. Read runs,
   * artifacts, workflows, plans and agents, and nothing else: no start, control or answer, and no
   * configuration, standing rule, secret, memory, maintenance, telemetry, plan write, claim or
   * agent ping grant. Every permission here is one a release from before the coordinator already
   * knows by the same name, so an older daemon reads such a record as exactly these reads and
   * never as more.
   *
   * Read-only on purpose: the coordinator's rules (an approved action, bound by digest; never a
   * permission ask) are kept on the enrolling side, and nothing on this daemon can check them
   * yet. A write grant here would let the holder start, control and answer anything in this
   * workspace at this daemon's own API, whatever the other side promised. `runs.start`,
   * `runs.control` and `inputs.answer` come with a boundary this daemon enforces itself, in a
   * follow-up with the linked-daemon work (#1898, #1899), and under a grant an older release
   * cannot read as a plain write grant.
   *
   * The peer-collaboration workstream (#1853) reserved `peers.participate` for this preset: it
   * carries it while both its flags are on (`coordinatorPresetPermissions`, #1890), stored apart from
   * `permissions` (`participatePermissions`), so a release from before it reads the record as
   * holding none of it rather than refusing the credentials file.
   */
  coordinator: {
    permissions: ["runs.read", "artifacts.read", "workflows.read", "plan.read", "agents.read"],
    scope: UNRESTRICTED,
  },
} as const satisfies Record<
  string,
  { permissions: readonly Permission[]; scope: ResourceScope; secrets?: SecretGrant; capabilities?: CapabilityGrant }
>;
export type PresetName = keyof typeof PRESETS;
export const PRESET_NAMES = Object.keys(PRESETS) as PresetName[];

/** Presets offered only while their incubating flag is on. */
export const FLAGGED_PRESETS: Partial<Record<PresetName, string>> = {
  coordinator: "coordinator-remote",
  dashboard: "daemon-dashboard",
};

/**
 * Whether `preset` may be issued now: every preset, `coordinator` only with the incubating
 * `coordinator-remote` flag on (#1908: it is held only by another workspace's coordinator or an app
 * relay, the coordinator's remote use), and `dashboard` only with the `daemon-dashboard` flag on.
 */
export function presetAvailable(preset: PresetName): boolean {
  const flag = FLAGGED_PRESETS[preset];
  return flag === undefined || featureEnabled(flag);
}

/** The presets that may be issued now (`presetAvailable`), in declaration order. */
export function availablePresetNames(): PresetName[] {
  return PRESET_NAMES.filter(presetAvailable);
}

/**
 * The principal the explicit loopback compatibility mode speaks for. It is the owner, because
 * that mode is exactly the pre-authentication daemon - every local process could do
 * everything - kept available for a supervisor that has not been migrated yet, and only on
 * loopback (transport.ts refuses it anywhere else). Without the workspace file grant (#2539), which
 * is newer than that mode: every read under it is written down with who made it, and nobody is named
 * here.
 */
export const LOCAL_PRINCIPAL: Principal = {
  id: "local-unauthenticated",
  kind: "local",
  permissions: new Set(ownerPresetPermissions().filter((permission) => !FILE_PERMISSIONS.includes(permission))),
  scope: UNRESTRICTED,
  secrets: "*",
  capabilities: EVERY_CAPABILITY,
};
