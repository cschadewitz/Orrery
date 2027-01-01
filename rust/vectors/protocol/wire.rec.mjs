// The wire contract's own logic: envelope, versions, readers, statuses, URLs.
import {
  announcedCapabilities,
  DAEMON_CAPABILITIES,
  daemonRelation,
  deploymentForReader,
  describeProtocolRefusal,
  displayStatusForRun,
  displayStatusForStep,
  EVENT_TYPES_SINCE,
  eventTypeReadable,
  helloOffer,
  HelloParamsSchema,
  HelloResultSchema,
  negotiateProtocol,
  parseMessage,
  protocolError,
  PROTOCOL_WINDOW,
  ProtocolFault,
  socketUrlFor,
  SubscribeParamsSchema,
  waitKind,
  windowOf,
  withoutTrailingSlashes,
} from "@orrery/protocol";

const v = (major, minor) => ({ major, minor });
const DIGEST = `sha256:${"ab".repeat(32)}`;
const container = { kind: "container", image: "ghcr.io/example/orrery-server:0.9.0", digest: DIGEST };
const managed = { kind: "managed", adapter: "/opt/orrery/orrery-release.py", manifest: "/etc/orrery/deployment.json" };
const windows = [windowOf(v(3, 2), v(2, 4)), windowOf(v(3, 2)), windowOf(v(3, 0), v(2, 171)), PROTOCOL_WINDOW];
const offers = [
  [v(3, 1), v(2, 4)],
  [v(2, 3)],
  [v(4, 0), v(3, 0)],
  [v(4, 0), v(3, 9)],
  [v(2, 5)],
  [v(1, 10)],
  [v(2, 171)],
  [v(2, 172)],
  [v(2, 0)],
  [v(3, 0), v(2, 0)],
];
const ids = ["a", "", 1, 0, -1, 1.5, 1e3, 2 ** 53 - 1, 2 ** 53, -(2 ** 53), 1e300, null, true, [1], {}];
const requests = (id) => ({ kind: "request", id, method: "hello" });
const ok = (id) => ({ kind: "response", id, ok: true, result: null });

const frames = [
  "{",
  "",
  "null",
  "1",
  '"request"',
  "[]",
  '{"hello":true}',
  '{"kind":"request","id":1.0,"method":"hello"}',
  '{"kind":"request","id":1,"id":"b","method":"hello"}',
  ' {"kind":"request","id":1,"method":"hello"} ',
  '\ufeff{"kind":"request","id":1,"method":"hello"}',
  '{"kind":"request","id":1,"method":"hello"}x',
  '{"kind":"request","id":1,"method":"hello","params":{"__proto__":{"a":1},"b":2}}',
  ...ids.flatMap((id) => [requests(id), ok(id)]).map((message) => JSON.stringify(message)),
  ...[
    { kind: "request", id: 1, method: "hello", params: {} },
    { kind: "request", id: 1, method: "hello", params: null },
    { kind: "request", id: 1, method: "hello", params: [1], extra: true },
    { kind: "request", id: 1, method: "" },
    { kind: "request", id: 1, method: 5 },
    { kind: "request", id: 1 },
    { kind: "request", method: "hello" },
    { kind: "Request", id: 1, method: "hello" },
    { kind: "response", id: 1, ok: true },
    { kind: "response", id: 1, ok: true, result: { b: 1, a: 2 }, error: 1 },
    { kind: "response", id: 1, ok: false },
    { kind: "response", id: 1, ok: false, error: { code: "X" } },
    { kind: "response", id: 1, ok: false, error: { code: "X", message: "m", details: [] } },
    { kind: "response", id: 1, ok: false, error: { code: "X", message: "m", details: null } },
    { kind: "response", id: 1, ok: false, error: { code: "X", message: "m", more: 1, details: { b: null, a: [1] } } },
    { kind: "response", id: "a", ok: false, error: { code: "X", message: "" } },
    { kind: "response", id: 1, ok: "true", result: 1 },
    { kind: "response", id: 1, result: 1 },
    { kind: "notification", method: "run.event", params: { seq: 1 } },
    { kind: "notification", method: "run.event", id: 4 },
    { kind: "notification", method: "" },
    { kind: "notification" },
  ].map((message) => JSON.stringify(message)),
];

const issues = (schema) => (input) => {
  const parsed = schema.safeParse(input);
  return parsed.success ? { data: parsed.data } : { issues: parsed.error.issues };
};
const hello = (rest) => ({ protocol: v(2, 171), orreryVersion: "0.10.0", capabilities: [], ...rest });
const input = (values) => values.map((value) => ({ input: value }));

