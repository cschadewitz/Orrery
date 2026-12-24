/**
 * Main's flag gates on saved HTTPS connections (#1646) and Add a machine's Docker path (#1863),
 * as the IPC handlers and the preload's synchronous reads apply them. Saved HTTPS connections
 * come with the experimental `tailnet-https` flag (or an opt-in to `tailnet-hosts`, which held them
 * before) or the incubating `docker-images` flag; the Docker path with `docker-images` alone, which app configuration can never turn on.
 */
import { dockerImagesEnabled, httpsConnectionsEnabled } from "@orrery/protocol/tailnet";
import { ConnectionRefusal } from "./connection-target.js";

/** The flags' context (environment and owner opt-ins); main's own when omitted. */
type FeatureContext = Parameters<typeof httpsConnectionsEnabled>[0];

export const HTTPS_CONNECTIONS_REFUSAL = "Saved HTTPS connections need the tailnet-https or docker-images flag.";

/** Runs a saved HTTPS connection operation, or refuses when neither flag offers them. */
export function whileHttpsConnectionsOffered<T>(run: () => T, features?: FeatureContext): T {
  if (!httpsConnectionsEnabled(features)) throw new ConnectionRefusal(HTTPS_CONNECTIONS_REFUSAL);
  return run();
}

/** What the preload reads once, synchronously: which of the two the renderer is offered. */
export function connectionOffers(features?: FeatureContext): { https: boolean; docker: boolean } {
  return { https: httpsConnectionsEnabled(features), docker: dockerImagesEnabled(features) };
}
