// What the app's editors ask of a daemon, as scripts for activations.mjs. The editors are TypeScript and
// stay so: a story drives the real one against the TypeScript daemon, every call that reaches the daemon is
// noted, and the noted calls are the script.
import { inspect, isDeepStrictEqual } from "node:util";
import { open, play, TARGET } from "./activations.mjs";

export function same(actual, expected, what) {
  if (!isDeepStrictEqual(actual, expected)) throw new Error(`${what}: ${inspect(actual)} and not ${inspect(expected)}`);
}

/** A daemon, and the script of what is done to it. */
async function noting(given) {
  const daemon = await open(given);
  const steps = [];
  const told = [];
  let epoch = 1;
  const noted = {
    steps,
    told,
    target: { ...TARGET, epoch },
    /** The app's connection to it, as the editors look at it. */
    bridge: {
      daemonConnection: { read: () => ({ identity: TARGET, epoch }) },
      connection: { read: () => ({ state: "live", methods: noted.methods }) },
    },
    methods: [],
    async ask(method, params = {}) {
      const call = [method, daemon.told(params)];
      const { answer, step } = await daemon.call(method, params);
      steps.push({ call });
      told.push(step);
      return answer;
    },
    async byHand(files) {
      await daemon.put(files);
      steps.push({ files });
    },
    provenance(workflow) {
      steps.push({ provenance: workflow });
      told.push(daemon.provenance(workflow));
      return told.at(-1).provenance;
    },
    /** The app is connected to another daemon from now on. */
    move() {
      epoch += 1;
    },
    close: daemon.close,
  };
  return noted;
}

/** A port that waits until it is let go: `[port, release]`. */
export function held(port) {
  let release;
  const wait = new Promise((resolve) => (release = resolve));
  return [async (...args) => (await wait, port(...args)), release];
}

/** The case of each story, which `tell` plays with a daemon over the story's `given`. */
export async function* scripts(stories, tell) {
  for (const { name, silent = false, given, ...story } of stories) {
    const daemon = await noting(given);
    try {
      await tell(daemon, story);
      // Every editor reads once before anything is done with it.
      same(daemon.steps.length === 1, silent, "whether it asks nothing");
      if (silent) continue;
      const input = { ...given, steps: daemon.steps };
      // The calls alone, without the editor, are answered as it was answered.
      same(await play(input), daemon.told, "the answers");
      yield { name, input };
    } catch (error) {
      throw new Error(`${name}: ${error.message}`, { cause: error });
    } finally {
      await daemon.close();
    }
  }
}
