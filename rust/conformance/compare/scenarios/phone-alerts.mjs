/**
 * Alerts to phones (`mobile.push`), sent through a stand-in for the push relay: what is sent, for what and when
 * again, whatever the relay says, and whatever becomes of the phone or of what waited while an alert is on its way.
 */
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { pair } from "../phone.mjs";
import { ANSWERS, openRelay } from "../relay.mjs";
import { command, prepare as asking, settled } from "./permissions.mjs";

export const about = "alerts to phones through a relay that accepts, refuses, delays, breaks off or says nothing";
export const env = everyFeature;

/** Without the features that log something of their own at a start, before or after this one. */
const ALONE = { ORRERY_INCUBATING: "mobile-companion", ORRERY_EXPERIMENTAL: "mobile-companion" };
/** Not a key of anything. */
const CREDENTIAL = "compare-relay-credential-0123456789";
/** How long a gate waits before a phone hears of it, and somewhat more. */
const GATE_MS = 62_000;
/** Longer than the daemon lets pass between two looks at what waits. */
const LOOK_MS = 6_000;

const options = [
  { id: "approve", label: "Accept" },
  { id: "reject", label: "Refuse" },
];
const end = { type: "end", outcome: "success" };
const WORKFLOWS = {
  fails: {
    nodes: { start: { type: "start" }, end: { type: "end", outcome: "failure", message: "No." } },
    edges: [{ from: "start", to: "end" }],
  },
  waits: {
    nodes: { start: { type: "start" }, ask: { type: "gate", question: "A secret question?", options }, end },
    edges: [
      { from: "start", to: "ask" },
      { from: "ask", to: "end" },
    ],
  },
};

export function prepare(workspace, home) {
  asking(workspace, home, () => ({ one: [{ ask: command("npm test") }] }), {
    asker: { permissions: { default: "ask" } },
  });
  const file = join(workspace, "orrery.config.yaml");
  const paths = Object.entries(WORKFLOWS).map(([id, workflow]) => {
    const path = join(workspace, `${id}.yaml`);
    writeFileSync(path, JSON.stringify({ id, name: `It ${id}`, version: "1", start: "start", ...workflow }));
    return `  - ${path}\n`;
  });
  writeFileSync(file, readFileSync(file, "utf8").replace(/^workflows:\n/m, `workflows:\n${paths.join("")}`));
}

const later = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const hex = (name) => Buffer.from(name).toString("hex").padEnd(64, "0");
const apns = (name, more = {}) => ({ token: hex(name), environment: "production", topic: "com.example.app", ...more });
const fcm = (name) => ({ provider: "fcm", token: `${name}:${"x".repeat(120)}`, topic: "com.example.app" });
/** Phones with an address of Firebase's, and what the relay says of it. */
const BY_FCM = { "by-fcm": "again-in-1", "by-fcm-gone": "gone" };
const addressOf = (name) => (name in BY_FCM ? fcm(name) : apns(name));

/** What the relay says of an alert that is then over. After any other answer it comes again. */
const FINAL = ["accepted", "created", "no-content", "accepted-expired", "breaks-off", "gone", "expired"]
  .concat(["expired-longest", "expired-marked", "expired-doubled", "expired-zipped"])
  // Not within the time of a test.
  .concat("again-in-a-day");

export async function session({ start, attempt, workspace, home, record }) {
  const inside = (path) => join(workspace, path);
  const file = inside("orrery.config.yaml");
  const plain = readFileSync(file, "utf8");
  const configure = (push) => writeFileSync(file, `${plain}mobile: ${JSON.stringify({ push })}\n`);
  mkdirSync(join(home, "keys"));
  const secret = (name, text) => {
    writeFileSync(join(home, "keys", name), text);
    return join(home, "keys", name);
  };

  /** Phones by the token that they last registered. */
  const phones = new Map();
  const outbox = inside("auth/mobile-outbox.json");
  const journal = () => (existsSync(outbox) ? JSON.parse(readFileSync(outbox, "utf8")) : { entries: [], health: {} });
  /** What the daemon has noted of the phone with `token`, with how long it means to wait as a number. */
  const look = (token) => {
    const id = phones.get(token)?.enrollmentId;
    const { entries, health } = journal();
    const { [id]: own } = health;
    const waits = own?.backoffUntil && Date.parse(own.backoffUntil) - Date.parse(own.lastErrorAt);
    return { entries: entries.filter(({ enrollmentId }) => enrollmentId === id), health: own, waits };
  };
  const relay = await openRelay({ dir: join(home, "../relay"), look });
  try {
    await mistakes({ relay, attempt, workspace, configure, secret });
    const credentialFile = secret("relay", `\n ${CREDENTIAL}\r\n`);
    const push = { provider: "relay", url: `${relay.url}/ignored/path?too=yes`, credentialFile };
    configure(push);
    const serve = () => start({ env: { NODE_EXTRA_CA_CERTS: relay.certificate } });
    await alerts({ relay, phones, serve, record, outbox, journal, configure });
  } finally {
    relay.close();
  }
}

