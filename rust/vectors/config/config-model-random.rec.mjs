// The configuration model over real files again, on made-up documents and calls (config-workspace.mjs plays
// them): what a preview says, what a reader is told of the rules in force, whose authority a change of
// plain-language rules asks for, and stories of many calls with something happening in the middle.
//
// To look for differences, record many more cases for a while and do not commit them:
//
//   MORE_CASES=20 node --import tsx rust/tools/vectors.mjs record config/config-model-random
import { parse, stringify } from "../../../packages/daemon/node_modules/yaml/dist/index.js";
import { chooser, yamlText } from "./config-edits.mjs";
import { play } from "./config-workspace.mjs";

// The YAML package tells the terminal of every tag and key that it does not like.
process.removeAllListeners("warning");

const CONFIG = "orrery.config.yaml";
const SIDECAR = "orrery.permissions.json";
const times = (count) => count * Number(process.env.MORE_CASES ?? 1);
const call = (name, params, rest = {}) => ({ call: name, ...(params ? { params } : {}), ...rest });

// The players' clock starts at 2026-01-02T03:04:05.006Z and goes on by a second a step.
const TIMES = [
  "2026-01-01T00:00:00.000Z",
  "2026-01-02T03:04:06.006Z",
  "2026-01-02T03:04:06.007Z",
  "2026-01-02T03:04:07.500Z",
  "2026-01-02T03:04:08Z",
  "2026-01-02T03:04:10.006Z",
  "2027-06-01T12:00:00.000Z",
];

