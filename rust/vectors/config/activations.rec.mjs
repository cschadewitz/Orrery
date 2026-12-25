// What becomes active of a configuration that is saved, over the engine's real generations.
//
// `studio` holds what the app's configuration editor asks of a daemon. The editor is TypeScript and stays
// so. Here the real one goes through the cases of
// packages/daemon/test/configuration-studio-integration.test.ts, and more, against the TypeScript daemon;
// every call that it makes is noted, and the noted calls are the script. `scripts` are those of
// packages/daemon/test/config-generation.test.ts, and more, written by hand.
import { inspect, isDeepStrictEqual } from "node:util";
import { ConfigurationStudio } from "../../../packages/app/renderer/src/config/configuration-studio.js";
import { CONFIG, open, play } from "./activations.mjs";

const PLAIN = "# retained source comment\nroles: {}\n";
const TWO_AGENTS =
  "agents:\n  - id: a\n    command: test-command\n    roles: [one]\n  - id: b\n    command: test-command\n    roles: [two]\n";
const WORKER = "agents: [{ id: worker, command: synthetic, roles: [reviewer] }]\n";
const config = (text) => ({ [CONFIG]: text });
const set = (path, value) => ({ kind: "set", path, value });
const insert = (path, index, value) => ({ kind: "insert", path, index, value });
const PAUSE = set(["humanInput"], { mode: "pause" });
const PROGRAM = set(["program"], {});
const STORE = set(["storeDir"], "another-store");

function same(actual, expected, what) {
  if (!isDeepStrictEqual(actual, expected)) throw new Error(`${what}: ${inspect(actual)} and not ${inspect(expected)}`);
}

/** The editor over a daemon of its own, with every call that reaches the daemon noted. */
async function editor(given) {
  const daemon = await open(given);
  const steps = [];
  const told = [];
  const ask = async (method, params = {}) => {
    const { answer, step } = await daemon.call(method, params);
    steps.push({ call: [method, daemon.told(params)] });
    told.push(step);
    return answer;
  };
  let epoch = 1;
  const identity = { workspaceId: "workspace", instanceId: "daemon" };
  const target = { ...identity, epoch };
  // Only these ports are used by the editor's class.
  const bridge = {
    daemonConnection: { read: () => ({ identity, epoch }) },
    connection: { read: () => ({ state: "live", methods: ["config.get", "config.set", "config.apply"] }) },
    config: {
      get: (params) => ask("config.get", params),
      set: (params) => ask("config.set", params),
      apply: (params) => ask("config.apply", params),
    },
  };
  const { result: data } = await ask("config.get", { flatSchema: false });
  return {
    studio: new ConfigurationStudio(data, target, bridge, () => {}),
    bridge,
    data,
    ask,
    steps,
    told,
    async byHand(files) {
      await daemon.put(files);
      steps.push({ files });
    },
    /** The daemon is another one from now on. */
    moveTarget() {
      epoch += 1;
      this.studio.freezeTarget();
    },
    /** The port of that name waits until it is let go. */
    hold(port) {
      const original = bridge.config[port];
      let release;
      const held = new Promise((resolve) => (release = resolve));
      bridge.config[port] = async (params) => {
        await held;
        return original(params);
      };
      return release;
    },
    close: daemon.close,
  };
}

/**
 * Each story leaves the editor in the `phase` it says, and by `outcome` when an apply was answered. One that
 * is `silent` asks the daemon nothing after the first read, so there is nothing to compare.
 */
