/**
 * The memory benchmark's definition files (#1388): tasks, agents and configurations are data, so
 * adding one is a file and never a harness change.
 *
 * A definition directory may hold any of
 *
 *   agents/<id>.json           how one agent is launched, its model, its versions, its memory switches
 *   configurations/<id>.json   a named workflow plus which agent fills each of its roles
 *   workflows/*.yaml           the workflows configurations name (Orrery loads the one a run uses)
 *   templates/**               their prompt templates (Orrery loads them)
 *   tasks/<id>/task.json       an ordered list of requests on one fixture repository, or several
 *
 * A task names its repository as `"fixture": "<dir>"`, or several as `"workspaces": { "<name>":
 * { "fixture": "<dir>" } }`; a request then says which one it is made in (`workspace`, the first
 * by default) and who makes it (`as`, by default `owner`, the person the daemon belongs to; any
 * other name is a second person with a credential of their own). `canaries` and a request's
 * `forbidden` are the leak detector's (leaks.js), and `replay` is a list of corrections the
 * person sends at the gate whatever the work looks like: a review that already happened, played
 * back. `remember` is what the person tells Orrery's memory themselves as they make the request,
 * the way `orrery memory add` does (#1397): a list of `{ kind, text, owner?, place? }`, said only
 * where a person would, and only by the owner, whose memory it is. An arm that has no Orrery
 * memory never sends it; the request's body says the same in the person's words. A loaded task
 * always has `workspaces`, and every request its `workspace`, `as`, `forbidden`, `replay` and
 * `remember`.
 *
 * The benchmark's own directory is the first; `--definitions <dir>` adds more. An id defined
 * twice is an error rather than an override, so a report's ids always mean one thing.
 *
 * Strings in an agent definition may use `{node}` (the Node running the harness), `{benchmark}`
 * (this directory), `{agents}` (the directory install-agents.js installed the agents' packages
 * in), `{home}` (the agent's home for the run), `{gatewayUrl}`, `{gatewayToken}` and `{model}`.
 * A version is `{ "command": [...] }` (its trimmed stdout), `{ "packageJson": "<path>" }` (its
 * `version`, or the field named by `field`) or `{ "value": "..." }` for an agent that has no
 * such part; with `expect`, a run does not start when its agent is any other version or the
 * probe cannot say which version it is.
 *
 * `memory.off` and `memory.on` say how the agent's own memory is switched for the arms that need
 * it either way: a `summary` in words, the `env` that does it, and for `on` the `features` that
 * are then on and where under the agent's home its memory keeps its `files` (directories, with
 * `*` for any one path segment). `memory.orrery` is optional and says what else the agent's
 * Orrery settings need for Orrery's memory tools to reach it in the Orrery arms (#1400): a
 * `summary` and `agent`, settings from `ORRERY_AGENT_SETTINGS` only.
 *
 * An agent that is installed from npm lists what to install as `packages`, each pinned to one
 * version. An environment value is a string or `{ "json": ... }`, which is passed as the JSON
 * text of that value: some agents take their whole configuration that way. `permissions` is
 * handed to Orrery as the agent's own (`{ "default": "allow" }` for an agent that is trusted with
 * the run's throwaway workspace).
 */
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { checkProblems } from "./checks.js";
import { canaryProblems } from "./leaks.js";
import { run, sameAccount } from "./side.js";

export const BENCHMARK_DIR = dirname(fileURLToPath(import.meta.url));
export const TASK_SCHEMA_VERSION = 1;
/** The person a request is made by when it does not say: the one the daemon belongs to. */
export const OWNER = "owner";
/** The Orrery agent settings an agent's `memory.orrery` may set (#1400). */
export const ORRERY_AGENT_SETTINGS = ["nativeToolHook"];
/** What a request's `remember` may say of a note, as `memory.add` takes it (#1397). */
export const REMEMBER_KINDS = ["preference", "convention", "lesson", "person", "rationale", "context"];
export const REMEMBER_OWNERS = ["shared", "user"];
export const REMEMBER_PLACES = ["project", "everywhere"];
const ID = /^[a-z0-9][a-z0-9-]*$/;

