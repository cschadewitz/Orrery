// What a dashboard and a phone are sent, and what they send: the schemas of dashboard.ts,
// dashboard-sessions.ts, dashboard-signin.ts, devices.ts, mobile.ts, read-projections.ts and
// host-resources.ts, over the shared fixtures (packages/protocol/fixtures) with things changed in them,
// and the two packet decoders. `bases` holds the values that the other groups change.
import { readFileSync } from "node:fs";
import * as protocol from "@orrery/protocol";
import { sha256 } from "@orrery/core";

const {
  advanceResourceSnapshot,
  composeResourceSnapshot,
  hostResourceFixture,
  mobileCommandSigningMessage,
  mobileConsequenceText,
  parseDashboardPacket,
  parseMobileInvalidated,
  parseMobilePacket,
  workstreamSummaryFixture,
} = protocol;

const ROOT = new URL("../../../packages/protocol/fixtures/", import.meta.url);
const read = (file) => JSON.parse(readFileSync(new URL(file, ROOT), "utf8"));
const accepted = (list, key) =>
  list.filter((entry) => entry.decode === "accept").map((entry) => [entry.id, entry[key]]);

/** Every base by name: `[schema, value]`. */
const BASES = {};
const base = (name, schema, value) => {
  BASES[name] = [schema, JSON.parse(JSON.stringify(value))];
};

const dashboard = read("dashboard-v1/packets.json");
const FULL = { session: "DashboardSessionPacketSchema", fleet: "DashboardFleetPacketSchema" };
for (const [kind, packet] of Object.entries(dashboard))
  base(`dashboard ${kind}`, FULL[kind] ?? `Dashboard${kind[0].toUpperCase()}${kind.slice(1)}FullPacketSchema`, packet);
const mobile = read("mobile-v1/packets.json");
for (const [kind, packet] of Object.entries(mobile))
  base(`mobile ${kind}`, `Mobile${kind[0].toUpperCase()}${kind.slice(1)}PacketSchema`, packet);
for (const [id, params] of accepted(read("dashboard-v1/invalidations.json"), "params"))
  base(`invalidated ${id}`, "DashboardInvalidatedParamsSchema", params);
const member = { id: "synthetic-member", state: "current", asOf: "2026-12-11T01:00:00.000Z" };
for (const [state, reason] of [["current"], ["unreachable", "timed-out"], ["forbidden", "scope-restricted"]])
  for (const kind of ["runs", "agents"]) {
    const packet = structuredClone(dashboard[kind]);
    packet.member = { ...member, state, ...(reason && { reason, asOf: undefined }) };
    if (state !== "current")
      for (const part of Object.keys(packet.data))
        packet.data[part] =
          state === "forbidden" ? { state: "forbidden" } : { state: "unavailable", reason: "source-failed" };
    base(`relayed ${kind} ${state}`, BASES[`dashboard ${kind}`][0], packet);
  }
const SESSIONS = {
  status: "DashboardStatusResultSchema",
  list: "DashboardSessionsListResultSchema",
  revoke: "DashboardSessionsRevokeResultSchema",
};
for (const [method, list] of Object.entries(read("dashboard-sessions-v1/cases.json")))
  for (const entry of list) base(`${method} ${entry.id}`, SESSIONS[method], entry.value);
const SIGN_IN = {
  pending: "DashboardSignInPendingResultSchema",
  approve: "DashboardSignInApproveResultSchema",
  deny: "DashboardSignInDenyResultSchema",
  start: "DashboardSignInStartSchema",
  wait: "DashboardSignInWaitSchema",
  changed: "DashboardSignInChangedParamsSchema",
};
for (const [answer, list] of Object.entries(read("dashboard-signin-v1/cases.json")))
  for (const entry of list) base(`signin ${answer} ${entry.id}`, SIGN_IN[answer], entry.value);

const commands = read("mobile-v1/commands.json");
for (const [id, value] of Object.entries(commands)) {
  if (id === "catalog") base(id, "MobileCatalogResultSchema", value);
  else if (id.startsWith("presentation")) base(id, "MobileCommandPresentationSchema", value);
  else if (id.startsWith("receipt")) base(id, "MobileCommandReceiptSchema", value);
  else if (id === "submit") base(id, "MobileCommandSubmitParamsSchema", value);
}
for (const [id, { params }] of Object.entries(read("mobile-v1/notifications.json")))
  base(id, "MobileInvalidatedParamsSchema", params);

