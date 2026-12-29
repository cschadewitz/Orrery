/**
 * Other daemons this one is linked with over ssh: which there are, what each was enrolled for, and what
 * enrolling asks, sends and leaves behind. The daemon at the other end is the TypeScript one both times.
 * `wire-fleet` and `wire-coordinator-linked` take `neighbours` from here.
 */
import { spawnSync } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { Agent, createServer as httpServer, request as httpRequest } from "node:http";
import { connect, createServer } from "node:net";
import { userInfo } from "node:os";
import { dirname, join } from "node:path";
import { CLI_ENTRY, loopbackSshd, startTestDaemon } from "../../../../packages/testing/dist/two-daemons.js";
import { everyFeature } from "../features.mjs";
import { needsPosix } from "../systems.mjs";
import { GATED, HELLO, auditOf, credentialsOf, send, withWorkflows } from "./wire-auth.mjs";

export const about = "remote daemons over ssh: list, binding and enrolling for delegation, dashboard and coordinator";
export const env = everyFeature;
export const prepare = (workspace) => withWorkflows(workspace);

/** The ports go into the configuration, so both daemons that are compared get the same ones. */
const PORTS = new Map();
function listen(server, name) {
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(PORTS.get(name) ?? 0, "127.0.0.1", () => {
      PORTS.set(name, server.address().port);
      resolve(server.address().port);
    });
  });
}

/** What stands between this machine's sshd and a daemon: it can be cut, sees what is sent, and can answer. */
export async function wayTo(name, target) {
  const way = { said: [], target, instead: undefined, change: undefined };
  const sockets = new Set();
  const open = () => {
    const server = httpServer((request, response) => {
      const chunks = [];
      request.on("data", (chunk) => chunks.push(chunk));
      request.on("end", async () => {
        const body = Buffer.concat(chunks);
        let call = {};
        try {
          call = JSON.parse(body.toString("utf8"));
        } catch {
          // Not a call.
        }
        const { authorization } = request.headers;
        const seen = {
          path: request.url,
          method: call.method,
          params: call.params,
          credential: Boolean(authorization),
        };
        way.said.push(seen);
        const own = await way.instead?.(seen);
        if (own === "cut") return request.socket.destroy();
        if (own === "nothing") return;
        if (own) {
          response.writeHead(own.status ?? 200, { "content-type": "application/json" });
          return response.end(JSON.stringify({ kind: "response", id: call.id, ...own.body }));
        }
        // One connection here is one there: who answers is proved for each connection.
        request.socket.agent ??= new Agent({ keepAlive: true, maxSockets: 1 });
        const headers = { ...request.headers, host: `127.0.0.1:${way.target}` };
        const to = {
          host: "127.0.0.1",
          port: way.target,
          agent: request.socket.agent,
          method: request.method,
          headers,
        };
        const forward = httpRequest({ ...to, path: request.url }, (answer) => {
          const parts = [];
          answer.on("data", (chunk) => parts.push(chunk));
          answer.on("end", () => {
            let text = Buffer.concat(parts);
            if (way.change) text = Buffer.from(changed(way.change, seen, text.toString("utf8")));
            const { "content-length": _, "transfer-encoding": __, ...kept } = answer.headers;
            response.writeHead(answer.statusCode, { ...kept, "content-length": text.length });
            response.end(text);
          });
        });
        forward.on("error", () => request.socket.destroy());
        forward.end(body);
      });
    });
    server.on("connection", (socket) => {
      sockets.add(socket);
      socket.on("close", () => {
        sockets.delete(socket);
        socket.agent?.destroy();
      });
      socket.on("error", () => undefined);
    });
    server.on("upgrade", (request, socket, head) => {
      way.said.push({ path: request.url, upgrade: true, credential: Boolean(request.headers.authorization) });
      const there = connect(way.target, "127.0.0.1", () => {
        const lines = [`${request.method} ${request.url} HTTP/1.1`];
        for (let i = 0; i < request.rawHeaders.length; i += 2)
          lines.push(`${request.rawHeaders[i]}: ${request.rawHeaders[i + 1]}`);
        there.write(`${lines.join("\r\n")}\r\n\r\n`);
        there.write(head);
        there.pipe(socket).pipe(there);
      });
      there.on("error", () => socket.destroy());
      socket.on("close", () => there.destroy());
    });
    way.server = server;
    return listen(server, name);
  };
  way.port = await open();
  way.offline = async () => {
    const closed = new Promise((resolve) => way.server.close(resolve));
    for (const socket of sockets) socket.destroy();
    await closed;
  };
  way.online = open;
  /** What was sent there since the last look, each kind of request once unless `all` of them are asked for. */
  way.sent = ({ all = false } = {}) => {
    const lines = way.said
      .splice(0)
      .map(({ path, method, upgrade, credential }) =>
        [upgrade ? "socket" : path, method, credential ? "with the credential" : "without a credential"]
          .filter(Boolean)
          .join(" "),
      );
    return all ? lines : [...new Set(lines)].sort();
  };
  return way;
}

