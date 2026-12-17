/**
 * Hooks (#1936, experimental flag `hooks`; docs/hooks.md): what building an envelope does to each
 * value a lifecycle event carries. The walk follows the contract's own schema, so every field is
 * treated by what the contract says it is, and a field the contract gains later is never passed
 * on untreated:
 *
 * - **Free strings** (ids, names, labels, the run's and the step's context) pass the run's secret
 *   redaction. Fixed vocabulary (enum and literal values), numbers and booleans are Orrery's own
 *   words and counts, not text from the run, and stay as they are, so redaction can never turn a
 *   valid value into one the contract refuses.
 * - **Text fields** (`HookTextSchema`) are redacted whole, then cut to `HOOK_LIMITS.textChars`
 *   (the run log's bound) without splitting a character. `length` is the redacted text's length,
 *   plus whatever the event's producer had already cut, so a secret's own length never shows. A
 *   field whose `text` is shorter than its `length` is listed in `limits.truncated`.
 * - **Content** (`HookContentSchema`: a prompt, a tool's output, a memory note) is redacted, then
 *   given as its length and `sha256:` digest, both computed here from the redacted text, so the
 *   digest says nothing about a secret value. The text itself goes with it only under
 *   `payload: full`. A length and digest the event's producer gave are never passed on: the
 *   builder cannot tell what text they were taken from, so it cannot say they are redacted.
 *   Content the event carries without its text is therefore left out, and its path listed in
 *   `limits.truncated`, where the contract lets it be absent (`tool.post`'s `output`); where the
 *   contract requires it (`prompt.pre`'s `prompt`, `memory.admitting`'s `text`), building throws,
 *   since a producer that has the content in hand has to hand over its text.
 * - **Paths** (`payload.paths`) become workspace-relative, by the rule the permission policy
 *   matches paths with (`workspaceRelativePath`), and a path outside the workspace becomes
 *   `<outside>` unless `payload: full`, where it is kept, normalised to `/`. Then they are
 *   redacted like any free string. For an agent on another host (an SSH host, #1947) the workspace
 *   is the one there, and a path outside it is `<outside>` whatever the payload mode: that host's
 *   own layout never reaches a hook.
 *
 * Along the way it notes every value the envelope's size bound may later leave out whole
 * (`envelope-bounds.ts`). It reads no clock, no file and no environment.
 */
import { createHash } from "node:crypto";
import {
  HOOK_LIMITS,
  HOOK_OUTSIDE_PATH,
  HookContentSchema,
  HookTextSchema,
  OrreryError,
  normalizePermissionPath,
  workspaceRelativePath,
} from "@orrery/core";

/** The fields that hold paths: `tool.pre`'s and `permission.request`'s `paths`. */
const PATH_LISTS: ReadonlySet<string> = new Set(["payload.paths"]);

/** Enough of a zod v4 node to walk it. `def` is the classic API's view of `_zod.def`. */
export interface SchemaNode {
  def: {
    type: string;
    shape?: Record<string, SchemaNode>;
    element?: SchemaNode;
    innerType?: SchemaNode;
  };
}

/** A value the envelope's size bound may leave out whole, found while the fields were prepared. */
export type Omissible =
  /** Content text, present only under `payload: full`. Left out, the length and digest remain. */
  | { kind: "content"; path: string; holder: { text?: string } }
  /** A text field. Left out, its text is empty and its length remains. */
  | { kind: "text"; path: string; holder: { text: string; length: number } }
  /** A list. Cut, it keeps a prefix of `items` and says which items were left out. */
  | { kind: "list"; path: string; list: unknown[]; items: readonly unknown[] };

export interface FieldOptions {
  /** The hook's `payload: full`. */
  full: boolean;
  /** The workspace's root, absolute. */
  workspaceRoot: string;
  /** The paths are on another host than the daemon's (#1947): one outside the workspace is never kept. */
  remotePaths?: boolean | undefined;
  /** The run's secret redaction for one string; the identity for an event outside any run. */
  redact: (text: string) => string;
  /** Paths of the text fields cut to their bound, in the order they were met. */
  truncated: string[];
  /** Values the size bound may leave out whole, in the order they were met. */
  omissible: Omissible[];
}

/** What `prepareField` gives for a member the envelope leaves out; its holder drops the key. */
const OMITTED: unique symbol = Symbol("omitted");

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** `text` cut to `max` characters, never leaving half of a surrogate pair at the end. */
export function cutText(text: string, max: number): string {
  if (text.length <= max) return text;
  const kept = text.slice(0, max);
  const last = kept.charCodeAt(kept.length - 1);
  return last >= 0xd800 && last <= 0xdbff ? kept.slice(0, -1) : kept;
}

