/**
 * Device pairing, inventory and revocation (#472, protocol 2.120; experimental flag
 * `mobile-companion`): the daemon's side of `devices.*` (`@orrery/protocol` devices.ts has the
 * flow as a client sees it).
 *
 * It joins two files and keeps them in step: the credential store, which is the authority, and
 * the device registry, which is the record (auth/devices.ts). Every operation runs inside one
 * registry transaction, so a claim, a confirmation and a delivery are each decided against the
 * file as it is under the lock, and two callers can never both win. Credentials are issued and
 * revoked inside that transaction; the registry lock is always taken first.
 *
 * What cannot be done in one atomic step across two files is made safe by sweeping, at the start
 * of every transaction:
 *
 * - a pairing past its expiry is removed and its credential revoked;
 * - a device whose credential was revoked some other way (`orrery auth revoke`) is marked
 *   revoked, and its push address deleted;
 * - a live device credential that no enrollment and no pairing names is revoked. That is what a
 *   crash between issuing a credential and recording it leaves, and what rotating a device
 *   credential by hand leaves. It fails closed: the phone pairs again.
 *
 * A device credential is delivered only against possession of the confirmed device key. A
 * confirmed pairing's status is a challenge: a nonce made here, stored with the pairing, good for
 * one answer and a minute. Polls made while it is live get the same one, so a second poll does
 * not undo a proof the device is preparing. The credential is issued by the one call whose `proof` is that key's
 * signature over the nonce, the pairing, the enrollment and the workspace as this registry
 * records them. The pairing token and pairing id alone yield nothing.
 *
 * A device credential is renewed the same way (`mobile.renew`, protocol 2.122): a challenge
 * stored with the enrollment, good for one answer and a minute and returned again to every
 * challenge-only call while it is live, and a new credential only for
 * the enrolled key's signature over it. The old credential is rotated away inside the
 * transaction, so the bearer token alone, copied off the phone, can never renew itself.
 *
 * A caller's authority is rechecked inside the transaction, after the lock is held, the way the
 * configuration methods recheck theirs: a credential revoked while the call waited changes
 * nothing. The owner's methods take the verified principal from the guard, never from params.
 */
import { randomBytes } from "node:crypto";
import { OrreryError } from "@orrery/core";
import {
  DEVICE_CREDENTIAL_TTL_DAYS,
  MOBILE_RENEW_NONCE_TTL_SECONDS,
  PAIRING_MAX_FAILED_ATTEMPTS,
  PAIRING_MAX_OPEN,
  PAIRING_DELIVERY_NONCE_TTL_SECONDS,
  PAIRING_MAX_TTL_SECONDS,
  mobileRenewProofMessage,
  pairingDeliveryProofMessage,
  pairingProofMessage,
  type DevicePushHealth,
  type DeviceView,
  type DevicesListResult,
  type DevicesPairBeginParams,
  type DevicesPairBeginResult,
  type DevicesPairClaimParams,
  type DevicesPairClaimResult,
  type DevicesPairConfirmParams,
  type DevicesPairConfirmResult,
  type DevicesPairStatusParams,
  type DevicesPairStatusResult,
  type DevicesRenameParams,
  type DevicesRenameResult,
  type DevicesRevokeParams,
  type DevicesRevokeResult,
  type DevicesSetPolicyParams,
  type DevicesSetPolicyResult,
  type DevicesSetModeParams,
  type DevicesSetModeResult,
  type MobileRenewParams,
  type MobileRenewResult,
  type PairingView,
} from "@orrery/protocol";
import type { AuditSink } from "./auth/audit.js";
import type { CredentialStore } from "./auth/credentials.js";
import { authForbidden } from "./auth/errors.js";
import {
  deviceKeyFingerprint,
  pairingCode,
  parseDeviceKey,
  removePushAddress,
  sameCode,
  verifyDeviceSignature,
  type DeviceFile,
  type DeviceRecord,
  type DeviceRegistry,
  type PairingRecord,
} from "./auth/devices.js";

/** The verified caller of an owner method, and a recheck of its authority as it is now. */
export interface DeviceAdminAuthority {
  principalId: string;
  credentialId?: string | undefined;
  /** Throws unless the caller still holds `devices.manage` under the same credential. */
  recheck(): void;
}

/** The verified pairing credential behind a phone's call. */
export interface DevicePairingAuthority {
  credentialId: string;
  /** Throws unless that credential is still live and still holds `mobile.pair`. */
  recheck(): void;
}

