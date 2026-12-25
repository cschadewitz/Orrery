/**
 * An eval suite while it is being edited (#2476): plain functions over the document a suite's file
 * holds, so each has a plain test.
 *
 * **The draft is the document itself**, as `evals.suites.get` gave it and with the person's edits in
 * it. Nothing is filled in, dropped or reordered on the way: what the editor does not show is still
 * there and goes back as it came, and the daemon writes only what differs. It may be unfinished or
 * plainly wrong, because a draft that had to be a suite could not be typed. What is wrong with it is
 * the daemon's to say (`evals.suites.check`), by the same paths these functions use.
 *
 * **Text that is not a value yet is kept as text.** A number field holding `12x` puts `"12x"` in the
 * document: the check then says what is wrong beside it, and the words are still there after a
 * refused save or a visit to another surface.
 */
import type {
  EvalProblemView,
  EvalSuiteDocument,
  EvalWorkflowOffer,
  WorkflowInputDeclarationView,
} from "@orrery/protocol";
import { parseInput } from "../guided-launch/input-model.js";

export type Doc = EvalSuiteDocument;
export type Entry = Record<string, unknown>;
export type Path = readonly (string | number)[];

export const isEntry = (value: unknown): value is Entry =>
  typeof value === "object" && value !== null && !Array.isArray(value);
export const entryOf = (value: unknown): Entry => (isEntry(value) ? value : {});
export const listOf = (value: unknown): readonly unknown[] => (Array.isArray(value) ? value : []);
export const textOf = (value: unknown): string => (typeof value === "string" ? value : "");

/** Two values as JSON has them: the order of an object's keys says nothing. */
export function same(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (Array.isArray(a) && Array.isArray(b)) return a.length === b.length && a.every((item, at) => same(item, b[at]));
  if (!isEntry(a) || !isEntry(b)) return false;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((key) => Object.hasOwn(b, key) && same(a[key], b[key]));
}

// ---------------------------------------------------------- reading, writing

export function getAt(value: unknown, path: Path): unknown {
  let here = value;
  for (const key of path) {
    if (Array.isArray(here) ? typeof key !== "number" : !isEntry(here) || !Object.hasOwn(here, key)) return undefined;
    here = (here as Record<string | number, unknown>)[key];
  }
  return here;
}

/** An object with one key set. Assignment would take `__proto__` for something other than a key. */
function withKey(entry: Entry, key: string, value: unknown): Entry {
  return Object.fromEntries(
    Object.hasOwn(entry, key)
      ? Object.entries(entry).map(([name, held]) => [name, name === key ? value : held])
      : [...Object.entries(entry), [key, value]],
  );
}

/**
 * `value` with `next` at `path`, or with nothing there when `next` is undefined. An object that
 * this empties is taken out with it, so clearing a field leaves no `limits: {}` behind; an item of
 * a list always stays.
 */
export function setAt(value: unknown, path: Path, next: unknown): unknown {
  const [key, ...rest] = path;
  if (key === undefined) return next;
  if (typeof key === "number") {
    return listOf(value).map((item, at) => (at === key ? (setAt(item, rest, next) ?? {}) : item));
  }
  const entry = entryOf(value);
  const inner = rest.length === 0 ? next : setAt(entry[key], rest, next);
  if (inner !== undefined) return withKey(entry, key, inner);
  const left = Object.entries(entry).filter(([name]) => name !== key);
  return left.length === 0 ? undefined : Object.fromEntries(left);
}

export const setIn = (doc: Doc, path: Path, next: unknown): Doc => entryOf(setAt(doc, path, next));

/** The first of `stem-1`, `stem-2`... that no entry of the list has. */
export function freeId(stem: string, entries: readonly unknown[]): string {
  const taken = new Set(entries.map((entry) => entryOf(entry)["id"]));
  let at = 1;
  while (taken.has(`${stem}-${at}`)) at += 1;
  return `${stem}-${at}`;
}

/** The versions as a list to edit. A file may leave them out, and then there is one, the target itself. */
export const variantsOf = (doc: Doc): readonly unknown[] =>
  doc["variants"] === undefined ? [{ id: "baseline" }] : listOf(doc["variants"]);

// ------------------------------------------------------------- text, values

/** A value anybody may type: JSON where it reads as JSON, and otherwise the words themselves. */
export function parseFree(text: string): unknown {
  if (text.trim() === "") return undefined;
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return text;
  }
}

