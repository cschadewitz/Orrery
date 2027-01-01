/** Server-internal retry contracts. Keys identify intent, never authority or execution. */
import type { MutationActor } from "../events/events.js";
import type { OrreryError, OrreryErrorCode } from "../errors.js";
import type { RunOneOff, RunTurnLimit } from "./one-off.js";
import type { SubmissionAuthority, SubmissionCommand, SubmissionResult } from "./request.js";

export interface RetryOptions {
  idempotencyKey?: string;
}
export type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue };
export type RetryOperationKind =
  | "request.submit"
  | "run.admit"
  | "revision.submit"
  | "revision.replace"
  | "run.continue"
  /** A checkpoint attempt of a failed run (#357). */
  | "run.recover"
  /** A durable gate answer through `operator.answer` with a retry key (#474). */
  | "input.answer"
  /** A run cancellation through `operator.cancel` with a retry key (#474). */
  | "run.cancel";
export type RetryResult<T> =
  | { state: "resolved"; operationId: string; replayed: boolean; result: T }
  | { state: "in-progress"; operationId: string; recovery: "inspect-or-retry" };
export interface RetryAuthority<C> {
  readonly principalId: string;
  readonly workspaceId: string;
  authorize(command: C): Promise<void>;
}
export interface RetryContext {
  readonly operationId: string;
  readBinding(): Promise<Record<string, JsonValue> | undefined>;
  bind(binding: Record<string, JsonValue>): Promise<void>;
  reauthorize(): Promise<void>;
}
export interface RetryOperation<C, R> {
  readonly kind: RetryOperationKind;
  canonicalize(command: C): JsonValue;
  /** Trusted, bounded, effect-free validation before a fresh claim is published.
   * Runs under the claim catalog mutex; any operation fence must already be held.
   * Existing claims (including conflicts) skip this check.
   */
  validateFresh?(command: C): Promise<void>;
  prepare(command: C, context: RetryContext): Promise<R>;
  recover(command: C, context: RetryContext): Promise<R>;
}
export interface RetryClaims {
  execute<C, R>(
    operation: RetryOperation<C, R>,
    command: C,
    retry: RetryOptions,
    authority: RetryAuthority<C>,
  ): Promise<RetryResult<R>>;
}
export interface DirectAdmissionCommand {
  workflowId: string;
  vars?: Record<string, unknown> | undefined;
  workflowVersion?: string | undefined;
  expectedWorkflowRevision?: string | undefined;
  expectedConfigGeneration?: string | undefined;
  requestId?: string | undefined;
  workItemId?: string | undefined;
  /** A delegated run's parent workspace, run and step (#883): recorded on the run, never authority. */
  origin?: { workspaceId: string; runId: string; stepRunId?: string | undefined } | undefined;
  /** The coordinator thread and action the run is admitted through (#1893): recorded on the run, never authority. */
  coordinator?:
    | { workspaceId: string; threadId: string; actionId: string; attribution: "verified" | "caller-reported" }
    | undefined;
  /**
   * The parent's collaboration group a delegated run joins (#376, protocol 2.102): recorded on the
   * run for the delegation bridge, never authority.
   */
  collaboration?: { group: string; workspaceId: string; scopeId: string } | undefined;
  /**
   * The one-off graph this run is (#2444). Never set by `runs.admit`: it needs an authority that
   * grants exactly it (`DirectAdmissionAuthority.oneOff`).
   */
  oneOff?: RunOneOff | undefined;
  /** The most agent turns the run and the runs below it may take (#2443). Never set by `runs.admit`. */
  turnLimit?: RunTurnLimit | undefined;
  /** A named git ref the run works from (#883): checked before admission, fetched at creation. */
  gitRef?: string | undefined;
  /**
   * The object `gitRef` must name (#1852, protocol 2.78): a commit, or an annotated tag's tag
   * object. Admission ends with the final refusal `GIT_REF_MOVED` unless the ref names exactly
   * this object when it is checked; only with `gitRef`.
   */
  expectedGitRefObject?: string | undefined;
  /** Launch vars protected as if the workflow declared them `sensitive` (#363). */
  sensitiveVars?: string[] | undefined;
  /** Values redacted wherever they appear in the run (#363). */
  protectedValues?: string[] | undefined;
  /**
   * A fence (#883, `admissions.fence`): claims the key so that no later admission under it can
   * admit a run. Never set by `runs.admit`.
   */
  fence?: true | undefined;
}
export type DirectAdmissionResult =
  | { state: "prepared"; admissionId: string }
  | { state: "accepted"; admissionId: string; runId: string }
  | {
      state: "recoverable-failure";
      admissionId: string;
      runId?: string;
      failure: { code: OrreryErrorCode; message: string; recovery: "reconcile" };
    }
  /** The key was claimed by a fence: no run was, or ever will be, admitted under it (#883). */
  | { state: "fenced"; admissionId: string };
