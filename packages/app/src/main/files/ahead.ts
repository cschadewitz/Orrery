/**
 * Files of a run fetched before anybody asks (#2546), so that they open at once, also after the
 * connection is gone.
 *
 * - **When.** The run finished, or stopped to ask a person. That is heard on the push stream the app
 *   already has for the daemon on screen (`index.ts`); nothing subscribes or polls for it. Machines
 *   the app only watches are left alone, and so is this computer's own daemon, whose files are here.
 * - **Which runs.** One that a window shows, or that this connection's principal started, and the
 *   runs either of them started in turn.
 * - **Which files.** The run's artifacts, and the pictures and recordings its agents returned as
 *   the stream named them, newest first: at most `AHEAD_FILE_MAX_BYTES` each and
 *   `AHEAD_RUN_MAX_BYTES` for the run, never more than the cache may hold. What an agent returned
 *   while the app was not connected is not known here and is fetched when it is opened. A file in a
 *   workspace is never fetched ahead.
 * - **Behind everything else.** One call at a time and only while no other `files.*` call is made or
 *   waits (`lane.ts`), so it holds at most one of the transport's sockets, for at most one piece.
 *   It still shares the line's bandwidth with whatever else is sent while that piece is on its way.
 * - **Not on battery.** Electron says whether the computer runs on battery, and neither how full it is
 *   nor whether the system saves power, so all of the time on battery counts. It says nothing about
 *   a metered network, so **a metered connection is not noticed**.
 */
import {
  ARTIFACTS_LIST_METHOD,
  ArtifactsListResultSchema,
  RUNS_LIST_METHOD,
  RunsListResultSchema,
  type DaemonNotification,
  type FileRef,
  type RunSummaryView,
} from "@orrery/protocol";
import { z } from "zod";
import type { DaemonClient } from "../../client/daemon-client.js";
import { failureOf } from "./transfer.js";

export const AHEAD_FILE_MAX_BYTES = 25 * 1024 * 1024;
export const AHEAD_RUN_MAX_BYTES = 200 * 1024 * 1024;

/** How soon the battery is looked at again while something waits for it. */
const BATTERY_CHECK_MS = 60_000;
/** Runs waiting for their turn: the latest go first, and past this the earliest are left out. */
const MAX_WAITING_RUNS = 50;
/** Bounds on what is held for runs that may never finish while the app is open. */
const MAX_KNOWN = 5_000;
const MAX_MEDIA_PER_RUN = 1_000;
/** How far up from a run the one somebody started is looked for. */
const MAX_PARENTS = 8;

const FINISHED: ReadonlySet<string> = new Set(["run.completed", "run.failed", "run.cancelled"]);
const DiscoverySchema = z.object({ principalId: z.string() });

export interface AheadConnection {
  /** Another one is another connection: what was known about the runs of the last one goes. */
  generation: string;
  client: Pick<DaemonClient, "call">;
}

export interface AheadOptions {
  /** The connection to fetch over now, or `undefined`: none, away, or of this computer. */
  connection(): AheadConnection | undefined;
  /** `RemoteFiles.ahead` and `RemoteFiles.idle`. */
  fetch(ref: FileRef, maxBytes: number): Promise<number>;
  idle<T>(work: (signal: AbortSignal) => Promise<T>): Promise<T>;
  /** Whether a window shows this run. */
  shown(runId: string): boolean;
  /** How much the cache may hold. Nothing: nothing is fetched ahead. */
  cacheBytes(): number;
  onBattery(): boolean;
}

interface Wanted {
  ref: FileRef;
  size: number;
  at: string;
}

type Started = Pick<RunSummaryView, "startedBy" | "parentRunId">;

/** What is known about one connection's runs. */
interface Known {
  generation: string;
  /** Whom the connection's credential is for; `null` once the daemon would not say. */
  principal?: string | null;
  /** Runs that finished or asked and were not dealt with yet, the latest first. */
  waiting: string[];
  /** What the stream named, by run. */
  media: Map<string, Wanted[]>;
  /** Who started a run and what it was started under never change. */
  runs: Map<string, Started>;
  /** The bytes fetched for a run that is shown or was started by the person, its runs included. */
  spent: Map<string, number>;
  /** Files that were fetched, or that will not be. */
  dealtWith: Map<string, true>;
}

/** Sets one entry and lets the oldest go past the bound. */
function hold<V>(map: Map<string, V>, key: string, value: V): void {
  map.delete(key);
  map.set(key, value);
  if (map.size > MAX_KNOWN) map.delete(map.keys().next().value!);
}

export class FetchAhead {
  private known: Known | undefined;
  private working = false;
  /** Woken while at work: what it just stopped for may be over. */
  private again = false;
  private timer: NodeJS.Timeout | undefined;

  constructor(private readonly options: AheadOptions) {}

  /** A frame of the push stream of the daemon on screen. */
  notified({ method, params }: DaemonNotification): void {
    if (method === "agent.update") {
      const media = params.updates.flatMap((update) => update.media ?? []);
      const known = media.length > 0 ? this.current() : undefined;
      if (!known) return;
      const { runId, at } = params;
      const wanted = media.map(({ id, size }) => ({ ref: { kind: "media" as const, runId, mediaId: id }, size, at }));
      hold(known.media, runId, [...(known.media.get(runId) ?? []), ...wanted].slice(-MAX_MEDIA_PER_RUN));
    } else if (method === "input.opened" || (method === "run.changed" && FINISHED.has(params.event))) {
      const known = this.current();
      if (!known) return;
      known.waiting = [params.runId, ...known.waiting.filter((id) => id !== params.runId)].slice(0, MAX_WAITING_RUNS);
      this.wake();
    }
  }