const changed = (change, seen, text) => {
  let body;
  try {
    body = JSON.parse(text);
  } catch {
    return text;
  }
  return JSON.stringify(change(seen, body) ?? body);
};

/**
 * An sshd for this user alone and, behind it, a daemon for each of `names`, with gates to wait at. They
 * live beside the workspace that is compared. `remotes` is what the configuration then says of them.
 * `there` adds to what each of them has: more `workflows`, and `config` beside them, which may be made of the
 * neighbourhood as it is before they start (`near.remote` is how one of them reaches a daemon over this sshd).
 */
export async function neighbours(
  workspace,
  names,
  { flags = everyFeature, args = {}, there: { workflows = [], config = {} } = {} } = {},
) {
  const offered = [GATED["wire-gate"], ...workflows];
  needsPosix("it needs an sshd and shell scripts behind it");
  const at = join(dirname(workspace), "remote");
  rmSync(at, { recursive: true, force: true });
  mkdirSync(join(at, "home"), { recursive: true });
  const shell = join(at, "shell");
  writeFileSync(
    shell,
    '#!/bin/sh\n[ -n "$SSH_ORIGINAL_COMMAND" ] || exit 0\nexec /bin/sh -c "$SSH_ORIGINAL_COMMAND"\n',
    {
      mode: 0o755,
    },
  );
  const command = join(at, "orrery");
  const flagged = Object.entries(flags).map(([name, value]) => `${name}='${value}'`);
  const cli = `HOME='${join(at, "home")}' ${flagged.join(" ")} exec '${process.execPath}' '${CLI_ENTRY}' "$@"`;
  /** Lets the command line there be another one: an older release, or one that does as it likes. */
  const speaks = (script = cli) => writeFileSync(command, `#!/bin/sh\n${script}\n`, { mode: 0o755 });
  speaks();
  // Its key is a new one each time. The comparison knows a new value by its letters and digits, so other marks in it
  // would make it a difference.
  let sshd;
  do {
    await sshd?.close();
    sshd = await loopbackSshd({ forcedCommand: shell });
    if (!sshd) throw new Error("this scenario needs /usr/sbin/sshd");
  } while (/[+/]/.test(sshd.hostKeyFingerprint));
  const near = { at, sshd, speaks, cli, daemons: {}, ways: {} };
  const identityFile = join(at, "key");
  copyFileSync(sshd.identity, identityFile);
  spawnSync("chmod", ["600", identityFile]);
  const door = createServer((client) => {
    const there = connect(sshd.port, "127.0.0.1");
    for (const [one, other] of [
      [client, there],
      [there, client],
    ])
      one.on("error", () => undefined).on("close", () => other.destroy());
    client.pipe(there).pipe(client);
  });
  const sshPort = await listen(door, "sshd");
  near.close = async () => {
    for (const daemon of Object.values(near.daemons)) await daemon.close();
    for (const way of Object.values(near.ways)) if (way.server.listening) await way.offline();
    door.close();
    await sshd.close();
  };
  /** How a daemon that listens behind `port` is reached; `folder` is its workspace. */
  near.remote = (name, port, folder) => ({
    id: name,
    name: `The ${name}`,
    destination: `${userInfo().username}@127.0.0.1`,
    sshPort,
    identityFile,
    remotePort: port,
    serverCommand: command,
    serverConfig: join(folder, "orrery.config.yaml"),
  });
  try {
    const more = typeof config === "function" ? await config(near) : config;
    for (const name of names) {
      const daemon = await startTestDaemon({
        name,
        env: flags,
        args: args[name] ?? [],
        config: JSON.stringify({
          version: 1,
          workflows: offered.map(({ id }) => `${id}.yaml`),
          templates: [],
          humanInput: { mode: "pause" },
          ...more,
        }),
        prepare: (dir) => {
          for (const workflow of offered) writeFileSync(join(dir, `${workflow.id}.yaml`), JSON.stringify(workflow));
        },
      });
      near.daemons[name] = daemon;
      near.ways[name] = await wayTo(name, daemon.port);
      symlinkSync(daemon.dir, join(at, name));
    }
  } catch (error) {
    await near.close();
    throw error;
  }
  near.remotes = names.map((name) => near.remote(name, near.ways[name].port, join(at, name)));
  near.hostKeys = [sshd.hostKeyFingerprint];
  /** The credentials that daemon issued, as it keeps them: never a token. */
  near.issued = (name) =>
    JSON.parse(readFileSync(join(near.daemons[name].dir, "auth", "credentials.json"), "utf8"))
      .credentials.filter(({ principal }) => !/^local/.test(typeof principal === "string" ? principal : principal.id))
      .map(({ principal, permissions, scope, expiresAt, revokedAt }) => ({
        principal,
        permissions,
        scope,
        expires: expiresAt !== undefined,
        revoked: revokedAt !== undefined,
      }));
  return near;
}