/** The verified device credential behind a renewal, and the enrollment it is bound to. */
export interface DeviceRenewAuthority {
  credentialId: string;
  enrollmentId: string;
  /** Throws unless that credential is still live, still this enrollment's and holds `mobile.read`. */
  recheck(): void;
}

export interface DevicesModelOptions {
  registry: DeviceRegistry;
  credentials: CredentialStore;
  /**
   * The workspace a pairing payload names and a claim must name back. Absent for a caller that
   * only lists and revokes (`orrery devices`): the pairing methods then refuse.
   */
  workspaceId?: string | undefined;
  /** The push address file; an enrollment's entry is deleted when it is revoked. */
  pushFile?: string | undefined;
  audit?: AuditSink | undefined;
  now?: (() => Date) | undefined;
  /**
   * Whether this daemon serves the mobile command surface (protocol 2.124). Without it the
   * `commands` policy is refused, so it is never stored by a daemon that would not honour it.
   */
  commands?: boolean | undefined;
  /**
   * Push health per enrollment (#475): whether an address is registered, the last send the
   * provider accepted and the class of its last error. Read for `devices.list` only.
   */
  pushHealth?: (() => ReadonlyMap<string, DevicePushHealth>) | undefined;
}

/** A refusal decided inside a transaction: thrown only after what it changed is written. */
interface Refusal {
  refused: Error;
}

const pairingError = (reason: string, message: string): OrreryError =>
  new OrreryError("DEVICE_PAIRING", message, { reason });
/** What a phone is told, whatever went wrong: the reason is the audit log's. */
const refusedToPhone = (): OrreryError => pairingError("refused", "the pairing was refused; begin a new one");
const deviceNotFound = (enrollmentId: string): OrreryError =>
  new OrreryError("DEVICE_NOT_FOUND", `no device or pairing ${enrollmentId}`, { enrollmentId });

/** Sixteen base64url characters starting with a letter or digit: typed as a CLI argument. */
function newId(): string {
  for (;;) {
    const id = randomBytes(12).toString("base64url");
    if (/^[A-Za-z0-9]/.test(id)) return id;
  }
}

export class DevicesModel {
  private readonly registry: DeviceRegistry;
  private readonly credentials: CredentialStore;
  private readonly workspace: string | undefined;
  private readonly pushFile: string | undefined;
  private readonly audit: AuditSink | undefined;
  private readonly now: () => Date;
  private readonly commands: boolean;
  private readonly pushHealth: (() => ReadonlyMap<string, DevicePushHealth>) | undefined;

  constructor(opts: DevicesModelOptions) {
    this.commands = opts.commands === true;
    this.pushHealth = opts.pushHealth;
    this.registry = opts.registry;
    this.credentials = opts.credentials;
    this.workspace = opts.workspaceId;
    this.pushFile = opts.pushFile;
    this.audit = opts.audit;
    this.now = opts.now ?? (() => new Date());
  }

  private get workspaceId(): string {
    if (!this.workspace) throw new OrreryError("NOT_SUPPORTED", "pairing needs a daemon that knows its workspace");
    return this.workspace;
  }

  // ---------------------------------------------------------------- the owner's

  async pairBegin(params: DevicesPairBeginParams, actor: DeviceAdminAuthority): Promise<DevicesPairBeginResult> {
    const workspaceId = this.workspaceId;
    return this.registry.transaction(async (draft) => {
      actor.recheck();
      await this.sweep(draft);
      if (draft.pairings.length >= PAIRING_MAX_OPEN)
        throw pairingError("limit", `${PAIRING_MAX_OPEN} pairings are already open; finish or revoke one first`);
      const pairingId = newId();
      const enrollmentId = newId();
      const createdAt = this.now();
      const expiresAt = new Date(createdAt.getTime() + (params.ttlSeconds ?? PAIRING_MAX_TTL_SECONDS) * 1000);
      const scope = params.scope ?? { workflows: "*" as const, runs: "all" as const };
      const issued = await this.credentials.issue({
        principal: actor.principalId,
        label: `pairing: ${params.label}`,
        scope,
        device: { enrollmentId, audience: "mobile" },
        mobilePermissions: ["mobile.pair"],
        expiresAt,
      });
      draft.pairings.push({
        pairingId,
        enrollmentId,
        principal: actor.principalId,
        credentialId: issued.credential.id,
        label: params.label,
        endpoint: params.endpoint,
        scope,
        state: "open",
        failedClaims: 0,
        failedConfirms: 0,
        failedDeliveries: 0,
        createdAt: createdAt.toISOString(),
        expiresAt: expiresAt.toISOString(),
      });
      return {
        pairingId,
        enrollmentId,
        payload: {
          v: 1 as const,
          endpoint: params.endpoint,
          workspaceId,
          pairingId,
          pairingToken: issued.token,
          expiresAt: expiresAt.toISOString(),
        },
        expiresAt: expiresAt.toISOString(),
      };
    });
  }

