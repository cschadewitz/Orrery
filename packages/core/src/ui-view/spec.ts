/**
 * A view's spec as the journal carries it (#1966): canonical JSON text, its sha256 digest and a
 * byte bound. Nothing here knows what a spec means. Its schema is `@orrery/protocol`'s, and the
 * daemon validates a spec there before it seals one and again when it reads one back.
 *
 * Canonical form: object keys sorted by UTF-16 code unit, no whitespace, strings and numbers as
 * `JSON.stringify` writes them. One value has one text, so one digest names it and two revisions
 * with the same digest are the same spec.
 */
import { createHash } from "node:crypto";
import { OrreryError } from "../errors.js";
import { UI_VIEW_LIMITS } from "../model/ui-view.js";

/** How deep a spec's JSON may nest. Far past any real spec; it bounds the walk, not the design. */
export const UI_SPEC_MAX_DEPTH = 64;

/** Why a spec is not one the journal carries: over its byte bound, or not canonical with its digest. */
export type UiSpecProblem = { reason: "quota" | "spec"; message: string };

const invalid = (message: string): never => {
  throw new OrreryError("UI_VIEW_INVALID", `view spec: ${message}`, { reason: "spec" });
};

function write(value: unknown, depth: number, seen: Set<object>): string {
  if (value === null) return "null";
  switch (typeof value) {
    case "string":
      return JSON.stringify(value);
    case "boolean":
      return value ? "true" : "false";
    case "number":
      if (!Number.isFinite(value)) return invalid("a number that is not finite is not JSON");
      return JSON.stringify(value);
    case "object":
      break;
    default:
      return invalid(`a ${typeof value} is not JSON`);
  }
  const object = value;
  if (depth >= UI_SPEC_MAX_DEPTH) return invalid(`nested deeper than ${UI_SPEC_MAX_DEPTH} levels`);
  if (seen.has(object)) return invalid("a value that contains itself is not JSON");
  seen.add(object);
  let out: string;
  if (Array.isArray(object)) {
    const parts: string[] = [];
    // By index, so a hole is refused as the `undefined` it reads as, never skipped.
    for (let i = 0; i < object.length; i++) parts.push(write(object[i], depth + 1, seen));
    out = `[${parts.join(",")}]`;
  } else {
    const proto = Object.getPrototypeOf(object) as unknown;
    if (proto !== Object.prototype && proto !== null) return invalid("only plain objects and arrays are JSON");
    const record = object as Record<string, unknown>;
    // Own enumerable string keys only, read as data: a key named `__proto__` is a key like any other.
    const parts = Object.keys(record)
      .sort()
      .map((key) => `${JSON.stringify(key)}:${write(record[key], depth + 1, seen)}`);
    out = `{${parts.join(",")}}`;
  }
  seen.delete(object);
  return out;
}

/** `value` as canonical JSON text. A value that is not plain JSON is refused with `UI_VIEW_INVALID`. */
export function canonicalUiSpec(value: unknown): string {
  return write(value, 0, new Set());
}

/** The digest of a spec's canonical text: `sha256:` and 64 lower-case hex digits. */
export function uiSpecDigest(spec: string): string {
  return `sha256:${createHash("sha256").update(spec, "utf8").digest("hex")}`;
}

const utf8Bytes = (text: string): number => Buffer.byteLength(text, "utf8");

/**
 * What is wrong with `spec` as the text of a revision, or `undefined` when it is one: within the
 * byte bound, the canonical text of a JSON object, and hashing to `digest`.
 */
export function checkUiSpec(spec: string, digest: string): UiSpecProblem | undefined {
  const bytes = utf8Bytes(spec);
  if (bytes > UI_VIEW_LIMITS.specBytes)
    return {
      reason: "quota",
      message: `the spec is ${bytes} bytes, over the ${UI_VIEW_LIMITS.specBytes} a view holds`,
    };
  if (uiSpecDigest(spec) !== digest) return { reason: "spec", message: "the digest is not the spec's sha256" };
  let canonical: string;
  try {
    const parsed: unknown = JSON.parse(spec);
    if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed))
      return { reason: "spec", message: "a spec is a JSON object" };
    canonical = canonicalUiSpec(parsed);
  } catch {
    return { reason: "spec", message: "the spec is not JSON" };
  }
  // Also what refuses a duplicate key: parsing keeps one of the two, so the text no longer matches.
  if (canonical !== spec) return { reason: "spec", message: "the spec is not in canonical form" };
  return undefined;
}

/**
 * Seal a validated spec for the journal: its canonical text and digest. Refused with
 * `UI_VIEW_INVALID` when it is not a plain JSON object (reason `spec`) or is over the byte bound
 * (reason `quota`).
 */
export function sealUiSpec(value: unknown): { spec: string; digest: string } {
  if (value === null || typeof value !== "object" || Array.isArray(value)) invalid("a spec is a JSON object");
  const spec = canonicalUiSpec(value);
  const bytes = utf8Bytes(spec);
  if (bytes > UI_VIEW_LIMITS.specBytes)
    throw new OrreryError(
      "UI_VIEW_INVALID",
      `view spec: ${bytes} bytes, over the ${UI_VIEW_LIMITS.specBytes} a view holds`,
      { reason: "quota", bytes, limit: UI_VIEW_LIMITS.specBytes },
    );
  return { spec, digest: uiSpecDigest(spec) };
}
