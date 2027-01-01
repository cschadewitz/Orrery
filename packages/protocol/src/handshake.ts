/**
 * `hello` - the first exchange on every connection. The client says who it is and which
 * protocol it speaks; the daemon answers with its own version, the Orrery version it runs,
 * where its store lives and which capabilities it offers, so a client can degrade
 * (read-only, no subscriptions, …) instead of failing on the first real call.
 */
import { RUNS_CONTROL_SESSION_METHOD, RUNS_LIVE_SESSION_METHOD } from "./live-sessions.js";
import { z } from "zod";
import { OPERATOR_METHODS } from "./operator-reads.js";
import { ProtocolVersionSchema, type ProtocolVersion } from "./version.js";
import { LEGACY_VERSION_SHAPE, readingLegacyVersion } from "./legacy-wire.js";
import { AGENTS_DETECT_METHOD, AGENTS_LIST_METHOD, AGENTS_PING_METHOD, SessionSlotsSummarySchema } from "./agents.js";
import { ARTIFACTS_GET_METHOD, ARTIFACTS_LIST_METHOD } from "./artifacts.js";
import { CLAIMS_LIST_METHOD, CLAIMS_RELEASE_METHOD } from "./claims.js";
import {
  CONFIG_GET_METHOD,
  CONFIG_SET_METHOD,
  CONFIG_APPLY_METHOD,
  PERMISSIONS_SAVE_JUDGED_RULE_METHOD,
} from "./config.js";
import { INPUTS_ANSWER_METHOD, RUNS_CANCEL_METHOD, RUNS_RESUME_METHOD, RUNS_START_METHOD } from "./control.js";
import { RUNS_RECOVERY_METHOD, RUNS_RESTORE_FILES_METHOD, RUNS_REVIEW_EFFECT_METHOD } from "./recovery.js";
import { RUNS_DRY_RUN_REPORT_METHOD } from "./dry-run.js";
import { INPUTS_LIST_METHOD } from "./inputs.js";
import {
  DECISIONS_DECIDE_METHOD,
  DECISIONS_REOPEN_METHOD,
  DEPENDENCIES_WAIVE_METHOD,
  RISKS_UPDATE_METHOD,
} from "./plan-control.js";
import {
  DECISIONS_LIST_METHOD,
  DEPENDENCIES_LIST_METHOD,
  ITEMS_LIST_METHOD,
  JOURNAL_LIST_METHOD,
  PLANS_LIST_METHOD,
  PLAN_GET_METHOD,
  RISKS_LIST_METHOD,
  SCHEDULE_EXPLAIN_METHOD,
  SCHEDULE_GET_METHOD,
} from "./plan.js";
import { RUNS_EVENTS_METHOD, RUNS_GET_METHOD, RUNS_LIST_METHOD } from "./runs.js";
import { SUBSCRIBE_METHOD, UNSUBSCRIBE_METHOD } from "./subscriptions.js";
import { WORKFLOWS_GET_METHOD, WORKFLOWS_LIST_METHOD } from "./workflows.js";
import { SEARCH_METHOD } from "./search.js";

export const HELLO_METHOD = "hello";

/**
 * The methods behind the `runs.read` capability. A capability says a daemon has a class of
 * functionality; `HelloResult.methods` says exactly which calls it answers, so a newer
 * client can light up one screen against an older daemon instead of the whole surface or
 * none of it.
 */
export const READ_METHODS = [
  RUNS_LIST_METHOD,
  RUNS_GET_METHOD,
  RUNS_EVENTS_METHOD,
  INPUTS_LIST_METHOD,
  CLAIMS_LIST_METHOD,
  ARTIFACTS_LIST_METHOD,
  ARTIFACTS_GET_METHOD,
  // Protocol 1.7 (#174): the workflow viewer's two reads. They touch no run, no lease and
  // no log - a workflow is a file the daemon already has parsed - so a `--read-only` daemon
  // answers them like any other read.
  WORKFLOWS_LIST_METHOD,
  WORKFLOWS_GET_METHOD,
  /**
   * `config.get` reads two files and mints nothing, so it sits under `runs.read` alongside
   * the rest and a `--read-only` daemon answers it (#174, #266). No new capability: a
   * capability names a class of functionality, and "reading what this daemon is configured
   * with" is not a different class from reading what it has run.
   */
  CONFIG_GET_METHOD,
  /**
   * `search` (protocol 2.2, #255): a bounded substring scan over the same events and
   * artifacts the reads above return, answered under `runs.read` like them.
   */
  SEARCH_METHOD,
  /**
   * `runs.recovery` (protocol 2.5, #357): how a run could be recovered, read from its log and
   * the store. It writes nothing, so a `--read-only` daemon answers it like the reads above.
   */
  RUNS_RECOVERY_METHOD,
  /** `runs.dryRunReport` (protocol 2.8, #183): what a dry run did, read from its tree's logs. */
  RUNS_DRY_RUN_REPORT_METHOD,
] as const;