/**
 * `value` as the envelope carries it at `path`, by what `node` says it is. A value whose shape is
 * not the schema's is passed on unchanged for the envelope's validation to refuse; a key the
 * schema does not list is passed on for the same reason, never dropped. Absent (`undefined`)
 * members are left out, as JSON would.
 */
export function prepareField(value: unknown, node: SchemaNode, path: string, options: FieldOptions): unknown {
  if ((node as unknown) === HookTextSchema) return textField(value, path, options);
  if ((node as unknown) === HookContentSchema) return contentField(value, path, options, false);
  const { def } = node;
  switch (def.type) {
    case "optional":
      if (value === undefined) return undefined;
      if ((def.innerType as unknown) === HookContentSchema) return contentField(value, path, options, true);
      return prepareField(value, def.innerType!, path, options);
    case "object": {
      if (!isObject(value)) return value;
      const out: Record<string, unknown> = {};
      for (const [key, member] of Object.entries(value)) {
        if (member === undefined) continue;
        const child = def.shape?.[key];
        const at = `${path}.${key}`;
        const prepared = PATH_LISTS.has(at)
          ? pathList(member, at, options)
          : child
            ? prepareField(member, child, at, options)
            : member;
        if (prepared !== OMITTED) out[key] = prepared;
      }
      return out;
    }
    case "array": {
      if (!Array.isArray(value)) return value;
      const list = value.map((item, index) => prepareField(item, def.element!, `${path}[${index}]`, options));
      noteList(list, path, options);
      return list;
    }
    case "string":
      return typeof value === "string" ? options.redact(value) : value;
    case "enum":
    case "literal":
    case "number":
    case "boolean":
      return value;
    default:
      throw new OrreryError("INTERNAL", `the hook envelope builder has no rule for a ${def.type} field (${path})`);
  }
}

/** A list the size bound may cut. A list inside a list's item goes with its item, so only top lists. */
function noteList(list: unknown[], path: string, options: FieldOptions): void {
  if (!path.includes("[")) options.omissible.push({ kind: "list", path, list, items: [...list] });
}

function textField(value: unknown, path: string, options: FieldOptions): unknown {
  if (!isObject(value) || typeof value.text !== "string" || typeof value.length !== "number") return value;
  const redacted = options.redact(value.text);
  // Characters the event's producer had already cut: they are still part of the original.
  const alreadyCut = Math.max(0, value.length - value.text.length);
  const text = cutText(redacted, HOOK_LIMITS.textChars);
  const out = { ...value, text, length: redacted.length + alreadyCut };
  if (out.text.length < out.length) options.truncated.push(path);
  if (out.text.length > 0) options.omissible.push({ kind: "text", path, holder: out });
  return out;
}

/**
 * Content as the envelope carries it: the length and digest of its redacted text, computed here,
 * and the text under `payload: full`. Without its text there is nothing to compute them from, and
 * a producer's own length and digest are never passed on: optional content is left out
 * (`OMITTED`, listed in `limits.truncated`), required content is a producer's fault.
 */
function contentField(value: unknown, path: string, options: FieldOptions, optional: boolean): unknown {
  if (!isObject(value)) return value;
  if (typeof value.text !== "string") {
    if (!optional)
      throw new OrreryError(
        "INTERNAL",
        `the hook envelope builder needs the text of ${path} to redact and digest it; a length and digest alone are not passed on`,
      );
    options.truncated.push(path);
    return OMITTED;
  }
  const { text: raw, ...rest } = value;
  const text = options.redact(raw);
  const digest = `sha256:${createHash("sha256").update(text, "utf8").digest("hex")}`;
  const out: Record<string, unknown> & { text?: string } = { ...rest, length: text.length, digest };
  if (options.full) {
    out.text = text;
    options.omissible.push({ kind: "content", path, holder: out });
  }
  return out;
}

function pathList(value: unknown, path: string, options: FieldOptions): unknown {
  if (!Array.isArray(value)) return value;
  const list = value.map((item) => (typeof item === "string" ? envelopePath(item, options) : item));
  noteList(list, path, options);
  return list;
}

/** One path as a hook sees it: workspace-relative, `<outside>`, or (with `payload: full`) whole. */
function envelopePath(path: string, options: FieldOptions): string {
  const relative = workspaceRelativePath(path, options.workspaceRoot);
  if (relative !== undefined) return options.redact(relative === "" ? "." : relative);
  return options.full && options.remotePaths !== true
    ? options.redact(normalizePermissionPath(path))
    : HOOK_OUTSIDE_PATH;
}
