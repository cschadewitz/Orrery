// The coordinator's one-off workflows (#2445): which shell commands an agent runs without asking, and what a
// proposed graph's card shows and what its approval then starts, over made-up agents, templates, published
// workflows and what changed of them in between.
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { AgentSpecSchema, TemplateRegistry, WorkflowDefinitionSchema, WorkflowRegistry } from "@orrery/core";
import {
  CoordinatorOneOff,
  oneOffShell,
  OneOffStartRefused,
} from "../../../packages/daemon/src/coordinator/one-off.js";

const chances = (random) => ({
  chance: (of) => random() < of,
  one: (list) => list[Math.floor(random() * list.length)],
  some: (list, of) => list.filter(() => random() < of),
});

/* ---- the shell ---- */

const PATTERNS = [
  ...[
    ".*",
    "",
    "^",
    "probe",
    "-",
    "^[a-zA-Z]",
    "^npm ",
    "^git (status|diff)$",
    "zq7|Xw9",
    "^zq7",
    "two$",
    "\\borrery\\b",
  ],
  ...[
    "(",
    "[z-a]",
    "^(?!rm)",
    "(?<=orrery) probe",
    "^\\S+ .*",
    "^.{1,21}$",
    "(?<a>o)rrery.*\\k<a>",
    "\\p{L}",
    "ORRERY",
  ],
];
const COMMANDS = ["npm *", "git push", "rm"];

function rule({ chance, one }, commands) {
  const match = {};
  if (chance(0.5)) match.kind = one(["execute", "execute", "other", "other", "read", "edit"]);
  if (chance(0.5)) match.titlePattern = one(PATTERNS);
  if (chance(0.12)) match.scope = one(["workspace", "outside-workspace"]);
  if (chance(0.1)) match.path = one(["src", ""]);
  if (chance(0.05)) match.pathPrefix = "src/";
  if (chance(0.06)) return { match: chance(0.5) ? match : {}, judge: { criterion: "It only reads." } };
  // A policy with a rule for a command may allow no other command.
  if (commands && match.kind === "execute" && chance(0.6)) match.command = one(COMMANDS);
  const allows = !commands || (match.kind !== undefined && match.kind !== "execute");
  return { match, decision: one(allows ? ["allow", "allow", "ask", "deny"] : ["ask", "deny"]) };
}

function permissions(given) {
  const { chance, one } = given;
  const commands = chance(0.15);
  return {
    ...(chance(0.6) && { default: one(commands ? ["ask", "deny"] : ["ask", "ask", "allow", "deny"]) }),
    ...(chance(0.9) && { rules: Array.from({ length: one([0, 1, 1, 2, 3, 5]) }, () => rule(given, commands)) }),
  };
}

const spec = (raw) => AgentSpecSchema.parse({ command: "agent", ...raw });

/* ---- the card ---- */

const AGENTS = ["claude", "codex", "remote"];
const ROLES = ["implementer", "reviewer"];
const TEMPLATES = ["review", "tone", "deep/one", "deep/two"];
const PUBLISHED = ["alone", "asks", "calls", "round", "fan", "extra"];

function agents(given) {
  const { chance, one, some } = given;
  return AGENTS.filter((id) => id === "claude" || chance(0.8)).map((id) => ({
    id,
    roles: id === "claude" ? ROLES : some(ROLES, 0.3),
    ...(chance(0.4) && { defaultModel: one(["model-a", "model-b", ""]) }),
    ...(id === "remote" && {
      type: "orrery-daemon",
      workflow: "far",
      ...one([{ profile: "far" }, { pool: "many" }]),
    }),
    ...(id === "codex" && chance(0.7) && { driver: "codex-app-server" }),
    ...(id === "claude" && chance(0.7) && { driver: "claude-agent-sdk" }),
    ...(id !== "remote" && chance(0.6) && { permissions: permissions(given) }),
  }));
}