const STORIES = [
  {
    name: "reviews exact comment-preserving bytes, saves pending source, and applies only explicitly",
    phase: "active",
    outcome: "applied",
    async story({ studio }) {
      studio.edit([PAUSE]);
      await studio.validate();
      same(studio.state.phase, "reviewed", "after validate");
      await studio.save();
      same(studio.source.generation.state, "pending", "after save");
      await studio.apply();
      same(studio.source.generation.state, "active", "after apply");
    },
  },
  {
    name: "creates host, agent and role containers from a missing file and reports the required restart",
    files: {},
    phase: "saved",
    outcome: "restart-required",
    async story({ studio }) {
      studio.edit([
        set(["hosts"], []),
        insert(["hosts"], 0, { id: "local", type: "local" }),
        set(["agents"], []),
        insert(["agents"], 0, { id: "worker", host: "local", command: "test-command", roles: ["developer"] }),
        set(["roles"], {}),
        set(["roles", "developer"], "worker"),
      ]);
      await studio.validate();
      await studio.save();
      await studio.apply();
    },
  },
  {
    name: "saves a Gemini CLI agent from the form's own edits, with values out of the review (#1364)",
    files: config("agents: []\nworkspace:\n  provider: local\n  root: .\n"),
    phase: "saved",
    async story({ studio }) {
      studio.edit([insert(["agents"], 0, {})]);
      studio.edit([set(["agents", 0, "id"], "gemini")]);
      studio.edit([set(["agents", 0, "command"], "gemini")]);
      studio.edit([set(["agents", 0, "args"], ["--acp"])]);
      await studio.validate();
      same(studio.review.validation, [], "the review");
      await studio.save();
    },
  },
  {
    name: "binds an agent's variable to a declared secret and refuses a reference to an undeclared one (#1364)",
    files: config(
      "secrets:\n  gem:\n    host: local\n    provider: env\n    name: GEMINI_KEY\nagents:\n  - id: gemini\n    command: gemini\n",
    ),
    phase: "blocked",
    async story({ studio }) {
      studio.edit([set(["agents", 0, "env"], {})]);
      studio.edit([set(["agents", 0, "env", "GEMINI_API_KEY"], { secret: "gem" })]);
      await studio.validate();
      same(studio.review.validation, [], "the declared one");
      studio.edit([set(["agents", 0, "env", "OTHER"], { secret: "missing" })]);
      await studio.validate();
      same(studio.state.errors.length > 0, true, "the undeclared one has errors");
    },
  },
  {
    name: "does not expose an unsupported root removal as an executable form action",
    silent: true,
    phase: "editing",
    async story({ studio }) {
      studio.edit([{ kind: "remove", path: [] }]);
      await studio.validate();
      same(studio.dirty, false, "whether there is a draft");
    },
  },
  {
    name: "retains edits made after an explicit discard-and-read began",
    phase: "editing",
    async story({ studio, hold }) {
      studio.edit([PAUSE]);
      const release = hold("get");
      const reading = studio.readCurrent(true);
      studio.edit([PROGRAM]);
      release();
      await reading;
      same([studio.state.edits.length, studio.frozen], [2, true], "the edits");
    },
  },
  {
    name: "reconciles independent form edits onto current comments and requires a fresh review",
    phase: "editing",
    async story({ studio, byHand }) {
      studio.edit([PAUSE]);
      await byHand(config("# external\nroles: {}\n"));
      await studio.validate();
      same(studio.frozen, true, "whether it is frozen");
      await studio.readCurrent();
      same([studio.frozen, studio.dirty], [false, true], "after the read");
      await studio.save();
      await studio.readCurrent(true);
      same([studio.frozen, studio.dirty], [false, false], "after the discard");
    },
  },
  {
    name: "retains a newer edit when an earlier reviewed save lands",
    phase: "blocked",
    async story({ studio, hold }) {
      studio.edit([PAUSE]);
      await studio.validate();
      const release = hold("set");
      const saving = studio.save();
      studio.edit([PROGRAM]);
      release();
      await saving;
      same([studio.state.edits.length, studio.frozen], [2, true], "the edits");
    },
  },
  {
    name: "stops a second RPC and retains the original target when target changes during lowering",
    phase: "blocked",
    async story(f) {
      f.studio.edit([PAUSE]);
      const original = f.bridge.config.set;
      f.bridge.config.set = async (params) => {
        const answer = await original(params);
        f.moveTarget();
        return answer;
      };
      await f.studio.validate();
      await f.studio.save();
    },
  },
  {
    name: "allows the existing target boundary to replace a clean editor without a discard prompt",
    silent: true,
    phase: "blocked",
    async story(f) {
      f.moveTarget();
      await f.studio.validate();
      same([f.studio.frozen, f.studio.retained], [true, false], "the editor");
    },
  },
  {
    name: "rejects a false activation receipt before changing shared generation status",
    phase: "blocked",
    async story({ studio, bridge }) {
      studio.edit([PAUSE]);
      await studio.validate();
      await studio.save();
      const pending = structuredClone(studio.source.generation);
      bridge.config.apply = async () => ({
        ok: true,
        result: {
          outcome: "applied",
          status: { ...pending, state: "active", activeRevision: "wrong-revision" },
          validation: { errors: [] },
        },
      });
      await studio.apply();
      same(studio.source.generation, pending, "the status");
    },
  },
  {
    name: "keeps restart-required apply honest and requires a fresh read before another attempt",
    phase: "saved",
    outcome: "restart-required",
    async story({ studio, steps }) {
      studio.edit([STORE]);
      await studio.validate();
      await studio.save();
      await studio.apply();
      const asked = steps.length;
      await studio.apply();
      same(steps.length, asked, "the calls after a second apply");
    },
  },
  {
    name: "rejects a non-active receipt for an unrelated saved revision",
    phase: "blocked",
    async story({ studio, bridge }) {
      studio.edit([STORE]);
      await studio.validate();
      await studio.save();
      const saved = structuredClone(studio.source.generation);
      bridge.config.apply = async () => ({
        ok: true,
        result: {
          outcome: "restart-required",
          status: { ...saved, savedRevision: "unrelated" },
          validation: { errors: [] },
        },
      });
      await studio.apply();
      same(studio.source.generation, saved, "the status");
    },
  },
  {
    name: "freezes an unacknowledged write even when the reviewed bytes reached disk",
    phase: "editing",
    async story({ studio, bridge }) {
      studio.edit([PAUSE]);
      await studio.validate();
      const original = bridge.config.set;
      bridge.config.set = async (params) => {
        await original(params);
        throw new Error("Lost response");
      };
      await studio.save();
      same([studio.state.phase, studio.frozen, studio.dirty], ["blocked", true, true], "after the save");
      await studio.validate();
      await studio.save();
      await studio.readCurrent();
      same(studio.dirty, true, "whether there is a draft after a read");
      await studio.readCurrent(true);
      same([studio.dirty, studio.source.generation.state], [false, "pending"], "after the discard");
    },
  },
  {
    name: "freezes a CONFIG_STALE refusal from the second, exact-byte validation",
    phase: "blocked",
    async story({ studio, bridge, byHand }) {
      studio.edit([PAUSE]);
      const original = bridge.config.set;
      let count = 0;
      bridge.config.set = async (params) => {
        // The TypeScript's test makes the refusal up. Here the daemon has a reason for it.
        if (++count === 2) await byHand(config("# external\nroles: {}\n"));
        return original(params);
      };
      await studio.validate();
      same([count, studio.frozen, studio.review], [2, true, undefined], "after validate");
      studio.edit([PROGRAM]);
      same(studio.state.edits.length, 1, "the edits");
      await studio.save();
      same(count, 2, "the calls after a save");
    },
  },
  {
    name: "invalidates raw review on newer text and does not remain busy after target replacement",
    phase: "blocked",
    async story(f) {
      const { studio } = f;
      studio.switchMode("raw");
      studio.editRaw("# raw first\nroles: {}\n");
      await studio.validate();
      same(studio.state.phase, "reviewed", "after validate");
      studio.editRaw("# raw newer\nroles: {}\n");
      await studio.save(true);
      const release = f.hold("set");
      const validating = studio.validate();
      f.moveTarget();
      same(studio.busy, false, "whether it is busy");
      release();
      await validating;
    },
  },
  {
    name: "denies Apply when an observed active generation changes after Save",
    phase: "saved",
    async story({ studio, ask, steps }) {
      studio.edit([PAUSE]);
      await studio.validate();
      await studio.save();
      const { result } = await ask("config.get", { flatSchema: false });
      const asked = steps.length;
      studio.observe(
        { ...result, generation: { ...result.generation, activeGeneration: "external-generation" } },
        studio.target,
      );
      await studio.apply();
      same(steps.length, asked, "the calls after apply");
    },
  },
  {
    name: "keeps raw replacement explicit and requires the exact permission-policy confirmation",
    phase: "saved",
    async story({ studio, steps }) {
      studio.edit([PAUSE]);
      same([studio.switchMode("raw"), studio.switchMode("raw", true)], [false, true], "the mode");
      studio.editRaw(
        "# private policy\nagents:\n  - id: local\n    command: test-command\n    permissions:\n      default: deny\n      rules: []\n",
      );
      await studio.validate();
      const asked = steps.length;
      await studio.save();
      same([studio.policyChange(), steps.length], [true, asked], "the save without a confirmation");
      await studio.save(true);
    },
  },
  {
    // The TypeScript's case stops at the edits. The validation shows what the daemon makes of them.
    name: "moves transient row identity with rows and nested collections, independently of domain IDs",
    files: config(TWO_AGENTS),
    phase: "saved",
    outcome: "restart-required",
    async story({ studio }) {
      const rows = [studio.rowKey(["agents"], 0), studio.rowKey(["agents"], 1)];
      studio.edit([set(["agents", 0, "id"], "changed"), { kind: "move", path: ["agents"], from: 0, to: 1 }]);
      same([studio.rowKey(["agents"], 1), studio.rowKey(["agents"], 0)], rows, "the rows");
      await studio.validate();
      await studio.save();
      await studio.apply();
    },
  },
  {
    name: "keeps authority refusals unavailable",
    silent: true,
    phase: "editing",
    async story({ studio, bridge }) {
      bridge.connection.read = () => ({ state: "live", methods: ["config.get"] });
      studio.edit([set(["roles"], {})]);
      await studio.validate();
      same(studio.dirty, false, "whether there is a draft");
    },
  },
  {
    name: "keeps missing metadata unavailable while preserving raw access",
    phase: "saved",
    async story(f) {
      const { formSchema: _, ...legacy } = f.data;
      f.studio = new ConfigurationStudio(legacy, f.studio.target, f.bridge, () => {});
      same([f.studio.shape, f.studio.switchMode("raw")], [undefined, true], "the raw editor");
      f.studio.editRaw("# raw remains explicit\nroles: {}\n");
      await f.studio.validate();
      await f.studio.save();
    },
  },
  {
    // The TypeScript's case gives the editor's functions errors of its own. These are the daemon's.
    name: "does not drop validation failures hidden by metadata",
    files: config("agents:\n  - id: a\n    command: test-command\n    env: {TOKEN: private}\n"),
    phase: "blocked",
    async story({ studio }) {
      studio.switchMode("raw");
      studio.editRaw(
        "agents:\n  - id: a\n    command: [private]\n    env: {TOKEN: {hidden: private}}\nunknown: {private: 1}\nroles: [private]\n",
      );
      await studio.validate();
      same(studio.state.errors.length, 3, "the errors");
      same(JSON.stringify(studio.state).includes("private"), false, "whether they say what is private");
    },
  },

  // What the TypeScript's test does not have.
  {
    name: "save and apply as one act",
    files: config(`${WORKER}roles: {}\n`),
    started: true,
    phase: "active",
    outcome: "applied",
    async story({ studio }) {
      studio.edit([set(["roles", "reviewer"], "worker")]);
      await studio.validate();
      await studio.saveAndApply();
    },
  },
  {
    name: "save and apply of what needs a restart",
    phase: "saved",
    outcome: "restart-required",
    async story({ studio }) {
      studio.edit([STORE, PROGRAM]);
      await studio.validate();
      await studio.saveAndApply();
    },
  },
  {
    name: "an apply that was not answered is asked again after a read",
    phase: "editing",
    async story({ studio, bridge }) {
      studio.edit([PAUSE]);
      await studio.validate();
      const original = bridge.config.apply;
      bridge.config.apply = async () => {
        throw new Error("Lost request");
      };
      await studio.saveAndApply();
      same([studio.state.phase, studio.frozen], ["blocked", true], "after the lost request");
      bridge.config.apply = original;
      await studio.readCurrent(true);
      same(studio.savedNotActive, true, "whether the save waits");
      await studio.apply();
      same(studio.source.generation.state, "active", "after the second request");
    },
  },
  {
    name: "an apply whose answer was lost is found active by a read",
    phase: "editing",
    async story({ studio, bridge }) {
      studio.edit([PAUSE]);
      await studio.validate();
      const original = bridge.config.apply;
      bridge.config.apply = async (params) => {
        await original(params);
        throw new Error("Lost response");
      };
      await studio.saveAndApply();
      await studio.readCurrent(true);
      same([studio.applyPending, studio.source.generation.state], [false, "active"], "after the read");
    },
  },
  {
    name: "the file is changed by hand between the review and the save",
    phase: "blocked",
    async story({ studio, byHand }) {
      studio.edit([PAUSE]);
      await studio.validate();
      await byHand(config("# external\nroles: {}\n"));
      await studio.save();
      same(studio.frozen, true, "whether it is frozen");
    },
  },
  {
    name: "the file is changed by hand between the save and the apply",
    phase: "blocked",
    async story({ studio, byHand }) {
      studio.edit([PAUSE]);
      await studio.validate();
      await studio.save();
      await byHand(config("# external\nroles: {}\n"));
      await studio.apply();
      same(studio.frozen, true, "whether it is frozen");
    },
  },
  {
    name: "another window applies first",
    phase: "blocked",
    async story({ studio, ask }) {
      studio.edit([PAUSE]);
      await studio.validate();
      await studio.save();
      const { revision } = studio.source.config;
      const { activeGeneration } = studio.source.generation;
      await ask("config.apply", { expectedRevision: revision, expectedGeneration: activeGeneration });
      await studio.apply();
      same(studio.frozen, true, "whether it is frozen");
    },
  },
  {
    name: "edits that were reconciled are reviewed, saved and applied",
    files: config(`${WORKER}roles: {}\n`),
    started: true,
    phase: "active",
    outcome: "applied",
    async story({ studio, byHand }) {
      studio.edit([PAUSE]);
      await byHand(config(`# external\n${WORKER}roles: {reviewer: worker} # kept\n`));
      await studio.validate();
      await studio.readCurrent();
      await studio.validate();
      await studio.save();
      await studio.apply();
    },
  },
  {
    name: "raw text that is not YAML, and then a document that is",
    files: config(`${WORKER}roles: {}\n`),
    started: true,
    phase: "active",
    outcome: "applied",
    async story({ studio }) {
      studio.switchMode("raw");
      studio.editRaw("roles: {reviewer: [worker\n");
      await studio.validate();
      same(studio.state.phase, "blocked", "after the first");
      studio.editRaw("- a list\n");
      await studio.validate();
      same(studio.state.phase, "blocked", "after the second");
      studio.editRaw(`${WORKER}roles: {reviewer: worker}\r\n# and Windows line ends\r\n`);
      await studio.validate();
      await studio.saveAndApply();
    },
  },
  {
    name: "text of every kind goes through the review unchanged",
    files: config("# schöne Grüße 👋\ntemplates:\n  - 'vorlagen/grün/*.md' # 🙂\n"),
    phase: "active",
    outcome: "applied",
    async story({ studio }) {
      studio.edit([
        set(["templates", 0], "模板/*.md"),
        insert(["templates"], 1, `${"é ".repeat(60)}/*.md`),
        insert(["templates"], 2, "one\ntwo\n  three*\n"),
        insert(["templates"], 3, `"it's" # no comment: *\t`),
      ]);
      await studio.validate();
      await studio.save();
      await studio.apply();
    },
  },
  {
    name: "a file that goes back to what is active",
    files: config(`${WORKER}roles: {}\n`),
    started: true,
    phase: "active",
    outcome: "unchanged",
    async story({ studio, byHand }) {
      await byHand(config(`${WORKER}roles: { reviewer: worker }\n`));
      await studio.readCurrent();
      studio.switchMode("raw");
      studio.editRaw(`${WORKER}roles: {}\n`);
      await studio.validate();
      await studio.saveAndApply();
    },
  },
  {
    name: "an edit that says what is there already, and edits that come to nothing",
    files: config(`${WORKER}roles: {}\n`),
    started: true,
    phase: "blocked",
    async story({ studio }) {
      studio.edit([set(["roles", "reviewer"], "worker"), { kind: "remove", path: ["roles", "reviewer"] }]);
      await studio.validate();
      studio.discard();
      studio.edit([set(["roles"], {})]);
      await studio.validate();
    },
  },
];

