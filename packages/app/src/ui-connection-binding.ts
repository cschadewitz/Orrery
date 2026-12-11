/**
 * The connection an agent-designed view is read on, as one opaque key (#1970, incubating flag
 * `agent-ui`): shared by the main process, which reads it at its dispatch boundary
 * (`main/ui-binding.ts`), and the renderer, which makes it of the connection it was last told
 * of (`renderer/src/chrome/use-connection-scope.ts`).
 *
 * One function so the two cannot drift: a read names the binding of the view that asks
 * (`expected`), the main process refuses it unless that is exactly the connection of the
 * moment, and the renderer draws an answer only when the binding it was read under is the one
 * it asked for. Both are string comparisons of what this function made.
 *
 * It is made of the connection target's epoch, the app's grant on that daemon
 * (`ConnectionMachine.authority`, #882) and the daemon's verified identity. Without a grant
 * there is no binding: nothing is read, and nothing compares equal to it.
 */

/** Compared for equality, never parsed. Undefined without a grant. */
export function uiConnectionBinding(
  epoch: number,
  authority: number | undefined,
  identity?: { workspaceId: string; instanceId: string },
): string | undefined {
  if (authority === undefined) return undefined;
  return JSON.stringify([epoch, authority, identity?.workspaceId ?? null, identity?.instanceId ?? null]);
}
