/**
 * The memory benchmark's definition files (#1388): tasks, agents and configurations are data, so
 * adding one is a file and never a harness change.
 *
 * A definition directory may hold any of
 *
 *   agents/<id>.json           how one agent is launched, its model, its versions, its memory switches
 *   configurations/<id>.json   a named workflow plus which agent fills each of its roles
 *   workflows/*.yaml           the workflows configurations name (ORCA loads the one a run uses)
 *   templates/**               their prompt templates (ORCA loads them)
 *   tasks/<id>/task.json       an ordered list of requests on one fixture repository
 *
 * The benchmark's own directory is the first; `--definitions <dir>` adds more. An id defined
 * twice is an error rather than an override, so a report's ids always mean one thing.
 *
 * Strings in an agent definition may use `{node}` (the Node running the harness), `{benchmark}`
 * (this directory), `{home}` (the agent's home for the run), `{gatewayUrl}`, `{gatewayToken}`
 * and `{model}`. A version is `{ "command": [...] }` (its trimmed stdout), `{ "packageJson":
 * "<path>" }` (its `version`) or `{ "value": "..." }` for an agent that has no such part.
 */
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { checkProblems } from "./checks.js";

export const BENCHMARK_DIR = dirname(fileURLToPath(import.meta.url));
export const TASK_SCHEMA_VERSION = 1;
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
const isTextMap = (value) =>
  value !== null &&
  typeof value === "object" &&
  !Array.isArray(value) &&
  Object.values(value).every((v) => typeof v === "string");

function agentProblems(agent) {
  const problems = [];
  if (!isText(agent.provider)) problems.push("needs a provider");
  if (!isText(agent.command)) problems.push("needs a command");
  if (agent.args !== undefined && !(Array.isArray(agent.args) && agent.args.every((a) => typeof a === "string")))
    problems.push("args must be a list of strings");
  if (agent.env !== undefined && !isTextMap(agent.env)) problems.push("env must map names to strings");
  if (!isText(agent.model)) problems.push("needs a default model");
  for (const part of ["agent", "adapter"]) {
    const probe = agent.versions?.[part];
    const kinds = ["command", "packageJson", "value"].filter((kind) => probe?.[kind] !== undefined);
    if (kinds.length !== 1) problems.push(`versions.${part} needs exactly one of command, packageJson or value`);
  }
  for (const [mode, setting] of Object.entries(agent.memory ?? {})) {
    if (!["off", "on"].includes(mode)) problems.push(`memory.${mode} is not a mode (off, on)`);
    else if (!isText(setting?.summary) || (setting.env !== undefined && !isTextMap(setting.env)))
      problems.push(`memory.${mode} needs a summary and, optionally, env`);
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

function taskProblems(task, dir) {
  const problems = [];
  if (task.schemaVersion !== TASK_SCHEMA_VERSION) problems.push(`schemaVersion must be ${TASK_SCHEMA_VERSION}`);
  if (!isText(task.revision)) problems.push("needs a revision");
  if (!isText(task.kind)) problems.push("needs a kind");
  if (!isText(task.fixture) || !isDir(join(dir, task.fixture ?? ""))) problems.push("needs a fixture directory");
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
    if (!Array.isArray(request?.checks) || request.checks.length === 0) problems.push(`${where} needs checks`);
    else {
      const ids = new Set();
      for (const check of request.checks) {
        for (const problem of checkProblems(check)) problems.push(`${where}: ${problem}`);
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
      add(tasks, "task", name, file, { ...value, dir, digest: digestDirectory(dir) }, taskProblems(value, dir));
    }
  }
  // A workflow's file, by the id on its own `id:` line. ORCA parses the file; the harness only has
  // to hand it the right one, because ORCA refuses a config holding a workflow whose roles the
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
    /** Globs for ORCA's config: every directory's prompt templates. */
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

/** One version of an agent, or `undefined` when its probe cannot say. */
export function probeVersion(probe, placeholders, where) {
  if (probe.value !== undefined) return Promise.resolve(isText(probe.value) ? probe.value : undefined);
  if (probe.packageJson !== undefined) {
    try {
      const version = readJson(fill(probe.packageJson, placeholders, where)).version;
      return Promise.resolve(isText(version) ? version : undefined);
    } catch {
      return Promise.resolve(undefined);
    }
  }
  const [program, ...args] = probe.command.map((part) => fill(part, placeholders, where));
  return new Promise((done) => {
    execFile(
      program,
      args,
      { timeout: 30_000, env: { PATH: process.env.PATH ?? "", LANG: "C.UTF-8" } },
      (error, stdout) => {
        const version = error ? "" : String(stdout).trim();
        done(version || undefined);
      },
    );
  });
}
