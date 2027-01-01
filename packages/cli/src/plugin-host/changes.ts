/** What plugins changed while they registered, for the Rust daemon to do the same, and the refusal of later changes. */
import type { AgentHost } from "@orrery/agents";
import { captureRuntimeObjects } from "../plugin-runtime.js";
import { notSupported } from "./rpc.js";

/**
 * Those of `list()` that are new, replaced, or changed in place since this was called, in its order.
 * `changed` begins to observe one of them, and says later whether it changed.
 */
export function changesOf<T extends object>(
  list: () => [key: string, object: T][],
  changed: (object: T) => () => boolean = (object) => captureRuntimeObjects([object]),
): () => T[] {
  const before = new Map(list().map(([key, object]) => [key, { object, changed: changed(object) }]));
  return () =>
    list().flatMap(([key, object]) => {
      const was = before.get(key);
      return was?.object !== object || was.changed() ? [object] : [];
    });
}

/**
 * Whether a host does something else than now. Not whether anything in it changed: a host that a plugin
 * uses has a connection afterwards, and is the daemon's own host still.
 */
export function hostChanged(host: AgentHost): () => boolean {
  const before = surfaceOf(host);
  return () => {
    const now = surfaceOf(host);
    return now.length !== before.length || now.some((part, i) => part !== before[i]);
  };
}

function surfaceOf(host: AgentHost): unknown[] {
  const parts = [host, host.fs, host.fs.bound, host.fs.remoteOwned, host.fs.workspace];
  return [JSON.stringify(host.spec), host.deliversSecrets, ...parts.flatMap((part) => functionsOf(part))];
}

/**
 * Every function and getter of `object`, its class's too, each after its name. What is nearest counts: a method
 * of the class is not there for an object that has something else by its name, such as `undefined`.
 */
function functionsOf(object: object | undefined): unknown[] {
  const found = new Map<string, unknown>();
  for (let at: object | null = object ?? null; at && at !== Object.prototype; at = prototypeOf(at))
    for (const [name, property] of Object.entries(Object.getOwnPropertyDescriptors(at)))
      if (!found.has(name)) found.set(name, property.value ?? Reflect.get(property, "get"));
  return [...found].filter(([, does]) => typeof does === "function").flat();
}

function prototypeOf(object: object): object | null {
  return Object.getPrototypeOf(object) as object | null;
}

/** From now on refuse `methods` of `object`, which plugins know as `owner`. */
export function refuseFromNow<T extends object>(object: T, owner: string, methods: readonly (keyof T & string)[]): T {
  for (const method of methods)
    Object.defineProperty(object, method, {
      value: () => {
        throw notSupported(`${owner}.${method} after the daemon has started`);
      },
    });
  return object;
}
