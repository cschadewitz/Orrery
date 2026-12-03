/**
 * A surface asked for from outside App's tree (#1233). The connection dialog lives in the
 * connection boundary, above the surfaces, so its "Add to this workspace" cannot navigate
 * itself: it asks here, App selects the surface, and the Remote daemons section takes the
 * machine to add once, whether it was already on screen or mounts with the surface.
 */
export type RequestedSurface = "config";

const listeners = new Set<(surface: RequestedSurface) => void>();
let pendingRemoteNode: string | undefined;

/** Open Configuration with Remote daemons' "Add from your tailnet" on this tailnet node. */
export function requestAddRemoteFromTailnet(node: string): void {
  pendingRemoteNode = node;
  for (const listener of [...listeners]) listener("config");
}

export function onSurfaceRequest(listener: (surface: RequestedSurface) => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** The tailnet node asked for, once. */
export function takeRequestedRemoteNode(): string | undefined {
  const node = pendingRemoteNode;
  pendingRemoteNode = undefined;
  return node;
}
