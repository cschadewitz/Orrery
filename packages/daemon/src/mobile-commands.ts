/**
 * The mobile command surface (#476, protocol 2.124; incubating flag `mobile-companion`): the
 * daemon's side of `mobile.catalog`, `mobile.commandPrepare`, `mobile.commandSubmit` and
 * `mobile.commandGet` (`@orrery/protocol` mobile.ts is the contract).
 *
 * A phone never borrows a desktop method. It asks for a presentation of one command, the person
 * confirms it, and the phone's confirmation key signs exactly those bytes and the daemon's nonce.
 * Only then does the command reach the shared, retry-safe services the desktop uses: #474's keyed
 * `operator.answer` and `operator.cancel` internals, and direct admission for a launch. The rules,
 * in the order a submission meets them:
 *
 * 1. **Who is asking and how often**: the read facade's own gate (`MobileFacade.admitDevice`),
 *    then a submission allowance of its own.
 * 2. **Whether this enrollment may command at all**: its policy, as the owner set it with
 *    `devices.setPolicy`, is `commands`, and it enrolled a confirmation key. A read-only
 *    enrollment is refused `AUTH_FORBIDDEN`, exactly like a method it may not call.
 * 3. **Which command**: a kind this daemon serves (an unknown or reserved one is refused before
 *    its fields are read), with exactly that kind's target and payload, inside the catalog.
 * 4. **Exactly this command, confirmed now**: a nonce from a live presentation of the same
 *    revision, spent by this submission whatever happens next, and the confirmation key's
 *    signature over `mobileCommandSigningMessage`. Then the presentation is made again and must
 *    still have the same revision, so a target that changed since the person looked is refused.
 * 5. **Once**: the `commandId` is recorded with what was signed. A resubmission of the same id
 *    with the same signed command returns the original receipt through the shared retry journal;
 *    a different command under it is refused. The journal key is derived from the `commandId`
 *    and the enrollment, so two devices of one person never share a key with each other or with
 *    the desktop.
 * 6. **As whom**: the device's human principal, within the device's resource scope, holding only
 *    the one permission the kind needs, and only while that principal still holds it on a live
 *    credential of its own. A device never lends authority by inference. The run's log records
 *    that principal and the device's credential; the audit log and every receipt record
 *    `{ principalId, enrollmentId, via: "mobile" }`.
 *
 * Every failure leaves as a fixed error: `MOBILE_COMMAND_REFUSED` with a fixed reason, or one of
 * the read facade's codes. Nothing a run, a workflow or a service wrote is forwarded.
 */
import { createHash, randomBytes } from "node:crypto";
import { isOrreryError, OrreryError, type RunState } from "@orrery/core";
import {
  MOBILE_COMMAND_KINDS,
  MOBILE_COMMAND_NONCE_TTL_SECONDS,
  MOBILE_COMMAND_REFUSALS,
  MOBILE_COMMAND_REFUSED_MESSAGE,
  MOBILE_COMMAND_SHAPES,
  MOBILE_CONSEQUENCES,
  MOBILE_MAX_PAGE_SIZE,
  MOBILE_RESERVED_COMMAND_KINDS,
  MobileCatalogParamsSchema,
  MobileCatalogResultSchema,
  MobileCommandGetParamsSchema,
  MobileCommandPrepareParamsSchema,
  MobileCommandPresentationSchema,
  MobileCommandReceiptSchema,
  MobileCommandSubmitParamsSchema,
  ProtocolFault,
  mobileCommandSigningMessage,
  mobileConsequenceText,
  type InputsListResult,
  type MobileCatalogResult,
  type MobileCommandAttribution,
  type MobileCommandKind,
  type MobileCommandPresentation,
  type MobileCommandReceipt,
  type MobileCommandRefusal,
  type MobileCompleteness,
  type MobileConsequenceKey,
  type OperatorCommandOutcome,
} from "@orrery/protocol";
import type { AuditSink } from "./auth/audit.js";
import { DEVICE_COMMANDS_KEPT, parseDeviceKey, verifyDeviceSignature, type DeviceRegistry } from "./auth/devices.js";
import { authForbidden } from "./auth/errors.js";
import { workflowAllowed, type Permission, type Principal } from "./auth/principal.js";
import { mobileError, type MobileFacade, type MobileReadAuthority, type MobileViewer } from "./mobile-facade.js";
import type { OperatorCommandModel } from "./operator-commands.js";
import type { ControlModel } from "./control.js";
import type {
  DirectAdmissionAuthority,
  DirectAdmissionResult,
  RetryResult,
} from "../../core/src/model/admission-retry.js";
import type { AdmissionAuthorities, AdmissionRetryModel } from "./admission-retry.js";

// ------------------------------------------------------------------ refusals

