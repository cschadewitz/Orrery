/**
 * Orrery's project memory tools for agent steps (experimental flag `project-memory`; ADR 0012),
 * served as one local MCP server (`orrery-memory`) through Orrery's relay, so only to an agent that
 * takes relayed servers. The session answers a call only in the live turn and records each one on
 * the step (`agent.permission`, `orrery-memory: <tool>`). An explicit deny rule for a tool still
 * refuses it (acp-session.ts).
 *
 * - `memory_search` (#1398): asks project memory a question mid-turn. Off unless the owner opts in
 *   (`memory.search`). It searches what the step's brief could draw on. Bounded: a result limit,
 *   a size cap and a deadline per call.
 * - `memory_mark` (#1401): leaves a one-line mark on the record, an `agent.memory.marked` event
 *   on the step. L0: read by consolidation, never by a brief, never an entry.
 * - `memory_propose` (#1401): proposes a note, which always lands as a proposal for a person.
 *   Marks and proposals are off unless the owner opts in (`memory.marks`).
 *
 * Each is a separate opt-in, read from both the run's admitted settings and the live ones, and
 * checked again at every call. Marks and proposals are bounded per turn; over the bound a call
 * answers a tool error. A call that fails or runs out of time answers a tool error, and the turn
 * goes on. What an agent writes is untrusted: bounded, and redacted before it is kept.
 */
import { z } from "zod";
import { ORRERY_MEMORY_SERVER, type LocalMcpServer, type LocalMcpTool, type LocalMcpToolResult } from "@orrery/agents";
import {
  MEMORY_MARK_LABEL_CHARS,
  MEMORY_MARK_LINE_CHARS,
  MEMORY_SEARCH_LIMIT,
  MEMORY_SEARCH_MAX_LIMIT,
  MEMORY_SEARCH_MAX_QUERY_CHARS,
  MemoryKindSchema,
  MemoryTopicSchema,
  type MemoryKind,
  type MemorySearchResult,
} from "@orrery/core";
import type { MemoryBriefConfig } from "./service.js";

/** The server's name, as the agent sees it. */
export const MEMORY_SEARCH_SERVER = ORRERY_MEMORY_SERVER;
export const MEMORY_SEARCH_TOOL = "memory_search";
export const MEMORY_MARK_TOOL = "memory_mark";
export const MEMORY_PROPOSE_TOOL = "memory_propose";
/** One call's deadline, from the request's arrival. */
export const MEMORY_SEARCH_TIMEOUT_MS = 5_000;
/** How many marks, and how many proposals, one turn may leave. */
export const MEMORY_MARKS_PER_TURN = 10;
export const MEMORY_PROPOSALS_PER_TURN = 3;
/** The longest proposed note, and its why. */
export const MEMORY_PROPOSAL_TEXT_CHARS = 1_000;
export const MEMORY_PROPOSAL_WHY_CHARS = 500;

/** A run's admitted `memory` settings, when it was admitted under some. */
export type MemorySearchRun = { memory?: MemoryBriefConfig | undefined } | undefined;

/** A note an agent proposes. */
export interface MemoryProposal {
  kind: MemoryKind;
  text: string;
  why?: string | undefined;
  topic?: string | undefined;
}

/** What steps may do with project memory, set by `orrery serve` with project memory on. */
export interface MemoryToolsSource {
  /** Which tools a session of a run admitted with `run` is offered, as of now. */
  offered(run: MemorySearchRun): { search: boolean; marks: boolean };
  /** One search; `undefined` when search is no longer allowed for the run. */
  search(call: {
    runId: string;
    run: MemorySearchRun;
    query: string;
    limit?: number | undefined;
    signal: AbortSignal;
  }): Promise<MemorySearchResult | undefined>;
  /**
   * One proposal, already redacted; `undefined` when proposals are no longer allowed, `refused`
   * when this run may not propose (it works for nobody). `guard` runs under the journal's lock
   * just before the write and throws to refuse it.
   */
  propose(call: {
    runId: string;
    run: MemorySearchRun;
    agentId: string;
    note: MemoryProposal;
    guard: () => void;
  }): Promise<{ id: string } | { refused: string } | undefined>;
}

