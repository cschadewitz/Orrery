/**
 * The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): what a plugin reaches through
 * `api.lifecycle`, and the registry behind it.
 *
 * A plugin is owner code that already runs in the daemon, so it needs no trust record; it gets the
 * same events hooks get, in process, under the same rule. `on(name, observer)` observes an event
 * the bus publishes, after its record is durable, in log order per run. `gate(name, gate)` is
 * asked at a decision point and may only make the decision there stricter (`gates.ts`). A gate
 * name passed to `on`, an observe name passed to `gate`, a reserved or unknown name, are refused
 * with the contract's message. So is a gate on a tool call (`tool.pre`, `permission.request`): only
 * hooks are asked there, and a plugin that guards tool calls has to learn that it does not. There
 * are no matchers here: a plugin filters in its own code.
 *
 * Observers and gates run with their event's default timeout (`hookTimeoutSeconds`); a signal
 * tells them when it ran out. An observer that throws or runs out is reported, by a fixed message
 * that never carries what it threw, and blocks nothing. A gate's `reason` is kept only when it is
 * registered with `retainReason: true` (`gates.ts`). A gate's `id` is at most `HOOK_LIMITS.idChars`.
 * Registration closes when bootstrap has loaded every plugin (`seal`).
 *
 * `api.lifecycle` exists only with the flag on; without it a plugin sees no `lifecycle` at all.
 */
import {
  HOOK_FIXED_EVENTS,
  HOOK_GATE_EVENTS,
  HOOK_LIMITS,
  HOOK_OBSERVE_EVENTS,
  hookEventNameProblem,
  hookTimeoutSeconds,
  type HookEventDecision,
  type HookEventName,
  type HookGateEvent,
  type HookObserveEvent,
} from "@orrery/core";
import type { LifecycleCursor, LifecycleDelivery } from "./cursor.js";
import type { LifecycleEventOf } from "./event.js";
import { runGates, type Gate, type GateFailure, type GateVerdict, type LifecycleGateRunner } from "./gates.js";
import { LIFECYCLE_LIMITS } from "./limits.js";
import type { LifecycleConsumer } from "./subscription.js";

export type LifecycleObserver<E extends HookObserveEvent> = (
  event: LifecycleEventOf<E>,
  signal: AbortSignal,
) => void | Promise<void>;

/** The gates plugins are asked at: all but those on tool calls. */
export type PluginGateEvent = Exclude<HookGateEvent, (typeof HOOK_FIXED_EVENTS)[number]>;

export interface PluginGateOptions {
  /** Names the gate in failure records and step errors; at most `HOOK_LIMITS.idChars` characters. */
  readonly id?: string;
  /**
   * Keep the gate's `reason` with what it decided (a blocked step's error details), redacted by
   * the run's redaction and cut to `HOOK_LIMITS.reasonChars`. Off by default: the reason is dropped.
   */
  readonly retainReason?: boolean;
}

export interface PluginLifecycleApi {
  /** Observe `name`. Returns how to stop. */
  on<E extends HookObserveEvent>(name: E, observer: LifecycleObserver<E>): () => void;
  /** Be asked at `name`'s decision points. Returns how to stop. */
  gate<E extends PluginGateEvent>(name: E, gate: Gate<E>["gate"], options?: PluginGateOptions): () => void;
}

/** An observer that threw or ran out of time. Its event was delivered to the others all the same. */
export interface ObserverFailure {
  readonly event: HookObserveEvent;
  readonly cursor: LifecycleCursor;
  readonly reason: "threw" | "timeout";
  /** Fixed text, never what the observer threw. */
  readonly message: string;
}

export interface LifecycleRegistryOptions {
  /** How long an observer or a gate of `name` may take, in milliseconds. Default: its event's default timeout. */
  readonly timeoutMs?: ((name: HookEventName) => number) | undefined;
  /** Told of each gate failure. */
  readonly gateFailed?: ((failure: GateFailure) => void) | undefined;
  /** Told of each observer failure. */
  readonly observerFailed?: ((failure: ObserverFailure) => void) | undefined;
}

const OBSERVE: ReadonlySet<string> = new Set(HOOK_OBSERVE_EVENTS);
const GATES: ReadonlySet<string> = new Set(HOOK_GATE_EVENTS);
const TOOL_GATES: ReadonlySet<string> = new Set(HOOK_FIXED_EVENTS);

class ObserverTimeout extends Error {}

/** Plugins' observers and gates: the `api.lifecycle` they register through, a bus consumer and a gate runner. */
export class LifecycleRegistry implements LifecycleGateRunner {
  private readonly observers = new Map<HookObserveEvent, LifecycleObserver<HookObserveEvent>[]>();
  private readonly gates = new Map<HookGateEvent, Gate[]>();
  private sealed = false;
  private gateCount = 0;
  readonly api: PluginLifecycleApi;

  constructor(private readonly options: LifecycleRegistryOptions = {}) {
    this.api = Object.freeze({
      on: <E extends HookObserveEvent>(name: E, observer: LifecycleObserver<E>) => this.on(name, observer),
      gate: <E extends PluginGateEvent>(name: E, gate: Gate<E>["gate"], options?: PluginGateOptions) =>
        this.gate(name, gate, options),
    });
  }