/**
 * The plan reads, behind the `plan.read` capability. They are listed apart from
 * `READ_METHODS` for the same reason the agent methods are: a daemon serving a store with no
 * plan in it still answers them (`plans.list` returns nothing), but a client that wants to
 * know whether this daemon speaks the plan surface at all asks the handshake once rather
 * than nine times.
 */
export const PLAN_READ_METHODS = [
  PLANS_LIST_METHOD,
  PLAN_GET_METHOD,
  ITEMS_LIST_METHOD,
  SCHEDULE_GET_METHOD,
  SCHEDULE_EXPLAIN_METHOD,
  DEPENDENCIES_LIST_METHOD,
  RISKS_LIST_METHOD,
  DECISIONS_LIST_METHOD,
  JOURNAL_LIST_METHOD,
] as const;

/**
 * The methods behind the `runs.control` capability - the ones that write.
 *
 * `orrery serve --read-only` leaves every one of them out of the dispatch table *and* out of
 * `HelloResult.methods`, and drops `runs.control` from `capabilities`. That is the whole of
 * the difference: a read-only daemon answers "unknown method", it does not answer a control
 * call and then refuse it, because a client should be able to hide a button rather than
 * discover at the moment of pressing it that there is nothing behind it.
 *
 * `config.set` joins them (#174). It writes no run and takes no lease, but it writes a file
 * this daemon is serving, and "read-only" that edited the configuration would be a read-only
 * daemon in name only. It reuses `runs.control` rather than minting a capability of its own,
 * for the same reason `config.get` reuses `runs.read`.
 *
 * The four plan writes and `claims.release` joined them in protocol 1.7 too (#169, #88). They
 * are one list rather than two because `--read-only` is one switch: a daemon that will not
 * drive a run will not waive a dependency either, and a client that asked two questions to
 * draw one disabled state would eventually get a different answer to each.
 */
export const CONTROL_METHODS = [
  "requests.submit",
  "requests.reconcile",
  // Admission inspection requires the same authenticated control service as submission.
  "requests.admission",
  "requests.admissions",
  CONFIG_APPLY_METHOD,
  INPUTS_ANSWER_METHOD,
  RUNS_RESUME_METHOD,
  RUNS_CANCEL_METHOD,
  RUNS_START_METHOD,
  // Protocol 2.5 (#357): appends a review to a run's log under its lease.
  RUNS_REVIEW_EFFECT_METHOD,
  // Protocol 2.63 (#1139): restores a step's files to its checkpoint under the run's lease.
  RUNS_RESTORE_FILES_METHOD,
  // Protocol 2.70 (#1181, the methods of #1144): a running step's live agent session; the read needs the engine too.
  RUNS_LIVE_SESSION_METHOD,
  RUNS_CONTROL_SESSION_METHOD,
  CONFIG_SET_METHOD,
  // Protocol 2.12 (#701): saves a plain-language rule to the permission sidecar.
  PERMISSIONS_SAVE_JUDGED_RULE_METHOD,
  DEPENDENCIES_WAIVE_METHOD,
  DECISIONS_DECIDE_METHOD,
  DECISIONS_REOPEN_METHOD,
  RISKS_UPDATE_METHOD,
  CLAIMS_RELEASE_METHOD,
] as const;

/**
 * The agent methods. They sit under `runs.read` rather than `runs.control`, and a read-only
 * daemon answers both: `agents.list` is a projection of in-memory health, and `agents.ping`
 * spawns an agent, shakes hands and closes without touching a run, a lease or a log;
 * `agents.detect` (#1370) looks for agent commands on the daemon's machine without running one. It is
 * listed here rather than in `READ_METHODS` only because a daemon needs a configured
 * registry to answer them and may have a store without one.
 */
