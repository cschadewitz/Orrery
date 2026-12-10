/**
 * Hooks (#1950, incubating flag `hooks`; docs/hooks.md): canonical JSON, the one serialization of
 * a hook document. An envelope's bytes are its canonical JSON in UTF-8, so the same envelope is
 * always the same bytes and its byte bound is measured on exactly what a hook receives
 * (`delivery.ts`). Object keys are sorted by UTF-16 code unit, there is no whitespace, arrays
 * keep their order and an object property whose value is `undefined` is left out (YAML and JSON
 * cannot write one). Anything JSON cannot hold exactly (a non-finite number, a bigint, a function,
 * a symbol, an object that is not a plain object or array) is refused rather than coerced, so two
 * different values never share a canonical form.
 */

/** `value` as canonical JSON. Throws on a value JSON cannot represent exactly. */
export function canonicalHookJson(value: unknown): string {
  if (value === null || typeof value === "boolean" || typeof value === "string") return JSON.stringify(value);
  if (typeof value === "number") {
    if (!Number.isFinite(value)) throw new TypeError("canonical JSON has no non-finite numbers");
    return JSON.stringify(value);
  }
  if (Array.isArray(value)) return `[${value.map((item) => canonicalHookJson(item)).join(",")}]`;
  if (typeof value === "object" && isPlain(value)) {
    const entries = Object.entries(value)
      .filter(([, item]) => item !== undefined)
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
    return `{${entries.map(([key, item]) => `${JSON.stringify(key)}:${canonicalHookJson(item)}`).join(",")}}`;
  }
  throw new TypeError(`canonical JSON cannot hold a value of type ${typeof value}`);
}

function isPlain(value: object): boolean {
  const prototype: unknown = Object.getPrototypeOf(value);
  return prototype === Object.prototype || prototype === null;
}