  /** Close registration: called once every plugin is loaded. */
  seal(): void {
    this.sealed = true;
  }

  /** Whether any observer is registered: without one, nothing need subscribe to the bus. */
  get observing(): boolean {
    return [...this.observers.values()].some((list) => list.length > 0);
  }

  /** Whether any gate is registered at all. */
  get gating(): boolean {
    return [...this.gates.values()].some((list) => list.length > 0);
  }

  has(name: HookGateEvent): boolean {
    return (this.gates.get(name)?.length ?? 0) > 0;
  }

  decide<E extends HookGateEvent, C extends HookEventDecision<E>>(
    event: LifecycleEventOf<E>,
    current: C,
    signal?: AbortSignal,
  ): Promise<GateVerdict<E, C>> {
    return runGates<E, C>(event, current, this.gatesAt<E>(event.name), {
      timeoutMs: this.timeoutMs(event.name),
      signal,
      failed: this.options.gateFailed,
    });
  }

  /** A copy of the gates registered at `name`, so a gate that unregisters mid-decision changes nothing. */
  private gatesAt<E extends HookGateEvent>(name: HookGateEvent): Gate<E>[] {
    return [...(this.gates.get(name) ?? [])];
  }

  /** The bus consumer that hands each event to its observers, one after another. */
  consumer(): LifecycleConsumer {
    return {
      name: "plugins",
      names: [...this.observers.keys()].filter((name) => this.observers.get(name)!.length > 0),
      deliver: (delivery) => this.deliver(delivery),
    };
  }

  private on<E extends HookObserveEvent>(name: E, observer: LifecycleObserver<E>): () => void {
    this.open();
    if (!OBSERVE.has(name))
      throw new Error(
        GATES.has(name) ? `${name} is a gate: register it with api.lifecycle.gate` : hookEventNameProblem(name),
      );
    if (typeof observer !== "function") throw new Error(`an observer of ${name} is a function`);
    const list = this.observers.get(name) ?? [];
    if (list.length >= LIFECYCLE_LIMITS.observersPerEvent)
      throw new Error(`at most ${LIFECYCLE_LIMITS.observersPerEvent} plugin observers of ${name}`);
    const entry = observer as LifecycleObserver<HookObserveEvent>;
    list.push(entry);
    this.observers.set(name, list);
    return () => void remove(list, entry);
  }

  private gate<E extends PluginGateEvent>(name: E, fn: Gate<E>["gate"], options?: PluginGateOptions): () => void {
    this.open();
    if (!GATES.has(name))
      throw new Error(
        OBSERVE.has(name)
          ? `${name} is an observe event: register it with api.lifecycle.on`
          : hookEventNameProblem(name),
      );
    if (TOOL_GATES.has(name))
      throw new Error(`a plugin's gate is not asked at ${name}: configure a hook there (docs/hooks.md)`);
    if (typeof fn !== "function") throw new Error(`a gate at ${name} is a function`);
    const id = options?.id ?? `plugin-gate-${++this.gateCount}`;
    if (typeof id !== "string" || id.length === 0 || id.length > HOOK_LIMITS.idChars)
      throw new Error(`a gate's id is a non-empty string of at most ${HOOK_LIMITS.idChars} characters`);
    const list = this.gates.get(name) ?? [];
    if (list.length >= LIFECYCLE_LIMITS.gatesPerEvent)
      throw new Error(`at most ${LIFECYCLE_LIMITS.gatesPerEvent} plugin gates at ${name}`);
    const entry: Gate = { id, gate: fn as unknown as Gate["gate"], retainReason: options?.retainReason === true };
    list.push(entry);
    this.gates.set(name, list);
    return () => void remove(list, entry);
  }

  private open(): void {
    if (this.sealed) throw new Error("api.lifecycle takes registrations only while the plugin is registering");
  }

  private timeoutMs(name: HookEventName): number {
    return this.options.timeoutMs?.(name) ?? hookTimeoutSeconds(name).default * 1000;
  }

  private async deliver(delivery: LifecycleDelivery): Promise<void> {
    const name = delivery.event.name as HookObserveEvent;
    for (const observer of [...(this.observers.get(name) ?? [])]) {
      const controller = new AbortController();
      let timer: ReturnType<typeof setTimeout> | undefined;
      try {
        await Promise.race([
          Promise.resolve().then(() =>
            observer(delivery.event as LifecycleEventOf<HookObserveEvent>, controller.signal),
          ),
          new Promise<never>((_, reject) => {
            timer = setTimeout(() => {
              controller.abort(new ObserverTimeout());
              reject(new ObserverTimeout());
            }, this.timeoutMs(name));
          }),
        ]);
      } catch (error) {
        const timeout = error instanceof ObserverTimeout;
        this.options.observerFailed?.({
          event: name,
          cursor: delivery.cursor,
          reason: timeout ? "timeout" : "threw",
          // Never what it threw: that may hold anything, a secret included.
          message: timeout ? `no return within ${this.timeoutMs(name)} ms` : "the observer threw",
        });
      } finally {
        clearTimeout(timer);
      }
    }
  }
}

function remove<T>(list: T[], entry: T): void {
  const at = list.indexOf(entry);
  if (at >= 0) list.splice(at, 1);
}
