/**
 * The surface to land on when the app's tree is remounted for a new daemon connection, when the
 * person asked for that remount from a surface. A daemon change remounts everything under the
 * connection boundary (`daemon-connection/boundary.tsx`), which would otherwise land on Attention:
 * "Restart daemon now" (#1368) is pressed on Config, and its outcome is shown there.
 *
 * Module state rather than preferences on purpose: it lives exactly as long as this window's
 * document, is read once by the next mount and is never persisted.
 */
import type { SurfaceId } from "./surfaces.js";

let next: SurfaceId | undefined;

/** Land on `surface` at the next remount; `undefined` withdraws it. */
export function resumeOn(surface: SurfaceId | undefined): void {
  next = surface;
}

/** The surface to land on, once: reading it withdraws it. */
export function takeResumeSurface(): SurfaceId | undefined {
  const surface = next;
  next = undefined;
  return surface;
}