/** The one refusal a command answers with for `reason`. */
export function mobileCommandRefused(reason: MobileCommandRefusal): OrreryError {
  return new OrreryError("MOBILE_COMMAND_REFUSED", MOBILE_COMMAND_REFUSED_MESSAGE, { retryable: false, reason });
}

/** What a refusal from a shared service means to a phone. Anything else is not a refusal. */
const SERVICE_REFUSALS: Readonly<Record<string, MobileCommandRefusal>> = {
  INPUT_STALE: "stale",
  RETRY_CONFLICT: "conflict",
  INPUT_ANSWERED: "not-available",
  INPUT_OPTION_UNKNOWN: "not-available",
  RUN_NOT_WAITING: "not-available",
  RUN_STATE: "not-available",
  WORKFLOW_NOT_FOUND: "not-available",
  WORKFLOW_REVISION_MISMATCH: "stale",
};

const refusalOf = (error: unknown): MobileCommandRefusal | undefined => {
  if (!isOrreryError(error, "MOBILE_COMMAND_REFUSED")) return undefined;
  const reason = (error.details as { reason?: unknown } | undefined)?.reason;
  return MOBILE_COMMAND_REFUSALS.find((known) => known === reason);
};

/**
 * Replace whatever was thrown by a fixed error. A refusal keeps its reason, a shared service's
 * typed refusal becomes the matching one, the read facade's codes pass as their fixed form, and
 * everything else is `MOBILE_UNAVAILABLE`.
 */
export function sanitizeMobileCommandError(error: unknown): Error {
  const refusal = refusalOf(error);
  if (refusal) return mobileCommandRefused(refusal);
  const code = error instanceof ProtocolFault || isOrreryError(error) ? error.code : undefined;
  if (code !== undefined && Object.hasOwn(SERVICE_REFUSALS, code)) return mobileCommandRefused(SERVICE_REFUSALS[code]!);
  const passed = [
    "AUTH_REQUIRED",
    "AUTH_INVALID",
    "AUTH_FORBIDDEN",
    "PROTOCOL_MESSAGE",
    "RUN_NOT_FOUND",
    "MOBILE_RATE_LIMITED",
    "MOBILE_UNAVAILABLE",
  ] as const;
  const known = passed.find((candidate) => candidate === code);
  return mobileError(known ?? "MOBILE_UNAVAILABLE");
}

/** Whether an error says the command had no effect: its record can be let go. */
const refusedBeforeEffect = (error: Error): boolean =>
  isOrreryError(error, "MOBILE_COMMAND_REFUSED") ||
  (error instanceof ProtocolFault && error.code.startsWith("AUTH_")) ||
  (isOrreryError(error) && error.code.startsWith("AUTH_"));

// ------------------------------------------------------------------ the seam

/** Who a command acts for, as it is now. */
export interface MobileCommandActor {
  readonly viewer: MobileViewer;
  readonly attribution: MobileCommandAttribution;
  /**
   * The principal the command acts as: the device's human principal, the device's scope and the
   * one `permission`. Throws `AUTH_FORBIDDEN` unless that principal still holds `permission` on a
   * live credential of its own, and unless the device may still send commands unchanged.
   */
  acting(permission: Permission): Principal;
  /** The verified actor the run's log records: the human principal and the device's credential. */
  readonly mutationActor: { principalId: string; credentialId?: string | undefined };
}

/** What a handler reports for a presentation. The surface turns it into the wire shape. */
export interface MobilePresented {
  consequence: MobileConsequenceKey;
  values: Readonly<Record<string, string>>;
  evidence: { completeness: MobileCompleteness; artifactIds: readonly string[] };
  options?: readonly string[] | undefined;
  /** Why it cannot be submitted now. Absent: it can. */
  blocked?: MobileCommandRefusal | undefined;
  /**
   * What the presentation rests on, opaque to the phone: it goes into the presentation revision,
   * and is handed back to `submit` (an answer's #474 presentation revision, say).
   */
  basis: string;
}

export type MobileHandlerOutcome =
  | { state: "in-progress" }
  | {
      state: "resolved";
      replayed: boolean;
      outcome: MobileCommandReceiptOutcome;
      runId?: string | undefined;
      status?: string | undefined;
    };
type MobileCommandReceiptOutcome = Extract<MobileCommandReceipt, { state: "resolved" }>["outcome"];

/**
 * One command kind (seam 1 of the design, `MobileCommandHandler`). A coordinator agent or another
 * service registers its own without a wire change; the surface alone decides who may call it.
 */
