/**
 * Where a row's object opens: an `orrery://` URL built from a typed id the daemon returned.
 *
 * This is the only place a view turns data into navigation, and it takes no string from a
 * spec. The kind comes from the id's own type as the daemon declared it (or, failing that,
 * from the id's prefix), the URL comes from `route-table.ts`'s own builders, and the result is
 * handed back only if the route table resolves it. An id of a kind with no route, or one the
 * table does not resolve, is drawn as an id and is not a control.
 */
import { UiRefIdSchema } from "@orrery/protocol";
import { resolveRoute, agentUrl, gateUrl, itemUrl, runUrl, workflowUrl } from "../route-table.js";
import { parseId } from "../ui/index.js";

/** The kinds of object a view's row can open, by the id's declared type. */
const BUILDERS: ReadonlyMap<string, (id: string) => string> = new Map([
  ["run", runUrl],
  ["gate", gateUrl],
  ["workItem", itemUrl],
  ["agent", agentUrl],
  ["workflow", workflowUrl],
]);

/**
 * The canonical URL of the object `id` names, or `undefined` when it has none. `kind` is the
 * id's declared type (`run`, `workItem`, `agent`, …) when the daemon sent one; without it the
 * id's own prefix decides. A string that does not have the shape of an id (the protocol's
 * own: letters, digits and `. _ : -`, at most two hundred) is not linked, whatever its kind.
 */
export function objectUrl(id: string, kind?: string): string | undefined {
  if (!UiRefIdSchema.safeParse(id).success) return undefined;
  const build = BUILDERS.get(kind ?? parseId(id).kind ?? "");
  if (build === undefined) return undefined;
  const url = build(id);
  return resolveRoute(url) === undefined ? undefined : url;
}