/** Configurations that the daemon does not start with, and two that it does. */
async function mistakes({ relay, attempt, workspace, configure, secret }) {
  const relayed = (credential, url = relay.url) => ({
    provider: "relay",
    url,
    credentialFile: credential === undefined ? "keys/none" : secret("some", credential),
  });
  const generated = (...how) =>
    execFileSync("openssl", ["genpkey", "-algorithm", ...how], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    });
  const curve = (name) => generated("EC", "-pkeyopt", `ec_paramgen_curve:${name}`);
  const key = curve("P-256");
  const direct = (text, more = {}) => ({
    provider: "apns",
    keyFile: text === undefined ? "keys/none" : secret("some.p8", text),
    keyId: "ABCDE12345",
    teamId: "ABCDE12345",
    topic: "com.example.app",
    ...more,
  });
  const all = {
    "no credential file": relayed(),
    "an empty credential": relayed(""),
    "a short credential": relayed("x".repeat(31)),
    "two credentials": relayed(`${CREDENTIAL}\n${CREDENTIAL}\n`),
    "a credential with another character": relayed(`${CREDENTIAL}é`),
    "a relay without TLS": relayed(CREDENTIAL, "http://127.0.0.1:1"),
    "a relay with a user": relayed(CREDENTIAL, "https://user@127.0.0.1:1"),
    "a relay that is no URL": relayed(CREDENTIAL, "https://"),
    "a marked credential": relayed(`\ufeff${CREDENTIAL}\u00a0`),
    "no key file": direct(),
    "a key that is none": direct("-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n"),
    "a key of another curve": direct(curve("P-384")),
    "a key of another kind": direct(generated("ED25519")),
    "a short key id": direct(key, { keyId: "ABC" }),
    "a topic of one word": direct(key, { topic: "app" }),
    "a direct one": direct(key),
    "more than there is": { provider: "none", url: relay.url },
    "another provider": { provider: "pigeon" },
  };
  for (const [name, push] of Object.entries(all)) {
    configure(push);
    await attempt(name, ["--port", "0", "--cwd", workspace], { env: ALONE });
  }
}

