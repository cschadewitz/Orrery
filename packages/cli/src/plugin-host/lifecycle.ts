/** `api.lifecycle` in the plugin host: the real registry checks what plugins register, the daemon asks it here. */
import { LifecycleRegistry, type PluginLifecycleApi } from "@orrery/engine";
import type { DaemonLink } from "./rpc.js";

type Lifecycle =
  { kind: "on"; event: string } | { kind: "gate"; event: string; id?: string | undefined; retainReason?: boolean };

/** One observer or gate, as the daemon registers it again on its side. */
export type RegisteredLifecycle = { registration: number } & Lifecycle;

export class LifecycleHost {
  /** For its checks, limits and seal. Nothing is delivered through it: timeouts and failures are the daemon's. */
  readonly registry = new LifecycleRegistry();
  readonly api: PluginLifecycleApi = Object.freeze<PluginLifecycleApi>({
    on: (event, observer) => this.note({ kind: "on", event }, observer, this.registry.api.on(event, observer)),
    gate: (event, gate, options) =>
      this.note(
        { kind: "gate", event, id: options?.id, retainReason: options?.retainReason === true },
        gate,
        this.registry.api.gate(event, gate, options),
      ),
  });
  /** Observers and gates, by registration number. */
  private readonly functions: ((event: never, ...rest: never[]) => unknown)[] = [];
  private readonly active = new Map<number, RegisteredLifecycle>();
  private reported = false;

  constructor(private readonly link: DaemonLink) {
    type Asked = { registration: number; event: object; current?: unknown };
    const ask = async ({ registration, event }: Asked, ...rest: unknown[]) =>
      (this.functions[registration]! as (...args: unknown[]) => unknown)(deepFreeze(event), ...rest);
    link.answer("lifecycle.observe", async (asked: Asked, { signal }) => void (await ask(asked, signal)));
    link.answer("lifecycle.gate", (asked: Asked, { signal }) => ask(asked, asked.current, signal));
  }

  /** What is registered now. The daemon is told of each that a plugin stops after this. */
  report(): RegisteredLifecycle[] {
    this.reported = true;
    return [...this.active.values()];
  }

  /** Note what the registry has accepted, and return how to stop it. */
  private note(registered: Lifecycle, run: (typeof this.functions)[number], stop: () => void): () => void {
    const registration = this.functions.push(run) - 1;
    this.active.set(registration, { registration, ...registered });
    return () => {
      stop();
      if (this.active.delete(registration) && this.reported) this.link.notify("lifecycle.stop", { registration });
    };
  }
}

/** As the events of the TypeScript daemon are. */
function deepFreeze<T extends object>(value: T): T {
  for (const part of Object.values(value) as unknown[]) if (typeof part === "object" && part) deepFreeze(part);
  return Object.freeze(value);
}
