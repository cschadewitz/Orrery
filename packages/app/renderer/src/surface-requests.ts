/**
 * A surface asked for from outside App's tree (#1233). The connection dialog lives in the
 * connection boundary, above the surfaces, so its "Add to this workspace" cannot navigate
 * itself: it asks here, App selects the surface, and the Remote daemons section takes the
 * request once, whether it was already on screen or mounts with the surface.
 *
 * A request carries what it was checked against: the profile's binding as the setup confirmed
 * it, and the daemon connection (its epoch) the app had at the click. The picker uses it only
 * while both still hold; otherwise it discards the shortcut and asks for a fresh pick.
 */
export type RequestedSurface = "config";

export interface RemoteFromTailnetRequest {
  /** Distinct per request, so a newer one replaces an open picker's selection. */
  seq: number;
  node: string;
  profileId: string;
  /** `profileBinding` of the profile as setup confirmed it. */
  binding: string;
  /** The daemon connection's epoch at the click: the workspace it is for. */
  epoch: number | undefined;
}

const listeners = new Set<(surface: RequestedSurface) => void>();
let pending: RemoteFromTailnetRequest | undefined;
let seq = 0;

/** Open Configuration with Remote daemons' "Add from your tailnet" on this machine. */
export function requestAddRemoteFromTailnet(request: Omit<RemoteFromTailnetRequest, "seq">): void {
  seq += 1;
  pending = { ...request, seq };
  for (const listener of [...listeners]) listener("config");
}

export function onSurfaceRequest(listener: (surface: RequestedSurface) => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** The request made, once. */
export function takeRemoteFromTailnetRequest(): RemoteFromTailnetRequest | undefined {
  const request = pending;
  pending = undefined;
  return request;
}
