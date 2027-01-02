/**
 * What an agent's prompt puts in front of it of the run's files (#2770): read from `inputs`,
 * `artifacts` and `artifactsByKind` in the prompt's expressions, without running any of them.
 *
 * It goes by what an expression would print. A file's text, its front matter or the whole file count.
 * Its path, a comparison or a count do not. What depends on a value of the run, such as a condition or a
 * name picked while it runs, is a `maybe`: this does not guess. A front matter field is taken to have the
 * type its use needs. It says what the prompt is written to hold, and nothing of what an agent makes of it.
 */
import { parseExpression, type Expr } from "../expr/index.js";
import { parseTemplate, type TemplateNode } from "../template/render.js";

const ROOTS = ["inputs", "artifacts", "artifactsByKind"] as const;
type Root = (typeof ROOTS)[number];

/** 2: whenever there is such a file. 1: that cannot be told from the text. 0: not. */
export type Sight = 0 | 1 | 2;

export class ShownFiles {
  /** The names read from `inputs`, for whatever use. */
  readonly asked = new Set<string>();
  private readonly seen = new Map<Root, Map<string | undefined, Sight>>();

  of(root: Root, name: string): Sight {
    const seen = this.seen.get(root);
    return Math.max(seen?.get(undefined) ?? 0, seen?.get(name) ?? 0) as Sight;
  }

  /** At most: of any file there is. */
  any(): Sight {
    const all = [...this.seen.values()];
    if (all.some((seen) => seen.get(undefined) === 2)) return 2;
    return all.length ? 1 : 0;
  }

  show(root: Root, name: string | undefined, sight: Sight): void {
    const seen = this.seen.get(root) ?? new Map<string | undefined, Sight>();
    seen.set(name, Math.max(seen.get(name) ?? 0, sight) as Sight);
    this.seen.set(root, seen);
  }
}

/** Something from the run's files that an expression can give. */
interface Part {
  root: Root;
  /** Without one: each of them, or one that is not known. */
  name?: string | undefined;
  /**
   * `map` is a root itself, `files` a list of its files, `pair` a name with its file. Of a file, `text`
   * is its content, `front` its front matter, `field` something in that. `some` holds any of these.
   */
  shape: "map" | "files" | "pair" | "file" | "text" | "front" | "field" | "some";
  sure: boolean;
  /** How many of the conditions around it were left behind when a loop named it. */
  from: number;
}

/** Deeper than this, an expression or a block is not read. An `a + b + …` is as deep as it is long. */
const MAX_DEPTH = 200;

const MAX_PARTS = 100;

const unsure = (parts: Part[]): Part[] => parts.map((part) => ({ ...part, sure: false }));
const some = (parts: Part[], sure = true): Part[] =>
  parts.map((part) => ({ ...part, shape: "some", sure: part.sure && sure }));
/** As part of a longer text, where an object is only `[object Object]`. */
const inText = (parts: Part[]): Part[] => parts.filter(({ shape }) => ["text", "field", "some"].includes(shape));
const unknown = (): Part[] => ROOTS.map((root) => ({ root, shape: "some", sure: false, from: 0 }));

/** Each once. Past a limit only their roots, since a loop can repeat a list that holds itself. */
function once(parts: Part[]): Part[] {
  const each = new Map(parts.map((part) => [JSON.stringify([part.root, part.name, part.shape, part.sure]), part]));
  return each.size > MAX_PARTS ? unknown() : [...each.values()];
}

/** Functions that tell something about a value and not the value. */
const ABOUT = ["len", "exists", "empty", "bool", "count", "all", "any", "keys", "range"];