export const AGENT_METHODS = [AGENTS_LIST_METHOD, AGENTS_PING_METHOD, AGENTS_DETECT_METHOD] as const;

/**
 * The methods behind the `runs.subscribe` capability. They are answered on the WebSocket
 * endpoint only - `/rpc` has nowhere to push a notification to - so a daemon lists them in
 * `HelloResult.methods` whether the handshake arrived over HTTP or over the socket, and a
 * client that wants them opens a socket.
 */
export const SUBSCRIPTION_METHODS = [SUBSCRIBE_METHOD, UNSUBSCRIBE_METHOD] as const;

export const HelloParamsSchema = z
  .object({
    /** Client identity for logs and the daemon's session list, e.g. `orrery-app/0.3.1`. */
    client: z.string().min(1),
    protocol: ProtocolVersionSchema,
    /**
     * The previous-major version this client can also speak, sent only while its build has a
     * compatibility window open (protocol 2.1, #880). A daemon that does not speak `protocol`
     * answers in this one instead, and says so in `HelloResult.protocol`.
     */
    fallback: ProtocolVersionSchema.optional(),
    /**
     * The protocol whose replies this client can parse: its build's own version (protocol 2.183,
     * #2380). `protocol` is lower, the oldest daemon it works with. It decides only what the answer
     * may carry (`deploymentForReader`), never whether the two sides are compatible. Absent from an
     * older client, which is then read as before, by its offer.
     */
    reads: ProtocolVersionSchema.optional(),
  })
  .refine((p) => p.fallback === undefined || p.fallback.major === p.protocol.major - 1, {
    /* A fallback is the previous major and nothing else: a same-major or skipped-major pair
     is a malformed offer, refused as such before any version is matched. */
    message: "hello fallback must be exactly one major below protocol",
    path: ["fallback"],
  });
export type HelloParams = z.infer<typeof HelloParamsSchema>;

/**
 * What a daemon can do; a client checks these rather than the Orrery version.
 *
 * **Do not add a name.** Every client up to 0.9.1 parses `hello.capabilities` as a closed list, so
 * one name it does not know fails its whole handshake (#2376). Each also offers 2.0 whatever it is
 * (`CLIENT_PROTOCOL`) and sends no `reads`, so a daemon cannot tell them apart. Something new is
 * found by its method in `hello.methods`, which every client reads as plain strings.
 */
export const DAEMON_CAPABILITIES = [
  ...OPERATOR_METHODS,
  "operator.submitRequest",
  "operator.admitRun",
  "operator.admission",
  "operator.reconcileAdmission",
  "operator.cancel",
  "operator.answer",
  "operator.commandStatus",
  "operator.continueRun",
  "operator.continuation",
  "operator.reconcileContinuation",
  "operator.revise",
  "inputs.live",
  "inputs.revise",
  "inputs.revisionPending",
  "inputs.replaceRevision",
  "runs.read",
  "runs.subscribe",
  "runs.admit",
  "admissions.get",
  "admissions.reconcile",
  "runs.continue",
  "continuations.get",
  "continuations.reconcile",
  "runs.control",
  "plan.read",
  "plan.write",
  "workflows.validateInputs",
] as const;
export const DaemonCapabilitySchema = z.enum(DAEMON_CAPABILITIES);
export type DaemonCapability = z.infer<typeof DaemonCapabilitySchema>;

/**
 * Names in `DAEMON_CAPABILITIES` that released clients do not know, so a daemon never sends them
 * (#2376): their methods are in `hello.methods`. They stay in the list because 0.10.0-rc.1 sends
 * them.
 */
const UNANNOUNCED_CAPABILITIES: readonly DaemonCapability[] = ["operator.commandStatus"];

/** CAPABILITIES without the names a released client's handshake would fail on. */
export function announcedCapabilities(capabilities: readonly DaemonCapability[]): DaemonCapability[] {
  return capabilities.filter((name) => !UNANNOUNCED_CAPABILITIES.includes(name));
}

/**
 * `hello.capabilities` as a client reads it: a name this build does not know is dropped, not
 * refused, so a newer daemon's list never fails the handshake.
 */
const ReadCapabilitiesSchema = z.preprocess(
  (names) =>
    Array.isArray(names)
      ? names.filter((name) => typeof name !== "string" || DaemonCapabilitySchema.safeParse(name).success)
      : names,
  z.array(DaemonCapabilitySchema),
);

