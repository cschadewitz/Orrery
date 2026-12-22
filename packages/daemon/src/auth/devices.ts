/**
 * The device registry (#472): which phones are enrolled, and which pairings are in progress.
 *
 * It is a record of enrollments, not a second principal store. Authority is the credential
 * (credentials.ts): each enrollment names the one credential that speaks for it, and revoking
 * that credential is what ends the device's access. The registry adds what a credential does
 * not hold: the device's public key, its label and platform, its policy, and the pairing that
 * has not finished yet. Nothing here is a secret. A pairing's token and a device's token are
 * credentials, hashed in the credentials file and never written here.
 *
 * The file is `devices.json` beside the credentials file, readable by its owner alone, replaced
 * atomically and changed only under a cross-process lock, so the daemon and `orrery devices`
 * never interleave. Every change re-reads the file under that lock first. A file that cannot be
 * read or parsed fails closed: nothing pairs and nothing is listed until it is fixed, and no
 * credential gains anything from that, because the registry grants nothing.
 *
 * Push addresses live in a separate file, `device-push.json`, on purpose: a push token is an
 * address, and a file of addresses can never create or restore an enrollment. This module only
 * removes an entry from it, when a device is revoked.
 */
import { createHash, createPublicKey, timingSafeEqual, verify, type KeyObject } from "node:crypto";
import { mkdirSync, readFileSync } from "node:fs";
import { dirname } from "node:path";
import { z } from "zod";
import { withFileLock } from "@orrery/store";
import { writePrivateFile } from "./credentials.js";
import { ResourceScopeSchema } from "./principal.js";

export const DEVICES_FILE = "devices.json";
export const DEVICE_PUSH_FILE = "device-push.json";

const Id = z.string().regex(/^[A-Za-z0-9][A-Za-z0-9_-]{7,63}$/);

export const DevicePolicyRecordSchema = z.object({
  mode: z.enum(["read-only", "commands"]),
  /** Absent is `none`: artifact bodies stay on the desktop unless the owner granted more. */
  artifactBodies: z.enum(["none", "allowlisted"]).optional(),
  /** The workflows the device may start (protocol 2.124), each pinned to a reviewed revision. */
  launch: z
    .array(
      z.object({
        workflowId: z.string().min(1),
        workflowRevision: z.string().min(1),
        workflowVersion: z.string().min(1).optional(),
      }),
    )
    .optional(),
});
export type DevicePolicyRecord = z.infer<typeof DevicePolicyRecordSchema>;

/**
 * One command a device submitted (protocol 2.124), kept so that a resubmission of the same
 * `commandId` is checked against what was first signed, and so that `mobile.commandGet` answers
 * only for this enrollment. `digest` covers the kind, target, payload and presentation revision;
 * `nonce` is the one the first submission spent, which a resubmission must have signed too.
 */
export const DeviceCommandRecordSchema = z.object({
  commandId: z.string().min(1),
  kind: z.string().min(1),
  digest: z.string().min(1),
  nonce: z.string().min(1),
  presentationRevision: z.string().min(1),
  /** What the presentation rested on (an answer's #474 revision), handed back on a resubmission. */
  basis: z.string().optional(),
  target: z.record(z.string(), z.string()),
  at: z.string(),
});
export type DeviceCommandRecord = z.infer<typeof DeviceCommandRecordSchema>;
/** Commands kept per enrollment; the oldest is forgotten first. */
export const DEVICE_COMMANDS_KEPT = 200;

export const DeviceRecordSchema = z.object({
  enrollmentId: Id,
  /** The human principal the device acts as. */
  principal: z.string().min(1),
  /** The credential that speaks for this enrollment now. */
  credentialId: z.string().min(1),
  /** The device's P-256 public key: SubjectPublicKeyInfo, DER, base64. */
  deviceKey: z.string().min(1),
  /**
   * The user-presence key that signs commands (protocol 2.124): P-256 SPKI, DER, base64, set
   * only from the claim the owner confirmed. Absent: the owner cannot enable commands.
   */
  confirmKey: z.string().min(1).optional(),
  label: z.string(),
  platform: z.string(),
  appVersion: z.string(),
  scope: ResourceScopeSchema,
  policy: DevicePolicyRecordSchema,
  policyRevision: z.string().min(1),
  createdAt: z.string(),
  lastSeenAt: z.string().optional(),
  expiresAt: z.string(),
  revokedAt: z.string().optional(),
  /**
   * The renewal challenge that can be answered now (`mobile.renew`, protocol 2.122). One at a
   * time, removed by the first proof that names it, whether or not that proof holds: the same
   * rule as a pairing's delivery challenge. A daemon from before renewal drops the key.
   */
  renewal: z.object({ nonce: z.string().min(1), expiresAt: z.string() }).optional(),
  /** The commands this enrollment submitted, newest last (protocol 2.124). */
  commands: z.array(DeviceCommandRecordSchema).optional(),
});
export type DeviceRecord = z.infer<typeof DeviceRecordSchema>;