/** Documents of a small vocabulary, so that their agents and rules meet. `unread` are texts that are no JSON. */
function documents(choose, unread = ["{", " "]) {
  const { pick, chance, many, int, value, key } = choose;
  const maybe = (p, more) => (chance(p) ? more() : {});
  const match = () =>
    pick([
      () => ({ kind: pick(["read", "edit", "execute", "search", "other"]) }),
      () => ({ kind: "read", path: pick(["README.md", "src/a.ts", "../x", "/etc/hosts"]) }),
      () => ({ pathPrefix: pick(["src", "docs/", "/srv"]) }),
      () => ({ kind: "execute", command: pick(["npm test", "git push *", chance(0.2) ? "*" : "npm test"]) }),
      () => ({ kind: "execute", titlePattern: "^npm" }),
      () => ({ kind: "read", scope: pick(["workspace", "outside-workspace"]) }),
      () => ({}),
    ])();
  const decision = () => pick(["allow", "allow", "deny", "ask"]);
  const criterion = () => pick(["Reading the docs.", "Reading source, never .env files.", " spaced "]);
  const judged = () => ({
    match: { kind: pick(["read", "search"]), ...maybe(0.4, () => ({ scope: "workspace" })) },
    judge: { criterion: criterion() },
  });
  const special = () =>
    pick([
      () => ({ match: { kind: "other" }, judge: { criterion: criterion() }, mcp: { server: "notes", tool: "add" } }),
      () => ({ match: { kind: "fetch" }, judge: { criterion: criterion() }, network: { hosts: ["build.example"] } }),
      () => ({ match: {}, judge: { criterion: criterion() }, advice: "plans" }),
    ])();
  const configured = () => pick([() => ({ match: match(), decision: decision() }), judged, special])();
  const stamped = (rule) => ({
    ...rule,
    ...maybe(0.5, () => ({ addedAt: pick(TIMES) })),
    ...maybe(0.4, () => ({ expiresAt: pick(TIMES) })),
  });
  const recorded = () =>
    chance(0.4)
      ? stamped(judged())
      : { ...stamped({ match: match(), decision: decision() }), ...maybe(0.3, () => ({ grantedFor: "git push" })) };
  const agentId = () => pick(["claude", "claude", "claude", "codex", "a.b", "7", "3"]);
  const plainRules = () => ({
    ...maybe(0.5, () => ({ enabled: chance(0.5) })),
    ...maybe(0.3, () => ({ judge: { provider: pick(["one", "two"]), limits: [1, null] } })),
    ...maybe(0.3, () => ({ experimental: { kinds: { edits: chance(0.5) } } })),
  });

  const config = () => {
    const ids = [...new Set([agentId(), ...many(2, agentId)])];
    if (chance(0.03) && ids.length) ids.push(ids[0]);
    return {
      ...maybe(0.06, () => ({ [key()]: value(2) })),
      version: pick([1, 2, 2, 2, 2, 2, chance(0.3) ? 3 : 2]),
      ...maybe(0.3, () => ({ hosts: [{ id: "local", type: "local" }] })),
      agents: ids.map((id) => ({
        id,
        command: "example",
        ...maybe(0.02, () => ({ hostId: "nowhere" })),
        ...maybe(0.75, () => ({
          permissions: { ...maybe(0.5, () => ({ default: decision() })), rules: many(4, configured) },
        })),
      })),
      ...maybe(0.35, () => ({ review: { plainRules: plainRules() } })),
      ...maybe(0.2, () => ({ roles: { builder: chance(0.9) && ids.length ? pick(ids) : agentId() } })),
    };
  };
  const sidecar = () => ({
    ...maybe(0.03, () => ({ [key()]: value(2) })),
    version: pick([1, 2, 3, 4, 4, 4, 4, chance(0.3) ? 5 : 4]),
    agents: Object.fromEntries(many(3, () => [agentId(), { rules: many(4, recorded) }])),
    ...maybe(0.03, () => ({ default: "allow" })),
  });

  /** The same document with one thing changed, as a person's next edit has it. */
  const nudged = (document, make) => {
    const next = structuredClone(document);
    const holders =
      make === config ? next.agents.map((agent) => (agent.permissions ??= { rules: [] })) : Object.values(next.agents);
    const lists = holders.map((holder) => holder.rules);
    if (lists.length === 0 || chance(0.1)) return make();
    const list = pick(lists);
    const rule = make === config ? configured : recorded;
    pick([
      () => list.push(rule()),
      () => list.unshift(rule()),
      () => list.splice(int(list.length), 1),
      () => list.reverse(),
      () => list.length && (list[int(list.length)] = rule()),
      () => (next.review = { plainRules: plainRules() }),
      () => next.agents.reverse?.(),
      () => {},
    ])();
    // A sidecar has no judge's settings.
    if (make === sidecar) delete next.review;
    return next;
  };

  const configText = (document) => {
    let text = stringify(document, pick([{}, {}, { collectionStyle: "flow" }, { defaultStringType: "QUOTE_SINGLE" }]));
    if (chance(0.3))
      text = text.replace(/\n/, " # note\n").replace(/\n(?=\S)/g, () => (chance(0.3) ? "\n# more\n" : "\n"));
    if (chance(0.03))
      text = pick(["", "\n", "# none\n", "null\n", "agents: [\n", `${text}\t- x\n`, "- a\n", "a: 1\na: 2\n"]);
    return text;
  };
  const sidecarText = (document) => {
    let text = chance(0.5) ? JSON.stringify(document) : `${JSON.stringify(document, null, 2)}\n`;
    if (chance(0.03)) text = pick([...unread, "", "null", "[]", "{}", "5", '{"version":1}', '{"agents":{}}']);
    return text;
  };

  const place = (sidecars) => {
    const id = agentId();
    const rules = sidecars ? `agents.${id}.rules` : `agents[${int(3)}].permissions.rules`;
    return pick([
      () => ({ path: `${rules}[${int(4)}]`, value: sidecars ? recorded() : configured() }),
      () => ({ path: `${rules}.${int(4)}.decision`, value: decision() }),
      () => ({ path: `${rules}[${int(3)}]` }),
      () => ({ path: rules, value: many(2, sidecars ? recorded : configured) }),
      () => ({ path: rules }),
      () => ({ path: sidecars ? "version" : "storeDir", value: sidecars ? pick([1, 4, 5]) : value(9) }),
      () => ({ path: pick([key(), `a[${int(3)}].b`, "roles.builder", "review.plainRules.enabled"]), value: value(2) }),
      () => ({ path: pick([key(), "roles", "review", "agents", "storeDir"]) }),
    ])();
  };
  const edit = () => {
    const rules = ["agents", int(3), "permissions", "rules"];
    return pick([
      () => ({ kind: "set", path: ["storeDir"], value: value(9) }),
      () => ({ kind: "set", path: ["roles", pick(["builder", "a.b"])], value: agentId() }),
      () => ({ kind: "insert", path: rules, index: int(3), value: configured() }),
      () => ({ kind: "remove", path: chance(0.6) ? [...rules, int(3)] : ["agents", int(3)] }),
      () => ({ kind: "move", path: chance(0.6) ? rules : ["agents"], from: int(3), to: int(3) }),
      () => ({ kind: "set", path: ["agents", int(3), "command"], value: "other" }),
      () => ({ kind: "insert", path: ["agents"], index: int(3), value: { id: agentId(), command: "example" } }),
    ])();
  };
  return { config, sidecar, nudged, configText, sidecarText, place, edit };
}