function body({ one, some }) {
  const includes = some([...TEMPLATES, "gone"], 0.35).map((id) => `{{> ${id} }}`);
  return [one(["Be brief.", "Review it.\r\n\r\nWell.", "Ünïcode \u{1f600}", "{{ vars.area }}"]), ...includes].join(
    "\n",
  );
}
const templates = (given) => TEMPLATES.filter(() => given.chance(0.93)).map((id) => [id, body(given)]);

/** A graph that runs `steps` one after the other. */
function line(steps) {
  const ids = ["start", ...Object.keys(steps), "end"];
  return {
    start: "start",
    nodes: { start: { type: "start" }, ...steps, end: { type: "end" } },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
  };
}

const who = ({ chance, one }) =>
  chance(0.4) ? { role: one(ROLES) } : chance(0.96) ? (chance(0.7) ? "claude" : one(AGENTS)) : "nobody";
const said = (given) =>
  given.chance(0.5)
    ? { template: given.one(TEMPLATES) }
    : { prompt: given.one(["Do it.", "Go on with {{ vars.area }}."]) };

function step(given, depth, own) {
  const { chance, one } = given;
  const options = ["yes", "no"];
  const kinds = {
    agent: () => ({ type: "agent", agent: who(given), ...said(given) }),
    asked: () => ({ type: "decision", options, source: { kind: "agent", agent: who(given), ...said(given) } }),
    human: () => ({ type: "decision", options, source: { kind: "human", question: "Which?" } }),
    gate: () => ({
      ...{ type: "gate", question: "Go on?", options },
      ...(chance(0.4) && { autoApproveWhen: "vars.quick", ...(chance(0.6) && { autoOption: "yes" }) }),
    }),
    published: () => ({ type: "subworkflow", workflow: chance(0.97) ? one(PUBLISHED) : "gone" }),
    loop: () => ({ type: "loop", mode: "until", condition: "true", maxIterations: 2, body: inside(given, depth, own) }),
    parallel: () => ({ type: "parallel", branches: { b: inside(given, depth, own), 1: inside(given, depth, own) } }),
    set: () => ({ type: "set", vars: { quick: true } }),
    ...(own || {
      command: () => ({ type: "agent", agent: "codex", command: { run: ["ls"] } }),
      plugin: () => ({ type: "custom:deploy", target: "x" }),
    }),
  };
  const names = Object.keys(kinds).filter((name) => depth < 2 || (name !== "loop" && name !== "parallel"));
  return kinds[one(["agent", "agent", "published", ...names])]();
}
const steps = (given, depth, own, most) =>
  line(
    Object.fromEntries(
      Array.from({ length: 1 + Math.floor(given.one([0, 1, 1, 2]) * most) }, (_, i) => [
        `s${i}`,
        step(given, depth, own),
      ]),
    ),
  );
const inside = (given, depth, own) =>
  given.chance(0.4) ? { workflow: given.one(PUBLISHED) } : { graph: steps(given, depth + 1, own, 0.5) };

const workflows = (given) =>
  PUBLISHED.filter(() => given.chance(0.97)).map((id) => ({
    ...{ id, name: `The ${id}`, version: given.one(["1", "2", "v3"]) },
    ...(given.chance(0.7) ? line({ go: step(given, 1) }) : steps(given, 1, undefined, 1)),
  }));

/** What of `before` is another at the start: one thing, or nothing. */
function changes(given, before) {
  const { agents: who, templates: texts, workflows: runs } = structuredClone(before);
  const { one } = given;
  const kinds = {
    none: () => ({}),
    generation: () => ({ id: "generation-2" }),
    agents: () => ({ agents: agents(given) }),
    agent: () => {
      one(who).defaultModel = "model-c";
      return { agents: who };
    },
    templates: () => ({ templates: texts.map(([id, text], i) => [id, i % 2 ? text : "Be long."]) }),
    workflow: () => ({ workflows: runs.map((run, i) => (i % 3 ? run : { ...run, version: "9" })) }),
    workflows: () => ({ workflows: workflows(given) }),
  };
  return kinds[one(["none", "none", ...Object.keys(kinds)])]();
}

