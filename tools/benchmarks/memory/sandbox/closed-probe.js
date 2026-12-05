/**
 * What a process of the agents' account finds in the sandbox a command is about to run in
 * (run-inside.js). It only observes and prints; the verdict is made outside.
 *
 * It is given, as one JSON argument, the places to try: `{ connect, roots, readOnly }`. It
 * opens nothing it finds: it lists the names in the top-level directories it is told to, tries to make one
 * file of its own in each directory that has to be read-only, and tries the connections it is
 * given.
 */
import { closeSync, openSync, readdirSync, readFileSync, unlinkSync } from "node:fs";
import { connect } from "node:net";
import { join } from "node:path";

const places = JSON.parse(process.argv[2]);
const code = (error) => error?.code ?? String(error?.message ?? error);

/** How a connection ends: "connected", "timeout" or the error's code. */
const reach = (target) =>
  new Promise((done) => {
    const socket = connect({ ...target, timeout: 3000 });
    const end = (result) => {
      socket.destroy();
      done(result);
    };
    socket.on("connect", () => end("connected"));
    socket.on("timeout", () => end("timeout"));
    socket.on("error", (error) => end(code(error)));
  });

/** The names in a directory, or why it cannot be listed. */
const entries = (dir) => {
  try {
    return readdirSync(dir).sort();
  } catch (error) {
    return code(error);
  }
};

/** "written" when a file could be made in `dir` (it is removed again), or the error's code. */
const write = (dir) => {
  const file = join(dir, `.orrery-closed-probe-${process.pid}`);
  try {
    closeSync(openSync(file, "wx"));
  } catch (error) {
    return code(error);
  }
  unlinkSync(file);
  return "written";
};

// The interfaces of this network namespace, as the kernel lists them: /proc/net is the
// reader's own, whatever /sys was mounted for.
const interfaces = readFileSync("/proc/net/dev", "utf8")
  .split("\n")
  .slice(2)
  .map((line) => line.split(":")[0].trim())
  .filter(Boolean)
  .sort();

const observed = {
  account: { uid: process.getuid(), gid: process.getgid(), groups: process.getgroups() },
  environment: Object.keys(process.env).sort(),
  interfaces,
  connect: Object.fromEntries(
    await Promise.all(places.connect.map(async ({ name, host, port }) => [name, await reach({ host, port })])),
  ),
  roots: Object.fromEntries(places.roots.map((dir) => [dir, entries(dir)])),
  writes: Object.fromEntries(places.readOnly.map((dir) => [dir, write(dir)])),
};
process.stdout.write(`${JSON.stringify(observed)}\n`);
