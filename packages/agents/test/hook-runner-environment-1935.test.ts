/**
 * The environment a command hook starts with (#1935): only the allow-list from the daemon, then
 * the hook's own `env`, then Orrery's variables, which nothing overrides. Windows names are
 * matched without regard to case.
 */
import { describe, expect, it } from "vitest";
import { hookEnvironment, HookCommandRefused, type HookEnvironmentContext } from "../src/hook-runner/index.js";

const context: HookEnvironmentContext = {
  event: "tool.pre",
  hookId: "no-prod",
  deliveryId: "hd_1",
  scratch: "/tmp/orrery-hook-x",
};
const daemon = {
  PATH: "/usr/bin",
  HOME: "/home/d",
  LANG: "C.UTF-8",
  TMPDIR: "/tmp",
  ANTHROPIC_API_KEY: "sk-daemon",
  ORRERY_EXPERIMENTAL: "hooks",
  SystemRoot: "C:\\Windows",
  UNSET: undefined,
};

describe("hookEnvironment", () => {
  it("takes only the allow-list from the daemon, and Orrery's variables last", () => {
    expect(hookEnvironment({ base: daemon, platform: "linux", context, hookEnv: { EXTRA: "1" } })).toEqual({
      PATH: "/usr/bin",
      HOME: "/home/d",
      LANG: "C.UTF-8",
      TMPDIR: "/tmp",
      EXTRA: "1",
      ORRERY_HOOK_EVENT: "tool.pre",
      ORRERY_HOOK_ID: "no-prod",
      ORRERY_HOOK_DELIVERY_ID: "hd_1",
      ORRERY_HOOK_SCRATCH: "/tmp/orrery-hook-x",
    });
  });

  it("adds the run, step and workspace when the delivery has them", () => {
    const env = hookEnvironment({
      base: {},
      platform: "linux",
      context: { ...context, runId: "run_1", stepRunId: "step_1", workspaceDir: "/w" },
    });
    expect(env).toMatchObject({ ORRERY_RUN_ID: "run_1", ORRERY_STEP_RUN_ID: "step_1", ORRERY_WORKSPACE_DIR: "/w" });
  });

  it("on Windows, also SystemRoot and ComSpec, matched without regard to case, one spelling kept", () => {
    const env = hookEnvironment({
      base: { Path: "C:\\bin", SYSTEMROOT: "C:\\Windows", ComSpec: "C:\\Windows\\System32\\cmd.exe", Secret: "x" },
      platform: "win32",
      context,
      hookEnv: { path: "C:\\hook-bin" },
    });
    expect(env).toMatchObject({
      path: "C:\\hook-bin",
      SystemRoot: "C:\\Windows",
      ComSpec: "C:\\Windows\\System32\\cmd.exe",
    });
    expect(Object.keys(env).filter((k) => k.toUpperCase() === "PATH")).toEqual(["path"]);
    expect(Object.keys(env)).not.toContain("Secret");
  });

  it("on POSIX, names are exact: Path is not PATH", () => {
    expect(hookEnvironment({ base: { Path: "/x" }, platform: "linux", context }).PATH).toBeUndefined();
  });

  it.each(["ORRERY_HOOK_ID", "orrery_anything"])("refuses a hook env naming %s", (name) => {
    expect(() => hookEnvironment({ base: {}, platform: "linux", context, hookEnv: { [name]: "x" } })).toThrow(
      HookCommandRefused,
    );
  });
});