  /** Something that may have held it back changed: the connection, the space, the battery. */
  wake(): void {
    clearTimeout(this.timer);
    this.again = this.working;
    if (this.working) return;
    this.working = true;
    void this.work().finally(() => {
      this.working = false;
      if (this.again) this.wake();
    });
  }

  /**
   * Leaves out what still waits, and may fetch a file again that it fetched before: they are
   * deleted. A piece on its way arrives and is let go of.
   */
  drop(): void {
    this.known &&= { ...this.known, waiting: [], spent: new Map(), dealtWith: new Map() };
    clearTimeout(this.timer);
  }

  /** What is known about the connection as it is now. `undefined`: nothing is fetched ahead for it. */
  private current(): Known | undefined {
    const connection = this.options.connection();
    if (!connection || this.options.cacheBytes() === 0) return undefined;
    if (this.known?.generation !== connection.generation)
      this.known = {
        generation: connection.generation,
        waiting: [],
        media: new Map(),
        runs: new Map(),
        spent: new Map(),
        dealtWith: new Map(),
      };
    return this.known;
  }

  /** Whether to go on for this connection now. On battery it looks again in a while. */
  private mayGoOn(known: Known): boolean {
    if (this.current() !== known) return false;
    if (!this.options.onBattery()) return true;
    clearTimeout(this.timer);
    this.timer = setTimeout(() => this.wake(), BATTERY_CHECK_MS).unref();
    return false;
  }

  private async work(): Promise<void> {
    for (;;) {
      const known = this.current();
      const runId = known?.waiting[0];
      if (!known || runId === undefined || !this.mayGoOn(known)) return;
      known.waiting.shift();
      if (await this.fetchRun(known, runId).catch((error: unknown) => failureOf(error).kind !== "unavailable"))
        continue;
      // It waits for `wake`, unless it finished or asked again meanwhile and waits already.
      if (!known.waiting.includes(runId)) known.waiting.unshift(runId);
      return;
    }
  }

  /** `false`: it was held back and is not done. */
  private async fetchRun(known: Known, runId: string): Promise<boolean> {
    const wantedFor = await this.wantedFor(known, runId);
    if (wantedFor === undefined) return true;
    for (const { ref, size } of await this.filesOf(known, runId)) {
      const key = JSON.stringify(ref);
      if (known.dealtWith.has(key)) continue;
      const spent = known.spent.get(wantedFor) ?? 0;
      const most = Math.min(AHEAD_FILE_MAX_BYTES, AHEAD_RUN_MAX_BYTES - spent, this.options.cacheBytes() - spent);
      if (size > most) continue;
      if (!this.mayGoOn(known)) return false;
      try {
        hold(known.spent, wantedFor, spent + (await this.options.fetch(ref, most)));
      } catch (error) {
        if (["unavailable", "closed"].includes(failureOf(error).kind)) return false;
        // Refused, changed or damaged: that file is not to be had. The others may be.
      }
      hold(known.dealtWith, key, true);
    }
    return true;
  }

  /** The run that is shown or that the person started: this one, or one it was started under. */
  private async wantedFor(known: Known, runId: string): Promise<string | undefined> {
    let id: string | undefined = runId;
    for (let up = 0; id !== undefined && up <= MAX_PARENTS; up += 1) {
      if (this.options.shown(id)) return id;
      const run: Started | undefined = known.runs.get(id) ?? (await this.runOf(known, id));
      const by = run?.startedBy;
      // A hook's call is made in the name of whoever trusted the hook, and nobody waits for it.
      if (by && !(by.via && "hook" in by.via) && by.principalId === (await this.principalOf(known))) return id;
      id = run?.parentRunId;
    }
    return undefined;
  }

  private async runOf(known: Known, runId: string): Promise<RunSummaryView | undefined> {
    const { runs } = await this.ask(known, RUNS_LIST_METHOD, { runIds: [runId], limit: 1 }, RunsListResultSchema);
    const run = runs.find(({ id }) => id === runId);
    if (run) hold(known.runs, runId, run);
    return run;
  }

  private async principalOf(known: Known): Promise<string | null> {
    if (known.principal === undefined)
      known.principal = await this.ask(known, "operator.discover", {}, DiscoverySchema).then(
        ({ principalId }) => principalId,
        (error: unknown) => {
          if (failureOf(error).kind === "unavailable") throw error;
          return null;
        },
      );
    return known.principal;
  }

  /** The run's artifacts, and what its agents returned, newest first. */
  private async filesOf(known: Known, runId: string): Promise<Wanted[]> {
    const { artifacts } = await this.ask(
      known,
      ARTIFACTS_LIST_METHOD,
      { runId, limit: 500 },
      ArtifactsListResultSchema,
    );
    return [
      ...artifacts.map(({ id, size, createdAt }) => ({
        ref: { kind: "artifact" as const, artifactId: id },
        size,
        at: createdAt,
      })),
      ...(known.media.get(runId) ?? []),
    ].sort((a, b) => Date.parse(b.at) - Date.parse(a.at));
  }

  private ask<R>(known: Known, method: string, params: unknown, result: z.ZodType<R>): Promise<R> {
    const connection = this.options.connection();
    if (connection?.generation !== known.generation) return Promise.reject(new Error("The connection changed"));
    return this.options.idle((signal) => connection.client.call(method, params, result, true, signal));
  }
}