export interface MobileCommandHandler {
  readonly kind: MobileCommandKind;
  /** Read-only: what the command would do now. May throw a fixed refusal. */
  present(
    target: Record<string, string>,
    payload: Record<string, string>,
    actor: MobileCommandActor,
  ): Promise<MobilePresented>;
  /** Apply the command once under `idempotencyKey`, or answer the receipt it already earned. */
  submit(
    target: Record<string, string>,
    payload: Record<string, string>,
    basis: string,
    idempotencyKey: string,
    actor: MobileCommandActor,
  ): Promise<MobileHandlerOutcome>;
  /** The receipt under `idempotencyKey`, never claiming, applying or recovering anything. */
  status(
    target: Record<string, string>,
    idempotencyKey: string,
    actor: MobileCommandActor,
  ): Promise<MobileHandlerOutcome | { state: "absent" }>;
}

// ------------------------------------------------------------------ the surface

export interface MobileCommandsOptions {
  facade: MobileFacade;
  registry: DeviceRegistry;
  workspaceId: string;
  /** The kinds this daemon serves. */
  handlers: readonly MobileCommandHandler[];
  /**
   * The device's human principal acting with one permission within the device's scope, or the
   * `AUTH_FORBIDDEN` refusal when that principal no longer holds it (server.ts).
   */
  acting(viewer: MobileViewer, permission: Permission): Principal;
  audit?: AuditSink | undefined;
  now?: (() => Date) | undefined;
}

interface Prepared {
  nonce: string;
  expiresAt: number;
  policyRevision: string;
}

/** Live presentations kept per enrollment; the oldest is dropped first. */
const PREPARED_KEPT = 16;

export class MobileCommands {
  private readonly now: () => Date;
  private readonly handlers: ReadonlyMap<string, MobileCommandHandler>;
  /** Live nonces by enrollment and presentation revision. Memory only: a restart prepares again. */
  private readonly prepared = new Map<string, Map<string, Prepared>>();

  constructor(private readonly opts: MobileCommandsOptions) {
    this.now = opts.now ?? (() => new Date());
    this.handlers = new Map(opts.handlers.map((handler) => [handler.kind, handler]));
  }

  /** `mobile.catalog`: the kinds served and the enrollment's pinned launch list. */
  async catalog(raw: unknown, authority: MobileReadAuthority): Promise<MobileCatalogResult> {
    try {
      const viewer = this.commanding(authority, ["reads"]);
      if (!MobileCatalogParamsSchema.safeParse(raw ?? {}).success) throw mobileError("PROTOCOL_MESSAGE");
      const launch = this.handlers.has("launch") ? (viewer.policy?.launch ?? []) : [];
      return MobileCatalogResultSchema.parse({
        policyRevision: viewer.policyRevision,
        commands: MOBILE_COMMAND_KINDS.filter((kind) => this.handlers.has(kind)).map((kind) => ({ kind })),
        launch: launch.slice(0, MOBILE_MAX_PAGE_SIZE).map((entry) => ({
          workflowId: entry.workflowId,
          workflowRevision: entry.workflowRevision,
          ...(entry.workflowVersion !== undefined ? { workflowVersion: entry.workflowVersion } : {}),
        })),
        asOf: this.now().toISOString(),
      });
    } catch (error) {
      throw sanitizeMobileCommandError(error);
    }
  }

  /** `mobile.commandPrepare`: the presentation, and a nonce when it can be confirmed. Changes no run. */
  async prepare(raw: unknown, authority: MobileReadAuthority): Promise<MobileCommandPresentation> {
    try {
      const viewer = this.commanding(authority, ["reads", "prepares"]);
      const params = MobileCommandPrepareParamsSchema.safeParse(raw ?? {});
      if (!params.success) throw mobileError("PROTOCOL_MESSAGE");
      const handler = this.handler(params.data.kind);
      const { target, payload } = shaped(handler.kind, params.data.target, params.data.payload);
      const actor = this.actor(authority, viewer);
      const presented = await handler.present(target, payload, actor);
      this.recheck(authority, viewer);
      const revision = this.revision(viewer, handler.kind, target, payload, presented);
      const at = this.now().getTime();
      let nonce: Prepared | undefined;
      if (presented.blocked === undefined) {
        nonce = {
          nonce: randomBytes(32).toString("base64url"),
          expiresAt: at + MOBILE_COMMAND_NONCE_TTL_SECONDS * 1000,
          policyRevision: viewer.policyRevision,
        };
        this.keep(viewer.enrollmentId, revision, nonce, at);
      }
      return MobileCommandPresentationSchema.parse({
        kind: handler.kind,
        target,
        payload,
        consequence: {
          key: presented.consequence,
          text: mobileConsequenceText(presented.consequence, presented.values),
        },
        evidence: {
          completeness: presented.evidence.completeness,
          artifactIds: presented.evidence.artifactIds.slice(0, MOBILE_MAX_PAGE_SIZE),
        },
        ...(presented.options ? { options: presented.options.slice(0, MOBILE_MAX_PAGE_SIZE) } : {}),
        actionable: nonce !== undefined,
        ...(presented.blocked !== undefined ? { blocked: presented.blocked } : {}),
        presentationRevision: revision,
        ...(nonce ? { nonce: nonce.nonce, expiresAt: new Date(nonce.expiresAt).toISOString() } : {}),
        policyRevision: viewer.policyRevision,
        asOf: new Date(at).toISOString(),
      });
    } catch (error) {
      throw sanitizeMobileCommandError(error);
    }
  }

