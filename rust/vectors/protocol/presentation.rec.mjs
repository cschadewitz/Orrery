// How a client is shown the configuration form and the agents: presentations put on made-up form schemas,
// the kinds of commands put together at random, and `agents.list` across protocol 2.18 and 2.19.
// reads.rec.mjs has every key of the table.
import {
  agentKindOf,
  AgentsListResultSchema,
  CONFIG_PRESENTATION,
  ConfigFieldShapeSchema,
  SessionSlotsViewSchema,
  withConfigPresentation,
} from "@orrery/protocol";

const meta = { acceptsAbsent: true, acceptsNull: false, visibility: "non-secret", default: { state: "none" } };
const scalar = (path) => ({ ...meta, kind: "scalar", field: { path, type: "string", required: false } });
const object = (fields) => ({ ...meta, kind: "object", fields });

/** packages/protocol/test/config-presentation.test.ts */
const ROOT = object({
  agents: {
    ...meta,
    kind: "array",
    item: {
      ...meta,
      kind: "union",
      discriminator: "type",
      branches: { local: object({ command: scalar("agents[].command") }) },
    },
  },
  roles: { ...meta, kind: "record", value: scalar("roles") },
});

/** packages/protocol/test/agents-pools-1237.test.ts */
const OLD = {
  agents: [],
  claims: [],
  sessionSlots: {
    limits: { agents: {}, hosts: {} },
    inUse: { total: 1, agents: { worker: 1 }, hosts: { local: 1 } },
    queued: 0,
  },
  asOf: "2026-12-01T00:00:00.000Z",
};
const POOLS = [
  {
    id: "builders",
    name: "Builders",
    members: [
      { id: "box-a", name: "Box A", draining: true, capKnown: false },
      { id: "box-b", draining: false, cap: 2, capKnown: true },
    ],
  },
];
const slots = (more, inUse) => ({ ...OLD.sessionSlots, ...more, inUse: { ...OLD.sessionSlots.inUse, ...inUse } });
const NEW = { ...OLD, sessionSlots: slots({}, { remotes: { "box-a": 1 } }), pools: POOLS };
const member = (more) => ({
  ...NEW,
  pools: [{ id: "p", members: [{ id: "x", draining: false, capKnown: true, ...more }] }],
});
const AGENT = { id: "claude", hostId: "local", roles: ["builder", ""], state: "ok", consecutiveFailures: 0 };

/** `agents.list` as a 2.18 client declares it: no `pools`, no `inUse.remotes`. */
const Client218 = AgentsListResultSchema.omit({ pools: true }).extend({
  sessionSlots: SessionSlotsViewSchema.extend({
    inUse: SessionSlotsViewSchema.shape.inUse.omit({ remotes: true }),
  }).optional(),
});

const read = (schema, value) => {
  const parsed = schema.safeParse(value);
  if (parsed.success) return { value: parsed.data };
  return { issues: parsed.error.issues.map(({ path, message }) => ({ path: path.join("."), message })) };
};

