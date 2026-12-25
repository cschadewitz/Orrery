/**
 * What a run's log says about files (#2544): the ones it recorded, the paths its agents' file tools
 * wrote, and the folder each step's agent worked in. Kept for the runs asked about last and brought up
 * to date with the new events only, so a page of a long run does not read its log again.
 *
 * A path counts as written when the call that names it is of a kind that writes (`edit`, `create`)
 * and says it completed. That is the agent's word. Whether there is such a file is looked at later.
 */
import type { OrreryEvent } from "@orrery/core";
import type { EventStore } from "@orrery/store";
import { filesOfEvent, type FoundFile } from "../run-files.js";

export interface RunLog {
  /** The last event this knows. */
  through: number;
  /** Oldest first. */
  recorded: FoundFile[];
  /** Step, path as the tool named it, and the last event that said so. */
  written: Map<string, { stepRunId: string; path: string; seq: number }>;
  /** Where each step's agent worked, by step. */
  folders: Map<string, { hostId: string; cwd: string }>;
  /** Some files were not kept. */
  full: boolean;
}

interface ToolUpdate {
  seq: number;
  call: string;
  stepRunId: string;
  kind: string | undefined;
  status: string | undefined;
  locations: readonly string[] | undefined;
}

const WRITES: ReadonlySet<string | undefined> = new Set(["edit", "create"]);
/** The most files kept for one run, and the most runs kept. */
export const MAX_FILES = 20_000;
const MAX_RUNS = 8;

export class RunLogs {
  private readonly kept = new Map<string, { log: RunLog; open: Map<string, ToolUpdate>; busy: Promise<unknown> }>();

  constructor(private readonly events: () => Pick<EventStore, "readRange" | "lastSeq">) {}

  /** The log as it is now. What is answered does not change; a later call answers another. */
  async read(runId: string): Promise<RunLog> {
    const entry = this.kept.get(runId) ?? { log: empty(), open: new Map(), busy: Promise.resolve() };
    this.kept.delete(runId);
    this.kept.set(runId, entry);
    for (const oldest of this.kept.keys()) {
      if (this.kept.size <= MAX_RUNS) break;
      this.kept.delete(oldest);
    }
    // One at a time: two updates from the same place would count events twice.
    const reading = entry.busy.then(async () => (entry.log = await this.update(runId, entry.log, entry.open)));
    entry.busy = reading.catch(() => {});
    return reading;
  }

  private async update(runId: string, log: RunLog, open: Map<string, ToolUpdate>): Promise<RunLog> {
    const events = this.events();
    const through = (await events.lastSeq(runId)) ?? -1;
    if (through <= log.through) return log;
    const news = { since: log.through, before: through + 1 };
    const recorded: FoundFile[] = [];
    const opened: { seq: number; stepRunId: string; hostId: string; cwd: string }[] = [];
    const tools: ToolUpdate[] = [];
    // `match` takes what is wanted of an event and keeps none: agent output is the bulk of a log.
    const take = (from: (event: OrreryEvent) => void) => (event: OrreryEvent) => {
      from(event);
      return false;
    };
    const media = (event: OrreryEvent) => void recorded.push(...filesOfEvent(event, undefined));
    await events.readRange(runId, {
      ...news,
      types: ["artifact.recorded", "agent.session.opened"],
      match: take((event) => {
        if (event.type !== "agent.session.opened") return media(event);
        const { stepRunId, hostId, cwd } = event.payload;
        opened.push({ seq: event.seq, stepRunId, hostId, cwd });
      }),
    });
    const updates = { ...news, types: ["agent.update"] };
    await events.readRange(runId, { ...updates, recordHolds: '"media"', match: take(media) });
    await events.readRange(runId, {
      ...updates,
      recordHolds: '"toolCallId"',
      match: take((event) => {
        if (event.type !== "agent.update" || event.payload.update.toolCallId === undefined) return;
        const { stepRunId, update } = event.payload;
        const { toolCallId, toolKind: kind, status, locations } = update;
        const call = JSON.stringify([stepRunId, toolCallId]);
        tools.push({ seq: event.seq, call, stepRunId, kind, status, locations });
      }),
    });

    // A store may give the newest first.
    const inOrder = <T extends { seq: number }>(found: T[]): T[] => found.sort((a, b) => a.seq - b.seq);
    const next: RunLog = {
      through,
      recorded: [...log.recorded, ...inOrder(recorded)],
      written: new Map(log.written),
      folders: new Map(log.folders),
      full: log.full,
    };
    if (next.recorded.length > MAX_FILES) {
      next.recorded = next.recorded.slice(-MAX_FILES);
      next.full = true;
    }
    for (const { stepRunId, hostId, cwd } of inOrder(opened)) next.folders.set(stepRunId, { hostId, cwd });
    for (const update of inOrder(tools)) {
      const before = open.get(update.call);
      const now = {
        ...update,
        kind: update.kind ?? before?.kind,
        status: update.status ?? before?.status,
        locations: update.locations ?? before?.locations,
      };
      if (now.status === "completed" || now.status === "failed") open.delete(update.call);
      else open.set(update.call, now);
      if (now.status !== "completed" || !WRITES.has(now.kind)) continue;
      for (const path of now.locations ?? []) {
        const key = JSON.stringify([now.stepRunId, path]);
        if (next.written.size >= MAX_FILES && !next.written.has(key)) next.full = true;
        else next.written.set(key, { stepRunId: now.stepRunId, path, seq: now.seq });
      }
    }
    return next;
  }
}

const empty = (): RunLog => ({ through: -1, recorded: [], written: new Map(), folders: new Map(), full: false });