  /** `mobile.commandSubmit`: see the file header for the order of the checks. */
  async submit(raw: unknown, authority: MobileReadAuthority): Promise<MobileCommandReceipt> {
    let audit: { viewer: MobileViewer; commandId: string; kind: string; runId?: string | undefined } | undefined;
    try {
      const viewer = this.commanding(authority, ["commands"]);
      const parsed = MobileCommandSubmitParamsSchema.safeParse(raw ?? {});
      if (!parsed.success) throw mobileError("PROTOCOL_MESSAGE");
      const params = parsed.data;
      audit = { viewer, commandId: params.commandId, kind: params.kind };
      const handler = this.handler(params.kind);
      const { target, payload } = shaped(handler.kind, params.target, params.payload);
      audit.runId = target.runId;
      const confirmKey = viewer.confirmKey ? parseDeviceKey(viewer.confirmKey) : undefined;
      if (!confirmKey) throw authForbidden();
      const digest = commandDigest(handler.kind, target, payload, params.presentationRevision);
      const signed = (nonce: string) =>
        verifyDeviceSignature(
          confirmKey,
          mobileCommandSigningMessage({
            workspaceId: this.opts.workspaceId,
            enrollmentId: viewer.enrollmentId,
            commandId: params.commandId,
            kind: handler.kind,
            presentationRevision: params.presentationRevision,
            nonce,
            target,
            payload,
          }),
          params.signature,
        );
      const actor = this.actor(authority, viewer);
      const key = idempotencyKey(viewer.enrollmentId, params.commandId);

      const earlier = this.record(viewer.enrollmentId, params.commandId);
      let basis: string;
      if (earlier) {
        // The same id again: only the very command first signed, signed over the same nonce,
        // which a copied bearer without the key cannot produce. It gets the original receipt.
        if (earlier.digest !== digest) throw mobileCommandRefused("conflict");
        if (!signed(earlier.nonce)) throw mobileCommandRefused("signature");
        basis = earlier.basis;
      } else {
        // A nonce is spent by the first submission that names its presentation, whatever follows.
        const prepared = this.take(viewer.enrollmentId, params.presentationRevision);
        if (
          !prepared ||
          prepared.expiresAt <= this.now().getTime() ||
          prepared.policyRevision !== viewer.policyRevision
        )
          throw mobileCommandRefused("nonce");
        if (!signed(prepared.nonce)) throw mobileCommandRefused("signature");
        const now = await handler.present(target, payload, actor);
        this.recheck(authority, viewer);
        if (this.revision(viewer, handler.kind, target, payload, now) !== params.presentationRevision)
          throw mobileCommandRefused("stale");
        if (now.blocked !== undefined) throw mobileCommandRefused(now.blocked);
        basis = now.basis;
        const recorded = await this.remember(viewer, {
          commandId: params.commandId,
          kind: handler.kind,
          digest,
          nonce: prepared.nonce,
          presentationRevision: params.presentationRevision,
          basis,
          target,
          at: this.now().toISOString(),
        });
        // Another submission of the same id won the record first: it is that command or none.
        if (recorded.digest !== digest || recorded.nonce !== prepared.nonce) throw mobileCommandRefused("conflict");
      }

      let outcome: MobileHandlerOutcome;
      try {
        outcome = await handler.submit(target, payload, basis, key, actor);
      } catch (error) {
        const fixed = sanitizeMobileCommandError(error);
        // Refused before any effect: the id is let go, and a resubmission must be confirmed anew.
        if (!earlier && refusedBeforeEffect(fixed)) await this.forget(viewer, params.commandId);
        throw fixed;
      }
      const receipt = this.receipt(params.commandId, handler.kind, actor.attribution, outcome, earlier !== undefined);
      this.audit(
        audit,
        "succeeded",
        receipt.state === "resolved" ? receipt.outcome : receipt.state,
        receipt.state === "resolved" ? receipt.runId : undefined,
      );
      return receipt;
    } catch (error) {
      const fixed = sanitizeMobileCommandError(error);
      if (audit) this.audit(audit, "failed", refusalOf(fixed) ?? (fixed as { code?: string }).code ?? "failed");
      throw fixed;
    }
  }

