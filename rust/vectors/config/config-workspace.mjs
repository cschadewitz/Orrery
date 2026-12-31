// Plays a script over a configuration directory of its own and the real ConfigModel, and writes down
// everything that a caller or a person could see: what each call answers, whom it asked on the way and
// which locks and half-written files were there when it asked, what its listeners heard, and every file
// that changed. crates/orrery-config/tests/it/config_model.rs plays the same scripts.
//
//   { files, paths?, provider?, steps }
//
// `files` is a folder's content by path: a text, `null` for nothing there, `{ folder: true }`,
// `{ link: target }`, `{ private: text }` for a file only its owner may read, or `{ hex: bytes }`. In a
// text or a target `<dir>` is the folder. `paths` are the model's `configFile` and `permissionsFile`.
// `provider` stands for the engine's configuration generations:
//
//   { config, revision, state?, restartRequired?, refuses?, fails?, context?, customNodeTypes? }
//
// `config` is what is active and `revision` the file it came from. A status says `state` and
// `restartRequired`, or goes by the revision alone. `refuses` are the errors an apply answers with, and
// `fails` has a refusal by the name of the provider's method. A step is one of
//
//   { files } { provider }           changes files as if by hand, or what the provider says from now on
//   { listen } { silence }           adds a listener of that name to the model, or takes it away
//   { activated: { workflows } }     the provider activates what is saved without being asked by the model
//   { call, params?, checks?, on? }  calls the model. `checks` names the authorities it is given, of
//                                    "authorize" and "judged" (both unless it says). `on` is what happens
//                                    at a check: { "authorize:2": { files?, provider?, steps?, refuse? } } at the
//                                    second time that authority is asked, "assets" and "persist" being the
//                                    provider's own steps in an apply.
//
// In the params "<call.field>" is what that call last gave, "<now.config>" and "<now.permissions>" are the
// revisions of the files as they are, and { repeat, times } is a long text.
import { createHash } from "node:crypto";
import {
  chmod,
  lstat,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  readlink,
  realpath,
  rm,
  symlink,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, sep } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { FakeClock, OrreryError } from "@orrery/core";
import {
  ConfigApplyParamsSchema,
  ConfigSetParamsSchema,
  PermissionsSaveJudgedRuleParamsSchema,
  WORKFLOW_DRAFT_METHOD_CONTRACTS,
} from "@orrery/protocol";
import { describeConfigFormSchema } from "../../../packages/daemon/src/config-form-schema.js";
import { ConfigModel } from "../../../packages/daemon/src/config-model.js";
import { describeConfigSchema } from "../../../packages/daemon/src/config-schema.js";
import { validationContext } from "./workspace.mjs";

/** A text longer than this is written as its hash. */
const LONG = 6000;
const FLAT_SCHEMA = describeConfigSchema();
const FORM_SCHEMA = describeConfigFormSchema();
const PARAMS = {
  set: ConfigSetParamsSchema,
  apply: ConfigApplyParamsSchema,
  saveJudgedRule: PermissionsSaveJudgedRuleParamsSchema,
};

/** A half-written file has a name of its own each time. */
const unnamed = (text) => text.replace(/\.[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\.tmp\b/g, ".<random>.tmp");
const sha256 = (text) => createHash("sha256").update(text).digest("hex");
const generationId = (count) => `${String(count).padStart(8, "0")}-1111-4111-8111-111111111111`;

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
    else if (content.link !== undefined) await symlink(named(content.link), at);
    else if (content.hex !== undefined) await writeFile(at, Buffer.from(content.hex, "hex"));
    else {
      await writeFile(at, named(content.private));
      await chmod(at, 0o600);
    }
  }
}

