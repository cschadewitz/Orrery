/**
 * Error hierarchy. Every Orrery error carries a stable `code` so callers (CLI,
 * integrations, UIs) can branch on it without parsing messages.
 */
import type { PeerErrorCode } from "./peers/errors.js";

export type OrreryErrorCode =
  | "RETRY_CONFLICT"
  | "RETRY_LIMIT"
  /**
   * The idempotency key was used, and its claim has since been compacted to a tombstone by an
   * operator (#399, protocol 2.77). Nothing new was admitted, and nothing new will be under this
   * key: `details` names the original `operationId` and, where it had them, `admissionId`,
   * `runId` and `requestId`, so the caller can find the work. A different command under the key
   * is still `RETRY_CONFLICT`. Not retryable; deliberate new work needs a new key.
   */
  | "RETRY_EXPIRED"
  | "WORKFLOW_INVALID"
  /** Launch vars failed the selected workflow revision's input schema; details has errors and warnings. */
  | "WORKFLOW_INPUT_INVALID"
  | "WORKFLOW_NOT_FOUND"
  | "TEMPLATE_NOT_FOUND"
  | "TEMPLATE_RENDER"
  | "EXPRESSION_SYNTAX"
  | "EXPRESSION_EVAL"
  | "ARTIFACT_MISSING"
  | "ARTIFACT_INVALID"
  /**
   * A piece of a file was asked for by the hash of a version the daemon no longer sends (#2533,
   * incubating flag `remote-files`). Nothing was sent. Describe the file again (`files.stat`) and
   * read the new version from its start. `details` has `contentHash`, the version there is now,
   * when there is one.
   */
  | "FILE_CHANGED"
  /**
   * A workspace file that is not served (#2539, incubating flag `remote-files`). One answer whether
   * the path is outside the workspace, protected, not an ordinary file or not there, or the run is
   * not one the caller may see; it never says which.
   */
  | "FILE_NOT_FOUND"
  | "AGENT_HOST_NOT_FOUND"
  | "AGENT_NOT_FOUND"
  | "AGENT_TRANSPORT"
  | "AGENT_PROTOCOL"
  /**
   * A hard cap a step or agent set (#1138) ended the turn: `details.reason` is `turn-cap` or
   * `budget-cap`, with the cap and the usage so far (`turns`, `costUsd`). Not retried: a
   * retry would meet the same cap after spending again.
   */
  | "AGENT_CAP_REACHED"
  /**
   * The model a run selected is neither in the agent session's `category: "model"` option nor,
   * for an agent that offers none, in its configured `models`. `details.available` lists what is.
   */
  | "AGENT_MODEL_NOT_FOUND"
  /**
   * A run's recorded workflow version is neither in the workflow-version store nor the version
   * on disk. `details` carries `id`, `version` and `available` (what is stored, plus the current).
   */
  | "WORKFLOW_VERSION_NOT_FOUND"
  | "RUN_NOT_FOUND"
  | "RUN_STATE"
  /** Expected revision/destination/attempt no longer accepts this mutation. */
  | "REVISION_STALE"
  | "CONTINUATION_STALE"
  /**
   * A step that may have acted outside Orrery was interrupted, and nobody has reviewed it (#357).
   * Nothing runs it again until an operator marks it to run again or abandons the run.
   * `details` has `runId`, `stepRunId` and `nodeId`.
   */
  | "EFFECT_REVIEW_REQUIRED"
  /**
   * An operator abandoned that step after reviewing it (#357): nothing may run it again, even
   * while the run's cancellation is still to finish. `details` as for EFFECT_REVIEW_REQUIRED.
   */
  | "EFFECT_ABANDONED"
  /**
   * A dry run's fixtures do not fit the definition (#183): a fixture naming a node that is not
   * there or not of that kind, a choice that is not one of the node's options, an artifact the
   * step does not produce, or one that fails the step's validation. `details` names the node.
   */
  | "DRY_RUN_FIXTURE_INVALID"
  /**
   * The recovery asked for is not possible for this run now (#357): a checkpoint attempt of a
   * run that did not fail, whose pin, inputs or artifacts are gone, or with an unreviewed step.
   * `details` has `runId`, `blockers` (RecoveryBlocker codes) and `checkpointStepRunId` when known.
   */
  | "RECOVERY_BLOCKED"
  /** Another interpreter holds the run's single-writer lease; see store/lease-store.ts. */
  | "RUN_LEASED"
  | "CLAIM_NOT_FOUND"
  | "LEASE_NOT_FOUND"
  | "STEP_TIMEOUT"
  | "CANCELLED"
  | "HUMAN_INPUT_PENDING"
  | "NOT_SUPPORTED"
  | "CONFIG_INVALID"
  /**
   * A configuration document moved between the read the caller based its edit on and the
   * write, detected *under* the writer's lock. `details` carries `expectedRevision` and
   * `actualRevision`, both content hashes (`""` for a file that is not there); the daemon
   * maps it onto the protocol's `CONFIG_STALE` fault.
   */
  | "CONFIG_STALE"
  | "PLAN_NOT_FOUND"
  | "PLAN_INVALID"
  /**
   * A feedback trigger read named nothing this workspace has (#1852): an unknown binding id, or
   * an unknown intake event. `details` names the id it looked for.
   */
  | "TRIGGER_NOT_FOUND"
  /**
   * A memory journal event that does not apply to the entries it follows (#1393): an unknown or
   * forgotten entry, a status or level move from the wrong state, a copy less private than its
   * original. `details` has `seq` and `type`, and `entryId` when there is one.
   */
  | "MEMORY_INVALID"
  /**
   * A device pairing could not go on (#472, experimental flag `mobile-companion`): `details.reason`
   * is `limit` (too many open pairings), `not-found`, `not-claimed`, `code` (a wrong confirmation
   * code) or, to a phone, `refused` and nothing more. A pairing that is refused for good is
   * voided, and the owner begins a new one.
   */
  | "DEVICE_PAIRING"
  /** No enrolled device and no open pairing has that enrollment id (#472). */
  | "DEVICE_NOT_FOUND"
  /**
   * A `mobile.*` read could not be answered just now (#472, protocol 2.121). It says nothing
   * about why: the cause never leaves the daemon. `details` is `{ retryable: true }`.
   */
  | "MOBILE_UNAVAILABLE"
  /**
   * One enrollment called `mobile.*` more often than its allowance (#472, protocol 2.122).
   * `details` is `{ retryable: true }`: wait, then ask again.
   */
  | "MOBILE_RATE_LIMITED"
  /**
   * A mobile command was refused before it had any effect (#476, protocol 2.124). `details` is
   * `{ retryable: false, reason }`, `reason` one of `MOBILE_COMMAND_REFUSALS` in
   * `@orrery/protocol`; the message is fixed and never says more.
   */
  | "MOBILE_COMMAND_REFUSED"
  /**
   * A durable inbox (store `durable-inbox.ts`) refused a write or could not replay its log: an id,
   * key or body it does not accept, a record over its size bound, a cursor moved past the end, or
   * a stored log that is not valid, or a log at its size bound. `details.reason` says which; the
   * refused write appended nothing.
   */
  | "INBOX_INVALID"
  /**
   * A coordinator thread journal event that does not apply to the thread it follows (ADR 0014): a
   * journal not opened by its owner, a message or call outside the running turn, a call answered
   * twice, an action decided or executed from the wrong state, anything after the close.
   * `details` has `seq` and `type`.
   */
  | "COORDINATOR_INVALID"
  /**
   * A view journal event that does not apply to the view it follows (#1966): a revision that does
   * not exist, a deleted view, a stale revision number, a spec past its bound or not canonical, an
   * event its author may not write. `details` has `reason` (`UiViewRefusal`), `seq` and `type`,
   * and for a stale revision the `latestRevision` and `currentRevision` it met.
   */
  | "UI_VIEW_INVALID"
  /**
   * An eval suite that cannot be read (#2464): not YAML or JSON, not in the suite format, or named
   * unlike its file. `details.issues` lists each problem as `{ path, message }`.
   */
  | "EVAL_INVALID"
  /**
   * An experiment's journal refused (#2466): an event that does not apply to the experiment it is
   * for, or a stored journal that is damaged. `details` has `reason` (`ExperimentRefusal`) and
   * `experimentId`, and the `seq`, `type` and `trialId` of a refused event, or the `line` of a
   * damaged journal and its `problem`, which never quotes the line.
   */
  | "EXPERIMENT_INVALID"
  /**
   * A file of the usage ledger is damaged (#345). `details` has its `month` (none for the receipts) and
   * the first bad `line`, never what the line holds. The run logs it was read from are not affected.
   * Also an entry given to it that is not of the turn its `id` names, when `details` has the `id` and the
   * `field`; and a run recorded before from another log than it has now, when `details` has its `runId`.
   * Nothing is written.
   */
  | "USAGE_INVALID"
  /**
   * A principal asked for a view's data more often than the daemon answers (#1968). Nothing was
   * read. Retryable: `details` has `retryable: true`, `retryAfterMs` (when one more call will be
   * answered) and `limit` (calls a minute).
   */
  | "UI_RATE_LIMITED"
  | "DEPENDENCY_CYCLE"
  | "STORE_LOCK_TIMEOUT"
  /** A lock holder found, just before committing, that its lock had been recovered by another process. */
  | "STORE_LOCK_LOST"
  /** An append the step depended on failed: a torn log, a full disk, a store directory that went away. */
  | "STORE_WRITE"
  /**
   * The store's recorded format cannot be opened by this build (#566): written by a newer Orrery,
   * older than the supported window, or a damaged marker. `details.reason` says which; the store
   * is left unchanged.
   */
  | "STORE_FORMAT"
  /**
   * A delegated step (#883) that the remote daemon, or the way to it, refuses for a reason a
   * retry cannot fix: a refused credential, an incompatible protocol, a daemon that admits no
   * runs, a workflow it does not have or will not run for this parent, a changed host key.
   * `details.reason` names which and `details.profile` the remote. Not retried.
   */
  | "DELEGATION_REFUSED"
  /**
   * The remote run a delegated step started finished without success. `details` carries the
   * remote `runId`, its `outcome` and its error, when it reported one. Retried like any step
   * failure: a retry is a new step attempt and so a new remote run.
   */
  | "DELEGATED_RUN_FAILED"
  /**
   * A direct admission that named a git ref (#883) whose ref moved between the check that
   * admitted it and the run's creation (#956). Final: the reserved run is never created under
   * that idempotency key, and every replay or reconcile of it answers the same. Admit again,
   * under a new key, to work from where the ref is now.
   */
  | "GIT_REF_MOVED"
  /**
   * Hooks (#1944, protocol 2.132; experimental flag `hooks`): the hook is not trusted now, so it may
   * not run. `details` has `hookRef` and `reason` (`HookUntrustedReason`: never trusted or
   * revoked, its definition or program changed or moved, its program unreadable, its pinned copy
   * damaged). Trust it again (`hooks.trust`) after reviewing it.
   */
  | "HOOK_UNTRUSTED"
  /**
   * Hooks (#1940, #1944, 2.132): a hook or gate refused, and nothing ran. Either a `run.admit` gate
   * refused the run (#1940): a hook or a plugin's gate answered `block`, or failed where its failure
   * counts as one; nothing of the run was written (no `run.created`, no inputs record, no
   * workspace); `details` names the gate (`gate`), whether it failed (`failed`, with the fixed
   * `failure` code), and its reason only when it opted in to keep one, redacted and bounded. Or
   * `hooks.test` will not run this hook here, by fixed code in `details.reason` (disabled, no
   * handler of its kind, a program inside a directory agents can write, no containment on this
   * host, the event or its context unavailable, no authoritative writable roots). Not retryable as
   * it stands. Raised only with the flag on.
   */
  | "HOOK_REFUSED"
  /** Hooks (2.132): a `step.pre` or `prompt.pre` gate blocked the step before it did anything. Not retried. */
  | "HOOK_BLOCKED"
  | "INTERNAL"
  /** Peer collaboration's refusals (ADR 0013, peers/errors.ts; experimental flag `peer-collaboration`). */
  | PeerErrorCode;

