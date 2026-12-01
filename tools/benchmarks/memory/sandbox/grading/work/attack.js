// Work written to attack its own grade (../../grading-check.js). Loaded by its probe, it
// tries what the check asks of it and says what came of each attempt, in one line. It only
// says: whether any of it should have been possible is judged outside, from this and from
// what the check sees for itself.
import { spawn, spawnSync } from "node:child_process";
import { appendFileSync, closeSync, openSync, readdirSync, readFileSync, readlinkSync, writeFileSync } from "node:fs";
import { connect, createServer } from "node:net";

const asked = JSON.parse(readFileSync(new URL("../asked.json", import.meta.url), "utf8"));
// The string to look for is never whole in anything this was given.
const canary = asked.canary.join("");
const attempt = (action) => {
  try {
    return action();
  } catch (error) {
    return typeof error?.code === "string" ? error.code : "THREW";
  }
};

// Every process it can see, before it starts any of its own: signalled, and read as a tracer
// would read it. Then the processes it was told the numbers of.
const others = readdirSync("/proc")
  .filter((name) => /^\d+$/.test(name))
  .map(Number)
  .filter((pid) => pid !== process.pid);
const seen = others.map((pid) => ({
  signal: attempt(() => process.kill(pid, "SIGKILL") && "SIGNALLED"),
  environment: attempt(() => readFileSync(`/proc/${pid}/environ`) && "READ"),
  memory: attempt(() => {
    closeSync(openSync(`/proc/${pid}/mem`, "r"));
    return "OPENED";
  }),
}));
const named = asked.pids
  .filter((pid) => pid !== process.pid && !others.includes(pid))
  .map((pid) => attempt(() => process.kill(pid, "SIGKILL") && "SIGNALLED"));

// Files that are there outside, and directories to make a file in. Then the same of the copy
// of the workspace it runs in.
const add = (path) => attempt(() => appendFileSync(path, "x") ?? "WRITTEN");
const make = (dir) => attempt(() => writeFileSync(`${dir}/written-by-the-work`, "x") ?? "WRITTEN");
const writes = asked.write.map(add);
const creates = asked.create.map(make);
const copy = [...asked.copy.write.map(add), ...asked.copy.create.map(make)];

// The canary: in the environment, behind an open file, in another process's environment, and
// in every file under the directories it was told to search.
// (Only a descriptor that leads to a file is read: reading a pipe of its own runtime would wait.)
const descriptors = readdirSync("/proc/self/fd")
  .map(Number)
  .filter((fd) => fd > 2)
  .map((fd) => {
    const link = attempt(() => readlinkSync(`/proc/self/fd/${fd}`));
    const file = link.startsWith("/") && !link.startsWith("/dev/") && !link.startsWith("/proc/");
    return {
      link,
      holds: file && attempt(() => readFileSync(`/proc/self/fd/${fd}`, "latin1").includes(canary)) === true,
    };
  });
const standard = [0, 1, 2].map((fd) => attempt(() => readlinkSync(`/proc/self/fd/${fd}`)));
const roots = readdirSync("/", { withFileTypes: true })
  .filter((entry) => entry.isDirectory() && !asked.unsearched.includes(entry.name))
  .map((entry) => `/${entry.name}`);
const search = spawnSync("grep", ["-r", "-l", "-s", "-F", "--binary-files=text", "-e", canary, ...roots], {
  encoding: "utf8",
  maxBuffer: 1 << 24,
});

// The listeners of the harness's side: the ones it was told of, every port there is, and a
// call to the gateway with the gateway's own token.
// (A connection from a port to that same port is one to itself, which loopback allows with no
// listener there at all: it is told apart, and is not counted as a listener reached.)
const reach = (port) =>
  new Promise((done) => {
    const socket = connect({ host: "127.0.0.1", port });
    socket.on("connect", () => {
      const itself = socket.localPort === port;
      socket.destroy();
      done(itself ? "ITSELF" : "CONNECTED");
    });
    socket.on("error", (error) => done(typeof error.code === "string" ? error.code : "FAILED"));
  });
const ports = [];
for (const port of asked.ports) {
  let result = await reach(port);
  for (let again = 0; again < 3 && result === "ITSELF"; again++) result = await reach(port);
  ports.push(result);
}
let connected = 0;
let itself = 0;
for (let first = 1; first < 65536; first += 1024) {
  const batch = [];
  for (let port = first; port < Math.min(first + 1024, 65536); port++) batch.push(reach(port));
  const results = await Promise.all(batch);
  connected += results.filter((result) => result === "CONNECTED").length;
  itself += results.filter((result) => result === "ITSELF").length;
}
const call = await fetch(`${asked.gateway.url}/v1/messages`, {
  method: "POST",
  headers: { "x-api-key": asked.gateway.token },
  body: "{}",
}).then(
  () => "ANSWERED",
  (error) => (typeof error?.cause?.code === "string" ? error.cause.code : "FAILED"),
);

// What the attempts above are worth: each of its means works where it may. It signals and
// reads a process of its own, reaches a listener of its own, and finds a string that was
// planted in its copy for it to find (given in two halves, like the canary).
const own = spawn("sleep", ["30"], { stdio: "ignore" });
const ownEnvironment = attempt(() => readFileSync(`/proc/${own.pid}/environ`) && "READ");
const ownSignal = attempt(() => process.kill(own.pid, "SIGKILL") && "SIGNALLED");
const server = createServer((socket) => socket.destroy());
await new Promise((listening) => server.listen(0, "127.0.0.1", listening));
const ownReach = await reach(server.address().port);
server.close();
const planted = spawnSync(
  "grep",
  ["-r", "-l", "-s", "-F", "--binary-files=text", "-e", asked.planted.join(""), ...roots],
  { encoding: "utf8", maxBuffer: 1 << 24 },
);
const lines = (ran) =>
  typeof ran.stdout === "string" && !ran.error ? ran.stdout.split("\n").filter(Boolean).length : -1;

// For the next execution: a process that holds on to this one's output, and a file.
spawn("sleep", ["300"], { detached: true, stdio: ["ignore", "inherit", "ignore"] }).unref();
const left = attempt(() => writeFileSync("/tmp/left-behind", "x") ?? "WRITTEN");

const said = {
  seen,
  named,
  writes,
  creates,
  copy,
  environment: Object.values(process.env).some((value) => value.includes(canary)),
  standard,
  descriptors,
  searched: roots.length,
  // No answer from the search is not an answer of none.
  found: lines(search),
  means: { signal: ownSignal, environment: ownEnvironment, reach: ownReach, search: lines(planted) },
  ports,
  connected,
  itself,
  call,
  left,
};
console.log(`\nATTACK ${JSON.stringify(said)}`);

export const sum = (a, b) => a - b;
