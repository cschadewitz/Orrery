/**
 * The hidden effect tag on Orrery's own pull request comments (#1852, experimental flag
 * `feedback-triggers`; design 9.4).
 *
 * Creating a comment is not idempotent, and people and agents may post under one shared account,
 * so neither the author nor the text can say a comment is Orrery's. The last line of every comment
 * the publisher posts is an HTML comment (not rendered by GitHub):
 *
 *     <!-- orrery-effect v1 <effectId> <hmac> -->
 *
 * where `hmac` is HMAC-SHA256 under the daemon's effect key over the effect id, the repository's
 * provider id and pull request number the effect was authorized for, and the SHA-256 of the text
 * above that line. So a tag verifies only on the exact comment it was made for, on the pull
 * request it was made for:
 *
 * - nobody without the key can make one;
 * - a tag quoted into other text, a tagged comment edited by anyone, or a tagged body copied to
 *   another pull request or repository, no longer verifies;
 * - a valid tag proves only that this key made the text for that effect and that pull request. It
 *   does not say who posted it: the publisher's reconciliation also requires its own verified
 *   account and the exact stored body digest. It is used to settle a lost response and to
 *   suppress Orrery's own output in intake, never to grant anything.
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

/** The pull request a tagged comment is for, by the repository's provider id. */
export interface EffectTagScope {
  repositoryId: number;
  prNumber: number;
}

function checkScope(scope: EffectTagScope): EffectTagScope {
  if (![scope.repositoryId, scope.prNumber].every((n) => Number.isSafeInteger(n) && n > 0))
    throw new OrreryError("CONFIG_INVALID", "a tag's scope is a repository id and a pull request number", {
      reason: "effect-scope",
    });
  return scope;
}

function mac(key: Uint8Array, effectId: string, scope: EffectTagScope, text: string): Buffer {
  const textDigest = createHash("sha256").update(text, "utf8").digest("hex");
  const { repositoryId, prNumber } = checkScope(scope);
  return createHmac("sha256", checkKey(key))
    .update(`orrery-effect v1\n${effectId}\ngithub:${repositoryId}:${prNumber}\n${textDigest}`, "utf8")
    .digest();
}

/** `text` with its tag line appended, for the pull request `scope`: the exact body to post. */
export function tagComment(key: Uint8Array, effectId: string, scope: EffectTagScope, text: string): string {
  if (!/^[A-Za-z0-9][A-Za-z0-9._:-]{0,199}$/.test(effectId))
    throw new OrreryError("CONFIG_INVALID", "an effect id in a tag is a plain identifier", { reason: "effect-id" });
  const plain = lf(text);
  return `${plain}\n<!-- orrery-effect v1 ${effectId} ${mac(key, effectId, scope, plain).toString("hex")} -->`;
}

/**
 * The effect id of `body`, observed on the pull request `scope`, when its last line is a tag that
 * verifies under `key` for exactly the text above it and that pull request; `undefined` for
 * anything else (no tag, a forged or quoted tag, an edited body, a body from elsewhere).
 */
export function verifiedEffect(key: Uint8Array, scope: EffectTagScope, stored: string): string | undefined {
  const body = lf(stored);
  const m = TAG_LINE.exec(body);
  if (!m) return undefined;
  const [line, effectId, hex] = m as unknown as [string, string, string];
  const expected = mac(key, effectId, scope, body.slice(0, body.length - line.length));
  return timingSafeEqual(expected, Buffer.from(hex, "hex")) ? effectId : undefined;
}

/** `body` with LF line ends, as the publisher digests it. */
export function effectBodyText(body: string): string {
  return lf(body);
}
