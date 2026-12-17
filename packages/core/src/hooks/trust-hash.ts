/**
 * Hooks (#1933, experimental flag `hooks`; docs/hooks.md): the trust hash, which the trust store
 * (#1934) records and every later load compares. It is the SHA-256 of the canonical JSON
 * (`canonicalHookJson`) of the hook's scope and source, its whole definition as written, the
 * SHA-256 of its program's bytes and the absolute path its interpreter or shell resolved to.
 * Key order in the file changes nothing; any change to the definition, to where it is declared,
 * to the program's bytes or to the interpreter changes the hash, and so ends trust.
 *
 * The definition is hashed whole, literal `env` values and `http` headers included, rather than
 * only the fields that decide what runs: a hook whose behaviour depends on a value it is given
 * is a different hook when that value changes.
 */
import { createHash } from "node:crypto";
import { canonicalHookJson } from "./canonical.js";
import type { HookDefinition } from "./definition.js";
import { hookSourceId, type HookOrigin } from "./ref.js";

/** A `sha256:` digest of 64 lowercase hex digits. */
export const HOOK_DIGEST = /^sha256:[0-9a-f]{64}$/;

/** `bytes` as a `sha256:` digest. */
export function hookDigest(bytes: string | Uint8Array): string {
  return `sha256:${createHash("sha256").update(bytes).digest("hex")}`;
}

/** What a trust hash covers. */
export interface HookTrustSubject {
  readonly origin: HookOrigin;
  readonly definition: HookDefinition;
  /** `hookDigest` of the program's bytes; absent for a hook with no program (`http`). */
  readonly programDigest?: string | undefined;
  /** The absolute path the interpreter or shell resolved to when trusted; absent when there is none. */
  readonly interpreterPath?: string | undefined;
}

/** The canonical document a trust hash is computed over, version 1. */
export function hookTrustDocument(subject: HookTrustSubject): string {
  if (subject.programDigest !== undefined && !HOOK_DIGEST.test(subject.programDigest))
    throw new TypeError("a program digest is sha256:<64 lowercase hex digits>");
  if ((subject.definition.command !== undefined) !== (subject.programDigest !== undefined))
    throw new TypeError("a command hook's trust covers its program digest, and only a command hook has one");
  return canonicalHookJson({
    version: 1,
    scope: subject.origin.scope,
    sourceId: hookSourceId(subject.origin),
    definition: subject.definition,
    programDigest: subject.programDigest ?? null,
    interpreterPath: subject.interpreterPath ?? null,
  });
}

/** The trust hash of `subject`, as `sha256:<hex>`. */
export function hookTrustHash(subject: HookTrustSubject): string {
  return hookDigest(hookTrustDocument(subject));
}