function readJson(file) {
  try {
    return JSON.parse(readFileSync(file, "utf8"));
  } catch (error) {
    throw new Error(`${file}: ${error.message}`, { cause: error });
  }
}

const isDir = (path) => existsSync(path) && statSync(path).isDirectory();
const isText = (value) => typeof value === "string" && value.length > 0;
const isRecord = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const isTextMap = (value) =>
  value !== null &&
  typeof value === "object" &&
  !Array.isArray(value) &&
  Object.values(value).every((v) => typeof v === "string");
/** An agent's environment: each value a string, or `{ json }` for one passed as JSON text. */
const isEnv = (value) =>
  isRecord(value) &&
  Object.values(value).every(
    (v) => typeof v === "string" || (isRecord(v) && Object.keys(v).length === 1 && v.json !== undefined),
  );
/** A package to install, pinned: `name@1.2.3`, with nothing a range could hide in. */
const PINNED_PACKAGE = /^(?:@[a-z0-9][a-z0-9._-]*\/)?[a-z0-9][a-z0-9._-]*@\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/;

function agentProblems(agent) {
  const problems = [];
  if (!isText(agent.provider)) problems.push("needs a provider");
  if (!isText(agent.command)) problems.push("needs a command");
  if (agent.args !== undefined && !(Array.isArray(agent.args) && agent.args.every((a) => typeof a === "string")))
    problems.push("args must be a list of strings");
  if (agent.env !== undefined && !isEnv(agent.env)) problems.push("env must map names to strings or { json }");
  if (!isText(agent.model)) problems.push("needs a default model");
  if (
    agent.packages !== undefined &&
    !(Array.isArray(agent.packages) && agent.packages.every((p) => PINNED_PACKAGE.test(p)))
  )
    problems.push("packages must be a list of name@version, each one exact version");
  if (agent.permissions !== undefined && !isRecord(agent.permissions)) problems.push("permissions must be an object");
  for (const part of ["agent", "adapter"]) {
    const probe = agent.versions?.[part];
    const kinds = ["command", "packageJson", "value"].filter((kind) => probe?.[kind] !== undefined);
    if (kinds.length !== 1) problems.push(`versions.${part} needs exactly one of command, packageJson or value`);
    if (probe?.field !== undefined && !(isText(probe.field) && probe.packageJson !== undefined))
      problems.push(`versions.${part}.field names a field of a packageJson`);
    if (probe?.expect !== undefined && !isText(probe.expect))
      problems.push(`versions.${part}.expect must be a version`);
  }
  for (const [mode, setting] of Object.entries(agent.memory ?? {})) {
    if (!["off", "on", "orrery"].includes(mode)) problems.push(`memory.${mode} is not a mode (off, on, orrery)`);
    else if (mode === "orrery") {
      if (!isText(setting?.summary) || !isRecord(setting.agent))
        problems.push("memory.orrery needs a summary and agent: { <Orrery agent setting>: <value> }");
      else
        for (const key of Object.keys(setting.agent))
          if (!ORRERY_AGENT_SETTINGS.includes(key))
            problems.push(`memory.orrery.agent.${key} is not one of ${ORRERY_AGENT_SETTINGS.join(", ")}`);
    } else if (!isText(setting?.summary) || (setting.env !== undefined && !isEnv(setting.env)))
      problems.push(`memory.${mode} needs a summary and, optionally, env`);
    else
      for (const list of ["features", "files"])
        if (setting[list] !== undefined && !(Array.isArray(setting[list]) && setting[list].every(isText)))
          problems.push(`memory.${mode}.${list} must be a list of strings`);
  }
  return problems;
}

function configurationProblems(configuration) {
  const problems = [];
  if (!isText(configuration.workflow)) problems.push("needs a workflow id");
  if (!isTextMap(configuration.roles) || Object.keys(configuration.roles ?? {}).length === 0)
    problems.push("needs roles: { <role>: <agent id> }");
  return problems;
}

