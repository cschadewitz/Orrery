/** Secrets by name and never by value, whether they are there now, the judge's setup, agents asked if they answer. */
import { chmodSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { secretHostBinding } from "../../../../packages/agents/dist/index.js";
import { plainRuleDisclosureQuery } from "../../../../packages/agents/dist/review-judge/index.js";
import { HostSpecSchema } from "../../../../packages/core/dist/index.js";
import { everyFeature } from "../features.mjs";
import { needsPosix } from "../systems.mjs";
import { HELLO, auditOf, credentialsOf, withWorkflows } from "./wire-auth.mjs";

export const about = "secrets.list and check by grant, checks on another machine, judge.status, agents.ping, the host";
export const env = {
  ...everyFeature,
  WIRE_KEY: "made-up-value-1",
  WIRE_EMPTY: "",
  WIRE_JUDGE: "made-up-value-2",
  WIRE_OWN: "made-up-value-4",
};

export const JUDGE = {
  provider: { kind: "anthropic" },
  destination: "https://judge.invalid/v1/messages",
  credential: "judge",
};
const HOSTS = { box: "box.example", moved: "elsewhere.example" };

/** The other machine is a program that stands for ssh: it waits while `hold` is there, and says no if `no` is. */
const stateOf = (workspace) => join(workspace, "..", "ssh");
const spec = (workspace, host = HOSTS.box) => ({
  id: "box",
  type: "ssh",
  host,
  sshBinary: join(stateOf(workspace), "ssh"),
});

export function prepare(workspace, home) {
  needsPosix("its ssh is a shell script");
  withWorkflows(workspace);
  const state = stateOf(workspace);
  rmSync(state, { recursive: true, force: true });
  mkdirSync(state);
  const script = [
    "#!/bin/sh",
    `echo asked >> '${state}/asked'`,
    `while [ -e '${state}/hold' ]; do sleep 0.05; done`,
    `[ -e '${state}/no' ] && exit 1`,
    "exit 0",
  ];
  writeFileSync(join(state, "ssh"), `${script.join("\n")}\n`);
  chmodSync(join(state, "ssh"), 0o755);
  const files = join(home, "keys");
  mkdirSync(files);
  writeFileSync(join(files, "good"), "made-up-value-3\n", { mode: 0o600 });
  writeFileSync(join(files, "empty"), "", { mode: 0o600 });
  const local = (more) => ({ host: "local", ...more });
  const secrets = {
    set: local({ provider: "env", name: "WIRE_KEY" }),
    unset: local({ provider: "env", name: "WIRE_NOT_THERE" }),
    blank: local({ provider: "env", name: "WIRE_EMPTY" }),
    kept: local({ provider: "file", path: join(files, "good") }),
    hollow: local({ provider: "file", path: join(files, "empty") }),
    lost: local({ provider: "file", path: join(files, "nothing") }),
    far: { host: "box", provider: "file", path: "/etc/wire/key" },
    other: { host: "box", provider: "env", name: "WIRE_OTHER" },
    judge: local({ provider: "env", name: "WIRE_JUDGE", destination: JUDGE.destination }),
    "judge-unpinned": local({ provider: "env", name: "WIRE_KEY" }),
    "judge-elsewhere": local({ provider: "env", name: "WIRE_OWN", destination: "https://other.invalid/v1/messages" }),
    "judge-in-a-file": local({ provider: "file", path: join(files, "good") }),
  };
  const agents = [
    { id: "gone", type: "acp", command: join(home, "no-such-program") },
    { id: "mute", type: "acp", command: "/bin/true" },
    { id: "standin", driver: "claude-agent-sdk", command: "" },
  ];
  const file = join(workspace, "orrery.config.yaml");
  const text = readFileSync(file, "utf8")
    .replace(/^hosts:\n/m, `hosts:\n  - ${JSON.stringify(spec(workspace))}\n`)
    .replace(/^agents:\n/m, `agents:\n${agents.map((agent) => `  - ${JSON.stringify(agent)}\n`).join("")}`);
  writeFileSync(
    file,
    `${text}\nsecrets: ${JSON.stringify(secrets)}\nreview: ${JSON.stringify({ plainRules: { judge: JUDGE } })}\n`,
  );
}

export async function session({ start, workspace }) {
  const state = stateOf(workspace);
  const daemon = await start();
  const { record } = daemon;
  const { issue, revoke } = credentialsOf(daemon, everyFeature);
  const audit = auditOf(daemon);
  const people = {};
  const all = { workflows: "*", runs: "all" };
  const bound = (host) => secretHostBinding(HostSpecSchema.parse(spec(workspace, host)));
  const far = { secret: "far", provider: "file", host: "box" };
  for (const [name, options] of [
    ["owner", { preset: "owner" }],
    ["judged", { preset: "owner", disclosures: [plainRuleDisclosureQuery(JUDGE)] }],
    ["viewer", { preset: "viewer" }],
    ["operator", { preset: "operator" }],
    ["narrow", { permissions: ["secrets.read"], scope: all, secrets: [{ ...far, binding: bound() }] }],
    ["misled", { permissions: ["secrets.read"], scope: all, secrets: [{ ...far, binding: bound(HOSTS.moved) }] }],
    ["empty", { permissions: ["secrets.read"], scope: all }],
    ["reader", { permissions: ["config.read", "secrets.read"], scope: all }],
    ["watcher", { permissions: ["host.telemetry.read"], scope: { workflows: "*", runs: "owned" } }],
    ["agents only", { permissions: ["agents.read"], scope: all }],
  ])
    people[name] = await issue(name.replace(" ", "-"), options);
  const as = (name, method, params = {}, more = {}) => daemon.call(method, params, { as: people[name].token, ...more });
  const asked = () =>
    existsSync(join(state, "asked")) ? readFileSync(join(state, "asked"), "utf8").split("\n").length - 1 : 0;

  for (const name of Object.keys(people)) {
    const { result } = await as(name, "hello", HELLO, { quiet: true });
    record(
      `what ${name} may ask`,
      result.methods.filter((method) => /^(secrets|judge)\.|^agents\.ping$|hostResources/.test(method)),
    );
    await as(name, "secrets.list");
    await as(name, "secrets.check", { id: "far" });
    await as(name, "secrets.check", { id: "other" });
    await as(name, "judge.status");
  }
  record("how often the other machine was asked", asked());
  for (const id of ["set", "unset", "blank", "kept", "hollow", "lost", "judge", "none", "", 7])
    await as("owner", "secrets.check", { id });
  await as("owner", "secrets.list", { x: 1 });
  await audit("secrets");

  // The other machine says no, or takes its time: at most four are asked at once, whoever asks.
  writeFileSync(join(state, "no"), "");
  await as("narrow", "secrets.check", { id: "far" });
  rmSync(join(state, "no"));
  const before = asked();
  writeFileSync(join(state, "hold"), "");
  const checks = Array.from({ length: 6 }, (_, index) =>
    as(index % 2 ? "narrow" : "owner", "secrets.check", { id: "far" }, { quiet: true }),
  );
  await as("viewer", "secrets.check", { id: "far" });
  const early = [];
  for (const check of checks) void check.then((answer) => early.push(answer.result ?? answer.error));
  const end = Date.now() + 5_000;
  while ((early.length < 2 || asked() < before + 4) && Date.now() < end)
    await new Promise((next) => setTimeout(next, 20));
  record("answered while four are asked", early.splice(0));
  record("asked at once", asked() - before);
  rmSync(join(state, "hold"));
  await Promise.all(checks);
  record("answered then", early);

  // A grant is for that machine: once the name means another one, it is for nothing.
  const headers = { authorization: `Bearer ${people.narrow.token}` };
  const socket = await daemon.socket("narrow opens a socket", { headers });
  record("there", [
    await socket.request("1", "secrets.list", {}),
    await socket.request("2", "secrets.check", { id: "far" }),
  ]);
  const point = async (from, to) => {
    const { result } = await as("owner", "config.get", {}, { quiet: true });
    const text = readFileSync(join(workspace, "orrery.config.yaml"), "utf8").replace(from, to);
    const change = { document: "config", expectedRevision: result.config.revision, text };
    await daemon.must("config.set", change, { as: people.owner.token });
    const { config } = (await as("owner", "config.get", {}, { quiet: true })).result;
    const expectedGeneration = result.generation.activeGeneration;
    await as("owner", "config.apply", { expectedRevision: config.revision, expectedGeneration });
  };
  await point(HOSTS.box, HOSTS.moved);
  record("the name means another machine", [
    await socket.request("3", "secrets.list", {}),
    await socket.request("4", "secrets.check", { id: "far" }),
  ]);
  await as("misled", "secrets.list");
  await point(HOSTS.moved, HOSTS.box);
  record("and the first again", await socket.request("5", "secrets.list", {}));
  await revoke(people.narrow.id);
  await socket.wait(({ closed }) => closed !== undefined, 60_000);
  record("the socket once its credential is gone", socket.messages.at(-1));
  await as("narrow", "secrets.check", { id: "far" });

  // Is the agent there? Each answers for itself, and the list says so from then on.
  for (const name of ["viewer", "operator", "watcher"]) await as(name, "agents.ping", { agentId: "scripted" });
  for (const agentId of ["scripted", "standin", "gone", "mute", "none", ""])
    await as("owner", "agents.ping", { agentId });
  await as("owner", "agents.ping", {});
  await as("agents only", "agents.list");

  // What a machine measures changes: that it is there, for whom, and of which daemon.
  const { identity } = (await as("owner", "hello", HELLO, { quiet: true })).result;
  const target = { workspaceId: identity.workspaceId, instanceId: identity.instanceId };
  const kinds = (value) => {
    if (Array.isArray(value)) return value.map(kinds);
    if (typeof value !== "object" || value === null) return typeof value;
    const { status, role, reason } = value;
    const parts = Object.entries(value).map(([key, part]) => [key, kinds(part)]);
    return {
      ...Object.fromEntries(parts),
      ...(role && { role }),
      ...(status === "permission-denied" && { status, reason }),
    };
  };
  for (const name of ["watcher", "viewer", "owner"]) {
    let answer = await as(name, "operator.hostResources", { target }, { quiet: true });
    // While one observation is being made there is none to give.
    for (const end = Date.now() + 30_000; answer.error?.code === "NOT_SUPPORTED" && Date.now() < end;) {
      await new Promise((next) => setTimeout(next, 250));
      answer = await as(name, "operator.hostResources", { target }, { quiet: true });
    }
    const { result, error } = answer;
    const { storage, workstreams, ...rest } = result ?? {};
    record(
      `the host for ${name}`,
      error ?? {
        parts: Object.keys(rest).sort(),
        storage: storage.map(({ role }) => role).sort(),
        workstreams: workstreams.status === "available" ? "available" : kinds(workstreams),
      },
    );
  }
  for (const wrong of [
    {},
    { target: { ...target, instanceId: "00000000-0000-4000-8000-000000000000" } },
    { target, x: 1 },
  ])
    await as("watcher", "operator.hostResources", wrong);

  // The judge, as the clients of two protocol versions ask. How else it may be set up: wire-judge.mjs.
  for (const params of [{ protocol: { major: 2, minor: 169 } }, { protocol: { major: 2, minor: 171 } }, { extra: 1 }])
    await as("judged", "judge.status", params);
  await audit("a machine, agents and a judge");
  await daemon.stop();
}