/**
 * What one session's server does for each tool it offers. `"off"`: no longer allowed. A write
 * calls `commit` at its last check before it lands, under the store's lock: it throws if the call
 * has ended (nothing is written), and otherwise holds the call open until the write is done, so
 * its answer is what happened.
 */
export interface MemoryToolHandlers {
  search?: (query: string, limit: number | undefined, signal: AbortSignal) => Promise<MemorySearchResult | undefined>;
  mark?: (mark: { label: string; line?: string | undefined }, commit: () => void) => Promise<"recorded" | "off">;
  propose?: (note: MemoryProposal, commit: () => void) => Promise<{ id: string } | { refused: string } | "off">;
}

const SearchArgs = z
  .object({
    query: z.string().min(1).max(MEMORY_SEARCH_MAX_QUERY_CHARS),
    limit: z.number().int().min(1).max(MEMORY_SEARCH_MAX_LIMIT).optional(),
  })
  .strict();
const MarkArgs = z
  .object({
    label: z.string().trim().min(1).max(MEMORY_MARK_LABEL_CHARS),
    line: z.string().max(MEMORY_MARK_LINE_CHARS).optional(),
  })
  .strict();
const ProposeArgs = z
  .object({
    kind: MemoryKindSchema,
    text: z.string().trim().min(1).max(MEMORY_PROPOSAL_TEXT_CHARS),
    why: z.string().max(MEMORY_PROPOSAL_WHY_CHARS).optional(),
    topic: MemoryTopicSchema.optional(),
  })
  .strict();

const SEARCH: LocalMcpTool = {
  name: MEMORY_SEARCH_TOOL,
  description:
    "Search Orrery's project memory for notes about this work: conventions, preferences, lessons and " +
    "earlier decisions. Returns matching notes, best first, each with its kind, trust and age.",
  inputSchema: {
    type: "object",
    properties: {
      query: { type: "string", description: "Words to look for.", maxLength: MEMORY_SEARCH_MAX_QUERY_CHARS },
      limit: {
        type: "integer",
        minimum: 1,
        maximum: MEMORY_SEARCH_MAX_LIMIT,
        description: `How many notes at most (default ${MEMORY_SEARCH_LIMIT}).`,
      },
    },
    required: ["query"],
    additionalProperties: false,
  },
};
const MARK: LocalMcpTool = {
  name: MEMORY_MARK_TOOL,
  description:
    "Leave a short mark on the record for later: something worth remembering about this work, such as a " +
    "correction, a surprise or a decision. Cheap; it does not stop your work. Marks are reviewed later and " +
    `never shown to agents as they are. At most ${MEMORY_MARKS_PER_TURN} per turn.`,
  inputSchema: {
    type: "object",
    properties: {
      label: { type: "string", description: "A few words.", maxLength: MEMORY_MARK_LABEL_CHARS },
      line: { type: "string", description: "One optional line of detail.", maxLength: MEMORY_MARK_LINE_CHARS },
    },
    required: ["label"],
    additionalProperties: false,
  },
};
const PROPOSE: LocalMcpTool = {
  name: MEMORY_PROPOSE_TOOL,
  description:
    "Propose a note for Orrery's project memory: a convention, preference, lesson, rationale or context that " +
    "later work here should know. A person reviews it before any agent is told it. " +
    `At most ${MEMORY_PROPOSALS_PER_TURN} per turn.`,
  inputSchema: {
    type: "object",
    properties: {
      kind: { type: "string", enum: [...MemoryKindSchema.options] },
      text: {
        type: "string",
        description: "The note, as an agent should be told it.",
        maxLength: MEMORY_PROPOSAL_TEXT_CHARS,
      },
      why: { type: "string", description: "Why it holds.", maxLength: MEMORY_PROPOSAL_WHY_CHARS },
      topic: { type: "string", description: "A kebab-case topic, such as test-runner.", maxLength: 64 },
    },
    required: ["kind", "text"],
    additionalProperties: false,
  },
};

const text = (value: string, isError = false): LocalMcpToolResult => ({
  content: [{ type: "text", text: value }],
  ...(isError ? { isError: true } : {}),
});