function generation({ id, ...given }) {
  const agents = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" }));
  for (const agent of given.agents) agents.addAgent(spec(agent));
  const templates = new TemplateRegistry();
  for (const [name, text] of given.templates) templates.registerSource(`---\nid: ${name}\n---\n${text}`);
  const workflows = new WorkflowRegistry();
  for (const raw of given.workflows) workflows.register(WorkflowDefinitionSchema.parse(raw));
  return { snapshot: { id }, agents, templates, workflows };
}

const APPROVER = { principalId: "laptop", credentialId: "cred_1" };
const VIA = { coordinator: "thr_01J00000000000000000000000", action: "act_1" };
const STARTS = {
  starts: () => ({ state: "started", runId: "run_one", operationId: "op_one" }),
  refuses: () => ({ state: "refused", code: "RUN_LIMIT", message: "too many runs" }),
  breaks: () => {
    throw new Error("the disk is full");
  },
  lapses: () => {
    throw new OneOffStartRefused("lapsed", "the approval lapsed before the run was started");
  },
};

/** How many times a question is answered yes before it is answered no. */
const times = (left) => () => left-- > 0;

async function card({ before, after, args, maxTurns, start, due, mayRun }) {
  let live = generation(before);
  let given;
  const oneOff = new CoordinatorOneOff({
    material: () => live,
    context: () => ({}),
    permissionFiles: [],
    ...(start && {
      start: async ({ check, ...input }) => {
        given = input;
        check();
        return STARTS[start]();
      },
    }),
    holds: () => true,
  });
  const proposed = await oneOff.propose(args, maxTurns);
  if (!proposed.ok) return proposed;
  live = generation({ ...before, ...after });
  const answer = await oneOff.start(APPROVER, proposed.args, VIA, times(due), times(mayRun));
  return { checked: proposed.args.checked, answer, given: given ?? null };
}

export default {
  shell: {
    run: (agent) => oneOffShell(spec(agent), []),
    *cases({ random }) {
      const given = chances(random);
      const DRIVERS = ["claude-agent-sdk", "claude-agent-sdk", "claude-agent-sdk", undefined, "codex-app-server"];
      yield { input: { id: "a", type: "orrery-daemon", workflow: "far", profile: "far" } };
      for (const driver of new Set(DRIVERS)) {
        yield { input: { id: "a", driver } };
        yield { input: { id: "a", driver, permissions: { default: "allow" } } };
      }
      for (const titlePattern of PATTERNS)
        for (const kind of ["execute", undefined])
          yield {
            input: {
              ...{ id: "a", driver: "claude-agent-sdk" },
              permissions: { rules: [{ match: { kind, titlePattern }, decision: "allow" }] },
            },
          };
      for (let i = 0; i < 500; i++)
        yield { input: { id: "a", driver: given.one(DRIVERS), permissions: permissions(given) } };
    },
  },
  card: {
    run: card,
    *cases({ random }) {
      const given = chances(random);
      const { chance, one } = given;
      for (let i = 0; i < 200; i++) {
        const before = {
          id: "generation-1",
          agents: agents(given),
          templates: templates(given),
          workflows: workflows(given),
        };
        const args = { task: "Tidy up", graph: steps(given, 0, {}, 1.6) };
        if (chance(0.3)) args.inputs = { area: "app" };
        if (chance(0.3)) args.maxTurns = one([1, 50, 1000, 1001, 0]);
        yield {
          input: {
            ...{ before, after: changes(given, before), args },
            ...(chance(0.4) && { maxTurns: one([5, 300]) }),
            ...(chance(0.97) && { start: chance(0.7) ? "starts" : one(Object.keys(STARTS)) }),
            ...{ due: one([9, 9, 9, 9, 9, 9, 0, 1]), mayRun: one([9, 9, 9, 9, 9, 9, 9, 0, 1, 2]) },
          },
        };
      }
    },
  },
};