  async pairConfirm(params: DevicesPairConfirmParams, actor: DeviceAdminAuthority): Promise<DevicesPairConfirmResult> {
    const outcome = await this.registry.transaction(async (draft): Promise<DevicesPairConfirmResult | Refusal> => {
      actor.recheck();
      await this.sweep(draft);
      const pairing = draft.pairings.find((p) => p.pairingId === params.pairingId);
      // Only the principal that began a pairing confirms it: the device will act as that principal.
      if (!pairing || pairing.principal !== actor.principalId)
        throw pairingError("not-found", "no such pairing; it may have expired or been voided");
      if (pairing.state !== "claimed" || !pairing.device)
        throw pairingError("not-claimed", "that pairing is not waiting for a confirmation");
      const key = parseDeviceKey(pairing.device.key);
      if (!key || !sameCode(pairingCode(key.der, pairing.pairingId), params.code)) {
        pairing.failedConfirms += 1;
        if (pairing.failedConfirms >= PAIRING_MAX_FAILED_ATTEMPTS) await this.void(draft, pairing, "confirm-attempts");
        return { refused: pairingError("code", "that is not the code for this pairing") };
      }
      pairing.state = "confirmed";
      return { pairingId: pairing.pairingId, enrollmentId: pairing.enrollmentId, state: "confirmed" as const };
    });
    if ("refused" in outcome) throw outcome.refused;
    return outcome;
  }

  async list(actor: DeviceAdminAuthority): Promise<DevicesListResult> {
    return this.registry.transaction(async (draft) => {
      actor.recheck();
      await this.sweep(draft);
      const push = this.readPushHealth();
      return {
        devices: [...draft.devices]
          .sort((a, b) => b.createdAt.localeCompare(a.createdAt) || a.enrollmentId.localeCompare(b.enrollmentId))
          .map((device) => this.deviceView(device, push)),
        pairings: draft.pairings.map((pairing) => pairingView(pairing)),
        asOf: this.now().toISOString(),
      };
    });
  }

  async rename(params: DevicesRenameParams, actor: DeviceAdminAuthority): Promise<DevicesRenameResult> {
    return this.registry.transaction(async (draft) => {
      actor.recheck();
      await this.sweep(draft);
      const device = draft.devices.find((d) => d.enrollmentId === params.enrollmentId);
      if (!device) throw deviceNotFound(params.enrollmentId);
      device.label = params.label;
      return { device: this.deviceView(device) };
    });
  }

  async setPolicy(params: DevicesSetPolicyParams, actor: DeviceAdminAuthority): Promise<DevicesSetPolicyResult> {
    // Refused rather than stored by a daemon that does not serve commands: a recorded
    // `commands` would start to mean something the day it does, without the owner being asked.
    if (params.policy.mode !== "read-only" && !this.commands)
      throw new OrreryError("NOT_SUPPORTED", "this daemon serves no mobile commands; the policy stays read-only");
    // No daemon serves `launch` yet (#476): a pinned list is refused, not stored for later.
    if (params.policy.launch?.length)
      throw new OrreryError("NOT_SUPPORTED", "a phone cannot start runs; list no workflows to launch", {
        reason: "launch-not-available",
      });
    let credentialId: string | undefined;
    const result = await this.registry.transaction(async (draft) => {
      actor.recheck();
      await this.sweep(draft);
      const device = draft.devices.find((d) => d.enrollmentId === params.enrollmentId);
      if (!device || device.revokedAt) throw deviceNotFound(params.enrollmentId);
      // Commands are confirmed with the user-presence key, so a device without one keeps reading.
      if (params.policy.mode === "commands" && !device.confirmKey)
        throw new OrreryError(
          "NOT_SUPPORTED",
          "this device registered no confirmation key; pair it again to enable commands",
          { reason: "no-confirm-key", enrollmentId: device.enrollmentId },
        );
      device.policy = {
        mode: params.policy.mode,
        // The whole policy is replaced: a call that does not name `artifactBodies` withdraws it.
        // `setMode` is the call that changes the mode alone.
        artifactBodies: params.policy.artifactBodies ?? "none",
      };
      // Every change is a new revision: presentations, cursors and packets made under the old
      // policy no longer match, so nothing prepared before it can be submitted after it.
      device.policyRevision = newId();
      credentialId = device.credentialId;
      return { device: this.deviceView(device) };
    });
    // The device credential's own command grant follows the policy, written after it: a device
    // acts only while both say `commands`, so a failure between the two writes refuses commands
    // (the owner sets the policy again), and `read-only` refuses from its own write on.
    await this.credentials.setDeviceCommandGrant(credentialId!, params.policy.mode === "commands");
    return result;
  }