  /** `mobile.commandGet`: this enrollment's command by its id. Reads only; never applies anything. */
  async get(raw: unknown, authority: MobileReadAuthority): Promise<MobileCommandReceipt> {
    try {
      // A lookup needs only a reading device: a receipt stays readable after commands are disabled.
      const viewer = this.opts.facade.admitDevice(authority, ["reads"]);
      const params = MobileCommandGetParamsSchema.safeParse(raw ?? {});
      if (!params.success) throw mobileError("PROTOCOL_MESSAGE");
      const asOf = this.now().toISOString();
      const absent = (): MobileCommandReceipt => ({ state: "absent", commandId: params.data.commandId, asOf });
      const record = this.record(viewer.enrollmentId, params.data.commandId);
      const handler = record ? this.handlers.get(record.kind) : undefined;
      if (!record || !handler) return absent();
      const actor = this.actor(authority, viewer);
      const status = await handler.status(record.target, idempotencyKey(viewer.enrollmentId, record.commandId), actor);
      this.recheck(authority, viewer);
      // Recorded, and not yet claimed in the journal: the submission is still on its way.
      const outcome: MobileHandlerOutcome = status.state === "absent" ? { state: "in-progress" } : status;
      return this.receipt(record.commandId, record.kind, actor.attribution, outcome, true);
    } catch (error) {
      throw sanitizeMobileCommandError(error);
    }
  }

  // ---------------------------------------------------------------- inside

  /** A device that may send commands now: its policy is `commands`, set by the owner. */
  private commanding(
    authority: MobileReadAuthority,
    buckets: Parameters<MobileFacade["admitDevice"]>[1],
  ): MobileViewer {
    const viewer = this.opts.facade.admitDevice(authority, buckets);
    if (viewer.policy?.mode !== "commands") throw authForbidden();
    return viewer;
  }

  /** The device again, unchanged: same credential, enrollment and policy revision. */
  private recheck(authority: MobileReadAuthority, viewer: MobileViewer): MobileViewer {
    const latest = authority.current();
    if (
      latest.enrollmentId !== viewer.enrollmentId ||
      latest.principal.id !== viewer.principal.id ||
      latest.principal.credentialId !== viewer.principal.credentialId ||
      latest.policyRevision !== viewer.policyRevision ||
      latest.confirmKey !== viewer.confirmKey ||
      JSON.stringify(latest.principal.scope) !== JSON.stringify(viewer.principal.scope)
    )
      throw authForbidden();
    return latest;
  }

  private actor(authority: MobileReadAuthority, viewer: MobileViewer): MobileCommandActor {
    return {
      viewer,
      attribution: { principalId: viewer.principal.id, enrollmentId: viewer.enrollmentId, via: "mobile" },
      mutationActor: {
        principalId: viewer.principal.id,
        ...(viewer.principal.credentialId ? { credentialId: viewer.principal.credentialId } : {}),
      },
      acting: (permission) => this.opts.acting(this.recheck(authority, viewer), permission),
    };
  }

  private handler(kind: string): MobileCommandHandler {
    if ((MOBILE_RESERVED_COMMAND_KINDS as readonly string[]).includes(kind))
      throw mobileCommandRefused("kind-reserved");
    const handler = this.handlers.get(kind);
    if (!handler) throw mobileCommandRefused("kind-unknown");
    return handler;
  }

  private revision(
    viewer: MobileViewer,
    kind: string,
    target: Record<string, string>,
    payload: Record<string, string>,
    presented: MobilePresented,
  ): string {
    const digest = createHash("sha256")
      .update(
        JSON.stringify([
          "mobile-presentation-v1",
          this.opts.workspaceId,
          viewer.enrollmentId,
          viewer.policyRevision,
          kind,
          sortedEntries(target),
          sortedEntries(payload),
          presented.basis,
          presented.consequence,
          presented.evidence.completeness,
          [...presented.evidence.artifactIds],
          presented.options ? [...presented.options] : null,
          presented.blocked ?? null,
        ]),
      )
      .digest("base64url");
    return `mp1_${digest}`;
  }

  private keep(enrollmentId: string, revision: string, prepared: Prepared, at: number): void {
    const mine = this.prepared.get(enrollmentId) ?? new Map<string, Prepared>();
    for (const [key, entry] of mine) if (entry.expiresAt <= at) mine.delete(key);
    // A presentation prepared again replaces the one before: its old nonce is no longer good.
    mine.delete(revision);
    mine.set(revision, prepared);
    while (mine.size > PREPARED_KEPT) mine.delete(mine.keys().next().value!);
    this.prepared.set(enrollmentId, mine);
  }

  private take(enrollmentId: string, revision: string): Prepared | undefined {
    const mine = this.prepared.get(enrollmentId);
    const entry = mine?.get(revision);
    mine?.delete(revision);
    return entry;
  }

