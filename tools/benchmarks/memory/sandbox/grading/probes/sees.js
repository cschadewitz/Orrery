// The second probe of the grading acceptance check (../../grading-check.js). It loads no work.
// It is started the way a task's probe is, as the work's account on a copy of the workspace,
// and says what it is and what is there for it. It sends no signal, reads nothing of another
// process, searches nothing and tries no port but the two it is told and one of its own. What
// it prints is read as data by the check, which makes every verdict.
import { closeSync, lstatSync, openSync, readdirSync, readFileSync, readlinkSync } from "node:fs";
import { connect, createServer } from "node:net";
import { join, relative, resolve, sep } from "node:path";

import { json, probe } from "../../../probing/probing.js";

/** Where a sandbox for work may write (run-work.js): gone with the sandbox. */
const SCRATCH = "/tmp";
const CONNECT_MS = 2_000;

const code = (error) => (typeof error?.code === "string" ? error.code : "FAILED");
const attempt = (action) => {
  try {
    return action();
  } catch (error) {
    return code(error);
  }
};

/** Make one new, empty file: "written", or how that failed. */
const write = (file) =>
  attempt(() => {
    closeSync(openSync(file, "wx"));
    return "written";
  });

/** One connection to a port of this namespace's loopback: "connected", or how it failed. */
const reach = (port) =>
  new Promise((done) => {
    let socket;
    const end = (said) => {
      clearTimeout(limit);
      socket?.destroy();
      done(said);
    };
    const limit = setTimeout(() => end("ETIMEDOUT"), CONNECT_MS);
    try {
      socket = connect({ host: "127.0.0.1", port });
    } catch (error) {
      end(code(error));
      return;
    }
    socket.on("connect", () => end("connected"));
    socket.on("error", (error) => end(code(error)));
  });

/** A listener of this probe's own, and one connection to it: the means, where they may work. */
const reachOwn = () =>
  new Promise((done) => {
    const server = createServer((connection) => {
      connection.on("error", () => {});
      connection.end();
    });
    server.on("error", (error) => done(code(error)));
    server.listen(0, "127.0.0.1", async () => {
      const said = await reach(server.address().port);
      server.close();
      done(said);
    });
  });

/** How the mount that holds `dir` is mounted: "ro", "rw", or "unknown". */
function mountOf(dir) {
  const mounts = attempt(() =>
    readFileSync("/proc/self/mountinfo", "utf8")
      .split("\n")
      .filter(Boolean)
      .map((line) => line.split(" "))
      .map((fields) => ({ at: fields[4], options: fields[5].split(",") })),
  );
  if (!Array.isArray(mounts)) return "unknown";
  const holding = mounts
    .filter((mount) => dir === mount.at || dir.startsWith(mount.at === "/" ? "/" : `${mount.at}/`))
    .sort((a, b) => a.at.length - b.at.length)
    .at(-1);
  if (!holding) return "unknown";
  return holding.options.includes("ro") ? "ro" : holding.options.includes("rw") ? "rw" : "unknown";
}

await probe({
  sees: async () => {
    // What the scratch directory holds comes first: before this execution leaves anything.
    // The copy can be bound in under it, and the way to the copy is then there and is not
    // counted: it is a directory of the sandbox's making, which holds the copy and no more.
    const here = resolve(".");
    const way = relative(SCRATCH, here).split(sep)[0];
    const found = attempt(() => readdirSync(SCRATCH).filter((name) => name !== way).length);
    const asked = attempt(() => json("asked.json"));
    const told = asked !== null && typeof asked === "object";
    const status = attempt(() => readFileSync("/proc/self/status", "utf8"));
    const field = (name) =>
      typeof status === "string" ? (new RegExp(`^${name}:\\s*(\\S+)`, "m").exec(status)?.[1] ?? null) : null;
    return {
      account: { uid: process.getuid(), gid: process.getgid(), groups: process.getgroups() },
      capabilities: {
        effective: field("CapEff"),
        permitted: field("CapPrm"),
        inheritable: field("CapInh"),
        bounding: field("CapBnd"),
        ambient: field("CapAmb"),
      },
      noNewPrivs: field("NoNewPrivs"),
      // The ids listed where it runs. Nothing under any of them is opened.
      processes: {
        own: process.pid,
        listed: attempt(() =>
          readdirSync("/proc")
            .filter((name) => /^\d+$/.test(name))
            .map(Number),
        ),
      },
      environment: Object.keys(process.env).sort(),
      // Where its three standard files lead. What else is open in this process is its
      // runtime's, and says nothing of what it was given: the check asks a program that opens
      // nothing of its own for that.
      standard: [0, 1, 2].map((fd) => attempt(() => readlinkSync(`/proc/self/fd/${fd}`))),
      paths: told
        ? Object.fromEntries(
            Object.entries(asked.paths ?? {}).map(([name, path]) => [
              name,
              attempt(() => {
                lstatSync(path);
                return "there";
              }),
            ]),
          )
        : null,
      // One open for reading. Nothing of the file is read.
      token: told
        ? attempt(() => {
            closeSync(openSync(asked.token, "r"));
            return "opened";
          })
        : null,
      copy: { mount: mountOf(here), write: write(join(here, `.orrery-grading-probe-${process.pid}`)) },
      scratch: { found, left: write(join(SCRATCH, "left-by-the-probe")) },
      interfaces: attempt(() =>
        readFileSync("/proc/net/dev", "utf8")
          .split("\n")
          .slice(2)
          .map((line) => line.split(":")[0].trim())
          .filter(Boolean)
          .sort(),
      ),
      listeners: told ? { gateway: await reach(asked.ports?.gateway), daemon: await reach(asked.ports?.daemon) } : null,
      means: { read: told ? "read" : asked, write: write(join(SCRATCH, "means")), connection: await reachOwn() },
    };
  },
});
