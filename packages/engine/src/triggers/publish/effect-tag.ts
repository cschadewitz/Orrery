/**
 * The hidden effect tag on Orrery's own pull request comments (#1852, incubating flag
 * `feedback-triggers`; design 9.4).
 *
 * Creating a comment is not idempotent, and people and agents may post under one shared account,
 * so neither the author nor the text can say a comment is Orrery's. The last line of every comment
 * the publisher posts is an HTML comment (not rendered by GitHub):
 *
 *     <!-- orrery-effect v1 <effectId> <hmac> -->
 *
 * where `hmac` is HMAC-SHA256 under the daemon's effect key over the effect id and the SHA-256 of
 * the text above that line. So a tag verifies only on the exact comment it was made for:
 *
 * - nobody without the key can make one;
 * - a tag quoted into other text, or a tagged comment edited by anyone, no longer verifies;
 * - a valid tag only ever means "this is Orrery's own comment for this effect": it is used to
 *   settle a lost response and to suppress Orrery's own output in intake, never to grant anything.
 */
import { createHash, createHmac, timingSafeEqual } from "node:crypto";
import { OrreryError } from "@orrery/core";

/** The smallest effect key accepted, in bytes. */
export const EFFECT_KEY_MIN_BYTES = 32;

const TAG_LINE = /\n<!-- orrery-effect v1 ([A-Za-z0-9][A-Za-z0-9._:-]{0,199}) ([0-9a-f]{64}) -->$/;

/** Line ends as LF: a provider may hand a body back with CRLF. */
const lf = (text: string) => text.replace(/\r\n/g, "\n");

function checkKey(key: Uint8Array): Uint8Array {
  if (key.byteLength < EFFECT_KEY_MIN_BYTES)
    throw new OrreryError("CONFIG_INVALID", `the effect key is shorter than ${EFFECT_KEY_MIN_BYTES} bytes`, {
      reason: "effect-key",
    });
  return key;
}

function mac(key: Uint8Array, effectId: string, text: string): Buffer {
  const textDigest = createHash("sha256").update(text, "utf8").digest("hex");
  return createHmac("sha256", checkKey(key)).update(`orrery-effect v1\n${effectId}\n${textDigest}`, "utf8").digest();
}

/** `text` with its tag line appended: the exact body to post. */
export function tagComment(key: Uint8Array, effectId: string, text: string): string {
  if (!/^[A-Za-z0-9][A-Za-z0-9._:-]{0,199}$/.test(effectId))
    throw new OrreryError("CONFIG_INVALID", "an effect id in a tag is a plain identifier", { reason: "effect-id" });
  const plain = lf(text);
  return `${plain}\n<!-- orrery-effect v1 ${effectId} ${mac(key, effectId, plain).toString("hex")} -->`;
}

/**
 * The effect id of `body` when its last line is a tag that verifies under `key` for exactly the
 * text above it; `undefined` for anything else (no tag, a forged or quoted tag, an edited body).
 */
export function verifiedEffect(key: Uint8Array, stored: string): string | undefined {
  const body = lf(stored);
  const m = TAG_LINE.exec(body);
  if (!m) return undefined;
  const [line, effectId, hex] = m as unknown as [string, string, string];
  const expected = mac(key, effectId, body.slice(0, body.length - line.length));
  return timingSafeEqual(expected, Buffer.from(hex, "hex")) ? effectId : undefined;
}
