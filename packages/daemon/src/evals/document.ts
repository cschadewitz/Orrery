/**
 * A suite's file and its document (#2476): read as it was written, and changed only where the
 * document differs, so that a suite kept by hand keeps its comments, its order and its layout.
 *
 * The difference is worked out here and not taken from the client. Cases, variants and graders are
 * matched by their id, so one that was moved keeps what was written about it. Each change is first
 * made in the text itself; where the layout does not allow that, the YAML document is changed and
 * written out again, which keeps the comments and may respace the rest. Whatever way it went, the
 * new text has to read back as exactly the document that was asked for, or it is refused.
 */
import { isDeepStrictEqual } from "node:util";
import { isAlias, isMap, isScalar, isSeq, parseDocument, stringify, type Document, type Node } from "yaml";
import { OrreryError } from "@orrery/core";
import type { ConfigEditIntent, EvalSuiteDocument } from "@orrery/protocol";
import { lowerConfigEdits } from "../config-collection-edits.js";

type Path = (string | number)[];

const FORMAT = { lineWidth: 0 } as const;
/**
 * Changes times characters. Each change made in the text reads the whole of it again, so past this
 * the file is written once from its YAML document instead.
 */
const SPLICE_BUDGET = 500_000;

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);
const idOf = (value: unknown): string | undefined =>
  isObject(value) && typeof value["id"] === "string" ? value["id"] : undefined;

const refuse = (message: string, reason: string): never => {
  throw new OrreryError("EVAL_INVALID", message, { issues: [{ path: "", message }], reason });
};

/** The file's text as a document. `undefined`: it is not one, and only an editor can put it right. */
export function readSuiteDocument(text: string, file: string): EvalSuiteDocument | undefined {
  try {
    const value: unknown = file.endsWith(".json") ? JSON.parse(text) : yamlOf(text).toJS();
    return isObject(value) ? value : undefined;
  } catch {
    // Never the parser's own words: they quote the text, which may hold a protected value.
    return undefined;
  }
}

function yamlOf(text: string): Document {
  const doc = parseDocument(text, { logLevel: "error", keepSourceTokens: true });
  if (doc.errors.length) throw new Error("not YAML");
  return doc;
}

/** The text of a new suite file, in the format its name says. */
export const newSuiteText = (document: EvalSuiteDocument, file: string): string =>
  file.endsWith(".json") ? `${JSON.stringify(document, null, 2)}\n` : stringify(document, FORMAT);

