// A folder with a configuration, the real ConfigModel and the engine's real ConfigurationGenerations over
// it, asked through the daemon's method table as a client asks it. config-workspace.mjs has the same model
// with generations that only say what a script tells them to; here what is saved really becomes active.
// crates/orrery-server/tests/it/activations.rs plays the same scripts.
//
//   { files, started?, numbered?, steps }
//
// `files` is the folder by path. The daemon starts from no configuration, as an app's first one does, or
// from the file there is when it is `started`. A step is one of
//
//   { files }                 changes files as if by hand; `null` removes one
//   { call: [method, params] }
//   { provenance: workflow }  what a run of that workflow of the active generation is recorded to come from
//
// In the params "<active>" is the active generation, and "<saved>" the revision of the file as it is. In
// params and answers "<generation N>" is the Nth generation that the engine kept, the first being the one
// it started with. A template's catalog has that id in its revisions, so a script about templates has its
// digests `numbered`: "<digest N>" is the Nth that an answer gave, each answer's fields read in order of
// their names. A time of now, which the history of a template has, is "<now>".
import { mkdir, mkdtemp, readdir, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { FakeClock, loadTemplates, loadWorkflows, parseOrreryConfig, sha256 } from "@orrery/core";
import { dispatch, methodsFor } from "@orrery/daemon";
import { InMemoryWorkflowVersionStore } from "@orrery/store";
import { parse } from "../../../packages/daemon/node_modules/yaml/dist/index.js";
import { ConfigModel } from "../../../packages/daemon/src/config-model.js";
import { ConfigurationGenerations } from "../../../packages/engine/src/configuration-generation.js";
import { launchProvenance } from "../../../packages/engine/src/configuration-provenance.js";

export const CONFIG = "orrery.config.yaml";
export const TARGET = { workspaceId: "workspace", instanceId: "daemon" };
const DIGEST = /\b[0-9a-f]{64}\b/g;
const TIME = /\b\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g;
const HOUR = 3_600_000;

/** Every file below `root` by its path, but for the locks. */
async function tree(root) {
  const found = {};
  for (const entry of await readdir(root, { recursive: true, withFileTypes: true })) {
    if (!entry.isFile() || entry.name.endsWith(".lock")) continue;
    const path = join(entry.parentPath, entry.name);
    found[path.slice(root.length + 1)] = await readFile(path, "utf8");
  }
  return found;
}

function changes(before, after) {
  const removed = Object.keys(before).filter((path) => !(path in after));
  return {
    ...Object.fromEntries(removed.map((path) => [path, null])),
    ...Object.fromEntries(Object.entries(after).filter(([path, text]) => before[path] !== text)),
  };
}

/** The two schemas of `config.get` are compared by the vectors of `config/schema`. */
function shorten({ schema, formSchema, ...result }) {
  return { ...result, schemas: [typeof schema, typeof formSchema] };
}

export async function open({ files, started = false, numbered = false }) {
  const dir = await realpath(await mkdtemp(join(tmpdir(), "orrery-vectors-")));
  const put = async (files) => {
    for (const [path, text] of Object.entries(files)) {
      const at = join(dir, path);
      if (text === null) await rm(at);
      else {
        await mkdir(dirname(at), { recursive: true });
        await writeFile(at, text);
      }
    }
  };
  await put(files);

  const kept = new Map();
  const generations = new ConfigurationGenerations({
    store: {
      getGeneration: async (id) => kept.get(id),
      putGeneration: async (id, snapshot) => void kept.set(id, snapshot),
    },
    workflows: new InMemoryWorkflowVersionStore(),
    loadAssets: async (config) => ({
      workflows: (await loadWorkflows(config.workflows, dir)).list(),
      templates: (await loadTemplates(config.templates, dir)).list(),
    }),
    admission: { validateStartRun: async () => {}, startRun: async () => "unused" },
  });
  const revision = async () => {
    const text = await readFile(join(dir, CONFIG), "utf8").catch(() => undefined);
    return text === undefined ? "" : sha256(text);
  };
  await generations.initialize(parseOrreryConfig(started ? parse(files[CONFIG]) : {}), started ? await revision() : "");
  const clock = new FakeClock(Date.UTC(2026, 0, 2, 3, 4, 5, 6));
  const model = new ConfigModel({ configDir: dir, generations, clock });
  const heard = [];
  model.onChange((change) => heard.push(structuredClone(change)));
  // The methods that write are there for a daemon that drives runs. None of these asks its control model.
  const context = {
    orreryVersion: "0.1.0-test",
    capabilities: ["runs.control"],
    identity: TARGET,
    config: model,
    control: {},
  };

  const digests = [];
  /** Numbers the digests that a value has and no answer had before. */
  const number = (value) => {
    if (typeof value === "string") {
      for (const [digest] of value.matchAll(DIGEST)) if (!digests.includes(digest)) digests.push(digest);
    } else if (Array.isArray(value)) value.forEach(number);
    else if (value !== null && typeof value === "object")
      for (const key of Object.keys(value).sort()) {
        number(key);
        number(value[key]);
      }
  };
  const named = (text) =>
    [...kept.keys()]
      .reduce((text, id, index) => text.replaceAll(id, `<generation ${index + 1}>`), text)
      .replaceAll(dir, "<dir>")
      .replace(DIGEST, (digest) => (digests.includes(digest) ? `<digest ${digests.indexOf(digest) + 1}>` : digest))
      .replace(TIME, (time) => (Math.abs(Date.now() - Date.parse(time)) < HOUR ? "<now>" : time));
  /** A value with the names for what no two runs have the same. */
  const told = (value) => JSON.parse(named(JSON.stringify(value)));
  const answered = (value) => {
    if (numbered) number(JSON.parse(JSON.stringify(value)));
    return told(value);
  };
  const resolved = async (params) => {
    const ids = [...kept.keys()];
    const text = JSON.stringify(params)
      .replace(/<generation (\d+)>/g, (_, count) => ids[count - 1])
      .replace(/<digest (\d+)>/g, (_, count) => digests[count - 1]);
    const active = generations.current.snapshot.id;
    return JSON.parse(text.replaceAll("<active>", active).replaceAll("<saved>", await revision()));
  };
  let seen = await tree(dir);
  return {
    put: async (files) => {
      await put(files);
      seen = await tree(dir);
    },
    resolved,
    told,
    /** The daemon's own answer to a client, and what is written down of the call. */
    async call(method, params) {
      heard.length = 0;
      clock.advance(1000);
      const request = { kind: "request", id: 1, method, params };
      const { ok, result, error } = await dispatch(JSON.stringify(request), methodsFor(context), context);
      const now = await tree(dir);
      const wrote = changes(seen, now);
      seen = now;
      const answer = ok ? { result: method === "config.get" ? shorten(result) : result } : { error };
      return { answer: ok ? { ok, result } : { ok, error }, step: answered({ ...answer, heard, wrote }) };
    },
    provenance(id) {
      const { current } = generations;
      return answered({ provenance: launchProvenance(current, current.workflows.get(id), {}, {}) });
    },
    close: () => rm(dir, { recursive: true, force: true }),
  };
}

export async function play({ steps, ...given }) {
  const daemon = await open(given);
  try {
    const out = [];
    for (const { files, call, provenance } of steps) {
      if (files) await daemon.put(files);
      else if (provenance) out.push(daemon.provenance(provenance));
      else out.push((await daemon.call(call[0], await daemon.resolved(call[1]))).step);
    }
    return out;
  } finally {
    await daemon.close();
  }
}