  /**
   * Set an enrollment's mode alone (`devices.setMode`, protocol 2.171). The artifact-body grant is
   * the one stored now, read in the same registry transaction that sets the mode, never one a
   * caller listed earlier: a stale list in another client can neither restore a grant the owner
   * withdrew nor widen one. Every other check is `setPolicy`'s.
   */
  async setMode(params: DevicesSetModeParams, actor: DeviceAdminAuthority): Promise<DevicesSetModeResult> {
    if (params.mode !== "read-only" && !this.commands)
      throw new OrreryError("NOT_SUPPORTED", "this daemon serves no mobile commands; the policy stays read-only");
    let credentialId: string | undefined;
    const result = await this.registry.transaction(async (draft) => {
      actor.recheck();
      await this.sweep(draft);
      const device = draft.devices.find((d) => d.enrollmentId === params.enrollmentId);
      if (!device || device.revokedAt) throw deviceNotFound(params.enrollmentId);
      if (params.mode === "commands" && !device.confirmKey)
        throw new OrreryError(
          "NOT_SUPPORTED",
          "this device registered no confirmation key; pair it again to enable commands",
          { reason: "no-confirm-key", enrollmentId: device.enrollmentId },
        );
      device.policy = { mode: params.mode, artifactBodies: device.policy.artifactBodies ?? "none" };
      device.policyRevision = newId();
      credentialId = device.credentialId;
      return { device: this.deviceView(device) };
    });
    // As in `setPolicy`: the credential's command grant follows the registry, written after it.
    await this.credentials.setDeviceCommandGrant(credentialId!, params.mode === "commands");
    return result;
  }

  /**
   * Revoke an enrollment: mark it, revoke its credential (its open sockets close on their next
   * check, socket.ts) and delete its push address. The id of a pairing that has not finished
   * voids that pairing instead.
   */
  async revoke(params: DevicesRevokeParams, actor: DeviceAdminAuthority): Promise<DevicesRevokeResult> {
    const result = await this.registry.transaction(async (draft): Promise<DevicesRevokeResult> => {
      actor.recheck();
      await this.sweep(draft);
      const pairing = draft.pairings.find((p) => p.enrollmentId === params.enrollmentId);
      if (pairing) {
        await this.void(draft, pairing, "revoked", actor);
        return { enrollmentId: params.enrollmentId, kind: "pairing", revoked: true };
      }
      const device = draft.devices.find((d) => d.enrollmentId === params.enrollmentId);
      if (!device) throw deviceNotFound(params.enrollmentId);
      if (device.revokedAt) return { enrollmentId: params.enrollmentId, kind: "device", revoked: false };
      // The credential first: if the registry write then fails, the next sweep marks the device.
      await this.credentials.revoke(device.credentialId);
      device.revokedAt = this.now().toISOString();
      return { enrollmentId: params.enrollmentId, kind: "device", revoked: true };
    });
    // Also when it was already marked: an address must never outlive its enrollment.
    if (result.kind === "device" && this.pushFile) await removePushAddress(this.pushFile, params.enrollmentId);
    return result;
  }

  // ---------------------------------------------------------------- the phone's

