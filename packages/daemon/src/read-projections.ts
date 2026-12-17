/**
 * The one projection of a daemon's read models onto the bounded rows other devices read (#2005,
 * tracking #2002; shared with the `mobile.*` facade of #472).
 *
 * `@orrery/protocol`'s read-projections.ts says what a run row, a step row and an attention item
 * are on the wire. This module is the daemon's half: it turns what a caller's own guarded reads
 * returned (`runs.list`, `runs.get`, `inputs.list`, `agents.list`) into those rows. A read facade
 * makes the reads as its caller and hands the results here; it never builds a row itself, so the
 * dashboard and the mobile companion cannot each grow a copy that drifts. The rows carry the
 * dashboard's fields beside the shared ones; a family that does not name them drops them when it
 * validates a row with its own schema.
 *
 * The coordinator workstream adds operator reads this adapter can take its rows from instead
 * (#1882: a status filter on the `runs` collection, `inputs` without a run id, an agents
 * collection). Until they exist the rows come from the read models named above.
 *
 * It is an allowlist in two steps, and both are closed:
 *
 * 1. **What is read of a source** is one of the `*Facts` schemas below. A field a schema does not
 *    name is dropped before any code here sees it: a run's variables, its workspace, an error's
 *    message and details, a gate's question, options and context, an artifact, an agent's
 *    command. So nothing in this module can copy one into a row by mistake.
 * 2. **What a row holds** is built field by field and then parsed with the wire schema.
 *
 * What a row never holds, whatever the source says: launch variables, prompts, agent output, tool
 * arguments, artifact bodies or references, gate questions, options and answer values, paths,
 * configuration, and error text. A failure is its code when that is a machine word and `UNKNOWN`
 * otherwise. Text a person wrote reaches a row in one place, a run's title, and is cut to length
 * and stripped of characters that could reorder or hide it.
 *
 * It makes no read and no authorization decision: both are the caller's, made before the facts
 * arrive here. It imports nothing that serves a request.
 *
 * It also holds the coalescing the families' invalidations share ({@link ChangeCoalescer}, #2007):
 * how often a changed row may be announced. That too decides nothing about who is told.
 */
import { z } from "zod";
import {
  AgentHealthStateSchema,
  DashboardAgentSchema,
  DashboardAttentionItemSchema,
  DashboardLiveSessionSchema,
  DashboardRunSchema,
  DisplayStatusSchema,
  InputKindSchema,
  PROJECTION_ID_LENGTH,
  PROJECTION_MAX_PAGE_SIZE,
  PROJECTION_NAME_LENGTH,
  PROJECTION_PACKET_BYTES,
  PROJECTION_SUMMARY_LENGTH,
  type DashboardAgent,
  type DashboardAgentRef,
  type DashboardAttentionItem,
  type DashboardLiveSession,
  type DashboardRun,
  type DashboardRunStep,
  type ProjectionFailure,
} from "@orrery/protocol";

/** What is read of an error: its code. Never the message or the details. */
const ErrorFacts = z.object({ code: z.string() });

/** What is read of a run row (`RunSummaryView`). */
export const RunFacts = z.object({
  id: z.string(),
  /** What `runs.list` calls the run: its work item's or request's title, else its workflow id. */
  name: z.string(),
  workflowId: z.string(),
  status: DisplayStatusSchema,
  createdAt: z.string(),
  startedAt: z.string().optional(),
  finishedAt: z.string().optional(),
  waitingOn: z.string().optional(),
  waitingSince: z.string().optional(),
  parentRunId: z.string().optional(),
  origin: z.object({ workspaceId: z.string(), runId: z.string(), stepRunId: z.string().optional() }).optional(),
  agentId: z.string().optional(),
  error: ErrorFacts.optional(),
  /** Read only to tell that a run is a simulation. Nothing of it is kept. */
  dryRun: z.object({}).optional(),
  /** Present when the read was asked for `operations`: the run's last event. */
  operations: z.object({ lastSeq: z.number(), lastActivityAt: z.string() }).optional(),
});
export type RunFacts = z.infer<typeof RunFacts>;

