/**
 * Workflows Orrery writes for one purpose of its own (#2472). Such a definition is only ever recorded
 * in the workflow-version store, for its runs to resume from. No registry or configuration holds it,
 * so no list shows it.
 *
 * Its id is what says so. Anything that can name a recorded id and version could otherwise start it
 * again, so the orchestrator refuses one of these ids on every start but its own kind's. A workflow a
 * person registered under an id that happens to look like one is theirs, and starts as it always did;
 * another definition recorded under that id is not the registered one, and stays refused.
 */
import { sha256 } from "../util/hash.js";

/**
 * `eval-prompt`: the one-step workflow that tests a prompt template, started only as an eval trial.
 * `one-off`: a graph the coordinator wrote for one task (#2444), started only for its approved action.
 */
export type UnlistedWorkflowKind = "eval-prompt" | "one-off";

const UNLISTED = /^orrery-(eval-prompt|one-off)-[0-9a-f]{32}$/;

/** The id for `content`: the same content has the same id, and no other content has it. */
export const unlistedWorkflowId = (kind: UnlistedWorkflowKind, content: string): string =>
  `orrery-${kind}-${sha256(content).slice(0, 32)}`;

/** The id a one-off graph runs under: one approved action's, for exactly the graph with this digest. */
export const oneOffWorkflowId = (actionId: string, graphRevision: string): string =>
  unlistedWorkflowId("one-off", JSON.stringify([actionId, graphRevision]));

export const unlistedWorkflowKind = (id: string): UnlistedWorkflowKind | undefined =>
  UNLISTED.exec(id)?.[1] as UnlistedWorkflowKind | undefined;