/** The text `parseFree` reads back as this value: words that would read as JSON are in quotes. */
export function formatFree(value: unknown): string {
  if (value === undefined) return "";
  if (typeof value !== "string") return JSON.stringify(value, null, isEntry(value) || Array.isArray(value) ? 2 : 0);
  return same(parseFree(value), value) ? value : JSON.stringify(value);
}

/** One value on each line, as `parseFree` has them. */
export function parseLines(text: string): unknown {
  const lines = text.split("\n").filter((line) => line.trim() !== "");
  return lines.length === 0 ? undefined : lines.map(parseFree);
}
export const formatLines = (value: unknown): string =>
  (Array.isArray(value) ? value : value === undefined ? [] : [value])
    .map((item) => (typeof item === "string" ? formatLine(item, false) : JSON.stringify(item)))
    .join("\n");

/** A line of text, in quotes where it would not come back from a line of its own as it is. */
const formatLine = (text: string, literal: boolean): string => {
  const back = literal ? readLine(text) : parseFree(text);
  return back === text && !text.includes("\n") ? text : JSON.stringify(text);
};
const readLine = (line: string): string => {
  if (!line.startsWith('"')) return line;
  const value = parseFree(line);
  return typeof value === "string" ? value : line;
};

/** Texts, one on each line: `12` is the text 12. One alone is written alone, as a person would. */
export function parseTexts(text: string): unknown {
  const lines = text
    .split("\n")
    .filter((line) => line.trim() !== "")
    .map(readLine);
  return lines.length === 0 ? undefined : lines.length === 1 ? lines[0] : lines;
}
export const formatTexts = (value: unknown): string =>
  (Array.isArray(value) ? value : value === undefined ? [] : [value])
    .map((item) => (typeof item === "string" ? formatLine(item, true) : JSON.stringify(item)))
    .join("\n");
/** The same where the file always has a list. */
export const parseNames = (text: string): unknown => {
  const value = parseTexts(text);
  return typeof value === "string" ? [value] : value;
};

/** A number, or the text as it stands until it is one. */
export function parseNumber(text: string): unknown {
  const trimmed = text.trim();
  if (trimmed === "") return undefined;
  const value = Number(trimmed);
  return Number.isFinite(value) ? value : text;
}
export const formatNumber = (value: unknown): string =>
  value === undefined ? "" : typeof value === "string" ? value : JSON.stringify(value);

const MINUTE = 60_000;
/** Milliseconds, typed as minutes. */
export function parseMinutes(text: string): unknown {
  const value = parseNumber(text);
  return typeof value === "number" ? Math.round(value * MINUTE) : value;
}
export const formatMinutes = (value: unknown): string =>
  typeof value === "number" ? String(Number((value / MINUTE).toFixed(3))) : formatNumber(value);

/** A declared input, by launch's own parser; text of no such type is held as it is. */
export function parseDeclared(field: WorkflowInputDeclarationView, text: string): unknown {
  if (text === "") return undefined;
  const parsed = parseInput(field, text);
  return parsed.ok ? parsed.value : text;
}
export const formatDeclared = (value: unknown): string =>
  value === undefined ? "" : typeof value === "string" ? value : JSON.stringify(value);

// ----------------------------------------------------------------- problems

const under = (path: string, prefix: string): boolean =>
  prefix === "" || path === prefix || path.startsWith(`${prefix}.`) || path.startsWith(`${prefix}[`);

/**
 * The problems of one part of the draft, handed out field by field while that part is drawn. A field
 * takes its own, a part inside is given everything under it, and `rest()` is what nobody took, which
 * the part draws itself: so none is ever lost for want of a field to stand beside. It is made anew
 * in each render of the part, from a list that does not change.
 */
export interface Problems {
  /** Of this path itself, or with `deep` of anything under it. */
  take: (path: Path, deep?: boolean) => string | undefined;
  within: (path: Path) => readonly EvalProblemView[];
  rest: () => readonly EvalProblemView[];
}

export function problemsOf(problems: readonly EvalProblemView[], prefix = ""): Problems {
  const left = new Set(problems.filter((problem) => under(problem.path, prefix)));
  const full = (path: Path): string => [...(prefix === "" ? [] : [prefix]), ...path].join(".");
  return {
    take(path, deep = false) {
      const at = full(path);
      const found = [...left].filter((problem) => (deep ? under(problem.path, at) : problem.path === at));
      for (const problem of found) left.delete(problem);
      if (found.length === 0) return undefined;
      return found
        .map(({ path: where, message }) => (where === at ? message : `${where.slice(at.length + 1)}: ${message}`))
        .join("; ");
    },
    within(path) {
      const at = full(path);
      const found = [...left].filter((problem) => under(problem.path, at));
      for (const problem of found) left.delete(problem);
      return found;
    },
    rest: () => [...left],
  };
}