/** A text with a collection inside itself is no value of the Rust's, which has a test of its own for it. */
function holdsItself(text) {
  try {
    return JSON.stringify(parse(text)) === null;
  } catch (error) {
    return error.message.includes("circular");
  }
}

function* previews({ random }) {
  const choose = chooser(random);
  const made = documents(choose);
  const { pick, chance, many, value, key, int } = choose;
  for (let count = times(260); count > 0; count--) {
    const sidecars = chance(0.35);
    const file = sidecars ? SIDECAR : CONFIG;
    const document = sidecars ? "permissions" : "config";
    const start = sidecars ? made.sidecar() : made.config();
    // Half of the configurations are texts that a person kept, whatever they say.
    const text = sidecars ? made.sidecarText(start) : chance(0.5) ? made.configText(start) : yamlText(choose);
    if (holdsItself(text)) continue;
    const free = () => ({
      path: Array.from({ length: 1 + int(3) }, () => pick([key(), "a", "b", "hosts", "id", `[${int(3)}]`])).join("."),
      ...(chance(0.75) ? { value: value(1) } : {}),
    });
    const change = pick([
      () => ({ patch: [made.place(sidecars), ...many(2, () => made.place(sidecars))] }),
      () => ({ patch: [free(), ...many(2, free)] }),
      () => ({
        text: sidecars
          ? made.sidecarText(made.nudged(start, made.sidecar))
          : made.configText(made.nudged(start, made.config)),
      }),
      () => (sidecars ? { patch: [] } : { edits: [made.edit(), ...many(2, made.edit)] }),
    ])();
    const input = {
      files: chance(0.08) ? {} : { [file]: text },
      steps: [
        call("set", { document, expectedRevision: `<now.${document}>`, validateOnly: true, ...change }, { checks: [] }),
      ],
    };
    yield { input };
  }
}

function* views({ random }) {
  const choose = chooser(random);
  const made = documents(choose);
  for (let count = times(130); count > 0; count--)
    yield {
      input: {
        files: { [CONFIG]: made.configText(made.config()), [SIDECAR]: made.sidecarText(made.sidecar()) },
        steps: Array.from({ length: 1 + choose.int(2) }, () => call("get", { flatSchema: false }, { checks: [] })),
      },
    };
}

function* judged({ random }) {
  const choose = chooser(random);
  const made = documents(choose);
  for (let count = times(150); count > 0; count--) {
    const sidecars = choose.chance(0.5);
    const [file, document, make, text] = sidecars
      ? [SIDECAR, "permissions", made.sidecar, made.sidecarText]
      : [CONFIG, "config", made.config, made.configText];
    const start = make();
    const next = text(made.nudged(start, make));
    yield {
      input: {
        files: choose.chance(0.05) ? {} : { [file]: text(start) },
        steps: [call("set", { document, expectedRevision: `<now.${document}>`, text: next })],
      },
    };
  }
}

const OTHER = { config: "permissions", permissions: "config" };

