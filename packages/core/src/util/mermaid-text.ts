/**
 * Text in a Mermaid flowchart (#1315): the one place user-authored labels, conditions, node ids and titles are
 * written into an exported diagram, so that what a person typed is shown as text and never read as Mermaid syntax.
 *
 * - Label text goes inside a double-quoted Mermaid string. Letters, digits, spaces and plain punctuation are kept
 *   as they are; every other character becomes Mermaid's numeric entity code (`#35;` for `#`), which Mermaid turns
 *   back into that character when it draws the label. A line break becomes `<br/>`, the only markup this writes.
 * - A node id is kept when Mermaid reads it as a plain id, and is otherwise given a stable stand-in.
 * - A title is written as a YAML double-quoted scalar when it is not a plain one.
 */

/** Characters a quoted Mermaid string keeps as they are. Everything else is written as an entity code. */
const PLAIN = /[\p{L}\p{N} .,:!?'()[\]{}+\-*/=_@$^~]/u;
const LINE_BREAK = /\r\n|\r|\n/;

/** The inside of a quoted Mermaid string that shows `text`: no `"`, no `#…;`, no markup but `<br/>`. */
export function mermaidText(text: string): string {
  return text
    .split(LINE_BREAK)
    .map((line) => {
      let out = "";
      for (const ch of line) out += PLAIN.test(ch) ? ch : `#${ch.codePointAt(0)};`;
      return out;
    })
    .join("<br/>");
}

/** `text` as a quoted Mermaid string, for a node shape or an edge label. */
export function mermaidString(text: string): string {
  return `"${mermaidText(text)}"`;
}

/** Words a flowchart reads as its own syntax, in any case, so never as a node id. */
const RESERVED = new Set([
  "end",
  "graph",
  "flowchart",
  "subgraph",
  "direction",
  "style",
  "linkstyle",
  "class",
  "classdef",
  "click",
  "call",
  "href",
  "default",
  "interpolate",
]);

/**
 * Whether Mermaid reads `id` as a plain node id: word characters, single hyphens between them (never two, which
 * start an arrow, and never at either end), not starting with a hyphen-led arrow head, and not a keyword.
 */
function plainId(id: string): boolean {
  return /^[A-Za-z0-9_]+(?:-[A-Za-z0-9_]+)*$/.test(id) && !/^[ox]-/i.test(id) && !RESERVED.has(id.toLowerCase());
}

/**
 * Node ids for a diagram: each id maps to itself when Mermaid reads it as a plain id, and otherwise to a stand-in
 * made of word characters that no other node uses. The same id always gets the same answer within one diagram.
 */
export function mermaidIds(ids: Iterable<string>): (id: string) => string {
  const idFor = mermaidKeyedIds([...ids].map((id) => [id, id] as const));
  return (id) => idFor(id, id);
}

/**
 * Node ids for a diagram whose nodes come from more than one kind of thing (#1459), so two different nodes can
 * want the same id. Each entry is a node's own key and the id it would like. Every key gets a different node id:
 * the id it would like when Mermaid reads that as a plain id and no node listed earlier wants it, and otherwise a
 * stand-in made of word characters that no other node uses. The same key always gets the same answer.
 */
export function mermaidKeyedIds<K>(
  entries: Iterable<readonly [key: K, wanted: string]>,
): (key: K, wanted: string) => string {
  const known = [...entries];
  const used = new Set<string>();
  const given = new Map<K, string>();
  const idFor = (key: K, wanted: string): string => {
    const seen = given.get(key);
    if (seen !== undefined) return seen;
    let out = wanted;
    if (!plainId(wanted) || used.has(wanted)) {
      const base = `${wanted.replace(/[^A-Za-z0-9_]/g, "_") || "node"}_n`;
      out = base;
      for (let i = 2; used.has(out) || !plainId(out); i++) out = `${base}${i}`;
    }
    used.add(out);
    given.set(key, out);
    return out;
  };
  // Plain ids first, so a stand-in never takes an id a node already has; the first key to want one gets it.
  for (const [key, wanted] of known) if (plainId(wanted) && !used.has(wanted)) idFor(key, wanted);
  for (const [key, wanted] of known) idFor(key, wanted);
  return idFor;
}

/** A diagram title for the `title:` line of Mermaid's front matter: plain text as it is, anything else quoted. */
export function mermaidTitle(title: string): string {
  const oneLine = joinLines(title);
  if (/^[\p{L}\p{N}][\p{L}\p{N} .,()/+_-]*$/u.test(oneLine) && !oneLine.endsWith(" ")) return oneLine;
  return JSON.stringify(oneLine);
}

const WHITESPACE = /\s/u;
/**
 * `text` on one line: each line break, with the whitespace around it, becomes one space. A single pass, each
 * character read once and moved at most once, so its work is linear in `text` even for long runs of whitespace.
 */
function joinLines(text: string): string {
  const out: string[] = [];
  let i = 0;
  while (i < text.length) {
    const ch = text[i]!;
    if (ch !== "\n" && ch !== "\r") {
      out.push(ch);
      i++;
      continue;
    }
    while (out.length > 0 && WHITESPACE.test(out[out.length - 1]!)) out.pop();
    out.push(" ");
    while (i < text.length && WHITESPACE.test(text[i]!)) i++;
  }
  return out.join("");
}
