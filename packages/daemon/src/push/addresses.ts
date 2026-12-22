/**
 * The push address file, `auth/device-push.json` (#475): one address per enrollment, written by
 * `mobile.pushRegister` and `mobile.pushUnregister`, read by the attention outbox, and shrunk by
 * revocation (`removePushAddress` in auth/devices.ts) and by a provider's `unregistered` answer.
 *
 * It is kept apart from the credential store and the device registry on purpose: an address is
 * where an alert goes, never who may read. Nothing here can create, restore or widen an
 * enrollment, and the outbox sends only to an enrollment the registry and the credential store
 * both still call live. Every change runs under the same cross-process lock as
 * `removePushAddress` and re-reads the file first. An entry that does not parse is read as no
 * address; a file that does not parse is read as no addresses, and the next write replaces it.
 */
import { mkdirSync, readFileSync } from "node:fs";
import { dirname } from "node:path";
import { z } from "zod";
import { APNS_DEVICE_TOKEN, FCM_REGISTRATION_TOKEN, MobilePushEnvironmentSchema } from "@orrery/protocol";
import { withFileLock } from "@orrery/store";
import { writePrivateFile } from "../auth/credentials.js";
import type { PushAddress } from "./provider.js";

/**
 * An APNs address. One written before #1848 has no `provider`; it reads as `apns`, so an
 * existing iPhone's address keeps working with no migration.
 */
const ApnsRecordSchema = z.object({
  provider: z.literal("apns").default("apns"),
  token: z.string().regex(APNS_DEVICE_TOKEN),
  environment: MobilePushEnvironmentSchema,
  topic: z.string().min(1).max(255),
  registeredAt: z.string(),
});
/** An FCM address (#1848). An older daemon reads it as no address: its token is not hex. */
const FcmRecordSchema = z.object({
  provider: z.literal("fcm"),
  token: z.string().regex(FCM_REGISTRATION_TOKEN),
  topic: z.string().min(1).max(255),
  registeredAt: z.string(),
});
export const PushAddressRecordSchema = z.union([FcmRecordSchema, ApnsRecordSchema]);
export type PushAddressRecord = z.infer<typeof PushAddressRecordSchema>;

/** The record `register` writes for `address`: its provider named, and nothing else kept. */
function recordOf(address: PushAddress, at: Date): PushAddressRecord {
  return address.provider === "fcm"
    ? { provider: "fcm", token: address.token, topic: address.topic, registeredAt: at.toISOString() }
    : {
        provider: "apns",
        token: address.token,
        environment: address.environment,
        topic: address.topic,
        registeredAt: at.toISOString(),
      };
}

const FileSchema = z.object({ version: z.literal(1), addresses: z.record(z.string(), z.unknown()) });

export class PushAddressBook {
  constructor(readonly file: string) {}

  /** Every well-formed address, by enrollment id. */
  read(): Map<string, PushAddressRecord> {
    const out = new Map<string, PushAddressRecord>();
    for (const [id, value] of Object.entries(this.raw())) {
      const parsed = PushAddressRecordSchema.safeParse(value);
      if (parsed.success) out.set(id, parsed.data);
    }
    return out;
  }

  /**
   * Store `address` for `enrollmentId`, replacing any before it. `check` runs inside the lock,
   * after the file is re-read and before it is written, and refuses by throwing: a revocation
   * that lands first is seen, and one that lands after waits for this lock and deletes the entry.
   */
  async register(enrollmentId: string, address: PushAddress, at: Date, check: () => void): Promise<void> {
    await this.change((addresses) => {
      check();
      addresses[enrollmentId] = PushAddressRecordSchema.parse(recordOf(address, at));
    });
  }

  /** Remove `enrollmentId`'s address. Returns whether there was one. */
  async unregister(enrollmentId: string, check: () => void = () => undefined): Promise<boolean> {
    return this.change((addresses) => {
      check();
      const had = Object.hasOwn(addresses, enrollmentId);
      delete addresses[enrollmentId];
      return had;
    });
  }

  /**
   * Remove `enrollmentId`'s address only if it is still `token`: a provider's `unregistered`
   * answer is about the address it was sent to, never one registered since.
   */
  async removeIfToken(enrollmentId: string, token: string): Promise<boolean> {
    return this.change((addresses) => {
      const current = PushAddressRecordSchema.safeParse(addresses[enrollmentId]);
      if (!current.success || current.data.token !== token) return false;
      delete addresses[enrollmentId];
      return true;
    });
  }

  private raw(): Record<string, unknown> {
    let text: string;
    try {
      text = readFileSync(this.file, "utf8");
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code === "ENOENT") return {};
      throw e;
    }
    try {
      return FileSchema.parse(JSON.parse(text)).addresses;
    } catch {
      return {};
    }
  }

  private async change<T>(edit: (addresses: Record<string, unknown>) => T): Promise<T> {
    mkdirSync(dirname(this.file), { recursive: true, mode: 0o700 });
    return withFileLock(`${this.file}.lock`, async () => {
      const addresses = { ...this.raw() };
      const result = edit(addresses);
      writePrivateFile(this.file, `${JSON.stringify({ version: 1, addresses }, null, 2)}\n`);
      return result;
    });
  }
}
