/**
 * A stand-in for a typed step's answer in a dry run (#1809): one JSON value shaped by the step's
 * `output.schema`, so the steps after it have their inputs. Deterministic, and always checked with
 * `checkStepOutput`, the check a live answer gets, before it is returned.
 *
 * What it picks, where the schema leaves a choice: its `default`, `const` or first `enum` value;
 * `true`; the number nearest zero that fits; the text `dry-run`, or a fixed value of a known
 * `format`; one item per list; the first alternative that is not null. Optional properties are
 * filled in too, since a later template may read them, and left out when that does not fit. Some
 * schemas have no stand-in it can work out (a `pattern`, say): it then returns undefined.
 */
import { checkStepOutput } from "@orrery/core";

type Json = Record<string, unknown>;

/**
 * The most characters a stand-in may take as it is recorded (`serializeOutput`: escapes and
 * indentation counted), and the most objects and lists it may nest: a schema can ask for any size,
 * and its own `default`, `const` and `enum` values count like the rest.
 */
export const MAX_PLACEHOLDER_CHARS = 64 * 1024;
export const MAX_PLACEHOLDER_DEPTH = 64;

/** A typed step's result as the text of its artifact. */
export const serializeOutput = (value: Json): string => JSON.stringify(value, null, 2);

/** Whether `value` nests at most `levels` objects and lists; it stops looking past that. */
function nestsWithin(value: unknown, levels: number): boolean {
  if (value === null || typeof value !== "object") return true;
  return levels > 0 && Object.values(value).every((inner) => nestsWithin(inner, levels - 1));
}

const FORMATS: ReadonlyMap<string, string> = new Map(
  Object.entries({
    "date-time": "2000-01-01T00:00:00Z",
    date: "2000-01-01",
    time: "00:00:00Z",
    duration: "PT0S",
    email: "dry-run@example.com",
    hostname: "example.com",
    ipv4: "192.0.2.1",
    ipv6: "2001:db8::1",
    uri: "https://example.com/dry-run",
    "uri-reference": "https://example.com/dry-run",
    uuid: "00000000-0000-4000-8000-000000000000",
    guid: "00000000-0000-4000-8000-000000000000",
  }),
);

const isRecord = (value: unknown): value is Json =>
  value !== null && typeof value === "object" && !Array.isArray(value);

class TooLarge extends Error {}

/** `a` with `b`'s keywords over it, their properties and required names joined. */
function merged(a: Json, b: unknown): Json {
  if (!isRecord(b)) return a;
  const out: Json = { ...a, ...b };
  if (isRecord(a.properties) && isRecord(b.properties)) out.properties = { ...a.properties, ...b.properties };
  if (Array.isArray(a.required) && Array.isArray(b.required)) out.required = [...a.required, ...b.required];
  return out;
}

/** The candidate nearest zero that keeps to the schema's bounds and step. */
function number(schema: Json): number | undefined {
  const bound = (key: string, none: number): number => (typeof schema[key] === "number" ? schema[key] : none);
  const min = bound("minimum", -Infinity);
  const above = bound("exclusiveMinimum", -Infinity);
  const max = bound("maximum", Infinity);
  const below = bound("exclusiveMaximum", Infinity);
  const step = bound("multipleOf", 1);
  const low = Math.max(min, above);
  const high = Math.min(max, below);
  const up = Math.ceil(low / step) * step;
  const down = Math.floor(high / step) * step;
  const candidates = [0, up, up + step, down, down - step];
  if (schema.multipleOf === undefined) candidates.push(low, high, (low + high) / 2);
  return candidates
    .filter((n) => Number.isFinite(n) && n >= min && n > above && n <= max && n < below)
    .filter((n) => schema.type !== "integer" || Number.isInteger(n))
    .sort((a, b) => Math.abs(a) - Math.abs(b))[0];
}

/** Its own limits only stop the work early, on an estimate; `placeholderOutput` checks the result. */
class Builder {
  private chars = 0;
  private depth = 0;
  /** The references being followed: one met again would never end. */
  private readonly following = new Set<string>();

  constructor(
    private readonly root: Json,
    /** Fill in what the schema leaves optional, not only what it requires. */
    private readonly optional: boolean,
  ) {}

  /** A value for `schema`, or undefined when none can be worked out. */
  build(schema: unknown): unknown {
    this.spend(4);
    if (++this.depth > MAX_PLACEHOLDER_DEPTH) throw new TooLarge();
    try {
      return this.value(schema);
    } finally {
      this.depth--;
    }
  }

  private value(schema: unknown): unknown {
    if (schema === true) return this.text("dry-run");
    if (!isRecord(schema)) return undefined;
    if (schema.default !== undefined) return this.literal(schema.default);
    if (typeof schema.$ref === "string") return this.follow(schema.$ref);
    if (schema.const !== undefined) return this.literal(schema.const);
    if (Array.isArray(schema.enum)) return this.literal(schema.enum.find((v) => v !== null) ?? schema.enum[0]);
    if (Array.isArray(schema.allOf)) {
      const { allOf, ...rest } = schema;
      return this.build((allOf as unknown[]).reduce<Json>((all, part) => merged(all, this.dereferenced(part)), rest));
    }
    for (const key of ["anyOf", "oneOf"] as const) {
      const branches = schema[key];
      if (!Array.isArray(branches)) continue;
      const { [key]: _branches, ...rest } = schema;
      return this.first(branches.map((branch) => () => this.build(merged(rest, branch))));
    }
    if (Array.isArray(schema.type)) return this.first(schema.type.map((type) => () => this.build({ ...schema, type })));
    switch (schema.type ?? (isRecord(schema.properties) ? "object" : undefined)) {
      case "object":
        return this.object(schema);
      case "array":
        return this.array(schema);
      case "string":
        return this.string(schema);
      case "integer":
      case "number":
        return number(schema);
      case "boolean":
        return true;
      case "null":
        return null;
      case undefined:
        return this.text("dry-run");
      default:
        return undefined;
    }
  }