/** Every file and folder below `root`. */
async function tree(root, prefix = "", out = new Map()) {
  for (const entry of await readdir(join(root, prefix), { withFileTypes: true })) {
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

export const failure = (error) => ({
  ...(typeof error.code === "string" ? { code: error.code } : {}),
  message: error.message,
  ...(error.details === undefined ? {} : { details: error.details }),
});

/**
 * An answer as it is compared: the two descriptions of the schema by whether they are the known ones (their
 * own vectors have them), and what a map keyed by the document's own names holds with its order.
 */
export function told(value, key) {
  if (key === "schema" && isDeepStrictEqual(value, FLAT_SCHEMA)) return "described";
  if (key === "formSchema" && isDeepStrictEqual(value, FORM_SCHEMA)) return "described";
  if (key === "parsed") return JSON.stringify(value);
  if (key === "agents" && !Array.isArray(value))
    return Object.entries(value).map(([id, agent]) => [id, told(agent, "agent")]);
  if (Array.isArray(value)) return value.map((each) => told(each));
  if (value === null || typeof value !== "object") return value;
  return Object.fromEntries(
    Object.entries(value).flatMap(([name, each]) => (each === undefined ? [] : [[name, told(each, name)]])),
  );
}

export async function play({ files, paths, provider: first, steps }) {
  const top = await realpath(await mkdtemp(join(tmpdir(), "orrery-vectors-")));
  try {
    const dir = join(top, "work");
    await mkdir(dir);
    const named = (text) => text.replaceAll("<dir>", dir);
    await put(dir, files, named);

    const clock = new FakeClock(Date.UTC(2026, 0, 2, 3, 4, 5, 6));
    let provider = first;
    let generation = 1;
    let log = [];
    let counts = {};
    let on = {};
    let seen = await tree(dir);
    const last = {};
    const activations = new Set();
    const wrote = async () => {
      const now = await tree(dir);
      const changed = changes(seen, now);
      seen = now;
      return changed;
    };
    /** The locks and the half-written files there are. */
    const underWay = async () =>
      (await readdir(dir, { recursive: true }))
        .filter((name) => /\.(lock|tmp)$/.test(name))
        .map((name) => unnamed(name.replaceAll(sep, "/")))
        .sort();
    /** Notes that something was asked, and does what the step says happens then. */
    const asked = async (what) => {
      counts[what] = (counts[what] ?? 0) + 1;
      log.push([what, ...(await underWay())]);
      const then = on[`${what}:${counts[what]}`] ?? on[what];
      await put(dir, then?.files, named);
      if (then?.provider) provider = { ...provider, ...then.provider };
      if (then?.steps) await played(then.steps, true);
      if (then?.refuse) throw new Error(then.refuse);
    };

    const refusal = (method) => {
      const fails = provider.fails?.[method];
      if (fails) throw fails.code ? new OrreryError(fails.code, fails.message) : new Error(fails.message);
    };
    const statusOf = (raw, revision) => ({
      savedRevision: revision,
      activeRevision: provider.revision,
      activeGeneration: generationId(generation),
      state: provider.state ?? (raw === undefined ? "invalid" : revision === provider.revision ? "active" : "pending"),
      restartRequired: provider.restartRequired ?? [],
    });
    const activate = (raw, revision, workflows = []) => {
      generation += 1;
      provider = { ...provider, config: raw, revision };
      for (const listener of activations) listener(statusOf(raw, revision), workflows);
    };
    const value = (raw) => (raw === undefined ? "nothing" : JSON.stringify(raw));
    const generations = {
      effectiveConfig: () => {
        log.push("effectiveConfig");
        refusal("effectiveConfig");
        return provider.config;
      },
      status: (raw, revision) => {
        log.push({ status: value(raw), revision });
        refusal("status");
        return statusOf(raw, revision);
      },
      apply: async (raw, revision, expectedGeneration, validateOnly, recheck) => {
        log.push({ apply: value(raw), revision, expectedGeneration, validateOnly });
        refusal("apply");
        const status = statusOf(raw, revision);
        await asked("assets");
        // As the engine does, it takes no text that is not YAML.
        if (provider.refuses || raw === undefined)
          return { outcome: "invalid", status, validation: { errors: provider.refuses ?? [] } };
        await recheck();
        if (validateOnly) return { outcome: "validated", status, validation: { errors: [] } };
        await asked("persist");
        await recheck();
        activate(raw, revision, provider.workflows);
        return { outcome: "applied", status: statusOf(raw, revision), validation: { errors: [] } };
      },
      onChange: (listener) => {
        activations.add(listener);
        return () => activations.delete(listener);
      },
      validationContext: () => validationContext(provider.context ?? {}),
      customNodeTypes: () => provider.customNodeTypes,
    };
    const model = new ConfigModel({
      configDir: dir,
      clock,
      ...Object.fromEntries(Object.entries(paths ?? {}).map(([name, path]) => [name, named(path)])),
      ...(first ? { generations } : {}),
    });
    const listeners = new Map();

    const revisionNow = async (document) => {
      try {
        return sha256(await readFile(model.pathOf(document), "utf8"));
      } catch {
        return "";
      }
    };
    const resolved = async (given) => {
      if (typeof given === "string") {
        const [, call, path] = /^<(\w+)\.([\w.]+)>$/.exec(given) ?? [];
        if (call === undefined) return named(given);
        if (call === "now") return revisionNow(path);
        return path.split(".").reduce((from, key) => from?.[key], last[call]);
      }
      if (given === null || typeof given !== "object") return given;
      if (Array.isArray(given)) return Promise.all(given.map(resolved));
      if ("times" in given) return given.repeat.repeat(given.times);
      const entries = Object.entries(given).map(async ([key, each]) => [key, await resolved(each)]);
      return Object.fromEntries(await Promise.all(entries));
    };

    const call = async (step) => {
      const given = await resolved(step.params ?? {});
      const params = PARAMS[step.call]?.parse(given) ?? given;
      const checks = step.checks ?? ["authorize", "judged"];
      const authorize = checks.includes("authorize") ? () => asked("authorize") : undefined;
      const judged = checks.includes("judged") ? () => asked("judged") : undefined;
      const caller = { principalId: "casey", read: () => asked("read"), write: () => asked("write") };
      switch (step.call) {
        case "get":
          return model.get(authorize, params.flatSchema);
        case "set":
          return model.set(params, authorize, judged);
        case "apply":
          return model.apply(params, authorize);
        case "saveJudgedRule":
          return model.saveJudgedRule(params, authorize);
        case "read":
          return model.read(params.document);
        case "announce":
          return void (await model.announce(params.document));
        case "operatorStatus":
          return model.operatorStatus();
        case "about":
          return { config: model.pathOf("config"), permissions: model.pathOf("permissions"), canApply: model.canApply };
        default: {
          const [, method] = step.call.split("drafts.");
          const contract = WORKFLOW_DRAFT_METHOD_CONTRACTS[`workflowDrafts.${method}`];
          const parsed = contract.params.parse(params);
          return method === "open"
            ? model.workflowDrafts.open(parsed.workflowId, caller)
            : model.workflowDrafts[method](parsed, caller);
        }
      }
    };

    const played = async (list, inside) => {
      const out = [];
      for (const step of list) {
        clock.advance(1000);
        if (step.files) {
          await put(dir, step.files, named);
          await wrote();
        } else if (step.provider) provider = { ...provider, ...step.provider };
        else if (step.listen) {
          const name = step.listen;
          listeners.set(
            name,
            model.onChange((change) => log.push({ heard: name, change: told(change) })),
          );
        } else if (step.silence) listeners.get(step.silence)();
        else {
          const above = { log, counts, on };
          ({ log, counts, on } = { log: [], counts: {}, on: step.on ?? {} });
          const entry = { call: step.call ?? "activated" };
          try {
            if (step.activated) {
              const { parsed } = await model.read("config");
              activate(parsed ?? {}, await revisionNow("config"), step.activated.workflows);
            } else {
              const result = await call(step);
              last[step.call] = result;
              if (result !== undefined) entry.result = told(result);
            }
          } catch (error) {
            entry.error = failure(error);
          }
          entry.log = log;
          entry.wrote = await wrote();
          ({ log, counts, on } = above);
          // A step inside a call is told of where it happened.
          if (inside) log.push(entry);
          else out.push(entry);
        }
      }
      return out;
    };
    return shown(await played(steps, false), (text) => unnamed(text.replaceAll(dir, "<dir>")));
  } finally {
    await rm(top, { recursive: true, force: true });
  }
}

/** As JSON, with the folder's name for its path and hashes for long texts. */
export function shown(value, unnamed) {
  const walk = (each) => {
    if (typeof each === "string") {
      const text = unnamed(each);
      return text.length > LONG ? `sha256:${sha256(text)}` : text;
    }
    if (Array.isArray(each)) return each.map(walk);
    if (each === null || typeof each !== "object") return each;
    return Object.fromEntries(Object.entries(each).map(([key, inner]) => [unnamed(key), walk(inner)]));
  };
  return walk(JSON.parse(JSON.stringify(value)));
}
