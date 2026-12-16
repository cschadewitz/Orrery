/**
 * Keeps a first-run workspace reopenable after a Config save (#1192).
 *
 * Reopening refuses a saved configuration that differs from the one last bound for reopening, and
 * Config used to leave that bind to a separate, unannounced step in Project setup. After a save of
 * the selected first-run workspace's own configuration, this runs the same review and bind that
 * step does, through main, for exactly the revision Config just saved. Main keeps every check: the
 * live owner, the first-run shape, the receipt and the revision. Nothing here starts an agent,
 * grants a permission or binds any other revision.
 */
import type { FirstRunBridge } from "../../../src/first-run-contract.js";

export type ReopenBinding = { state: "binding" } | { state: "bound" } | { state: "refused"; reason: string };

/**
 * A workspace's config names: a workspace set up before the rename keeps its old name (#2192).
 * Main's review still requires the exact path the workspace's receipt was bound under.
 */
const CONFIG_NAMES = ["orrery.config.yaml", "orca.config.yaml"]; // rename-keep: app workspaces set up before the rename

/** Config's own path for a workspace, on either separator; the daemon reports the joined path. */
export function isWorkspaceConfig(configPath: string, workspace: string): boolean {
  return CONFIG_NAMES.some((name) => configPath === `${workspace}/${name}` || configPath === `${workspace}\\${name}`);
}

/**
 * Binds the saved revision when, and only when, it is the selected first-run workspace's unbound
 * configuration. Returns undefined when there is nothing to bind: no first-run bridge, another
 * workspace's configuration, or a save that left the bound bytes unchanged.
 */
export async function bindSavedConfigurationForReopening(
  bridge: FirstRunBridge | undefined,
  saved: { revision: string; path: string },
): Promise<Exclude<ReopenBinding, { state: "binding" }> | undefined> {
  if (!bridge?.reviewConfiguration || !bridge.bindConfiguration) return undefined;
  const status = await bridge.status();
  // Unknown is not "nothing to do": say so, rather than let a restart find out.
  if (!status.ok)
    return {
      state: "refused",
      reason: `Project setup could not say whether this workspace needs it. ${status.error.message}`,
    };
  if (
    status.result.state !== "selection-required" ||
    !status.result.changedConfiguration ||
    !isWorkspaceConfig(saved.path, status.result.changedConfiguration.workspace)
  )
    return undefined;
  const review = await bridge.reviewConfiguration();
  if (!review.ok) return { state: "refused", reason: review.error.message };
  if (review.result.state !== "configuration-review")
    return { state: "refused", reason: "Project setup did not return a review of the saved configuration." };
  if (review.result.review.revision !== saved.revision) {
    // Something else changed the file after this save. Bind nothing that was not the reviewed save.
    await bridge.cancelConfigurationReview?.();
    return {
      state: "refused",
      reason: "The configuration file changed again after this save, so it was not bound.",
    };
  }
  const bound = await bridge.bindConfiguration(review.result.review.id);
  if (!bound.ok) return { state: "refused", reason: bound.error.message };
  return { state: "bound" };
}

/**
 * The same bind for a configuration save made outside Settings (#2197): the Agents policy panel, or
 * New workflow and New template registering their folder. Settings shows its own notice; these
 * callers have one line to say it in. Returns that line when the save could not be bound, and
 * undefined when it was bound or there was nothing to bind.
 */
export async function keepReopenable(
  bridge: FirstRunBridge | undefined,
  saved: { revision: string; path: string },
): Promise<string | undefined> {
  let result: Exclude<ReopenBinding, { state: "binding" }> | undefined;
  try {
    result = await bindSavedConfigurationForReopening(bridge, saved);
  } catch {
    result = { state: "refused", reason: "Project setup did not answer, so it is unknown whether this was bound." };
  }
  if (result?.state !== "refused") {
    // Bound, or nothing left to bind: an earlier refusal no longer applies.
    if (result?.state === "bound") setReopenRefusal(undefined);
    return undefined;
  }
  const line = `Saved, but not bound for reopening: ${result.reason} Before quitting, open Settings, then Dedicated project setup, and choose Review saved configuration for reopening, then bind it.`;
  setReopenRefusal(line);
  return line;
}

/*
 * The last refused bind of a save made outside Settings, held for the window rather than for the
 * screen that saved it, so the chrome's notice (`ReopenNotice`) keeps saying it after the sheet
 * closes, a success message replaces the sheet's text, or the person navigates away (#2197).
 * Cleared by a later bind or by the person dismissing it.
 */
let refusal: string | undefined;
const listeners = new Set<() => void>();

export function setReopenRefusal(next: string | undefined): void {
  if (next === refusal) return;
  refusal = next;
  for (const listener of listeners) listener();
}

export function reopenRefusal(): string | undefined {
  return refusal;
}

export function subscribeReopenRefusal(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}