export const PairingRecordSchema = z.object({
  pairingId: Id,
  /** The enrollment this pairing becomes when it finishes. */
  enrollmentId: Id,
  /** Who began it, and so who the device will act as and who may confirm it. */
  principal: z.string().min(1),
  /** The single-use pairing credential. */
  credentialId: z.string().min(1),
  label: z.string(),
  endpoint: z.string(),
  scope: ResourceScopeSchema,
  state: z.enum(["open", "claimed", "confirmed"]),
  /** Claims that failed their proof, and confirmations with the wrong code. */
  failedClaims: z.number().int().nonnegative(),
  failedConfirms: z.number().int().nonnegative(),
  /** Delivery proofs that failed: a wrong key, a nonce already used or expired, or none issued. */
  failedDeliveries: z.number().int().nonnegative(),
  /**
   * The delivery challenge that can be answered now, once the pairing is confirmed. One at a
   * time, returned to every poll until it expires, and removed by the first proof that arrives,
   * whether or not that proof holds. A nonce is
   * not a secret: only a signature by the claimed key over it earns the credential.
   */
  delivery: z.object({ nonce: z.string().min(1), expiresAt: z.string() }).optional(),
  createdAt: z.string(),
  expiresAt: z.string(),
  /** What the claiming phone said about itself, once it has claimed. */
  device: z
    .object({
      key: z.string().min(1),
      name: z.string(),
      platform: z.string(),
      appVersion: z.string(),
      /** The confirmation key the claim registered, if any (protocol 2.124). */
      confirmKey: z.string().min(1).optional(),
    })
    .optional(),
});
export type PairingRecord = z.infer<typeof PairingRecordSchema>;

const DeviceFileSchema = z.object({
  version: z.literal(1),
  devices: z.array(DeviceRecordSchema),
  pairings: z.array(PairingRecordSchema),
});
export type DeviceFile = z.infer<typeof DeviceFileSchema>;

export class DeviceRegistryError extends Error {
  override readonly name = "DeviceRegistryError";
}

export interface DeviceRegistryOptions {
  /** The registry file. Absent keeps it in memory, for tests and embedders. */
  file?: string | undefined;
}

export class DeviceRegistry {
  private readonly file: string | undefined;
  private memory: DeviceFile = { version: 1, devices: [], pairings: [] };
  /** In-memory registries serialize their own transactions; a file's lock does it otherwise. */
  private queue: Promise<unknown> = Promise.resolve();

  constructor(opts: DeviceRegistryOptions = {}) {
    this.file = opts.file;
    // A malformed file at startup is a configuration error, not a quiet empty registry.
    if (this.file) this.load();
  }

  /** The registry as it is on disk now. Throws when the file cannot be read or parsed. */
  read(): DeviceFile {
    return structuredClone(this.load());
  }

  /**
   * Change the registry under its lock. `change` gets the file as it is now and may edit it in
   * place; what it leaves is written when it returns, and nothing is written when it throws. It
   * may await, so a credential can be issued or revoked inside the same critical section.
   */
  async transaction<T>(change: (draft: DeviceFile) => T | Promise<T>): Promise<T> {
    const run = async (): Promise<T> => {
      const draft = structuredClone(this.load());
      const result = await change(draft);
      const next = DeviceFileSchema.parse(draft);
      if (this.file) writePrivateFile(this.file, `${JSON.stringify(next, null, 2)}\n`);
      else this.memory = next;
      return result;
    };
    if (!this.file) {
      const settled = this.queue.then(run, run);
      this.queue = settled.catch(() => undefined);
      return settled;
    }
    mkdirSync(dirname(this.file), { recursive: true, mode: 0o700 });
    return withFileLock(`${this.file}.lock`, run);
  }

  private load(): DeviceFile {
    if (!this.file) return this.memory;
    let text: string;
    try {
      text = readFileSync(this.file, "utf8");
    } catch (e) {
      // No file is an empty registry: nothing has been paired yet.
      if ((e as NodeJS.ErrnoException).code === "ENOENT") return { version: 1, devices: [], pairings: [] };
      throw new DeviceRegistryError(`cannot read the device registry: ${(e as Error).message}`);
    }
    try {
      return DeviceFileSchema.parse(JSON.parse(text));
    } catch (e) {
      // The message names the problem; the file holds no secret it could repeat.
      throw new DeviceRegistryError(`the device registry is not valid: ${(e as Error).message}`);
    }
  }
}