/** The workspace's configuration with `more` in it: JSON is YAML too, so a value may be any of it. */
export function configured(workspace, more) {
  const file = join(workspace, "orrery.config.yaml");
  const text = readFileSync(file, "utf8").replace(/^(remotes|pools): \[\]\n/gm, "");
  writeFileSync(
    file,
    `${text}\n${Object.entries(more)
      .map(([key, value]) => `${key}: ${JSON.stringify(value)}\n`)
      .join("")}`,
  );
}

/** Agents whose work is done by a workflow of the other daemon: `{ agent: remote }`. */
export function delegates(workspace, agents, workflow = "wire-gate") {
  const file = join(workspace, "orrery.config.yaml");
  const lines = Object.entries(agents).map(
    ([id, profile]) => `  - ${JSON.stringify({ id, type: "orrery-daemon", profile, workflow })}\n`,
  );
  const text = readFileSync(file, "utf8");
  if (!/^agents:\n/m.test(text)) throw new Error("the workspace has no list of agents");
  writeFileSync(file, text.replace(/^agents:\n/m, `agents:\n${lines.join("")}`));
}

/** The files that enrolling left here. */
export const kept = (workspace) => {
  const dir = join(workspace, "auth", "remotes");
  const files = (existsSync(dir) ? readdirSync(dir) : []).map((name) => {
    // A token's file has the credential's id in its name, which is told by its key and changes no order here.
    const [remote, ...rest] = name.split(".");
    const [credentialId, kind] = rest.slice(-2);
    const mode = (statSync(join(dir, name)).mode & 0o777).toString(8);
    if (kind !== "token") return { of: name, mode };
    return { of: [remote, ...rest.slice(0, -2), kind].join("."), credentialId, mode };
  });
  return files.sort((one, other) => (one.of < other.of ? -1 : 1));
};

/**
 * Says what is kept in the end, and takes the tokens away: the files left behind are compared by their names, and
 * there a credential's id is not known for one.
 */
export function endOf(workspace, record) {
  const files = kept(workspace);
  record("what is kept of the links", files);
  const dir = join(workspace, "auth", "remotes");
  for (const name of existsSync(dir) ? readdirSync(dir) : []) if (name.endsWith(".token")) rmSync(join(dir, name));
}

