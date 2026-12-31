// Plays a script over a configuration directory of its own, and writes down everything that a caller or
// a person could see: what each call answers, what it asked its caller and its host on the way, and
// every file that changed. crates/orrery-config/tests/it/workspace.rs plays the same scripts.
//
//   { files, outside?, host?, numbered?, steps }
//
// `files` is a folder's content by path: a text (a long one can be { repeat, times }, or { join } of parts), `null` for nothing there, `{ folder: true }`, or
// `{ link: target }`. In a text or a target `<dir>` is the folder and `<outside>` one beside it, and
// `outside` fills that one. With `numbered`, each SHA-256 digest in what is written down is a number, the
// same one for the same digest: a template's key is one of its path, which is another in each run. A time of
// now is `<now>`, and a catalog that is there twice is written once. A step is one of
//
//   { files }                                 changes files, as if by hand
//   { host }                                  changes what the host answers from now on
//   { call, params?, as?, instance?, on?, between? }
//                                             calls a service, as `casey` if it does not say. `on` is
//                                             what happens at a check: { "write:2": { files?, refuse? } }
//                                             at the second time the caller is asked for write authority.
//                                             "<call.field.field>" in the params is what that call last
//                                             gave, "<call.list:id.field>" from the item with this id (or
//                                             nodeId). `keep` is another name to find the answer by. With
//                                             `times` it is called so often, with the count in place of
//                                             <count>, and only the last is written down.
//                                             `instance` answers an approval's check: "allow",
//                                             "refuse", or one for each time, the last one for the rest.
//                                             `between` is played between a dry run's two halves. With
//                                             `only`, a list of names, no other field of the answer is
//                                             written down.
import { createHash } from "node:crypto";
import { lstat, mkdir, mkdtemp, readdir, readFile, readlink, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { AgentRegistry } from "@orrery/agents";
import { FakeClock, parseOrreryConfig, parseWorkflow } from "@orrery/core";
import { TEMPLATE_METHOD_CONTRACTS, WORKFLOW_DRAFT_METHOD_CONTRACTS } from "@orrery/protocol";
import { ConfigModel } from "../../../packages/daemon/src/config-model.js";
import { TemplateAuthoringService } from "../../../packages/daemon/src/template-authoring.js";
import { WorkflowDraftService } from "../../../packages/daemon/src/workflow-drafts.js";
import { capabilityChecker } from "../../../packages/engine/src/capabilities.js";

const GENERATION = "11111111-1111-4111-8111-111111111111";
/** The workspace and daemon that templates are asked for. */
export const TARGET = { workspaceId: "workspace", instanceId: "instance" };
const CONTRACTS = { ...TEMPLATE_METHOD_CONTRACTS, ...WORKFLOW_DRAFT_METHOD_CONTRACTS };
/** A text longer than this is written as its hash. */
const LONG = 6000;

/** A text that is written as it is, as `{ repeat, times }`, or as `{ join }` of parts; undefined for no text. */
function textOf(value, told) {
  if (typeof value === "string") return told(value);
  if (value.times !== undefined) return value.repeat.repeat(value.times);
  return value.join?.map((part) => textOf(part, told)).join("");
}

async function put(root, files, named) {
  for (const [path, content] of Object.entries(files ?? {})) {
    const at = join(root, path);
    if (content === null) {
      await rm(at, { recursive: true, force: true });
      continue;
    }
    await mkdir(dirname(at), { recursive: true });
    const text = textOf(content, named);
    if (text !== undefined) await writeFile(at, text);
    else if (content.folder) await mkdir(at, { recursive: true });
    else await symlink(named(content.link), at);
  }
}

/** Every file and folder below `root`. */
async function tree(root, prefix = "", out = new Map()) {
  for (const entry of (await readdir(join(root, prefix), { withFileTypes: true })).sort((a, b) =>
    a.name < b.name ? -1 : 1,
  )) {
    const path = prefix + entry.name;
    // What is in a lock names its process.
    if (path.endsWith(".lock")) out.set(path, { locked: true });
    else if (entry.isSymbolicLink()) out.set(path, { link: await readlink(join(root, path)) });
    else if (entry.isDirectory()) {
      out.set(path, { folder: true });
      await tree(root, `${path}/`, out);
    } else {
      const text = await readFile(join(root, path), "utf8");
      const mode = (await lstat(join(root, path))).mode & 0o777;
      out.set(path, mode & 0o077 ? text : { private: text });
    }
  }
  return out;
}

function changes(before, after) {
  const out = {};
  for (const path of before.keys()) if (!after.has(path)) out[path] = null;
  for (const [path, content] of after)
    if (JSON.stringify(before.get(path)) !== JSON.stringify(content)) out[path] = content;
  return out;
}

/** The method that a step calls. */
const method = ({ call }) => (call.includes(".") ? call : `workflowDrafts.${call}`);

const listed = (allowed, value) => (Array.isArray(allowed) ? allowed.includes(value) : allowed);

/** What a plugin says of its nodes: a `custom:score` node needs a rubric, and a loose one is worth a word. */
function checkScore(node) {
  if (node.type !== "custom:score") return undefined;
  const found = (message) => [{ path: "rubric", message }];
  return {
    errors: node.rubric ? [] : found("a score node needs a rubric"),
    warnings: node.rubric === "loose" ? found("a loose rubric scores everything the same") : [],
  };
}

/**
 * `{ templates: true | false | [ids], … }` as a `ValidationContext`; `null` for no generation. With
 * `registry`, a configuration whose skills are below `dir`, the agents and what they may use are looked up in
 * a real registry. With `score`, there is a plugin that checks its nodes.
 */
export function validationContext(spec, dir) {
  if (spec === null) return undefined;
  const { templates, workflows, agents, registry: config, score } = spec ?? {};
  const registry = config && AgentRegistry.fromConfig(parseOrreryConfig(config), { configDir: dir });
  return {
    ...(templates === undefined ? {} : { hasTemplate: (id) => listed(templates, id) }),
    ...(workflows === undefined ? {} : { hasWorkflow: (id) => listed(workflows, id) }),
    ...(agents === undefined ? {} : { hasAgent: (agent) => listed(agents, agent.id ?? agent.role ?? agent) }),
    ...(registry
      ? { hasAgent: (agent) => registry.canResolve(agent), checkCapabilities: capabilityChecker(registry) }
      : {}),
    ...(score ? { validateCustomNode: checkScore } : {}),
  };
}

const failure = (error) => ({
  // No caller is told of a YAML error's own code.
  ...(typeof error.code === "string" && error.name !== "YAMLParseError" ? { code: error.code } : {}),
  message: error.message,
  ...(error.details === undefined ? {} : { details: error.details }),
});

/** What a reference names in an answer: see above. */
function referred(answer, path) {
  let at = answer;
  for (const part of path.split(".").filter(Boolean)) {
    const [field, id] = part.split(":");
    at = at?.[field];
    if (id !== undefined) at = at?.find((item) => (item.id ?? item.nodeId) === id);
  }
  return at;
}

export async function play({ files, outside, host: first = {}, numbered = false, steps }) {
  const top = await realpath(await mkdtemp(join(tmpdir(), "orrery-vectors-")));
  try {
    const dir = join(top, "work");
    const beside = join(top, "outside");
    await mkdir(dir);
    await mkdir(beside);
    const named = (text) => text.replaceAll("<dir>", dir).replaceAll("<outside>", beside);
    await put(beside, outside, named);
    await put(dir, files, named);

    const clock = new FakeClock(Date.UTC(2026, 0, 2, 3, 4, 5, 6));
    const model = new ConfigModel({ configDir: dir, clock });
    let host = first;
    let log = [];
    let counts = {};
    let seen = await tree(dir);
    const last = {};
    const wrote = async () => {
      const now = await tree(dir);
      const changed = changes(seen, now);
      seen = now;
      return changed;
    };
    /** Notes that something was asked, and does what the step says happens then. */
    const asked = async (what, on = {}) => {
      counts[what] = (counts[what] ?? 0) + 1;
      log.push(what);
      const then = on[`${what}:${counts[what]}`] ?? on[what];
      await put(dir, then?.files, named);
      if (then?.steps) await played(then.steps);
      if (then?.refuse) throw new Error(then.refuse);
    };
    const readConfig = async () => {
      await asked("config", host.on);
      const view = await model.get();
      const revision = view.config.revision;
      const status = {
        savedRevision: revision,
        activeRevision: revision,
        activeGeneration: host.generation ?? GENERATION,
        state: "active",
        restartRequired: [],
      };
      return host.generation === null ? view : { ...view, generation: status };
    };
    const options = {
      baseDir: dir,
      clock,
      readConfig,
      exclusive: async (command) => {
        log.push("exclusive");
        try {
          return await command();
        } finally {
          log.push("released");
        }
      },
      applyLocked: async (params, recheck) => {
        await recheck();
        log.push({ apply: params, wrote: await wrote() });
        await asked("activate", host.on);
        const { generation: status } = await readConfig();
        return host.activation === "invalid"
          ? { outcome: "invalid", status, validation: { errors: [{ path: "workflows", message: "refused" }] } }
          : { outcome: "applied", status, validation: { errors: [] } };
      },
      changed: async () => void log.push("changed"),
      validationContext: () => validationContext(host.context, dir),
      customNodeTypes: () => host.customNodeTypes,
    };
    const services = { drafts: new WorkflowDraftService(options), templates: new TemplateAuthoringService(options) };

    const resolved = (value) => {
      if (typeof value === "string") {
        const ref = /^<(\w+)((?:\.\w+(?::[^.>]*)?)+)>$/.exec(value);
        return ref ? referred(last[ref[1]], ref[2]) : named(value);
      }
      if (Array.isArray(value)) return value.map(resolved);
      if (value === null || typeof value !== "object") return value;
      const text = textOf(value, resolved);
      if (text !== undefined) return text;
      return Object.fromEntries(Object.entries(value).map(([key, each]) => [key, resolved(each)]));
    };

    const call = async (step) => {
      const on = step.on ?? {};
      let params = resolved(step.params ?? {});
      if (step.call !== "dryRun") params = CONTRACTS[method(step)].params.parse(params);
      const caller = {
        principalId: step.as ?? "casey",
        read: () => asked("read", on),
        write: () => asked("write", on),
      };
      if (step.instance)
        caller.instance = (draft) => {
          log.push({ instance: draft ?? null });
          const answers = [step.instance].flat();
          counts.instance = (counts.instance ?? 0) + 1;
          if (answers[Math.min(counts.instance, answers.length) - 1] === "refuse")
            throw new Error("refused by the approval");
        };
      const { drafts, templates } = services;
      const check = () => asked("authorize", on);
      switch (step.call) {
        case "get":
        case "open":
          return drafts[step.call](params.workflowId, caller);
        case "listNew":
          return drafts.listNew(caller);
        case "create": {
          // The graph that a run recorded, for a create from a run.
          const { recorded } = step;
          const read = async () => {
            await asked("recorded", on);
            return parseWorkflow(recorded);
          };
          return drafts.create(params, caller, recorded === undefined ? undefined : read);
        }
        case "dryRun": {
          const { admit, ...source } = await drafts.dryRunSource(params, caller);
          await played(step.between ?? []);
          await admit(async (bind) => {
            log.push("create");
            bind();
            log.push("bound");
          });
          return source;
        }
        case "templates.get":
          return templates.read(TARGET, check);
        case "templates.save":
          return templates.save(params.candidate, params.candidateRevision, check);
        case "templates.history":
          return templates.history(params.key, params.target, check);
        case "templates.delete":
          return templates.remove(params, check);
        default: {
          const name = step.call.replace("templates.", "");
          return name === step.call ? drafts[name](params, caller) : templates[name](params, check);
        }
      }
    };

    const often = ({ times, ...step }) =>
      times === undefined
        ? [step]
        : Array.from({ length: times }, (_, at) => ({
            ...JSON.parse(JSON.stringify(step).replaceAll("<count>", at)),
            again: at + 1 < times,
          }));
    const played = async (list) => {
      const out = [];
      for (const step of list.flatMap(often)) {
        clock.advance(1000);
        if (step.files) {
          await put(dir, step.files, named);
          await wrote();
          continue;
        }
        if (step.host) {
          host = { ...host, ...step.host };
          continue;
        }
        const above = { log, counts };
        log = [];
        counts = {};
        const entry = { call: step.call };
        try {
          const result = await call(step);
          last[step.keep ?? step.call.split(".").at(-1)] = result;
          const parsed = step.call === "dryRun" ? result : CONTRACTS[method(step)].result.parse(result);
          // The schema drops some names that the daemon does send.
          entry.result = step.unread ? result : parsed;
          if (step.only) entry.result = Object.fromEntries(step.only.map((name) => [name, entry.result[name]]));
        } catch (error) {
          entry.error = failure(error);
        }
        entry.log = log;
        entry.wrote = await wrote();
        ({ log, counts } = above);
        // A step inside a call is told of where it happened.
        if (list !== steps) log.push(entry);
        else if (!step.again) out.push(entry);
      }
      return out;
    };
    const out = await played(steps);
    const away = changes(new Map(), await tree(beside));
    const unnamed = (text) => text.replaceAll(dir, "<dir>").replaceAll(beside, "<outside>");
    const told = JSON.parse(JSON.stringify({ steps: out, ...(outside ? { outside: away } : {}) }));
    return numbered ? once(shown(told, inNumbers(told, unnamed))) : shown(told, unnamed);
  } finally {
    await rm(top, { recursive: true, force: true });
  }
}

/** As JSON, with the folders' names for their paths and hashes for long texts. */
function shown(value, unnamed) {
  const walk = (each) => {
    if (typeof each === "string") {
      const text = unnamed(each);
      return text.length > LONG ? `sha256:${createHash("sha256").update(text).digest("hex")}` : text;
    }
    if (Array.isArray(each)) return each.map(walk);
    if (each === null || typeof each !== "object") return each;
    return Object.fromEntries(Object.entries(each).map(([key, inner]) => [unnamed(key), walk(inner)]));
  };
  return walk(value);
}

/** A template catalog that was already written down is only counted: `catalog 1` is the first one. */
function once(value) {
  const catalogs = new Map();
  const walk = (each) => {
    if (Array.isArray(each)) return each.map(walk);
    if (each === null || typeof each !== "object") return each;
    if (each.catalogRevision !== undefined && each.assets !== undefined) {
      const text = JSON.stringify(each);
      if (catalogs.has(text)) return `catalog ${catalogs.get(text)}`;
      catalogs.set(text, catalogs.size + 1);
    }
    return Object.fromEntries(Object.entries(each).map(([key, inner]) => [key, walk(inner)]));
  };
  return walk(value);
}

const DIGEST = /\b[0-9a-f]{64}\b/g;
const TIME = /\b\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g;

/** `unnamed`, and digests by their number in the order they are found, with an object's fields sorted. */
function inNumbers(value, unnamed) {
  const numbers = new Map();
  const walk = (each) => {
    if (typeof each === "string")
      for (const [digest] of each.matchAll(DIGEST)) numbers.set(digest, numbers.get(digest) ?? numbers.size + 1);
    else if (Array.isArray(each)) each.forEach(walk);
    else if (each !== null && typeof each === "object")
      for (const key of Object.keys(each).sort()) {
        walk(key);
        walk(each[key]);
      }
  };
  walk(value);
  const hour = 3_600_000;
  return (text) =>
    unnamed(text)
      .replace(DIGEST, (digest) => `#${numbers.get(digest)}`)
      .replace(TIME, (time) => (Math.abs(Date.now() - Date.parse(time)) < hour ? "<now>" : time));
}
