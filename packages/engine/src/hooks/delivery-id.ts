/**
 * Hooks (#1937, experimental flag `hooks`; docs/hooks.md "Durability, concurrency and limits"): a
 * delivery's id. It is a function of the hook's reference and where the event sits in its log,
 * so the same event reaching the same hook has the same id however often it is seen: live, read
 * back after a full queue, replayed after a restart. That is what makes opening a delivery in
 * the journal idempotent and a redelivery carry the id of the first delivery.
 *
 * `hd_` and 26 Crockford base32 digits: the first 130 bits of SHA-256 over the canonical JSON of
 * the reference and the cursor. A daemon record's cursor key is the daemon process's boot id,
 * since those records are numbered afresh by each process.
 */
import { createHash } from "node:crypto";
import { canonicalHookJson } from "@orrery/core";
import type { HookJournalCursor } from "@orrery/store";

const CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/** The stable id of `hookRef`'s delivery of the event at `cursor`. */
export function hookDeliveryId(hookRef: string, cursor: HookJournalCursor): string {
  const digest = createHash("sha256")
    .update(
      canonicalHookJson({
        version: 1,
        ref: hookRef,
        cursor: { source: cursor.source, key: cursor.key, seq: cursor.seq, index: cursor.index },
      }),
      "utf8",
    )
    .digest();
  let bits = 0;
  let value = 0;
  let out = "";
  for (const byte of digest) {
    value = (value << 8) | byte;
    bits += 8;
    while (bits >= 5 && out.length < 26) {
      out += CROCKFORD[(value >>> (bits - 5)) & 31];
      bits -= 5;
    }
    value &= (1 << bits) - 1;
    if (out.length === 26) break;
  }
  return `hd_${out}`;
}