async function alerts({ relay, phones, serve, record, outbox, journal, configure }) {
  let daemon = await serve();
  let asked = 0;
  const admit = async (workflowId, vars = {}) =>
    (await daemon.must("runs.admit", { workflowId, vars, idempotencyKey: `alerts-${++asked}` })).runId;
  const register = async (phone, address) => {
    phones.set(address.token, phone);
    return daemon.call("mobile.pushRegister", address, { as: phone.token });
  };
  const newPhone = async (name, scope) => ({ name, ...(await pair(daemon, name, { scope, quiet: true })) });

  // These have waited long enough once the phones for them are there.
  const gates = [];
  for (let i = 0; i < 3; i++) {
    const runId = await admit("waits");
    const { inputs } = (await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0)).result;
    gates.push({ runId, requestId: inputs[0].id });
  }
  const due = Date.now() + GATE_MS;

  // What may be registered.
  const first = await newPhone("first");
  for (const wrong of [
    {},
    apns("first", { token: "zz".repeat(32) }),
    apns("first", { token: "ab".repeat(31) }),
    apns("first", { token: "ab".repeat(101) }),
    apns("first", { environment: "test" }),
    apns("first", { topic: "app" }),
    apns("first", { more: true }),
    apns("first", { provider: "pigeon" }),
    { ...fcm("first"), environment: "production" },
    { ...fcm("first"), topic: "com.example-app.x" },
    { ...fcm("first"), token: "a b" },
  ])
    await daemon.call("mobile.pushRegister", wrong, { as: first.token });
  await daemon.call("mobile.pushRegister", apns("first"));
  await daemon.call("mobile.pushUnregister", {}, { as: first.token });
  await daemon.call("mobile.pushRegister", apns("first"), { as: first.token });
  await daemon.call("mobile.pushUnregister", { more: 1 }, { as: first.token });
  await daemon.call("mobile.pushUnregister", {}, { as: first.token });
  await daemon.call("devices.list", {});

  // One phone for each answer. They may see the run that fails and nothing that waits.
  const plays = Object.fromEntries(Object.keys(ANSWERS).map((name) => [name, [name]]));
  plays.stubborn = ["server-error", "again-in-1", "hangs-up"];
  const only = { workflows: ["fails"], runs: "all" };
  const told = [];
  for (const [name, answers] of Object.entries(plays)) {
    const phone = await newPhone(name, only);
    relay.expect(hex(name), answers);
    await register(phone, apns(name, name.length % 2 === 0 ? { environment: "sandbox" } : {}));
    told.push({ name, token: hex(name), times: FINAL.includes(name) ? 1 : answers.length + 1 });
  }

  /** Wait until each phone was told as often as it should be, and whether it is told more. Then note all. */
  const noted = async (step, those) => {
    const all = await relay.until(() => those.every(({ token, times }) => relay.came(token) >= times));
    await later(LOOK_MS);
    record(`${step}: all were told`, all);
    for (const { name, token } of those) record(`${step}: ${name}`, relay.take(token));
    await daemon.call("devices.list", {});
    record(`${step}: the journal`, journal());
  };
  await admit("fails");
  await noted("a run failed", told);

  // The gates, with something that happens while each alert is on its way. All these phones come while the daemon
  // waits for the relay's answer to the first, so that it sees them together.
  await later(Math.max(0, due - Date.now()));
  const answer = ({ requestId }) => daemon.call("inputs.answer", { requestId, optionId: "approve" });
  const during = {
    plain: () => "accepted",
    answers: async () => (await answer(gates[0])) && "server-error",
    late: () => "accepted",
    cancels: async () => (await daemon.call("runs.cancel", { runId: gates[1].runId })) && "expired",
    renews: async (phone) => (await register(phone, apns("renewed"))) && "gone",
    repeats: async (phone) => (await register(phone, apns("repeats"))) && "gone",
    switches: async (phone) => (await register(phone, fcm("switched"))) && "gone",
    leaves: async (phone) => (await daemon.call("mobile.pushUnregister", {}, { as: phone.token })) && "gone",
    loses: async ({ enrollmentId }) => (await daemon.call("devices.revoke", { enrollmentId })) && "server-error",
    changes: async ({ enrollmentId }) =>
      (await daemon.call("devices.setMode", { enrollmentId, mode: "commands" })) && "server-error",
    last: () => "accepted",
  };
  const waiting = [];
  const keeper = await newPhone("keeper");
  for (const name of Object.keys(during)) waiting.push(await newPhone(name));
  waiting.push(await newPhone("by-fcm"), await newPhone("by-fcm-gone"));
  waiting.push(await newPhone("own", { workflows: "*", runs: "owned" }));
  // Shows which phone is which, before any is named by its id.
  await daemon.call("devices.list", {});
  relay.expect(hex("keeper"), [
    async () => {
      for (const phone of waiting) {
        const { name } = phone;
        const address = addressOf(name);
        const play = during[name];
        relay.expect(address.token, [play ? () => play(phone) : (BY_FCM[name] ?? "accepted")]);
        await register(phone, address);
      }
      return "accepted";
    },
  ]);
  await register(keeper, apns("keeper"));
  const more = { answers: 2, repeats: 2, changes: 2 };
  const seen = [
    { name: "keeper", token: hex("keeper"), times: 1 },
    ...waiting.map(({ name }) => {
      const { token } = addressOf(name);
      return { name, token, times: name === "by-fcm" ? 2 : (more[name] ?? 1) };
    }),
    { name: "renewed", token: hex("renewed"), times: 1 },
    { name: "switched", token: fcm("switched").token, times: 1 },
  ];
  await noted("gates wait", seen);

  // An agent that waits for a permission, which is told at once, and of which nothing is told once it is answered.
  const everyone = [...told, ...seen].map((one) => ({ ...one, times: 0 }));
  const among = (...names) => everyone.map((one) => ({ ...one, times: names.includes(one.name) ? 1 : 0 }));
  const runId = await admit("asks", { by: "asker", play: "one" });
  const { inputs } = (await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0)).result;
  const { id: requestId, live } = inputs[0];
  const left = ["keeper", "plain", "answers", "late", "cancels", "renewed", "repeats", "switched", "changes", "last"];
  await noted("an agent asks", among(...left, "by-fcm", "own"));
  await daemon.call("inputs.answer", { requestId, live: live.target, optionId: "allow" });
  await daemon.until("runs.get", { runId }, settled);

  // Killed with the first alert on its way: it is sent once more, and all others are sent. Ended with the last one
  // on its way, which nobody answers and the next daemon sends again: how many others an ending daemon still sends is
  // a matter of speed.
  const failed = ["accepted", "created", "stubborn"];
  for (const [signal, name] of Object.entries({ SIGKILL: "accepted", SIGTERM: "own" })) {
    relay.expect(hex(name), ["silent"]);
    await admit("fails");
    await relay.until(() => relay.came(hex(name)) > 0);
    record(`before ${signal}`, relay.take(hex(name)));
    await daemon.stop(signal);
    record(`after ${signal}`, states(journal()));
    daemon = await serve();
    await noted(`started after ${signal}`, among(...failed, name));
  }

  // Without its journal it tells once more of what still waits.
  await daemon.stop();
  writeFileSync(outbox, '{"version":1,"entries":[');
  daemon = await serve();
  await noted("without the journal", among(...left, "by-fcm", "own"));
  await daemon.stop();

  configure({ provider: "none" });
  daemon = await serve();
  await admit("fails");
  await noted("with nobody to send it", everyone);
  await daemon.call("mobile.pushUnregister", {}, { as: waiting[0].token });
  await daemon.call("devices.list", {});
  await daemon.stop();
}

/** Entries by what became of them, and not by phone: those that a daemon had come to when it was ended. */
const states = ({ entries }) => [...new Set(entries.map(({ tier, state }) => `${tier} ${state}`))].sort();