/** What is read of a step attempt (`StepView`). */
export const StepFacts = z.object({
  id: z.string(),
  nodeId: z.string(),
  nodeType: z.string(),
  attempt: z.number(),
  iteration: z.number().optional(),
  status: DisplayStatusSchema,
  waitingOn: z.string().optional(),
  scheduledAt: z.string(),
  startedAt: z.string().optional(),
  finishedAt: z.string().optional(),
  agentId: z.string().optional(),
  error: ErrorFacts.optional(),
});
export type StepFacts = z.infer<typeof StepFacts>;

/** What is read of `runs.get`: the run, its steps in scheduling order, and its position. */
export const RunDetailFacts = z.object({ run: RunFacts, steps: z.array(StepFacts), lastSeq: z.number() });
export type RunDetailFacts = z.infer<typeof RunDetailFacts>;

/** What is read of an open ask (`OpenInputView`): where it is and who it blocks. */
export const InputFacts = z.object({
  id: z.string(),
  kind: InputKindSchema,
  runId: z.string(),
  runName: z.string(),
  stepRunId: z.string(),
  nodeId: z.string().optional(),
  requestedAt: z.string(),
  agent: z.object({ id: z.string(), hostId: z.string() }).optional(),
  live: z.object({ state: z.enum(["pending", "accepting", "expired", "owner-unavailable"]) }).optional(),
});
export type InputFacts = z.infer<typeof InputFacts>;

/** What is read of a configured agent (`AgentView`). */
export const AgentFacts = z.object({
  id: z.string(),
  name: z.string().optional(),
  kind: z.string().optional(),
  hostId: z.string(),
  roles: z.array(z.string()),
  state: AgentHealthStateSchema,
  lastHandshakeAt: z.string().optional(),
  lastError: ErrorFacts.optional(),
});
export type AgentFacts = z.infer<typeof AgentFacts>;

/** What is read of `agents.list`'s session slots: use and cap by agent id. */
export const AgentSlotFacts = z.object({
  limits: z.object({ agents: z.record(z.string(), z.number()) }),
  inUse: z.object({ agents: z.record(z.string(), z.number()) }),
});
export type AgentSlotFacts = z.infer<typeof AgentSlotFacts>;

/** Which host each agent the caller may read about runs on, by agent id. */
export type AgentHosts = ReadonlyMap<string, string>;

/** Bytes kept back from a packet for its envelope, its context, a cursor and the parts' own framing. */
const PACKET_RESERVE_BYTES = 16 * 1024;

/**
 * The bytes one packet's rows may take together. A facade draws every list of one packet from one
 * budget, so the packet stays within {@link PROJECTION_PACKET_BYTES} however long its ids are.
 */
export class RowBudget {
  private left: number;
  constructor(bytes: number = PROJECTION_PACKET_BYTES - PACKET_RESERVE_BYTES) {
    this.left = bytes;
  }
  /** Whether `row` still fits, and if so that it is now counted. */
  take(row: unknown): boolean {
    const cost = Buffer.byteLength(JSON.stringify(row)) + 1;
    if (cost > this.left) return false;
    this.left -= cost;
    return true;
  }
}

/**
 * What changed, held until it may be announced: the coalescing every read family's invalidations
 * share (#2007; `mobile.invalidated` of #472 is the other user).
 *
 * A change is offered under a key (a run, a collection). The first change of a key is due at
 * once; every later one inside `intervalMs` of the last release is merged into one entry, due
 * when the interval ends. So a key is released at most once per interval however fast it
 * changes, and a burst costs two releases: its first change, and the rest together.
 *
 * It is bounded and it has no clock: at most `maxKeys` keys are held or remembered at a time
 * (`offer` answers `false` past that, and the caller decides what a dropped change costs), and
 * the caller passes the time and asks when the next entry is due, so a test drives it with a
 * number.
 */
export class ChangeCoalescer<T> {
  private readonly held = new Map<string, { value: T; due: number }>();
  /** When each key was last released, kept only while that still delays its next release. */
  private readonly released = new Map<string, number>();

  constructor(
    private readonly intervalMs: number,
    private readonly maxKeys: number,
    /** Fold a later change of a key into the one already held. */
    private readonly merge: (held: T, next: T) => T,
  ) {}

  /** Keys held and not yet released. */
  get size(): number {
    return this.held.size;
  }

  /** What is held under `key` and not yet released, if anything. */
  get(key: string): T | undefined {
    return this.held.get(key)?.value;
  }

