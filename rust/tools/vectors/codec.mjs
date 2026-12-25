/**
 * How a JavaScript value is written in a vector file. Plain JSON values are written exactly as
 * `JSON.stringify` writes them, so a recorded value's text is also the text the daemon would put on
 * the wire. What JSON cannot hold is an object with a `$` key, which `orrery-vectors` reads back:
 *
 *   undefined                {"$":"undefined"}          (a property holding it is left out, as in JSON)
 *   NaN, Infinity, -0        {"$":"number","v":"NaN"}
 *   bigint                   {"$":"bigint","v":"12"}
 *   Buffer, Uint8Array       {"$":"bytes","v":"<base64>"}
 *   Date                     {"$":"date","v":"<ISO time>"}, `v` null for an invalid one
 *   Map                      {"$":"map","v":[[key,value],…]}
 *   Set                      {"$":"set","v":[…]}
 *   an object with a `$` key {"$":"object","v":[[key,value],…]}
 */
const tag = (kind, v) => (v === undefined ? { $: kind } : { $: kind, v });

/** `value` as something `JSON.stringify` writes without losing anything. */
export function encode(value, seen = []) {
  switch (typeof value) {
    case "string":
    case "boolean":
      return value;
    case "undefined":
      return tag("undefined");
    case "number":
      return Number.isFinite(value) && !Object.is(value, -0)
        ? value
        : tag("number", Object.is(value, -0) ? "-0" : `${value}`);
    case "bigint":
      return tag("bigint", `${value}`);
    case "object":
      break;
    default:
      throw new TypeError(`a vector cannot hold a ${typeof value}`);
  }
  if (value === null) return null;
  if (seen.includes(value)) throw new TypeError("a vector cannot hold a value that contains itself");
  const inside = [...seen, value];
  if (value instanceof Uint8Array)
    return tag("bytes", Buffer.from(value.buffer, value.byteOffset, value.byteLength).toString("base64"));
  if (value instanceof Date) return tag("date", Number.isNaN(value.getTime()) ? null : value.toISOString());
  if (value instanceof Map)
    return tag(
      "map",
      [...value].map(([k, v]) => [encode(k, inside), encode(v, inside)]),
    );
  if (value instanceof Set)
    return tag(
      "set",
      [...value].map((v) => encode(v, inside)),
    );
  // Every element, holes included: `map` would skip them.
  if (Array.isArray(value)) return Array.from(value, (v) => encode(v, inside));
  const entries = Object.entries(value).filter(([, v]) => v !== undefined);
  if (Object.hasOwn(value, "$"))
    return tag(
      "object",
      entries.map(([k, v]) => [k, encode(v, inside)]),
    );
  // `fromEntries` defines a `__proto__` key as an ordinary property.
  return Object.fromEntries(entries.map(([k, v]) => [k, encode(v, inside)]));
}

/** The value `encode` was given, but for the properties holding `undefined` it left out. */
export function decode(value) {
  if (value === null || typeof value !== "object") return value;
  if (Array.isArray(value)) return value.map(decode);
  if (!Object.hasOwn(value, "$")) return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, decode(v)]));
  const { $: kind, v } = value;
  switch (kind) {
    case "undefined":
      return undefined;
    case "number":
      return Number(v);
    case "bigint":
      return BigInt(v);
    case "bytes":
      return Buffer.from(v, "base64");
    case "date":
      return new Date(v ?? NaN);
    case "map":
      return new Map(v.map(([k, x]) => [decode(k), decode(x)]));
    case "set":
      return new Set(v.map(decode));
    case "object":
      return Object.fromEntries(v.map(([k, x]) => [k, decode(x)]));
    default:
      throw new TypeError(`unknown vector tag ${JSON.stringify(kind)}`);
  }
}

/** What a thrown value says to whoever catches it. */
export function encodeError(error) {
  if (!(error instanceof Error)) return { thrown: encode(error) };
  const { code, details, issues } = error;
  return {
    name: error.name,
    ...(typeof code === "string" ? { code } : {}),
    message: error.message,
    ...(details === undefined ? {} : { details: encode(details) }),
    ...(Array.isArray(issues) ? { issues: encode(issues) } : {}),
  };
}
