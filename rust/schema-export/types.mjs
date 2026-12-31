/**
 * What Rust type each schema has. The rules are in README.md; other pieces write code against them.
 */
import { UNREACHED, PACKAGES } from "./load.mjs";
import { declarations, field, pascal, serdeCamel } from "./names.mjs";

const prim = (name) => ({ k: "prim", name });
export const STRING = prim("String");
export const INTEGER = prim("i64");
export const FLOAT = prim("f64");
export const BOOL = prim("bool");
export const VALUE = prim("Value");
export const optional = (of) => ({ k: "opt", of });
const vector = (of) => ({ k: "vec", of });
const ref = (decl) => ({ k: "ref", decl });

/** A type as text that is equal for equal types. */
export function typeKey(type) {
  switch (type.k) {
    case "prim":
      return type.name;
    case "vec":
    case "opt":
      return `${type.k}<${typeKey(type.of)}>`;
    case "map":
      return `map<${typeKey(type.key)},${typeKey(type.of)}>`;
    case "tuple":
      return `(${type.of.map(typeKey).join()})`;
    default:
      return `#${type.decl.id}`;
  }
}

/** Functions whose result has another type than what goes in. The value names the schema that has it. */
const TRANSFORMED = new Map([
  ["packages/core/src/model/run.ts#toGateOption", "packages/core/src/model/run.ts#GateOptionObjectSchema"],
]);

/** `z.custom` checks: Zod does not know the type, the TypeScript does. */
const CUSTOM = new Map([
  [
    "packages/core/src/model/workflow.ts#hookListField",
    (types) => vector(types.resolveNamed("packages/core/src/hooks/definition.ts#HookDefinitionSchema")),
  ],
  ["packages/protocol/src/request-submission.ts#RequestsSubmitResultSchema", () => STRING],
]);

/** Variant names where the rules give a poor one: by the union's name, in the order of its options. */
const VARIANTS = new Map([
  ["SessionConfigOptionSelectOptions", ["Options", "Groups"]],
  ["WorkstreamSummary", ["Available", "Stale", "Unavailable"]],
  ["Verdict", ["Allow", "Other"]],
]);

/** Event unions whose payload types stand without the union's name in front. */
const PLAIN_PAYLOADS = new Set(["OrreryEvent"]);

const instances = new WeakMap();
let nextInstance = 1;
const instance = (value) => {
  let id = instances.get(value);
  if (id === undefined) instances.set(value, (id = nextInstance++));
  return id;
};

const def = (schema) => schema._zod.def;
const isInteger = (schema) =>
  (def(schema).checks ?? []).some((check) => check._zod.def.check === "number_format") ||
  def(schema).check === "number_format";

/** Goes through what changes no type but optionality. */
export function strip(schema) {
  let at = schema;
  for (;;) {
    const { type } = def(at);
    if (type === "lazy") at = at._zod.innerType;
    else if (["optional", "nullable", "default", "prefault", "readonly", "catch", "nonoptional"].includes(type))
      at = def(at).innerType;
    else return at;
  }
}
const unlazy = (schema) => {
  let at = schema;
  while (def(at).type === "lazy") at = at._zod.innerType;
  return at;
};

export class Types {
  decls = [];
  warnings = [];
  #named = new Map();
  #roots = new Map();
  #rootInstances = new Set();
  #names = new Map();
  #files = new Map();

