/**
 * Sealed verify for feedback triggers (#1852, experimental flag `feedback-triggers`): whether this
 * host binds the verify step's inputs, under the operator's setting
 * `feedbackTriggers.verifyIsolation` (docs/feedback-triggers.md, "Sealed verify").
 *
 * - **Absent** (the default): nothing is asked of the host. Verify runs in a checkout, its evidence
 *   is provisional, and publication holds every push (`verify-provisional`), as before the setting.
 * - **Set**: the host is asked once, with `systemFeedbackVerifyIsolation({ toolchain, scratch })`. It is
 *   available only when that returns what a verify command runs in (Linux, the system's
 *   bubblewrap, every toolchain directory acceptable, a probe that passes). Anything else is
 *   unavailable, with the reason, and the composition gets no `verifyIsolation`: the same as
 *   absent. The reason comes from the same checks run first (`systemBubblewrap`,
 *   `feedbackToolchainProblem`), only to say why; nothing but the host's own answer makes it
 *   available.
 *
 * `orrery serve` decides once, when it starts, and logs the outcome; `orrery triggers status`
 * asks again on this host with the configuration as it reads now. The probe works in a directory
 * of its own under the system's temporary directory, removed when it ends; nothing else is
 * written. Experimental, not a certified guard; available approves no publication.
 */
import type { FeedbackTriggersConfig } from "@orrery/core";
import { systemBubblewrap } from "@orrery/agents";
import { feedbackToolchainProblem, systemFeedbackVerifyIsolation, type FeedbackVerifyIsolation } from "@orrery/engine";

/** What this host offers to bind verify inputs, as `orrery triggers status` reports it. */
export type FeedbackSealedVerify =
  | { state: "absent" }
  | { state: "unavailable"; toolchain: string[]; scratch?: string[]; reason: string }
  | { state: "available"; toolchain: string[]; scratch?: string[]; bubblewrap: string; version: string };

/** The host as the decision sees it. Tests inject one. */
export interface FeedbackSealedVerifyHost {
  platform: NodeJS.Platform;
  bubblewrap(): string | undefined;
  toolchainProblem(path: string): Promise<string | undefined>;
  /** `systemFeedbackVerifyIsolation`: the only source of an available answer. */
  offer(toolchain: readonly string[], scratch: readonly string[]): Promise<FeedbackVerifyIsolation | undefined>;
}

export const SYSTEM_SEALED_VERIFY_HOST: FeedbackSealedVerifyHost = {
  platform: process.platform,
  bubblewrap: () => systemBubblewrap(),
  toolchainProblem: (path) => feedbackToolchainProblem(path),
  offer: (toolchain, scratch) => systemFeedbackVerifyIsolation({ toolchain, scratch }),
};

/**
 * The setting asked of the host: the status, and the isolation the composition gives verify only
 * when it is available.
 */
export async function feedbackSealedVerify(
  settings: FeedbackTriggersConfig | undefined,
  host: FeedbackSealedVerifyHost = SYSTEM_SEALED_VERIFY_HOST,
): Promise<{ status: FeedbackSealedVerify; isolation?: FeedbackVerifyIsolation }> {
  const setting = settings?.verifyIsolation;
  if (!setting) return { status: { state: "absent" } };
  const toolchain = [...setting.toolchain];
  const scratch = [...(setting.scratch ?? [])];
  const named = { toolchain, ...(scratch.length ? { scratch } : {}) };
  const unavailable = (reason: string) => ({ status: { state: "unavailable" as const, ...named, reason } });
  let isolation: FeedbackVerifyIsolation | undefined;
  try {
    if (host.platform !== "linux") return unavailable(`this host is not Linux (${host.platform})`);
    if (!host.bubblewrap())
      return unavailable("no bubblewrap the system installed (owned by root, not writable by others)");
    for (const dir of toolchain) {
      const problem = await host.toolchainProblem(dir);
      if (problem) return unavailable(`the toolchain is refused: ${problem}`);
    }
    isolation = await host.offer(toolchain, scratch);
  } catch (error) {
    return unavailable(`the host could not be asked: ${error instanceof Error ? error.message : String(error)}`);
  }
  if (!isolation)
    return unavailable(
      "bubblewrap's probe did not show the isolation a verify command needs (no namespace could be made, or its mounts or network were not exactly a verify command's)",
    );
  return {
    status: { state: "available", ...named, bubblewrap: isolation.bubblewrap, version: isolation.version },
    isolation,
  };
}

/** `orrery triggers status`'s lines for `status`. */
export function sealedVerifyLines(status: FeedbackSealedVerify): string[] {
  const toolchain = (dirs: readonly string[]) =>
    `  toolchain:     ${dirs.length ? dirs.join(", ") : "none beyond the system's"} (named, not digested)`;
  const scratch = (dirs: readonly string[] | undefined) =>
    dirs?.length ? [`  scratch:       ${dirs.join(", ")} (empty and writable for each verify command)`] : [];
  switch (status.state) {
    case "absent":
      return [
        "sealed verify: not set (feedbackTriggers.verifyIsolation): verify evidence is provisional and every push is held (verify-provisional)",
      ];
    case "unavailable":
      return [
        `sealed verify: set, unavailable on this host: ${status.reason}`,
        toolchain(status.toolchain),
        ...scratch(status.scratch),
        "  verify evidence stays provisional and every push is held (verify-provisional)",
      ];
    case "available":
      return [
        `sealed verify: available on this host: ${status.version} (${status.bubblewrap})`,
        toolchain(status.toolchain),
        ...scratch(status.scratch),
        "  a daemon started with this configuration binds verify inputs: no network, prepare included. It approves no publication; experimental, not a certified guard",
      ];
  }
}