  /** Hold `value` under `key`. `false`: the coalescer is full and the change was not taken. */
  offer(key: string, value: T, now: number): boolean {
    const entry = this.held.get(key);
    if (entry) {
      entry.value = this.merge(entry.value, value);
      return true;
    }
    this.forget(now);
    const last = this.released.get(key);
    if (last === undefined && this.held.size + this.released.size >= this.maxKeys) return false;
    this.held.set(key, { value, due: last === undefined ? now : Math.max(now, last + this.intervalMs) });
    return true;
  }

  /** Remove and answer every entry due at `now`, oldest key first. Each key's interval starts again. */
  take(now: number): [key: string, value: T][] {
    const out: [string, T][] = [];
    for (const [key, entry] of this.held) {
      if (entry.due > now) continue;
      this.held.delete(key);
      this.released.set(key, now);
      out.push([key, entry.value]);
    }
    this.forget(now);
    return out;
  }

  /** When the earliest held entry is due, or `undefined` when nothing is held. */
  nextDue(): number | undefined {
    let next: number | undefined;
    for (const entry of this.held.values()) if (next === undefined || entry.due < next) next = entry.due;
    return next;
  }

  /** Drop everything held and remembered. */
  clear(): void {
    this.held.clear();
    this.released.clear();
  }

  /** A release older than the interval delays nothing any more. */
  private forget(now: number): void {
    for (const [key, at] of this.released) if (now - at >= this.intervalMs) this.released.delete(key);
  }
}

/** An instant as the wire carries it: UTC, from a timestamp a read model wrote. */
function instant(text: string): string {
  const at = Date.parse(text);
  if (Number.isNaN(at)) throw new TypeError("a read model's timestamp is not an instant");
  return new Date(at).toISOString();
}
const instantOrNone = (text: string | undefined): string | undefined =>
  text === undefined ? undefined : instant(text);

/**
 * Characters that are not part of a title a person can read: C0 and C1 controls, the bidirectional
 * embeddings, overrides and isolates, zero-width characters and the byte-order mark. A title is
 * shown beside other people's rows, so none of these may reorder or hide what follows it.
 */
// eslint-disable-next-line no-control-regex
const UNPRINTABLE = /[\u0000-\u001f\u007f-\u009f\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]/g;

/** A run's public title: one line, without characters that hide or reorder it, cut to length. */
export function publicTitle(name: string): string {
  const clean = name.replace(UNPRINTABLE, " ").replace(/\s+/g, " ").trim();
  if (clean.length <= PROJECTION_SUMMARY_LENGTH) return clean;
  const cut = clean.slice(0, PROJECTION_SUMMARY_LENGTH);
  // Never half of a surrogate pair at the cut.
  return /[\ud800-\udbff]$/.test(cut) ? cut.slice(0, -1) : cut;
}

const FAILURE_CODE = /^[A-Z][A-Z0-9_]{0,79}$/;
/** A failure as a row carries it: the code when it is a machine word, and nothing else of the error. */
export function failureOf(error: { code: string } | undefined): ProjectionFailure | undefined {
  if (error === undefined) return undefined;
  return { code: FAILURE_CODE.test(error.code) ? error.code : "UNKNOWN" };
}

const WORD = /^[a-z][a-zA-Z0-9]*(?:[-.][a-zA-Z0-9]+)*$/;
/** A short machine word the engine or a workflow wrote (`human-input`, `agent`), or `other`. */
function word(text: string): string {
  return text.length <= PROJECTION_NAME_LENGTH && WORD.test(text) ? text : "other";
}

const agentRef = (agentId: string, hosts: AgentHosts): DashboardAgentRef => {
  const hostId = hosts.get(agentId);
  return hostId === undefined ? { agentId } : { agentId, hostId };
};

const present = <T extends object>(value: T): T =>
  Object.fromEntries(Object.entries(value).filter(([, member]) => member !== undefined)) as T;

