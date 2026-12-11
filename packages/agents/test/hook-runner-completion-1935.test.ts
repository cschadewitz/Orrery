/**
 * The one check a dispatcher passes a command hook's result through (#1935, docs/hooks.md "The
 * `command` handler's contract"), without a process: only `verified` passes. `observed`, the most
 * a cgroup leaf or the `/proc` scan ever gives, is provisional and refused, so it can never
 * authorize a dispatch. The real-process suites (hook-runner-1935.test.ts,
 * hook-runner-containment-2073.test.ts) check that only a pid namespace's run gives `verified`,
 * once the kernel showed its end, and that a descendant the scan cannot see leaves the scan's
 * result `observed`.
 */
import { describe, expect, it } from "vitest";
import {
  HookCompletionUnverified,
  requireVerifiedCompletion,
  type HookCommandResult,
  type HookCompletion,
  type VerifiedHookCommandResult,
} from "../src/hook-runner/index.js";

const result = (completion: HookCompletion): HookCommandResult<"tool.pre"> => ({
  outcome: "ok",
  decision: "continue",
  exitCode: 0,
  signal: null,
  completion,
  stderr: "",
  scratchRemoved: true,
  durationMs: 1,
});

describe("requireVerifiedCompletion", () => {
  it.each([
    ["observed", /only observed .*cannot authorize a dispatch/],
    ["unknown", /not seen: .*cannot authorize a dispatch/],
    ["not-started", /did not start: .*cannot authorize a dispatch/],
  ] as const)("refuses %s, even with the hook's own continue", (completion, message) => {
    let thrown: unknown;
    try {
      requireVerifiedCompletion(result(completion));
    } catch (error) {
      thrown = error;
    }
    expect(thrown).toBeInstanceOf(HookCompletionUnverified);
    expect(thrown).toMatchObject({ name: "HookCompletionUnverified", completion });
    expect((thrown as Error).message).toMatch(message);
  });

  it("refuses a result whose completion is missing or unrecognized", () => {
    for (const completion of [undefined, "", "Verified", "observed "])
      expect(() =>
        requireVerifiedCompletion({ ...result("observed"), completion } as unknown as HookCommandResult),
      ).toThrow(HookCompletionUnverified);
  });

  it("passes only `verified` (which no route gives yet, #2073), as the same result", () => {
    const given = result("verified");
    const passed: VerifiedHookCommandResult<"tool.pre"> = requireVerifiedCompletion(given);
    expect(passed).toBe(given);
  });

  it("a result is not a verified one to the type checker until the check passes it", () => {
    const given = result("observed");
    // @ts-expect-error A HookCommandResult is not a VerifiedHookCommandResult.
    const unchecked: VerifiedHookCommandResult<"tool.pre"> = given;
    expect(unchecked.completion).toBe("observed");
  });
});
