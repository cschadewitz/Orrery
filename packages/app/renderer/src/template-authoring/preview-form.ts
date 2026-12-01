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

const TAG = /\{\{\s*([\s\S]*?)\s*\}\}/g;
const PATH = /[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*/g;

/**
 * The bodies a preview renders: the template's own, then each partial it reaches by exact ID,
 * once each. `partial` gives a partial's source by ID, or nothing when it is not readable.
 */
export function previewBodies(body: string, partial: (id: string) => string | undefined): string[] {
  const bodies = [body];
  const seen = new Set<string>();
  for (let i = 0; i < bodies.length && bodies.length < 64; i++) {
    for (const [, id = ""] of bodies[i]!.matchAll(/\{\{\s*>\s*([^\s}]+)\s*\}\}/g)) {
      if (seen.has(id)) continue;
      seen.add(id);
      const text = partial(id);
      if (text !== undefined) bodies.push(text);
    }
  }
  return bodies;
}

/** The fields a template body asks for, artifacts first, in the order they first appear. */
export function previewFields(bodies: string | readonly string[], requires: readonly string[] = []): PreviewField[] {
  const body = typeof bodies === "string" ? bodies : bodies.join("\n");
  const artifacts = new Set(requires);
  const values = new Map<string, PreviewField["kind"]>();
  // Names a loop binds (`as criterion, i`) are not context.
  const aliases = new Set(
    [...body.matchAll(/\{\{\s*#each\s+[\s\S]+?\s+as\s+([\w$]+)(?:\s*,\s*([\w$]+))?/g)].flatMap((m) =>
      m.slice(1).filter((name): name is string => name !== undefined),
    ),
  );
  for (const [, inner = ""] of body.matchAll(TAG)) {
    if (/^(!|>|\/|else\b)/.test(inner)) continue;
    const each = /^#each\s+([\s\S]+?)\s+as\s+/.exec(inner);
    const expression = each ? each[1]! : inner.replace(/^#if\s+/, "");
    // Literals are not paths.
    const code = expression.replace(/'(?:[^'\\]|\\.)*'|"(?:[^"\\]|\\.)*"/g, " ");
    for (const match of code.matchAll(PATH)) {
      const path = match[0];
      const [root, second] = path.split(".");
      // A function call, `default(x, "")`, names no context.
      if (/^\s*\(/.test(code.slice(match.index + path.length))) continue;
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
  const paths = [...values.keys()];
  const leaves = paths.filter((path) => !paths.some((other) => other.startsWith(`${path}.`)));
  return [
    ...[...artifacts].map((path): PreviewField => ({ kind: "artifact", path })),
    ...leaves.map((path): PreviewField => ({ kind: values.get(path)!, path })),
  ];
}

/** The fixtures the form's answers make: artifact bodies by name, values nested by path. */
export function previewFixtures(
  fields: readonly PreviewField[],
  answers: Readonly<Record<string, string>>,
): FixtureInputs {
  const artifacts: Record<string, string> = {};
  const values: Record<string, unknown> = {};
  for (const field of fields) {
    const answer = answers[key(field)] ?? "";
    if (field.kind === "artifact") {
      artifacts[field.path] = answer;
      continue;
    }
    const parts = field.path.split(".");
    let at = values;
    for (const part of parts.slice(0, -1)) {
      const next = at[part];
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
