/**
 * The argument vector a command hook runs as (#1935), for every route on both platforms: no
 * shell, an interpreter, and each shell running the pinned program as its script file. Pure, so
 * Windows' vectors are checked on every host.
 */
import { describe, expect, it } from "vitest";
import { hookCommandLine, HookCommandRefused, type HookCommandLineInput } from "../src/hook-runner/index.js";

const POSIX = { platform: "linux" as const };
const WIN = { platform: "win32" as const, comSpec: "C:\\Windows\\System32\\cmd.exe" };

describe("hookCommandLine", () => {
  it.each<[string, HookCommandLineInput, { file: string; args: string[]; windowsVerbatimArguments: boolean }]>([
    [
      "no shell",
      { ...POSIX, program: "/store/pinned/abc", args: ["--flag", "$(id)"] },
      { file: "/store/pinned/abc", args: ["--flag", "$(id)"], windowsVerbatimArguments: false },
    ],
    [
      "an interpreter",
      { ...POSIX, program: "/store/pinned/abc.mjs", interpreter: "/usr/bin/node", args: ["a b"] },
      { file: "/usr/bin/node", args: ["/store/pinned/abc.mjs", "a b"], windowsVerbatimArguments: false },
    ],
    [
      "shell: sh",
      { ...POSIX, program: "/store/pinned/abc.sh", shell: "sh", args: ["x"] },
      { file: "sh", args: ["/store/pinned/abc.sh", "x"], windowsVerbatimArguments: false },
    ],
    [
      "shell: bash",
      { ...POSIX, program: "/store/pinned/abc.sh", shell: "bash" },
      { file: "bash", args: ["/store/pinned/abc.sh"], windowsVerbatimArguments: false },
    ],
    [
      "shell: pwsh",
      { ...POSIX, program: "/store/pinned/abc.ps1", shell: "pwsh", args: ["-x"] },
      {
        file: "pwsh",
        args: ["-NoLogo", "-NoProfile", "-NonInteractive", "-File", "/store/pinned/abc.ps1", "-x"],
        windowsVerbatimArguments: false,
      },
    ],
    [
      "shell: powershell on Windows",
      { ...WIN, program: "C:\\store\\pinned\\abc.ps1", shell: "powershell" },
      {
        file: "powershell",
        args: ["-NoLogo", "-NoProfile", "-NonInteractive", "-File", "C:\\store\\pinned\\abc.ps1"],
        windowsVerbatimArguments: false,
      },
    ],
    [
      "shell: cmd on Windows, every word quoted",
      { ...WIN, program: "C:\\store\\pinned\\a b.cmd", shell: "cmd", args: ["one", "two & three"] },
      {
        file: "C:\\Windows\\System32\\cmd.exe",
        args: ["/d", "/v:off", "/s", "/c", '""C:\\store\\pinned\\a b.cmd" "one" "two & three""'],
        windowsVerbatimArguments: true,
      },
    ],
    [
      "shell: sh, by the path it had when the hook was trusted",
      { ...POSIX, program: "/store/pinned/abc", interpreter: "/usr/bin/dash", shell: "sh", args: ["x"] },
      { file: "/usr/bin/dash", args: ["/store/pinned/abc", "x"], windowsVerbatimArguments: false },
    ],
    [
      "shell: powershell, by its path",
      { ...WIN, program: "C:\\p\\abc.ps1", interpreter: "C:\\ps\\powershell.exe", shell: "powershell" },
      {
        file: "C:\\ps\\powershell.exe",
        args: ["-NoLogo", "-NoProfile", "-NonInteractive", "-File", "C:\\p\\abc.ps1"],
        windowsVerbatimArguments: false,
      },
    ],
    [
      "shell: cmd, by its path",
      { ...WIN, program: "C:\\p\\abc.cmd", interpreter: "C:\\w\\cmd.exe", shell: "cmd" },
      {
        file: "C:\\w\\cmd.exe",
        args: ["/d", "/v:off", "/s", "/c", '""C:\\p\\abc.cmd""'],
        windowsVerbatimArguments: true,
      },
    ],
    [
      "an executable on Windows",
      { ...WIN, program: "C:\\store\\pinned\\abc.exe" },
      { file: "C:\\store\\pinned\\abc.exe", args: [], windowsVerbatimArguments: false },
    ],
  ])("%s", (_name, input, expected) => {
    expect(hookCommandLine(input)).toEqual(expected);
  });

  it.each<[string, HookCommandLineInput]>([
    ["a relative program", { ...POSIX, program: "hooks/abc.sh" }],
    ["a Windows path on POSIX", { ...POSIX, program: "C:\\store\\abc.exe" }],
    ["a POSIX path on Windows", { ...WIN, program: "/store/abc" }],
    ["an unresolved ${ORRERY_HOOKS_DIR}", { ...POSIX, program: "${ORRERY_HOOKS_DIR}/abc.sh" }],
    ["an unresolved reference in an argument", { ...POSIX, program: "/a", args: ["${ORRERY_CONFIG_DIR}/x"] }],
    ["a bare interpreter name", { ...POSIX, program: "/a.py", interpreter: "python3" }],
    ["a shell's path that is not absolute", { ...POSIX, program: "/a.sh", interpreter: "bin/sh", shell: "sh" }],
    ["a .cmd without shell: cmd", { ...WIN, program: "C:\\a.cmd" }],
    ["a .bat through sh", { ...WIN, program: "C:\\a.bat", shell: "sh" }],
    ["a .ps1 without PowerShell", { ...WIN, program: "C:\\a.ps1" }],
    ["shell: cmd off Windows", { ...POSIX, program: "/a.cmd", shell: "cmd" }],
    ["shell: cmd with no known cmd", { platform: "win32", program: "C:\\a.cmd", shell: "cmd" }],
    ['a " under cmd', { ...WIN, program: "C:\\a.cmd", shell: "cmd", args: ['x" & calc & "'] }],
    ["a % under cmd", { ...WIN, program: "C:\\a.cmd", shell: "cmd", args: ["%PATH%"] }],
    ["a line break under cmd", { ...WIN, program: "C:\\a.cmd", shell: "cmd", args: ["a\r\nb"] }],
  ])("refuses %s", (_name, input) => {
    expect(() => hookCommandLine(input)).toThrow(HookCommandRefused);
  });
});
