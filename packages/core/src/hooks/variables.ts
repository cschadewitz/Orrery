/**
 * Hooks (#1933, incubating flag `hooks`; docs/hooks.md): the two variables a command hook's words
 * may reference, and their expansion. `${ORRERY_CONFIG_DIR}` is the directory of the
 * configuration file the daemon loaded; `${ORRERY_HOOKS_DIR}` is its `hooks` subdirectory. They
 * are expanded where definitions are loaded (to check program locations) and when a hook is
 * trusted; no other `${…}` is accepted (`HookCommandHandlerSchema`), and payload values are never
 * expanded. A program under either directory is still refused when that directory lies inside a
 * workspace root (`hookProgramLocationIssues`), so they help only with a configuration kept
 * outside every workspace.
 */
import { HOOK_COMMAND_VARIABLES } from "./definition.js";

export type HookCommandVariables = Readonly<Record<(typeof HOOK_COMMAND_VARIABLES)[number], string>>;

/** The variables for a configuration file in `configDir` (absolute), on `platform`. */
export function hookCommandVariables(configDir: string, platform: "posix" | "win32"): HookCommandVariables {
  const separator = platform === "win32" ? "\\" : "/";
  const ends = configDir.endsWith("/") || (platform === "win32" && configDir.endsWith("\\"));
  return { ORRERY_CONFIG_DIR: configDir, ORRERY_HOOKS_DIR: `${configDir}${ends ? "" : separator}hooks` };
}

/** `word` with each `${ORRERY_*}` reference replaced. A reference to anything else throws. */
export function expandHookWord(word: string, variables: HookCommandVariables): string {
  return word.replace(/\$\{([^}]*)\}/g, (_, name: string) => {
    if (!Object.hasOwn(variables, name)) throw new Error(`\${${name}} is not a hook command variable`);
    return variables[name as keyof HookCommandVariables];
  });
}