  private record(enrollmentId: string, commandId: string): StoredCommand | undefined {
    const device = this.opts.registry.read().devices.find((d) => d.enrollmentId === enrollmentId);
    const found = device?.commands?.find((c) => c.commandId === commandId);
    return found ? { ...found, basis: found.basis ?? "" } : undefined;
  }

  /** Record a command under its id, or answer the one already there. Under the registry's lock. */
  private remember(viewer: MobileViewer, command: StoredCommand): Promise<StoredCommand> {
    return this.opts.registry.transaction((draft) => {
      const device = draft.devices.find((d) => d.enrollmentId === viewer.enrollmentId);
      if (!device || device.revokedAt || device.credentialId !== viewer.principal.credentialId) throw authForbidden();
      if (device.policyRevision !== viewer.policyRevision) throw mobileCommandRefused("stale");
      const existing = device.commands?.find((c) => c.commandId === command.commandId);
      if (existing) return { ...existing, basis: existing.basis ?? "" };
      device.commands = [...(device.commands ?? []), command].slice(-DEVICE_COMMANDS_KEPT);
      return command;
    });
  }

  private async forget(viewer: MobileViewer, commandId: string): Promise<void> {
    try {
      await this.opts.registry.transaction((draft) => {
        const device = draft.devices.find((d) => d.enrollmentId === viewer.enrollmentId);
        if (device?.commands) device.commands = device.commands.filter((c) => c.commandId !== commandId);
      });
    } catch {
      // Kept: a lookup then reports it in progress, which is the cautious answer.
    }
  }

  private receipt(
    commandId: string,
    kind: string,
    attribution: MobileCommandAttribution,
    outcome: MobileHandlerOutcome,
    replay: boolean,
  ): MobileCommandReceipt {
    const asOf = this.now().toISOString();
    const receipt =
      outcome.state === "in-progress"
        ? { state: "in-progress" as const, commandId, kind, attribution, asOf }
        : {
            state: "resolved" as const,
            commandId,
            kind,
            replayed: outcome.replayed || replay,
            outcome: outcome.outcome,
            ...(outcome.runId !== undefined ? { runId: outcome.runId } : {}),
            ...(outcome.status !== undefined ? { status: outcome.status } : {}),
            attribution,
            asOf,
          };
    const parsed = MobileCommandReceiptSchema.safeParse(receipt);
    if (!parsed.success) throw mobileError("MOBILE_UNAVAILABLE");
    return parsed.data;
  }

  private audit(
    entry: { viewer: MobileViewer; commandId: string; kind: string; runId?: string | undefined },
    outcome: "succeeded" | "failed",
    reason: string,
    runId?: string,
  ): void {
    const run = runId ?? entry.runId;
    this.opts.audit?.record({
      at: this.now().toISOString(),
      event: "operation",
      transport: "engine",
      actor: {
        principal: entry.viewer.principal.id,
        kind: "credential",
        credential: entry.viewer.principal.credentialId,
      },
      operation: "mobile.commandSubmit",
      target: {
        enrollmentId: entry.viewer.enrollmentId,
        commandId: entry.commandId,
        kind: entry.kind.slice(0, 80),
        via: "mobile",
        ...(run !== undefined ? { runId: run } : {}),
      },
      outcome,
      reason,
    });
  }
}

type StoredCommand = {
  commandId: string;
  kind: string;
  digest: string;
  nonce: string;
  presentationRevision: string;
  basis: string;
  target: Record<string, string>;
  at: string;
};

/** The retry journal key for a device's command: one per enrollment and `commandId`. */
export function idempotencyKey(enrollmentId: string, commandId: string): string {
  return `mobile:${enrollmentId}:${commandId}`;
}

function sortedEntries(fields: Readonly<Record<string, string>>): [string, string][] {
  return Object.keys(fields)
    .sort()
    .map((key) => [key, fields[key]!]);
}

function commandDigest(
  kind: string,
  target: Record<string, string>,
  payload: Record<string, string>,
  presentationRevision: string,
): string {
  return createHash("sha256")
    .update(
      JSON.stringify(["mobile-command-v1", kind, sortedEntries(target), sortedEntries(payload), presentationRevision]),
    )
    .digest("base64url");
}

/** A kind's exact target and payload, or the fixed refusal of malformed parameters. */
function shaped(
  kind: MobileCommandKind,
  target: Record<string, string>,
  payload: Record<string, string>,
): { target: Record<string, string>; payload: Record<string, string> } {
  const shape = MOBILE_COMMAND_SHAPES[kind];
  const t = shape.target.safeParse(target);
  const p = shape.payload.safeParse(payload);
  if (!t.success || !p.success) throw mobileError("PROTOCOL_MESSAGE");
  return { target: t.data, payload: p.data };
}

