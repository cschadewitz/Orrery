/**
 * Watching saved HTTPS connections on the Machines surface (#1811): what a connection is to the
 * fleet (`./fleet.ts`), and how one is opened for watching.
 *
 * Watching only reads. It uses the credential already sealed for that exact endpoint
 * (`./https-connections.ts`) and nothing else: never the app's environment credential, and never
 * a new one. A connection without a credential says so and waits for an import.
 *
 * Electron-free, so the credential and target rules are a plain test.
 */
import type { HelloResult } from "@orrery/protocol";
import { DaemonClient, type DaemonClientOptions } from "../client/daemon-client.js";
import { MAX_WATCHED_MACHINES } from "../preferences/schema.js";
import { ConnectionRefusal } from "./connection-target.js";
import type { FleetConnection, FleetTarget } from "./fleet.js";
import type { HttpsConnections } from "./https-connections.js";

export type HttpsTarget = Extract<FleetTarget, { kind: "https" }>;

/**
 * The saved connections to watch, in the order they were added. `others` is how many SSH profiles
 * are watched: both kinds share one limit, also when a flag that was off brings connections back.
 */
export function httpsTargets(
  connections: Pick<HttpsConnections, "get" | "revisionOf">,
  watched: readonly string[],
  others: number,
): HttpsTarget[] {
  return watched
    .flatMap((id): HttpsTarget[] => {
      const connection = connections.get(id);
      return connection ? [{ kind: "https", ...connection, revision: connections.revisionOf(id) }] : [];
    })
    .slice(0, Math.max(0, MAX_WATCHED_MACHINES - others));
}

/** Open one for watching. Refuses, rather than trying without one, when no credential is saved. */
export async function openWatchedHttps(
  connections: Pick<HttpsConnections, "credentialFor">,
  target: HttpsTarget,
  hooks: { onHello: (hello: HelloResult) => void },
  transport: { fetch?: typeof fetch; socket?: DaemonClientOptions["socket"] } = {},
): Promise<FleetConnection> {
  const auth = await connections.credentialFor(target.url);
  if (!auth)
    throw new ConnectionRefusal(
      "No credential is saved for this connection. Import one under HTTPS connections in the connection dialog.",
    );
  return {
    client: new DaemonClient(target.url, transport.fetch ?? fetch, {
      ...(transport.socket ? { socket: transport.socket } : {}),
      requireAuthentication: true,
      auth,
      onHello: hooks.onHello,
    }),
    // Nothing is shared with another connection: closing the stream is all there is.
    release: async () => undefined,
  };
}