const endpoint = "https://daemon.example.test";
base("endpoint", "PairingEndpointSchema", endpoint);
base("begin", "DevicesPairBeginParamsSchema", {
  label: "phone",
  endpoint,
  ttlSeconds: 600,
  scope: { workflows: ["a", "b"], runs: "owned" },
});
const launch = [
  { workflowId: "deploy", revision: `sha256:${"ab".repeat(32)}` },
  { workflowId: "audit", revision: `sha256:${"cd".repeat(32)}` },
];
base("policy", "DevicePolicySchema", { mode: "commands", launch });
base("policy of a reader", "DevicePolicySchema", { mode: "read-only" });
base("claim", "DevicesPairClaimParamsSchema", {
  pairingId: "pairing-0001",
  workspaceId: "w",
  deviceKey: "AAAA",
  deviceName: "Casey's iPhone",
  platform: "ios",
  appVersion: "1.0.0",
  proof: "AAAA",
});
base("claimed", "DevicesPairStatusResultSchema", {
  pairingId: "pairing-0001",
  state: "confirmed",
  enrollmentId: "enrollment-0001",
  challenge: { nonce: "n".repeat(43), expiresAt: "t" },
  expiresAt: "t",
});
for (const kind of [
  "healthy",
  "pressure",
  "partial",
  "stale",
  "tmpfs",
  "cgroup-cpu-unsupported",
  "cgroup-cpu-denied",
  "cgroup-memory-unsupported",
  "cgroup-memory-denied",
])
  base(`host ${kind}`, "HostResourceSnapshotSchema", hostResourceFixture(kind));
for (const kind of ["active", "empty", "partial", "denied"]) {
  base(`workstreams ${kind}`, "WorkstreamSummarySchema", workstreamSummaryFixture(kind));
  const snapshot = hostResourceFixture();
  snapshot.workstreams = workstreamSummaryFixture(kind);
  base(`operator host ${kind}`, "OperatorHostResourcesResultSchema", snapshot);
}
// Behind the others, whose cases stay what they are.
const listed = dashboard.fleet.data.members.map(({ id }) => id);
const restart = structuredClone(dashboard.fleet);
restart.data.configuredMembers = listed.slice(1);
base("dashboard fleet before a restart", FULL.fleet, restart);

// Named for the packet they are of, as the others.
const gates = read("mobile-v1/phone-gates.json");
const ofGate = (id) => `mobile ${id} of a phone gate`;
base(ofGate("attention"), "MobileAttentionPacketSchema", gates.attention);
for (const id of ["presentation-continue", "presentation-stop"])
  base(ofGate(id), "MobileCommandPresentationSchema", gates[id]);

// A run's files on a phone. What is refused or asked is no packet and no answer.
const files = read("mobile-v1/files.json");
const FILE_SCHEMAS = { stat: "MobileFileStatResultSchema", piece: "MobileFilePieceResultSchema" };
const ofFile = (id) => `mobile file ${id}`;
for (const [id, value] of Object.entries(files)) {
  if (value.kind) base(ofFile(id), `Mobile${value.kind[0].toUpperCase()}${value.kind.slice(1)}PacketSchema`, value);
  else if (id === "stat-request") base(ofFile(id), "MobileFileStatParamsSchema", value);
  else if (id === "piece-request") base(ofFile(id), "MobileFilePieceParamsSchema", value);
  else if (value.context) base(ofFile(id), FILE_SCHEMAS[id.split("-")[0]], value);
}

/** `value` with each edit made: `[path, value]` sets a value, `[path]` removes one. */
function edited(value, edits) {
  const box = { value: structuredClone(value) };
  for (const [path, ...set] of edits) {
    const at = ["value", ...path];
    const last = at.pop();
    const parent = at.reduce((node, key) => node[key], box);
    if (set.length > 0) parent[last] = structuredClone(set[0]);
    else if (Array.isArray(parent)) parent.splice(last, 1);
    else delete parent[last];
  }
  return box.value;
}