function stepRow(step: StepFacts, hosts: AgentHosts): DashboardRunStep {
  return present({
    stepRunId: step.id,
    nodeId: step.nodeId,
    status: step.status,
    updatedAt: instant(step.finishedAt ?? step.startedAt ?? step.scheduledAt),
    nodeType: word(step.nodeType),
    attempt: step.attempt,
    iteration: step.iteration,
    agent: step.agentId === undefined ? undefined : agentRef(step.agentId, hosts),
    scheduledAt: instant(step.scheduledAt),
    startedAt: instantOrNone(step.startedAt),
    finishedAt: instantOrNone(step.finishedAt),
    waitingOn: step.waitingOn === undefined ? undefined : word(step.waitingOn),
    failure: failureOf(step.error),
  });
}

/** A step that has not finished: where a run that is still going is now. */
const inProgress = (step: StepFacts): boolean => ["running", "waiting", "blocked"].includes(step.status);
const finished = (run: RunFacts): boolean => ["succeeded", "failed", "cancelled"].includes(run.status);

function runFields(run: RunFacts, position: { lastSeq: number; lastActivityAt: string }) {
  return {
    runId: run.id,
    workflowId: run.workflowId,
    status: run.status,
    title: publicTitle(run.name),
    updatedAt: instant(position.lastActivityAt),
    observedSeq: position.lastSeq,
    createdAt: instant(run.createdAt),
    startedAt: instantOrNone(run.startedAt),
    finishedAt: instantOrNone(run.finishedAt),
    parentRunId: run.parentRunId,
    delegatedBy: run.origin === undefined ? undefined : present({ ...run.origin }),
    failure: failureOf(run.error),
  };
}

/**
 * A run as a list shows it, or `undefined` for a row the list read returned without its last
 * event: the run left the read's status filter while the page was taken, and a fresh read of the
 * page would not list it.
 *
 * The list read says which agent the run's latest session is on and what the run waits on, not
 * which step that is, so `currentStep` names no step here and `steps` are `omitted`.
 */
export function runRow(run: RunFacts, hosts: AgentHosts): DashboardRun | undefined {
  if (run.operations === undefined) return undefined;
  const current =
    finished(run) || (run.agentId === undefined && run.waitingOn === undefined)
      ? undefined
      : present({
          agent: run.agentId === undefined ? undefined : agentRef(run.agentId, hosts),
          waitingOn: run.waitingOn === undefined ? undefined : word(run.waitingOn),
          waitingSince: instantOrNone(run.waitingSince),
        });
  return DashboardRunSchema.parse(
    present({
      ...runFields(run, run.operations),
      steps: [],
      artifacts: [],
      detailCompleteness: { steps: "omitted", artifacts: "omitted" },
      currentStep: current,
    }),
  );
}

/**
 * A run with its steps, in scheduling order. A run with more attempts than a list holds, or than
 * `budget` has room for, keeps the latest ones and says `truncated`. `undefined` when the read
 * could not say what the run's last event is (one was appended while it was taken).
 */
export function runDetail(detail: RunDetailFacts, hosts: AgentHosts, budget: RowBudget): DashboardRun | undefined {
  const { run } = detail;
  if (run.operations === undefined) return undefined;
  const kept: DashboardRunStep[] = [];
  for (const step of detail.steps.toReversed()) {
    if (kept.length === PROJECTION_MAX_PAGE_SIZE) break;
    const row = stepRow(step, hosts);
    if (!budget.take(row)) break;
    kept.push(row);
  }
  // The latest attempt that has not finished is where the run is. A finished run is nowhere.
  const at = finished(run) ? undefined : detail.steps.findLast(inProgress);
  const current =
    finished(run) || (at === undefined && run.waitingOn === undefined)
      ? undefined
      : present({
          stepRunId: at?.id,
          nodeId: at?.nodeId,
          agent: at?.agentId === undefined ? undefined : agentRef(at.agentId, hosts),
          waitingOn: run.waitingOn === undefined ? undefined : word(run.waitingOn),
          waitingSince: instantOrNone(run.waitingSince),
        });
  return DashboardRunSchema.parse(
    present({
      ...runFields(run, run.operations),
      steps: kept.reverse(),
      artifacts: [],
      detailCompleteness: {
        steps: kept.length === detail.steps.length ? "complete" : "truncated",
        artifacts: "omitted",
      },
      currentStep: current,
    }),
  );
}

