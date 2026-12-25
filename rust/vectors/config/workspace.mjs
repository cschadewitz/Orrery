// Plays a script over a configuration directory of its own, and writes down everything that a caller or
// a person could see: what each call answers, what it asked its caller and its host on the way, and
// every file that changed. crates/orrery-config/tests/it/workspace.rs plays the same scripts.
//
//   { files, outside?, host?, steps }
//
// `files` is a folder's content by path: a text, `null` for nothing there, `{ folder: true }`, or
// `{ link: target }`. In a text or a target `<dir>` is the folder and `<outside>` one beside it, and
// `outside` fills that one. A step is one of
//
//   { files }                                 changes files, as if by hand
//   { host }                                  changes what the host answers from now on
//   { call, params?, as?, instance?, on?, between? }
//                                             calls a service, as `casey` if it does not say. `on` is
//                                             what happens at a check: { "write:2": { files?, refuse? } }
//                                             at the second time the caller is asked for write authority.
//                                             "<call.field>" in the params is what that call last gave,
//                                             and { repeat, times } a long text.
//                                             `instance` answers an approval's check: "allow",
//                                             "refuse", or one for each time, the last one for the rest.
//                                             `between` is played between a dry run's two halves.
import { createHash } from "node:crypto";
import { lstat, mkdir, mkdtemp, readdir, readFile, readlink, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { FakeClock } from "@orrery/core";
import { WORKFLOW_DRAFT_METHOD_CONTRACTS } from "@orrery/protocol";
import { ConfigModel } from "../../../packages/daemon/src/config-model.js";
import { TemplateAuthoringService } from "../../../packages/daemon/src/template-authoring.js";
import { WorkflowDraftService } from "../../../packages/daemon/src/workflow-drafts.js";

const GENERATION = "11111111-1111-4111-8111-111111111111";
/** A text longer than this is written as its hash. */
const LONG = 6000;

async function put(root, files, named) {
  for (const [path, content] of Object.entries(files ?? {})) {
    const at = join(root, path);
    if (content === null) {
      await rm(at, { recursive: true, force: true });
      continue;
    }
    await mkdir(dirname(at), { recursive: true });
    if (typeof content === "string") await writeFile(at, named(content));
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

const listed = (allowed, value) => (Array.isArray(allowed) ? allowed.includes(value) : allowed);

/** `{ templates: true | false | [ids], … }` as a `ValidationContext`; `null` for no generation. */
export function validationContext(spec) {
  if (spec === null) return undefined;
  const { templates, workflows, agents } = spec ?? {};
  return {
    ...(templates === undefined ? {} : { hasTemplate: (id) => listed(templates, id) }),
    ...(workflows === undefined ? {} : { hasWorkflow: (id) => listed(workflows, id) }),
    ...(agents === undefined ? {} : { hasAgent: (agent) => listed(agents, agent.id ?? agent.role ?? agent) }),
  };
}

const failure = (error) => ({
  ...(typeof error.code === "string" ? { code: error.code } : {}),
  message: error.message,
  ...(error.details === undefined ? {} : { details: error.details }),
});

export async function play({ files, outside, host: first = {}, steps }) {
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
        activeGeneration: GENERATION,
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
      validationContext: () => validationContext(host.context),
      customNodeTypes: () => host.customNodeTypes,
    };
    const services = { drafts: new WorkflowDraftService(options), templates: new TemplateAuthoringService(options) };

    const resolved = (value) => {
      if (typeof value === "string") {
        const ref = /^<(\w+)\.(\w+)>$/.exec(value);
        return ref ? last[ref[1]]?.[ref[2]] : named(value);
      }
      if (Array.isArray(value)) return value.map(resolved);
      if (value === null || typeof value !== "object") return value;
      if ("times" in value) return value.repeat.repeat(value.times);
      return Object.fromEntries(Object.entries(value).map(([key, each]) => [key, resolved(each)]));
    };

    const call = async (step) => {
      const on = step.on ?? {};
      let params = resolved(step.params ?? {});
      const contract = WORKFLOW_DRAFT_METHOD_CONTRACTS[`workflowDrafts.${step.call}`];
      if (contract && step.call !== "dryRun") params = contract.params.parse(params);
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
        case "templates.read":
          return templates.read(params, check);
        case "templates.save":
          return templates.save(params.candidate, params.candidateRevision, check);
        case "templates.history":
          return templates.history(params.key, params.target, check);
        default: {
          const [service, method] = step.call.includes(".") ? step.call.split(".") : ["drafts", step.call];
          return service === "drafts" ? drafts[method](params, caller) : templates[method](params, check);
        }
      }
    };

    const played = async (list) => {
      const out = [];
      for (const step of list) {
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
          last[step.call] = result;
          const contract = WORKFLOW_DRAFT_METHOD_CONTRACTS[`workflowDrafts.${step.call}`];
          entry.result = contract && step.call !== "dryRun" ? contract.result.parse(result) : result;
        } catch (error) {
          entry.error = failure(error);
        }
        entry.log = log;
        entry.wrote = await wrote();
        ({ log, counts } = above);
        // A step inside a call is told of where it happened.
        if (list !== steps) log.push(entry);
        else out.push(entry);
      }
      return out;
    };
    const out = await played(steps);
    const away = changes(new Map(), await tree(beside));
    return shown({ steps: out, ...(outside ? { outside: away } : {}) }, (text) =>
      text.replaceAll(dir, "<dir>").replaceAll(beside, "<outside>"),
    );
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
  return walk(JSON.parse(JSON.stringify(value)));
}