  constructor({ modules, functions, docs }, crateOf) {
    this.functions = functions;
    this.docs = docs;
    this.crateOf = crateOf;
    for (const [file, names] of modules) {
      if (UNREACHED.has(file)) continue;
      const info = declarations(file);
      this.#files.set(file, info);
      for (const name of info.order) {
        let value;
        try {
          value = names[name]();
        } catch {
          continue;
        }
        this.#collect(file, info, name, value, info.exported.has(name) ? 2 : 0);
      }
    }
    // A package at a time, lowest first: no name in a higher package may claim a type in a lower one.
    for (const name of PACKAGES) {
      const roots = [...this.#roots.values()].filter(({ file }) => file.startsWith(`packages/${name}/`));
      // A schema of its own has the first claim to a name, before a table that also holds it.
      for (const root of roots) if (root.path.length === 0) this.#announce(root);
      for (const root of roots) if (root.path.length > 0) this.#announce(root);
      for (const root of roots) this.#define(root);
    }
  }

  /** A schema, or the schemas in an exported table of them, such as one for each hook event. */
  #collect(file, info, name, value, depth, path = []) {
    if (value === null || typeof value !== "object") return;
    if (value._zod?.def !== undefined) {
      this.#roots.set([`${file}#${name}`, ...path].join("/"), { file, name, path, schema: value, info });
      this.#rootInstances.add(value);
      return;
    }
    if (depth === 0 || Object.getPrototypeOf(value) !== Object.prototype) return;
    for (const [key, inner] of Object.entries(value)) this.#collect(file, info, name, inner, depth - 1, [...path, key]);
  }

  get roots() {
    return this.#roots;
  }
  file(name) {
    return this.#files.get(name);
  }

  resolveNamed(id) {
    const root = this.#roots.get(id);
    if (root === undefined) throw new Error(`no schema ${id}`);
    return this.resolve(root.schema, this.#hint(root));
  }

  #hint({ file, name, path, info }) {
    const own = pascal(name.replace(/(Schema|_SCHEMAS|Contracts|_CONTRACTS)$/, ""));
    const type = path.length > 0 ? own + path.map(pascal).join("") : (info.types.get(name) ?? own);
    return {
      name: type,
      file,
      crate: this.crateOf(file),
      exported: info.exported.has(name) || info.exported.has(type),
      constant: name,
    };
  }

  /** Two schemas with one key have one Rust type. */
  key(schema) {
    const at = def(schema);
    switch (at.type) {
      case "object": {
        const extra = at.catchall && def(at.catchall).type !== "never" ? `+${instance(at.catchall)}` : "";
        // Objects without fields have nothing in common but that.
        if (Object.keys(at.shape).length === 0) return `empty:${instance(at.shape)}`;
        return `object:${Object.entries(at.shape)
          .map(([name, of]) => `${name}=${instance(of)}`)
          .join()}${extra}`;
      }
      case "enum": {
        const values = Object.values(at.entries);
        const source = at.source;
        const same =
          Array.isArray(source) && source.length === values.length && source.every((v, i) => v === values[i]);
        return `enum:${instance(same ? source : at.entries)}`;
      }
      case "literal":
        return `literal:${instance(at.values)}`;
      case "union":
        return `union:${at.options.map(instance).join()}`;
      case "intersection":
        return `intersection:${instance(at.left)},${instance(at.right)}`;
      default:
        return undefined;
    }
  }