async function* told() {
  for (const { name, files = config(PLAIN), started = false, silent = false, phase, outcome, story } of STORIES) {
    const f = await editor({ files, started });
    try {
      await story(f);
      same(f.studio.state.phase, phase, `${name}: the phase`);
      if (outcome) same(f.studio.state.applyOutcome, outcome, `${name}: the outcome`);
      same(f.steps.length === 1, silent, `${name}: whether it asks nothing`);
      if (silent) continue;
      const input = { files, started, steps: f.steps };
      // The calls alone, without the editor, are answered as it was answered.
      same(await play(input), f.told, `${name}: the answers`);
      yield { name, input };
    } catch (error) {
      throw new Error(`${name}: ${error.message}`, { cause: error });
    } finally {
      await f.close();
    }
  }
}

const get = { call: ["config.get", { flatSchema: false }] };
const save = (text, rest) => ({
  call: ["config.set", { document: "config", expectedRevision: "<saved>", text, ...rest }],
});
const apply = (rest) => ({
  call: ["config.apply", { expectedRevision: "<saved>", expectedGeneration: "<active>", ...rest }],
});
const check = apply({ validateOnly: true });
const byHand = (text) => ({ files: config(text) });

const FLOW = (version, name = "Tiny") => `id: tiny
name: ${name}
version: "${version}"
start: start
nodes:
  start: { type: start }
  ask: { type: agent, agent: { role: reviewer }, template: known }
  done: { type: end }
edges:
  - { from: start, to: ask }
  - { from: ask, to: done }
`;
const ASSETS = {
  "workflows/tiny.yaml": FLOW(1),
  "templates/known.md": "---\nid: known\nname: Known\nversion: '1'\n---\nLook at {{ workItem.title }}.\n",
};

