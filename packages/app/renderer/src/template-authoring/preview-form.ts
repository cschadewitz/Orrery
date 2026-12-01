/**
 * The preview form (#1380): fields generated from what a template reads, in place of hand-written
 * JSON fixtures. A template's required artifacts and every artifact it names get a body each;
 * every other context path it reads (`workItem.title`, `vars.reviewRound`) gets a value, and a
 * path a `{{#each}}` walks gets a list, one item per line.
 *
 * The template the preview resolves (a pack's variant, when one is chosen) is scanned along with
 * every partial it includes, since a partial reads the same context.
 *
 * The scan is a reading aid, not the renderer: it looks at the expressions inside `{{ }}` and
 * leaves out loop aliases, function names, keywords and literals. What the daemon renders is still
 * decided by the daemon, and a preview it refuses says why.
 */
import type { FixtureInputs } from "./model.js";

export interface PreviewField {
  /** `artifact` is an artifact body; `value` a context value; `list` a value a loop walks. */
  kind: "artifact" | "value" | "list";
  /** The artifact name, or the dotted context path. */
  path: string;
}

/** Words of the expression language that are not paths. */
const KEYWORDS = new Set(["true", "false", "null", "in"]);
/** Names that would reach an object's prototype; a preview never asks for them. */
const UNSAFE = new Set(["__proto__", "prototype", "constructor"]);

/** Bounds on the scan, which runs on every editor render (#1476 review). */
export const PREVIEW_SCAN_LIMITS = { bodies: 64, text: 131_072, fields: 200, depth: 8, path: 256 } as const;