/** A fixture's changes as edits. */
const editsOf = (value, changes) => {
  let now = value;
  return changes.map((change) => {
    let at = now;
    const path = change.path
      .slice(1)
      .split("/")
      .map((part) => part.replaceAll("~1", "/").replaceAll("~0", "~"))
      .map((part) => {
        const key = Array.isArray(at) ? Number(part) : part;
        at = at?.[key];
        return key;
      });
    const edit = change.remove ? [path] : [path, change.value];
    now = edited(now, [edit]);
    return edit;
  });
};

const JUNK = [
  null,
  true,
  false,
  0,
  1,
  -1,
  1.5,
  9007199254740992,
  "",
  "session",
  "forbidden",
  "omitted",
  "complete",
  "available",
  "changed",
  "a\nb",
  "\u007f",
  "x".repeat(600),
  "https://daemon.example.test/",
  "http://daemon.example.test",
  "http://[::1]:6722",
  "2026-12-31T00:00:00.000Z",
  "2020-01-01T00:00:00.000Z",
  [],
  {},
];

/** Every place in `value`, as `[path, value]`. */
function* places(value, path = []) {
  yield [path, value];
  if (typeof value === "object" && value !== null)
    for (const key of Object.keys(value))
      yield* places(value[key], [...path, Array.isArray(value) ? Number(key) : key]);
}

/** A few edits: a place gets junk or what another place like it holds, is removed, or is listed twice. */
function* changes(value, count, random) {
  const pick = (list) => list[Math.floor(random() * list.length)];
  const kind = (it) => (Array.isArray(it) ? "array" : it === null ? "null" : typeof it);
  for (let i = 0; i < count; i++) {
    let now = value;
    const edits = [];
    for (let times = random() < 0.7 ? 1 : 2; times > 0; times--) {
      const all = [...places(now)];
      const [path, held] = pick(all.length > 1 ? all.slice(1) : all);
      const alike = all.filter(([other, it]) => kind(it) === kind(held) && other.join() !== path.join());
      const draw = random();
      let edit;
      if (typeof held === "number" && draw < 0.6) edit = [path, pick([0, held + 1, held * 2, held * 1000, 0 - held])];
      else if (draw < 0.5 && alike.length > 0) {
        // Rather from a place of the same name: a state for a state, a time for a time.
        const named = alike.filter(([other]) => other.at(-1) === path.at(-1));
        edit = [path, pick(named.length > 0 && random() < 0.7 ? named : alike)[1]];
      } else if (draw < 0.6 && Array.isArray(held) && held.length > 0) edit = [path, [...held, held[0]]];
      else if (draw < 0.8 && path.length > 0) edit = [path];
      else edit = [path, pick(JUNK)];
      edits.push(edit);
      now = edited(now, [edit]);
    }
    yield edits;
  }
}

const snapshot = ({ base, edits = [] }) => edited(BASES[base][1], edits);
const HOST = "10000000-0000-4000-8000-000000000004";
const OTHER_BOOT = [[["bootId", "value"], HOST]];
const STALE_BOOT = [...OTHER_BOOT, [["bootId", "status"], "stale"], [["bootId", "reason"], "source-failed"]];
const NO_BOOT = [[["bootId"], { status: "unavailable", source: "linux-boot-id", reason: "source-failed" }]];
const at = (sequence, edits = [], generations = [1, 1], instance) => ({
  base: "host healthy",
  edits: [[["sequence"], sequence], ...edits],
  generations,
  ...(instance && { instance }),
});

const said = (result) => {
  if (result.success) return { value: sha256(JSON.stringify(result.data)) };
  return { issues: result.error.issues.map((issue) => [issue.path, issue.message]) };
};
const decoded = (result) => (result.ok ? { value: sha256(JSON.stringify(result.value)) } : result);
const PARSE = { dashboard: parseDashboardPacket, mobile: parseMobilePacket };