const SCRIPTS = [
  {
    name: "saving is pending, validating does not activate, and apply publishes a distinct activation",
    input: {
      files: {},
      steps: [get, save("# saved\nroles: {}\n"), check, get, apply(), get, check, apply()],
    },
  },
  {
    name: "an empty YAML document is applied as the schema's defaults",
    input: { files: {}, steps: [save("# only a comment\n"), apply(), get, save(""), apply(), get] },
  },
  {
    name: "a stale revision, a stale generation, and both",
    input: {
      files: {},
      steps: [
        save("roles: {}"),
        save("program: {}", { expectedRevision: "" }),
        apply({ expectedRevision: "" }),
        apply({ expectedGeneration: "old" }),
        apply({ expectedRevision: "old", expectedGeneration: "old" }),
        apply({ expectedRevision: "", validateOnly: true }),
        apply({ expectedGeneration: "old", validateOnly: true }),
        apply(),
        apply({ expectedGeneration: "<generation 1>" }),
        apply({ expectedGeneration: "<generation 1>", validateOnly: true }),
        get,
      ],
    },
  },
  {
    name: "an edit by hand is seen by a read, and one that needs a restart or is not valid is not applied",
    input: {
      files: {},
      steps: [
        byHand("storeDir: another"),
        get,
        apply(),
        check,
        byHand("secret: [invalid yaml"),
        get,
        apply(),
        check,
        byHand("agents: 5\nroles: { reviewer: [] }\nversion: nine\n"),
        get,
        apply(),
        byHand("- a\n- list\n"),
        get,
        apply(),
        { files: { [CONFIG]: null } },
        get,
        apply(),
      ],
    },
  },
  {
    name: "everything but what can be reloaded needs a restart, and so does what is not known",
    input: {
      files: {},
      steps: [
        byHand("humanInput: { mode: pause }\nstoreDir: other\nhosts: []\nagents: [{ id: a, command: b }]\n"),
        get,
        apply(),
        byHand("roles: { a: b }\nnot a field: 1\nprogram: { workflow: x, extra: { deep: 1 } }\n"),
        get,
        apply(),
        check,
        byHand("plugins: [./plugin.mjs]\n"),
        get,
        apply(),
        // A role whose agent is not there is refused before it is saved.
        save("roles: { a: b }\n"),
        byHand("roles: { a: b }\n"),
        get,
        apply(),
        save("program: { workflow: later }\n"),
        apply(),
        apply(),
        get,
      ],
    },
  },
  {
    name: "workflows and templates are loaded when they are applied",
    input: {
      files: { ...ASSETS, [CONFIG]: WORKER },
      started: true,
      steps: [
        get,
        apply(),
        // The file is the same, and the workflow in the folder is not.
        { files: { "workflows/tiny.yaml": FLOW(2, "Renamed") } },
        get,
        check,
        apply(),
        apply(),
        // The version that was active before has other content now.
        { files: { "workflows/tiny.yaml": FLOW(2, "Changed without a new version") } },
        apply(),
        { files: { "workflows/tiny.yaml": FLOW(1, "Changed back, and yet another") } },
        apply(),
        { files: { "templates/known.md": ASSETS["templates/known.md"].replace("Look at", "Read") } },
        apply(),
        { files: { "workflows/tiny.yaml": null } },
        apply(),
        apply(),
        get,
      ],
    },
  },
  {
    name: "a workflow that cannot be run is not applied, and says no more than where",
    input: {
      files: { ...ASSETS, [CONFIG]: WORKER },
      started: true,
      steps: [
        { files: { "templates/known.md": null } },
        apply(),
        { files: { "templates/known.md": "---\nid: known\n---\n{{#if private}}" } },
        apply(),
        { files: { ...ASSETS, "workflows/tiny.yaml": FLOW(3).replace("reviewer", "nobody") } },
        apply(),
        { files: { "workflows/tiny.yaml": "id: tiny\nprivate: [" } },
        apply(),
        { files: { "workflows/tiny.yaml": FLOW(3).replace("to: done", "to: private") } },
        apply(),
        { files: { "workflows/tiny.yaml": FLOW(3), "workflows/again.yaml": FLOW(4) } },
        apply(),
        { files: { "workflows/again.yaml": null } },
        check,
        apply(),
      ],
    },
  },
  {
    name: "patterns that find nothing, a folder, or a file of another kind",
    input: {
      files: { ...ASSETS, [CONFIG]: WORKER, "notes.txt": "private" },
      started: true,
      steps: ["''", "nowhere/*.md", "templates", "notes.txt", "../*.md", "./templates/known.md"].flatMap((pattern) => [
        save(`${WORKER}workflows: []\ntemplates: [${pattern}]\n`),
        check,
      ]),
    },
  },
  {
    name: "the program's workflows are there",
    input: {
      files: { ...ASSETS, [CONFIG]: WORKER },
      started: true,
      steps: [
        save(`${WORKER}program: { workflow: missing }\n`),
        apply(),
        save(`${WORKER}program: { workflow: tiny, itemWorkflow: missing }\n`),
        apply(),
        save(`${WORKER}program: { workflow: tiny, itemWorkflow: tiny }\n`),
        check,
        apply(),
        save(`${WORKER}program: { workflow: tiny, itemWorkflow: tiny }\nworkflows: []\n`),
        apply(),
        save(`${WORKER}workflows: []\n`),
        apply(),
        get,
      ],
    },
  },
  {
    name: "a generation is of what was applied, and not of what was saved between",
    input: {
      files: config(WORKER),
      started: true,
      steps: [
        save(`${WORKER}roles: { a: worker }\n`),
        save(`${WORKER}roles: { b: worker }\n`),
        apply(),
        save(`${WORKER}roles: { a: worker }\n`),
        get,
        apply(),
        save(WORKER),
        apply(),
        get,
      ],
    },
  },
  {
    name: "params that say too much, too little, or nothing",
    input: {
      files: {},
      steps: [
        { call: ["config.apply", {}] },
        apply({ more: true }),
        apply({ validateOnly: "yes" }),
        apply({ expectedGeneration: "" }),
        apply({ expectedGeneration: null }),
        // There is no file, and that is what is active.
        apply(),
      ],
    },
  },
];

export default { studio: { run: play, cases: told }, scripts: { run: play, cases: SCRIPTS } };
