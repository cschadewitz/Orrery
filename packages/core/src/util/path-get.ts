/** Safe dotted-path lookup used by templates and expressions: `a.b[0].c`. */
export function pathGet(root: unknown, path: string): unknown {
  if (path === "" || path === ".") return root;
  const parts = path
    .replace(/\[(\d+)\]/g, ".$1")
    .split(".")
    .filter((p) => p.length > 0);
  let cur: unknown = root;
  for (const part of parts) {
    if (cur === null || cur === undefined) return undefined;
    if (typeof cur !== "object") return undefined;
    if (part === "__proto__" || part === "constructor" || part === "prototype") return undefined;
    cur = (cur as Record<string, unknown>)[part];
  }
  return cur;
}

/**
 * One field of an artifact's data, as decisions, deliverable checks and eval graders read it: an
 * exact top-level key wins when both it and a nested path exist.
 */
export function artifactFieldGet(data: Record<string, unknown>, field: string): unknown {
  return Object.hasOwn(data, field) ? data[field] : pathGet(data, field);
}
