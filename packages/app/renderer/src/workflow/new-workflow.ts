/**
 * The arithmetic and the one configuration write behind New workflow (#1373), kept out of
 * the sheet so it has a plain test.
 *
 * - **An id is derived from the name until a person types one.** Lower case, runs of
 *   anything else made one hyphen, and checked against the protocol's id pattern and the
 *   ids already taken - registered workflows and never-published drafts - before the
 *   daemon is asked, which refuses a collision again on its own.
 * - **Registering the folder is the Config surface's own write.** When no configured
 *   `workflows` pattern takes the new file, the sheet offers to add the daemon's suggested
 *   pattern: a structured `config.set` insert against the revision just read (comments kept),
 *   then `config.apply`, whose outcome says when a restart is needed.
 */
import type { ConfigApplyResult } from "@orrery/protocol";
import { keepReopenable } from "../first-run/reopen-binding.js";

/** `packages/protocol/src/workflow-drafts.ts`'s workflow id pattern and bound. */
const WORKFLOW_ID = /^[a-z0-9][a-z0-9-]*$/;
const MAX_ID = 128;

export function deriveWorkflowId(name: string): string {
  return name
    .normalize("NFKD")
    .replace(/\p{M}/gu, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, MAX_ID)
    .replace(/-+$/, "");
}

/** Why `id` cannot be used, in a sentence that names it, or undefined when it can. */
export function workflowIdProblem(id: string, taken: ReadonlySet<string>): string | undefined {
  if (id === "") return "Give the workflow an id.";
  if (id.length > MAX_ID) return `An id is at most ${MAX_ID} characters.`;
  if (!WORKFLOW_ID.test(id))
    return "An id is lower-case letters, digits and hyphens, and starts with a letter or digit.";
  if (taken.has(id)) return `A workflow with the id '${id}' already exists.`;
  return undefined;
}

/**
 * A daemon that takes `from: { kind: "starter" }` (#1377): 2.31 on the held configuration branch,
 * so 2.75 on main, since a 2.42-2.74 daemon is main from before that landing (Cal on #1711).
 */
export function startersSupported(daemon: string | undefined): boolean {
  if (daemon === undefined) return false;
  const [major, minor] = daemon.split(".").map(Number);
  if (major === undefined || minor === undefined || Number.isNaN(major) || Number.isNaN(minor)) return false;
  return major > 2 || (major === 2 && minor >= 75);
}

/** A first name for a workflow saved from a one-off run: the task's first line, kept short. */
export function nameFromTask(task: string): string {
  const line = task.trim().split(/\r?\n/, 1)[0]!.trim();
  if (line.length <= 60) return line;
  const cut = line.slice(0, 60);
  return cut.slice(0, cut.lastIndexOf(" ") > 20 ? cut.lastIndexOf(" ") : 60).trimEnd();
}

/** `reopen`: the save was not bound for reopening (#2197), and why; the chrome's notice shows it too. */
export type RegisterOutcome = ({ ok: true; restart: boolean; message: string } | { ok: false; message: string }) & {
  reopen?: string;
};

/** Add `pattern` to the configuration's `workflows` (or, for a starter's templates, `templates`) list and activate it.
 * `expected` holds every step to the connection the asking sheet was opened on. */
export async function registerWorkflowFolder(
  pattern: string,
  key: "workflows" | "templates" = "workflows",
  ...expected: [connection?: string]
): Promise<RegisterOutcome> {
  const config = window.orrery.config;
  const read = await config.get({}, ...expected);
  if (!read.ok) return { ok: false, message: `Could not read the configuration: ${read.error.message}` };
  const parsed = read.result.config.parsed as Record<string, unknown> | undefined;
  const list = Array.isArray(parsed?.[key]) ? (parsed[key] as unknown[]) : undefined;
  if (list?.includes(pattern))
    return activate(read.result.config.revision, read.result.generation?.activeGeneration, ...expected);
  const saved = await config.set(
    {
      document: "config",
      expectedRevision: read.result.config.revision,
      edits: [
        list === undefined
          ? { kind: "set", path: [key], value: [pattern] }
          : { kind: "insert", path: [key], index: list.length, value: pattern },
      ],
    },
    ...expected,
  );
  if (!saved.ok) return { ok: false, message: `Could not add ${pattern} to the configuration: ${saved.error.message}` };
  // Keep a first-run workspace reopenable with this save, as a save in Settings does (#2197).
  // A refusal is shown by the chrome's ReopenNotice, which outlasts the sheet; it is also
  // returned so a caller can announce it.
  const reopen = await keepReopenable(window.orrery.firstRun, saved.result.document);
  const outcome = await activate(
    saved.result.document.revision,
    saved.result.generation?.activeGeneration,
    ...expected,
  );
  return reopen === undefined ? outcome : { ...outcome, reopen };
}

async function activate(
  revision: string,
  generation: string | undefined,
  ...expected: [connection?: string]
): Promise<RegisterOutcome> {
  const apply = window.orrery.config.apply;
  if (!apply || generation === undefined)
    return { ok: false, message: "This daemon cannot apply a configuration change from the app." };
  const result = await apply({ expectedRevision: revision, expectedGeneration: generation }, ...expected);
  if (!result.ok) return { ok: false, message: `The configuration was saved but not applied: ${result.error.message}` };
  return describeApply(result.result);
}

export function describeApply(result: ConfigApplyResult): RegisterOutcome {
  switch (result.outcome) {
    case "invalid":
      return {
        ok: false,
        message: `The configuration was saved but not applied: ${result.validation.errors[0]?.message ?? "it is invalid"}.`,
      };
    case "restart-required":
      return {
        ok: true,
        restart: true,
        message: "The folder was added. Restart the daemon for the configuration to take effect.",
      };
    case "validated":
      // Checked but not activated: the folder is saved, and nothing can be published to it yet.
      return {
        ok: false,
        message: "The folder was saved to the configuration but not applied. Apply the configuration, then try again.",
      };
    case "applied":
    case "unchanged":
      return { ok: true, restart: false, message: "The folder was added to the configuration." };
  }
}
