/**
 * Describes every schema as data for the validation runtime (`orrery-schema`).
 *
 * A crate's schemas are one graph, written as one JSON value a line. The first line is an index: the
 * schemas with a name, the functions the graph calls, and the exported tables. Each other line is a
 * node, and a node names another by its line. Nodes that say the same are one node, except a schema
 * with a name of its own, so that code can ask whether a node is that schema, and one with a lazy schema
 * inside: two of those as one would seem to hold itself, and its JSON Schema names what does.
 */
const def = (schema) => schema._zod.def;

/** The graphs that others may point into. Any other crate gets a copy of a node it shares. */
const SHARED = ["orrery-model", "orrery-protocol"];

/** A source file's path as it is in the names of functions. */
const short = (name) => name.replace(/^packages\//, "");

/** What an `error` gives, when it is one text whatever the issue. */
function constantError(error) {
  return /^\(\) ?=> ?params(\.error)?$/.test(error.toString().trim()) ? error() : undefined;
}

class Graph {
  lines = [];
  names = {};
  functions = new Map();
  #ids = new Map();
  #same = new Map();
  #lazies = [];
  #open = new Set();
  /** The lines of the nodes that are lazy, or that have one inside. */
  #lazy = new Set();

  constructor(crate, lower, loaded, named) {
    this.crate = crate;
    this.lower = lower;
    this.loaded = loaded;
    this.named = named;
  }

  id(schema) {
    return this.#ids.get(schema);
  }

  /** The node of a schema: its line here, or `[graph, line]` for one in a lower crate. */
  visit(schema, where) {
    const known = this.#ids.get(schema);
    if (known !== undefined) return known;
    for (const [index, graph] of this.lower.entries()) {
      const id = graph.id(schema);
      if (id !== undefined) return [index, id];
    }
    if (def(schema).type === "lazy") {
      const id = this.lines.push(undefined);
      this.#ids.set(schema, id);
      this.#lazy.add(id);
      this.#lazies.push([schema, id, where]);
      return id;
    }
    if (this.#open.has(schema)) throw new Error(`${where}: a schema that holds itself without z.lazy`);
    this.#open.add(schema);
    const node = this.#node(schema, where);
    const text = JSON.stringify(node);
    this.#open.delete(schema);
    const lazy = this.#inside(node).some((place) => this.#isLazy(place));
    const own = lazy || this.named.has(schema);
    const same = own ? undefined : this.#same.get(text);
    const id = same ?? this.lines.push(text);
    if (!own) this.#same.set(text, id);
    if (lazy) this.#lazy.add(id);
    this.#ids.set(schema, id);
    return id;
  }

  /** The places of the schemas that a node is made of. */
  #inside({ k, shape = [], of, key, rest }) {
    const several = ["union", "tagged", "both", "tuple", "pipe"].includes(k);
    return [...shape.map(([, place]) => place), ...(several ? of : [of]), key, rest].filter((at) => at !== undefined);
  }

  #isLazy(place) {
    return Array.isArray(place) ? this.lower[place[0]].#isLazy(place[1]) : this.#lazy.has(place);
  }

  /** Lazy schemas are read last: what they stand for can hold them. */
  finish() {
    while (this.#lazies.length > 0) {
      const [schema, id, where] = this.#lazies.shift();
      this.lines[id - 1] = JSON.stringify({
        k: "lazy",
        of: this.visit(schema._zod.innerType, where),
        ...this.#rest(schema, where),
      });
    }
  }

  #function(fn, where) {
    const found = this.loaded.functions.get(fn);
    if (found === undefined) throw new Error(`${where}: an unknown function: ${fn.toString().slice(0, 200)}`);
    const name = short(found.name);
    this.functions.set(name, found.hash);
    if (found.captured === undefined) return { f: name };
    const values = Object.entries(found.captured).map(([key, value]) => [
      key,
      value?._zod ? { schema: this.visit(value, where) } : { value },
    ]);
    return { f: name, given: Object.fromEntries(values) };
  }

  #error(error, where) {
    if (error === undefined) return {};
    const text = constantError(error);
    const message = typeof text === "string" ? text : text?.message;
    if (message !== undefined) return { e: message };
    return { ef: this.#function(error, where).f };
  }

  #check(check, where) {
    const at = def(check);
    const more = { ...this.#error(at.error, where), ...(at.abort ? { stop: 1 } : {}) };
    if (at.when && !/_(length|size)$|_equals$/.test(at.check)) throw new Error(`${where}: a check with its own when`);
    switch (at.check) {
      case "min_length":
        return { c: "min", n: at.minimum, ...more };
      case "max_length":
        return { c: "max", n: at.maximum, ...more };
      case "length_equals":
        return { c: "len", n: at.length, ...more };
      case "greater_than":
        return { c: at.inclusive ? "gte" : "gt", n: at.value, ...more };
      case "less_than":
        return { c: at.inclusive ? "lte" : "lt", n: at.value, ...more };
      case "number_format":
        if (at.format !== "safeint") throw new Error(`${where}: number format ${at.format}`);
        return { c: "int", ...more };
      case "string_format": {
        if (at.format === "url") {
          if (at.hostname || at.normalize) throw new Error(`${where}: a url with a host name or normalize`);
          return { c: "url", ...(at.protocol ? { p: at.protocol.source, fl: at.protocol.flags } : {}), ...more };
        }
        if (at.format === "base64") return { c: "base64", ...more };
        // Zod checks these with a function besides the pattern.
        if (["base64url", "cidrv6", "ipv6", "jwt"].includes(at.format))
          throw new Error(`${where}: string format ${at.format}`);
        if (!at.pattern) throw new Error(`${where}: string format ${at.format} has no pattern`);
        return { c: "re", format: at.format, p: at.pattern.source, fl: at.pattern.flags, ...more };
      }
      case "overwrite":
        if (!/^\(?\w+\)? => \w+\.trim\(\)$/.test(at.tx.toString())) throw new Error(`${where}: overwrite ${at.tx}`);
        return { c: "trim" };
      case "custom":
        if (at.params) throw new Error(`${where}: a refinement with params`);
        if (check._zod.userFn) return { c: "issues", ...this.#function(check._zod.userFn, where), ...more };
        return {
          c: "is",
          ...this.#function(at.fn, where),
          ...(at.path?.length > 0 ? { at: at.path } : {}),
          ...more,
        };
      default:
        throw new Error(`${where}: check ${at.check}`);
    }
  }

  /** What every kind of node can have. */
  #rest(schema, where) {
    const at = def(schema);
    const checks = [...(schema._zod.traits.has("$ZodCheck") ? [schema] : []), ...(at.checks ?? [])];
    const description = schema.description;
    return {
      ...(checks.length > 0 ? { checks: checks.map((check) => this.#check(check, where)) } : {}),
      ...this.#error(at.error, where),
      ...(description === undefined ? {} : { d: description }),
      ...(schema._zod.optin === undefined ? {} : { oi: schema._zod.optin }),
      ...(schema._zod.optout === undefined ? {} : { oo: 1 }),
    };
  }

  #node(schema, where) {
    const at = def(schema);
    if (at.coerce) throw new Error(`${where}: a coerced ${at.type}`);
    const of = (inner) => this.visit(inner, where);
    const rest = () => this.#rest(schema, where);
    switch (at.type) {
      case "string":
      case "number":
      case "boolean":
      case "null":
      case "undefined":
      case "unknown":
      case "never":
      case "custom":
        return { k: at.type, ...rest() };
      case "any":
        return { k: "unknown", ...rest() };
      case "literal":
        return { k: "literal", v: values(at.values, where), ...rest() };
      case "enum":
        return { k: "enum", v: values(Object.values(at.entries), where), ...rest() };
      case "array":
        return { k: "array", of: of(at.element), ...rest() };
      case "object": {
        const other = at.catchall;
        return {
          k: "object",
          shape: Object.entries(at.shape).map(([key, inner]) => [key, of(inner)]),
          ...(other === undefined ? {} : def(other).type === "never" ? { strict: 1 } : { rest: of(other) }),
          ...rest(),
        };
      }
      case "record": {
        const keys = at.keyType._zod.values;
        if (at.mode === "loose") throw new Error(`${where}: a loose record`);
        return {
          k: "record",
          key: of(at.keyType),
          of: of(at.valueType),
          // With `partial`, the keys are only the ones allowed.
          ...(keys === undefined ? {} : at.partial ? { known: 1 } : { v: values([...keys], where) }),
          ...rest(),
        };
      }
      case "union": {
        if (at.unionFallback) throw new Error(`${where}: a union with a fallback`);
        const options = at.options.map(of);
        if (at.discriminator === undefined) return { k: "union", of: options, ...rest() };
        const tags = [];
        at.options.forEach((option, index) => {
          for (const value of option._zod.propValues[at.discriminator]) {
            if (typeof value !== "string" && typeof value !== "number" && typeof value !== "boolean")
              throw new Error(`${where}: the tag ${String(value)}`);
            tags.push([value, index]);
          }
        });
        return { k: "tagged", tag: at.discriminator, of: options, v: tags, ...rest() };
      }
      case "intersection":
        return { k: "both", of: [of(at.left), of(at.right)], ...rest() };
      case "tuple":
        if (at.rest) throw new Error(`${where}: a tuple with a rest`);
        return { k: "tuple", of: at.items.map(of), ...rest() };
      case "optional":
        return { k: "optional", of: of(at.innerType), ...rest() };
      case "nonoptional":
        return { k: "nonoptional", of: of(at.innerType), ...rest() };
      case "nullable":
        return { k: "nullable", of: of(at.innerType), ...rest() };
      case "default": {
        const value = at.defaultValue;
        if (JSON.stringify(value) === undefined) throw new Error(`${where}: a default that is not JSON`);
        return { k: "default", of: of(at.innerType), v: value, ...rest() };
      }
      case "pipe":
        return { k: "pipe", of: [of(at.in), of(at.out)], ...rest() };
      case "transform":
        return { k: "transform", ...this.#function(at.transform, where), ...rest() };
      default:
        throw new Error(`${where}: a ${at.type} schema`);
    }
  }
}

function values(list, where) {
  for (const value of list)
    if (value === undefined || typeof value === "bigint" || typeof value === "symbol")
      throw new Error(`${where}: the value ${String(value)}`);
  return list;
}

/**
 * The graphs of the crates, in the order given: lower ones first.
 * Each has its `lines`, the `ids` of its roots, and the `functions` it calls with their hashes.
 */
export function describe(types, loaded, crates) {
  const named = new Set([...types.roots.values()].map((root) => root.schema));
  const graphs = new Map();
  for (const crate of [...SHARED, ...crates.filter((name) => !SHARED.includes(name))]) {
    const lower = SHARED.slice(0, SHARED.includes(crate) ? SHARED.indexOf(crate) : SHARED.length);
    const graph = new Graph(
      crate,
      lower.map((name) => graphs.get(name)),
      loaded,
      named,
    );
    graphs.set(crate, graph);
    graph.ids = new Map();
    for (const [id, root] of types.roots) {
      if (types.crateOf(root.file) !== crate) continue;
      graph.ids.set(id, graph.visit(root.schema, id));
    }
    graph.finish();
  }
  return graphs;
}
