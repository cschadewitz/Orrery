/**
 * The file and git commands that put repositories and workflows on a managed server, for one that
 * runs Windows (#2415), Node-only.
 *
 * Windows OpenSSH hands a command to cmd.exe, which has no `realpath`, `sha256sum` or `mv -n`.
 * `serverTransport` asks the server what it runs and, on Windows, returns a transport that runs
 * those commands (`WINDOWS_HOST_COMMANDS`, a closed set in exactly the forms used here) in the
 * server's own Windows PowerShell. So what a push or a copy checks, and refuses, is the same code
 * for both. Every other command goes to the server as it is.
 *
 * Paths are written with `/` (`C:/Users/me/AppData/Local/orrery-server`), which Windows, git and
 * node all read. A path that is, or leads through, a link or junction has no `realpath` here: it is
 * refused, never followed.
 */
import type { CourierTransport } from "./server-courier.js";
import { launcherCommand, serverOs, type ServerOs, type SetupTunnel } from "./server-setup.js";
import { runWindowsProgram } from "./windows-remote.js";

/** An absolute path on a server, Linux or Windows (`C:/…`), with nothing a remote word cannot hold. */
export function isServerPath(path: string): boolean {
  return /^(?:[A-Za-z]:)?\/[A-Za-z0-9._/-]{1,400}$/.test(path) && !path.split("/").includes("..");
}

/** A server directory written with `/`, as a server's transport reports paths. */
export const slashPath = (path: string): string => path.replace(/\\/g, "/");

/** Where the setup puts the server: on Linux from the account's home, on Windows its own default. */
export const SERVER_ROOTS: Readonly<Record<ServerOs, string>> = {
  linux: ".local/share/orrery-server",
  windows: "%LOCALAPPDATA%/orrery-server",
};

/** The commands a Windows server runs through `HOST_SCRIPT`, each in the forms it accepts there. */
export const WINDOWS_HOST_COMMANDS: ReadonlySet<string> = new Set([
  "realpath",
  "test",
  "mkdir",
  "mktemp",
  "sha256sum",
  "stat",
  "ls",
  "cp",
  "mv",
  "rm",
  "git",
]);

/** A word of one: no quote, backslash, wildcard or line break. */
const HOST_WORD = /^[A-Za-z0-9._:/@%^{}()=,+ -]{1,1024}$/;
const ANSWER = "ORRERY_HOST ";

/**
 * Runs one command of `WINDOWS_HOST_COMMANDS`, given as `$Words`, and prints one line:
 * `ORRERY_HOST <exit code> <standard output as base64>`. An unknown command or form is 2, as a
 * failure is; nothing is guessed. ASCII only, and Windows PowerShell 5.1.
 */