/**
 * The problems that are still about what the draft has in that place. A check answers for the draft
 * it was sent, and since then an entry may have been removed or moved: the problems of the third
 * case are not the new third case's.
 */
export function stillAbout(problems: readonly EvalProblemView[], checked: Doc, doc: Doc): readonly EvalProblemView[] {
  if (checked === doc) return problems;
  return problems.filter(({ path }) => {
    let a: unknown = checked;
    let b: unknown = doc;
    for (const key of path.split(".")) {
      const at = Array.isArray(a) && /^\d+$/.test(key) ? Number(key) : key;
      a = getAt(a, [at]);
      b = getAt(b, [at]);
      if (typeof at === "number" && entryOf(a)["id"] !== entryOf(b)["id"]) return false;
    }
    return true;
  });
}

// ------------------------------------------------------------------ changes

/** The ids of a list whose every item has one of its own, or nothing. */
function idsOf(list: readonly unknown[]): readonly string[] | undefined {
  const ids = list.map((item) => entryOf(item)["id"]);
  return ids.every((id): id is string => typeof id === "string") && new Set(ids).size === ids.length ? ids : undefined;
}

/** How many things differ: a field, an entry added or taken out, or a list put in another order. */
export function changesBetween(before: unknown, after: unknown): number {
  if (same(before, after)) return 0;
  if (Array.isArray(before) && Array.isArray(after)) {
    const was = idsOf(before);
    const now = idsOf(after);
    if (was === undefined || now === undefined) return 1;
    const kept = now.filter((id) => was.includes(id));
    const moved = !same(
      kept,
      was.filter((id) => now.includes(id)),
    );
    return (
      was.length +
      now.length -
      2 * kept.length +
      (moved ? 1 : 0) +
      kept.reduce((n, id) => n + changesBetween(before[was.indexOf(id)], after[now.indexOf(id)]), 0)
    );
  }
  if (!isEntry(before) || !isEntry(after)) return 1;
  return [...new Set([...Object.keys(before), ...Object.keys(after)])].reduce(
    (n, key) => n + changesBetween(getAt(before, [key]), getAt(after, [key])),
    0,
  );
}

export interface Merged {
  doc: Doc;
  /** Places both changed, differently. The person's own is what is kept. */
  clashes: readonly string[];
}

/**
 * The person's changes, made again on what the file says now. Entries are matched by id, so a case
 * somebody else added stays, and only a field both changed is a clash.
 */
export function mergeDraft(base: Doc, mine: Doc, theirs: Doc): Merged {
  const clashes: string[] = [];
  const merge = (was: unknown, own: unknown, now: unknown, path: string): unknown => {
    if (same(own, was)) return now;
    if (same(now, was) || same(own, now)) return own;
    if (isEntry(own) && isEntry(now)) {
      const keys = [...new Set([...Object.keys(now), ...Object.keys(own)])];
      return Object.fromEntries(
        keys.flatMap((key) => {
          const value = merge(
            getAt(was, [key]),
            getAt(own, [key]),
            getAt(now, [key]),
            path === "" ? key : `${path}.${key}`,
          );
          return value === undefined ? [] : [[key, value]];
        }),
      );
    }
    if (Array.isArray(own) && Array.isArray(now)) {
      const before = listOf(was);
      const [wasIds, ownIds, nowIds] = [idsOf(before), idsOf(own), idsOf(now)];
      if (wasIds !== undefined && ownIds !== undefined && nowIds !== undefined) {
        const reordered = !same(
          ownIds.filter((id) => wasIds.includes(id)),
          wasIds.filter((id) => ownIds.includes(id)),
        );
        const [first, second] = reordered ? [ownIds, nowIds] : [nowIds, ownIds];
        return [...new Set([...first, ...second])].flatMap((id) => {
          const pick = (ids: readonly string[], list: readonly unknown[]): unknown =>
            ids.includes(id) ? list[ids.indexOf(id)] : undefined;
          return merge(pick(wasIds, before), pick(ownIds, own), pick(nowIds, now), `${path}.${id}`) ?? [];
        });
      }
    }
    clashes.push(path);
    return own;
  };
  return { doc: entryOf(merge(base, mine, theirs, "")), clashes };
}