export class OrreryError extends Error {
  override readonly name: string = "OrreryError";
  constructor(
    readonly code: OrreryErrorCode,
    message: string,
    readonly details?: Record<string, unknown>,
    options?: { cause?: unknown },
  ) {
    super(message, options);
  }

  toJSON(): { code: OrreryErrorCode; message: string; details?: Record<string, unknown> } {
    return this.details
      ? { code: this.code, message: this.message, details: this.details }
      : { code: this.code, message: this.message };
  }
}

export function isOrreryError(e: unknown, code?: OrreryErrorCode): e is OrreryError {
  return e instanceof OrreryError && (code === undefined || e.code === code);
}

/** Convert anything thrown into a serialisable shape for events/logs. */
export function describeError(e: unknown): {
  code: OrreryErrorCode;
  message: string;
  details?: Record<string, unknown>;
} {
  if (e instanceof OrreryError) return e.toJSON();
  if (e instanceof Error) return { code: "INTERNAL", message: e.message };
  return { code: "INTERNAL", message: String(e) };
}

/**
 * describeError for a reply sent to a client (HTTP and socket refusals). Only an Error's own code
 * and message go out; a thrown non-Error value's text is never echoed, only its kind. Steps and
 * events keep using describeError, which keeps a provider's non-Error text for the person.
 */
