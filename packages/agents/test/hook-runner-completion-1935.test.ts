/**
 * The one check a dispatcher passes a command hook's result through (#1935, docs/hooks.md "The
 * `command` handler's contract"), without a process: only `verified`, and `observed` with a
 * Job Object's `assurance: job`, pass. Bare `observed`, the most a cgroup leaf or the `/proc` scan ever gives, is provisional and refused, so it can never
 * authorize a dispatch. The real-process suites (hook-runner-1935.test.ts,
 * hook-runner-containment-2073.test.ts) check that only a pid namespace's run gives `verified`,
 * once the kernel showed its end, and that a descendant the scan cannot see leaves the scan's
 * result `observed`.
 */
import { describe, expect, it } from "vitest";
import {
  HookCompletionNotAccepted,
  requireAcceptedCompletion,
  type HookCommandResult,
  type HookCompletion,
  type AcceptedHookCommandResult,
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

describe("requireAcceptedCompletion", () => {
  it.each([
    ["observed", /only observed .*cannot authorize a dispatch/],
    ["unknown", /not seen: .*cannot authorize a dispatch/],
    ["not-started", /did not start: .*cannot authorize a dispatch/],
  ] as const)("refuses %s, even with the hook's own continue", (completion, message) => {
    let thrown: unknown;
    try {
      requireAcceptedCompletion(result(completion));
    } catch (error) {
      thrown = error;
    }
    expect(thrown).toBeInstanceOf(HookCompletionNotAccepted);
    expect(thrown).toMatchObject({ name: "HookCompletionNotAccepted", completion });
    expect((thrown as Error).message).toMatch(message);
  });

  it("refuses a result whose completion is missing or unrecognized", () => {
    for (const completion of [undefined, "", "Verified", "observed "])
      expect(() =>
        requireAcceptedCompletion({ ...result("observed"), completion } as unknown as HookCommandResult),
      ).toThrow(HookCompletionNotAccepted);
  });

  it("passes `verified`, as the same result", () => {
    const given = result("verified");
    const passed: AcceptedHookCommandResult<"tool.pre"> = requireAcceptedCompletion(given);
    expect(passed).toBe(given);
  });

  it("passes `observed` only with the Job Object's assurance, and leaves both as they are (#2073)", () => {
    const job = { ...result("observed"), assurance: "job" as const };
    expect(requireAcceptedCompletion(job)).toBe(job);
    expect(job).toMatchObject({ completion: "observed", assurance: "job" });
    // An assurance changes nothing about an end that was not seen, or a value nobody knows.
    for (const other of ["unknown", "not-started"] as const)
      expect(() => requireAcceptedCompletion({ ...result(other), assurance: "job" })).toThrow(
        HookCompletionNotAccepted,
      );
    expect(() => requireAcceptedCompletion({ ...result("observed"), assurance: "Job" } as never)).toThrow(
      HookCompletionNotAccepted,
    );
  });

  it("a result is not an accepted one to the type checker until the check passes it", () => {
    const given = result("observed");
    // @ts-expect-error A HookCommandResult is not an AcceptedHookCommandResult.
    const unchecked: AcceptedHookCommandResult<"tool.pre"> = given;
    expect(unchecked.completion).toBe("observed");
  });
});
