/**
 * What the app's own workspace may be configured as and still be reopened (#2596). The app starts that
 * workspace's daemon itself, so it binds only a configuration that keeps what setup reviewed: the project,
 * this computer and the store beside it. Main refuses anything else when it reviews a saved configuration,
 * and Settings says the same, in the same words, before the save.
 *
 * It reads a parsed file as the person wrote it, so an omitted key means its default. No Node and no schema
 * here: the renderer uses it too.
 */
export type ReopenProblemKey =
  "storeDir" | "provider" | "root" | "hosts" | "plugins" | "folders" | "sample" | "humanInput" | "agents";
export interface ReopenProblem {
  key: ReopenProblemKey;
  /** One sentence: what has to stay as setup wrote it. */
  message: string;
}
const record = (value: unknown): Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
const list = (value: unknown, omitted: readonly unknown[] = []): readonly unknown[] =>
  Array.isArray(value) ? value : omitted;
/** Absolute on either platform, or leaving the app workspace. */
const outside = (path: unknown): boolean =>
  typeof path !== "string" || /^[\\/]/.test(path) || path.split(/[\\/]/).includes("..") || path.includes(":");

/** Every reason the app could not reopen its workspace with `parsed`; empty when it can. */
export function reopenProblems(
  parsed: unknown,
  expected: { project: string; storeDir?: string },
): readonly ReopenProblem[] {
  const config = record(parsed);
  const workspace = record(config["workspace"]);
  const hosts = list(config["hosts"], [{ id: "local", type: "local" }]).map(record);
  const storeDir = expected.storeDir ?? ".orrery";
  const problems: ReopenProblem[] = [];
  const must = (kept: boolean, key: ReopenProblemKey, message: string) => {
    if (!kept) problems.push({ key, message });
  };
  must((config["storeDir"] ?? ".orrery") === storeDir, "storeDir", `The store folder has to stay ${storeDir}.`);
  must(
    (workspace["provider"] ?? "local") === "local" && (workspace["hostId"] ?? "local") === "local",
    "provider",
    "Work has to happen in the project folder on this computer, not in a worktree per work item or on another host.",
  );
  // Another provider names its folder in its own way, and is refused above.
  must(
    (workspace["provider"] ?? "local") !== "local" || workspace["root"] === expected.project,
    "root",
    "The workspace folder has to stay the project chosen in setup. For another project, set up a new app workspace.",
  );
  must(
    hosts.length === 1 && hosts[0]!["id"] === "local" && hosts[0]!["type"] === "local",
    "hosts",
    "This computer has to be the only host.",
  );
  must(list(config["plugins"]).length === 0, "plugins", "Plugins cannot be used.");
  must(
    ![...list(config["workflows"]), ...list(config["templates"])].some(outside),
    "folders",
    "Workflow and prompt folders have to be inside the app workspace.",
  );
  must(
    list(config["workflows"]).includes("first-run/workflow.yaml"),
    "sample",
    "The workflow list has to keep first-run/workflow.yaml.",
  );
  must(
    (record(config["humanInput"])["mode"] ?? "pause") === "pause",
    "humanInput",
    "Human input has to stay on pause.",
  );
  must(
    list(config["agents"]).every((agent) => (record(agent)["hostId"] ?? "local") === "local"),
    "agents",
    "Every agent has to run on this computer.",
  );
  return problems;
}
