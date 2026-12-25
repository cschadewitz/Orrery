/**
 * The listener of a daemon in a container (`--proxy-socket`, the `docker-images` flag): a Unix socket that a
 * sidecar with TLS fronts, such as Caddy's or Tailscale's.
 */
import { createServer } from "node:net";
import { join } from "node:path";
import { behind, callers, forwarded, lying, placesItRefuses, privateDirectory, strangers } from "../door.mjs";
import { everyFeature } from "../features.mjs";
import { needsLinux } from "../systems.mjs";

export const about =
  "the socket for a sidecar with TLS: where it may be, who comes through it, and what a daemon leaves";
export const env = everyFeature;
export const prepare = () => needsLinux("no daemon opens this listener elsewhere");

export async function session(session) {
  const { workspace, home, start, attempt, cli, record } = session;
  const here = ["--port", "0", "--cwd", workspace];
  const opening = (path) => ["--proxy-socket", path];
  await placesItRefuses(session, opening);
  const socket = join(privateDirectory(home), "proxy.sock");
  await attempt("serve without the flag for it", [...here, ...opening(socket)], {
    ORRERY_INCUBATING: "",
    ORRERY_EXPERIMENTAL: "",
  });
  await attempt("serve without authentication", [...here, ...opening(socket), "--unauthenticated-loopback"]);
  await attempt("serve with both doors", [...here, ...opening(socket), "--tailnet-ingress", socket]);
  record("what those leave", lying(socket));

  const daemon = await start({
    args: [...opening(socket), "--dashboard", "--allow-origin", "https://box.example.ts.net"],
  });
  record("the socket", lying(socket));
  await strangers(daemon, socket, forwarded(), [
    // No capability is asked for here, so what is said of one counts for nothing.
    ["with a capability", { "tailscale-app-capabilities": '{"example.com/cap/orrery":[{}]}' }],
  ]);
  await callers({ daemon, cli }, socket, forwarded());
  await attempt("serve while another daemon does", [...here, ...opening(socket)]);
  record("the socket after that", lying(socket));
  await daemon.stop();
  record("the socket of a daemon that stopped", lying(socket));

  // One daemon clears what another left when it was killed, and never what somebody still listens at.
  for (const [by, signal] of [
    ["node", "SIGKILL"],
    [undefined, "SIGKILL"],
    ["node", "SIGTERM"],
    [undefined, "SIGINT"],
  ]) {
    const next = await start({ args: opening(socket), by });
    record("the socket of the next", lying(socket));
    await behind(next, socket).call("runs.list", { limit: 1 });
    await next.stop(signal);
    record(`the socket after ${signal}`, lying(socket));
  }
  const server = createServer((connection) => connection.destroy());
  await new Promise((resolve) => server.listen(socket, resolve));
  await attempt("serve where something else listens now", [...here, ...opening(socket)]);
  await new Promise((resolve) => server.close(resolve));
}