// --------------------------------------------------------------- the target

/** What a suite tests, as the draft has it so far. */
export const testsPrompt = (doc: Doc): boolean => Object.hasOwn(entryOf(doc["target"]), "template");

/** The workflow's offer for the target, or for one version of it. */
export function offerFor(
  offers: readonly EvalWorkflowOffer[],
  id: string,
  version: string | undefined,
): EvalWorkflowOffer | undefined {
  const of = offers.filter((offer) => offer.id === id);
  return of.find((offer) => offer.version === version) ?? (version === undefined ? of[0] : undefined);
}

/** Every input the target and its other versions declare. The target's own declaration comes first. */
export function declaredInputs(
  offers: readonly EvalWorkflowOffer[],
): readonly (readonly [string, WorkflowInputDeclarationView])[] {
  const found = new Map<string, WorkflowInputDeclarationView>();
  for (const offer of offers) {
    for (const [name, field] of Object.entries(offer.inputSchema?.fields ?? {})) {
      if (!found.has(name)) found.set(name, field);
    }
  }
  return [...found];
}

/** The questions a trial may meet. An answer is given to every one of an id, so its options are those all have. */
export function questionsOf(
  offers: readonly EvalWorkflowOffer[],
): readonly { nodeId: string; options: readonly string[] }[] {
  const found = new Map<string, readonly string[]>();
  for (const { nodeId, options } of offers.flatMap((offer) => offer.questions)) {
    const before = found.get(nodeId);
    found.set(nodeId, before === undefined ? options : before.filter((option) => options.includes(option)));
  }
  return [...found].map(([nodeId, options]) => ({ nodeId, options }));
}

// ------------------------------------------------------------------- trials

const DEFAULT_REPEATS = 3;

/** How many trials the draft comes to, or nothing while its repeats are not a number. */
export function trialsOf(doc: Doc): { cases: number; variants: number; repeats: number; trials: number } | undefined {
  const repeats = doc["repeats"] ?? DEFAULT_REPEATS;
  if (typeof repeats !== "number" || !Number.isInteger(repeats) || repeats < 1) return undefined;
  const cases = listOf(doc["cases"]).length;
  const variants = variantsOf(doc).length;
  return { cases, variants, repeats, trials: cases * variants * repeats };
}

/**
 * Whether an experiment of this could show that one version is better, before any is started. The
 * daemon says that it could not; the reasons are the ones a start gives (`cannotCompare`).
 */
export function comparisonNote(doc: Doc, canCompare: boolean | undefined): string | undefined {
  const of = trialsOf(doc);
  if (canCompare !== false || of === undefined || of.trials === 0) return undefined;
  if (of.variants < 2) return "There is one version, so this shows how often it passes. Add a version to compare it.";
  if (doc["workspace"] === "shared")
    return "This cannot show that one version is better: the trials share a workspace, so one may affect the next.";
  return "This is too few trials to show that one version is better. Add cases or repeats.";
}

// ------------------------------------------------------------------- a start

/** A suite to begin from: the least that is one, for the person to fill in. */
export const newSuite = (): Doc => ({
  id: "",
  target: { workflow: "" },
  cases: [{ id: "case-1" }],
  graders: [{ id: "finishes", type: "outcome" }],
});

const ORDER = [
  "id",
  "name",
  "description",
  "target",
  "variants",
  "cases",
  "graders",
  "answers",
  "repeats",
  "workspace",
  "limits",
];
/** A new file's keys in the order a person would write them, and not the order they were filled in. */
export const inOrder = (doc: Doc): Doc =>
  Object.fromEntries(Object.entries(doc).sort(([a], [b]) => ORDER.indexOf(a) - ORDER.indexOf(b)));

/** The draft with a case from a run added, under an id the draft does not have. */
export function withCase(doc: Doc, item: Entry): { doc: Doc; at: number } {
  const cases = listOf(doc["cases"]);
  const taken = cases.some((held) => entryOf(held)["id"] === item["id"]);
  const added = taken ? { ...item, id: freeId(textOf(item["id"]) || "case", cases) } : item;
  /* The empty case a new suite starts with is there to be filled in, and this fills it. */
  const kept = cases.filter((held) => !same(held, { id: "case-1" }));
  return { doc: { ...doc, cases: [...kept, added] }, at: kept.length };
}
