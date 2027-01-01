/**
 * The mobile command surface (#476, protocol 2.124; experimental flag `mobile-companion`): the
 * daemon's side of `mobile.catalog`, `mobile.commandPrepare`, `mobile.commandSubmit` and
 * `mobile.commandGet` (`@orrery/protocol` mobile.ts is the contract).
 *
 * A phone never borrows a desktop method. It asks for a presentation of one command, the person
 * confirms it, and the phone's confirmation key signs exactly those bytes and the daemon's nonce.
 * Only then does the command reach the shared, retry-safe services the desktop uses: #474's keyed
 * `operator.answer` and `operator.cancel` internals. `launch` is not served: a run executes under
 * a credential that holds launch authority while it runs, a device credential holds none, and a
 * phone must never borrow its person's. It stays unavailable until there is an explicit
 * least-privilege runtime authority bound to the enrollment and the workflow. The rules, in the
 * order a submission meets them:
 *
 * 1. **Who is asking and how often**: the read facade's own gate (`MobileFacade.admitDevice`),
 *    then a submission allowance of its own.
 * 2. **Whether this enrollment may command at all**: its policy, as the owner set it with
 *    `devices.setPolicy` or `devices.setMode`, is `commands`, and it enrolled a confirmation key.
 *    A read-only enrollment is refused `AUTH_FORBIDDEN`, exactly like a method it may not call.
 * 3. **Which command**: a kind this daemon serves (an unknown or reserved one, or `launch`, is
 *    refused before its fields are read), with exactly that kind's target and payload.
 * 4. **Exactly this command, confirmed now**: a nonce from a live presentation of the same
 *    revision, spent by this submission whatever happens next, and the confirmation key's
 *    signature over `mobileCommandSigningMessage`. Then the presentation is made again and must
 *    still have the same revision, so a target that changed since the person looked is refused.
 * 5. **Once**: the `commandId` is recorded with what was signed. A resubmission of the same id
 *    with the same signed command returns the original receipt through the shared retry journal;
 *    a different command under it is refused. The journal key is derived from the `commandId`
 *    and the enrollment, so two devices of one person never share a key with each other or with
 *    the desktop.
 * 6. **As whom**: the device's own credential, and no other. Its permission and its resource
 *    scope come from that one live credential together (`deviceCommandPrincipal`): the owner's
 *    `commands` policy gives it the `mobile.command` grant, which stands for exactly the one
 *    permission the kind needs, within the scope the device was paired with. No other credential
 *    of the person is consulted, so none can lend a permission or a scope. It is checked at every
 *    step and again at the effect boundary, under the run's lease. The signature and the person's
 *    confirmation are a separate condition and never widen that grant. The run's log records the
 *    human principal and the device's credential; the audit log and every receipt record
 *    `{ principalId, enrollmentId, via: "mobile" }`.
 *
 * Gate answers stay on the desktop, except a phone gate (#476, protocol 2.172): a gate its
 * workflow marked `phone: continue-or-stop` whose two options the daemon verified, on the
 * definition the run pinned, as one that continues the run and one that stops it
 * (`phoneSafeGate`; `phoneGateOf` in `@orrery/core`). Its preparation shows Orrery's fixed words
 * for that gate (`ANSWER_CONTINUE`, `ANSWER_STOP`) with the marker's ids and step name, never the
 * question or a label, and the marker is part of the presentation revision, so a gate that changed
 * between preparation and submission is refused. Every other gate's preparation, whatever option
 * it names, is `not-available`, with no option ids and no nonce, and nothing is recorded for it.
 * An `answer` recorded by a build from before phone gates (an upgrade) is never submitted again:
 * its retry reads its receipt from the journal, read-only, and one that never settled is refused
 * `not-available` with no effect, its record kept for `mobile.commandGet`. `cancel` is served as
 * before.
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
  type MobilePhoneGate,
  type OperatorCommandOutcome,
} from "@orrery/protocol";
import type { AuditSink } from "./auth/audit.js";
import { DEVICE_COMMANDS_KEPT, parseDeviceKey, verifyDeviceSignature, type DeviceRegistry } from "./auth/devices.js";
import { authForbidden } from "./auth/errors.js";
import { holdsMobile, type Permission, type Principal } from "./auth/principal.js";
import { mobileError, type MobileFacade, type MobileReadAuthority, type MobileViewer } from "./mobile-facade.js";
import type { OperatorCommandModel } from "./operator-commands.js";
import type { ControlModel } from "./control.js";
import type { RetryResult } from "../../core/src/model/admission-retry.js";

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
   * The principal the command acts as: the device's own live credential, holding exactly
   * `permission` within that credential's scope (`deviceCommandPrincipal`). Throws
   * `AUTH_FORBIDDEN` unless the device may still send commands unchanged and its credential still
   * holds the command grant for that permission.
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
  /** The phone gate an `answer` confirms (2.172). Part of the revision; sent only when actionable. */
  phoneGate?: MobilePhoneGate | undefined;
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
   * The device's own credential acting with one permission within its own scope, or the
   * `AUTH_FORBIDDEN` refusal. Defaults to `deviceCommandPrincipal`; never another credential.
   */
  acting?: ((viewer: MobileViewer, permission: Permission) => Principal) | undefined;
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
      return MobileCatalogResultSchema.parse({
        policyRevision: viewer.policyRevision,
        commands: MOBILE_COMMAND_KINDS.filter((kind) => this.handlers.has(kind)).map((kind) => ({ kind })),
        // Reserved: no daemon serves `launch`, so no workflow is ever listed.
        launch: [],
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
        // Option ids go only with a presentation that can be confirmed: a refused one names none.
        ...(presented.options && nonce !== undefined
          ? { options: presented.options.slice(0, MOBILE_MAX_PAGE_SIZE) }
          : {}),
        // Likewise the phone gate: only a presentation the person can confirm carries it.
        ...(presented.phoneGate && nonce !== undefined ? { phoneGate: presented.phoneGate } : {}),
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
      if (handler.kind === "answer" && earlier && !isPhoneGateBasis(earlier.basis)) {
        // An answer recorded by a build from before phone gates is never applied, not even now:
        // such a record only reads its receipt from the journal (as `mobile.commandGet` does),
        // and an answer that never settled is refused with no effect. The record is kept, so the
        // lookup still reads it.
        const status = await handler.status(target, key, actor);
        this.recheck(authority, viewer);
        if (status.state !== "resolved") throw mobileCommandRefused("not-available");
        outcome = status;
      } else if (handler.kind === "answer" && earlier) {
        // A phone gate answer again: the journal's receipt when it settled. Otherwise the gate is
        // verified once more, exactly as it was confirmed, before the keyed answer runs (which
        // recovers an interrupted one and never records it twice).
        const status = await handler.status(target, key, actor);
        this.recheck(authority, viewer);
        if (status.state === "resolved") outcome = status;
        else {
          const now = await handler.present(target, payload, actor);
          this.recheck(authority, viewer);
          if (this.revision(viewer, handler.kind, target, payload, now) !== params.presentationRevision)
            throw mobileCommandRefused("stale");
          if (now.blocked !== undefined) throw mobileCommandRefused(now.blocked);
          outcome = await handler.submit(target, payload, basis, key, actor);
        }
      } else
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
      acting: (permission) => (this.opts.acting ?? deviceCommandPrincipal)(this.recheck(authority, viewer), permission),
    };
  }

  private handler(kind: string): MobileCommandHandler {
    if ((MOBILE_RESERVED_COMMAND_KINDS as readonly string[]).includes(kind))
      throw mobileCommandRefused("kind-reserved");
    const handler = this.handlers.get(kind);
    if (handler) return handler;
    // A kind this build knows and this daemon does not serve (`launch`): not available here.
    if ((MOBILE_COMMAND_KINDS as readonly string[]).includes(kind)) throw mobileCommandRefused("not-available");
    throw mobileCommandRefused("kind-unknown");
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
          // A phone gate's marker as verified now: a gate whose marker, options or effects changed
          // since it was shown is a different presentation.
          presented.phoneGate
            ? [
                presented.phoneGate.shape,
                presented.phoneGate.workflowId,
                presented.phoneGate.stepName,
                presented.phoneGate.continueOptionId,
                presented.phoneGate.stopOptionId,
              ]
            : null,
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

export function commandDigest(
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
  commands: OperatorCommandModel;
}

/** The one permission each served kind needs: what a device's `mobile.command` grant stands for. */
export const MOBILE_COMMAND_PERMISSIONS: Readonly<Record<"answer" | "cancel", Permission>> = {
  answer: "inputs.answer",
  cancel: "runs.control",
};

/**
 * The principal a device's command acts as (#476): the device's own credential and nothing
 * else. `viewer` is the device as it is now (`MobileReadAuthority.current` re-read its credential
 * and enrollment). It acts only while the owner's policy for the enrollment is `commands` and its
 * own live credential holds the `mobile.command` grant, and then holds exactly `permission`, one
 * of {@link MOBILE_COMMAND_PERMISSIONS}, within that same credential's scope. No other credential
 * of the person is read, so a permission held on one and a scope held on another never combine.
 */
export function deviceCommandPrincipal(viewer: MobileViewer, permission: Permission): Principal {
  const device = viewer.principal;
  if (
    viewer.policy?.mode !== "commands" ||
    device.device === undefined ||
    device.credentialId === undefined ||
    !holdsMobile(device, "mobile.command") ||
    !Object.values(MOBILE_COMMAND_PERMISSIONS).includes(permission)
  )
    throw authForbidden();
  return {
    id: device.id,
    kind: "credential",
    credentialId: device.credentialId,
    permissions: new Set([permission]),
    scope: device.scope,
  };
}

/** A phone gate answer's basis: its #474 presentation revision behind this prefix. */
const PHONE_GATE_BASIS = "phone-gate-v1:";
/** Whether a recorded answer's basis is a phone gate's: one an earlier build wrote is not. */
export function isPhoneGateBasis(basis: string): boolean {
  return basis.startsWith(PHONE_GATE_BASIS);
}

/**
 * Whether a person can answer this gate from a phone and see the same decision they would see on
 * the desktop (#476, protocol 2.172). A gate's question, option ids and labels are its workflow
 * author's text, and an id such as `approve` promises nothing about what the option does, so no
 * gate is phone-safe by its words. A phone gate is: its workflow marked it
 * `phone: continue-or-stop`, and the read model verified on the definition the run pinned
 * (`ReadModel.inputPhoneGate`, `phoneGateOf`) which of its exactly two options routes past it and
 * which routes to an `end` that stops the run. The phone shows Orrery's sentence for that, built
 * from the workflow id and the step name, never the author's text. Anything else, and anything
 * that does not hold together here (a live ask, a Request revision, other options), is answered
 * on the desktop: its preparation is `not-available`, lists no options and offers no nonce.
 */
export function phoneSafeGate(gate: InputsListResult["inputs"][number]): gate is InputsListResult["inputs"][number] & {
  phoneGate: MobilePhoneGate;
} {
  const marker = gate.phoneGate;
  if (!marker || marker.shape !== "continue-or-stop") return false;
  const ids = gate.options.map((option) => option.id);
  return (
    gate.kind === "decision" &&
    gate.live === undefined &&
    gate.revision === undefined &&
    gate.revisionActionId === undefined &&
    gate.presentationRevision !== undefined &&
    marker.continueOptionId !== marker.stopOptionId &&
    ids.length === 2 &&
    ids.includes(marker.continueOptionId) &&
    ids.includes(marker.stopOptionId)
  );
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

/**
 * The handlers the daemon registers today. `cancel` goes through #474's keyed operator command
 * model, with the control model's cancel under the run's lease; its effect carries #474's guard,
 * so the device's authority is checked again there, immediately before the cancellation is
 * recorded. `answer` goes through #474's keyed answer the same way, and only for a phone gate
 * (`phoneSafeGate`): the answer is recorded, `resume: false`, and the run takes the gate's edge
 * when it is resumed on the desktop. `launch` is not registered.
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
      const ids = input.artifacts.map((artifact) => artifact.id);
      const completeness: MobileCompleteness = ids.length > MOBILE_MAX_PAGE_SIZE ? "truncated" : "complete";
      // Only a verified phone gate, and only one of its two options. A live ask, free text, a gate
      // whose answer would compose a protected Request revision, and every unmarked gate stay on
      // the desktop, and none of their option ids leaves.
      // A phone with no confirmation key could never sign the answer: it is offered nothing.
      if (!phoneSafeGate(input) || !actor.viewer.confirmKey)
        return {
          consequence: "ANSWER_RECORD_ONLY",
          values,
          evidence: { completeness, artifactIds: ids.slice(0, MOBILE_MAX_PAGE_SIZE) },
          blocked: "not-available",
          basis: input.presentationRevision ?? "none",
        };
      const marker = input.phoneGate;
      const phoneGate: MobilePhoneGate = {
        shape: marker.shape,
        workflowId: marker.workflowId,
        stepName: marker.stepName,
        continueOptionId: marker.continueOptionId,
        stopOptionId: marker.stopOptionId,
      };
      const consequence: MobileConsequenceKey =
        payload.optionId === marker.continueOptionId
          ? "ANSWER_CONTINUE"
          : payload.optionId === marker.stopOptionId
            ? "ANSWER_STOP"
            : "ANSWER_RECORD_ONLY";
      const blocked: MobileCommandRefusal | undefined =
        consequence === "ANSWER_RECORD_ONLY"
          ? "not-available"
          : completeness !== "complete"
            ? "evidence-incomplete"
            : undefined;
      return {
        consequence,
        values: { ...values, workflowId: marker.workflowId, stepName: marker.stepName },
        evidence: { completeness, artifactIds: ids.slice(0, MOBILE_MAX_PAGE_SIZE) },
        options: [marker.continueOptionId, marker.stopOptionId],
        phoneGate,
        ...(blocked !== undefined ? { blocked } : {}),
        basis: `${PHONE_GATE_BASIS}${input.presentationRevision}`,
      };
    },
    async submit(target, payload, basis, key, actor) {
      // Only a phone gate's answer is ever applied from a phone. A basis without the prefix was
      // recorded before phone gates and is read-only (the surface never sends one here).
      if (!isPhoneGateBasis(basis)) throw mobileCommandRefused("not-available");
      return fromOperator(
        await commands.answer(
          {
            runId: target.runId!,
            stepRunId: target.stepRunId!,
            requestId: target.requestId!,
            optionId: payload.optionId!,
            presentationRevision: basis.slice(PHONE_GATE_BASIS.length),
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
          cancel: async (command, guard) => {
            await opts.control.cancelRun({ runId: command.runId }, actor.mutationActor, guard);
          },
        }),
      );
    },
    async status(_target, key, actor) {
      const found = await commands.status("cancel", key, authority(actor, "runs.control"));
      return found.state === "absent" ? found : fromOperator(found);
    },
  });
  return handlers;
}

/** The consequence keys, for a test that every one has a fixed sentence. */
export const MOBILE_CONSEQUENCE_KEYS = Object.keys(MOBILE_CONSEQUENCES) as MobileConsequenceKey[];
