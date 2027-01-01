/**
 * What Settings says about a mistake in the configuration (#2686). A daemon's message can repeat
 * what the file says, which may be private. So no message is shown as it came: one that is known is
 * said again in fixed words, with only what the schema says in them, and any other gets one sentence.
 */
import { isMap, isNode, isScalar, isSeq, LineCounter, parseDocument } from "yaml";

const OTHER = "Configuration validation refused this field. Check its value and references.";

const KINDS: Record<string, string> = {
  string: "text",
  number: "a number",
  int: "a whole number",
  boolean: "true or false",
  array: "a list",
  object: "a group of settings",
  record: "a group of settings",
  null: "nothing",
  undefined: "nothing",
};
const UNITS: Record<string, string> = { string: " characters", array: " entries" };
const LIMITS: Record<string, string> = {
  "<": "less than",
  "<=": "at most",
  ">": "more than",
  ">=": "at least",
};

/** The reasons of a schema. Each pattern takes the whole message and repeats nothing that the file gave. */
const REASONS: readonly [RegExp, (match: RegExpExecArray) => string | undefined][] = [
  [
    /^Invalid input: expected (\w+), received (\w+)$/,
    ([, expected, received]) => {
      const wanted = KINDS[expected!];
      if (!wanted) return undefined;
      if (received === "undefined") return `This is missing. Expected ${wanted}.`;
      const found = KINDS[received!];
      return found ? `Expected ${wanted}, but this is ${found}.` : `Expected ${wanted}.`;
    },
  ],
  [
    /^Too (?:big|small): expected (\w+) to (?:be|have) ([<>]=?)\s?(-?\d+(?:\.\d+)?)(?: \w+)?$/,
    ([, kind, limit, number]) => `Expected ${LIMITS[limit!]} ${number}${UNITS[kind!] ?? ""}.`,
  ],
  // The options are the schema's own.
  [
    /^Invalid option: expected one of ((?:"[\w./:-]+"\|?)+)$/,
    ([, options]) => `Expected one of: ${options!.replaceAll('"', "").split("|").join(", ")}.`,
  ],
  [
    /^Invalid discriminator value\. Expected ((?:'[\w./:-]+'(?: \| )?)+)$/,
    ([, options]) => `Expected one of: ${options!.replaceAll("'", "").split(" | ").join(", ")}.`,
  ],
  [/^Unrecognized keys?: /, () => "There is a setting here that Orrery does not know."],
  [/^Invalid key in record$/, () => "This name is not one that can be used here."],
  [/^no (agents|remotes|pools)\[\] entry has id /, ([, list]) => `This names an entry that is not under ${list}.`],
  [/^duplicate (?:remote|pool) id /, () => "Another entry has this id already."],
  [/ is listed twice(?: |$)/, () => "The same entry is listed twice."],
  [/^an ACP agent needs the command that starts it$/, () => "An ACP agent needs the command that starts it."],
  [
    /^[a-z -]+ (?:is|are) experimental and off here /,
    () => "This belongs to an experimental feature that is off. Turn the feature on under experimental first.",
  ],
  // What Apply answers about the files that the configuration names.
  [
    /^candidate assets could not be loaded; /,
    () => "A workflow or prompt template file cannot be read. Check its syntax and what it names.",
  ],
  [/^selected workflow is not registered$/, () => "The workflow named here is not configured."],
  [/^selected agent or host is not configured$/, () => "The agent or host named here is not configured."],
  [
    /^recorded workflow version has different content; /,
    () => "A workflow file has changed and still has its old version. Give it a new version.",
  ],
  [/^workflow graph or reference is invalid$/, () => "A workflow is not valid. Check its steps and what they name."],
  [
    /^Learning from finished requests runs a workflow /,
    () =>
      "Learning from finished requests runs a workflow that is not under workflows here. Orrery's own is memory-consolidate.yaml; docs/PROJECT-MEMORY.md says how to add it.",
  ],
  [/^(Host|Agent) ID is already configured\.$/, ([message]) => message],
  [
    /^Selected (?:workspace )?(host|agent) is not configured/,
    ([, what]) => `The ${what} named here is not configured.`,
  ],
];

/** The reasons of the YAML parser, which ends the first line of each with its place. */
const SYNTAX: readonly [RegExp, string][] = [
  [/^Tabs are not allowed as indentation/, "A tab is used as indentation. Use spaces."],
  [/^Map keys must be unique/, "The same key is written twice."],
  [
    /^Flow (?:sequence|map) .*must be sufficiently indented and end with a [\]}]/,
    "A list or a group is not closed, or not indented enough. Expected } or ].",
  ],
  [/^Missing closing ["']/, "A quoted text is not closed."],
  [
    /^Nested mappings are not allowed in compact mappings/,
    "There are two keys on one line. Put the second on its own line, or put quotes around a text with a colon in it.",
  ],
  [/^Plain value cannot start with/, "A text starts with a character that needs quotes around the text."],
  [/^Invalid escape sequence/, "A quoted text has a backslash that YAML does not know. Write it twice."],
];

/** One message of a daemon, in words that give nothing of the file away. */
export function configurationProblem(message: string): string {
  const first = message.split("\n", 1)[0]!;
  const place = / at line (\d+), column (\d+):?$/.exec(first);
  if (place) {
    const reason = SYNTAX.find(([pattern]) => pattern.test(first))?.[1] ?? "This is not valid YAML.";
    return `Line ${place[1]}, column ${place[2]}: ${reason}`;
  }
  if (first.startsWith("Unresolved alias ")) return "An alias (*) has no anchor (&) with its name before it.";
  for (const [pattern, say] of REASONS) {
    const match = pattern.exec(message);
    const said = match && say(match);
    if (said) return said;
  }
  return OTHER;
}

/** The path that holds `path`, as the daemon spells them, or nothing at the top. */
export const parentPath = (path: string): string => path.replace(/(?:\.[^.[\]]*|\[\d+\]|^[^.[\]]*)$/, "");

/**
 * The line of `text` that the daemon's `path` is at, or that the nearest thing that holds it is at
 * when it is missing. Nothing when a name in the file makes two places look alike.
 */
export function configurationLines(text: string): (path: string) => number | undefined {
  const lines = new LineCounter();
  const places = new Map<string, number[]>();
  let left = 20_000;
  const put = (path: string, node: unknown) => {
    const offset = isNode(node) ? node.range?.[0] : undefined;
    if (offset !== undefined) places.set(path, [...(places.get(path) ?? []), lines.linePos(offset).line]);
  };
  function walk(node: unknown, path: string): void {
    if (--left < 0) return;
    if (isMap(node))
      for (const { key, value } of node.items) {
        const name = isScalar(key) ? String(key.value) : undefined;
        if (name === undefined) continue;
        const at = path === "" ? name : `${path}.${name}`;
        put(at, key);
        walk(value, at);
      }
    else if (isSeq(node))
      node.items.forEach((item, index) => {
        put(`${path}[${index}]`, item);
        walk(item, `${path}[${index}]`);
      });
  }
  walk(parseDocument(text, { lineCounter: lines, logLevel: "silent" }).contents, "");
  return (path) => {
    for (let at = path; at !== "" && left >= 0;) {
      const found = places.get(at);
      if (found) return found.length === 1 ? found[0] : undefined;
      const parent = parentPath(at);
      if (parent === at) return undefined;
      at = parent;
    }
    return undefined;
  };
}