export default {
  bases: {
    run: (name) => ({ schema: BASES[name][0], value: BASES[name][1] }),
    cases: Object.keys(BASES).map((name) => ({ name, input: name })),
  },
  schemas: {
    run: ({ base, edits }) => said(protocol[BASES[base][0]].safeParse(edited(BASES[base][1], edits))),
    *cases({ random }) {
      for (const entry of read("mobile-v1/command-cases.json"))
        yield { name: entry.id, input: { base: entry.base, edits: editsOf(BASES[entry.base][1], entry.changes) } };
      for (const [name, [, value]] of Object.entries(BASES)) {
        yield { name, input: { base: name, edits: [] } };
        for (const edits of changes(value, name === "endpoint" ? 25 : name.includes("host") ? 50 : 16, random))
          yield { input: { base: name, edits } };
      }
      for (const entry of gates.cases)
        yield { name: entry.id, input: { base: ofGate(entry.base), edits: editsOf(gates[entry.base], entry.changes) } };
      for (const entry of read("mobile-v1/file-cases.json"))
        yield { name: entry.id, input: { base: ofFile(entry.base), edits: editsOf(files[entry.base], entry.changes) } };
      // Its step's name is counted in characters, not in what they take.
      for (const length of [80, 81])
        yield {
          name: `a step's name of ${length} characters`,
          input: {
            base: ofGate("presentation-stop"),
            edits: [[["phoneGate", "stepName"], "🚀".repeat(length)]],
          },
        };
      const saved = (name, members) => ({
        name: `the saved members, ${name}`,
        input: { base: "dashboard fleet", edits: [[["data", "configuredMembers"], members]] },
      });
      yield saved("the same", listed);
      yield saved("in another order", listed.toReversed());
      yield saved("none", []);
      yield saved("one more", [...listed, "another"]);
      yield saved("too many", Array(17).fill("another"));
    },
  },
  packets: {
    run: ({ base, edits, expected }) =>
      decoded(PARSE[base.split(" ")[0]](edited(BASES[base][1], edits), expected ?? undefined)),
    *cases({ random }) {
      for (const family of ["dashboard", "mobile"]) {
        for (const entry of read(`${family}-v1/cases.json`)) {
          const base = `${family} ${entry.base}`;
          // The others are a phone's own state and its notifications.
          if (!(base in BASES)) continue;
          yield { name: `${family} ${entry.id}`, input: { base, edits: editsOf(BASES[base][1], entry.changes) } };
        }
        const kinds = Object.keys({ dashboard, mobile }[family]);
        for (const kind of kinds) {
          const base = `${family} ${kind}`;
          for (const expected of [...kinds, null]) yield { input: { base, edits: [], expected } };
          for (const edits of [
            [[["schema", "major"], 2]],
            [[["schema", "major"], 1.5]],
            [[["schema", "major"], "1"]],
            [[["schema"], null]],
            [[["kind"]]],
            [[["kind"], 4]],
            [[["kind"], "later"]],
            [[["data"], null]],
            [[["data"], { unchanged: true }]],
            [[["data", "unchanged"], true]],
            [[["data", "protocol"], { major: 3, minor: 0 }]],
            [[["data", "daemon"], { protocol: { major: 3, minor: 0 } }]],
          ])
            yield { input: { base, edits } };
          for (const edits of changes(BASES[base][1], 20, random)) yield { input: { base, edits } };
        }
      }
      const long = "é".repeat(8_193);
      yield { name: "a long text", input: { base: "mobile artifact", edits: [[["data", "text"], long]] } };
      yield { name: "a list", input: { base: "dashboard session", edits: [[[], []]] } };
      yield { name: "a text", input: { base: "mobile session", edits: [[[], "session"]] } };
      for (const { id, base, changes } of gates.cases)
        if (base === "attention")
          yield { name: id, input: { base: ofGate(base), edits: editsOf(gates[base], changes) } };
      for (const { id, base, changes } of read("mobile-v1/file-cases.json"))
        if (files[base].kind) yield { name: id, input: { base: ofFile(base), edits: editsOf(files[base], changes) } };
    },
  },
  invalidated: {
    run: ({ base, edits }) => decoded(parseMobileInvalidated(edited(BASES[base][1], edits))),
    *cases({ random }) {
      for (const edits of changes(BASES.changed[1], 40, random)) yield { input: { base: "changed", edits } };
    },
  },
  advance: {
    // What a client keeps after each snapshot it is sent, or null when it refuses one and keeps what it had.
    run: (steps) => {
      let cursor;
      return steps.map((step) => {
        const [requestGeneration, currentGeneration] = step.generations;
        const next = snapshot(step);
        const expectedDaemonInstanceId = step.instance ?? next.daemonInstanceId;
        const connection = { expectedDaemonInstanceId, requestGeneration, currentGeneration };
        const kept = advanceResourceSnapshot(step.fresh ? undefined : cursor, next, connection);
        cursor = kept ?? cursor;
        return kept ?? null;
      });
    },
    cases: [
      { name: "in order, then late", input: [at(1), at(2), at(1), at(2)] },
      { name: "an older generation", input: [at(1, [], [1, 2])] },
      { name: "another daemon", input: [at(1, [], [1, 1], "new-instance")] },
      { name: "another boot", input: [at(1), at(2, OTHER_BOOT), { ...at(2, OTHER_BOOT, [2, 2]), fresh: true }] },
      { name: "a stale other boot", input: [at(1), at(2, NO_BOOT), at(3, STALE_BOOT), at(3)] },
      { name: "a boot that is not known", input: [at(1), at(2, NO_BOOT), at(3, OTHER_BOOT), at(3)] },
      { name: "never a boot", input: [at(1, NO_BOOT), at(2, OTHER_BOOT), at(3, STALE_BOOT), at(4)] },
      { name: "the same one, older", input: [at(1), at(1, [[["ageMs"], 1000]]), at(1), at(1, [[["ageMs"], 1000]])] },
      { name: "another host", input: [at(1), at(2, [[["hostId"], HOST]])] },
    ],
  },
  compose: {
    run: ({ host, summary, completion }) => composeResourceSnapshot(snapshot(host), snapshot(summary), completion),
    *cases() {
      const completion = { collectedAt: "2026-10-04T12:00:00.010Z", hostElapsedMs: 10, summaryElapsedMs: 9 };
      const later = [[["observedAt"], "2026-10-04T12:00:00.001Z"]];
      const summary = { base: "workstreams active", edits: later };
      for (const base of Object.keys(BASES).filter((name) => name.startsWith("host ")))
        yield { name: base, input: { host: { base }, summary, completion } };
      for (const kind of ["empty", "partial", "denied"])
        yield {
          name: `with ${kind} workstreams`,
          input: { host: { base: "host healthy" }, summary: { base: `workstreams ${kind}` }, completion },
        };
      yield {
        name: "both expire",
        input: {
          host: { base: "host pressure", edits: [[["cpu", "ageMs"], 14_999]] },
          summary: { base: "workstreams active", edits: [[["ageMs"], 14_999]] },
          completion: { collectedAt: "2026-10-04T12:00:00.002Z", hostElapsedMs: 2, summaryElapsedMs: 1 },
        },
      };
      for (const clocks of [
        { collectedAt: "invalid" },
        { collectedAt: "2026-10-04T11:59:59.999Z", hostElapsedMs: 1, summaryElapsedMs: 0 },
        { hostElapsedMs: -1 },
        { summaryElapsedMs: -1 },
        { summaryElapsedMs: 11 },
        { collectedAt: "2026-10-04T12:00:00.000Z" },
      ])
        yield { input: { host: { base: "host healthy" }, summary, completion: { ...completion, ...clocks } } };
    },
  },
  signing: {
    run: mobileCommandSigningMessage,
    cases: [
      { name: "the fixture", input: commands.signing.command },
      {
        name: "members out of order",
        input: { ...commands.signing.command, target: { b: "2", B: "1", a: "{runId}" }, payload: {} },
      },
    ],
  },
  consequence: {
    run: ([key, values]) => mobileConsequenceText(key, values),
    cases: [
      { input: ["CANCEL_RUN", { runId: "run-1" }] },
      { input: ["CANCEL_RUN", {}] },
      { input: ["ANSWER_RECORD_ONLY", { runId: "{optionId}", optionId: "$&" }] },
      { input: ["LAUNCH_WORKFLOW", { workflowId: "deploy" }] },
      ...["ANSWER_CONTINUE", "ANSWER_STOP"].flatMap((key) => [
        { input: [key, { runId: "run-1", workflowId: "release", stepName: "deploy", optionId: "ship" }] },
        { input: [key, { runId: "{stepName}", workflowId: "a$&b", stepName: "{runId}" }] },
        { input: [key, { runId: "run-1" }] },
      ]),
    ],
  },
};