export default {
  "parse-message": { run: (text) => parseMessage(text) ?? null, cases: input(frames) },
  "protocol-error": {
    run: ({ code, message, details }) => [
      protocolError(code, message, details),
      new ProtocolFault(code, message, details).toJSON(),
    ],
    cases: input([
      { code: "PROTOCOL_VERSION", message: "m" },
      { code: "PROTOCOL_VERSION", message: "m", details: { got: "2.0", at: [1] } },
      { code: "INPUT_STALE", message: "", details: {} },
    ]),
  },
  window: {
    run: ({ current, previous }) => windowOf(current, previous),
    cases: input([
      { current: v(3, 0) },
      { current: v(3, 0), previous: v(2, 4) },
      { current: v(3, 0), previous: v(1, 10) },
      { current: v(3, 0), previous: v(3, 0) },
    ]),
  },
  negotiate: {
    run: ({ offered, window }) => ({
      answer: negotiateProtocol(offered, window) ?? null,
      refusal: describeProtocolRefusal(offered, window),
      relations: offered.map((daemon) => daemonRelation(daemon, window) ?? null),
      offer: helloOffer(window),
    }),
    cases: input(windows.flatMap((window) => offers.map((offered) => ({ offered, window })))),
  },
  "event-type": {
    run: ({ type, reader }) => eventTypeReadable(type, reader),
    cases: input(
      [...Object.keys(EVENT_TYPES_SINCE), "run.created"].flatMap((type) => {
        const since = EVENT_TYPES_SINCE[type] ?? v(2, 1);
        const readers = [since, v(since.major, since.minor - 1), v(1, 999), v(3, 0)];
        return [{ type }, ...readers.map((reader) => ({ type, reader }))];
      }),
    ),
  },
  deployment: {
    run: ({ deployment, reader }) => deploymentForReader(deployment, reader) ?? null,
    cases: input(
      [container, managed, { ...managed, ring: "preview" }].flatMap((deployment) =>
        [v(2, 160), v(3, 0), v(2, 159), v(1, 200), v(2, 2)].map((reader) => ({ deployment, reader })),
      ),
    ),
  },
  capabilities: { run: announcedCapabilities, cases: input([DAEMON_CAPABILITIES, [], ["operator.commandStatus"]]) },
  "wait-kind": {
    run: (on) => waitKind(on ?? undefined),
    cases: input(["human-input", "dependencies", "plan", "agent-slot", "child-run", "agent-turn", "", null]),
  },
  "run-status": {
    run: ({ status, outcome, waitingOn, leaseLapsed }) =>
      displayStatusForRun({ status, outcome }, { waitingOn, leaseLapsed }),
    *cases() {
      for (const status of ["created", "running", "waiting", "paused", "completed", "failed", "cancelled"])
        for (const outcome of [undefined, "success", "failure", "cancelled"])
          for (const waitingOn of [undefined, "human-input", "plan", "child-run"])
            for (const leaseLapsed of [undefined, false, true])
              yield { input: JSON.parse(JSON.stringify({ status, outcome, waitingOn, leaseLapsed })) };
    },
  },
  "step-status": {
    run: (step) => displayStatusForStep(step),
    *cases() {
      for (const status of ["scheduled", "running", "waiting", "completed", "failed", "cancelled", "skipped"])
        for (const waitingOn of [undefined, "human-input", "agent-slot", "agent-turn"])
          yield { input: JSON.parse(JSON.stringify({ status, waitingOn })) };
    },
  },
  url: {
    run: (url) => [withoutTrailingSlashes(url), socketUrlFor(url)],
    cases: input([
      "",
      "/",
      "///",
      "a",
      "a/",
      "https://api.example/v1/",
      "https://API.example//v1//Path%2F/",
      "https://api.example/v1/?q=/",
      "https://api.example\\",
      "http://127.0.0.1:7777",
      "https://host.example:443//",
      "http://127.0.0.1:7777/base/",
      "xhttp://a",
      "HTTP://a",
      "http",
    ]),
  },
  // Read by the server's own schemas until the generated ones are there, and by those after that.
  "hello-params": {
    run: issues(HelloParamsSchema),
    cases: input([
      { client: "orrery-app/0.1.0", protocol: v(2, 0) },
      { client: "x", protocol: v(3, 0), fallback: v(2, 4), extra: 1 },
      { client: "", protocol: v(2, 0) },
      { protocol: v(2, 0) },
      { client: 5, protocol: v(2, 0) },
      { client: "x" },
      { client: "x", protocol: "2.0" },
      { client: "x", protocol: { major: 2 } },
      { client: "x", protocol: { major: -1, minor: 1.5 } },
      { client: "x", protocol: { major: "2", minor: null, patch: 1 } },
      { client: "x", protocol: { major: 1e300, minor: 0 } },
      { client: "x", protocol: v(3, 0), fallback: v(1, 10) },
      { client: "x", protocol: v(3, 0), fallback: v(3, 0) },
      { client: "x", protocol: v(2, 1), fallback: v(3, 0) },
      { client: "x", protocol: v(2, 1), fallback: null },
      { client: "", protocol: v(3, 0), fallback: v(3, 0) },
      null,
      [],
      "hello",
      5,
      {},
    ]),
  },
  "subscribe-params": {
    run: issues(SubscribeParamsSchema),
    cases: input([
      {},
      { runId: "r", since: 0, methods: [], protocol: v(2, 5) },
      { methods: ["run.changed", "ui.changed"], other: 1 },
      { methods: ["run.changed", "nope", 5] },
      { methods: "run.changed" },
      { runId: "" },
      { runId: null },
      { since: 4 },
      { runId: "r", since: -1 },
      { runId: "r", since: 1.5 },
      { since: "4" },
      { protocol: { major: 2 } },
      null,
    ]),
  },
  "hello-result": {
    run: issues(HelloResultSchema),
    cases: input([
      hello({}),
      hello({ capabilities: ["runs.read", "something.new", "operator.commandStatus"] }),
      hello({ capabilities: [1, "nope"] }),
      hello({ capabilities: null }),
      hello({ deployment: container }),
      hello({ deployment: { kind: "systemd" } }),
      hello({ deployment: { ...managed, adapter: "/opt/../x" } }),
      { protocol: v(2, 1), capabilities: [], orcaVersion: "0.8.3" }, // rename-keep: the pre-rename field
      { ...hello({}), orcaVersion: "old" }, // rename-keep: the pre-rename field
      { protocol: v(2, 1), capabilities: [], orcaVersion: 5 }, // rename-keep: the pre-rename field
      { protocol: v(2, 1), capabilities: [] },
      [],
    ]),
  },
};