/** The task as the harness uses it: every default written out. */
function normalizedTask(task) {
  const workspaces = task.workspaces ?? { main: { fixture: task.fixture } };
  const first = Object.keys(workspaces)[0];
  return {
    ...task,
    workspaces,
    canaries: task.canaries ?? {},
    requests: (Array.isArray(task.requests) ? task.requests : []).map((request) => ({
      ...request,
      workspace: request?.workspace ?? first,
      as: request?.as ?? OWNER,
      forbidden: request?.forbidden ?? [],
      replay: request?.replay ?? [],
      remember: request?.remember ?? [],
    })),
  };
}

function taskProblems(task, dir) {
  const problems = [];
  if (task.schemaVersion !== TASK_SCHEMA_VERSION) problems.push(`schemaVersion must be ${TASK_SCHEMA_VERSION}`);
  if (!isText(task.revision)) problems.push("needs a revision");
  if (!isText(task.kind)) problems.push("needs a kind");
  if ((task.fixture === undefined) === (task.workspaces === undefined))
    problems.push("needs either a fixture directory or workspaces");
  else if (task.workspaces === undefined) {
    if (!isText(task.fixture) || !isDir(join(dir, task.fixture))) problems.push("needs a fixture directory");
  } else if (!isRecord(task.workspaces) || Object.keys(task.workspaces).length === 0)
    problems.push("workspaces must map a name to { fixture }");
  else
    for (const [name, workspace] of Object.entries(task.workspaces)) {
      if (!ID.test(name)) problems.push(`workspace ${JSON.stringify(name)} needs a lower-case name`);
      if (!isText(workspace?.fixture) || !isDir(join(dir, workspace.fixture)))
        problems.push(`workspace ${JSON.stringify(name)} needs a fixture directory`);
    }
  const workspaces = isRecord(task.workspaces) ? Object.keys(task.workspaces) : [];
  if (task.canaries !== undefined) problems.push(...canaryProblems(task.canaries));
  const canaries = isRecord(task.canaries) ? Object.keys(task.canaries) : [];
  if (task.maxCorrections !== undefined && !(Number.isInteger(task.maxCorrections) && task.maxCorrections >= 0))
    problems.push("maxCorrections must be a whole number");
  if (!Array.isArray(task.requests) || task.requests.length === 0) return [...problems, "needs requests"];
  const seen = new Set();
  for (const request of task.requests) {
    const where = `request ${JSON.stringify(request?.id ?? "?")}`;
    if (!isText(request?.id) || !ID.test(request.id)) problems.push(`${where} needs a lower-case id`);
    if (seen.has(request?.id)) problems.push(`${where} is listed twice`);
    seen.add(request?.id);
    if (!isText(request?.title?.trim?.())) problems.push(`${where} needs a title`);
    if (typeof request?.body !== "string") problems.push(`${where} needs a body`);
    if (request?.graded !== undefined && typeof request.graded !== "boolean")
      problems.push(`${where}: graded must be true or false`);
    if (request?.workspace !== undefined && !workspaces.includes(request.workspace))
      problems.push(`${where} names a workspace the task does not have`);
    if (request?.as !== undefined && !(isText(request.as) && ID.test(request.as)))
      problems.push(`${where}: as must be a lower-case name`);
    if (request?.forbidden !== undefined) {
      if (!Array.isArray(request.forbidden)) problems.push(`${where}: forbidden must be a list of canary ids`);
      else
        for (const id of request.forbidden)
          if (!canaries.includes(id)) problems.push(`${where} forbids ${JSON.stringify(id)}, which is not a canary`);
    }
    if (request?.replay !== undefined && !(Array.isArray(request.replay) && request.replay.every(isText)))
      problems.push(`${where}: replay must be a list of corrections`);
    if (request?.remember !== undefined) {
      if (!Array.isArray(request.remember) || request.remember.length === 0)
        problems.push(`${where}: remember must be a list of notes`);
      // Orrery's memory is its daemon owner's for now: nobody else has a memory to tell.
      else if ((request.as ?? OWNER) !== OWNER) problems.push(`${where}: only the owner tells Orrery's memory`);
      else
        for (const note of request.remember) {
          const keys = isRecord(note) ? Object.keys(note) : [];
          if (
            !isRecord(note) ||
            !REMEMBER_KINDS.includes(note.kind) ||
            !isText(note.text?.trim?.()) ||
            note.text.length > 4000 ||
            (note.owner !== undefined && !REMEMBER_OWNERS.includes(note.owner)) ||
            (note.place !== undefined && !REMEMBER_PLACES.includes(note.place)) ||
            keys.some((key) => !["kind", "text", "owner", "place"].includes(key))
          )
            problems.push(
              `${where}: a note to remember is { kind: ${REMEMBER_KINDS.join("|")}, text, owner?: ${REMEMBER_OWNERS.join("|")}, place?: ${REMEMBER_PLACES.join("|")} }`,
            );
        }
    }
    if (!Array.isArray(request?.checks) || request.checks.length === 0) problems.push(`${where} needs checks`);
    else {
      const ids = new Set();
      for (const check of request.checks) {
        for (const problem of checkProblems(check)) problems.push(`${where}: ${problem}`);
        if (check?.kind === "grader" && isText(check.grader) && !existsSync(join(dir, "graders", `${check.grader}.js`)))
          problems.push(`${where}: check ${JSON.stringify(check.id)} names a grader the task does not have`);
        if (ids.has(check?.id)) problems.push(`${where}: check ${JSON.stringify(check?.id)} is listed twice`);
        ids.add(check?.id);
      }
    }
  }
  return problems;
}