/**
 * An absolute POSIX path on the daemon's machine that is safe to put, single-quoted, in a
 * remote shell command: no `..` segment, no quote, whitespace, glob or other shell character.
 * The managed updater's own paths (`/srv/dev/orrery-live/...`) fit; anything else is not offered.
 */
export const ServerPathSchema = z
  .string()
  .max(512)
  .regex(/^\/[A-Za-z0-9._/-]+$/, "an absolute path of letters, digits and . _ / -")
  .refine((path) => !path.split("/").includes(".."), "no '..' segment");

/** A server ring, as the update feed names it (docs/UPDATING.md "Rings and controlled rollouts"). */
export const ServerRingSchema = z.enum(["internal", "preview", "stable"]);
export type ServerRing = z.infer<typeof ServerRingSchema>;

/**
 * How this daemon was installed, when the managed server updater (`orrery-release.py`, Debian)
 * launched it (#879). The app updates such a server by running that updater over the
 * person's own SSH connection, never through the daemon: these are the two paths to run it
 * with, and the ring it follows when its deployment names one. Absent for every other daemon
 * (a desktop's bundled daemon, a source checkout, `orrery serve` by hand), which the app then
 * explains it cannot update.
 */
export const ManagedDeploymentSchema = z.object({
  kind: z.literal("managed"),
  /** The updater script: `orrery-release.py`, outside the replaceable releases. */
  adapter: ServerPathSchema,
  /** The deployment manifest it takes as `--deployment`. */
  manifest: ServerPathSchema,
  ring: ServerRingSchema.optional(),
});
export type ManagedDeployment = z.infer<typeof ManagedDeploymentSchema>;

/**
 * A container image reference as `docker pull` takes it: an optional registry host (with an
 * optional port), slash-separated lowercase path components, an optional tag and an optional
 * `@sha256:` digest. Plain reference characters only, no whitespace, bounded.
 */