  async pairClaim(params: DevicesPairClaimParams, phone: DevicePairingAuthority): Promise<DevicesPairClaimResult> {
    const workspaceId = this.workspaceId;
    const outcome = await this.registry.transaction(async (draft): Promise<DevicesPairClaimResult | Refusal> => {
      phone.recheck();
      await this.sweep(draft);
      // The pairing is the one the caller's credential belongs to, never one it merely names.
      const pairing = draft.pairings.find((p) => p.credentialId === phone.credentialId);
      if (!pairing) {
        await this.credentials.revoke(phone.credentialId);
        return { refused: refusedToPhone() };
      }
      const refuseAndVoid = async (reason: string): Promise<Refusal> => {
        await this.void(draft, pairing, reason);
        return { refused: refusedToPhone() };
      };
      if (params.pairingId !== pairing.pairingId) return refuseAndVoid("claim-other-pairing");
      if (Date.parse(pairing.expiresAt) <= this.now().getTime()) return refuseAndVoid("claim-expired");
      if (params.workspaceId !== workspaceId) return refuseAndVoid("claim-wrong-workspace");
      // A second claim, whoever makes it, means two parties hold the token: neither is trusted.
      if (pairing.state !== "open") return refuseAndVoid("claim-reused");
      const key = parseDeviceKey(params.deviceKey);
      // A confirmation key must be a P-256 key of its own: one key cannot be both the bearer's
      // proof of possession and the person's confirmation.
      const confirm = params.confirmKey === undefined ? undefined : parseDeviceKey(params.confirmKey);
      const message = pairingProofMessage({
        pairingId: pairing.pairingId,
        workspaceId,
        endpoint: pairing.endpoint,
        ...(params.confirmKey !== undefined ? { confirmKey: params.confirmKey } : {}),
      });
      if (
        !key ||
        (params.confirmKey !== undefined && (!confirm || params.confirmKey === params.deviceKey)) ||
        !verifyDeviceSignature(key, message, params.proof)
      ) {
        pairing.failedClaims += 1;
        if (pairing.failedClaims >= PAIRING_MAX_FAILED_ATTEMPTS) return refuseAndVoid("claim-attempts");
        this.record("devices.pairClaim", pairing, "failed", "claim-proof");
        return { refused: refusedToPhone() };
      }
      pairing.state = "claimed";
      pairing.device = {
        key: params.deviceKey,
        name: params.deviceName,
        platform: params.platform,
        appVersion: params.appVersion,
        ...(params.confirmKey !== undefined ? { confirmKey: params.confirmKey } : {}),
      };
      return { pairingId: pairing.pairingId, state: "claimed" as const, expiresAt: pairing.expiresAt };
    });
    if ("refused" in outcome) throw outcome.refused;
    return outcome;
  }