/** A digest of every file under `dir`, by relative path and content, so a silent edit shows. */
export function digestDirectory(dir) {
  const hash = createHash("sha256");
  const walk = (at) => {
    for (const entry of readdirSync(at, { withFileTypes: true }).sort((a, b) => (a.name < b.name ? -1 : 1))) {
      const path = join(at, entry.name);
      if (entry.isDirectory()) walk(path);
      else if (entry.isFile()) {
        hash.update(relative(dir, path).split(sep).join("/"));
        hash.update("\0");
        hash.update(readFileSync(path));
        hash.update("\0");
      }
    }
  };
  walk(dir);
  return `sha256:${hash.digest("hex")}`;
}

/** Everything the definition directories hold, validated, with each definition's own directory. */
export function loadDefinitions(dirs = [BENCHMARK_DIR]) {
  const roots = dirs.map((dir) => resolve(dir));
  const agents = new Map();
  const configurations = new Map();
  const tasks = new Map();
  const add = (map, kind, id, file, value, problems) => {
    if (!ID.test(id))
      throw new Error(`${file}: the ${kind} id ${JSON.stringify(id)} must be lower-case letters, digits and dashes`);
    if (value.id !== id) throw new Error(`${file}: its id must be ${JSON.stringify(id)}, the name of the file`);
    if (map.has(id)) throw new Error(`${file}: the ${kind} ${id} is already defined in ${map.get(id).file}`);
    if (problems.length) throw new Error(`${file}: ${problems.join("; ")}`);
    map.set(id, { ...value, file });
  };
  for (const root of roots) {
    for (const [sub, map, kind, check] of [
      ["agents", agents, "agent", agentProblems],
      ["configurations", configurations, "configuration", configurationProblems],
    ]) {
      if (!isDir(join(root, sub))) continue;
      for (const name of readdirSync(join(root, sub)).sort()) {
        if (!name.endsWith(".json")) continue;
        const file = join(root, sub, name);
        const value = readJson(file);
        add(map, kind, name.slice(0, -".json".length), file, value, check(value));
      }
    }
    if (!isDir(join(root, "tasks"))) continue;
    for (const name of readdirSync(join(root, "tasks")).sort()) {
      const dir = join(root, "tasks", name);
      const file = join(dir, "task.json");
      if (!existsSync(file)) continue;
      const value = readJson(file);
      const problems = taskProblems(value, dir);
      const task = problems.length ? value : normalizedTask(value);
      add(tasks, "task", name, file, { ...task, dir, digest: digestDirectory(dir) }, problems);
    }
  }
  // A workflow's file, by the id on its own `id:` line. Orrery parses the file; the harness only has
  // to hand it the right one, because Orrery refuses a config holding a workflow whose roles the
  // configuration does not fill.
  const workflows = new Map();
  for (const root of roots) {
    if (!isDir(join(root, "workflows"))) continue;
    for (const name of readdirSync(join(root, "workflows")).sort()) {
      if (!name.endsWith(".yaml")) continue;
      const file = join(root, "workflows", name);
      const id = /^id:[ \t]*["']?([^"'\s#]+)/m.exec(readFileSync(file, "utf8"))?.[1];
      if (!id) throw new Error(`${file}: no top-level id`);
      if (workflows.has(id)) throw new Error(`${file}: the workflow ${id} is already defined in ${workflows.get(id)}`);
      workflows.set(id, file);
    }
  }
  for (const configuration of configurations.values()) {
    if (!workflows.has(configuration.workflow))
      throw new Error(`${configuration.file}: no workflows/*.yaml has the id ${configuration.workflow}`);
    for (const [role, agentId] of Object.entries(configuration.roles))
      if (!agents.has(agentId))
        throw new Error(
          `${configuration.file}: role ${role} names agent ${agentId}, which no agents/${agentId}.json defines`,
        );
  }
  return {
    roots,
    agents,
    configurations,
    tasks,
    workflows,
    /** Globs for Orrery's config: every directory's prompt templates. */
    templateGlobs: roots
      .filter((root) => isDir(join(root, "templates")))
      .map((root) => join(root, "templates", "**", "*.md")),
  };
}

/** `value` with every `{name}` placeholder replaced; an unknown one is an error, not a blank. */
export function fill(value, placeholders, where) {
  return value.replaceAll(/\{([A-Za-z]+)\}/g, (whole, name) => {
    if (!Object.hasOwn(placeholders, name)) throw new Error(`${where}: unknown placeholder ${whole}`);
    return placeholders[name];
  });
}

/** `value` with the placeholders of every string in it filled, however deep. */
function fillDeep(value, placeholders, where) {
  if (typeof value === "string") return fill(value, placeholders, where);
  if (Array.isArray(value)) return value.map((item) => fillDeep(item, placeholders, where));
  if (isRecord(value))
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, fillDeep(item, placeholders, where)]));
  return value;
}