/**
 * Enrolls a remote daemon, and records the answer as `daemon.call` does. The command line there is started for it,
 * more than once: on a busy machine that alone takes longer than any other call is given.
 */
export async function enrollAt(daemon, params, token) {
  const { hostname: host, port } = daemon.url;
  const answer = await send(
    { host, port },
    {
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: "enroll", method: "remotes.enroll", params }),
      seconds: 150,
    },
  ).answer;
  daemon.record(`remotes.enroll ${JSON.stringify(params)}`, answer);
  return answer.body ?? answer;
}

export async function session({ start, workspace, record }) {
  const near = await neighbours(workspace, ["builder", "spare"]);
  try {
    await enrolling({ start, workspace, record, near });
  } finally {
    await near.close();
  }
}

async function enrolling({ start, workspace, record, near }) {
  const plainConfig = readFileSync(join(workspace, "orrery.config.yaml"), "utf8");
  const remotes = [
    ...near.remotes,
    { id: "nowhere", destination: "nobody@127.0.0.1", sshPort: 1, remotePort: 6722 },
    { ...near.remotes[1], id: "tailed", tailnet: { node: "nodeOne123", name: "tailed.example.ts.net" } },
  ];
  configured(workspace, { remotes });
  delegates(workspace, { "at-builder": "builder", "at-spare": "spare", "at-nowhere": "nowhere" });
  let daemon = await start();
  const { issue } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const { hostKeys, ways } = near;
  const people = {};
  for (const [name, options] of [
    ["carol", { preset: "owner" }],
    ["operator", { preset: "operator" }],
    ["viewer", { preset: "viewer" }],
    ["reader", { permissions: ["config.read"], scope: { workflows: "*", runs: "all" } }],
  ])
    people[name] = await issue(name, options);
  const as = (name, method, params = {}, more = {}) => daemon.call(method, params, { as: people[name].token, ...more });
  const enroll = (id, more = {}, name = "carol") => enrollAt(daemon, { id, ...more }, people[name].token);
  for (const name of Object.keys(people)) {
    const { result } = await as(name, "hello", HELLO, { quiet: true });
    record(
      `what ${name} may ask of remotes`,
      result.methods.filter((method) => method.startsWith("remotes.")),
    );
    await as(name, "remotes.list");
    await as(name, "remotes.binding", { id: "builder" });
    await as(name, "remotes.tailnetBinding", { id: "tailed" });
    if (name !== "carol") await enroll("builder", { hostKeys }, name);
  }

  // What is refused before a word is sent there.
  for (const method of ["remotes.binding", "remotes.tailnetBinding"])
    for (const id of ["builder", "tailed", "none", "", 7]) await as("carol", method, { id });
  await as("carol", "remotes.list", { id: "builder" });
  const none = `sha256:${"0".repeat(64)}`;
  await enroll("none", { hostKeys });
  await enroll("tailed", { hostKeys });
  for (const wrong of [
    {},
    { hostKeys: ["SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"] },
    { hostKeys: ["not a fingerprint"] },
    { hostKeys, expect: none },
    { hostKeys, expect: "none" },
    { hostKeys, credential: "not a credential" },
    { hostKeys, credential: "not a credential", rotate: true },
    { hostKeys, expiresAt: "2030-01-01T00:00:00.000Z" },
    { hostKeys, purpose: "dashboard", expiresAt: "2020-01-01T00:00:00.000Z" },
    { hostKeys, purpose: "coordinator", expiresAt: "2020-01-01T00:00:00.000Z" },
    { hostKeys, purpose: "coordinator", credential: "not a credential" },
    { hostKeys, purpose: "anything" },
    { hostKeys: Array.from({ length: 9 }, () => hostKeys[0]) },
    { hostKeys, x: 1 },
  ])
    await enroll("builder", wrong);
  record("what the builder was sent", ways.builder.sent());
  record("what is kept of it", kept(workspace));
  await audit("nothing was enrolled");

  // Enrolled for three purposes, each with a credential of its own that the other daemon issues.
  const { binding } = (await as("carol", "remotes.binding", { id: "builder" })).result;
  await enroll("builder", { hostKeys, expect: binding });
  record("what the builder was sent", ways.builder.sent());
  await as("carol", "remotes.binding", { id: "builder" });
  await enroll("builder", { expect: binding });
  for (const purpose of ["dashboard", "coordinator"]) {
    await enroll("builder", { purpose });
    record(`what the builder was sent for the ${purpose}`, ways.builder.sent());
    await enroll("builder", { purpose });
    await enroll("builder", { purpose, expiresAt: "2099-01-01T00:00:00.000Z" });
    await enroll("builder", { purpose, rotate: true });
  }
  await enroll("builder");
  await enroll("builder", { rotate: true });
  record("what the builder issued", near.issued("builder"));
  record("what is kept of it", kept(workspace));
  await as("carol", "remotes.list");
  await audit("enrolled for three purposes");

  // A credential brought along is proved there first, and never one that may do more than it should.
  const there = near.daemons.spare;
  const byHand = async (step, options) => {
    const { issue: issueThere } = credentialsOf({ workspace: there.dir, record: () => undefined }, env);
    const { token } = await issueThere(`by-hand-${step}`, options);
    return token;
  };
  await enroll("spare", { hostKeys, credential: `orca1.${"A".repeat(12)}.${"B".repeat(43)}` });
  await enroll("spare", { hostKeys, credential: await byHand("owner", { preset: "owner" }) });
  const client = { preset: "client", scope: { workflows: ["wire-gate"], runs: "owned" } };
  await enroll("spare", { hostKeys, credential: await byHand("client", client) });
  await enroll("spare", { hostKeys, credential: await byHand("another", client) });
  await enroll("spare", { rotate: true });
  record("what the spare issued", near.issued("spare"));

  // Off the network, answered by another, issued by a command line that is older or says nonsense.
  await ways.spare.offline();
  await enroll("spare");
  await enroll("spare", { purpose: "dashboard" });
  await ways.spare.online();
  for (const [step, script] of [
    ["fails", "echo no such option >&2; exit 2"],
    ["talks", "echo hello"],
    ["says what is no credential", `echo '{"token":"x"}'`],
  ]) {
    near.speaks(script);
    record(`the command line there ${step}`, null);
    for (const purpose of ["dashboard", "coordinator"]) await enroll("spare", { purpose });
  }
  near.speaks();
  ways.spare.instead = ({ method }) =>
    method && { body: { ok: false, error: { code: "AUTH_FORBIDDEN", message: "not permitted" } } };
  await enroll("spare", { purpose: "dashboard" });
  ways.spare.instead = undefined;
  ways.spare.sent();
  await as("carol", "remotes.list");
  await enroll("nowhere", { hostKeys });
  await audit("enrolling failed");
  await daemon.stop();

  // With nobody left to send work there, none is enrolled for it; the dashboard has no need of an agent.
  writeFileSync(join(workspace, "orrery.config.yaml"), plainConfig);
  configured(workspace, { remotes });
  daemon = await start();
  await enroll("builder", { rotate: true });
  await enroll("builder", { purpose: "dashboard", rotate: true });
  await as("carol", "remotes.list");
  await daemon.stop();

  // The same remotes, one with another route and one gone, read by a daemon with nothing turned on.
  writeFileSync(join(workspace, "orrery.config.yaml"), plainConfig);
  configured(workspace, { remotes: [{ ...near.remotes[0], destination: "somebody@127.0.0.1" }, remotes[2]] });
  daemon = await start({ env: { ORRERY_EXPERIMENTAL: "", ORRERY_INCUBATING: "" } });
  await as("carol", "remotes.list");
  await as("carol", "remotes.binding", { id: "builder" });
  await as("carol", "remotes.binding", { id: "spare" });
  await as("carol", "remotes.tailnetBinding", { id: "builder" });
  for (const purpose of ["dashboard", "coordinator"]) await enroll("builder", { purpose });
  await enroll("builder", { hostKeys });
  await daemon.stop();
  daemon = await start({ args: ["--read-only"] });
  await as("carol", "remotes.list");
  await enroll("builder", { hostKeys });
  await daemon.stop();
  endOf(workspace, record);
}