export default {
  config: {
    run: (shape) => {
      const presented = withConfigPresentation(shape);
      ConfigFieldShapeSchema.parse(presented);
      return presented;
    },
    *cases({ random }) {
      yield { name: "the TypeScript test's", input: ROOT };
      const pick = (list) => list[Math.floor(random() * list.length)];
      const spellings = Object.keys(CONFIG_PRESENTATION);
      // Real keys at each place, so that most fields have an entry of their own, and some that have none.
      const children = (spelling) => {
        const prefix = spelling === "" ? "" : `${spelling}.`;
        const under = spellings
          .filter((key) => key.startsWith(prefix))
          .map((key) => /^[^.[]+/.exec(key.slice(prefix.length))?.[0]);
        return [...new Set(under)].filter((key) => key && key !== "*");
      };
      const shape = (spelling, depth) => {
        const kind =
          depth === 0
            ? "scalar"
            : pick(["scalar", "object", "object", "object", "array", "record", "union", "unsupported"]);
        const below = {
          scalar: () => scalar(spelling),
          object: () => object(fields(spelling, depth)),
          array: () => ({ ...meta, kind, item: shape(`${spelling}[]`, depth - 1) }),
          record: () => ({ ...meta, kind, value: shape(spelling === "" ? "*" : `${spelling}.*`, depth - 1) }),
          union: () => ({
            ...meta,
            kind,
            discriminator: "type",
            branches: Object.fromEntries(
              ["b", "a", "1"].filter(() => random() < 0.6).map((name) => [name, shape(spelling, depth - 1)]),
            ),
          }),
          unsupported: () => ({ ...meta, kind, reason: "opaque" }),
        }[kind]();
        return random() < 0.1 ? { ...below, presentation: { label: "Its own", tier: "default" } } : below;
      };
      const fields = (spelling, depth) => {
        const names = [
          ...children(spelling).filter(() => random() < 0.5),
          ...["nothing", "constructor2", "1"].filter(() => random() < 0.2),
        ];
        return Object.fromEntries(
          names.slice(0, 6).map((name) => {
            const at = spelling === "" ? name : `${spelling}.${name}`;
            // Goes where the table goes: into an array or a record when that is what has entries below it.
            const inside = ["[]", ".*"].find((step) => spellings.some((key) => key.startsWith(`${at}${step}`)));
            if (inside && depth > 1 && random() < 0.8) {
              const value = object(fields(`${at}${inside}`, depth - 1));
              return [
                name,
                inside === "[]" ? { ...meta, kind: "array", item: value } : { ...meta, kind: "record", value },
              ];
            }
            return [name, shape(at, depth - 1)];
          }),
        );
      };
      for (let i = 0; i < 20; i++) yield { input: object(fields("", 4)) };
    },
  },
  "agent-kind": {
    run: ([type, command, args]) => agentKindOf(type, command, args),
    *cases({ random }) {
      const pick = (list) => list[Math.floor(random() * list.length)];
      const names = [
        "claude",
        "claude-agent-acp",
        "claude-code-acp",
        "codex",
        "codex-acp",
        "gemini",
        "copilot",
        "cline",
        "opencode",
        "pi",
        "pi-acp",
      ];
      const all = [
        ...names,
        "node",
        "NODE",
        "Codex-ACP",
        "constructor",
        "hasOwnProperty",
        "__proto__",
        "",
        "p\u0130",
        "\u212Aodex",
        "bun",
        "claude ",
      ];
      const folders = [
        "",
        "/",
        "./",
        "/opt/tools/",
        "C:\\Tools\\",
        "\\\\server\\share/",
        " ",
        "\ufeff",
        "\u00a0/x/",
        "\u0085",
        "a\nb/",
      ];
      const ends = [
        "",
        ".exe",
        ".EXE",
        ".cmd",
        ".bat",
        ".ps1",
        ".js",
        ".mjs",
        ".cjs",
        ".exe.exe",
        ".sh",
        "/",
        "\\",
        " ",
        "\n",
        "\ufeff",
        "\u200b",
      ];
      const packages = ["codex-acp", "claude-agent-acp", "claude-code-acp", "constructor", "Codex-acp", "gemini"];
      const entry = () =>
        pick(["", " ", "/x", "C:\\x", "a\n"]) +
        pick(["/node_modules/", "\\node_modules\\", "node_modules/", "/node_modules/a/node_modules/"]) +
        pick(["@agentclientprotocol", "@zed-industries", "@Zed-industries", "@someone"]) +
        pick(["/", "\\"]) +
        pick(packages) +
        pick(["/dist/index.js", "\\dist\\index.js", "/dist/index.mjs", "/dist/indexxjs", "/dist/x/index.js"]) +
        pick(["", "", " ", "\n", "\ufeff", "\0"]);
      for (let i = 0; i < 400; i++) {
        const command = pick(folders) + (random() < 0.4 ? "node" : pick(all)) + pick(ends);
        yield {
          input: [
            pick(["local", "local", "local", "orrery-daemon", "", "Orrery-daemon"]),
            command,
            Array.from({ length: Math.floor(random() * 3) }, entry),
          ],
        };
      }
    },
  },
  "agents-list": {
    run: ({ client, value }) => read(client === "2.18" ? Client218 : AgentsListResultSchema, value),
    cases: [
      NEW,
      OLD,
      { ...NEW, more: 1, pools: [] },
      { ...OLD, sessionSlots: undefined },
      { ...NEW, sessionSlots: slots({ teardownUnconfirmed: 0, queued: -1 }, { remotes: { a: 0.5 } }) },
      {
        ...NEW,
        sessionSlots: slots({ limits: { maxAgentSessions: 0, agentSlotWaitMs: 5, agents: { a: 0 }, hosts: {} } }),
      },
      { ...NEW, sessionSlots: slots({}, { remotes: { b: 1, a: 0, 10: 2, 9: 3 } }) },
      ...[0, -1, 1.5, "2", null, 1].map((cap) => member({ cap })),
      member({ draining: undefined, destination: "dropped" }),
      { ...NEW, pools: null },
      {
        ...OLD,
        agents: [
          AGENT,
          {
            ...AGENT,
            name: "",
            kind: "newer",
            command: "x",
            hostType: "ssh",
            commandMissing: true,
            roundTripMs: 0,
            args: ["dropped"],
            env: { A: "dropped" },
          },
        ],
      },
      {
        ...OLD,
        agents: [{ ...AGENT, state: "asleep", hostType: "moon", commandMissing: false, consecutiveFailures: -1 }],
      },
      {},
      null,
    ].flatMap((value) => ["2.19", "2.18"].map((client) => ({ input: { client, value } }))),
  },
};