export function shownFiles(prompt: string): ShownFiles {
  const shown = new ShownFiles();
  const loops = new Map<string, Part[]>();
  /** For each block around the text: the files it is there for, whenever there is one. */
  const around: Part[][] = [];

  const meets = (condition: Part[], part: Part) =>
    condition.some(({ root, shape, name }) => root === part.root && (shape === "map" || name === part.name));
  const settled = (part: Part) => part.sure && around.slice(part.from).every((condition) => meets(condition, part));
  /** Of a condition, what makes it true by being there. */
  const there = (parts: Part[]) =>
    parts.filter((part) => ["map", "file", "text"].includes(part.shape) && settled(part));

  /** `key` of each. Without one, which is not known. */
  const get = (parts: Part[], key: string | undefined): Part[] =>
    parts.flatMap((part): Part[] => {
      const dim = { ...part, sure: part.sure && key !== undefined };
      switch (part.shape) {
        case "map":
          if (key !== undefined && part.root === "inputs") shown.asked.add(key);
          return [{ ...dim, name: key, shape: "file" }];
        case "files":
          return key === "length" ? [] : [{ ...part, shape: "file", sure: false }];
        case "pair":
          return key === undefined || key === "1" ? [{ ...dim, shape: "file" }] : [];
        case "file":
          if (key === undefined) return some([dim]);
          return key === "content" ? [{ ...part, shape: "text" }] : key === "data" ? [{ ...part, shape: "front" }] : [];
        case "front":
          return [{ ...part, shape: "field" }];
        case "field":
          return [{ ...part, sure: part.sure && key !== "length" }];
        case "some":
          return unsure([part]);
        default:
          return [];
      }
    });

  const read = (e: Expr, depth: number): Part[] => {
    if (depth > MAX_DEPTH) return unknown();
    const of = (next: Expr) => read(next, depth + 1);
    const under = (condition: Part[], parts: Part[]) =>
      parts.map((part) => ({ ...part, sure: part.sure && meets(condition, part) }));
    switch (e.t) {
      case "ident": {
        const root = ROOTS.find((root) => root === e.name);
        return loops.get(e.name) ?? (root ? [{ root, shape: "map", sure: true, from: 0 }] : []);
      }
      case "member":
        return get(of(e.obj), e.prop);
      case "index": {
        const parts = of(e.obj);
        of(e.idx);
        const key = e.idx.t === "lit" ? e.idx.v : undefined;
        return get(parts, typeof key === "string" || typeof key === "number" ? String(key) : undefined);
      }
      case "list":
        return some(e.items.flatMap(of));
      case "unary":
        return some(e.op === "-" ? inText(of(e.x)) : (of(e.x), []), false);
      case "cond": {
        const condition = when(e.c, depth + 1);
        const then = under(condition, of(e.a));
        return [...then, ...unsure(of(e.b))];
      }
      case "bin": {
        if (e.op === "&&") return under(when(e.l, depth + 1), of(e.r));
        const l = of(e.l);
        const r = of(e.r);
        if (e.op === "||") return [...l, ...unsure(r)];
        if (e.op === "+") return [...inText(l), ...inText(r)];
        return ["-", "*", "/", "%"].includes(e.op) ? some(inText([...l, ...r]), false) : [];
      }
      case "call":
        return call(e.fn, e.args, e.args.map(of));
      default:
        return [];
    }
  };

  const call = (fn: string, args: Expr[], parts: Part[][]): Part[] => {
    const [first = [], ...rest] = parts;
    if (ABOUT.includes(fn)) return [];
    switch (fn) {
      case "default":
        return [...first, ...unsure(rest.flat())];
      case "str":
      case "json":
        return some(first);
      case "lower":
      case "upper":
      case "trim":
        return inText(first);
      case "values":
        return first.flatMap((part): Part[] =>
          part.shape === "text" ? [] : part.shape === "map" ? [{ ...part, shape: "files" }] : some([part]),
        );
      case "join":
        return inText(first).map((part) => ({ ...part, sure: part.sure && part.shape === "field" }));
      case "pluck": {
        const key = args[1]?.t === "lit" && typeof args[1].v === "string" ? args[1].v : undefined;
        return first.flatMap((part) =>
          part.shape === "files" ? get([{ ...part, shape: "file" }], key) : some([part], false),
        );
      }
      case "first":
      case "last":
        return first.flatMap((part) => (part.shape === "files" ? get([part], undefined) : some([part], false)));
      default:
        return some(parts.flat(), false);
    }
  };

  /** What `e`, as a condition, is true for by being there: `inputs.x`, `exists(inputs.x)`, `!empty(inputs.x)`. */
  const when = (e: Expr, depth: number): Part[] => {
    const asks = e.t === "unary" && e.op === "!" && e.x.t === "call" && e.x.fn === "empty" ? e.x : e;
    const named = asks.t === "call" && (asks !== e || asks.fn === "exists") ? asks.args[0] : undefined;
    return there(read(named ?? e, depth));
  };

  /** What a loop over `part` names each time. An object gives pairs of a key and its value. */
  const each = (part: Part): Part[] => {
    const item = { ...part, sure: settled(part), from: around.length + 1 };
    switch (part.shape) {
      case "map":
        return [{ ...item, shape: "pair" }];
      case "files":
        return [{ ...item, shape: "file" }];
      case "field":
        return [item];
      case "text":
        return [];
      default:
        return some([item], false);
    }
  };

  const parsed = <T>(src: string, use: (e: Expr) => T[]): T[] => {
    let e: Expr;
    try {
      e = parseExpression(src);
    } catch {
      return []; // The validator says what is wrong with it.
    }
    return use(e);
  };
  const print = (parts: Part[]) => {
    for (const part of parts) shown.show(part.root, part.name, settled(part) ? 2 : 1);
  };
  const block = (nodes: TemplateNode[], condition: Part[]) => {
    around.push(condition);
    if (around.length > MAX_DEPTH) print(unknown());
    else walk(nodes);
    around.pop();
  };
  const walk = (nodes: TemplateNode[]): void => {
    for (const node of nodes) {
      if (node.t === "expr") print(parsed(node.src, (e) => read(e, 0)));
      // The text of a partial is not read here.
      if (node.t === "partial") print(unknown());
      if (node.t === "if") {
        block(
          node.then,
          parsed(node.cond, (e) => when(e, 0)),
        );
        block(node.else, []);
      }
      if (node.t === "each") {
        const items = once(parsed(node.src, (e) => read(e, 0)).flatMap(each));
        const before = new Map(loops);
        loops.set(node.itemVar, items);
        if (node.indexVar) loops.set(node.indexVar, []);
        block(node.body, []);
        loops.clear();
        for (const [name, parts] of before) loops.set(name, parts);
      }
    }
  };
  let nodes: TemplateNode[] = [];
  try {
    nodes = parseTemplate(prompt);
  } catch {
    // The validator says what is wrong with it.
  }
  walk(nodes);
  return shown;
}