  async pairStatus(params: DevicesPairStatusParams, phone: DevicePairingAuthority): Promise<DevicesPairStatusResult> {
    const workspaceId = this.workspaceId;
    const outcome = await this.registry.transaction(async (draft): Promise<DevicesPairStatusResult | Refusal> => {
      phone.recheck();
      await this.sweep(draft);
      const pairing = draft.pairings.find((p) => p.credentialId === phone.credentialId);
      if (!pairing) {
        await this.credentials.revoke(phone.credentialId);
        return { refused: refusedToPhone() };
      }
      if (params.pairingId !== pairing.pairingId) {
        await this.void(draft, pairing, "status-other-pairing");
        return { refused: refusedToPhone() };
      }
      // A proof that does not earn the credential: counted, and the third voids the pairing. The
      // challenge it named, if any, is already spent.
      const refuseProof = async (reason: string): Promise<Refusal> => {
        pairing.failedDeliveries += 1;
        if (pairing.failedDeliveries >= PAIRING_MAX_FAILED_ATTEMPTS)
          await this.void(draft, pairing, "delivery-attempts");
        else this.record("devices.pairStatus", pairing, "failed", reason);
        return { refused: refusedToPhone() };
      };
      if (pairing.state !== "confirmed" || !pairing.device) {
        // No challenge exists before the owner confirms, so a proof here answers nothing.
        if (params.proof !== undefined) return refuseProof("delivery-not-confirmed");
        return {
          pairingId: pairing.pairingId,
          state: pairing.state as "open" | "claimed",
          expiresAt: pairing.expiresAt,
        };
      }
      const at = this.now().getTime();
      if (params.proof === undefined) {
        // A poll. The pairing token alone is never enough for the credential: the answer is the
        // challenge for the confirmed key. While one is live, every poll gets that same one, with
        // its first expiry, so overlapping polls do not end a nonce the device is signing. A new
        // one is made only when none is live: none yet, the last one expired, or a proof spent it.
        const live = pairing.delivery && Date.parse(pairing.delivery.expiresAt) > at ? pairing.delivery : undefined;
        const challenge = live ?? {
          nonce: randomBytes(32).toString("base64url"),
          expiresAt: new Date(
            Math.min(at + PAIRING_DELIVERY_NONCE_TTL_SECONDS * 1000, Date.parse(pairing.expiresAt)),
          ).toISOString(),
        };
        pairing.delivery = challenge;
        return {
          pairingId: pairing.pairingId,
          state: "confirmed" as const,
          enrollmentId: pairing.enrollmentId,
          challenge,
          expiresAt: pairing.expiresAt,
        };
      }
      // A proof spends the challenge whether or not it holds: a nonce is answered once. So a
      // failed proof rotates the nonce (the next poll makes a new one) and is still counted.
      const challenge = pairing.delivery;
      delete pairing.delivery;
      if (!challenge) return refuseProof("delivery-no-challenge");
      if (Date.parse(challenge.expiresAt) <= at) return refuseProof("delivery-challenge-expired");
      // The message is built from this pairing's own record, never from what the caller names, so
      // a signature over another pairing, enrollment or workspace does not verify.
      const key = parseDeviceKey(pairing.device.key);
      const message = pairingDeliveryProofMessage({
        pairingId: pairing.pairingId,
        enrollmentId: pairing.enrollmentId,
        workspaceId,
        nonce: challenge.nonce,
      });
      if (!key || !verifyDeviceSignature(key, message, params.proof)) return refuseProof("delivery-proof");

      // Proven: the caller holds the key the owner confirmed. Issue the device credential now,
      // record the enrollment, and end the pairing. All inside this transaction, so the
      // credential is delivered by exactly one call.
      const createdAt = this.now();
      const expiresAt = new Date(createdAt.getTime() + DEVICE_CREDENTIAL_TTL_DAYS * 24 * 60 * 60 * 1000);
      const issued = await this.credentials.issue({
        principal: pairing.principal,
        label: `device: ${pairing.label}`,
        scope: pairing.scope,
        device: { enrollmentId: pairing.enrollmentId, audience: "mobile" },
        mobilePermissions: ["mobile.read"],
        expiresAt,
      });
      const device: DeviceRecord = {
        enrollmentId: pairing.enrollmentId,
        principal: pairing.principal,
        credentialId: issued.credential.id,
        deviceKey: pairing.device.key,
        ...(pairing.device.confirmKey ? { confirmKey: pairing.device.confirmKey } : {}),
        label: pairing.label,
        platform: pairing.device.platform,
        appVersion: pairing.device.appVersion,
        scope: pairing.scope,
        // Bodies stay on the desktop until the owner grants them with `devices.setPolicy`.
        policy: { mode: "read-only", artifactBodies: "none" },
        policyRevision: newId(),
        createdAt: createdAt.toISOString(),
        lastSeenAt: createdAt.toISOString(),
        expiresAt: expiresAt.toISOString(),
      };
      draft.devices.push(device);
      draft.pairings = draft.pairings.filter((p) => p !== pairing);
      await this.credentials.revoke(pairing.credentialId);
      this.record("devices.pairStatus", pairing, "succeeded", "credential-delivered");
      return {
        pairingId: pairing.pairingId,
        state: "paired" as const,
        credential: {
          token: issued.token,
          credentialId: issued.credential.id,
          enrollmentId: device.enrollmentId,
          workspaceId,
          principalId: device.principal,
          policyRevision: device.policyRevision,
          expiresAt: device.expiresAt,
        },
      };
    });
    if ("refused" in outcome) throw outcome.refused;
    return outcome;
  }