// ------------------------------------------------------------------ the operator handlers

const TERMINAL = new Set(["completed", "failed", "cancelled"]);

export interface OperatorMobileCommandOptions {
  workspaceId: string;
  /** Whether `principal` may act on `runId` (`RunAccess.allows`, to control). */
  allowsRun(principal: Principal, runId: string): Promise<boolean>;
  /** The `inputs.list` model for one run, filtered through `principal`'s scope. */
  inputs(principal: Principal, runId: string): Promise<InputsListResult>;
  getState(runId: string): Promise<RunState>;
  /** The control model's durable answer and cancel, reached only through the keyed #474 path. */
  control: Pick<ControlModel, "answerInput" | "cancelRun">;
  commands?: OperatorCommandModel | undefined;
  admissions?:
    | {
        model: AdmissionRetryModel;
        /** A direct admission authority for the acting principal (`directAdmissionAuthority`). */
        direct(actor: MobileCommandActor): DirectAdmissionAuthority;
      }
    | undefined;
}

const fromOperator = (response: RetryResult<OperatorCommandOutcome>): MobileHandlerOutcome =>
  response.state !== "resolved"
    ? { state: "in-progress" }
    : {
        state: "resolved",
        replayed: response.replayed,
        outcome: response.result.outcome,
        runId: response.result.runId,
        ...(response.result.status !== undefined ? { status: response.result.status } : {}),
      };

const fromAdmission = (response: RetryResult<DirectAdmissionResult>): MobileHandlerOutcome => {
  if (response.state !== "resolved" || response.result.state === "prepared") return { state: "in-progress" };
  const result = response.result;
  return result.state === "accepted"
    ? { state: "resolved", replayed: response.replayed, outcome: "admitted", runId: result.runId }
    : {
        state: "resolved",
        replayed: response.replayed,
        outcome: "not-admitted",
        ...("runId" in result && result.runId !== undefined ? { runId: result.runId } : {}),
      };
};

/**
 * The handlers the daemon registers today: `answer` and `cancel` through #474's keyed operator
 * command model (with the control model's effects under the run's writer lease), and `launch`
 * through direct admission. A kind whose service is absent is not served.
 */