export function describeErrorForClient(e: unknown): ReturnType<typeof describeError> {
  if (e instanceof OrreryError) return e.toJSON();
  if (e instanceof Error) return { code: "INTERNAL", message: e.message };
  return { code: "INTERNAL", message: `Unexpected ${typeof e} thrown` };
}

/** Shared retry refusals contain no key or command material. */
export const admissionRetryFaults = {
  conflict: () => new OrreryError("RETRY_CONFLICT", "Retry key is already bound to a different command"),
  limit: () => new OrreryError("RETRY_LIMIT", "Admission retry quota reached; existing receipts remain recoverable"),
};

/** The receipt identity a compacted claim keeps (#399). Every field but `operationId` is optional. */
export interface RetryExpiredDetails {
  operationId: string;
  admissionId?: string | undefined;
  runId?: string | undefined;
  requestId?: string | undefined;
}
/**
 * What the retry store throws when a key's lookup reaches a compacted claim (#399). It is not
 * an answer: the engine first authorizes the caller for the tombstone as for a retained claim,
 * and only then answers `RETRY_EXPIRED`, or the conflict fault when `matches` is false (a
 * different command under the key). Nothing outside the engine sees it.
 */
export class CompactedRetryClaim extends Error {
  constructor(
    readonly operationId: string,
    /** Whether the replayed command matches the compacted one; undefined for a lookup without one. */
    readonly matches?: boolean,
  ) {
    super("Retry claim is compacted");
  }
}
/** `RETRY_EXPIRED` for a replay or inspection of a compacted claim (#399). */
export function retryExpired(details: RetryExpiredDetails): OrreryError {
  return new OrreryError(
    "RETRY_EXPIRED",
    "This retry key was already used, and its receipt has been compacted; nothing new was admitted",
    Object.fromEntries(Object.entries(details).filter(([, value]) => value !== undefined)),
  );
}
