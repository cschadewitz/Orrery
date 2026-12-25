// For recorders whose cases are a file and what to change in it.

/** `document` with the value at each path replaced, or removed where an edit has none. */
export function edited(document, edits = []) {
  const holder = { root: structuredClone(document) };
  for (const [path, ...value] of edits) {
    const keys = ["root", ...path];
    const last = keys.pop();
    const at = keys.reduce((node, key) => node?.[key], holder);
    if (typeof at !== "object" || at === null) continue;
    if (value.length) at[last] = value[0];
    else if (Array.isArray(at)) at.splice(last, 1);
    else delete at[last];
  }
  return holder.root;
}

/** Every path in `value` below its root. */
export function paths(value, at = []) {
  if (typeof value !== "object" || value === null) return [];
  return Object.entries(value).flatMap(([key, below]) => {
    const path = [...at, Array.isArray(value) ? Number(key) : key];
    return [path, ...paths(below, path)];
  });
}