  /**
   * Renew a device credential (`mobile.renew`). Without a proof the answer is a challenge. With
   * one, the challenge is spent, and only the enrolled key's signature over it rotates the
   * credential: a new secret, 30 days from now, for the same principal, scope and grants. The
   * old credential is revoked by the same step, so every socket it opened closes.
   *
   * A refusal says `AUTH_FORBIDDEN` and nothing more; the reason is the audit log's. It does not
   * revoke the enrollment: whoever holds a copied token must not be able to end the phone's
   * access by failing on purpose. How often a device may try is the facade's rate limit.
   */
  async renew(params: MobileRenewParams, phone: DeviceRenewAuthority): Promise<MobileRenewResult> {
    const workspaceId = this.workspaceId;
    const outcome = await this.registry.transaction(async (draft): Promise<MobileRenewResult | Refusal> => {
      phone.recheck();
      await this.sweep(draft);
      // The enrollment is the one the caller's credential is bound to and speaks for now.
      const device = draft.devices.find((d) => d.enrollmentId === phone.enrollmentId);
      if (!device || device.revokedAt || device.credentialId !== phone.credentialId) throw authForbidden();
      const at = this.now();
      if (Date.parse(device.expiresAt) <= at.getTime()) throw authForbidden();
      const refuse = (reason: string): Refusal => {
        this.recordDevice("mobile.renew", device, "failed", reason);
        return { refused: authForbidden() };
      };
      if (params.proof === undefined) {
        // The bearer token earns a challenge and nothing else. As with a pairing's delivery
        // challenge, while one is live every challenge-only call gets that same one, with its first
        // expiry, so an overlapping call does not end a nonce the device is signing. A new one is
        // made only when none is live: none yet, the last one expired, or a proof spent it.
        const live = device.renewal && Date.parse(device.renewal.expiresAt) > at.getTime() ? device.renewal : undefined;
        const challenge = live ?? {
          nonce: randomBytes(32).toString("base64url"),
          expiresAt: new Date(
            Math.min(at.getTime() + MOBILE_RENEW_NONCE_TTL_SECONDS * 1000, Date.parse(device.expiresAt)),
          ).toISOString(),
        };
        device.renewal = challenge;
        return {
          state: "challenge" as const,
          enrollmentId: device.enrollmentId,
          credentialId: device.credentialId,
          challenge,
        };
      }
      // A proof spends the challenge whether or not it holds: a nonce is answered once.
      const challenge = device.renewal;
      delete device.renewal;
      if (!challenge) return refuse("renew-no-challenge");
      if (Date.parse(challenge.expiresAt) <= at.getTime()) return refuse("renew-challenge-expired");
      // Built from the registry's own record, never from what the caller names.
      const key = parseDeviceKey(device.deviceKey);
      const message = mobileRenewProofMessage({
        enrollmentId: device.enrollmentId,
        workspaceId,
        credentialId: device.credentialId,
        nonce: challenge.nonce,
      });
      if (!key || !verifyDeviceSignature(key, message, params.proof)) return refuse("renew-proof");

      // Proven: the caller holds the enrolled key. Rotate, and name the new credential here in
      // the same transaction. A crash between the two leaves what the sweep fails closed on.
      const expiresAt = new Date(at.getTime() + DEVICE_CREDENTIAL_TTL_DAYS * 24 * 60 * 60 * 1000);
      const issued = await this.credentials.rotate(device.credentialId, { expiresAt });
      device.credentialId = issued.credential.id;
      device.expiresAt = expiresAt.toISOString();
      device.lastSeenAt = at.toISOString();
      this.recordDevice("mobile.renew", device, "succeeded", "credential-renewed");
      return {
        state: "renewed" as const,
        credential: {
          token: issued.token,
          credentialId: issued.credential.id,
          enrollmentId: device.enrollmentId,
          workspaceId,
          principalId: device.principal,
          policyRevision: device.policyRevision,
          expiresAt: device.expiresAt,
        },
      };
    });
    if ("refused" in outcome) throw outcome.refused;
    return outcome;
  }

  // -------------------------------------------------------------------- inside

  /** Remove a pairing for good and revoke its credential. */
  private async void(
    draft: DeviceFile,
    pairing: PairingRecord,
    reason: string,
    actor?: DeviceAdminAuthority,
  ): Promise<void> {
    draft.pairings = draft.pairings.filter((p) => p !== pairing);
    await this.credentials.revoke(pairing.credentialId);
    this.record("devices.pairVoid", pairing, "succeeded", reason, actor);
  }

