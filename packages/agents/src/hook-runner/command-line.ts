/**
 * Hooks (#1935, experimental flag `hooks`; docs/hooks.md "The `command` handler's contract"): the
 * argument vector a command hook runs as. Pure: the platform is a parameter, so every shell's
 * vector is tested on every platform.
 *
 * - No shell: the pinned program itself, with the hook's literal arguments.
 * - `interpreter`: the interpreter's absolute path (resolved when the hook was trusted), then the
 *   pinned program as its script, then the arguments.
 * - `shell`: the named shell runs the pinned program as its script file, by the absolute path it
 *   resolved to when the hook was trusted (`interpreter`), when there is one. There is never an inline
 *   command string, and nothing from the payload is ever a word here: the payload goes on stdin.
 *   `cmd` is Windows only, and its command line is the one place Orrery quotes words itself, so
 *   a word cmd would expand or could break out of (`"`, `%`, a line break) is refused.
 *
 * Anything this cannot run as written is refused with `HookCommandRefused`, before any process
 * starts.
 */
import { posix, win32 } from "node:path";
import { HookCommandHandlerSchema, type HookShell } from "@orrery/core";

/** A command hook that cannot run as given. Its message names why; it never holds payload text. */
export class HookCommandRefused extends Error {
  constructor(message: string) {
    super(message);
    this.name = "HookCommandRefused";
  }
}

export interface HookCommandLineInput {
  /** The pinned copy of the program (#1934): an absolute path. */
  readonly program: string;
  /** The interpreter's absolute path, or with `shell` the shell's, resolved when the hook was trusted. */
  readonly interpreter?: string | undefined;
  readonly shell?: HookShell | undefined;
  readonly args?: readonly string[] | undefined;
  readonly platform: NodeJS.Platform;
  /** `cmd`'s own path on Windows: the daemon's `ComSpec`, else `<SystemRoot>\System32\cmd.exe`. */
  readonly comSpec?: string | undefined;
}

export interface HookCommandLine {
  /** The executable spawned: a path, or a shell's bare name looked up on the hook's `PATH`. */
  readonly file: string;
  readonly args: readonly string[];
  /** Only for `cmd`, whose command line is quoted here rather than by Node. */
  readonly windowsVerbatimArguments: boolean;
}

/** Flags that make PowerShell run one script file and nothing the profile adds. */
const POWERSHELL_FLAGS = ["-NoLogo", "-NoProfile", "-NonInteractive", "-File"] as const;

/** Characters cmd expands or ends a quoted word at, even inside double quotes with `/v:off`. */
const CMD_UNSAFE = /["%\r\n\0]/;

function isAbsoluteOn(platform: NodeJS.Platform, path: string): boolean {
  return platform === "win32" ? win32.isAbsolute(path) && /^[A-Za-z]:[\\/]|^\\\\/.test(path) : posix.isAbsolute(path);
}

/** The vector `input` runs as, or `HookCommandRefused`. */
export function hookCommandLine(input: HookCommandLineInput): HookCommandLine {
  const args = [...(input.args ?? [])];
  // The contract's own rules first: absolute program, interpreter or shell, extension and shell.
  const parsed = HookCommandHandlerSchema.safeParse({
    program: input.program,
    // With a shell this is the shell's own path, not an interpreter the hook named beside it.
    ...(input.interpreter !== undefined && input.shell === undefined ? { interpreter: input.interpreter } : {}),
    ...(input.shell !== undefined ? { shell: input.shell } : {}),
    ...(args.length ? { args } : {}),
  });
  if (!parsed.success) throw new HookCommandRefused(parsed.error.issues[0]?.message ?? "an invalid command handler");
  for (const word of [input.program, input.interpreter, ...args]) {
    if (word?.includes("${"))
      throw new HookCommandRefused("a ${…} reference is resolved when the hook is trusted; the runner takes none");
    // No operating system passes a NUL in an argument: refused here, before the holder starts (#1948).
    if (word?.includes("\0")) throw new HookCommandRefused("a program path or argument may not hold a NUL character");
  }
  if (!isAbsoluteOn(input.platform, input.program))
    throw new HookCommandRefused("the program is not an absolute path on this platform");

  if (input.interpreter !== undefined && !isAbsoluteOn(input.platform, input.interpreter))
    throw new HookCommandRefused("the interpreter is resolved to an absolute path when the hook is trusted");
  if (input.interpreter !== undefined && input.shell === undefined) {
    return { file: input.interpreter, args: [input.program, ...args], windowsVerbatimArguments: false };
  }
  switch (input.shell) {
    case undefined:
      return { file: input.program, args, windowsVerbatimArguments: false };
    case "sh":
    case "bash":
      return {
        file: input.interpreter ?? input.shell,
        args: [input.program, ...args],
        windowsVerbatimArguments: false,
      };
    case "pwsh":
    case "powershell":
      return {
        file: input.interpreter ?? input.shell,
        args: [...POWERSHELL_FLAGS, input.program, ...args],
        windowsVerbatimArguments: false,
      };
    case "cmd": {
      if (input.platform !== "win32") throw new HookCommandRefused("shell: cmd runs only on Windows");
      const cmd = input.interpreter ?? input.comSpec;
      if (cmd === undefined || !isAbsoluteOn("win32", cmd))
        throw new HookCommandRefused("cmd's own path is not known: ComSpec and SystemRoot are both unset");
      for (const word of [input.program, ...args])
        if (CMD_UNSAFE.test(word))
          throw new HookCommandRefused('under shell: cmd a word may not hold ", % or a line break');
      // `/s /c "<line>"`: cmd strips the outer quotes and runs the line; every word is quoted.
      const line = [input.program, ...args].map((word) => `"${word}"`).join(" ");
      return { file: cmd, args: ["/d", "/v:off", "/s", "/c", `"${line}"`], windowsVerbatimArguments: true };
    }
  }
}