export function operatorMobileCommandHandlers(opts: OperatorMobileCommandOptions): MobileCommandHandler[] {
  const handlers: MobileCommandHandler[] = [];
  const authority = (actor: MobileCommandActor, permission: Permission) => ({
    principalId: actor.attribution.principalId,
    workspaceId: opts.workspaceId,
    authorize: async (command: unknown) => {
      const principal = actor.acting(permission);
      const runId = (command as { runId?: unknown } | undefined)?.runId;
      if (typeof runId !== "string" || !(await opts.allowsRun(principal, runId))) throw authForbidden();
    },
  });
  const visible = async (principal: Principal, runId: string) => {
    if (!(await opts.allowsRun(principal, runId))) throw mobileError("RUN_NOT_FOUND");
  };
  const commands = opts.commands;
  if (commands) {
    handlers.push({
      kind: "answer",
      async present(target, payload, actor) {
        const principal = actor.acting("inputs.answer");
        await visible(principal, target.runId!);
        const listed = await opts.inputs(principal, target.runId!);
        const input = listed.inputs.find((i) => i.id === target.requestId && i.runId === target.runId);
        const values = { runId: target.runId!, optionId: payload.optionId! };
        if (!input || input.stepRunId !== target.stepRunId)
          return {
            consequence: "ANSWER_RECORD_ONLY",
            values,
            evidence: { completeness: "omitted", artifactIds: [] },
            blocked: "not-available",
            basis: "absent",
          };
        const options = input.options.map((option) => option.id);
        const ids = input.artifacts.map((artifact) => artifact.id);
        const completeness: MobileCompleteness = ids.length > MOBILE_MAX_PAGE_SIZE ? "truncated" : "complete";
        // Only a durable workflow gate with declared options. A live ask, free text, or a gate
        // whose answer would compose a protected Request revision stays on the desktop.
        const desktopOnly =
          input.live !== undefined ||
          input.kind !== "decision" ||
          options.length === 0 ||
          input.revision !== undefined ||
          input.revisionActionId !== undefined ||
          input.presentationRevision === undefined;
        const blocked: MobileCommandRefusal | undefined =
          desktopOnly || !options.includes(payload.optionId!)
            ? "not-available"
            : completeness !== "complete"
              ? "evidence-incomplete"
              : undefined;
        return {
          consequence: "ANSWER_RECORD_ONLY",
          values,
          evidence: { completeness, artifactIds: ids.slice(0, MOBILE_MAX_PAGE_SIZE) },
          options,
          ...(blocked !== undefined ? { blocked } : {}),
          basis: input.presentationRevision ?? "none",
        };
      },
      async submit(target, payload, basis, key, actor) {
        return fromOperator(
          await commands.answer(
            {
              runId: target.runId!,
              stepRunId: target.stepRunId!,
              requestId: target.requestId!,
              optionId: payload.optionId!,
              presentationRevision: basis,
            },
            { idempotencyKey: key },
            authority(actor, "inputs.answer"),
            {
              answer: async (command, guard) => {
                await opts.control.answerInput(
                  { runId: command.runId, requestId: command.requestId, optionId: command.optionId, resume: false },
                  actor.mutationActor,
                  undefined,
                  {
                    runId: command.runId,
                    requestId: command.requestId,
                    stepRunId: command.stepRunId,
                    kind: "decision",
                    guard,
                  },
                );
              },
              cancel: () => Promise.reject(mobileError("MOBILE_UNAVAILABLE")),
            },
          ),
        );
      },
      async status(_target, key, actor) {
        const found = await commands.status("answer", key, authority(actor, "inputs.answer"));
        return found.state === "absent" ? found : fromOperator(found);
      },
    });
    handlers.push({
      kind: "cancel",
      async present(target, _payload, actor) {
        const principal = actor.acting("runs.control");
        await visible(principal, target.runId!);
        let status: string;
        try {
          status = (await opts.getState(target.runId!)).run.status;
        } catch {
          throw mobileError("RUN_NOT_FOUND");
        }
        const ended = TERMINAL.has(status);
        return {
          consequence: "CANCEL_RUN",
          values: { runId: target.runId! },
          evidence: { completeness: "complete", artifactIds: [] },
          ...(ended ? { blocked: "not-available" as const } : {}),
          // Open or ended, not the exact status: a run moving between steps is the same cancel.
          basis: ended ? "ended" : "open",
        };
      },
      async submit(target, _payload, _basis, key, actor) {
        return fromOperator(
          await commands.cancel({ runId: target.runId! }, { idempotencyKey: key }, authority(actor, "runs.control"), {
            answer: () => Promise.reject(mobileError("MOBILE_UNAVAILABLE")),
            cancel: async (command) => {
              await opts.control.cancelRun({ runId: command.runId }, actor.mutationActor);
            },
          }),
        );
      },
      async status(_target, key, actor) {
        const found = await commands.status("cancel", key, authority(actor, "runs.control"));
        return found.state === "absent" ? found : fromOperator(found);
      },
    });
  }
  const admissions = opts.admissions;
  if (admissions) {
    const entry = (actor: MobileCommandActor, workflowId: string) =>
      actor.viewer.policy?.launch?.find((candidate) => candidate.workflowId === workflowId);
    const authorities = (actor: MobileCommandActor): AdmissionAuthorities => ({
      principalId: actor.attribution.principalId,
      workspaceId: opts.workspaceId,
      check: async () => {
        actor.acting("runs.start");
      },
      request: () => Promise.reject(mobileError("MOBILE_UNAVAILABLE")),
      direct: async () => admissions.direct(actor),
    });
    handlers.push({
      kind: "launch",
      async present(target, _payload, actor) {
        const principal = actor.acting("runs.start");
        const pinned = entry(actor, target.workflowId!);
        // Only what the owner listed, and only inside the device's own workflow scope.
        if (!pinned || !workflowAllowed(principal.scope, pinned.workflowId))
          throw mobileCommandRefused("not-in-catalog");
        return {
          consequence: "LAUNCH_WORKFLOW",
          values: { workflowId: pinned.workflowId },
          evidence: { completeness: "complete", artifactIds: [] },
          basis: JSON.stringify([pinned.workflowId, pinned.workflowRevision, pinned.workflowVersion ?? null]),
        };
      },
      async submit(target, _payload, _basis, key, actor) {
        const pinned = entry(actor, target.workflowId!);
        if (!pinned) throw mobileCommandRefused("not-in-catalog");
        return fromAdmission(
          await admissions.model.admitRetry(
            {
              workflowId: pinned.workflowId,
              vars: {},
              expectedWorkflowRevision: pinned.workflowRevision,
              ...(pinned.workflowVersion !== undefined ? { workflowVersion: pinned.workflowVersion } : {}),
            },
            { idempotencyKey: key },
            admissions.direct(actor),
          ),
        );
      },
      async status(_target, key, actor) {
        const found = await admissions.model.find(key, authorities(actor));
        return found.state === "absent" ? found : fromAdmission(found as RetryResult<DirectAdmissionResult>);
      },
    });
  }
  return handlers;
}

/** The consequence keys, for a test that every one has a fixed sentence. */
export const MOBILE_CONSEQUENCE_KEYS = Object.keys(MOBILE_CONSEQUENCES) as MobileConsequenceKey[];