/** The local server for one session, offering a tool for each handler given. */
export function memoryToolsServer(handlers: MemoryToolHandlers, options: { timeoutMs?: number } = {}): LocalMcpServer {
  const used = { mark: new Map<string, number>(), propose: new Map<string, number>() };
  /** Counts one more use in `turnId`, or says no when the turn has used its bound. */
  const take = (which: "mark" | "propose", turnId: string | undefined, bound: number): boolean => {
    const key = turnId ?? "";
    const count = used[which].get(key) ?? 0;
    if (count >= bound) return false;
    used[which].set(key, count + 1);
    return true;
  };
  const tools = [
    ...(handlers.search ? [SEARCH] : []),
    ...(handlers.mark ? [MARK] : []),
    ...(handlers.propose ? [PROPOSE] : []),
  ];
  return {
    name: MEMORY_SEARCH_SERVER,
    serverInfo: { name: MEMORY_SEARCH_SERVER, version: "1" },
    instructions:
      "Orrery's project memory: notes people and earlier work left for this project." +
      (handlers.search ? " Search it when a convention, preference or earlier decision may bear on your work." : "") +
      (handlers.mark ? " Leave a mark when something is worth remembering; it costs little." : ""),
    timeoutMs: options.timeoutMs ?? MEMORY_SEARCH_TIMEOUT_MS,
    tools,
    async call(tool, args, signal, context) {
      const commit = () => {
        if (signal.aborted) throw new Error("the call ended before it was written");
        context?.committing?.();
      };
      if (tool === MEMORY_SEARCH_TOOL && handlers.search) {
        const parsed = SearchArgs.safeParse(args);
        if (!parsed.success)
          return text(
            `memory_search takes {"query": text of 1 to ${MEMORY_SEARCH_MAX_QUERY_CHARS} characters, "limit"?: 1 to ${MEMORY_SEARCH_MAX_LIMIT}}`,
            true,
          );
        const found = await handlers.search(parsed.data.query, parsed.data.limit, signal);
        return found ? text(found.text) : text("memory search is turned off for this run", true);
      }
      if (tool === MEMORY_MARK_TOOL && handlers.mark) {
        const parsed = MarkArgs.safeParse(args);
        if (!parsed.success)
          return text(
            `memory_mark takes {"label": 1 to ${MEMORY_MARK_LABEL_CHARS} characters, "line"?: up to ${MEMORY_MARK_LINE_CHARS}}`,
            true,
          );
        if (!take("mark", context?.turnId, MEMORY_MARKS_PER_TURN))
          return text(`at most ${MEMORY_MARKS_PER_TURN} marks per turn; this one was not kept`, true);
        const outcome = await handlers.mark(parsed.data, commit);
        return outcome === "off" ? text("marks are turned off for this run", true) : text("marked");
      }
      if (tool === MEMORY_PROPOSE_TOOL && handlers.propose) {
        const parsed = ProposeArgs.safeParse(args);
        if (!parsed.success)
          return text(
            `memory_propose takes {"kind": one of ${MemoryKindSchema.options.join(", ")}, "text": 1 to ${MEMORY_PROPOSAL_TEXT_CHARS} characters, "why"?, "topic"?: kebab-case}`,
            true,
          );
        if (!take("propose", context?.turnId, MEMORY_PROPOSALS_PER_TURN))
          return text(`at most ${MEMORY_PROPOSALS_PER_TURN} proposals per turn; this one was not kept`, true);
        const outcome = await handlers.propose(parsed.data, commit);
        if (outcome === "off") return text("proposals are turned off for this run", true);
        if ("refused" in outcome) return text(outcome.refused, true);
        return text(`proposed as ${outcome.id}; a person reviews it before any agent is told it`);
      }
      return text(`no tool ${tool}`, true);
    },
  };
}

/** A server offering `memory_search` only (#1398). */
export function memorySearchServer(
  search: NonNullable<MemoryToolHandlers["search"]>,
  options: { timeoutMs?: number } = {},
): LocalMcpServer {
  return memoryToolsServer({ search }, options);
}
