/** Rust names for TypeScript names, and what the sources say about each schema's type. */
import { docOf, syntax, ts } from "./load.mjs";

const KEYWORDS = new Set(
  "as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return static struct super trait true type unsafe use where while abstract become box do final macro override priv typeof unsized virtual yield try gen".split(
    " ",
  ),
);
/** Words that cannot be raw identifiers. */
const RESERVED = new Set(["self", "Self", "super", "crate"]);

const VALUE_NAMES = new Map([
  ["*", "All"],
  ["", "Empty"],
  ["<outside>", "Outside"],
]);

export function pascal(text) {
  const special = VALUE_NAMES.get(text);
  if (special) return special;
  const parts = String(text)
    .split(/[^A-Za-z0-9]+/)
    .filter((part) => part !== "")
    .map((part) =>
      /^[A-Z][A-Z]+$/.test(part) ? part[0] + part.slice(1).toLowerCase() : part[0].toUpperCase() + part.slice(1),
    );
  const joined = parts.join("");
  if (joined === "") return "Other";
  if (/^[0-9]/.test(joined)) return `N${joined}`;
  return RESERVED.has(joined) ? `${joined}_` : joined;
}

export function words(text) {
  return String(text)
    .replace(/[^A-Za-z0-9]+/g, "_")
    .replace(/([a-z0-9])([A-Z])/g, "$1_$2")
    .replace(/([A-Z]+)([A-Z][a-z])/g, "$1_$2")
    .replace(/^_+|_+$/g, "")
    .toLowerCase();
}

export function field(text) {
  const name = words(text) || "empty";
  const safe = /^[0-9]/.test(name) ? `n${name}` : name;
  if (RESERVED.has(safe)) return `${safe}_`;
  return KEYWORDS.has(safe) ? `r#${safe}` : safe;
}

export function constant(text) {
  return /^[A-Z][A-Z0-9_]*$/.test(text) ? text : words(text).toUpperCase();
}

export const schemaConstant = (name) => constant(/Schema$/.test(name) ? name : `${name}Schema`);

/** What serde's `rename_all = "camelCase"` makes of a field name. */
export function serdeCamel(name) {
  const plain = name.replace(/^r#/, "");
  const joined = plain
    .split("_")
    .map((part) => (part === "" ? "" : part[0].toUpperCase() + part.slice(1)))
    .join("");
  return joined === "" ? joined : joined[0].toLowerCase() + joined.slice(1);
}

const inferred = new Set(["z.infer", "z.output", "z.TypeOf"]);

/**
 * For one file: the exported names, the type name each schema has, the types that are a list's
 * elements, and the comments.
 */
export function declarations(file) {
  const tree = syntax(file);
  const exported = new Set();
  const types = new Map();
  const lists = new Map();
  const extra = [];
  const docs = new Map();
  const order = [];
  const inputs = [];
  const isExported = (node) => node.modifiers?.some((m) => m.kind === ts.SyntaxKind.ExportKeyword) ?? false;
  for (const statement of tree.statements) {
    if (ts.isVariableStatement(statement)) {
      for (const declaration of statement.declarationList.declarations) {
        if (!ts.isIdentifier(declaration.name)) continue;
        const name = declaration.name.text;
        order.push(name);
        if (isExported(statement)) exported.add(name);
        const doc = docOf(statement);
        if (doc) docs.set(name, doc);
        const type = declaration.type;
        if (
          type &&
          ts.isTypeReferenceNode(type) &&
          ["z.ZodType", "z.ZodTypeAny"].includes(type.typeName.getText()) &&
          type.typeArguments?.length >= 1 &&
          ts.isTypeReferenceNode(type.typeArguments[0]) &&
          !type.typeArguments[0].typeArguments
        )
          types.set(name, type.typeArguments[0].typeName.getText());
      }
    }
  }
  for (const statement of tree.statements) {
    if (!ts.isTypeAliasDeclaration(statement)) continue;
    const { name, type } = statement;
    if (ts.isTypeReferenceNode(type) && type.typeArguments?.length === 1 && ts.isTypeQueryNode(type.typeArguments[0])) {
      const of = type.typeArguments[0].exprName.getText();
      const reader = type.typeName.getText();
      if (inferred.has(reader)) {
        if (types.has(of) && types.get(of) !== name.text) extra.push([name.text, of]);
        else types.set(of, name.text);
        const doc = docOf(statement);
        if (doc && !docs.has(of)) docs.set(of, doc);
        if (isExported(statement)) exported.add(name.text);
      } else if (reader === "z.input") inputs.push([name.text, of]);
    }
    const list = /^\(typeof ([A-Za-z_]+)\)\[number\]$/.exec(type.getText());
    if (list) {
      lists.set(list[1], name.text);
      if (isExported(statement)) exported.add(name.text);
      const doc = docOf(statement);
      if (doc && !docs.has(list[1])) docs.set(list[1], doc);
    }
  }
  return { exported, types, lists, extra, docs, order, inputs };
}