export const ContainerImageSchema = z
  .string()
  .max(512)
  .regex(
    /^(?:[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?)*(?::[0-9]{1,5})?\/)?[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*(?:\/[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*)*(?::[A-Za-z0-9_][A-Za-z0-9_.-]{0,127})?(?:@sha256:[0-9a-f]{64})?$/,
    "an image reference: [registry/]name[:tag][@sha256:digest]",
  );

/** A content digest of an image, as a registry names it. */
export const ImageDigestSchema = z.string().regex(/^sha256:[0-9a-f]{64}$/, "sha256: and 64 lowercase hex digits");

/**
 * How this daemon was installed, when it runs in a container from Orrery's server image
 * (#1866, protocol 2.160): the image reference the operator pinned, and its digest when they
 * pinned one. A container has no systemd and is never updated in place: the app shows the
 * image and says to pull a newer one and recreate the container, and offers no SSH update.
 */
export const ContainerDeploymentSchema = z.object({
  kind: z.literal("container"),
  image: ContainerImageSchema,
  digest: ImageDigestSchema.optional(),
});
export type ContainerDeployment = z.infer<typeof ContainerDeploymentSchema>;

/** `hello.deployment`: how this daemon was installed, by kind. */
export const DeploymentSchema = z.discriminatedUnion("kind", [ManagedDeploymentSchema, ContainerDeploymentSchema]);
export type Deployment = z.infer<typeof DeploymentSchema>;

/**
 * The protocol that first carries the `container` kind of `hello.deployment` (#1866, protocol
 * 2.160). A client from 2.2 to 2.159 parses `deployment.kind` as the literal `managed`, so a
 * container deployment would fail its whole `hello`.
 */
export const CONTAINER_DEPLOYMENT_SINCE: ProtocolVersion = { major: 2, minor: 160 };

/**
 * `deployment` as a client answered in `reader` may be sent it: a container deployment is left
 * out for a client older than `CONTAINER_DEPLOYMENT_SINCE`, which then sees a daemon that says
 * nothing about its installation, as before. A managed deployment is returned as it is.
 */
export function deploymentForReader(deployment: Deployment, reader: ProtocolVersion): Deployment | undefined {
  if (deployment.kind !== "container") return deployment;
  const since = CONTAINER_DEPLOYMENT_SINCE;
  return reader.major > since.major || (reader.major === since.major && reader.minor >= since.minor)
    ? deployment
    : undefined;
}

/**
 * The store a daemon serves (#339, protocol 2.7): its metadata backend, and whether this daemon
 * could switch it to SQLite in place on a launch the desktop app asks for. That is only ever the
 * case for the app's own workspace, under its writer fence, and never on Windows (#947).
 */
export const StoreStatusSchema = z.object({
  backend: z.enum(["file", "sqlite"]),
  sqliteSwitch: z.enum(["available", "unavailable"]),
  /**
   * Whether this daemon could switch its store back from SQLite to files in place, on the same
   * terms (#339). Optional: a daemon from before the switch back sends none, which means
   * unavailable. Only the app's own bundled daemon is ever asked, so no version gates it.
   */
  filesSwitch: z.enum(["available", "unavailable"]).optional(),
  /** How the switch the app asked for on this daemon's launch ended. */
  lastSwitch: z
    .object({
      /** Which way it was asked for; absent means to SQLite (a daemon from before the switch back). */
      to: z.enum(["sqlite", "files"]).optional(),
      status: z.enum(["switched", "current", "refused"]),
      reason: z.string().max(64).optional(),
      message: z.string().max(4096).optional(),
    })
    .optional(),
});
export type StoreStatus = z.infer<typeof StoreStatusSchema>;

export const HelloResultSchema = readingLegacyVersion(
  z.object({
    ...LEGACY_VERSION_SHAPE,
    identity: z.object({ workspaceId: z.uuid(), instanceId: z.uuid() }).optional(),
    protocol: ProtocolVersionSchema,
    /** The release the daemon runs. Sent under its old name too (legacy-wire.ts). */
    orreryVersion: z.string(),
    /** Local supervisors bind health/admission to the process they actually own. Protocol 1.8. */
    processId: z.number().int().positive().optional(),
    /** Absolute path of the `.orrery` store the daemon serves, for a client that also reads files. */
    storeDir: z.string().optional(),
    capabilities: ReadCapabilitiesSchema,
    /** Every method this daemon answers, `hello` included. Added in protocol 1.1; absent from an older daemon. */
    methods: z.array(z.string()).optional(),
    /**
     * Agent session slots at the moment of the handshake (#873): the daemon-wide cap when one is
     * configured, sessions open and steps queued. Present when the daemon serves the agent
     * surface; `agents.list` carries the per-agent and per-host detail. Optional.
     */
    sessionSlots: SessionSlotsSummarySchema.optional(),
    /**
     * How this daemon was installed, for a caller holding `config.read`: the managed server
     * updater that launched it (#879, protocol 2.2), or the container image it runs from
     * (#1866, protocol 2.160; withheld from an older client, `deploymentForReader`). Absent
     * for any other daemon.
     */
    deployment: DeploymentSchema.optional(),
    /**
     * The optional `runs.admit` fields this daemon takes and records (#883), named explicitly
     * because `runs.admit` params are strict: a caller sends such a field only to a daemon that
     * lists it here, never on the strength of a protocol minor alone. Protocol 2.6: `origin`.
     */
    admitFields: z.array(z.string()).optional(),
    /**
     * The optional `files.stat` and `files.read` parameters this daemon takes (`FILE_FIELDS`, 2.199,
     * #2545), named for the same reason: those params are strict too. Absent from a daemon without them.
     */
    fileFields: z.array(z.string()).optional(),
    /**
     * The optional `hooks.test` and `hooks.deliveries.list` parameters this daemon takes (#2073),
     * named for the same reason as `admitFields`: those params are strict, so a client sends one only
     * to a daemon that lists it here. Absent with hooks off. Protocol 2.201: `assurance`.
     */
    hookFields: z.array(z.string()).optional(),
    /**
     * The methods of this daemon that take the optional `protocol` parameter naming the protocol the
     * caller reads the host snapshot in (#1819): `operator.hostResources` and `dashboard.overview`.
     * Named for the same reason as `admitFields`: those params are strict, so a client sends the
     * parameter only to a method listed here, never on the strength of a protocol minor. Protocol 2.200.
     */
    hostReadingMethods: z.array(z.string()).optional(),
    /** The store this daemon serves and whether the app may switch it to SQLite (#339). Protocol 2.7. */
    store: StoreStatusSchema.optional(),
  }),
);
export type HelloResult = z.infer<typeof HelloResultSchema>;