/** Calls one after the other, with files changed, authority lost and other calls made while a check is asked. */
function* stories({ random }) {
  const choose = chooser(random);
  // What a judged rule saved to a sidecar that is no JSON is told is in the Rust test of its own.
  const made = documents(choose, []);
  const { pick, chance, int, many } = choose;
  for (let count = times(110); count > 0; count--) {
    const provided = chance(0.6);
    let config = made.config();
    let sidecar = made.sidecar();
    const started = { config, sidecar };
    const files = () =>
      pick([
        () => ({ [CONFIG]: made.configText((config = made.nudged(config, made.config))) }),
        () => ({ [SIDECAR]: made.sidecarText((sidecar = made.nudged(sidecar, made.sidecar))) }),
        () => ({ [pick([CONFIG, SIDECAR])]: null }),
      ])();
    const revision = (document) =>
      chance(0.88) ? `<now.${document}>` : pick([`<read.revision>`, `<get.${document}.revision>`, "", "f".repeat(64)]);
    const change = (sidecars) =>
      pick([
        () => ({
          text: sidecars
            ? made.sidecarText((sidecar = made.nudged(sidecar, made.sidecar)))
            : made.configText((config = made.nudged(config, made.config))),
        }),
        () => ({ patch: [made.place(sidecars)] }),
        () => (sidecars ? { patch: [made.place(true), made.place(true)] } : { edits: [made.edit()] }),
      ])();
    // A call that waits for a lock which its own caller holds waits for ever, so what comes in the middle of a
    // write to one document, `held`, writes only the other.
    const during = (held) => {
      if (chance(0.55)) return {};
      const at = pick([
        "authorize:1",
        "authorize:2",
        "authorize:3",
        "authorize:4",
        "authorize:5",
        "judged:1",
        "judged:2",
        "assets",
        "persist",
      ]);
      return {
        on: {
          [at]: pick([
            () => ({ files: files() }),
            () => ({ refuse: "authority was taken back" }),
            () => ({ steps: [call("read", { document: pick(["config", "permissions"]) })] }),
            () => {
              // The first check of all is made before the lock is taken.
              const document = at === "authorize:1" ? pick(["config", "permissions"]) : OTHER[held];
              return {
                steps: [
                  call(
                    "set",
                    { document, expectedRevision: `<now.${document}>`, ...change(document === "permissions") },
                    { checks: [] },
                  ),
                ],
              };
            },
            () =>
              provided ? { provider: { revision: "other", state: pick(["pending", "active"]) } } : { files: files() },
          ])(),
        },
      };
    };
    const rest = (held) => ({
      ...(chance(0.2) ? { checks: pick([["authorize"], ["judged"], []]) } : {}),
      ...during(held),
    });
    const writes = () => {
      const sidecars = chance(0.5);
      const document = sidecars ? "permissions" : "config";
      return call("set", { document, expectedRevision: `<now.${document}>`, ...change(sidecars) }, rest(document));
    };
    const step = () =>
      pick([
        () => call("get", { flatSchema: false }, rest("config")),
        () => call("read", { document: pick(["config", "permissions"]) }),
        () => {
          const sidecars = chance(0.5);
          const document = sidecars ? "permissions" : "config";
          return call(
            "set",
            {
              document,
              expectedRevision: revision(document),
              ...change(sidecars),
              ...(chance(0.2) ? { validateOnly: true } : {}),
            },
            rest(document),
          );
        },
        () =>
          call(
            "saveJudgedRule",
            {
              agentId: chance(0.8) && config.agents.length ? pick(config.agents).id : "nobody",
              match: pick([
                { kind: "read" },
                { kind: "read", scope: "workspace" },
                { kind: "search", scope: "workspace" },
              ]),
              criterion: pick(["Reading the docs.", "Another."]),
              ...(chance(0.5) ? { durationMs: pick([1, 1500, 86_400_000]) } : {}),
            },
            rest("permissions"),
          ),
        () =>
          call(
            "apply",
            {
              expectedRevision: revision("config"),
              expectedGeneration: "00000001-1111-4111-8111-111111111111",
              ...(chance(0.3) ? { validateOnly: true } : {}),
            },
            rest("config"),
          ),
        () => ({ files: files() }),
        () => call("operatorStatus"),
        () => call("announce", { document: pick(["config", "permissions"]) }),
        writes,
        writes,
        writes,
        () => ({ activated: { workflows: [] } }),
      ])();
    const steps = [
      { listen: "app" },
      ...Array.from({ length: 2 + int(5) }, step),
      ...many(1, () => call("get", { flatSchema: false })),
    ];
    const input = {
      files: {
        [CONFIG]: made.configText(started.config),
        ...(chance(0.8) ? { [SIDECAR]: made.sidecarText(started.sidecar) } : {}),
      },
      ...(provided
        ? {
            provider: {
              config: pick([started.config, started.config, made.config(), {}]),
              revision: "",
              ...(chance(0.15) ? { refuses: [{ path: "agents", message: "refused by the engine" }] } : {}),
              ...(chance(0.15) ? { restartRequired: ["storeDir"] } : {}),
            },
          }
        : {}),
      steps: provided ? steps : steps.filter((each) => !each.activated),
    };
    yield { input };
  }
}

export default {
  previews: { run: play, cases: previews },
  views: { run: play, cases: views },
  judged: { run: play, cases: judged },
  stories: { run: play, cases: stories },
};