/** `text` changed to say `wanted`, and nothing else that it need not change. */
export function rewriteSuiteText(text: string, file: string, wanted: EvalSuiteDocument): string {
  const before = readSuiteDocument(text, file);
  if (before === undefined)
    return refuse("the file cannot be read as a suite, so it can only be put right by hand", "unreadable");
  if (isDeepStrictEqual(before, wanted)) return text;
  if (file.endsWith(".json")) {
    const indent = /^[{[]\r?\n([ \t]+)/.exec(text.trimStart())?.[1] ?? (text.trim().includes("\n") ? "  " : undefined);
    return JSON.stringify(inOrderOf(before, wanted), null, indent) + (/\n$/.test(text) ? "\n" : "");
  }
  const edits = changes(before, wanted, []);
  let next = text;
  try {
    if (edits.length * text.length > SPLICE_BUDGET) next = reprinted(text, edits);
    else for (const edit of edits) next = splice(next, edit) ?? reprinted(next, [edit]);
  } catch {
    next = "";
  }
  if (!isDeepStrictEqual(readSuiteDocument(next, file), wanted))
    return refuse(
      "this change cannot be made to the file without changing something else in it, such as a value used in two places. Make it in an editor",
      "layout",
    );
  return next;
}

/** The keys `before` had, in its order, then the new ones. The same for whatever is inside. */
function inOrderOf(before: unknown, wanted: unknown): unknown {
  if (Array.isArray(before) && Array.isArray(wanted)) {
    const known = new Map(before.flatMap((item) => (idOf(item) === undefined ? [] : [[idOf(item), item] as const])));
    return wanted.map((item, i) => inOrderOf(known.get(idOf(item)) ?? before[i], item));
  }
  if (!isObject(before) || !isObject(wanted)) return wanted;
  const keys = [...Object.keys(before).filter((k) => Object.hasOwn(wanted, k)), ...Object.keys(wanted)];
  return Object.fromEntries([...new Set(keys)].map((k) => [k, inOrderOf(before[k], wanted[k])]));
}

/** The edits that turn `before` into `wanted`, each worked out for the state the ones before it leave. */
function changes(before: unknown, wanted: unknown, path: Path): ConfigEditIntent[] {
  if (isDeepStrictEqual(before, wanted)) return [];
  if (isObject(before) && isObject(wanted))
    return [
      ...Object.keys(before)
        .filter((key) => !Object.hasOwn(wanted, key))
        .map((key): ConfigEditIntent => ({ kind: "remove", path: [...path, key] })),
      ...Object.entries(wanted).flatMap(([key, value]): ConfigEditIntent[] =>
        Object.hasOwn(before, key)
          ? changes(before[key], value, [...path, key])
          : [{ kind: "set", path: [...path, key], value }],
      ),
    ];
  if (Array.isArray(before) && Array.isArray(wanted)) return listChanges(before, wanted, path);
  return [{ kind: "set", path, value: wanted }];
}

function listChanges(before: unknown[], wanted: unknown[], path: Path): ConfigEditIntent[] {
  const edits: ConfigEditIntent[] = [];
  const now = [...before];
  const keyed = (list: unknown[]) => {
    const ids = list.map(idOf);
    return !ids.includes(undefined) && new Set(ids).size === ids.length;
  };
  if (keyed(before) && keyed(wanted)) {
    const ids = new Set(wanted.map(idOf));
    const had = new Set(before.map(idOf));
    // One whose id is gone where a new id now stands was renamed, unless it was moved as well.
    const renamed = (i: number) => i < wanted.length && !had.has(idOf(wanted[i]));
    for (let i = now.length - 1; i >= 0; i--)
      if (!ids.has(idOf(now[i])) && !(before.length === wanted.length && renamed(i))) {
        now.splice(i, 1);
        edits.push({ kind: "remove", path: [...path, i] });
      }
    wanted.forEach((item, i) => {
      const from = now.findIndex((n) => idOf(n) === idOf(item));
      if (from === -1 && !(i < now.length && !ids.has(idOf(now[i])))) {
        now.splice(i, 0, item);
        edits.push({ kind: "insert", path, index: i, value: item });
        return;
      }
      if (from > i) {
        now.splice(i, 0, ...now.splice(from, 1));
        edits.push({ kind: "move", path, from, to: i });
      }
      edits.push(...changes(now[i], item, [...path, i]));
      now[i] = item;
    });
    for (let i = now.length - 1; i >= wanted.length; i--) edits.push({ kind: "remove", path: [...path, i] });
    return edits;
  }
  let start = 0;
  while (start < now.length && start < wanted.length && isDeepStrictEqual(now[start], wanted[start])) start++;
  let tail = 0;
  while (
    tail < Math.min(now.length, wanted.length) - start &&
    isDeepStrictEqual(now[now.length - 1 - tail], wanted[wanted.length - 1 - tail])
  )
    tail++;
  const [had, wants] = [now.length - tail, wanted.length - tail];
  for (let i = start; i < Math.min(had, wants); i++) edits.push(...changes(now[i], wanted[i], [...path, i]));
  for (let i = had - 1; i >= Math.max(wants, start); i--) edits.push({ kind: "remove", path: [...path, i] });
  for (let i = Math.max(had, start); i < wants; i++) edits.push({ kind: "insert", path, index: i, value: wanted[i] });
  return edits;
}

/** One edit made in the text, or `undefined` where that cannot be done or does not say what it should. */
function splice(text: string, edit: ConfigEditIntent): string | undefined {
  try {
    const doc = parseDocument(text, { logLevel: "error" });
    change(doc, edit);
    const expected: unknown = doc.toJS();
    const next = lines(text, edit) ?? lowerConfigEdits(text, [edit]);
    const after = parseDocument(next, { logLevel: "error" });
    return after.errors.length === 0 && isDeepStrictEqual(after.toJS(), expected) ? next : undefined;
  } catch {
    return undefined;
  }
}

/** Text of several lines, or text in place of such, written as YAML writes it: `|` and the lines. */
function lines(text: string, edit: ConfigEditIntent): string | undefined {
  if (edit.kind !== "set" || typeof edit.value !== "string") return undefined;
  const doc = parseDocument(text, { logLevel: "error", keepSourceTokens: true });
  const key = edit.path.at(-1);
  const parent = edit.path.length > 1 ? doc.getIn(edit.path.slice(0, -1), true) : doc.contents;
  if (typeof key !== "string" || !isMap(parent) || parent.srcToken?.type !== "block-map") return undefined;
  const old = parent.get(key, true) as Node | undefined;
  if (!isScalar(old) || !old.range) return undefined;
  const block = old.type === "BLOCK_LITERAL" || old.type === "BLOCK_FOLDED";
  if (!block && !edit.value.includes("\n")) return undefined;
  const [from, to] = old.range;
  const eol = text.indexOf("\n", to);
  const rest = text.slice(to, eol === -1 ? undefined : eol);
  // A comment after the old value has nowhere to stand beside several lines.
  if (!block && rest.trim() !== "") return undefined;
  const indent = " ".repeat(parent.srcToken.indent);
  const written = stringify({ k: edit.value }, FORMAT)
    .slice("k: ".length)
    .split("\n")
    .map((line, i) => (i > 0 && line !== "" ? indent + line : line))
    .join("\n");
  return text.slice(0, from) + (block ? written : written.replace(/\n$/, "")) + text.slice(to);
}

/** The edits made to the YAML document, and that written out: comments stay, spacing may not. */
function reprinted(text: string, edits: readonly ConfigEditIntent[]): string {
  const doc = parseDocument(text, { logLevel: "error" });
  for (const edit of edits) change(doc, edit);
  return doc.toString(FORMAT);
}

/** One edit made to the YAML document, comments and all. Throws where the document has no such place. */
function change(doc: Document, edit: ConfigEditIntent): void {
  for (let i = 1; i <= edit.path.length; i++)
    if (isAlias(doc.getIn(edit.path.slice(0, i), true))) throw new Error("shared value");
  if (edit.kind === "set") {
    const old = doc.getIn(edit.path, true);
    if (isScalar(old) && !isObject(edit.value) && !Array.isArray(edit.value)) old.value = edit.value;
    else doc.setIn(edit.path, doc.createNode(edit.value, { aliasDuplicateObjects: false }));
    return;
  }
  if (edit.kind === "remove") {
    if (!doc.deleteIn(edit.path)) throw new Error("no such place");
    return;
  }
  const list = doc.getIn(edit.path, true);
  if (!isSeq(list)) throw new Error("not a list");
  if (edit.kind === "insert")
    list.items.splice(edit.index, 0, doc.createNode(edit.value, { aliasDuplicateObjects: false }));
  else list.items.splice(edit.to, 0, ...list.items.splice(edit.from, 1));
}