  private object(schema: Json): Json | undefined {
    const properties = isRecord(schema.properties) ? schema.properties : {};
    const required = new Set(
      Array.isArray(schema.required) ? schema.required.filter((name) => typeof name === "string") : [],
    );
    const entries: [string, unknown][] = [];
    for (const name of new Set([...Object.keys(properties), ...required])) {
      if (!this.optional && !required.has(name)) continue;
      this.spend(name.length);
      const value = this.build(Object.hasOwn(properties, name) ? properties[name] : true);
      if (value !== undefined) entries.push([name, value]);
      else if (required.has(name)) return undefined;
    }
    return Object.fromEntries(entries);
  }

  private array(schema: Json): unknown[] | undefined {
    const least = typeof schema.minItems === "number" ? schema.minItems : 0;
    const most = typeof schema.maxItems === "number" ? schema.maxItems : Infinity;
    const fixed = Array.isArray(schema.prefixItems) ? schema.prefixItems : [];
    const wanted = Math.max(least, Math.min(most, this.optional ? Math.max(1, fixed.length) : 0));
    const items: unknown[] = [];
    while (items.length < wanted) {
      const value = this.build(items.length < fixed.length ? fixed[items.length] : (schema.items ?? true));
      if (value === undefined) return items.length >= least ? items : undefined;
      items.push(value);
    }
    return items;
  }

  private string(schema: Json): string {
    const known = typeof schema.format === "string" ? FORMATS.get(schema.format) : undefined;
    if (known !== undefined) return this.text(known);
    const least = typeof schema.minLength === "number" ? schema.minLength : 0;
    const most = typeof schema.maxLength === "number" ? schema.maxLength : Infinity;
    this.spend(Math.max(0, least));
    return this.text("dry-run".padEnd(least, " dry-run").slice(0, most));
  }

  /** The first alternative with a value, null only when nothing else has one. */
  private first(alternatives: (() => unknown)[]): unknown {
    let fallback: unknown;
    for (const alternative of alternatives) {
      const value = alternative();
      if (value === null) fallback = null;
      else if (value !== undefined) return value;
    }
    return fallback;
  }

  private follow(ref: string): unknown {
    if (this.following.has(ref)) return undefined;
    this.following.add(ref);
    try {
      return this.build(this.target(ref));
    } finally {
      this.following.delete(ref);
    }
  }

  /** The local schema a reference names (`#`, `#/$defs/<name>`), as the check resolves it. */
  private target(ref: string): unknown {
    if (ref === "#") return this.root;
    const [, name] = /^#\/(?:\$defs|definitions)\/([^/]+)$/.exec(ref) ?? [];
    if (name === undefined) return undefined;
    const defs = this.root.$defs ?? this.root.definitions;
    const key = name.replace(/~1/g, "/").replace(/~0/g, "~");
    return isRecord(defs) && Object.hasOwn(defs, key) ? defs[key] : undefined;
  }

  /** A part of an `allOf`, as what it names when it is a reference, so the parts can be merged. */
  private dereferenced(part: unknown): unknown {
    return isRecord(part) && typeof part.$ref === "string" ? this.target(part.$ref) : part;
  }

  /** A value the schema gives: undefined for an empty `enum`, which has none. */
  private literal(value: unknown): unknown {
    if (value === undefined) return undefined;
    if (!nestsWithin(value, MAX_PLACEHOLDER_DEPTH)) throw new TooLarge();
    this.spend(JSON.stringify(value).length);
    return value;
  }

  private text(value: string): string {
    this.spend(value.length);
    return value;
  }

  private spend(chars: number): void {
    this.chars += chars;
    // Written so that a count that is not a number stops the work too.
    if (!(this.chars <= MAX_PLACEHOLDER_CHARS)) throw new TooLarge();
  }
}

/**
 * A value that matches `schema` as a typed step's answer must and is within the limits above, or
 * undefined when none was found.
 */
export function placeholderOutput(schema: Json): Json | undefined {
  for (const optional of [true, false]) {
    try {
      const checked = checkStepOutput(schema, JSON.stringify(new Builder(schema, optional).build(schema)));
      // Measured on what the check returns, which is what is recorded: it can add defaults of its own.
      if (
        "value" in checked &&
        nestsWithin(checked.value, MAX_PLACEHOLDER_DEPTH) &&
        serializeOutput(checked.value).length <= MAX_PLACEHOLDER_CHARS
      )
        return checked.value;
    } catch (error) {
      if (!(error instanceof TooLarge)) throw error;
    }
  }
  return undefined;
}
