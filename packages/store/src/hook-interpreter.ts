/**
 * Hooks (#1934, experimental flag `hooks`; docs/hooks.md): the absolute path a command hook's
 * interpreter or shell resolves to when the hook is trusted. The trust record keeps that path,
 * the trust hash covers it, and the hook runs it by that path, never by a later search.
 *
 * - An interpreter written as an absolute path is that path, links resolved (`hookRealPath`).
 * - A bare name (an interpreter such as `node`, or a `shell`) is looked up on `PATH` in order.
 *   Only absolute `PATH` entries count: an empty or relative entry would mean the daemon's
 *   working directory, which may be a workspace. POSIX: the first regular file the daemon may
 *   execute. Windows: the name as written when it has an extension, then the name with each
 *   `PATHEXT` extension (`.COM;.EXE;.BAT;.CMD` when unset), the first regular file found. The
 *   current directory, which Windows' own search tries first, is never tried.
 * - Nothing found is an error, never a guess.
 */
import { constants } from "node:fs";
import { access, stat } from "node:fs/promises";
import { posix, win32 } from "node:path";
import { HookPathError, hookPathRules, hookRealPath, type HookPathRules, type RealPathOf } from "@orrery/core";

export interface HookInterpreterOptions {
  /** Default: this process's environment (`PATH`, and `PATHEXT` on Windows). */
  readonly env?: Readonly<Record<string, string | undefined>>;
  readonly rules?: HookPathRules;
  readonly realPathOf?: RealPathOf;
  /** Whether `path` is a regular file this process may execute; tests only. */
  readonly executable?: (path: string) => Promise<boolean>;
}

/** The extensions Windows tries when `PATHEXT` is unset. */
const DEFAULT_PATHEXT = ".COM;.EXE;.BAT;.CMD";

async function regularExecutable(path: string, flavour: "posix" | "win32"): Promise<boolean> {
  try {
    if (!(await stat(path)).isFile()) return false;
    if (flavour === "posix") await access(path, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/** Case-insensitive lookup of `name` in `env`, as Windows reads its environment. */
function variable(env: Readonly<Record<string, string | undefined>>, name: string, flavour: "posix" | "win32") {
  if (flavour === "posix") return env[name];
  const key = Object.keys(env).find((candidate) => candidate.toUpperCase() === name);
  return key === undefined ? undefined : env[key];
}

/** The absolute real path `word` (an absolute path or a bare name) resolves to. */
export async function resolveHookInterpreter(word: string, options: HookInterpreterOptions = {}): Promise<string> {
  const rules = options.rules ?? hookPathRules();
  const p = rules.flavour === "win32" ? win32 : posix;
  if (/[\\/]/.test(word)) return hookRealPath(word, rules, options.realPathOf);
  const env = options.env ?? process.env;
  const executable = options.executable ?? ((path: string) => regularExecutable(path, rules.flavour));
  const directories = (variable(env, "PATH", rules.flavour) ?? "")
    .split(rules.flavour === "win32" ? ";" : ":")
    .filter((entry) => entry !== "" && p.isAbsolute(entry));
  const names =
    rules.flavour === "posix"
      ? [word]
      : [
          ...(p.extname(word) ? [word] : []),
          ...(variable(env, "PATHEXT", "win32") ?? DEFAULT_PATHEXT)
            .split(";")
            .filter((extension) => /^\.[A-Za-z0-9]+$/.test(extension))
            .map((extension) => `${word}${extension.toLowerCase()}`),
        ];
  for (const directory of directories)
    for (const name of names) {
      const candidate = p.join(directory, name);
      if (await executable(candidate)) return hookRealPath(candidate, rules, options.realPathOf);
    }
  throw new HookPathError(`'${word}' was not found on PATH`, "ENOENT");
}