/**
 * Delete one enrollment's push address, if the address file has one. The file belongs to the
 * push work that follows this (#475); here it is only ever shrunk. A file that cannot be parsed
 * is replaced by an empty one: losing every address is safe, keeping a revoked device's is not.
 * Returns whether an address was removed.
 */
export async function removePushAddress(file: string, enrollmentId: string): Promise<boolean> {
  mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
  return withFileLock(`${file}.lock`, async () => {
    let text: string;
    try {
      text = readFileSync(file, "utf8");
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code === "ENOENT") return false;
      throw e;
    }
    let addresses: Record<string, unknown> | undefined;
    // The file's generation high-water mark (push/addresses.ts) is kept, so a later registration
    // is still newer than this removed one.
    let generation: number | undefined;
    try {
      const parsed = z
        .object({
          version: z.literal(1),
          generation: z.number().int().nonnegative().optional(),
          addresses: z.record(z.string(), z.unknown()),
        })
        .parse(JSON.parse(text));
      addresses = parsed.addresses;
      generation = parsed.generation;
    } catch {
      addresses = undefined;
    }
    const had = addresses !== undefined && Object.hasOwn(addresses, enrollmentId);
    if (addresses !== undefined && !had) return false;
    const kept = Object.fromEntries(Object.entries(addresses ?? {}).filter(([id]) => id !== enrollmentId));
    const mark = generation === undefined ? {} : { generation };
    writePrivateFile(file, `${JSON.stringify({ version: 1, ...mark, addresses: kept }, null, 2)}\n`);
    return had;
  });
}

// ------------------------------------------------------------------ device keys

/** A device key that passed every check: its canonical SPKI DER bytes and the key itself. */
export interface DeviceKey {
  der: Buffer;
  key: KeyObject;
}

/**
 * Read a device's public key: base64 of a P-256 SubjectPublicKeyInfo in DER, in the one
 * encoding Node writes for it. Anything else (another curve, an RSA key, trailing bytes, a
 * second encoding of the same point) is refused, so one key has one byte string and the code
 * derived from those bytes means one key.
 */
export function parseDeviceKey(encoded: string): DeviceKey | undefined {
  try {
    const der = Buffer.from(encoded, "base64");
    if (der.toString("base64") !== encoded) return undefined;
    const key = createPublicKey({ key: der, format: "der", type: "spki" });
    if (key.asymmetricKeyType !== "ec" || key.asymmetricKeyDetails?.namedCurve !== "prime256v1") return undefined;
    const canonical = key.export({ format: "der", type: "spki" });
    return canonical.equals(der) ? { der, key } : undefined;
  } catch {
    return undefined;
  }
}

/** Whether `proof` (base64 DER) is the key's ECDSA P-256 SHA-256 signature over `message`. */
export function verifyDeviceSignature(key: DeviceKey, message: string, proof: string): boolean {
  try {
    const signature = Buffer.from(proof, "base64");
    if (signature.toString("base64") !== proof) return false;
    return verify("sha256", Buffer.from(message, "utf8"), { key: key.key, dsaEncoding: "der" }, signature);
  } catch {
    return false;
  }
}

/**
 * The six digits both screens show (`PAIRING_CODE_DERIVATION` in `@orrery/protocol`): SHA-256
 * over the key's DER bytes, `|` and the pairing id; the first four bytes as a big-endian
 * unsigned integer, modulo a million, padded to six digits.
 */
export function pairingCode(deviceKeyDer: Buffer, pairingId: string): string {
  const digest = createHash("sha256").update(deviceKeyDer).update("|").update(pairingId, "utf8").digest();
  return String(digest.readUInt32BE(0) % 1_000_000).padStart(6, "0");
}

/** Compare two codes without telling a caller how many digits matched. */
export function sameCode(a: string, b: string): boolean {
  const left = createHash("sha256").update(a, "utf8").digest();
  const right = createHash("sha256").update(b, "utf8").digest();
  return timingSafeEqual(left, right);
}

/** `sha256:` and the hex digest of a device key's DER bytes: how the inventory names a key. */
export function deviceKeyFingerprint(encoded: string): string {
  return `sha256:${createHash("sha256").update(Buffer.from(encoded, "base64")).digest("hex")}`;
}
