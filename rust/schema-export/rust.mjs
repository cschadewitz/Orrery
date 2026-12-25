/** Writes the types as Rust source. README.md says what the output looks like and why. */
import { constant, field, pascal, schemaConstant } from "./names.mjs";
import { typeKey } from "./types.mjs";

const TAKEN = new Set(
  "Box Clone Copy Debug Default Deserialize Deserializer Err Hash IndexMap Map None Ok Option Result Self Serialize SerializeMap Serializer Some String Value Vec".split(
    " ",
  ),
);

const text = (value) => {
  let out = '"';
  for (const c of value) {
    const code = c.codePointAt(0);
    if (c === '"' || c === "\\") out += `\\${c}`;
    else if (c === "\n") out += "\\n";
    else if (c === "\t") out += "\\t";
    else if (c === "\r") out += "\\r";
    else if (code < 32 || code === 127 || (code >= 0x200b && code <= 0x202f) || code === 0xfeff || code === 0xa0)
      out += `\\u{${code.toString(16)}}`;
    else out += c;
  }
  return `${out}"`;
};

export const moduleOf = (file) =>
  file
    .replace(/^packages\/[^/]+\/src\//, "")
    .replace(/\.ts$/, "")
    .replace(/[^A-Za-z0-9]+/g, "_")
    .toLowerCase();

function comment(doc, indent = "") {
  if (!doc) return "";
  let fenced = false;
  const lines = doc.split("\n").map((line) => {
    const text = line.trim();
    if (text.startsWith("```")) {
      fenced = !fenced;
      // rustdoc runs a block that does not say what it is.
      return fenced ? "```text" : "```";
    }
    // Inside a block the text is as it is, with its indents.
    if (fenced) return line.trimEnd();
    return text.replace(/\[/g, "\\[").replace(/</g, "\\<");
  });
  return lines.map((line) => (line === "" ? `${indent}///\n` : `${indent}/// ${line}\n`)).join("");
}

const isCopy = (type) => {
  if (type.k === "prim") return ["i64", "f64", "bool"].includes(type.name);
  if (type.k === "opt") return isCopy(type.of);
  return type.k === "ref" && type.decl.kind === "enum";
};

/**
 * Whether a schema's type is only what `z.custom<T>` was told. A check outside of it, such as the one of
 * the workflow that a list of hooks is in, makes that true, so by itself it lets other values through.
 */
function isTold(schema) {
  const { type, innerType } = schema._zod.def;
  return type === "custom" || (type === "optional" && isTold(innerType));
}

/** The test of a crate that has functions which its schemas call. */
const ANSWERS = `
#[cfg(test)]
#[test]
fn its_functions_answer_as_in_typescript() {
    orrery_schema::types::answers(&GRAPH);
}
`;

export class Rust {
  constructor(types, consts, graphs) {
    this.types = types;
    this.consts = consts;
    this.graphs = graphs;
    for (const decl of types.decls) if (TAKEN.has(decl.name)) decl.name = `${decl.name}_`.replace(/_$/, "Type");
    this.#box();
    this.#float();
  }

  /** The types a declaration holds inside itself, not behind a list or a map. */
  *#held(decl) {
    const direct = function* (type) {
      if (type.k === "ref") yield type.decl;
      else if (type.k === "opt") yield* direct(type.of);
      else if (type.k === "tuple") for (const inner of type.of) yield* direct(inner);
    };
    for (const item of [...(decl.fields ?? []), ...(decl.variants ?? [])]) if (item.type) yield* direct(item.type);
    if (decl.kind === "alias") yield* direct(decl.type);
  }

  /** A type that holds itself needs a box somewhere on the way round. */
  #box() {
    const reaches = (from, to, seen) => {
      for (const next of this.#held(from)) {
        if (next === to) return true;
        if (seen.has(next)) continue;
        seen.add(next);
        if (reaches(next, to, seen)) return true;
      }
      return false;
    };
    const direct = (type) => (type.k === "opt" ? direct(type.of) : type.k === "ref" ? type.decl : undefined);
    for (const decl of this.types.decls)
      for (const item of [...(decl.fields ?? []), ...(decl.variants ?? [])]) {
        const held = item.type && direct(item.type);
        if (held && (held === decl || reaches(held, decl, new Set()))) item.boxed = true;
      }
  }

  /** `Eq` is not for a type with a float anywhere in it. */
  #float() {
    const inside = (type) => {
      if (type === undefined) return false;
      if (type.k === "prim") return type.name === "f64";
      if (type.k === "ref") return type.decl.float === true;
      if (type.k === "tuple") return type.of.some(inside);
      return inside(type.of);
    };
    for (let changed = true; changed;) {
      changed = false;
      for (const decl of this.types.decls) {
        if (decl.float) continue;
        const all = [...(decl.fields ?? []), ...(decl.variants ?? [])].map((item) => item.type);
        if (decl.type) all.push(decl.type);
        if (decl.extra) all.push(decl.extra);
        if (all.some(inside)) decl.float = changed = true;
      }
    }
  }

  /** All files of one crate: the module for each TypeScript file, and `mod.rs`. */
  crate(name) {
    const files = new Map();
    for (const decl of this.types.decls) {
      if (decl.crate !== name || decl.kind === undefined) continue;
      if (!files.has(decl.file)) files.set(decl.file, []);
      files.get(decl.file).push(decl);
    }
    const others = [...this.consts.keys(), ...[...this.types.roots.values()].map((root) => root.file)];
    for (const file of others) if (this.types.crateOf(file) === name && !files.has(file)) files.set(file, []);
    const out = new Map();
    const modules = [];
    const flat = new Map();
    for (const file of [...files.keys()].sort()) {
      const module = moduleOf(file);
      const written = this.#module(name, file, files.get(file));
      out.set(`${module}.rs`, written.source);
      const names = [];
      for (const item of written.names) {
        if (flat.has(item)) {
          this.types.warnings.push(`${file}: ${item} is also in ${flat.get(item)}, which has it at the crate's root`);
          continue;
        }
        flat.set(item, file);
        names.push(item);
      }
      modules.push({ module, names });
    }
    const lines = [
      "//! Generated by rust/schema-export from the TypeScript schemas. Do not edit: run `node rust/schema-export/main.mjs`.",
      "",
      ...modules.map(({ module }) => `pub mod ${module};`),
      "#[cfg(test)]",
      "mod typed;",
      "",
      ...modules
        .filter(({ names }) => names.length > 0)
        .map(({ module, names }) => `pub use ${module}::{${names.sort().join(", ")}};`),
      "",
    ];
    out.set("mod.rs", `${lines.join("\n")}${this.#graph(name)}`);
    out.set("schemas.jsonl", this.#data(name));
    out.set("typed.rs", this.#typed(name));
    return out;
  }

  /** The crate's graph of schemas. */
  #graph(crate) {
    const graph = this.graphs.get(crate);
    const lower = graph.lower.map((other) => `&${other.crate.replaceAll("-", "_")}::generated::GRAPH`);
    // The Rust for the functions is written by hand, beside this module.
    const functions = graph.functions.size > 0 ? "crate::refinements::FUNCTIONS" : "&[]";
    return `
/// Every schema of this crate's TypeScript.
pub static GRAPH: orrery_schema::Graph =
    orrery_schema::Graph::new(${text(crate)}, include_str!("schemas.jsonl"), &[${lower.join(", ")}], ${functions});

#[cfg(test)]
#[test]
fn a_type_holds_what_its_schema_accepts() {
    orrery_schema::types::check(&GRAPH, typed::TYPES);
}
${graph.functions.size > 0 ? ANSWERS : ""}`;
  }

  /** For a test: the type of each schema, as a function that reads a value and writes it again. */
  #typed(crate) {
    const graph = this.graphs.get(crate);
    const show = (type) => {
      switch (type.k) {
        case "prim":
          return type.name === "Value" ? "serde_json::Value" : type.name;
        case "vec":
          return `Vec<${show(type.of)}>`;
        case "opt":
          return `Option<${show(type.of)}>`;
        case "map":
          return `indexmap::IndexMap<${show(type.key)}, ${show(type.of)}>`;
        case "tuple":
          return `(${type.of.map(show).join(", ")}${type.of.length === 1 ? "," : ""})`;
        default: {
          const { decl } = type;
          const home = decl.crate === crate ? "super" : `${decl.crate.replaceAll("-", "_")}::generated`;
          return `${home}::${moduleOf(decl.file)}::${decl.name}`;
        }
      }
    };
    const rows = [];
    for (const [id, root] of this.types.roots) {
      const line = graph.ids.get(id);
      if (typeof line !== "number" || root.type === undefined || isTold(root.schema)) continue;
      rows.push(
        `    (${text(`${root.name}${root.path.map((key) => `/${key}`).join("")}`)}, ${line}, again::<${show(root.type)}>),`,
      );
    }
    return `//! Generated by rust/schema-export. Do not edit.

use orrery_schema::types::${rows.length > 0 ? "{Again, again}" : "Again"};

/// Each schema with its line in the graph, and its type.
pub static TYPES: &[(&str, u32, Again)] = &[
${rows.join("\n")}
];
`;
  }

  /** The graph as text: what `describe.mjs` says about the lines. */
  #data(crate) {
    const graph = this.graphs.get(crate);
    const names = {};
    for (const [id, root] of this.types.roots)
      if (graph.ids.has(id) && root.path.length === 0 && root.info.exported.has(root.name))
        names[root.name] ??= graph.ids.get(id);
    const functions = Object.fromEntries([...graph.functions].sort(([a], [b]) => (a < b ? -1 : 1)));
    return `${[JSON.stringify({ names, functions }), ...graph.lines].join("\n")}\n`;
  }

  /** A static for each schema of a file and for each table of them. */
  #schemas(crate, file, decls) {
    const graph = this.graphs.get(crate);
    const names = [];
    const taken = new Set();
    const tables = new Map();
    /** A schema's graph and line: another name for a schema of a lower crate is in that crate's graph. */
    const place = (id) => {
      if (!Array.isArray(id)) return ["super::GRAPH", id];
      return [`${graph.lower[id[0]].crate.replaceAll("-", "_")}::generated::GRAPH`, id[1]];
    };
    let out = "";
    for (const [id, root] of this.types.roots) {
      if (root.file !== file) continue;
      if (root.path.length > 0) {
        if (!tables.has(root.name)) tables.set(root.name, []);
        tables.get(root.name).push([root.path.join("/"), place(graph.ids.get(id))]);
        continue;
      }
      const name = schemaConstant(root.name);
      if (taken.has(name)) throw new Error(`${file}: two schemas are ${name}`);
      taken.add(name);
      root.constant = name;
      out += `/// \`${root.name}\`\npub static ${name}: Schema = Schema::at(&${place(graph.ids.get(id)).join(", ")});\n`;
      if (root.info.exported.has(root.name)) names.push(name);
    }
    for (const [table, entries] of tables) {
      const name = constant(table);
      const rows = entries.map(([key, [from, id]]) => `    (${text(key)}, &${from}, ${id}),\n`);
      out += `/// \`${table}\`\npub static ${name}: SchemaTable = SchemaTable::new(&[\n${rows.join("")}]);\n`;
      if (this.types.file(file).exported.has(table)) names.push(name);
    }
    for (const decl of decls) {
      if (!["struct", "tagged", "family", "untagged"].includes(decl.kind)) continue;
      const root = this.#schemaOf(decl);
      if (root) out += `orrery_schema::parsed!(${decl.name}, ${root.constant});\n`;
    }
    const uses = [];
    if (/\bSchema::at/.test(out)) uses.push("Schema");
    if (tables.size > 0) uses.push("SchemaTable");
    return { source: out, names, uses };
  }

  /** The schema that a type's `parse` runs: the one with its name, or the only one there is. */
  #schemaOf(decl) {
    const own = [...this.types.roots.values()].filter(
      (root) => root.file === decl.file && root.path.length === 0 && root.type?.k === "ref" && root.type.decl === decl,
    );
    const named = own.filter((root) => root.hint.name === decl.name);
    return named.length === 1 ? named[0] : own.length === 1 ? own[0] : undefined;
  }

  #module(crate, file, decls) {
    const own = new Set(decls.map((decl) => decl.name));
    const imports = new Map();
    const uses = new Set();
    const path = (decl) => {
      if (decl.file === file) return decl.name;
      const from =
        decl.crate === crate
          ? `super::${moduleOf(decl.file)}`
          : `${decl.crate.replaceAll("-", "_")}::generated::${moduleOf(decl.file)}`;
      const other = imports.get(decl.name);
      if (own.has(decl.name) || (other && other !== from)) return `${from}::${decl.name}`;
      imports.set(decl.name, from);
      return decl.name;
    };
    const show = (type) => {
      switch (type.k) {
        case "prim":
          if (type.name === "Value") uses.add("serde_json::Value");
          return type.name;
        case "vec":
          return `Vec<${show(type.of)}>`;
        case "opt":
          return `Option<${show(type.of)}>`;
        case "map":
          uses.add("indexmap::IndexMap");
          return `IndexMap<${show(type.key)}, ${show(type.of)}>`;
        case "tuple":
          return `(${type.of.map(show).join(", ")}${type.of.length === 1 ? "," : ""})`;
        default:
          return path(type.decl);
      }
    };
    const context = { show, uses, path };
    const { source: constants, names } = this.#constants(file, decls, context);
    const body = decls.map((decl) => this.#declaration(decl, context)).join("\n");
    const schemas = this.#schemas(crate, file, decls);
    for (const use of schemas.uses) uses.add(`orrery_schema::${use}`);
    const lines = [`//! Generated from ${file} by rust/schema-export. Do not edit.`, ""];
    const std = [...uses].sort();
    const groups = new Map();
    for (const [name, from] of imports) groups.set(from, [...(groups.get(from) ?? []), name]);
    const inner = [...groups].sort(([a], [b]) => (a < b ? -1 : 1));
    for (const use of std) lines.push(`use ${use};`);
    if (std.length > 0 && inner.length > 0) lines.push("");
    for (const [from, list] of inner) lines.push(`use ${from}::{${list.sort().join(", ")}};`);
    if (std.length + inner.length > 0) lines.push("");
    const exported = decls
      .filter((decl) => decl.exported)
      .flatMap(({ name, kind }) =>
        kind === "family" ? [name, `${name}Input`, `${name}Payload`, `${name}Type`] : [name],
      );
    return {
      source: `${lines.join("\n")}\n${constants}${body}\n${schemas.source}`,
      names: [...exported, ...names, ...schemas.names],
    };
  }

  #constants(file, decls, { uses }) {
    const names = [];
    let out = "";
    const literal = (value) => {
      if (typeof value === "string") return ["&str", text(value)];
      if (typeof value === "boolean") return ["bool", String(value)];
      if (Number.isInteger(value) && Number.isSafeInteger(value)) return ["i64", number(value)];
      return ["f64", Number.isInteger(value) ? `${value}.0` : String(value)];
    };
    const number = (value) => String(value).replace(/\B(?=(\d{3})+(?!\d))/g, "_");
    for (const { name, value, doc } of this.consts.get(file) ?? []) {
      const rust = constant(name);
      let made;
      if (
        ["string", "boolean", "number"].includes(typeof value) &&
        !Number.isNaN(value) &&
        Math.abs(value) !== Infinity
      ) {
        const [type, code] = literal(value);
        made = `pub const ${rust}: ${type} = ${code};\n`;
      } else if (Array.isArray(value) && value.length > 0) {
        const items = value.map(literal);
        if (
          value.every((item) => ["string", "number"].includes(typeof item)) &&
          new Set(items.map(([t]) => t)).size === 1
        )
          made = `pub const ${rust}: &[${items[0][0]}] = &[${items.map(([, code]) => code).join(", ")}];\n`;
      } else if (value instanceof RegExp) {
        uses.add("orrery_js::regexp::RegExp");
        uses.add("std::sync::LazyLock");
        made = `pub static ${rust}: LazyLock<&RegExp> = LazyLock::new(|| orrery_js::regexp!(${raw(value.source)}, ${text(value.flags)}));\n`;
      } else if (value && Object.getPrototypeOf(value) === Object.prototype) {
        const entries = Object.entries(value);
        if (
          entries.length > 0 &&
          entries.every(
            ([key, item]) => /^[a-z][A-Za-z0-9]*$/.test(key) && ["string", "number", "boolean"].includes(typeof item),
          )
        ) {
          const keys = entries
            .map(([key]) => key)
            .sort()
            .join();
          const same = decls.find(
            (decl) =>
              decl.kind === "struct" &&
              decl.fields.every(
                (item) =>
                  item.type?.k === "prim" &&
                  ["i64", "bool"].includes(item.type.name) &&
                  !item.optional &&
                  !item.nullable,
              ) &&
              decl.fields
                .map((item) => item.key)
                .sort()
                .join() === keys,
          );
          const typed = same?.name ?? this.#freeName(pascal(name), file);
          if (!same) {
            out += `/// The type of [\`${rust}\`].\n#[derive(Clone, Copy, Debug, PartialEq)]\npub struct ${typed} {\n`;
            out += entries
              .map(([key, item]) => `    pub ${field(key)}: ${literal(item)[0].replace("&str", "&'static str")},\n`)
              .join("");
            out += "}\n\n";
            names.push(typed);
          }
          made = `pub const ${rust}: ${typed} = ${typed} { ${entries.map(([key, item]) => `${field(key)}: ${literal(item)[1]}`).join(", ")} };\n`;
        }
      }
      if (made === undefined) continue;
      out += `${comment(doc)}${made}\n`;
      names.push(rust);
    }
    return { source: out, names };
  }

  #freeName(name, file) {
    const crate = this.types.crateOf(file);
    return this.types.decls.some((decl) => decl.name === name && decl.crate === crate) ? `${name}Values` : name;
  }

  #declaration(decl, context) {
    const { show, uses } = context;
    const doc = comment(decl.doc);
    const serde = (...names) => names.forEach((name) => uses.add(`serde::${name}`));
    const eq = decl.float ? "" : ", Eq";
    const boxed = (item) => (item.boxed ? `Box<${show(item.type)}>` : show(item.type));
    switch (decl.kind) {
      case "alias":
        return `${doc}pub type ${decl.name} = ${show(decl.type)};\n`;
      case "enum": {
        const used = new Map();
        decl.idents = decl.values.map((value) => {
          const ident = pascal(value);
          const count = (used.get(ident) ?? 0) + 1;
          used.set(ident, count);
          return count > 1 ? `${ident}${count}` : ident;
        });
        const body = decl.values.map((value, index) => `        ${decl.idents[index]} = ${text(value)},\n`).join("");
        const inside = comment(decl.doc, "    ");
        let out = `orrery_schema::string_enum! {\n${inside}    pub enum ${decl.name} {\n${body}    }\n}\n`;
        for (const from of new Set(decl.from ?? [])) {
          const name = show({ k: "ref", decl: from });
          const arms = from.values.map(
            (value) => `            ${name}::${pascal(value)} => Self::${decl.idents[decl.values.indexOf(value)]},\n`,
          );
          out += `\nimpl From<${name}> for ${decl.name} {\n    fn from(value: ${name}) -> Self {\n        match value {\n${arms.join("")}        }\n    }\n}\n`;
        }
        return out;
      }
      case "struct":
        return this.#struct(decl, context, { doc, eq, serde, boxed });
      case "tagged":
        return this.#tagged(decl, context, { doc, eq, serde, boxed });
      case "family":
        return this.#family(decl, context, { doc, eq, serde, boxed });
      case "untagged":
        return this.#untagged(decl, context, { doc, eq, serde, boxed });
      default:
        throw new Error(`${decl.file}: ${decl.name} is ${decl.kind}`);
    }
  }

  /** The Rust type of a field, and the attributes it needs. */
  #fieldType(item, show) {
    let type = show(item.type);
    if (item.boxed) type = `Box<${type}>`;
    if (item.flag) return { type, attributes: ["default", 'skip_serializing_if = "std::ops::Not::not"'], skip: "flag" };
    if (item.optional && item.nullable)
      return {
        type: `Option<Option<${type}>>`,
        attributes: [
          "default",
          'skip_serializing_if = "Option::is_none"',
          'deserialize_with = "orrery_js::double_option::deserialize"',
        ],
        skip: "option",
      };
    if (item.optional && type === "Value")
      return {
        type: "Option<Value>",
        attributes: [
          "default",
          'skip_serializing_if = "Option::is_none"',
          'deserialize_with = "orrery_schema::types::present"',
        ],
        skip: "option",
      };
    if (item.optional)
      return { type: `Option<${type}>`, attributes: ['skip_serializing_if = "Option::is_none"'], skip: "option" };
    if (item.nullable) return { type: `Option<${type}>`, attributes: [] };
    return { type, attributes: [] };
  }

  /** A default as a Rust expression, when it has a plain one. */
  #default(item, context) {
    if (item.optional || item.nullable) return item.flag ? "false" : "None";
    if (item.default === undefined) return undefined;
    const go = (type, value) => {
      if (type.k === "prim") {
        if (type.name === "String" && typeof value === "string")
          return value === "" ? "String::new()" : `${text(value)}.to_owned()`;
        if (type.name === "bool" && typeof value === "boolean") return String(value);
        if (type.name === "i64" && Number.isSafeInteger(value)) return String(value);
        if (type.name === "f64" && typeof value === "number")
          return Number.isInteger(value) ? `${value}.0` : String(value);
        return undefined;
      }
      if (type.k === "vec" && Array.isArray(value)) {
        const items = value.map((inner) => go(type.of, inner));
        if (items.some((inner) => inner === undefined)) return undefined;
        return items.length === 0 ? "Vec::new()" : `vec![${items.join(", ")}]`;
      }
      if (type.k === "map" && Object.keys(value ?? {}).length === 0) return "IndexMap::new()";
      if (type.k === "ref" && type.decl.kind === "enum" && type.decl.values.includes(value))
        return `${context.show(type)}::${pascal(value)}`;
      return undefined;
    };
    const { value } = item.default;
    const made = go(item.type, value);
    return made !== undefined && item.boxed ? `Box::new(${made})` : made;
  }

  #struct(decl, context, { doc, eq, serde, boxed }) {
    const { show, uses } = context;
    void boxed;
    const fields = decl.fields.filter((item) => item.constant === undefined);
    const constants = decl.fields.filter((item) => item.constant !== undefined);
    const manual = constants.length > 0;
    if (manual && decl.extra) throw new Error(`${decl.file}: ${decl.name} is open and has a constant field`);
    serde("Deserialize", "Serialize");
    const defaults = fields.map((item) => this.#default(item, context));
    const required = fields.filter((_, index) => defaults[index] === undefined);
    const natural = defaults.every((made) =>
      ["None", "false", "0", "0.0", "Vec::new()", "IndexMap::new()", "String::new()"].includes(made),
    );
    const derives = ["Clone", "Debug", ...(natural ? ["Default"] : []), "PartialEq", ...(eq ? ["Eq"] : [])];
    derives.push(...(manual ? ["Deserialize"] : ["Serialize", "Deserialize"]));
    let out = `${doc}#[derive(${derives.join(", ")})]\n`;
    const camel = fields.every((item) => item.camel) && fields.some((item) => item.snake !== item.key);
    if (camel) out += '#[serde(rename_all = "camelCase")]\n';
    out += `pub struct ${decl.name} {\n`;
    for (const item of fields) {
      const { type, attributes } = this.#fieldType(item, show);
      const all = manual ? attributes.filter((of) => !of.startsWith("skip_serializing_if")) : [...attributes];
      if (!camel && item.snake !== item.key) all.unshift(`rename = ${text(item.key)}`);
      out += comment(item.doc, "    ");
      if (all.length > 0) out += `    #[serde(${all.join(", ")})]\n`;
      out += `    pub ${item.name}: ${type},\n`;
    }
    if (decl.extra) {
      uses.add("indexmap::IndexMap");
      out += `    /// The keys the schema does not name.\n    #[serde(flatten)]\n    pub extra: IndexMap<String, ${show(decl.extra)}>,\n`;
    }
    out += "}\n";
    if (manual) {
      serde("ser::SerializeMap", "Serializer");
      out += `\nimpl Serialize for ${decl.name} {\n    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {\n        let mut map = serializer.serialize_map(None)?;\n`;
      for (const item of decl.fields) out += this.#entry(item, show, "        ");
      out += "        map.end()\n    }\n}\n";
    }
    if (constants.length > 0) {
      out += `\nimpl ${decl.name} {\n`;
      for (const item of constants) {
        const [type, code] =
          typeof item.constant === "string"
            ? ["&'static str", text(item.constant)]
            : typeof item.constant === "boolean"
              ? ["bool", String(item.constant)]
              : [Number.isInteger(item.constant) ? "i64" : "f64", String(item.constant)];
        out += `    pub const ${constant(item.key).replace(/^SELF$/, "SELF_")}: ${type} = ${code};\n`;
      }
      out += "}\n";
    }
    if (!natural && (required.length < fields.length || decl.extra)) {
      const parameters = required.map((item) => `${item.name}: ${this.#fieldType(item, show).type}`);
      const values = fields.map((item, index) =>
        defaults[index] === undefined ? item.name : `${item.name}: ${defaults[index]}`,
      );
      if (decl.extra) values.push("extra: IndexMap::new()");
      const many = parameters.length > 7 ? "    #[allow(clippy::too_many_arguments)]\n" : "";
      const body = `Self { ${values.join(", ")} }`;
      if (required.length === 0)
        out += `\nimpl Default for ${decl.name} {\n    fn default() -> Self {\n        ${body}\n    }\n}\n`;
      else
        out += `\nimpl ${decl.name} {\n    /// The fields without a default. The others have theirs.\n${many}    pub fn new(${parameters.join(", ")}) -> Self {\n        ${body}\n    }\n}\n`;
    }
    return out;
  }

  /** One `serialize_entry`, in the field's place. */
  #entry(item, show, indent, from = "self") {
    if (item.constant !== undefined) {
      const value = typeof item.constant === "string" ? text(item.constant) : `&${item.constant}`;
      return `${indent}map.serialize_entry(${text(item.key)}, ${value})?;\n`;
    }
    const { skip } = this.#fieldType(item, show);
    if (skip === "option")
      return `${indent}if let Some(value) = &${from}.${item.name} {\n${indent}    map.serialize_entry(${text(item.key)}, value)?;\n${indent}}\n`;
    if (skip === "flag")
      return `${indent}if ${from}.${item.name} {\n${indent}    map.serialize_entry(${text(item.key)}, &true)?;\n${indent}}\n`;
    return `${indent}map.serialize_entry(${text(item.key)}, &${from}.${item.name})?;\n`;
  }

  /** Methods for the fields that every variant has. */
  #accessors(decl, show) {
    const structs = decl.variants.map((item) =>
      item.type.k === "ref" && item.type.decl.kind === "struct" ? item.type.decl : undefined,
    );
    if (!structs.every(Boolean)) return "";
    let out = "";
    for (const item of structs[0].fields) {
      if (item.constant !== undefined || item.key === decl.tag) continue;
      const same = structs.every((of) => {
        const other = of.fields.find((inner) => inner.key === item.key);
        return (
          other?.type !== undefined &&
          typeKey(other.type) === typeKey(item.type) &&
          Boolean(other.optional) === Boolean(item.optional) &&
          Boolean(other.nullable) === Boolean(item.nullable) &&
          Boolean(other.boxed) === Boolean(item.boxed) &&
          other.name === item.name
        );
      });
      if (!same) continue;
      const { type } = this.#fieldType(item, show);
      const copy = isCopy(item.type);
      const option = (item.optional || item.nullable) && !item.flag;
      const both = item.optional && item.nullable;
      let result;
      let take;
      if (copy) [result, take] = [type, ""];
      else if (both) [result, take] = [`&${type}`, "&"];
      else if (option)
        [result, take] =
          item.type.name === "String"
            ? ["Option<&str>", ".as_deref()"]
            : [`Option<&${show(item.type)}>`, item.boxed ? ".as_deref()" : ".as_ref()"];
      else [result, take] = item.type.name === "String" ? ["&str", "&"] : [`&${type}`, "&"];
      const arms = decl.variants.map(
        (of) =>
          `            Self::${of.ident}(inner) => ${take === "&" ? "&" : ""}inner.${item.name}${take === "&" ? "" : take},\n`,
      );
      out += `\n    pub fn ${item.name}(&self) -> ${result} {\n        match self {\n${arms.join("")}        }\n    }\n`;
    }
    return out;
  }

  #tagged(decl, context, { doc, eq, serde, boxed }) {
    const { show, uses } = context;
    serde("Deserialize", "Deserializer", "Serialize");
    uses.add("serde_json::Value");
    uses.add("orrery_schema::types");
    let out = `${doc}#[derive(Clone, Debug, PartialEq${eq}, Serialize)]\n#[serde(untagged)]\npub enum ${decl.name} {\n`;
    for (const item of decl.variants) out += `    ${item.ident}(${boxed(item)}),\n`;
    out += "}\n\n";
    const kind = typeof decl.variants[0].tags[0];
    const reader = { string: "as_str", boolean: "as_bool", number: "as_i64" }[kind];
    out += `impl<'de> Deserialize<'de> for ${decl.name} {\n    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {\n        let value = Value::deserialize(deserializer)?;\n`;
    out += `        match value.get(${text(decl.tag)}).and_then(Value::${reader}) {\n`;
    let open = false;
    for (const item of decl.variants) {
      if (item.tags === undefined) {
        open = true;
        out += `            _ => types::read(value).map(Self::${item.ident}),\n`;
      } else {
        const pattern = item.tags.map((tag) => `Some(${typeof tag === "string" ? text(tag) : tag})`).join(" | ");
        out += `            ${pattern} => types::read(value).map(Self::${item.ident}),\n`;
      }
    }
    if (!open) out += `            _ => Err(types::unknown_tag(${text(decl.name)}, ${text(decl.tag)}, &value)),\n`;
    out += "        }\n    }\n}\n";
    let methods = "";
    if (kind === "string") {
      const arms = decl.variants.map((item) => {
        if (item.tags?.length === 1) return `            Self::${item.ident}(_) => ${text(item.tags[0])},\n`;
        const { decl: of } = item.type;
        if (of?.kind === "struct") {
          const own = of.fields.find((inner) => inner.key === decl.tag);
          return `            Self::${item.ident}(inner) => ${own.type.k === "ref" ? `inner.${own.name}.as_str()` : `&inner.${own.name}`},\n`;
        }
        return of?.tag === decl.tag
          ? `            Self::${item.ident}(inner) => inner.${field(decl.tag)}(),\n`
          : undefined;
      });
      if (arms.every(Boolean)) {
        const borrowed = decl.variants.some((item) => {
          const own =
            item.tags?.length === 1 ? undefined : item.type.decl?.fields?.find((inner) => inner.key === decl.tag);
          return own !== undefined && own.type.k !== "ref";
        });
        methods += `    pub fn ${field(decl.tag)}(&self) -> &${borrowed ? "" : "'static "}str {\n        match self {\n${arms.join("")}        }\n    }\n`;
      }
    }
    methods += this.#accessors(decl, show);
    if (methods !== "") out += `\nimpl ${decl.name} {\n${methods.replace(/^\n/, "")}}\n`;
    return out + this.#conversions(decl, show);
  }

  /** `From` for each variant whose type is in no other variant. */
  #conversions(decl, show) {
    let out = "";
    const keys = decl.variants.map((item) => (item.type ? typeKey(item.type) : ""));
    decl.variants.forEach((item, index) => {
      if (item.type?.k !== "ref" || keys.filter((key) => key === keys[index]).length > 1) return;
      const type = show(item.type);
      out += `\nimpl From<${type}> for ${decl.name} {\n    fn from(value: ${type}) -> Self {\n        Self::${item.ident}(${item.boxed ? "Box::new(value)" : "value"})\n    }\n}\n`;
    });
    return out;
  }

  #untagged(decl, context, { doc, eq, serde, boxed }) {
    const { show, uses } = context;
    serde("Deserialize", "Deserializer", "Serialize");
    uses.add("serde_json::Value");
    uses.add("orrery_schema::types");
    const plain = decl.variants.every((item) => item.literal === undefined);
    let out = `${doc}#[derive(Clone, Debug, PartialEq${eq}${plain ? ", Serialize" : ""})]\n${plain ? "#[serde(untagged)]\n" : ""}pub enum ${decl.name} {\n`;
    for (const item of decl.variants)
      out +=
        item.literal === undefined
          ? `    ${item.ident}(${boxed(item)}),\n`
          : `    /// ${text(String(item.literal))}\n    ${item.ident},\n`;
    out += "}\n";
    if (!plain) {
      serde("Serializer");
      out += `\nimpl Serialize for ${decl.name} {\n    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {\n        match self {\n`;
      for (const item of decl.variants)
        out +=
          item.literal === undefined
            ? `            Self::${item.ident}(value) => value.serialize(serializer),\n`
            : `            Self::${item.ident} => ${typeof item.literal === "string" ? text(item.literal) : item.literal}.serialize(serializer),\n`;
      out += "        }\n    }\n}\n";
    }
    out += `\nimpl<'de> Deserialize<'de> for ${decl.name} {\n    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {\n        let value = Value::deserialize(deserializer)?;\n`;
    for (const item of decl.variants) {
      if (item.literal !== undefined) {
        out += `        if value == ${typeof item.literal === "string" ? text(item.literal) : item.literal} {\n            return Ok(Self::${item.ident});\n        }\n`;
        continue;
      }
      const type = item.type;
      if (type.k === "prim" && type.name !== "Value") {
        const test = { String: "is_string", i64: "is_number", f64: "is_number", bool: "is_boolean" }[type.name];
        out += `        if value.${test}() {\n            return types::read(value).map(Self::${item.ident});\n        }\n`;
        continue;
      }
      let test = type.k === "vec" ? "value.is_array()" : "value.is_object()";
      if (type.k === "ref" && type.decl.kind === "enum") test = "value.is_string()";
      if (item.keys && !item.open) test = `types::only(&value, &[${item.keys.map(text).join(", ")}])`;
      out += `        if ${test}\n            && let Ok(inner) = types::attempt(&value)\n        {\n            return Ok(Self::${item.ident}(inner));\n        }\n`;
    }
    out += `        Err(types::no_variant(${text(decl.name)}))\n    }\n}\n`;
    return out + this.#conversions(decl, show);
  }

  #family(decl, context, { doc, eq, serde }) {
    const { show, uses } = context;
    serde("Deserialize", "Deserializer", "Serialize", "Serializer", "ser::SerializeMap");
    uses.add("serde_json::Value");
    uses.add("orrery_schema::types");
    const payload = `${decl.name}Payload`;
    const kind = `${decl.name}Type`;
    const shared = decl.fields.filter((item) => item.type !== undefined);
    let out = `orrery_schema::string_enum! {\n    pub enum ${kind} {\n${decl.variants.map((item) => `        ${item.ident} = ${text(item.tag)},\n`).join("")}    }\n}\n\n`;
    out += `/// What one kind of [\`${decl.name}\`] holds.\n#[derive(Clone, Debug, PartialEq${eq}, Serialize)]\n#[serde(untagged)]\npub enum ${payload} {\n`;
    for (const item of decl.variants) out += `    ${item.ident}(${show(item.type)}),\n`;
    out += `}\n\nimpl ${payload} {\n    pub fn event_type(&self) -> ${kind} {\n        match self {\n`;
    for (const item of decl.variants) out += `            Self::${item.ident}(_) => ${kind}::${item.ident},\n`;
    out += `        }\n    }\n\n    /// The payload of an event of this type.\n    pub fn read(event_type: ${kind}, value: Value) -> Result<Self, serde_json::Error> {\n        match event_type {\n`;
    for (const item of decl.variants)
      out += `            ${kind}::${item.ident} => types::read(value).map(Self::${item.ident}),\n`;
    out += "        }\n    }\n}\n";
    out += this.#conversions({ ...decl, name: payload }, show);
    const struct = (name, fields, note) => {
      let made = `\n${note}#[derive(Clone, Debug, PartialEq${eq})]\npub struct ${name} {\n`;
      for (const item of fields) {
        if (item.tag) continue;
        made += `${comment(item.doc, "    ")}    pub ${item.name}: ${item.payload ? payload : this.#fieldType(item, show).type},\n`;
      }
      made += `}\n\nimpl Serialize for ${name} {\n    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {\n        let mut map = serializer.serialize_map(None)?;\n`;
      for (const item of fields) {
        if (item.tag) made += `        map.serialize_entry(${text(item.key)}, self.payload.event_type().as_str())?;\n`;
        else if (item.payload) made += `        map.serialize_entry(${text(item.key)}, &self.payload)?;\n`;
        else made += this.#entry(item, show, "        ");
      }
      made += "        map.end()\n    }\n}\n\n";
      const parts = fields.filter((item) => item.type !== undefined);
      made += `impl<'de> Deserialize<'de> for ${name} {\n    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {\n        let mut parts = types::Parts::new(${text(name)}, deserializer)?;\n        Ok(Self {\n`;
      for (const item of fields) {
        if (item.tag) continue;
        if (item.payload)
          made += `            payload: ${payload}::read(parts.required(${text(decl.tag)})?, parts.value(${text(decl.payload)})).map_err(serde::de::Error::custom)?,\n`;
        else
          made += `            ${item.name}: parts.${item.optional && !item.flag ? "optional" : "required"}(${text(item.key)})?,\n`;
      }
      made += "        })\n    }\n}\n\n";
      made += `impl ${name} {\n    pub fn event_type(&self) -> ${kind} {\n        self.payload.event_type()\n    }\n}\n`;
      void parts;
      return made;
    };
    out += struct(decl.name, decl.fields, doc);
    const given = ["id", "seq", "at"];
    if (!given.every((key) => shared.some((item) => item.key === key))) return out;
    const input = `${decl.name}Input`;
    const rest = decl.fields.filter((item) => !given.includes(item.key));
    out += struct(input, rest, `/// A [\`${decl.name}\`] before the store gives it \`id\`, \`seq\` and \`at\`.\n`);
    const kept = rest.filter((item) => !item.tag).map((item) => `${item.name}: self.${item.name}`);
    out += `\nimpl ${input} {\n    pub fn into_event(self, id: impl Into<String>, seq: i64, at: impl Into<String>) -> ${decl.name} {\n        ${decl.name} { id: id.into(), seq, at: at.into(), ${kept.join(", ")} }\n    }\n}\n`;
    const needed = rest.filter((item) => item.type && !item.optional);
    const optional = rest.filter((item) => item.type && item.optional);
    out += `\nimpl ${input} {\n    pub fn new(${[...needed.map((item) => `${item.name}: impl Into<${this.#fieldType(item, show).type}>`), `payload: impl Into<${payload}>`].join(", ")}) -> Self {\n        Self { ${[...needed.map((item) => `${item.name}: ${item.name}.into()`), "payload: payload.into()", ...optional.map((item) => `${item.name}: None`)].join(", ")} }\n    }\n}\n`;
    return out;
  }
}

/** A raw string, with as many marks as the text needs. */
function raw(value) {
  let marks = "";
  while (value.includes(`"${marks}`)) marks += "#";
  return `r${marks}"${value}"${marks}`;
}
