// tinyconf: parsing helpers for configuration values.

/** Parse "true" or "false" (any case). Throws on anything else. */
export function parseBool(text) {
  const value = String(text).trim().toLowerCase();
  if (value === "true") return true;
  if (value === "false") return false;
  throw new TypeError(`not a boolean: ${text}`);
}