  /** Bring the registry and the credential store back in step (see the file header). */
  private async sweep(draft: DeviceFile): Promise<void> {
    const now = this.now().getTime();
    for (const pairing of draft.pairings.filter((p) => Date.parse(p.expiresAt) <= now))
      await this.void(draft, pairing, "expired");
    const credentials = this.credentials.list();
    const live = new Set(credentials.filter((c) => !c.revokedAt).map((c) => c.id));
    // A pairing whose credential is gone can never be claimed or polled.
    for (const pairing of draft.pairings.filter((p) => !live.has(p.credentialId)))
      await this.void(draft, pairing, "credential-revoked");
    for (const device of draft.devices) {
      if (device.revokedAt || live.has(device.credentialId)) continue;
      device.revokedAt = credentials.find((c) => c.id === device.credentialId)?.revokedAt ?? this.now().toISOString();
      if (this.pushFile) await removePushAddress(this.pushFile, device.enrollmentId);
    }
    const named = new Set([
      ...draft.devices.filter((d) => !d.revokedAt).map((d) => d.credentialId),
      ...draft.pairings.map((p) => p.credentialId),
    ]);
    for (const credential of credentials)
      if (credential.device && !credential.revokedAt && !named.has(credential.id))
        await this.credentials.revoke(credential.id);
  }

  /** Push health, or none when it cannot be read: the inventory never fails over it. */
  private readPushHealth(): ReadonlyMap<string, DevicePushHealth> | undefined {
    if (!this.pushHealth) return undefined;
    try {
      return this.pushHealth();
    } catch {
      return undefined;
    }
  }

  private deviceView(device: DeviceRecord, push?: ReadonlyMap<string, DevicePushHealth>): DeviceView {
    const state = device.revokedAt
      ? "revoked"
      : Date.parse(device.expiresAt) <= this.now().getTime()
        ? "expired"
        : "active";
    return {
      enrollmentId: device.enrollmentId,
      principal: device.principal,
      credentialId: device.credentialId,
      label: device.label,
      platform: device.platform,
      appVersion: device.appVersion,
      deviceKeyFingerprint: deviceKeyFingerprint(device.deviceKey),
      ...(device.confirmKey ? { confirmKeyFingerprint: deviceKeyFingerprint(device.confirmKey) } : {}),
      scope: { workflows: device.scope.workflows, runs: device.scope.runs },
      policy: {
        mode: device.policy.mode,
        artifactBodies: device.policy.artifactBodies ?? "none",
        ...(device.policy.launch ? { launch: device.policy.launch.map((entry) => ({ ...entry })) } : {}),
      },
      policyRevision: device.policyRevision,
      state,
      createdAt: device.createdAt,
      ...(device.lastSeenAt ? { lastSeenAt: device.lastSeenAt } : {}),
      expiresAt: device.expiresAt,
      ...(device.revokedAt ? { revokedAt: device.revokedAt } : {}),
      ...(push ? { push: push.get(device.enrollmentId) ?? { registered: false } } : {}),
    };
  }

  /** What the guard does not record: a pairing's end, and the one delivery of a credential. */
  private record(
    operation: string,
    pairing: PairingRecord,
    outcome: "succeeded" | "failed",
    reason: string,
    actor?: DeviceAdminAuthority,
  ): void {
    this.audit?.record({
      at: this.now().toISOString(),
      event: "operation",
      transport: "engine",
      actor: {
        principal: actor?.principalId ?? pairing.principal,
        kind: "credential",
        credential: actor?.credentialId ?? pairing.credentialId,
      },
      operation,
      target: { pairingId: pairing.pairingId, enrollmentId: pairing.enrollmentId },
      outcome,
      reason,
    });
  }

  /** A renewal's outcome and its reason, which the phone is never told. */
  private recordDevice(operation: string, device: DeviceRecord, outcome: "succeeded" | "failed", reason: string): void {
    this.audit?.record({
      at: this.now().toISOString(),
      event: "operation",
      transport: "engine",
      actor: { principal: device.principal, kind: "credential", credential: device.credentialId },
      operation,
      target: { enrollmentId: device.enrollmentId },
      outcome,
      reason,
    });
  }
}

function pairingView(pairing: PairingRecord): PairingView {
  const key = pairing.device ? parseDeviceKey(pairing.device.key) : undefined;
  return {
    pairingId: pairing.pairingId,
    enrollmentId: pairing.enrollmentId,
    label: pairing.label,
    state: pairing.state,
    createdAt: pairing.createdAt,
    expiresAt: pairing.expiresAt,
    ...(pairing.device && key
      ? {
          device: {
            name: pairing.device.name,
            platform: pairing.device.platform,
            appVersion: pairing.device.appVersion,
            deviceKeyFingerprint: deviceKeyFingerprint(pairing.device.key),
            code: pairingCode(key.der, pairing.pairingId),
          },
        }
      : {}),
  };
}