const PATH = /[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*/g;
const PARTIAL = /^>\s*(\S+)$/;

/** A path a preview may ask for: short, shallow, and never through a prototype name. */
const safe = (path: string) => {
  if (path.length === 0 || path.length > PREVIEW_SCAN_LIMITS.path) return false;
  const parts = path.split(".");
  return parts.length <= PREVIEW_SCAN_LIMITS.depth && !parts.some((part) => UNSAFE.has(part));
};

/** The inside of each `{{ }}` tag, in order, in one pass; an unclosed tag ends the scan. */
function tags(body: string): string[] {
  const found: string[] = [];
  let at = 0;
  for (;;) {
    const open = body.indexOf("{{", at);
    if (open < 0) break;
    const close = body.indexOf("}}", open + 2);
    if (close < 0) break;
    found.push(body.slice(open + 2, close).trim());
    at = close + 2;
  }
  return found;
}

/**
 * The bodies a preview renders: the template's own, then each partial it reaches by exact ID,
 * once each. `partial` gives a partial's source by ID, or nothing when it is not readable. At most
 * `PREVIEW_SCAN_LIMITS.bodies` bodies and `.text` characters in all; the rest is not scanned.
 */
export function previewBodies(body: string, partial: (id: string) => string | undefined): string[] {
  const bodies = [body.slice(0, PREVIEW_SCAN_LIMITS.text)];
  let length = bodies[0]!.length;
  const seen = new Set<string>();
  for (let i = 0; i < bodies.length; i++) {
    for (const inner of tags(bodies[i]!)) {
      if (bodies.length >= PREVIEW_SCAN_LIMITS.bodies || length >= PREVIEW_SCAN_LIMITS.text) return bodies;
      const id = PARTIAL.exec(inner)?.[1];
      if (id === undefined || seen.has(id)) continue;
      seen.add(id);
      const text = partial(id)?.slice(0, PREVIEW_SCAN_LIMITS.text - length);
      if (text === undefined) continue;
      bodies.push(text);
      length += text.length;
    }
  }
  return bodies;
}

/**
 * The fields a template body asks for, artifacts first, in the order they first appear. At most
 * `PREVIEW_SCAN_LIMITS.fields` fields, from at most `.text` characters.
 */
export function previewFields(bodies: string | readonly string[], requires: readonly string[] = []): PreviewField[] {
  const body = (typeof bodies === "string" ? bodies : bodies.join("\n")).slice(0, PREVIEW_SCAN_LIMITS.text);
  const inners = tags(body);
  const artifacts = new Set<string>();
  for (const name of requires) {
    if (artifacts.size >= PREVIEW_SCAN_LIMITS.fields) break;
    if (safe(name)) artifacts.add(name);
  }
  const values = new Map<string, PreviewField["kind"]>();
  const full = () => artifacts.size + values.size >= PREVIEW_SCAN_LIMITS.fields;
  // Names a loop binds (`as criterion, i`) are not context.
  const aliases = new Set<string>();
  for (const inner of inners) {
    const bound = /^#each\s+[\s\S]+?\s+as\s+([\w$]+)(?:\s*,\s*([\w$]+))?/.exec(inner);
    if (bound) for (const name of bound.slice(1)) if (name !== undefined) aliases.add(name);
  }
  const call = /\s*\(/y;
  for (const inner of inners) {
    if (full()) break;
    if (/^(!|>|\/|else\b)/.test(inner)) continue;
    const each = /^#each\s+([\s\S]+?)\s+as\s+/.exec(inner);
    const expression = each ? each[1]! : inner.replace(/^#if\s+/, "");
    // Literals are not paths.
    const code = expression.replace(/'(?:[^'\\]|\\.)*'|"(?:[^"\\]|\\.)*"/g, " ");
    for (const match of code.matchAll(PATH)) {
      if (full()) break;
      const path = match[0];
      if (!safe(path)) continue;
      const [root, second] = path.split(".");
      // A function call, `default(x, "")`, names no context.
      call.lastIndex = match.index + path.length;
      if (call.test(code)) continue;
      if (root === "artifacts") {
        if (second) artifacts.add(second);
        continue;
      }
      // Keyed by kind, which a preview's fixtures do not model.
      if (root === "artifactsByKind") continue;
      if (KEYWORDS.has(root!) || aliases.has(root!)) continue;
      const kind = each && path === each[1]!.trim() ? "list" : "value";
      if (values.get(path) !== "list") values.set(path, kind);
    }
  }
  // A path another one reads into (`workItem` beside `workItem.title`) is set by the deeper one.
  const parents = new Set<string>();
  for (const path of values.keys()) {
    for (let dot = path.indexOf("."); dot >= 0; dot = path.indexOf(".", dot + 1)) parents.add(path.slice(0, dot));
  }
  return [
    ...[...artifacts].map((path): PreviewField => ({ kind: "artifact", path })),
    ...[...values].filter(([path]) => !parents.has(path)).map(([path, kind]): PreviewField => ({ kind, path })),
  ];
}

/**
 * The fixtures the form's answers make: artifact bodies by name, values nested by path. Only own
 * properties are read or written, and a path through a prototype name is dropped.
 */
export function previewFixtures(
  fields: readonly PreviewField[],
  answers: Readonly<Record<string, string>>,
): FixtureInputs {
  const artifacts: Record<string, string> = {};
  const values: Record<string, unknown> = {};
  for (const field of fields) {
    if (!safe(field.path)) continue;
    const answer = Object.hasOwn(answers, key(field)) ? answers[key(field)]! : "";
    if (field.kind === "artifact") {
      artifacts[field.path] = answer;
      continue;
    }
    const parts = field.path.split(".");
    let at = values;
    for (const part of parts.slice(0, -1)) {
      const next = Object.hasOwn(at, part) ? at[part] : undefined;
      at = (next !== null && typeof next === "object" && !Array.isArray(next) ? next : (at[part] = {})) as Record<
        string,
        unknown
      >;
    }
    at[parts.at(-1)!] =
      field.kind === "list"
        ? answer
            .split("\n")
            .map((line) => line.trim())
            .filter(Boolean)
        : answer;
  }
  return { values, artifacts };
}

/** A field's key in the form's answers. */
export const key = (field: PreviewField): string => `${field.kind}:${field.path}`;