/**
 * An open ask as an attention item. A workflow gate is recorded in the run's log (`durable`) and
 * can be answered whenever a person gets to it. A permission ask or an agent's question is held
 * open with the agent's turn (`live`): it is `expired` once the run's lease has lapsed, and its
 * `owner` is `unavailable` when no process here holds the turn. Neither the question nor an
 * option is read, so `summary` is the run's title.
 */
export function attentionInput(input: InputFacts): DashboardAttentionItem {
  const live = input.live?.state;
  return DashboardAttentionItemSchema.parse(
    present({
      source: input.kind === "permission" ? "permission" : "gate",
      runId: input.runId,
      stepRunId: input.stepRunId,
      requestId: input.id,
      lifetime: live === undefined ? "durable" : "live",
      state: live === "expired" ? "expired" : "pending",
      summary: publicTitle(input.runName),
      openedAt: instant(input.requestedAt),
      owner: live === undefined || live === "pending" || live === "accepting" ? "available" : "unavailable",
      evidence: { completeness: "omitted", artifactIds: [] },
      nodeId: input.nodeId,
      agent: input.agent === undefined ? undefined : { agentId: input.agent.id, hostId: input.agent.hostId },
    }),
  );
}

/** A failed run as an attention item: it will not proceed until a person looks at it. */
export function attentionFailure(run: RunFacts): DashboardAttentionItem {
  return DashboardAttentionItemSchema.parse(
    present({
      source: "failure",
      runId: run.id,
      lifetime: "durable",
      state: "pending",
      summary: publicTitle(run.name),
      openedAt: instant(run.finishedAt ?? run.operations?.lastActivityAt ?? run.createdAt),
      owner: "available",
      evidence: { completeness: "omitted", artifactIds: [] },
      failure: failureOf(run.error),
    }),
  );
}

/** Where an open ask sits in the attention order, which is `inputs.list`'s: longest waiting first, then by id. */
export function compareInputs(
  a: Pick<InputFacts, "requestedAt" | "id">,
  b: Pick<InputFacts, "requestedAt" | "id">,
): number {
  return Date.parse(a.requestedAt) - Date.parse(b.requestedAt) || a.id.localeCompare(b.id);
}

/** A configured agent as a card shows it. Its command, arguments and environment are never read. */
export function agentRow(agent: AgentFacts, slots: AgentSlotFacts | undefined): DashboardAgent {
  const roles = agent.roles.filter((role) => role.length >= 1 && role.length <= PROJECTION_ID_LENGTH);
  const name = agent.name === undefined ? "" : publicTitle(agent.name).slice(0, PROJECTION_NAME_LENGTH);
  const cap = slots && Object.hasOwn(slots.limits.agents, agent.id) ? slots.limits.agents[agent.id] : undefined;
  return DashboardAgentSchema.parse(
    present({
      agentId: agent.id,
      name: name === "" ? undefined : name,
      kind: agent.kind === undefined || word(agent.kind) === "other" ? "custom" : agent.kind,
      hostId: agent.hostId,
      roles: roles.slice(0, PROJECTION_MAX_PAGE_SIZE),
      rolesCompleteness:
        roles.length === agent.roles.length && roles.length <= PROJECTION_MAX_PAGE_SIZE ? "complete" : "truncated",
      health: agent.state,
      lastHandshakeAt: instantOrNone(agent.lastHandshakeAt),
      failure: agent.state === "down" ? failureOf(agent.lastError) : undefined,
      sessions:
        slots === undefined
          ? undefined
          : present({
              inUse: Object.hasOwn(slots.inUse.agents, agent.id) ? slots.inUse.agents[agent.id]! : 0,
              cap,
            }),
    }),
  );
}

/**
 * The steps of one run that are in progress on an agent: each opened a session and has not
 * finished. `waiting` is a turn held open for a person.
 */
export function liveSessions(detail: RunDetailFacts, hosts: AgentHosts): DashboardLiveSession[] {
  const rows: DashboardLiveSession[] = [];
  for (const step of detail.steps) {
    if (step.agentId === undefined || (step.status !== "running" && step.status !== "waiting")) continue;
    rows.push(
      DashboardLiveSessionSchema.parse({
        agent: agentRef(step.agentId, hosts),
        runId: detail.run.id,
        stepRunId: step.id,
        nodeId: step.nodeId,
        status: step.status,
        since: instant(step.startedAt ?? step.scheduledAt),
      }),
    );
  }
  return rows;
}