  /** The option a transform makes something into, when it is another option of the same union. */
  #transformed(option) {
    const at = def(option);
    if (at.type !== "pipe" || def(at.out).type !== "transform") return undefined;
    const other = TRANSFORMED.get(this.functions.get(def(at.out).transform)?.name);
    return other && this.#roots.get(other).schema;
  }

  /** The schema a name stands for: the object, enum or union inside its wrappers. */
  #core(schema) {
    let at = strip(schema);
    while (def(at).type === "pipe") {
      const { in: input, out } = def(at);
      at = strip(def(out).type === "transform" ? input : out);
    }
    if (def(at).type === "union") {
      const shape = this.classify(at);
      if (shape.kind === "one") return this.#core(shape.of);
      if (!["enum", "tagged", "untagged"].includes(shape.kind)) return undefined;
    }
    return ["object", "enum", "union", "intersection"].includes(def(at).type) ? at : undefined;
  }

  #announce(root) {
    const core = this.#core(root.schema);
    if (core === undefined) return;
    const key = this.key(core);
    if (this.#named.has(key)) return;
    const doc = root.path.length === 0 ? root.info.docs.get(root.name) : undefined;
    const decl = this.#declare(this.#hint(root), doc);
    decl.schema = core;
    this.#named.set(key, decl);
  }

  #define(root) {
    const hint = this.#hint(root);
    // The items of a named list or record cannot have its name, which is the list's own.
    const items = { array: "Item", record: "Value" }[def(strip(root.schema)).type] ?? "";
    const type = this.resolve(root.schema, { ...hint, name: `${hint.name}${items}` });
    root.type = type;
    root.hint = hint;
    const { info, name, file } = root;
    if (root.path.length > 0) return;
    const wanted = [];
    const inner = type.k === "opt" ? type.of : type;
    const known = inner.k === "ref" && inner.decl.name === hint.name && inner.decl.file === file;
    if (!known && (info.types.has(name) || info.exported.has(name))) wanted.push(hint.name);
    for (const [alias, of] of info.extra) if (of === name) wanted.push(alias);
    for (const alias of wanted) {
      const decl = this.#declare({ ...hint, name: alias, exported: hint.exported }, info.docs.get(name));
      decl.kind = "alias";
      decl.type = inner.k === "ref" ? inner : type;
    }
  }

  #declare(hint, doc) {
    let { name } = hint;
    const scope = hint.exported ? hint.crate : hint.file;
    const taken = (candidate) =>
      this.#names.has(`${hint.crate}:${candidate}`) || this.#names.has(`${hint.file}:${candidate}`);
    if (taken(name)) {
      const first = this.#names.get(`${hint.crate}:${name}`) ?? this.#names.get(`${hint.file}:${name}`);
      let next = 2;
      while (taken(`${name}${next}`)) next += 1;
      const renamed = `${name}${next}`;
      if (hint.exported) this.warnings.push(`${hint.file}: ${name} is taken by ${first.file}; this one is ${renamed}`);
      name = renamed;
    }
    const decl = {
      id: this.decls.length,
      name,
      file: hint.file,
      crate: hint.crate,
      exported: hint.exported,
      constant: hint.constant,
      doc,
      kind: undefined,
    };
    this.decls.push(decl);
    this.#names.set(`${scope}:${name}`, decl);
    return decl;
  }

  /** The declaration for a schema, defined once, under its own name or the name its place gives it. */
  #decl(schema, hint, doc, fill) {
    const key = this.key(schema);
    let decl = this.#named.get(key);
    if (decl === undefined) {
      const same = this.#names.get(`${hint.crate}:${hint.name}`);
      // A factory called twice for one thing gives two schemas, but one type.
      if (same?.schema && same.file === hint.file && this.#outline(same.schema) === this.#outline(schema)) decl = same;
      else decl = this.#declare({ ...hint, constant: undefined }, doc);
      decl.schema ??= schema;
      this.#named.set(key, decl);
    }
    if (decl.kind === undefined) {
      decl.kind = "open";
      fill(decl, { ...hint, name: decl.name, file: decl.file, crate: decl.crate, exported: decl.exported });
    }
    return ref(decl);
  }

  resolve(schema, hint, doc) {
    const at = def(schema);
    switch (at.type) {
      case "string":
        return STRING;
      case "number":
        return isInteger(schema) ? INTEGER : FLOAT;
      case "boolean":
        return BOOL;
      case "unknown":
      case "any":
        return VALUE;
      case "literal": {
        const [first] = at.values;
        if (at.values.every((v) => typeof v === "string"))
          return this.#decl(schema, hint, doc, (decl) => {
            decl.kind = "enum";
            decl.values = at.values;
          });
        if (typeof first === "boolean") return BOOL;
        if (typeof first === "number") return at.values.every(Number.isInteger) ? INTEGER : FLOAT;
        return VALUE;
      }
      case "enum":
        return this.#decl(schema, hint, doc, (decl) => {
          decl.kind = "enum";
          decl.values = Object.values(at.entries);
        });
      case "array":
        return vector(this.resolve(at.element, hint, doc));
      case "record": {
        const key = this.resolve(at.keyType, { ...hint, name: `${hint.name}Key` });
        return { k: "map", key: key.k === "ref" ? key : STRING, of: this.resolve(at.valueType, hint, doc) };
      }
      case "tuple":
        return {
          k: "tuple",
          of: at.items.map((item, index) => this.resolve(item, { ...hint, name: `${hint.name}${index + 1}` })),
        };
      case "optional":
      case "nullable": {
        const inner = this.resolve(at.innerType, hint, doc);
        return inner.k === "opt" ? inner : optional(inner);
      }
      case "default":
      case "prefault":
      case "nonoptional": {
        const inner = this.resolve(at.innerType, hint, doc);
        return inner.k === "opt" && def(strip(at.innerType)).type !== "null" ? inner.of : inner;
      }
      case "readonly":
      case "catch":
        return this.resolve(at.innerType, hint, doc);
      case "lazy":
        return this.resolve(schema._zod.innerType, hint, doc);
      case "pipe": {
        if (def(at.out).type !== "transform") return this.resolve(at.out, hint, doc);
        const name = this.functions.get(def(at.out).transform)?.name;
        const other = TRANSFORMED.get(name);
        return other ? this.resolveNamed(other) : this.resolve(at.in, hint, doc);
      }
      case "custom": {
        const name = this.functions.get(at.fn)?.name;
        const custom = CUSTOM.get(name);
        if (custom) return custom(this);
        this.warnings.push(`${hint.file}: ${name ?? "a custom schema"} has no type of its own; it is a Value`);
        return VALUE;
      }
      case "transform":
        return VALUE;
      case "object":
        return this.#decl(schema, hint, doc, (decl, own) => this.#struct(decl, own, [schema]));
      case "intersection": {
        const parts = [unlazy(at.left), unlazy(at.right)];
        return this.#decl(schema, hint, doc, (decl, own) => this.#struct(decl, own, parts));
      }
      case "union":
        return this.#union(schema, hint, doc);
      default:
        throw new Error(`${hint.file}: no Rust type for a ${at.type} schema (${hint.name})`);
    }
  }

  /** What is written above a field. Shapes share fields (`id: IdSchema`), so of the shapes that write this one,
   *  the one that has most in common with `shape` tells. */
  #fieldDoc(key, schema, shape) {
    let best;
    for (const written of this.docs.get(schema) ?? []) {
      if (written.key !== key) continue;
      const fields = Object.entries(written.shape);
      const share = fields.filter(([name, field]) => shape[name] === field).length / fields.length;
      if (best === undefined || share > best.share) best = { doc: written.doc ?? undefined, share };
    }
    return best?.doc;
  }

  /** One field of `shape`: its type, and whether it can be left out. */
  field(key, schema, hint, shape) {
    const doc = this.#fieldDoc(key, schema, shape);
    const name = field(key);
    const snake = name.replace(/^r#/, "");
    const out = { key, name, snake, camel: serdeCamel(snake) === key, doc, optional: false };
    let at = schema;
    let decided = false;
    for (;;) {
      const { type } = def(at);
      if (type === "optional") {
        if (!decided) out.optional = true;
        decided = true;
      } else if (type === "default" || type === "prefault") {
        if (!decided) out.default = { value: def(at).defaultValue };
        decided = true;
      } else if (type === "lazy") {
        // A named schema keeps its name: the loop only looks for wrappers around it.
        const inner = at._zod.innerType;
        if (!["optional", "default"].includes(def(inner).type)) break;
        at = inner;
        continue;
      } else if (type !== "readonly") break;
      at = def(at).innerType;
    }
    const inner = unlazy(at);
    const kind = def(inner).type;
    if (kind === "undefined" || kind === "never") return undefined;
    if (kind === "literal" && def(inner).values.length === 1) {
      const [value] = def(inner).values;
      if (!out.optional) return { ...out, constant: value };
      if (value === true) return { ...out, type: BOOL, flag: true };
    }
    if (kind === "union") {
      const shape = this.classify(inner);
      if (shape.undefined && !out.optional) out.optional = true;
      if (shape.kind === "none") return undefined;
    }
    const type = this.resolve(at, { ...hint, name: `${hint.name}${pascal(key)}` }, doc);
    if (type.k === "opt") {
      out.nullable = true;
      return { ...out, type: type.of };
    }
    return { ...out, type };
  }

  #struct(decl, hint, parts) {
    const fields = new Map();
    let extra;
    for (const part of parts) {
      const { shape, catchall } = def(part);
      for (const [key, schema] of Object.entries(shape)) {
        const made = this.field(key, schema, hint, shape);
        if (made && !(fields.has(key) && fields.get(key).type)) fields.set(key, made);
      }
      if (catchall && def(catchall).type !== "never")
        extra = this.resolve(catchall, { ...hint, name: `${hint.name}Extra` });
    }
    const used = new Map();
    for (const item of fields.values()) {
      const count = used.get(item.name) ?? 0;
      used.set(item.name, count + 1);
      if (count > 0) item.name = `${item.name}_${count + 1}`;
    }
    decl.fields = [...fields.values()];
    if (extra) decl.extra = extra;
    decl.kind = "struct";
  }

  /** The values a field can have in one option of a union, when there are only a few. */
  #tags(option, key) {
    const at = def(option);
    if (at.type === "object") {
      const schema = at.shape[key];
      if (schema === undefined) return undefined;
      const inner = unlazy(schema);
      if (def(inner).type === "literal") return def(inner).values;
      if (def(inner).type === "enum") return Object.values(def(inner).entries);
      return undefined;
    }
    if (at.type === "union") {
      const all = at.options.map((inner) => this.#tags(strip(inner), key));
      return all.every(Boolean) ? [...new Set(all.flat())] : undefined;
    }
    if (at.type === "intersection") return this.#tags(unlazy(at.left), key) ?? this.#tags(unlazy(at.right), key);
    return undefined;
  }

  /** What kind of Rust type a union is. Looks at its options, and resolves none. */
  classify(schema) {
    const at = def(schema);
    const out = { null: false, undefined: false, options: [] };
    const add = (given) => {
      const option = this.#transformed(given) ?? given;
      if (out.options.includes(option)) return;
      const inner = strip(option);
      const { type } = def(inner);
      if (type === "null") out.null = true;
      else if (type === "undefined") out.undefined = true;
      else if (type === "union" && !this.#rootInstances.has(option) && !this.#rootInstances.has(inner)) {
        if (def(inner).discriminator && def(inner).discriminator !== at.discriminator) out.options.push(option);
        else def(inner).options.forEach(add);
      } else out.options.push(option);
    };
    at.options.forEach(add);
    if (out.options.length === 0) return { ...out, kind: "none" };
    const inners = out.options.map((option) => strip(option));
    const kinds = inners.map((inner) => def(inner).type);
    if (["string", "number", "boolean", "array", "record"].every((kind) => kinds.includes(kind)))
      return { kind: "json", options: [], null: false, undefined: out.undefined };
    if (out.options.length === 1) return { ...out, kind: "one", of: out.options[0] };
    const texts = inners.map((inner) => {
      const { type, values, entries } = def(inner);
      if (type === "literal" && values.every((v) => typeof v === "string")) return values;
      if (type === "enum") return Object.values(entries);
      return undefined;
    });
    if (texts.every(Boolean)) return { ...out, kind: "enum", values: [...new Set(texts.flat())] };
    if (texts.every((text, index) => text || kinds[index] === "string")) return { ...out, kind: "string" };
    if (inners.every((inner) => def(inner).type === "number" || typeof def(inner).values?.[0] === "number"))
      return { ...out, kind: "number", integer: inners.every((inner) => def(inner).values || isInteger(inner)) };
    if (inners.every((inner) => typeof def(inner).values?.[0] === "boolean")) return { ...out, kind: "boolean" };
    const objects = kinds.every((kind) => ["object", "union", "intersection"].includes(kind));
    if (objects) {
      const first = inners.find((inner) => def(inner).type === "object");
      const keys = at.discriminator ? [at.discriminator] : first ? Object.keys(def(first).shape) : [];
      for (const key of keys) {
        const tags = inners.map((inner) => this.#tags(inner, key));
        const open = tags.findIndex((tag) => tag === undefined);
        if (open >= 0 && (open !== tags.length - 1 || tags.length < 3)) continue;
        const known = tags.filter(Boolean).flat();
        if (new Set(known).size === known.length) return { ...out, kind: "tagged", key, tags };
      }
    }
    return { ...out, kind: "untagged" };
  }

  #union(schema, hint, doc) {
    const shape = this.classify(schema);
    const wrap = (type) => (shape.null ? optional(type) : type);
    switch (shape.kind) {
      case "none":
        return VALUE;
      case "json":
        return VALUE;
      case "one":
        return wrap(this.resolve(shape.of, hint, doc));
      case "string":
        return wrap(STRING);
      case "number":
        return wrap(shape.integer ? INTEGER : FLOAT);
      case "boolean":
        return wrap(BOOL);
      default:
    }
    return wrap(
      this.#decl(schema, hint, doc, (decl, own) => {
        if (shape.kind === "enum") {
          decl.kind = "enum";
          decl.values = shape.values;
          decl.from = shape.options
            .filter((option) => def(strip(option)).type === "enum")
            .map((option) => this.resolve(option, { ...own, name: `${own.name}Known` }).decl);
        } else if (shape.kind === "tagged") this.#tagged(decl, own, shape);
        else this.#untagged(decl, own, shape);
      }),
    );
  }

  /** The structure of a schema, without its checks: equal text means equal types. */
  #outline(schema, seen = new Set()) {
    if (seen.has(schema) || (seen.size > 0 && this.#rootInstances.has(schema))) return `@${instance(schema)}`;
    const at = def(schema);
    const inside = new Set([...seen, schema]);
    const go = (inner) => this.#outline(inner, inside);
    switch (at.type) {
      case "object":
        return `{${Object.entries(at.shape).map(([key, of]) => `${key}:${go(of)}`)}|${at.catchall ? go(at.catchall) : ""}}`;
      case "union":
        return `(${at.options.map(go).join("|")})`;
      case "array":
        return `[${go(at.element)}]`;
      case "record":
        return `<${go(at.keyType)},${go(at.valueType)}>`;
      case "literal":
        return JSON.stringify(at.values);
      case "enum":
        return `enum${JSON.stringify(at.entries)}`;
      case "number":
        return isInteger(schema) ? "integer" : "number";
      case "lazy":
        return go(schema._zod.innerType);
      default:
        return `${at.type}(${at.innerType ? go(at.innerType) : ""})`;
    }
  }

  /** An event union: every variant has the same fields, and only the tag and one other field differ. */
  #family(shape) {
    if (shape.options.length < 3) return undefined;
    const inners = shape.options.map((option) => strip(option));
    if (!inners.every((inner) => def(inner).type === "object" && !def(inner).catchall)) return undefined;
    if (!shape.tags.every((tag) => tag?.length === 1)) return undefined;
    const keys = Object.keys(def(inners[0]).shape);
    if (!inners.every((inner) => Object.keys(def(inner).shape).join() === keys.join())) return undefined;
    const differing = keys.filter(
      (key) =>
        key !== shape.key &&
        new Set(inners.map((inner) => this.#outline(def(inner).shape[key], new Set([inner])))).size > 1,
    );
    if (differing.length !== 1) return undefined;
    const [payload] = differing;
    if (!inners.every((inner) => def(strip(def(inner).shape[payload])).type !== "undefined")) return undefined;
    return { payload, inners };
  }

  #tagged(decl, hint, shape) {
    const family = this.#family(shape);
    const variant = (tags, option) => {
      const inner = strip(option);
      if (tags === undefined) return this.#rootInstances.has(option) ? undefined : "Other";
      if (tags.length === 1) {
        const [tag] = tags;
        if (tag === true) return pascal(shape.key);
        if (tag === false) return `Not${pascal(shape.key)}`;
        if (typeof tag === "number") return `V${tag}`;
        return pascal(tag);
      }
      const named = this.#named.get(this.key(inner) ?? "");
      if (named?.constant) return this.#short(named.name, decl.name);
      return tags.length <= 3 ? pascal(tags.join(" ")) : "Other";
    };
    if (family) {
      const { payload, inners } = family;
      const stem = PLAIN_PAYLOADS.has(decl.name) ? "" : decl.name;
      const variants = inners.map((inner, index) => {
        const [tag] = shape.tags[index];
        const ident = pascal(tag);
        const schema = def(inner).shape[payload];
        const type = this.resolve(schema, { ...hint, name: `${stem}${ident}` });
        return { ident, tag, type };
      });
      decl.kind = "family";
      decl.tag = shape.key;
      decl.payload = payload;
      const common = def(inners[0]).shape;
      decl.fields = Object.entries(common).map(([key, schema]) => {
        if (key === shape.key) return { key, name: field(key), tag: true };
        if (key === payload) return { key, name: field(key), payload: true };
        return this.field(key, schema, hint, common);
      });
      decl.variants = variants;
      return;
    }
    decl.kind = "tagged";
    decl.tag = shape.key;
    decl.variants = shape.options.map((option, index) => {
      const tags = shape.tags[index];
      const inner = strip(option);
      let ident = VARIANTS.get(decl.name)?.[index] ?? variant(tags, option);
      const named = this.#named.get(this.key(inner) ?? "");
      if (ident === undefined || (tags === undefined && named)) ident = this.#short(named?.name ?? "Other", decl.name);
      const type = this.resolve(option, { ...hint, name: `${decl.name}${ident}` });
      return { ident, tags, type };
    });
    this.#distinct(decl);
  }

  /** `CustomNode` in `NodeDef` is `Custom`: the words a variant shares with its union add nothing. */
  #short(name, union) {
    for (const cut of [union, union.replace(/(Def|View|Schema)$/, "")])
      if (cut !== "" && name !== cut) {
        if (name.startsWith(cut)) return name.slice(cut.length);
        if (name.endsWith(cut)) return name.slice(0, -cut.length);
      }
    return name;
  }

  #distinct(decl) {
    const used = new Map();
    for (const item of decl.variants) {
      const count = (used.get(item.ident) ?? 0) + 1;
      used.set(item.ident, count);
      if (count > 1) item.ident = `${item.ident}${count}`;
    }
  }

  #untagged(decl, hint, shape) {
    decl.kind = "untagged";
    const objects = shape.options.map((option) => strip(option)).filter((inner) => def(inner).type === "object");
    decl.variants = shape.options.flatMap((option, index) => {
      const inner = strip(option);
      const at = def(inner);
      const given = VARIANTS.get(decl.name)?.[index];
      if (given) return [{ ident: given, option }];
      const named = this.#named.get(this.key(inner) ?? "");
      if (at.type === "literal") return at.values.map((value) => ({ ident: pascal(value), literal: value }));
      let ident;
      if (at.type === "string") ident = "String";
      else if (at.type === "number") ident = "Number";
      else if (at.type === "boolean") ident = "Boolean";
      else if (at.type === "array") ident = "List";
      else if (at.type === "record") ident = "Map";
      else if (at.type === "unknown") ident = "Value";
      else if (named?.constant) ident = this.#short(named.name, decl.name);
      else if (at.type === "enum") ident = "Known";
      else if (at.type === "object") {
        const entries = Object.entries(at.shape);
        const literal = entries
          .map(([, of]) => def(of))
          .find((of) => of.type === "literal" && typeof of.values[0] === "string");
        const own = entries.find(([key]) => objects.every((other) => other === inner || !(key in def(other).shape)));
        ident = literal ? pascal(literal.values[0]) : own ? pascal(own[0]) : "Object";
      } else ident = pascal(at.type);
      return [{ ident, option }];
    });
    this.#distinct(decl);
    for (const item of decl.variants) {
      if (item.option === undefined) continue;
      item.type = this.resolve(item.option, { ...hint, name: `${decl.name}${item.ident}` });
      const shapes = def(strip(item.option));
      if (shapes.type === "object") {
        item.keys = Object.keys(shapes.shape);
        item.open = shapes.catchall !== undefined && def(shapes.catchall).type !== "never";
      }
      delete item.option;
    }
  }
}