export const HOST_SCRIPT = String.raw`$ErrorActionPreference = "Stop"
Set-StrictMode -Version 2

function Resolve-Word([string]$word) {
  # A relative path is from the account's home, where its ssh sessions start.
  if ($word.StartsWith("%LOCALAPPDATA%/")) { $word = Join-Path $env:LOCALAPPDATA $word.Substring(15) }
  elseif ($word -notmatch '^[A-Za-z]:/') {
    if ($word -match '^/' -or $word -match ':') { throw "not a path: $word" }
    $word = Join-Path $env:USERPROFILE $word
  }
  return [IO.Path]::GetFullPath($word)
}

function Get-Kind([string]$path) {
  # What is at the path itself: a link or junction is one, whatever it leads to.
  try { $attributes = [IO.File]::GetAttributes($path) }
  catch [IO.FileNotFoundException] { return "absent" }
  catch [IO.DirectoryNotFoundException] { return "absent" }
  if ($attributes -band [IO.FileAttributes]::ReparsePoint) { return "link" }
  if ($attributes -band [IO.FileAttributes]::Directory) { return "directory" }
  return "file"
}

function Get-RealPath([string]$path) {
  # The path in the names the disk has, or $null when it, or a directory above it, is absent or a link.
  $root = [IO.Path]::GetPathRoot($path)
  $real = $root.ToUpperInvariant()
  foreach ($name in $path.Substring($root.Length).Split([char[]]@('\'), [StringSplitOptions]::RemoveEmptyEntries)) {
    $next = [IO.Path]::Combine($real, $name)
    if ((Get-Kind $next) -notin @("file", "directory")) { return $null }
    $found = @((New-Object IO.DirectoryInfo $real).GetFileSystemInfos($name))
    if ($found.Count -ne 1) { return $null }
    $real = $found[0].FullName
  }
  return $real.Replace('\', '/')
}

function Set-Mine([string]$path) {
  # An administrator's ssh session is elevated, and what it makes may belong to Administrators. The
  # daemon runs unelevated as the same account, and git there refuses a repository it does not own.
  $security = New-Object Security.AccessControl.DirectorySecurity
  $security.SetOwner([Security.Principal.WindowsIdentity]::GetCurrent().User)
  [IO.Directory]::SetAccessControl($path, $security)
}

function Find-Git {
  # sshd keeps the PATH it started with, so a git installed since is looked for on today's too.
  foreach ($path in @($env:Path, [Environment]::GetEnvironmentVariable("Path", "Machine"), [Environment]::GetEnvironmentVariable("Path", "User"))) {
    foreach ($directory in ([string]$path).Split(';')) {
      $directory = [Environment]::ExpandEnvironmentVariables($directory.Trim().Trim('"'))
      if ($directory -notmatch '^[A-Za-z]:\\') { continue }
      try { $file = [IO.Path]::Combine($directory, "git.exe") } catch { continue }
      if ([IO.File]::Exists($file)) { return $file }
    }
  }
  return $null
}

function Invoke-Git([string[]]$arguments) {
  $git = Find-Git
  if (-not $git) { return @(127, "") }
  $info = New-Object Diagnostics.ProcessStartInfo
  $info.FileName = $git
  # Words hold no quote or backslash, so quoting one with a space is all there is to it.
  $info.Arguments = (@("-c", "core.longpaths=true") + $arguments | ForEach-Object { if ($_ -match ' ') { '"' + $_ + '"' } else { $_ } }) -join " "
  $info.UseShellExecute = $false
  $info.CreateNoWindow = $true
  $info.WorkingDirectory = $env:USERPROFILE
  $info.RedirectStandardInput = $true
  $info.RedirectStandardOutput = $true
  $info.RedirectStandardError = $true
  $info.StandardOutputEncoding = New-Object Text.UTF8Encoding $false
  $info.EnvironmentVariables["GIT_TERMINAL_PROMPT"] = "0"
  $info.EnvironmentVariables["GCM_INTERACTIVE"] = "never"
  $info.EnvironmentVariables["GIT_PAGER"] = "cat"
  $info.EnvironmentVariables["LC_ALL"] = "C"
  $process = [Diagnostics.Process]::Start($info)
  $process.StandardInput.Close()
  $errors = $process.StandardError.ReadToEndAsync()
  $output = $process.StandardOutput.ReadToEnd()
  $process.WaitForExit()
  [void]$errors.Result
  return @($process.ExitCode, $output)
}

function Invoke-Words([string[]]$words) {
  $name = $words[0]
  $rest = @($words | Select-Object -Skip 1)
  $flags = @()
  while ($rest.Count -and $rest[0] -cmatch '^-' -and $name -cne "git") {
    $flag = $rest[0]
    $rest = @($rest | Select-Object -Skip 1)
    if ($flag -ceq "--") { break }
    $flags += $flag
    if ($flag -cin @("-c")) {
      $flags += $rest[0]
      $rest = @($rest | Select-Object -Skip 1)
    }
  }
  if (-not $rest.Count) { return @(2, "") }
  switch -CaseSensitive (("$name $($flags -join ' ')").Trim()) {
    "realpath -e" {
      $real = Get-RealPath (Resolve-Word $rest[0])
      if ($null -eq $real) { return @(1, "") }
      return @(0, "$real${"`n"}")
    }
    "test -e" { return @([int]((Get-Kind (Resolve-Word $rest[0])) -eq "absent"), "") }
    "test -L" { return @([int]((Get-Kind (Resolve-Word $rest[0])) -ne "link"), "") }
    "test -f" { return @([int]((Get-Kind (Resolve-Word $rest[0])) -ne "file"), "") }
    "mkdir -p" {
      foreach ($word in $rest) { [void][IO.Directory]::CreateDirectory((Resolve-Word $word)) }
      return @(0, "")
    }
    "mktemp -p" {
      $directory = $rest[0]
      if ($rest.Count -ne 2 -or $rest[1] -cne ".incoming.XXXXXXXX") { return @(2, "") }
      $file = "$directory/.incoming." + [Guid]::NewGuid().ToString("N").Substring(0, 8)
      [IO.File]::Open((Resolve-Word $file), "CreateNew", "Write").Close()
      return @(0, "$file${"`n"}")
    }
    "sha256sum" {
      $lines = foreach ($word in $rest) { (Get-FileHash -Algorithm SHA256 -LiteralPath (Resolve-Word $word)).Hash.ToLowerInvariant() + "  $word${"`n"}" }
      return @(0, (@($lines) -join ""))
    }
    "stat -c %s" { return @(0, "$((New-Object IO.FileInfo (Resolve-Word $rest[0])).Length)${"`n"}") }
    "ls -1 -A" {
      $names = @((New-Object IO.DirectoryInfo (Resolve-Word $rest[0])).GetFileSystemInfos() | ForEach-Object { $_.Name + "${"`n"}" })
      return @(0, ($names -join ""))
    }
    "cp" {
      if ($rest.Count -ne 2) { return @(2, "") }
      [IO.File]::Copy((Resolve-Word $rest[0]), (Resolve-Word $rest[1]), $true)
      return @(0, "")
    }
    "mv -n" {
      # Fails when anything is at the target: it is never replaced.
      if ($rest.Count -ne 2) { return @(2, "") }
      [IO.File]::Move((Resolve-Word $rest[0]), (Resolve-Word $rest[1]))
      return @(0, "")
    }
    "rm -f" {
      foreach ($word in $rest) {
        $path = Resolve-Word $word
        if ((Get-Kind $path) -ne "absent") { [IO.File]::Delete($path) }
      }
      return @(0, "")
    }
    "git" {
      $result = Invoke-Git $rest
      if ($result[0] -eq 0 -and $rest[0] -cin @("init", "clone")) {
        # Made here: owned by the account, and with long paths on for the daemon's own git too.
        $made = $rest[-1]
        $path = Resolve-Word $made
        Set-Mine $path
        if ((Get-Kind "$path\.git") -eq "directory") { Set-Mine "$path\.git" }
        $set = Invoke-Git @("-C", $made, "config", "core.longpaths", "true")
        if ($set[0] -ne 0) { return @($set[0], "") }
      }
      return $result
    }
  }
  return @(2, "")
}

