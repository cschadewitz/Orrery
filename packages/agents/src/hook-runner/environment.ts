/**
 * Hooks (#1935, experimental flag `hooks`; docs/hooks.md "The `command` handler's contract"): the
 * environment a command hook starts with. Pure: built from an explicit base, never by copying
 * the daemon's environment and removing what looks secret.
 *
 * In order, each later layer replacing an earlier one's variable of the same name:
 *
 * 1. From the daemon's environment, only `HOOK_INHERITED_ENV` (plus `HOOK_INHERITED_ENV_WINDOWS`
 *    on Windows), each only when set.
 * 2. The hook's own `env`, its secret references already read (`resolveHookSecretEnv`).
 * 3. Orrery's `ORRERY_HOOK_*` variables. A hook's `env` may not name any `ORRERY_` variable.
 *
 * Windows variable names are case-insensitive, so there a name is matched without regard to case
 * and one spelling is kept. On Windows the Node runtime (libuv) also copies a fixed handful of
 * system variables into every child's environment when they are absent (`SYSTEMDRIVE`,
 * `WINDIR`, `USERNAME` and the like); that is the platform's, not a leak from this list.
 */
import type { HookEventName } from "@orrery/core";
import { HookCommandRefused } from "./command-line.js";

/** What a hook inherits from the daemon on every platform, when set. */
export const HOOK_INHERITED_ENV = ["PATH", "HOME", "USERPROFILE", "TMPDIR", "TEMP", "TMP", "LANG", "LC_ALL"] as const;
/** What a hook also inherits on Windows, when set. */
export const HOOK_INHERITED_ENV_WINDOWS = ["SystemRoot", "ComSpec"] as const;

/** Where a delivery stands: its event, hook and delivery, and the run and step it is for. */
export interface HookEnvironmentContext {
  readonly event: HookEventName;
  readonly hookId: string;
  readonly deliveryId: string;
  readonly runId?: string | undefined;
  readonly stepRunId?: string | undefined;
  /** Informational only: a hook never runs in the workspace. */
  readonly workspaceDir?: string | undefined;
  /** The hook's fresh scratch directory, also its working directory. */
  readonly scratch: string;
}

/** The `ORRERY_HOOK_*` and run variables for `context`; absent ones are left out. */
export function orreryHookVariables(context: HookEnvironmentContext): Record<string, string> {
  return {
    ORRERY_HOOK_EVENT: context.event,
    ORRERY_HOOK_ID: context.hookId,
    ORRERY_HOOK_DELIVERY_ID: context.deliveryId,
    ...(context.runId !== undefined ? { ORRERY_RUN_ID: context.runId } : {}),
    ...(context.stepRunId !== undefined ? { ORRERY_STEP_RUN_ID: context.stepRunId } : {}),
    ...(context.workspaceDir !== undefined ? { ORRERY_WORKSPACE_DIR: context.workspaceDir } : {}),
    ORRERY_HOOK_SCRATCH: context.scratch,
  };
}

/** The name `name` is stored under in `env` on `platform`, if any. */
function existingName(env: Readonly<Record<string, unknown>>, name: string, platform: NodeJS.Platform) {
  if (platform !== "win32") return Object.hasOwn(env, name) ? name : undefined;
  const folded = name.toUpperCase();
  return Object.keys(env).find((key) => key.toUpperCase() === folded);
}

/** The environment a hook starts with. Refuses a hook `env` that names an `ORRERY_` variable. */
export function hookEnvironment(o: {
  /** The daemon's environment. Only the inherited names are read from it. */
  readonly base: Readonly<Record<string, string | undefined>>;
  readonly platform: NodeJS.Platform;
  readonly context: HookEnvironmentContext;
  /** The hook's own variables, every secret reference already read. */
  readonly hookEnv?: Readonly<Record<string, string>> | undefined;
}): Record<string, string> {
  const env: Record<string, string> = {};
  const set = (name: string, value: string) => {
    const previous = existingName(env, name, o.platform);
    if (previous !== undefined) delete env[previous];
    env[name] = value;
  };
  const inherited = [...HOOK_INHERITED_ENV, ...(o.platform === "win32" ? HOOK_INHERITED_ENV_WINDOWS : [])];
  for (const name of inherited) {
    const key = existingName(o.base, name, o.platform);
    const value = key === undefined ? undefined : o.base[key];
    if (value !== undefined) set(name, value);
  }
  for (const [name, value] of Object.entries(o.hookEnv ?? {})) {
    if (name.toUpperCase().startsWith("ORRERY_"))
      throw new HookCommandRefused("a hook's env may not name an ORRERY_ variable; Orrery sets those");
    // No operating system passes a NUL in the environment: refused before the holder starts (#1948).
    if (name.includes("\0") || value.includes("\0"))
      throw new HookCommandRefused("a hook's env may not hold a NUL character");
    set(name, value);
  }
  for (const [name, value] of Object.entries(orreryHookVariables(o.context))) set(name, value);
  return env;
}