/**
 * One named ref allowed for one admission beyond the workspace's `allowedRefs` (#1852), together
 * with the object it must name. The two are one grant: the ref is allowed only while it names
 * exactly `object`, so an allowance never admits whatever the ref names when it is checked.
 */
export interface GitRefAllowance {
  /** A fully qualified ref (`refs/heads/…` or `refs/tags/…`), matched exactly: never a pattern. */
  readonly ref: string;
  /** The full lowercase hex id of the object `ref` must name (for an annotated tag, the tag object). */
  readonly object: string;
}

export interface DirectAdmissionAuthority {
  readonly workspaceId: string;
  readonly actor: MutationActor;
  /**
   * A ref and the object it must name, allowed for this one admission beyond the workspace's
   * `allowedRefs` (#1852): set only by trusted in-process composition (the feedback-trigger
   * dispatcher, from the repository binding), never from the wire. It must be exactly the
   * command's own `gitRef` and `expectedGitRefObject`, or nothing is claimed; the admission
   * records it, and creation, replay and recovery need the same allowance.
   */
  readonly gitRefAllowance?: GitRefAllowance | undefined;
  /**
   * The one-off graph this one admission may create a run of (#2444): set only by the start path of
   * an approved coordinator action, never from the wire. It must equal the command's own `oneOff`.
   * Creating the run needs it. Finding, inspecting or finishing the admission of a run that already
   * exists does not, so a receipt stays readable and no receipt can start the graph.
   */
  readonly oneOff?: RunOneOff | undefined;
  authorize(command: DirectAdmissionCommand): Promise<void>;
  onRunAdmitted(runId: string): Promise<void>;
  /** Verify existing exact durable ownership without attributing or repairing it. */
  verifyRunAdmitted?(runId: string): Promise<void>;
}
export interface RetrySafeAdmissions {
  submit(
    command: SubmissionCommand,
    retry: RetryOptions,
    authority: SubmissionAuthority,
  ): Promise<RetryResult<SubmissionResult>>;
  admitRun(
    command: DirectAdmissionCommand,
    retry: RetryOptions,
    authority: DirectAdmissionAuthority,
  ): Promise<RetryResult<DirectAdmissionResult>>;
}

/** Composition supplies reserved OrreryError codes; no alternate error hierarchy. */
export interface RetryFaults {
  conflict(): OrreryError;
  limit(): OrreryError;
}
export interface RetryLimits {
  maxClaimsPerWorkspace: number;
  maxClaimsPerPrincipal: number;
}
export interface RetryScope {
  workspaceId: string;
  principalId: string;
  kind: RetryOperationKind;
}
/** All fields, including comparison and result, are protected execution material. */
export interface RetryRecord extends RetryScope {
  operationId: string;
  command: JsonValue;
  canonical: string;
  binding?: Record<string, JsonValue> | undefined;
  result?: JsonValue | undefined;
  phase: "claimed" | "bound" | "accepted";
}
/**
 * What a compacted claim keeps (#399): its identity and scope, and the ids its receipt named.
 * The command, binding and full receipt are gone; the key stays taken.
 */
export interface RetryTombstone extends RetryScope {
  operationId: string;
  receipt: { admissionId?: string | undefined; runId?: string | undefined; requestId?: string | undefined };
  /** The command fields its authority checks: a reader is authorized against these. */
  grants: { workflowId?: string | undefined; requestId?: string | undefined; workItemId?: string | undefined };
  /**
   * The binding's ids (its string fields), so an operation's own authorizer can reestablish
   * the scope the claim resolved to (a Request's admission and its resolved workflow).
   */
  binding: Record<string, string>;
}
export interface RetryClaimStore {
  claim(
    scope: RetryScope,
    key: string | undefined,
    command: JsonValue,
    canonical: string,
    /** Server-internal only; invoked after a lookup miss, before any claim mutation. */
    validateFresh?: () => Promise<void>,
  ): Promise<{ record: RetryRecord; fresh: boolean }>;
  read(operationId: string): Promise<RetryRecord | undefined>;
  lock<T>(operationId: string, action: () => Promise<T>): Promise<T>;
  write(record: RetryRecord): Promise<void>;
  /** Fixed-size discovery; cursor is persisted by the store, no whole-ledger scan. */
  batch(): Promise<string[]>;
  /**
   * The claim an idempotency key already made in this scope, or undefined. Never claims,
   * creates a lookup salt or charges a quota: a caller that must not create work (a cancel
   * whose admission answer was lost, #883) asks this instead of repeating the admission.
   */
  find?(scope: RetryScope, key: string): Promise<RetryRecord | undefined>;
  /**
   * The tombstone a compacted claim left (#399), or undefined when the claim is not compacted.
   * `read` answers undefined for a compacted claim; a caller that must tell "never existed" from
   * "compacted" asks this, and checks scope before saying anything about it.
   */
  tombstone?(operationId: string): Promise<RetryTombstone | undefined>;
}