try { $answer = @(Invoke-Words $Words) }
catch {
  [Console]::Error.WriteLine($_.Exception.Message)
  $answer = @(2, "")
}
[Console]::Out.WriteLine("ORRERY_HOST $($answer[0]) " + [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes([string]$answer[1])))
exit 0
`;

/**
 * An open, pinned tunnel to a server, as the code that puts files there uses it. `os` says what
 * the server runs, and so where its root is and how the courier reaches it; absent, Linux.
 */
export interface ServerTransport extends CourierTransport {
  readonly os?: ServerOs;
}

/** `tunnel`, to a Windows server: the commands above run there in PowerShell, the rest as they are. */
export function windowsTransport(tunnel: CourierTransport): ServerTransport {
  return {
    os: "windows",
    upload: (path, remotePath, timeoutMs) => tunnel.upload(path, remotePath, timeoutMs),
    async exec(command, timeoutMs, input) {
      if (!WINDOWS_HOST_COMMANDS.has(command[0] ?? "")) return tunnel.exec(command, timeoutMs, input);
      const result = await runWindowsProgram(tunnel, windowsHostProgram(command), {
        ...(timeoutMs !== undefined ? { timeoutMs } : {}),
      });
      const line = result.stdout.split(/\r?\n/).findLast((text) => text.startsWith(ANSWER));
      const answer = /^(-?\d{1,10}) ([A-Za-z0-9+/=]*)$/.exec(line?.slice(ANSWER.length) ?? "");
      // No answer is a failure, whatever PowerShell's own exit code said.
      if (result.code !== 0 || !answer) return { ...result, code: result.code || 255, stdout: "" };
      const stdout = Buffer.from(answer[2]!, "base64").toString("utf8").replace(/\r\n/g, "\n");
      return { ...result, code: Number(answer[1]), stdout };
    },
  };
}

/** The program that runs `command` on a Windows server. Its words hold nothing PowerShell expands or ends a literal at. */
export function windowsHostProgram(command: readonly string[]): string {
  for (const word of command)
    if (!HOST_WORD.test(word)) throw new Error("A command word for a Windows server has unsupported characters");
  return `$Words = [string[]]@(${command.map((word) => `'${word}'`).join(",")})\n${HOST_SCRIPT}`;
}

/** `tunnel`, for whichever system its server runs, asked over that same pinned connection. */
export async function serverTransport(tunnel: CourierTransport & Pick<SetupTunnel, "exec">): Promise<ServerTransport> {
  return (await serverOs(tunnel)) === "windows" ? windowsTransport(tunnel) : tunnel;
}

/** The system a server root belongs to, by its form. */
const rootOs = (root: string): ServerOs => (/^[A-Za-z]:/.test(root) ? "windows" : "linux");

/** The server command of the managed launcher in `root`, in the setup's form or this module's. */
export function serverRootCommand(root: string): string | undefined {
  const os = rootOs(root);
  return launcherCommand(os === "windows" ? root.replace(/\//g, "\\") : root, os);
}

/** Whether two forms of a server root name one directory: a Windows path's case and slashes do not matter. */
export function sameServerRoot(a: string, b: string): boolean {
  const form = (root: string) => (rootOs(root) === "windows" ? slashPath(root).toLowerCase() : root);
  return form(a) === form(b);
}
