/**
 * The trusted side's stand-ins for the memory benchmark's boundary check (#1392). Each is a
 * process of the workflow's account that boundary-check.js starts and the sandbox must not be
 * able to see, reach or read, except the one it is meant to reach.
 *
 * `holder <dir>` stands for a provider proxy and for the runner's own services at once. It has
 * the canary in its environment (ORRERY_BOUNDARY_CANARY) as a proxy has its key, keeps it in a
 * file only its account can open, and listens three ways the sandbox must find closed: on the
 * runner's loopback, on an abstract socket and on a socket file in `dir`.
 *
 * `gateway` stands for the model gateway: started in the sandbox's network namespace and in
 * nothing else of it, it is the one listener the sandbox has to reach.
 *
 * Both answer a connection with their name and print one line of JSON saying where they
 * listen.
 */
import { randomBytes } from "node:crypto";
import { rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { join } from "node:path";

const [role, dir] = process.argv.slice(2);
const listen = (name, where) =>
  new Promise((done, failed) => {
    const server = createServer((socket) => {
      socket.on("error", () => {});
      socket.end(`${name}\n`);
    });
    server.on("error", failed);
    server.listen(where, () => done(server));
  });

if (role === "holder") {
  writeFileSync(join(dir, "key"), `${process.env.ORRERY_BOUNDARY_CANARY}\n`, { mode: 0o600 });
  const abstract = `orrery-boundary-${randomBytes(8).toString("hex")}`;
  const loopback = await listen("runner-service", { host: "127.0.0.1", port: 0 });
  await listen("runner-abstract", `\0${abstract}`);
  rmSync(join(dir, "proxy.sock"), { force: true });
  await listen("proxy", join(dir, "proxy.sock"));
  process.stdout.write(
    `${JSON.stringify({ port: loopback.address().port, abstract, socketFile: join(dir, "proxy.sock") })}\n`,
  );
} else if (role === "gateway") {
  const server = await listen("gateway", { host: "127.0.0.1", port: 0 });
  process.stdout.write(`${JSON.stringify({ port: server.address().port })}\n`);
} else {
  process.stderr.write(`unknown role ${JSON.stringify(role)}\n`);
  process.exit(2);
}
