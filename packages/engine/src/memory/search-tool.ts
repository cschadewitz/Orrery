/**
 * ORCA's `memory_search` tool (#1398, incubating flag `project-memory`; ADR 0012): an agent step
 * asks project memory a question mid-turn. Served as a local MCP server through ORCA's relay, so
 * only to an agent that takes relayed servers; the session gives it only in the live turn and
 * records each call on the step (`agent.permission`, `orca-memory: memory_search`).
 *
 * What it searches is what the step's brief could draw on (`MemorySearchSource`, which `orca
 * serve` scopes like the brief). Bounded: a result limit, a size cap and a deadline per call. A
 * search that fails or runs out of time answers a tool error, and the turn goes on.
 */
import { z } from "zod";
import type { LocalMcpServer } from "@orca/agents";
import {
  MEMORY_SEARCH_LIMIT,
  MEMORY_SEARCH_MAX_LIMIT,
  MEMORY_SEARCH_MAX_QUERY_CHARS,
  type MemorySearchResult,
} from "@orca/core";
import type { MemoryBriefConfig } from "./service.js";

/** The server's name, as the agent sees it. */
export const MEMORY_SEARCH_SERVER = "orca-memory";
export const MEMORY_SEARCH_TOOL = "memory_search";
/** One search's deadline, from the request's arrival. */
export const MEMORY_SEARCH_TIMEOUT_MS = 5_000;

/** Searches what one run's step may be told. Set by `orca serve` with project memory on. */
export type MemorySearchSource = (call: {
  runId: string;
  /** As for the brief: the run's admitted `memory` settings, when it was admitted under some. */
  run?: { memory?: MemoryBriefConfig | undefined } | undefined;
  query: string;
  limit?: number | undefined;
  signal: AbortSignal;
}) => Promise<MemorySearchResult>;

const ArgsSchema = z
  .object({
    query: z.string().min(1).max(MEMORY_SEARCH_MAX_QUERY_CHARS),
    limit: z.number().int().min(1).max(MEMORY_SEARCH_MAX_LIMIT).optional(),
  })
  .strict();

/** The local server for one session of run `runId`. */
export function memorySearchServer(
  search: (query: string, limit: number | undefined, signal: AbortSignal) => Promise<MemorySearchResult>,
  options: { timeoutMs?: number } = {},
): LocalMcpServer {
  return {
    name: MEMORY_SEARCH_SERVER,
    serverInfo: { name: "orca-memory", version: "1" },
    instructions:
      "ORCA's project memory: notes people and earlier work left for this project. Search it when a " +
      "convention, preference or earlier decision may bear on what you are doing.",
    timeoutMs: options.timeoutMs ?? MEMORY_SEARCH_TIMEOUT_MS,
    tools: [
      {
        name: MEMORY_SEARCH_TOOL,
        description:
          "Search ORCA's project memory for notes about this work: conventions, preferences, lessons and " +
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
      },
    ],
    async call(_tool, args, signal) {
      const parsed = ArgsSchema.safeParse(args);
      if (!parsed.success)
        return {
          content: [
            {
              type: "text",
              text: `memory_search takes {"query": text of 1 to ${MEMORY_SEARCH_MAX_QUERY_CHARS} characters, "limit"?: 1 to ${MEMORY_SEARCH_MAX_LIMIT}}`,
            },
          ],
          isError: true,
        };
      const found = await search(parsed.data.query, parsed.data.limit, signal);
      return { content: [{ type: "text", text: found.text }] };
    },
  };
}