/** `over` laid on `under`, key by key; anything that is not an object on both sides is replaced. */
function merged(under, over) {
  if (!isRecord(under) || !isRecord(over)) return over;
  const out = { ...under };
  for (const [key, value] of Object.entries(over)) out[key] = merged(under[key], value);
  return out;
}

/**
 * An agent's environment for a run: its definition's, with `extra` (a memory mode's) on top.
 * Two `{ json }` values of one name are merged key by key, so a memory mode can set one switch
 * in a configuration the definition passes whole; anything else replaces what was there.
 */
export function environmentOf(definition, extra, placeholders, where) {
  const env = { ...(definition.env ?? {}) };
  for (const [name, value] of Object.entries(extra ?? {}))
    env[name] = isRecord(value) && isRecord(env[name]) ? { json: merged(env[name].json, value.json) } : value;
  return Object.fromEntries(
    Object.entries(env).map(([name, value]) => [
      name,
      typeof value === "string"
        ? fill(value, placeholders, where)
        : JSON.stringify(fillDeep(value.json, placeholders, where)),
    ]),
  );
}

/** One version of an agent, or `undefined` when its probe cannot say. */
export function probeVersion(probe, placeholders, where, side = sameAccount()) {
  if (probe.value !== undefined) return Promise.resolve(isText(probe.value) ? probe.value : undefined);
  if (probe.packageJson !== undefined) {
    try {
      const version = readJson(fill(probe.packageJson, placeholders, where))[probe.field ?? "version"];
      return Promise.resolve(isText(version) ? version : undefined);
    } catch {
      return Promise.resolve(undefined);
    }
  }
  // The agent says which version it is where it runs: asking it is running it.
  const command = probe.command.map((part) => fill(part, placeholders, where));
  return run(side, command, { timeoutMs: 30_000 }).then(
    ({ status, stdout }) => (status === 0 ? stdout.trim() : "") || undefined,
    () => undefined,
  );
}
