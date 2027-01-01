<#
.SYNOPSIS
Turn a reachable Windows x64 machine into a managed Orrery server, in one step (#1238, incubating).

.DESCRIPTION
The Windows counterpart of orrery-server-setup.py, with the same steps, the same output and the
same rules: every step idempotent, a re-run verifies and repairs instead of installing again,
an installation this setup did not make is refused, only a release this setup verified and
staged itself is ever started, and a failed run puts back everything it changed.

It runs as the account that will run the daemon, which over SSH has to be an administrator:
Windows lets no standard account read scheduled tasks and processes there (#2659). It needs no
elevation beyond what that account already has, and keeps everything under one per-user directory,
%LOCALAPPDATA%\orrery-server unless -Root says otherwise. Windows has no Python to run
orrery-release.py, so this script verifies and stages the bundle itself:

0. account     With -ExpectAccount, refuses to run as any other account than the one the
               person confirmed.
   confirmed   Under the fence, before any change: with -ExpectRoot and -ExpectCurrent,
               refuses unless the setup directory, and whether this is a first install
               (`none`) or a repair of VERSION, are still exactly what -Inspect showed.
1. platform    Windows x64, Windows PowerShell 5.1 or newer, the Task Scheduler cmdlets, and an
               account that can read this machine's scheduled tasks and processes.
2. inventory   Refuses a machine with an Orrery installation this setup did not make (its
               directory, a scheduled task, a launcher on PATH or a running Orrery process):
               those are migrated by hand, never taken over.
   existing    `current.txt`, and any `releases\vVERSION`, are accepted only as the release
               this setup staged from the verified bundle for exactly VERSION (its receipt);
               anything else is refused, never started.
3. files       `deployment.json` (written once; a re-run checks the keys this setup owns and
               adds missing ones), the operator configs (written once, never rewritten), and
               the `orrery.cmd`, `orrery-acp.cmd` and `orrery-daemon.cmd` launchers.
4. stage       The signed bundle: the three files the release vVERSION records (the
               `orrery-server-win-x64-run` record in its notes, which the Windows release workflow
               writes last, so a bundle still being attached is never fetched), downloaded over
               HTTPS (each within its deadline: 2 minutes for the record, the manifest and the
               signature, 30 for the archive, 15 for cosign) and checked against those digests; or the files the client carried
               (-Bundle). Either way its manifest's signature is
               checked with the pinned cosign against the pinned signer before a byte of the
               archive is read, the archive against the signed manifest, then it is unpacked
               (regular files under its one root only) into this run's own scratch
               (`<root>\.setup-stage-*`, named in the journal), checked against the manifest,
               run (version, the scripted demo, `validate` of both configs, a temporary
               daemon's hello), receipted, and moved into `releases\vVERSION`.
5. select      `current.txt` names `vVERSION`, only when nothing is selected yet.
6. task        The scheduled task \Orrery\orrery-server, run as this account whether or not it is
               logged on (S4U: no password is stored), started at boot. An account that may not
               register a boot task gets one started at its logon instead, with a warning, and
               every later run tries the boot task again, so a run from an elevated session
               moves it to boot. The last line says which (`"start": "boot"` or `"logon"`).
7. start       The task started, and the daemon's hello checked against the release.

Each run holds the deployment's admission lock exclusively from before its first change to its
end. Before its first change it records what it found (the task, whether it ran, `current.txt`
and this setup's own files) in `<root>\.setup-journal.json`. A run that fails puts all of that
back, checks that it is back, and reports a `cleanup` step. A run that never got to (its process
was ended, or the machine went down) leaves the journal, and the next run puts that state back
first (`recover`). A cut ssh session does not always end a run: Windows' own sshd may leave it to
finish, and a run started meanwhile is refused at the fence.

It prints one `orrery-setup: {json}` line per step, `{"detail", "result", "step"}` with result
`ok`, `changed`, `repaired`, `warning`, `refused` or `failed`, and one last `{"done": ...}` line.
Nothing else it prints is meant to be read. Exit code 0, 1 (failed) or 2 (refused).

-Update moves the server this setup made to VERSION, forward only, and never stops running work:

existing    The selected release and its receipt, checked as above. An older or equal VERSION is
            refused, and with -ExpectCurrent anything but the release the person confirmed
            (`Server moved:`).
stage       VERSION, exactly as above, while the server goes on working. A release with another
            store epoch is refused: that needs the documented backup and migration.
idle        No Orrery command runs from a release here, besides the daemon.
files, task As above: the launchers this setup ships, and the task if it needs repair.
admission   The daemon proves that it is idle and takes no new work (`maintenance.runtime`);
            `Daemon busy:` refuses otherwise. `<root>\activation.json` then keeps every daemon
            started here closed, and the launchers refuse to start a command.
select      The daemon is stopped, and `current.txt` names VERSION.
start       The task started, still closed, and its hello checked against VERSION.
open        The journal records that the update is done, and only then is `activation.json` removed.

A failure before `open` puts the previous release back, checks its hello and opens it again. An
update that was cut off is put back the same way by the next run, whatever VERSION it names; one
cut off in `open` is finished instead, since the new release may already have work.

-Inspect changes nothing: it runs the platform, inventory and existing checks and prints one
`{"inspected": true, "account", "root", "current"}` line for the person to confirm.

  powershell -NoProfile -ExecutionPolicy Bypass -File orrery-server-setup.ps1 -Version X.Y.Z -Bundle DIR
  powershell -NoProfile -ExecutionPolicy Bypass -File orrery-server-setup.ps1 -Version X.Y.Z -Update

Without -Bundle the release's own three files are downloaded. DIR, when given, holds them
(orrery-server-X.Y.Z-win-x64.zip, its .manifest.json and .manifest.json.sigstore.json). With
-OfflineBundle it also carries cosign-windows-amd64.exe and a
Sigstore trusted_root.json, both checked against the digests pinned here, for a host that cannot
reach GitHub or Sigstore; otherwise the pinned cosign is downloaded once into `<root>\tools`.
Dot-sourced (`. orrery-server-setup.ps1`), it only defines its functions: tests replace one and run
Invoke-OrreryServerSetup.
#>
param(
  [string]$Version,
  [string]$Root,
  [int]$Port = 6722,
  [string]$Bundle,
  [switch]$OfflineBundle,
  [switch]$Inspect,
  [switch]$Update,
  [string]$ExpectAccount,
  [string]$ExpectRoot,
  [string]$ExpectCurrent
)

$ErrorActionPreference = "Stop"

$SetupMarker = "orrery-server-setup"
$VersionPattern = '^\d+\.\d+\.\d+(?:-(?:rc|beta|alpha)\.\d+)?$'
# The prebuilt Windows server bundle's signer: exactly this workflow, dispatched on main of exactly
# this repository (release-server-bundle-windows.yml). Changing it is a reviewed change here.
$BundleRepository = "cschadewitz/Orrery"
$BundleSigner = "https://github.com/$BundleRepository/.github/workflows/release-server-bundle-windows.yml@refs/heads/main"
$BundleIssuer = "https://token.actions.githubusercontent.com"
$BundleTrigger = "workflow_dispatch"
$BundleSchema = "orrery-server-bundle/1"
# The record the Windows release workflow writes in a release's notes once all three files are
# attached (release-attach.sh, SERVER_PLATFORM=win-x64): the run, then the archive's, manifest's
# and signature's digests.
$BundleRecordToken = "orrery-server-win-x64-run"
$BundleRecordPattern = '<!-- orrery-server-win-x64-run: [0-9]+ sha256:([0-9a-f]{64}) sha256:([0-9a-f]{64}) sha256:([0-9a-f]{64}) -->'
$BundlePlatform = "win-x64"
$BundleNode = "runtime/node.exe"
$BundleEntry = "orrery-daemon.mjs"
$BundleMaxBytes = 512MB
$BundleMaxUnpacked = 1536MB
# Each download finishes within its deadline in all, so a stalled server holds the fence no longer.
$DownloadSmallSeconds = 120
$DownloadArchiveSeconds = 1800
$DownloadCosignSeconds = 900
# The cosign the Windows release workflow verifies with, checked against this digest every use.
$CosignVersion = "v3.1.4"
$CosignName = "cosign-windows-amd64.exe"
$CosignSha256 = "cbe953787074611f1334cbf37dc1cf953995bb8c45398eb4fc7bb781d29c1f2a"
# A carried Sigstore trusted root is trusted only by these pins (orrery-release.py TRUSTED_ROOT_SHA256).
$PushedTrustedRoot = "trusted_root.json"
$TrustedRootMax = 1MB
$TrustedRootSha256 = @(
  "6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66"
)
$TaskPath = "\Orrery\"
$TaskName = "orrery-server"
$HealthSeconds = 60
# How long an update waits for a daemon to become idle, and for a stopped one to be gone.
$IdleSeconds = 15
$StopSeconds = 30
# How often the launcher starts a daemon again that crashed, within an hour, and after what wait.
$CrashRestarts = 5
$CrashWaitSeconds = 10
# How long a release that was just tested may still be held open before it cannot be published.
$PublishSeconds = 30
$RuntimeMethod = "maintenance.runtime"
$ScratchPrefix = ".setup-stage-"
# The files this setup writes in its directory: journaled, so a failed run puts each back.
$OwnedFiles = @("deployment.json", "orrery.cmd", "orrery-acp.cmd", "orrery-daemon.cmd", "orrery.config.yaml", "orrery-kepler.config.yaml")
# deployment.json keys this setup owns: checked on every run, never left to drift.
$OwnedKeys = @("root", "service", "scheduledTask", "setup", "url", "platform")
$Reconcile = "Reconcile it by hand: this setup starts only a release it staged and verified itself, for exactly the version asked for."
$Guidance = "Migrate it by hand first; this setup never takes over an installation it did not make."
$OrreryProcess = '(?:orrery-daemon|packages[\\/]cli[\\/](?:dist|src)[\\/]main\.|orrery\s+(?:acp|run|program|serve))'
$OrreryLauncher = 'orrery-release\.py|orrery-daemon\.mjs|packages[\\/]cli[\\/]dist[\\/]main\.js|@orrery/cli'
# A new server lists no workflows: the release's own need agents for their roles, and a new
# server has none yet (docs/MULTI-MACHINE.md).
$ServerConfig = @"
# Written by $SetupMarker (#1238). Yours to edit: setup never rewrites it.
# Add the agents this server runs, and the workflows other machines delegate to
# (docs/MULTI-MACHINE.md). The release's own workflows need agents for the roles
# planner, designer, builder, tester, reviewer, deployer and decomposer; once agents
# with those roles are declared (``orrery validate`` checks), they can be listed with:
#   workflows: ['`${ORRERY_RELEASE}/workflows/**/*.yaml']
workflows: []
templates: ['`${ORRERY_RELEASE}/templates/**/*.md']

"@

class OrreryRefused : System.Exception {
  OrreryRefused([string]$message) : base($message) {}
}

function Refuse([string]$message) { throw [OrreryRefused]::new($message) }

# -- output ------------------------------------------------------------------------------------

function ConvertTo-JsonText($value) {
  # Keys sorted, compact: the same line shape as the Linux setup's json.dumps(sort_keys=True).
  if ($null -eq $value) { return "null" }
  if ($value -is [bool]) { if ($value) { return "true" } else { return "false" } }
  if ($value -is [string]) { return (ConvertTo-Json -Compress -InputObject $value) }
  if ($value -is [int] -or $value -is [long] -or $value -is [double]) { return [string]$value }
  if ($value -is [System.Collections.IDictionary]) {
    $parts = foreach ($key in ($value.Keys | Sort-Object { [string]$_ } -CaseSensitive)) {
      (ConvertTo-Json -Compress -InputObject ([string]$key)) + ":" + (ConvertTo-JsonText $value[$key])
    }
    return "{" + ($parts -join ",") + "}"
  }
  if ($value -is [System.Management.Automation.PSCustomObject]) {
    $table = [ordered]@{}
    foreach ($property in $value.PSObject.Properties) { $table[$property.Name] = $property.Value }
    return ConvertTo-JsonText $table
  }
  if ($value -is [System.Collections.IEnumerable]) {
    $parts = foreach ($item in $value) { ConvertTo-JsonText $item }
    return "[" + ($parts -join ",") + "]"
  }
  return (ConvertTo-Json -Compress -InputObject $value)
}

function Send-Line($value) {
  # A session that went away loses the line, not the run.
  try {
    [Console]::Out.WriteLine("orrery-setup: " + (ConvertTo-JsonText $value))
    [Console]::Out.Flush()
  } catch {
    $null = $_
  }
}

function Send-Step([string]$step, [string]$result, [string]$detail = "") {
  Send-Line ([ordered]@{ step = $step; result = $result; detail = $detail })
}

# -- files -------------------------------------------------------------------------------------

$Utf8 = New-Object System.Text.UTF8Encoding $false

function Test-Reparse([string]$path) {
  $item = Get-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
  return ($null -ne $item) -and (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0)
}

function Test-PlainFile([string]$path) {
  return [IO.File]::Exists($path) -and -not (Test-Reparse $path)
}

function Test-Present([string]$path) {
  return [IO.File]::Exists($path) -or [IO.Directory]::Exists($path)
}

function Write-TextFile([string]$path, [string]$text) {
  # Atomically. Returns $true when the file changed.
  if ((Test-PlainFile $path) -and [IO.File]::ReadAllText($path) -ceq $text) { return $false }
  $temporary = Join-Path ([IO.Path]::GetDirectoryName($path)) (".{0}.{1}.tmp" -f [IO.Path]::GetFileName($path), $PID)
  $bytes = $Utf8.GetBytes($text)
  $file = [IO.File]::Open($temporary, [IO.FileMode]::Create, [IO.FileAccess]::Write, [IO.FileShare]::None)
  try { $file.Write($bytes, 0, $bytes.Length); $file.Flush($true) } finally { $file.Dispose() }
  if ([IO.File]::Exists($path)) { [IO.File]::Replace($temporary, $path, [NullString]::Value) } else { [IO.File]::Move($temporary, $path) }
  return $true
}

function Get-Sha256([string]$path) {
  return (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash.ToLowerInvariant()
}

function Get-TextSha256([string]$text) {
  $sha = [Security.Cryptography.SHA256]::Create()
  try {
    return (($sha.ComputeHash($Utf8.GetBytes($text)) | ForEach-Object { $_.ToString("x2") }) -join "")
  } finally {
    $sha.Dispose()
  }
}

function Get-Snapshot([string]$path) {
  # A file as rollback restores it: its text, or $null when absent. Anything but a plain file is
  # refused before any change (`existing`), so it never gets here.
  if (-not (Test-PlainFile $path)) { return $null }
  return [IO.File]::ReadAllText($path)
}

function Read-Json([string]$path) {
  return (ConvertFrom-Json -InputObject ([IO.File]::ReadAllText($path)))
}

function Get-Property($object, [string]$name) {
  if ($null -eq $object -or $object -isnot [System.Management.Automation.PSCustomObject]) { return $null }
  $property = $object.PSObject.Properties[$name]
  if ($null -eq $property) { return $null }
  return $property.Value
}

# -- processes ---------------------------------------------------------------------------------

function ConvertTo-Argument([string]$argument) {
  # One argument as the C runtime's command line parser reads it back.
  if ($argument -ne "" -and $argument -notmatch '[\s"]') { return $argument }
  $builder = New-Object System.Text.StringBuilder
  [void]$builder.Append('"')
  $slashes = 0
  foreach ($character in $argument.ToCharArray()) {
    if ($character -eq '\') { $slashes++; continue }
    if ($character -eq '"') { [void]$builder.Append([char]'\', 2 * $slashes + 1) }
    elseif ($slashes) { [void]$builder.Append([char]'\', $slashes) }
    $slashes = 0
    [void]$builder.Append($character)
  }
  if ($slashes) { [void]$builder.Append([char]'\', 2 * $slashes) }
  [void]$builder.Append('"')
  return $builder.ToString()
}

function New-StartInfo([string]$file, [string[]]$arguments, [string]$directory, [hashtable]$environment) {
  $info = New-Object System.Diagnostics.ProcessStartInfo
  $info.FileName = $file
  $info.Arguments = (($arguments | ForEach-Object { ConvertTo-Argument $_ }) -join " ")
  $info.UseShellExecute = $false
  $info.CreateNoWindow = $true
  if ($directory) { $info.WorkingDirectory = $directory }
  # Nothing from this session's Orrery environment reaches the release.
  foreach ($name in @($info.EnvironmentVariables.Keys)) {
    if ($name -like "ORRERY_*") { $info.EnvironmentVariables.Remove($name) }
  }
  if ($environment) { foreach ($name in $environment.Keys) { $info.EnvironmentVariables[$name] = $environment[$name] } }
  return $info
}

function Invoke-Program([string]$file, [string[]]$arguments, [string]$directory, [hashtable]$environment, [int]$seconds = 120) {
  $info = New-StartInfo $file $arguments $directory $environment
  $info.RedirectStandardOutput = $true
  $info.RedirectStandardError = $true
  $process = [System.Diagnostics.Process]::Start($info)
  $out = $process.StandardOutput.ReadToEndAsync()
  $err = $process.StandardError.ReadToEndAsync()
  if (-not $process.WaitForExit($seconds * 1000)) {
    try { $process.Kill() } catch { $null = $_ }
    throw "$([IO.Path]::GetFileName($file)) $($arguments -join ' ') did not finish within $seconds s"
  }
  $process.WaitForExit()
  return [pscustomobject]@{ code = $process.ExitCode; stdout = $out.Result; stderr = $err.Result }
}

function Get-Account {
  return [Security.Principal.WindowsIdentity]::GetCurrent().Name
}

# -- the daemon --------------------------------------------------------------------------------

function ConvertTo-Canonical($value) {
  # For comparing parsed JSON: key order never matters.
  return ConvertTo-JsonText $value
}

function Invoke-DaemonRpc([int]$port, [string]$tokenFile, [string]$method, $params, [int]$milliseconds = 5000) {
  # One call to the daemon on this machine: its whole reply, a refusal (`ok` false) included.
  $token = ([IO.File]::ReadAllText($tokenFile)).Trim()
  if ($token -notmatch '^[A-Za-z0-9._~-]+$') { throw "Invalid daemon credential" }
  $body = $Utf8.GetBytes((ConvertTo-JsonText ([ordered]@{ kind = "request"; id = 1; method = $method; params = $params })))
  $request = [Net.WebRequest]::Create("http://127.0.0.1:$port/rpc")
  $request.Method = "POST"
  $request.Proxy = $null
  $request.Timeout = $milliseconds
  $request.ContentType = "application/json"
  $request.Headers["authorization"] = "Bearer $token"
  $stream = $request.GetRequestStream()
  try { $stream.Write($body, 0, $body.Length) } finally { $stream.Dispose() }
  try {
    $response = $request.GetResponse()
  } catch {
    # A refusal may come with an HTTP error status: its body is the reply all the same.
    $failure = $_.Exception
    if ($failure -is [Management.Automation.MethodInvocationException]) { $failure = $failure.InnerException }
    if ($failure -isnot [Net.WebException] -or $null -eq $failure.Response) { throw }
    $response = $failure.Response
  }
  try {
    $reader = New-Object IO.StreamReader($response.GetResponseStream(), $Utf8)
    return (ConvertFrom-Json -InputObject $reader.ReadToEnd())
  } finally {
    $response.Dispose()
  }
}

function Invoke-Hello([int]$port, [string]$tokenFile, $protocol, [int]$milliseconds = 5000) {
  $reply = Invoke-DaemonRpc $port $tokenFile "hello" ([ordered]@{ client = "orrery-release"; protocol = $protocol }) $milliseconds
  if (-not $reply.ok) { throw "Daemon refused hello: $(ConvertTo-JsonText $reply.error)" }
  return $reply.result
}

function Assert-Hello($hello, $record, [string]$node) {
  # The managed process, exactly this release's version, protocol, capabilities and barrier.
  $owner = Get-CimInstance Win32_Process -Filter "ProcessId=$([int]$hello.processId)" -ErrorAction SilentlyContinue
  if ($null -eq $owner -or -not $owner.ExecutablePath -or
    [IO.Path]::GetFullPath($owner.ExecutablePath) -ne [IO.Path]::GetFullPath($node)) {
    throw "Daemon hello does not belong to this release's runtime"
  }
  if ($hello.orreryVersion -ne $record.version -or
    (ConvertTo-Canonical $hello.protocol) -ne (ConvertTo-Canonical $record.compatibility.protocol)) {
    throw "Unexpected daemon version or protocol: $($hello.orreryVersion) $(ConvertTo-Canonical $hello.protocol)"
  }
  $missing = @($record.compatibility.capabilities | Where-Object { @($hello.capabilities) -notcontains $_ })
  if ($missing.Count) { throw "Daemon is missing $($missing -join ', ')" }
  if (@($hello.methods) -notcontains "maintenance") { throw "Daemon has no admission barrier" }
}

function Wait-Hello([int]$port, [string]$tokenFile, $record, [string]$node, [int]$seconds, [scriptblock]$gone) {
  $deadline = [DateTime]::UtcNow.AddSeconds($seconds)
  $last = $null
  while ([DateTime]::UtcNow -lt $deadline) {
    if ($gone -and (& $gone)) { throw "The daemon exited before it said hello" }
    try {
      $hello = Invoke-Hello $port $tokenFile $record.compatibility.protocol
      Assert-Hello $hello $record $node
      return
    } catch {
      $last = $_.Exception.Message
      Start-Sleep -Milliseconds 500
    }
  }
  throw "Health check failed: $last"
}

# -- the setup ---------------------------------------------------------------------------------

function New-OrrerySetup([string]$version, [string]$root, [int]$port, [string]$bundle, [bool]$offline,
  [string]$expectAccount, [string]$expectRoot, [string]$expectCurrent, [bool]$update = $false) {
  if (-not $root) { $root = Join-Path $env:LOCALAPPDATA "orrery-server" }
  return @{
    Version = $version; Port = $port; Bundle = $bundle; Offline = $offline
    Root = [IO.Path]::GetFullPath($root).TrimEnd('\')
    ExpectAccount = $expectAccount; ExpectRoot = $expectRoot; ExpectCurrent = $expectCurrent
    Before = $null; Staging = $null; Fence = @()
    CreatedCurrent = $false; RegisteredTask = $false; StartsAt = $null
    # An update's: the release it leaves, how far it got (`closing`, `switching`, `opened`) and
    # the token it holds the daemon's admission with.
    Update = $update; From = $null; Phase = $null; Token = $null; Finished = $false
  }
}

function Get-RootPath($s, [string]$name) { return (Join-Path $s.Root $name) }
function Get-Release($s) { return (Join-Path (Join-Path $s.Root "releases") ("v" + $s.Version)) }
function Get-Receipt($s) { return (Join-Path (Join-Path $s.Root "receipts") ("v" + $s.Version + ".json")) }
function Get-Journal($s) { return (Get-RootPath $s ".setup-journal.json") }

function Get-Activation($s) { return (Get-RootPath $s "activation.json") }

function Get-Selected($text) {
  # The version `current.txt`'s text names, or `none`.
  if ($null -eq $text) { return "none" }
  return ([string]$text).Trim() -replace '^v', ''
}

function Get-AtVersion($s, [string]$version) {
  # The same setup, seen from another release of it: for its paths, receipt and health.
  $other = $s.Clone()
  $other.Version = $version
  return $other
}

function Compare-OrreryVersion([string]$left, [string]$right) {
  # Release order, below, at or above 0: a prerelease sorts before its release.
  $keys = foreach ($version in @($left, $right)) {
    if ($version -notmatch '^(\d+)\.(\d+)\.(\d+)(?:-(alpha|beta|rc)\.(\d+))?$') { throw "Unrecognised release version $version" }
    $label = if ($Matches[4]) { [array]::IndexOf(@("alpha", "beta", "rc"), $Matches[4]) } else { 3 }
    $number = if ($Matches[5]) { [long]$Matches[5] } else { [long]0 }
    , @([long]$Matches[1], [long]$Matches[2], [long]$Matches[3], [long]$label, $number)
  }
  for ($i = 0; $i -lt 5; $i++) {
    if ($keys[0][$i] -ne $keys[1][$i]) { return $keys[0][$i].CompareTo($keys[1][$i]) }
  }
  return 0
}

function Get-OurTask {
  return Get-ScheduledTask -TaskPath $TaskPath -TaskName $TaskName -ErrorAction SilentlyContinue
}

function Test-OurTask($task) {
  return ($null -ne $task) -and ([string]$task.Description).Contains($SetupMarker)
}

function Get-TaskRoot($task) {
  # The setup directory a task of this setup runs from: its working directory.
  if ($null -eq $task -or @($task.Actions).Count -ne 1) { return $null }
  return ([string]$task.Actions[0].WorkingDirectory).TrimEnd('\')
}

function Get-PendingJournal($s) {
  # What an interrupted run recorded before its first change, or $null. Read only.
  $path = Get-Journal $s
  if (-not (Test-Present $path)) { return $null }
  try {
    $journal = Read-Json $path
    if ($journal.by -ne $SetupMarker -or $null -eq (Get-Property $journal "before")) { throw "shape" }
  } catch {
    Refuse "$path is unreadable: inspect the server and remove it by hand."
  }
  # An interrupted update is settled by whichever run comes next: its journal says all it needs.
  if ($journal.operation -eq "update" -and $journal.root -eq $s.Root) { return $journal }
  if ($journal.operation -ne "setup" -or $journal.version -ne $s.Version -or $journal.root -ne $s.Root) {
    Refuse ("An interrupted setup of v$($journal.version) is pending here. Run that setup again to finish it, " +
      "or reconcile by hand; this run changes nothing.")
  }
  return $journal
}

function Get-Lifecycle($s) {
  # The version selected here, or `none` before a first install, as it will be once an
  # interrupted run is put back (or, for an update already `opened`, finished).
  $journal = Get-PendingJournal $s
  if ($null -ne $journal -and (Get-Property $journal "phase") -ne "opened") { return (Get-Selected $journal.before.current) }
  return (Get-Selected (Get-Snapshot (Get-RootPath $s "current.txt")))
}

function Test-OrreryReads {
  # Every later step reads scheduled tasks and processes, the inventory all of them. Over SSH, Windows
  # denies both to a standard account (#2659). Any error in either list refuses, and so does a list
  # without what is always there: some task, and this process. What a list does show is not a claim
  # that Windows showed everything.
  $why = "it was shown none"
  try {
    $tasks = @(Get-ScheduledTask -ErrorAction Stop)
    $self = @(Get-CimInstance Win32_Process -ErrorAction Stop | Where-Object { $_.ProcessId -eq $PID })
    if ($tasks.Count -and $self.Count) { return }
  } catch {
    $why = ([string]$_.Exception.Message).Trim().TrimEnd(".")
  }
  Refuse "$(Get-Account) can't read this machine's scheduled tasks and processes ($why). Over SSH, that needs an administrator account. Nothing was changed."
}

function Test-OrreryPlatform($s) {
  if ($env:OS -ne "Windows_NT" -or -not [Environment]::Is64BitOperatingSystem -or $env:PROCESSOR_ARCHITECTURE -ne "AMD64") {
    Refuse "This machine is not Windows x64 ($env:OS $env:PROCESSOR_ARCHITECTURE); this Orrery server bundle runs on Windows x64."
  }
  if ($PSVersionTable.PSVersion.Major -lt 5 -or ($PSVersionTable.PSVersion.Major -eq 5 -and $PSVersionTable.PSVersion.Minor -lt 1)) { Refuse "The Orrery server setup needs Windows PowerShell 5.1 or newer." }
  if (-not (Get-Command Register-ScheduledTask -ErrorAction SilentlyContinue)) {
    Refuse "The Task Scheduler cmdlets (ScheduledTasks) are not available. The Orrery server runs as a scheduled task."
  }
  Test-OrreryReads
  $os = [Environment]::OSVersion.Version
  Send-Step "platform" "ok" "Windows $($os.Major).$($os.Minor).$($os.Build) x64, PowerShell $($PSVersionTable.PSVersion)"
}

function Get-OrreryDriveType([string]$drive) {
  # What Windows says the volume behind `X:\` is: Fixed, Network, Removable, CDRom, Ram,
  # NoRootDirectory or Unknown. Any failure to tell is Unknown.
  try {
    return [string](New-Object IO.DriveInfo($drive)).DriveType
  } catch {
    return "Unknown"
  }
}

function Test-OrreryRootPath($s) {
  # The setup directory is a path on a local drive, and neither it nor any directory above it is
  # a link, junction or other reparse point: what the person confirmed is where every write goes.
  # Checked before anything else reads or writes there, marker or no marker: a marker says only
  # who wrote a directory, not where its path leads.
  if ($s.Root -notmatch '^[A-Za-z]:\\[^\\]') { Refuse "The setup directory $($s.Root) is not on a local drive. Nothing was changed." }
  # A drive letter is only syntax: a mapped network share has one too. What Windows says the
  # volume is decides, and only a fixed local disk holds the locks, files and task this setup
  # relies on.
  $kind = Get-OrreryDriveType $s.Root.Substring(0, 3)
  if ($kind -ne "Fixed") {
    Refuse "The setup directory $($s.Root) is on a $kind drive, not a fixed local disk. Set up on a local disk. Nothing was changed."
  }
  $path = $s.Root
  while ($path) {
    if ((Test-Present $path) -and (Test-Reparse $path)) {
      Refuse "The setup directory $($s.Root) leads through $path, which is a link or junction to somewhere else. Set up in a plain directory. Nothing was changed."
    }
    if ((Test-Present $path) -and -not [IO.Directory]::Exists($path)) { Refuse "$path is not a directory. Nothing was changed." }
    $path = [IO.Path]::GetDirectoryName($path)
  }
}

function Test-OrreryInventory($s) {
  Test-OrreryRootPath $s
  $found = New-Object System.Collections.Generic.List[string]
  $marker = Get-RootPath $s ".orrery-setup.json"
  if ((Test-Present $s.Root) -and -not (Test-PlainFile $marker)) {
    if (-not [IO.Directory]::Exists($s.Root) -or (Test-Reparse $s.Root) -or @(Get-ChildItem -LiteralPath $s.Root -Force).Count) {
      $found.Add("$($s.Root) exists and was not made by this setup")
    }
  }
  # A scheduled task for Orrery other than ours, or ours for another setup directory.
  foreach ($task in @(Get-ScheduledTask -ErrorAction SilentlyContinue | Where-Object { $_.TaskName -match '(^|[^a-z])orrery' -or $_.TaskPath -match '\\Orrery\\' })) {
    $ours = $task.TaskPath -eq $TaskPath -and $task.TaskName -eq $TaskName -and (Test-OurTask $task)
    if (-not $ours) { $found.Add("scheduled task $($task.TaskPath)$($task.TaskName)") }
    elseif ((Get-TaskRoot $task) -ne $s.Root) { $found.Add("scheduled task $($task.TaskPath)$($task.TaskName) for $(Get-TaskRoot $task)") }
  }
  # A launcher on PATH that runs Orrery, other than ours.
  foreach ($directory in @(([string]$env:PATH).Split([IO.Path]::PathSeparator) | Where-Object { $_ })) {
    foreach ($name in @("orrery.cmd", "orrery.bat", "orrery.ps1", "orrery.exe", "orrery-acp.cmd", "orrery-acp.bat", "orrery-acp.ps1", "orrery-acp.exe")) {
      $candidate = Join-Path $directory $name
      try {
        if (-not [IO.File]::Exists($candidate)) { continue }
        if ([IO.Path]::GetFullPath($directory).TrimEnd('\') -eq $s.Root) { continue }
        $stream = [IO.File]::OpenRead($candidate)
        try {
          $buffer = New-Object byte[] 65536
          $head = [Text.Encoding]::ASCII.GetString($buffer, 0, $stream.Read($buffer, 0, $buffer.Length))
        } finally {
          $stream.Dispose()
        }
      } catch {
        continue
      }
      if ($name -like "*.exe" -or $head -match $OrreryLauncher) { $found.Add("launcher $candidate") }
    }
  }
  # An Orrery process of this account that is not the managed daemon of this root.
  $releases = (Join-Path $s.Root "releases") + "\"
  $staging = Join-Path $s.Root $ScratchPrefix
  foreach ($process in @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue)) {
    if ($process.ProcessId -eq $PID -or -not $process.CommandLine -or $process.CommandLine -notmatch $OrreryProcess) { continue }
    if ($process.ExecutablePath -and $process.ExecutablePath.StartsWith($releases, [StringComparison]::OrdinalIgnoreCase)) { continue }
    # A release this setup is still testing: the run that stages it holds the fence, or was cut off
    # and is recovered.
    if ($process.ExecutablePath -and $process.ExecutablePath.StartsWith($staging, [StringComparison]::OrdinalIgnoreCase)) { continue }
    if ($process.CommandLine.Contains($SetupMarker)) { continue }
    # The task's own cmd.exe, running this root's launcher.
    if ($process.CommandLine.IndexOf((Get-RootPath $s "orrery-daemon.cmd"), [StringComparison]::OrdinalIgnoreCase) -ge 0) { continue }
    $owner = Invoke-CimMethod -InputObject $process -MethodName GetOwner -ErrorAction SilentlyContinue
    if ($null -eq $owner -or $owner.ReturnValue -ne 0) { continue }
    if ("$($owner.Domain)\$($owner.User)" -ne (Get-Account)) { continue }
    # Its id only: a command line can hold anything, secrets included.
    $found.Add("process $($process.ProcessId)")
  }
  if ($found.Count) { Refuse ("Found an Orrery installation this setup did not make: " + ($found -join "; ") + ". " + $Guidance) }
  Send-Step "inventory" "ok" "no unmanaged Orrery installation"
}

function Test-OrreryAccount($s) {
  $account = Get-Account
  if ($s.ExpectAccount -and $account -ne $s.ExpectAccount) {
    Refuse "This connection runs as $account, not $($s.ExpectAccount) as confirmed. Nothing was changed."
  }
  Send-Step "account" "ok" $account
}

function Get-ReleaseDigests($s, [string]$release) {
  # What a receipt vouches for: every path, kind and content of the release, and its record.
  try {
    $record = Read-Json (Join-Path $release ".orrery-release.json")
  } catch {
    Refuse "$release has no readable release record. $Reconcile"
  }
  if ($record.source -ne "bundle" -or $record.version -ne $s.Version -or $record.node -ne $BundleNode -or $record.entry -ne $BundleEntry) {
    Refuse "$release is not the server bundle for v$($s.Version). $Reconcile"
  }
  $base = [IO.Path]::GetFullPath($release).TrimEnd('\') + "\"
  $entries = New-Object System.Collections.Generic.List[string]
  $items = @(Get-ChildItem -LiteralPath $release -Recurse -Force | ForEach-Object {
      [pscustomobject]@{ item = $_; relative = $_.FullName.Substring($base.Length).Replace('\', '/') }
    } | Sort-Object relative -CaseSensitive)
  foreach ($entry in $items) {
    $relative = ConvertTo-Json -Compress -InputObject $entry.relative
    if (($entry.item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
      Refuse "$release holds $($entry.relative), which is a link. $Reconcile"
    }
    if ($entry.item.PSIsContainer) { $entries.Add("[$relative,""dir""]") }
    else { $entries.Add("[$relative,""file"",""$(Get-Sha256 $entry.item.FullName)""]") }
  }
  return [ordered]@{ tree = (Get-TextSha256 ("[" + ($entries -join ",") + "]")); entries = $entries.Count }
}

function Get-WantedReceipt($s, [string]$staged) {
  $digests = Get-ReleaseDigests $s $staged
  return [ordered]@{ by = $SetupMarker; version = $s.Version; release = (Get-Release $s); tree = $digests.tree; entries = $digests.entries }
}

function Test-OrreryRelease($s) {
  # `releases\vVERSION` is the release this setup staged from the verified bundle: a plain
  # directory of `releases`, and its receipt still matches.
  $release = Get-Release $s
  $releases = Join-Path $s.Root "releases"
  if ((Test-Reparse $releases) -or (Test-Reparse $release) -or -not [IO.Directory]::Exists($release)) {
    Refuse "$release is not a directory of $releases. $Reconcile"
  }
  try {
    $receipt = Read-Json (Get-Receipt $s)
  } catch {
    Refuse "$release has no receipt from this setup. $Reconcile"
  }
  if ((ConvertTo-Canonical $receipt) -ne (ConvertTo-Canonical (Get-WantedReceipt $s $release))) {
    Refuse "$release changed since this setup staged and verified it. $Reconcile"
  }
}

function Get-WantedManifest($s) {
  return [ordered]@{
    root = $s.Root; repository = $BundleRepository; cwd = $s.Root; platform = $BundlePlatform
    cliConfig = (Get-RootPath $s "orrery.config.yaml"); daemonConfig = (Get-RootPath $s "orrery.config.yaml")
    acpConfig = (Get-RootPath $s "orrery-kepler.config.yaml"); url = "http://127.0.0.1:$($s.Port)"
    service = "$TaskPath$TaskName"; scheduledTask = $true
    setup = $SetupMarker
  }
}

function Get-ExistingManifest($s) {
  # Read only: the deployment.json there is, checked to be this setup's with the keys it owns as
  # they must be. Refused before anything is written otherwise.
  $path = Get-RootPath $s "deployment.json"
  if (-not (Test-Present $path)) { return $null }
  $wanted = Get-WantedManifest $s
  try {
    $existing = Read-Json $path
  } catch {
    Refuse "$path is not readable JSON. Repair it by hand."
  }
  if ($existing -isnot [System.Management.Automation.PSCustomObject] -or $existing.setup -ne $SetupMarker) {
    Refuse "$path was not written by this setup. $Guidance"
  }
  if ($existing.url -ne $wanted.url) { Refuse "This server already listens on $($existing.url); set up with that port." }
  foreach ($key in $OwnedKeys) {
    $property = $existing.PSObject.Properties[$key]
    if ($null -ne $property -and (ConvertTo-JsonText $property.Value) -ne (ConvertTo-JsonText $wanted[$key])) {
      Refuse "$path sets $key to $(ConvertTo-JsonText $property.Value), not $(ConvertTo-JsonText $wanted[$key]). Repair it by hand; setup does not rewrite it."
    }
  }
  return $existing
}

function Test-OrreryExisting($s) {
  $null = Get-PendingJournal $s
  foreach ($name in $OwnedFiles + @("current.txt")) {
    $path = Get-RootPath $s $name
    if ((Test-Present $path) -and -not (Test-PlainFile $path)) { Refuse "$path is not a plain file this setup wrote. Repair it by hand." }
  }
  $null = Get-ExistingManifest $s
  Test-OrreryTaskIdentity $s
  $current = Get-RootPath $s "current.txt"
  if (Test-Present $current) {
    $selected = [IO.File]::ReadAllText($current).Trim()
    if ($s.Update) {
      # -Inspect recovers nothing: it judges the release an interrupted update will be put back to.
      if ($null -ne (Get-PendingJournal $s)) { $selected = "v" + (Get-Lifecycle $s) }
      Test-OrreryUpdatable $s $selected
      return
    }
    if ($selected -ne "v$($s.Version)") {
      Refuse "$current selects $selected, not v$($s.Version). Setup never changes which release a server runs: update the server instead (docs/MULTI-MACHINE.md)."
    }
    Test-OrreryRelease $s
    Send-Step "existing" "ok" "v$($s.Version) is selected and verified"
  } elseif ($s.Update) {
    Refuse (Get-NothingToUpdate $s)
  } elseif (Test-Present (Get-Release $s)) {
    Test-OrreryRelease $s
    Send-Step "existing" "ok" "v$($s.Version) is staged and verified"
  } else {
    Send-Step "existing" "ok" "nothing selected yet"
  }
}

function Get-NothingToUpdate($s) { return "There is no Orrery server in $($s.Root) to update. Set it up first. Nothing was changed." }

function Test-OrreryUpdatable($s, [string]$selected) {
  # An update starts from a release this setup staged and verified, and only moves forward.
  if (-not $selected.StartsWith("v") -or $selected.Substring(1) -notmatch $VersionPattern) {
    Refuse "$(Get-RootPath $s "current.txt") names $selected, which is not a release. $Reconcile"
  }
  $from = $selected.Substring(1)
  if ((Compare-OrreryVersion $s.Version $from) -le 0) {
    Refuse "The server runs $from; an update only moves forward, so it does not go to $($s.Version). Nothing was changed."
  }
  Test-OrreryRelease (Get-AtVersion $s $from)
  if (Test-Present (Get-Release $s)) { Test-OrreryRelease $s }
  $s.From = $from
  Send-Step "existing" "ok" "v$from is selected and verified"
}

function Open-Lock([string]$path) {
  return [IO.File]::Open($path, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
}

function Enter-OrreryFence($s) {
  # The admission and update locks, held exclusively to the end of the run.
  Test-OrreryConfirmed $s $true
  $null = [IO.Directory]::CreateDirectory($s.Root)
  $marker = Get-RootPath $s ".orrery-setup.json"
  if (-not (Test-PlainFile $marker)) { $null = Write-TextFile $marker ((ConvertTo-JsonText ([ordered]@{ by = $SetupMarker; version = 1 })) + "`n") }
  foreach ($name in @("admission.lock", "update.lock")) {
    try {
      $s.Fence += , (Open-Lock (Get-RootPath $s $name))
    } catch {
      Refuse ("Another setup, an update or an Orrery command is running on this server ($($_.Exception.Message.Trim())). " +
        "Run the setup again once it has finished.")
    }
  }
  $journal = Get-PendingJournal $s
  if ((Test-Present (Get-Activation $s)) -and ($null -eq $journal -or $journal.operation -ne "update")) { Refuse "An interrupted update is pending on this server; resolve it first." }
  Send-Step "fence" "ok" "no setup or update is running"
}

function Exit-OrreryFence($s) {
  foreach ($handle in $s.Fence) { $handle.Dispose() }
  $s.Fence = @()
}

function Get-TaskXml {
  # The task as rollback registers it again: all of it, its description (and so the setup's
  # ownership marker) included.
  $task = Get-OurTask
  if ($null -eq $task) { return $null }
  return [string](Export-ScheduledTask -TaskPath $TaskPath -TaskName $TaskName)
}

function Get-TaskShape($xml) {
  # For comparing a task with what it was: its whole definition but the registration date,
  # which registering the same definition again may rewrite.
  if ($null -eq $xml) { return $null }
  return ([string]$xml -replace '(?s)<Date>.*?</Date>', '')
}

function Get-Sid([string]$account) {
  if ($account -match '^S-1-') { return $account }
  return (New-Object Security.Principal.NTAccount($account)).Translate([Security.Principal.SecurityIdentifier]).Value
}

function Get-TaskDrift($s, $task) {
  # Why the managed task is not one of the two definitions this setup registers, as to who it
  # runs as, with what privilege and when; $null when it is one. An identity or privilege this
  # setup did not give it is never reused or replaced: it is refused for the person to look at.
  try {
    $runsAs = Get-Sid ([string]$task.Principal.UserId)
  } catch {
    return "it runs as $($task.Principal.UserId), which is not an account here"
  }
  if ($runsAs -ne [Security.Principal.WindowsIdentity]::GetCurrent().User.Value) { return "it runs as $($task.Principal.UserId), not $(Get-Account)" }
  if ([string]$task.Principal.RunLevel -ne "Limited") { return "it runs with $($task.Principal.RunLevel) privileges, not Limited" }
  $triggers = @($task.Triggers)
  if ($triggers.Count -ne 1) { return "it has $($triggers.Count) triggers, not one" }
  $kind = $triggers[0].CimClass.CimClassName
  $logon = [string]$task.Principal.LogonType
  if ($kind -eq "MSFT_TaskBootTrigger" -and $logon -eq "S4U") { return $null }
  if ($kind -eq "MSFT_TaskLogonTrigger" -and $logon -eq "Interactive") {
    try {
      if ((Get-Sid ([string]$triggers[0].UserId)) -eq $runsAs) { return $null }
    } catch {
      $null = $_
    }
    return "it starts at the logon of $($triggers[0].UserId), not of $(Get-Account)"
  }
  return "it starts on $kind with logon type $logon, which this setup never registers"
}

function Test-OrreryTaskIdentity($s) {
  # Read only, before any change: the managed task, if there is one, is still as this setup
  # registered it as to identity, privilege and trigger.
  $task = Get-OurTask
  if (-not (Test-OurTask $task) -or (Get-TaskRoot $task) -ne $s.Root) { return }
  $drift = Get-TaskDrift $s $task
  if ($drift) { Refuse "The scheduled task $TaskPath$TaskName changed since this setup registered it: $drift. Check it, and remove it by hand to set up again." }
}

function Get-OrreryState($s) {
  # The task, selection and files this setup may change, as they are now: a plain object, the
  # same whether it was just read or read back from a journal.
  $task = Get-OurTask
  $files = [ordered]@{}
  foreach ($name in $OwnedFiles) { $files[$name] = Get-Snapshot (Get-RootPath $s $name) }
  $state = [ordered]@{
    task = Get-TaskXml
    active = ($null -ne $task -and [string]$task.State -eq "Running")
    current = Get-Snapshot (Get-RootPath $s "current.txt")
    files = $files
  }
  return (ConvertFrom-Json -InputObject (ConvertTo-JsonText $state))
}

function Test-OrreryFinishes($s) {
  # Whether this run is the very update an interrupted one was recorded as done with: the same
  # release, asked for from the one that update left. It has only to be finished.
  if (-not $s.Update) { return $false }
  $journal = Get-PendingJournal $s
  if ($null -eq $journal -or $journal.operation -ne "update" -or (Get-Property $journal "phase") -ne "opened") { return $false }
  if ($journal.version -ne $s.Version) { return $false }
  return (-not $s.ExpectCurrent -or $s.ExpectCurrent -eq (Get-Selected $journal.before.current))
}

function Test-OrreryConfirmed($s, [bool]$quiet = $false) {
  if ($s.ExpectRoot -and $s.Root -ne $s.ExpectRoot) {
    Refuse "The setup directory is $($s.Root), not $($s.ExpectRoot) as confirmed. Nothing was changed."
  }
  if ($s.Update -and (Get-Lifecycle $s) -eq "none") { Refuse (Get-NothingToUpdate $s) }
  if ($s.ExpectCurrent -and (Get-Lifecycle $s) -ne $s.ExpectCurrent -and -not (Test-OrreryFinishes $s)) {
    $now = Get-Lifecycle $s
    if ($s.Update -and $now -eq $s.Version -and $null -eq (Get-PendingJournal $s)) {
      # Perhaps this very update, done before its answer was heard. Said only with the locks held
      # and nothing pending (the fence refuses otherwise): another update may be on its way.
      if ($quiet) { return }
      Refuse "Already updated: it runs $now, and no update is pending. Nothing was changed."
    }
    if ($s.Update) { Refuse "Server moved: it runs $now, not the $($s.ExpectCurrent) this update was confirmed against. Nothing was changed." }
    $found = if ($now -eq "none") { "a first install" } else { "a server that runs v$now" }
    Refuse "This is now $found, not what was confirmed. Check the server again. Nothing was changed."
  }
  if (-not $quiet) { Send-Step "confirmed" "ok" "$(Get-Account), $($s.Root)" }
}

function Invoke-OrreryRecover($s) {
  $journal = Get-PendingJournal $s
  if ($null -eq $journal) { Send-Step "recover" "ok" "no interrupted setup"; return }
  if ($journal.operation -eq "update") {
    $finishes = Test-OrreryFinishes $s
    $problems = Restore-OrreryUpdate $s $journal
    if ($problems.Count) { throw ("Could not settle an interrupted update to v$($journal.version): " + ($problems -join "; ")) }
    [IO.File]::Delete((Get-Journal $s))
    if ((Get-Property $journal "phase") -eq "opened") { Send-Step "recover" "repaired" "finished an interrupted update to v$($journal.version)" }
    else { Send-Step "recover" "repaired" "put back v$(Get-Selected $journal.before.current) after an interrupted update to v$($journal.version)" }
    $s.Finished = $finishes
    return
  }
  $problems = Restore-OrreryState $s $journal.before (Get-Property $journal "staging")
  if ($problems.Count) { throw ("Could not put back what an interrupted setup changed: " + ($problems -join "; ")) }
  [IO.File]::Delete((Get-Journal $s))
  Send-Step "recover" "repaired" "put back what an interrupted setup had changed"
}

function Start-OrreryJournal($s) {
  $s.Before = Get-OrreryState $s
  $s.Staging = $null
  Write-OrreryJournal $s
}

function Write-OrreryJournal($s) {
  $operation = if ($s.Update) { "update" } else { "setup" }
  $journal = [ordered]@{ by = $SetupMarker; operation = $operation; version = $s.Version; root = $s.Root; before = $s.Before }
  if ($s.Staging) { $journal.staging = $s.Staging }
  if ($s.Phase) { $journal.phase = $s.Phase; $journal.token = $s.Token }
  $null = Write-TextFile (Get-Journal $s) ((ConvertTo-JsonText $journal) + "`n")
}

function Stop-OrreryDaemon($s) {
  # Stopping the task ends its cmd.exe; the daemon it started is ended by its runtime's path.
  Stop-ScheduledTask -TaskPath $TaskPath -TaskName $TaskName -ErrorAction SilentlyContinue
  $releases = (Join-Path $s.Root "releases") + "\"
  foreach ($process in @(Get-CimInstance Win32_Process -Filter "Name='node.exe'" -ErrorAction SilentlyContinue)) {
    if ($process.ExecutablePath -and $process.ExecutablePath.StartsWith($releases, [StringComparison]::OrdinalIgnoreCase)) {
      Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue
    }
  }
}

function Get-OwnedScratch($s, $staging) {
  # A journal's staging scratch, only if it is one this setup makes.
  if (-not $staging) { return $null }
  $path = [IO.Path]::GetFullPath([string]$staging)
  if ([IO.Path]::GetDirectoryName($path) -ne $s.Root -or -not [IO.Path]::GetFileName($path).StartsWith($ScratchPrefix) -or (Test-Reparse $path)) {
    return $null
  }
  return $path
}

function Stop-OrreryLeftover([int]$id, [string]$scratch) {
  # End process $id only if its program is in $scratch. The id may be another process's by now, so
  # its handle is opened first: while that is held Windows gives the id to no other process, and the
  # path read, the kill and the wait are all about this one. One that can't be told is left alone.
  $process = $null
  try {
    $process = [Diagnostics.Process]::GetProcessById($id)
    $null = $process.Handle
    if (-not $process.MainModule.FileName.StartsWith($scratch + "\", [StringComparison]::OrdinalIgnoreCase)) { return }
    $process.Kill()
    $null = $process.WaitForExit($StopSeconds * 1000)
  } catch {
    # Gone already, or not ours to open: if it does run from the scratch, removing that says so.
    $null = $_
  } finally {
    if ($null -ne $process) { $process.Dispose() }
  }
}

function Remove-OrreryScratch([string]$scratch) {
  # Windows deletes no program that runs. Under the fence, whatever still runs from here was
  # started by a run that ended before it could end it.
  foreach ($process in @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue)) {
    if (-not $process.ExecutablePath -or -not $process.ExecutablePath.StartsWith($scratch + "\", [StringComparison]::OrdinalIgnoreCase)) { continue }
    Stop-OrreryLeftover $process.ProcessId $scratch
  }
  Remove-Item -LiteralPath $scratch -Recurse -Force
}

function Restore-OrreryState($s, $before, $staging) {
  # Put the task, `current.txt` and this setup's files back as `before`, remove the run's own
  # scratch, then check. Returns what could not be put back or confirmed. A release in
  # `releases\` is never removed: it is not this transaction's to remove.
  $problems = New-Object System.Collections.Generic.List[string]
  $attempt = {
    param([string]$what, [scriptblock]$action)
    try { & $action } catch { $problems.Add("${what}: $($_.Exception.Message)") }
  }
  $now = Get-OrreryState $s
  if ($now.active -and -not $before.active) { & $attempt "stop" { Stop-OrreryDaemon $s } }
  if ((Get-TaskShape $now.task) -cne (Get-TaskShape $before.task)) {
    & $attempt "scheduled task" {
      if ($null -eq $before.task) { Unregister-ScheduledTask -TaskPath $TaskPath -TaskName $TaskName -Confirm:$false }
      else { $null = Register-ScheduledTask -TaskPath $TaskPath -TaskName $TaskName -Xml $before.task -Force }
    }
  }
  if ($now.current -cne $before.current) {
    & $attempt "current.txt" {
      $path = Get-RootPath $s "current.txt"
      if ($null -eq $before.current) { [IO.File]::Delete($path) } else { $null = Write-TextFile $path $before.current }
    }
  }
  foreach ($name in $OwnedFiles) {
    $prior = $before.files.$name
    if ($now.files.$name -cne $prior) {
      & $attempt $name {
        $path = Get-RootPath $s $name
        if ($null -eq $prior) { [IO.File]::Delete($path) } else { $null = Write-TextFile $path $prior }
      }
    }
  }
  $scratch = Get-OwnedScratch $s $staging
  if ($scratch -and (Test-Present $scratch)) { & $attempt "staging scratch" { Remove-OrreryScratch $scratch } }
  if ($before.active -and -not (Get-OrreryState $s).active) { & $attempt "start" { Start-ScheduledTask -TaskPath $TaskPath -TaskName $TaskName } }
  $after = Get-OrreryState $s
  if ($scratch -and (Test-Present $scratch)) { $problems.Add("the staging scratch is still there") }
  foreach ($name in $OwnedFiles) {
    if ($after.files.$name -cne $before.files.$name) { $problems.Add("$name is not back as it was") }
  }
  if ((Get-TaskShape $after.task) -cne (Get-TaskShape $before.task)) { $problems.Add("the scheduled task is not back as it was") }
  # Restored, it is this setup's again, for this directory: the next run accepts it as such.
  if ($null -ne $before.task -and -not ((Test-OurTask (Get-OurTask)) -and (Get-TaskRoot (Get-OurTask)) -eq $s.Root)) {
    $problems.Add("the scheduled task is not this setup's for $($s.Root) again")
  }
  if ($after.current -cne $before.current) { $problems.Add("current.txt is not back as it was") }
  if ($after.active -and -not $before.active) { $problems.Add("the daemon is still running") }
  if ($before.active -and -not $after.active) { $problems.Add("the daemon is not running again") }
  return , $problems
}

function Get-Launcher([string]$kind, $s) {
  # Paths relative to the launcher itself (%~dp0), so a directory with any name works.
  $head = @(
    "@echo off",
    "rem ${SetupMarker}: the managed Orrery $kind launcher (#1238).",
    "setlocal"
  )
  # The launcher starts a daemon that crashed again (#2727). The task's own restart settings were not
  # seen to: on Windows 11 a task whose launcher ended with an error stayed ended. That they do not
  # add to this launcher's limit is checked in tests/windows-setup/crash.ps1.
  if ($kind -eq "daemon") { $head += @('set "ORRERY_CRASHES="', 'set "ORRERY_CRASH_HOUR="', ":start") }
  $head += @(
    'set "ORRERY_CURRENT="',
    'set /p ORRERY_CURRENT=<"%~dp0current.txt"',
    'if not defined ORRERY_CURRENT goto none',
    'set "ORRERY_RELEASE=%~dp0releases\%ORRERY_CURRENT%"',
    'set "ORRERY_CURRENT="',
    'set "ORRERY_MAINTENANCE_TOKEN="',
    'set "ORRERY_ADMISSION_FILE="'
  )
  # While an update switches releases (activation.json), no command starts, and a daemon that
  # starts takes no work until the update opens it.
  # The daemon also ends with this launcher: stopping the task ends only the launcher (#2424).
  $head += if ($kind -eq "daemon") { @('set "ORRERY_ADMISSION_FILE=%~dp0activation.json"', 'set "ORRERY_STOP_WITH_LAUNCHER=1"') } else { 'if exist "%~dp0activation.json" goto updating' }
  $run = '"%ORRERY_RELEASE%\runtime\node.exe" "%ORRERY_RELEASE%\orrery-daemon.mjs"'
  $line = switch ($kind) {
    "cli" { "$run --config ""%~dp0orrery.config.yaml"" %*" }
    "acp" { "$run --config ""%~dp0orrery-kepler.config.yaml"" acp %*" }
    "daemon" { "$run --config ""%~dp0orrery.config.yaml"" --cwd ""%~dp0."" serve --host 127.0.0.1 --port $($s.Port)" }
  }
  $ended = if ($kind -ne "daemon") { @($line, "exit /b %ERRORLEVEL%") } else {
    # Crashes are counted within one hour of the clock (date and hour, compared as text: their format
    # is the machine's) and from 0 again in the next, so across a full hour there can be twice as many.
    # One line up to the goto: cmd.exe reads this file as it goes, and an update may have rewritten it.
    @("$line && exit /b 0 || goto crashed", ":crashed",
      'set "ORRERY_CODE=%ERRORLEVEL%"',
      'if not "%ORRERY_CRASH_HOUR%"=="%DATE% %TIME:~0,2%" set "ORRERY_CRASHES=0"',
      'set "ORRERY_CRASH_HOUR=%DATE% %TIME:~0,2%"',
      'set /a ORRERY_CRASHES+=1 >nul',
      "if %ORRERY_CRASHES% gtr $CrashRestarts exit /b %ORRERY_CODE%",
      """%SystemRoot%\System32\ping.exe"" -n $($CrashWaitSeconds + 1) 127.0.0.1 >nul",
      "goto start")
  }
  $tail = $ended + @(":none", "echo orrery: no release is selected here 1>&2", "exit /b 1",
    ":updating", "echo orrery: this server is being updated; try again in a minute 1>&2", "exit /b 1")
  return (($head + $tail) -join "`r`n") + "`r`n"
}

function Install-OrreryFiles($s) {
  $manifest = Get-WantedManifest $s
  $changed = New-Object System.Collections.Generic.List[string]
  $repaired = New-Object System.Collections.Generic.List[string]
  $path = Get-RootPath $s "deployment.json"
  $existing = Get-ExistingManifest $s
  if ($null -ne $existing) {
    $missing = @($manifest.Keys | Where-Object { $null -eq $existing.PSObject.Properties[$_] })
    if ($missing.Count) {
      foreach ($key in $missing) { $existing | Add-Member -NotePropertyName $key -NotePropertyValue $manifest[$key] }
      $null = Write-TextFile $path ((ConvertTo-JsonText $existing) + "`n")
      $repaired.Add("deployment.json (" + ($missing -join ", ") + ")")
    }
  } else {
    $null = Write-TextFile $path ((ConvertTo-JsonText $manifest) + "`n")
    $changed.Add("deployment.json")
  }
  foreach ($name in @("orrery.config.yaml", "orrery-kepler.config.yaml")) {
    if (-not (Test-Present (Get-RootPath $s $name))) {
      $null = Write-TextFile (Get-RootPath $s $name) $ServerConfig
      $changed.Add($name)
    }
  }
  foreach ($pair in @(@("orrery.cmd", "cli"), @("orrery-acp.cmd", "acp"), @("orrery-daemon.cmd", "daemon"))) {
    if (Write-TextFile (Get-RootPath $s $pair[0]) (Get-Launcher $pair[1] $s)) { $changed.Add($pair[0]) }
  }
  $result = if ($changed.Count) { "changed" } elseif ($repaired.Count) { "repaired" } else { "ok" }
  Send-Step "files" $result ((@($changed) + @($repaired)) -join ", ")
}

function Get-BundleNames([string]$version) {
  $stem = "orrery-server-$version-$BundlePlatform"
  return [ordered]@{ stem = $stem; archive = "$stem.zip"; manifest = "$stem.manifest.json"; signature = "$stem.manifest.json.sigstore.json" }
}

function Copy-Checked([string]$source, [string]$target, [long]$limit, [string]$what) {
  if (-not (Test-PlainFile $source) -or (Get-Item -LiteralPath $source -Force).Length -gt $limit) {
    throw "$what is missing, or not a regular file within its size limit"
  }
  Copy-Item -LiteralPath $source -Destination $target
}

function Get-OrreryUrlLabel([string]$url) {
  # Where a download goes, for a message: scheme, host and path only. A release asset's redirect
  # carries temporary signed query parameters, which never reach a log.
  try { return (New-Object Uri($url)).GetLeftPart([UriPartial]::Path) } catch { return "an address that is not a URL" }
}

function Open-OrreryResponse([string]$url, [int]$timeout, [string]$accept) {
  # One request, no redirect followed, answered within $timeout milliseconds. An HTTP status other
  # than 2xx comes back as its response too.
  $request = [Net.HttpWebRequest][Net.WebRequest]::Create($url)
  $request.AllowAutoRedirect = $false
  $request.UserAgent = "orrery-server-setup"
  $request.Timeout = $timeout
  $request.ReadWriteTimeout = $timeout
  if ($accept) { $request.Accept = $accept }
  try {
    return $request.GetResponse()
  } catch {
    $failure = $_.Exception
    if ($failure -is [Management.Automation.MethodInvocationException]) { $failure = $failure.InnerException }
    if ($failure -isnot [Net.WebException] -or $null -eq $failure.Response) {
      # Named by its kind only: a .NET message may quote the whole address.
      $kind = if ($failure -is [Net.WebException]) { [string]$failure.Status } else { $failure.GetType().Name }
      throw "Download failed ($kind): $(Get-OrreryUrlLabel $url)"
    }
    return $failure.Response
  }
}

function Invoke-OrreryDownload([string]$url, [string]$target, [long]$limit, [int]$seconds, [string]$accept = "") {
  # HTTPS only, every redirect included, at most $limit bytes, written to a file that must not
  # exist yet, and finished within $seconds in all (redirects, waits and the transfer together),
  # so a stalled or trickling server never holds the setup's fence past that. A download that
  # fails leaves no file behind.
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
  $deadline = [long]$seconds * 1000
  $clock = [Diagnostics.Stopwatch]::StartNew()
  $created = $false
  try {
    for ($hop = 0; $hop -lt 10; $hop++) {
      $label = Get-OrreryUrlLabel $url
      if (-not $url.StartsWith("https://")) { throw "Downloads must use HTTPS: $label" }
      $left = $deadline - $clock.ElapsedMilliseconds
      if ($left -le 0) { throw "Download did not finish within $seconds seconds: $label" }
      $response = Open-OrreryResponse $url ([int][Math]::Min(60000, $left)) $accept
      try {
        $code = [int]$response.StatusCode
        if ($code -ge 300 -and $code -lt 400) {
          $location = [string]$response.Headers["Location"]
          if (-not $location) { throw "Download redirected nowhere: $label" }
          $url = [string](New-Object Uri((New-Object Uri($url)), $location)).AbsoluteUri
          continue
        }
        if ($code -ne 200) { throw "Download failed with HTTP $code`: $label" }
        $stream = $response.GetResponseStream()
        $file = [IO.File]::Open($target, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        $created = $true
        try {
          $buffer = New-Object byte[] 1048576
          $total = [long]0
          while ($true) {
            $left = $deadline - $clock.ElapsedMilliseconds
            if ($left -le 0) { throw "Download did not finish within $seconds seconds: $label" }
            # Each read waits at most what is left of the deadline.
            if ($stream.CanTimeout) { $stream.ReadTimeout = [int][Math]::Min(60000, $left) }
            try {
              $read = $stream.Read($buffer, 0, $buffer.Length)
            } catch {
              if ($clock.ElapsedMilliseconds -ge $deadline) { throw "Download did not finish within $seconds seconds: $label" }
              throw "Download broke off: $label"
            }
            if ($read -le 0) { break }
            $total += $read
            if ($total -gt $limit) { throw "Download exceeds $limit bytes: $label" }
            $file.Write($buffer, 0, $read)
          }
        } finally {
          $file.Dispose()
        }
        if ($clock.ElapsedMilliseconds -gt $deadline) { throw "Download did not finish within $seconds seconds: $label" }
        return
      } finally {
        $response.Dispose()
      }
    }
    throw "Download redirected too often: $label"
  } catch {
    if ($created -and [IO.File]::Exists($target)) { [IO.File]::Delete($target) }
    throw
  }
}

function Get-OrreryReleaseBundle($s, [string]$downloads) {
  # The three files release vVERSION records, by its API record: a published release of exactly
  # that version whose notes hold exactly one Windows bundle record, each asset at its recorded
  # digest, and each download checked against it.
  $names = Get-BundleNames $s.Version
  $recordFile = Join-Path $downloads "release.json"
  Invoke-OrreryDownload "https://api.github.com/repos/$BundleRepository/releases/tags/v$($s.Version)" $recordFile 4MB $DownloadSmallSeconds "application/vnd.github+json"
  $published = Read-Json $recordFile
  [IO.File]::Delete($recordFile)
  $prerelease = $s.Version.Contains("-")
  if ($published.draft -or [bool]$published.prerelease -ne $prerelease -or $published.tag_name -ne "v$($s.Version)") {
    throw "Target is not a published release of that version"
  }
  $body = [string]$published.body
  $records = [regex]::Matches($body, $BundleRecordPattern)
  if ($records.Count -ne 1 -or ([regex]::Matches($body, [regex]::Escape($BundleRecordToken))).Count -ne 1) {
    throw "Release v$($s.Version) has no complete Windows server bundle yet (no single $BundleRecordToken record); retry later"
  }
  $recorded = [ordered]@{
    $names.archive = $records[0].Groups[1].Value; $names.manifest = $records[0].Groups[2].Value; $names.signature = $records[0].Groups[3].Value
  }
  foreach ($name in $recorded.Keys) {
    $asset = @($published.assets | Where-Object { $_.name -eq $name }) | Select-Object -First 1
    if ($null -eq $asset -or -not $asset.browser_download_url -or $asset.digest -ne "sha256:$($recorded[$name])") {
      throw "Release v$($s.Version)'s $name is missing or not the recorded one; retry later"
    }
    $limit, $seconds = if ($name -eq $names.archive) { $BundleMaxBytes, $DownloadArchiveSeconds } else { 4MB, $DownloadSmallSeconds }
    Invoke-OrreryDownload ([string]$asset.browser_download_url) (Join-Path $downloads $name) $limit $seconds
    if ((Get-Sha256 (Join-Path $downloads $name)) -ne $recorded[$name]) { throw "Downloaded $name is not the recorded file" }
  }
}

function Get-OrreryCosign($s) {
  # The pinned cosign, fetched (or taken from the carried bundle) once and re-hashed every use.
  $tools = Get-RootPath $s "tools"
  $null = [IO.Directory]::CreateDirectory($tools)
  $path = Join-Path $tools "cosign-$CosignVersion-windows-amd64.exe"
  if (-not (Test-Present $path)) {
    $partial = Join-Path $tools ("cosign-{0}.partial" -f [guid]::NewGuid().ToString("n"))
    try {
      if ($s.Offline) {
        # Offline: the carried cosign or nothing. The network is never tried.
        Copy-Checked (Join-Path $s.Bundle $CosignName) $partial 256MB "Pushed cosign"
        if ((Get-Sha256 $partial) -ne $CosignSha256) { throw "Pushed cosign does not match its pinned digest" }
      } else {
        Invoke-OrreryDownload "https://github.com/sigstore/cosign/releases/download/$CosignVersion/$CosignName" $partial 256MB $DownloadCosignSeconds
        if ((Get-Sha256 $partial) -ne $CosignSha256) { throw "Downloaded cosign does not match its pinned digest" }
      }
      [IO.File]::Move($partial, $path)
    } finally {
      if ([IO.File]::Exists($partial)) { [IO.File]::Delete($partial) }
    }
  }
  if (-not (Test-PlainFile $path) -or (Get-Sha256 $path) -ne $CosignSha256) {
    throw "$path does not match the pinned cosign digest; remove it to fetch it again"
  }
  return $path
}

function Test-OrrerySignature($s, [string]$manifest, [string]$signature, [string]$trustedRoot) {
  # The manifest's signature, by the pinned signer only. Throws when it is not.
  $cosign = Get-OrreryCosign $s
  $tuf = Join-Path (Get-RootPath $s "tools") "sigstore"
  $null = [IO.Directory]::CreateDirectory($tuf)
  $arguments = @("verify-blob", $manifest, "--bundle", $signature,
    "--certificate-identity", $BundleSigner, "--certificate-oidc-issuer", $BundleIssuer,
    "--certificate-github-workflow-repository", $BundleRepository,
    "--certificate-github-workflow-ref", "refs/heads/main",
    "--certificate-github-workflow-trigger", $BundleTrigger)
  if ($trustedRoot) { $arguments += @("--trusted-root", $trustedRoot) }
  $result = Invoke-Program $cosign $arguments $tuf @{ TUF_ROOT = $tuf; HOME = $tuf; USERPROFILE = $tuf }
  if ($result.code -ne 0) {
    $lines = @(("$($result.stdout)`n$($result.stderr)").Split("`n") | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    $detail = if ($lines.Count) { $lines[-1] } else { "no output" }
    throw "Bundle signature refused: $detail"
  }
}

function Get-PushedTrustedRoot($s, [string]$directory) {
  $path = Join-Path $s.Bundle $PushedTrustedRoot
  $copy = Join-Path $directory $PushedTrustedRoot
  Copy-Checked $path $copy $TrustedRootMax "Pushed trusted root"
  if ($TrustedRootSha256 -notcontains (Get-Sha256 $copy)) {
    throw "Pushed trusted root is not one this release trusts; update Orrery, or set up with internet access"
  }
  return $copy
}

function Test-OrreryBundle($s, [string]$downloads) {
  # Signature first (pinned signer), then the manifest, then the archive's digest.
  $names = Get-BundleNames $s.Version
  $manifestPath = Join-Path $downloads $names.manifest
  $archivePath = Join-Path $downloads $names.archive
  $trust = if ($s.Offline) { Get-PushedTrustedRoot $s $downloads } else { $null }
  Test-OrrerySignature $s $manifestPath (Join-Path $downloads $names.signature) $trust
  $manifest = Read-Json $manifestPath
  $expected = [ordered]@{ schema = $BundleSchema; name = "orrery-server"; version = $s.Version; platform = $BundlePlatform; root = $names.stem }
  foreach ($key in $expected.Keys) {
    if ((Get-Property $manifest $key) -ne $expected[$key]) { throw "Bundle manifest $key is $(Get-Property $manifest $key), expected $($expected[$key])" }
  }
  if ($manifest.entry -ne $BundleEntry -or (Get-Property (Get-Property $manifest "node") "path") -ne $BundleNode) {
    throw "Bundle manifest names an unexpected runtime or entry"
  }
  if ([string]$manifest.sourceSha -notmatch '^[0-9a-f]{40}$') { throw "Bundle manifest has no source commit" }
  $listed = Get-Property $manifest "archive"
  if ((Get-Property $listed "name") -ne $names.archive -or [string](Get-Property $listed "sha256") -notmatch '^[0-9a-f]{64}$') {
    throw "Bundle manifest does not describe the archive"
  }
  if ([long]$listed.size -ne (Get-Item -LiteralPath $archivePath).Length -or (Get-Sha256 $archivePath) -ne $listed.sha256) {
    throw "Bundle archive does not match its signed manifest digest"
  }
  return $manifest
}

function Expand-OrreryBundle([string]$archive, [string]$rootName, [string]$destination) {
  # Regular files and directories only, all under the single expected root, no links, absolute
  # paths, drive letters or `..`, and bounded in size: checked before anything is written.
  Add-Type -AssemblyName System.IO.Compression
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  $zip = [IO.Compression.ZipFile]::OpenRead($archive)
  try {
    $unpacked = [long]0
    foreach ($entry in $zip.Entries) {
      $name = $entry.FullName
      $parts = $name.TrimEnd('/').Split('/')
      $kind = ($entry.ExternalAttributes -shr 16) -band 0xF000
      if ($parts[0] -ne $rootName -or $name.StartsWith("/") -or $name.Contains("\") -or $name.Contains(":") -or
        $parts -contains ".." -or $parts -contains "." -or $parts -contains "" -or ($kind -ne 0 -and $kind -ne 0x8000 -and $kind -ne 0x4000)) {
        throw "Bundle entry refused: $name"
      }
      $unpacked += $entry.Length
      if ($unpacked -gt $BundleMaxUnpacked) { throw "Bundle unpacks beyond the size limit" }
    }
    foreach ($entry in $zip.Entries) {
      $relative = $entry.FullName.Substring($rootName.Length).TrimStart('/')
      if (-not $relative) { continue }
      $target = Join-Path $destination ($relative.TrimEnd('/').Replace('/', '\'))
      if ($entry.FullName.EndsWith("/")) { $null = [IO.Directory]::CreateDirectory($target); continue }
      $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($target))
      [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $target, $false)
    }
  } finally {
    $zip.Dispose()
  }
}

function Test-OrreryStaged($s, [string]$stage, $record) {
  # The release runs: its CLI's version, the scripted demo, both configs, a temporary daemon's
  # hello. The demo and the daemon run in the system's temporary directory: nothing under the
  # setup directory, whose configuration the daemon would otherwise find.
  $scratch = Join-Path ([IO.Path]::GetTempPath()) ("orrery-setup-" + [guid]::NewGuid().ToString("n").Substring(0, 12))
  $null = [IO.Directory]::CreateDirectory($scratch)
  try {
    Test-OrreryRuns $s $stage $record $scratch
  } finally {
    Remove-Item -LiteralPath $scratch -Recurse -Force -ErrorAction SilentlyContinue
  }
}

function Test-OrreryRuns($s, [string]$stage, $record, [string]$scratch) {
  $node = Join-Path $stage "runtime\node.exe"
  $entry = Join-Path $stage $BundleEntry
  $run = {
    param([string[]]$arguments, [string]$directory, [hashtable]$environment)
    $result = Invoke-Program $node (@($entry) + $arguments) $directory $environment
    if ($result.code -ne 0) { throw "$($arguments -join ' ') exited $($result.code): $(([string]$result.stderr).Trim())" }
    return ([string]$result.stdout).Trim()
  }
  $version = & $run @("--version") $stage @{}
  if ($version -ne $s.Version) { throw "Built CLI version mismatch: $version" }
  & $run @("demo", "--dir", (Join-Path $scratch "demo")) $stage @{ ORRERY_RELEASE = $stage } | Out-Null
  foreach ($config in @("orrery.config.yaml", "orrery-kepler.config.yaml")) {
    & $run @("--config", (Get-RootPath $s $config), "validate") $s.Root @{ ORRERY_RELEASE = $stage } | Out-Null
  }
  $listener = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0)
  $listener.Start()
  $port = $listener.LocalEndpoint.Port
  $listener.Stop()
  $workspace = Join-Path $scratch "serve"
  $null = [IO.Directory]::CreateDirectory($workspace)
  $info = New-StartInfo $node @($entry, "--cwd", $workspace, "serve", "--port", [string]$port) $stage @{}
  # Its output is not this setup's: read and dropped, never left to fill a pipe.
  $info.RedirectStandardOutput = $true
  $info.RedirectStandardError = $true
  $daemon = [System.Diagnostics.Process]::Start($info)
  $null = $daemon.StandardOutput.ReadToEndAsync()
  $null = $daemon.StandardError.ReadToEndAsync()
  try {
    Wait-Hello $port (Join-Path $workspace "auth\local-client.token") $record $node $HealthSeconds { $daemon.HasExited }
  } finally {
    if (-not $daemon.HasExited) {
      try { $daemon.Kill() } catch { $null = $_ }
      $null = $daemon.WaitForExit(10000)
    }
  }
}

function Move-OrreryRelease([string]$stage, [string]$release) {
  # One rename publishes the release; it never replaces anything. Windows refuses it while any file
  # inside is open, as a virus scanner may still have one it was just shown, so it is tried again
  # until the file is let go or the time is up.
  $clock = [Diagnostics.Stopwatch]::StartNew()
  while ($true) {
    if (Test-Present $release) { throw "$release appeared while this setup staged it; nothing was published" }
    try {
      [IO.Directory]::Move($stage, $release)
      return
    } catch {
      if ($clock.Elapsed.TotalSeconds -ge $PublishSeconds) { throw }
      Start-Sleep -Milliseconds 500
    }
  }
}

function Invoke-OrreryStage($s) {
  $release = Get-Release $s
  if (Test-Present $release) {
    Test-OrreryRelease $s
    Send-Step "stage" "ok" "v$($s.Version) already staged and verified"
    return
  }
  # Staged into this transaction's own scratch, named in the journal first: a run cut off
  # mid-stage leaves only that, which recovery removes.
  $scratch = Join-Path $s.Root ($ScratchPrefix + [guid]::NewGuid().ToString("n").Substring(0, 12))
  $null = [IO.Directory]::CreateDirectory($scratch)
  $s.Staging = $scratch
  Write-OrreryJournal $s
  $names = Get-BundleNames $s.Version
  $downloads = Join-Path $scratch "bundle"
  $stage = Join-Path $scratch "release"
  $null = [IO.Directory]::CreateDirectory($downloads)
  $null = [IO.Directory]::CreateDirectory($stage)
  if ($s.Bundle) {
    Copy-Checked (Join-Path $s.Bundle $names.manifest) (Join-Path $downloads $names.manifest) 4MB "Bundle file $($names.manifest)"
    Copy-Checked (Join-Path $s.Bundle $names.signature) (Join-Path $downloads $names.signature) 4MB "Bundle file $($names.signature)"
    Copy-Checked (Join-Path $s.Bundle $names.archive) (Join-Path $downloads $names.archive) $BundleMaxBytes "Bundle file $($names.archive)"
  } else {
    Get-OrreryReleaseBundle $s $downloads
  }
  $manifest = Test-OrreryBundle $s $downloads
  # The exact signed bytes this release was verified from, kept in its record.
  $receipt = [ordered]@{}
  foreach ($kind in @("archive", "manifest", "signature")) {
    $file = Join-Path $downloads $names[$kind]
    $receipt[$kind + "Sha256"] = Get-Sha256 $file
    $receipt[$kind + "Size"] = (Get-Item -LiteralPath $file).Length
  }
  if ($receipt.archiveSha256 -ne $manifest.archive.sha256) { throw "Verified archive changed before unpacking" }
  Expand-OrreryBundle (Join-Path $downloads $names.archive) $manifest.root $stage
  foreach ($relative in @($BundleNode, $BundleEntry)) {
    if (-not (Test-PlainFile (Join-Path $stage $relative.Replace('/', '\')))) { throw "Bundle has no regular $relative" }
  }
  $inside = Read-Json (Join-Path $stage "orrery-server.json")
  $contract = Read-Json (Join-Path $stage "release-compatibility.json")
  if ($inside.version -ne $s.Version -or $inside.sourceSha -ne $manifest.sourceSha -or $inside.entry -ne $manifest.entry -or
    $inside.node -ne $manifest.node.path -or (ConvertTo-Canonical $contract) -ne (ConvertTo-Canonical $manifest.compatibility)) {
    throw "Unpacked bundle disagrees with its signed manifest"
  }
  $record = [ordered]@{ version = $s.Version; sha = $manifest.sourceSha; node = $BundleNode; entry = $BundleEntry
    source = "bundle"; compatibility = $contract; bundle = $receipt
  }
  $null = Write-TextFile (Join-Path $stage ".orrery-release.json") ((ConvertTo-JsonText $record) + "`n")
  Test-OrreryStaged $s $stage (ConvertFrom-Json -InputObject (ConvertTo-JsonText $record))
  $wanted = Get-WantedReceipt $s $stage
  $null = [IO.Directory]::CreateDirectory((Join-Path $s.Root "receipts"))
  $null = Write-TextFile (Get-Receipt $s) ((ConvertTo-JsonText $wanted) + "`n")
  $null = [IO.Directory]::CreateDirectory((Join-Path $s.Root "releases"))
  Move-OrreryRelease $stage $release
  Test-OrreryRelease $s
  Remove-Item -LiteralPath $scratch -Recurse -Force
  $s.Staging = $null
  Write-OrreryJournal $s
  Send-Step "stage" "changed" "v$($s.Version) staged from the signed bundle"
}

function Select-OrreryRelease($s) {
  $current = Get-RootPath $s "current.txt"
  if (Test-Present $current) { Send-Step "select" "ok" "current is v$($s.Version)"; return }
  $null = Write-TextFile $current ("v" + $s.Version + "`r`n")
  $s.CreatedCurrent = $true
  Send-Step "select" "changed" "current -> v$($s.Version)"
}

function New-OrreryTaskDefinition($s, [bool]$atStartup) {
  $account = Get-Account
  $launcher = Get-RootPath $s "orrery-daemon.cmd"
  $action = New-ScheduledTaskAction -Execute "$env:SystemRoot\System32\cmd.exe" -Argument "/d /c ""$launcher""" -WorkingDirectory $s.Root
  $trigger = if ($atStartup) { New-ScheduledTaskTrigger -AtStartup } else { New-ScheduledTaskTrigger -AtLogOn -User $account }
  # At boot: whether or not the account is logged on, with no password stored (S4U). At logon
  # (the fallback): in the account's own session.
  $logon = if ($atStartup) { "S4U" } else { "Interactive" }
  $principal = New-ScheduledTaskPrincipal -UserId $account -LogonType $logon -RunLevel Limited
  $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable `
    -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1) -MultipleInstances IgnoreNew
  return New-ScheduledTask -Action $action -Trigger $trigger -Principal $principal -Settings $settings `
    -Description "${SetupMarker}: the managed Orrery daemon for $($s.Root) (#1238)."
}

function Test-TaskCurrent($s, $task) {
  # Ours, for this root, running this root's launcher, as this account with limited privilege,
  # at boot (S4U) or at its logon (interactive): one of the two definitions this setup registers.
  if (-not (Test-OurTask $task) -or (Get-TaskRoot $task) -ne $s.Root) { return $false }
  if (Get-TaskDrift $s $task) { return $false }
  $wanted = New-OrreryTaskDefinition $s $true
  $action = $task.Actions[0]
  return $action.Execute -eq $wanted.Actions[0].Execute -and $action.Arguments -eq $wanted.Actions[0].Arguments -and
  [string]$task.Description -eq [string]$wanted.Description
}

function Register-OrreryTask($s, [bool]$atStartup) {
  # The one place a definition is registered (tests make the boot one fail here).
  $null = Register-ScheduledTask -TaskPath $TaskPath -TaskName $TaskName -InputObject (New-OrreryTaskDefinition $s $atStartup) -Force
}

function Test-TaskAtBoot($task) {
  return @($task.Triggers)[0].CimClass.CimClassName -eq "MSFT_TaskBootTrigger" -and [string]$task.Principal.LogonType -eq "S4U"
}

function Send-BootWarning($s, [string]$reason) {
  Send-Step "boot" "warning" ("could not register a task that starts at boot ($($reason.Trim())), so the daemon starts when " +
    "$(Get-Account) logs on. Run this setup again as this account from an elevated session to start it at boot.")
}

function Install-OrreryTask($s) {
  $task = Get-OurTask
  if (Test-TaskCurrent $s $task) {
    $enabled = [string]$task.State -eq "Disabled"
    if ($enabled) { $null = Enable-ScheduledTask -TaskPath $TaskPath -TaskName $TaskName }
    if (Test-TaskAtBoot $task) {
      $s.StartsAt = "boot"
      if ($enabled) { Send-Step "task" "repaired" "$TaskPath$TaskName enabled" } else { Send-Step "task" "ok" "$TaskPath$TaskName" }
      return
    }
    # Started at logon since a run that could not register a boot task: every run tries again.
    try {
      Register-OrreryTask $s $true
      $s.RegisteredTask = $true
      $s.StartsAt = "boot"
      Send-Step "task" "changed" "$TaskPath$TaskName, now started at boot whether or not $(Get-Account) is logged on"
    } catch {
      $reason = $_.Exception.Message
      # Still the logon task it was, or registered as that again.
      if (-not (Test-TaskCurrent $s (Get-OurTask))) { Register-OrreryTask $s $false; $s.RegisteredTask = $true }
      $s.StartsAt = "logon"
      if ($enabled) { Send-Step "task" "repaired" "$TaskPath$TaskName enabled" } else { Send-Step "task" "ok" "$TaskPath$TaskName" }
      Send-BootWarning $s $reason
    }
    return
  }
  try {
    Register-OrreryTask $s $true
    $s.RegisteredTask = $true
    $s.StartsAt = "boot"
    Send-Step "task" "changed" "$TaskPath$TaskName, started at boot whether or not $(Get-Account) is logged on"
  } catch {
    # An account that may not register a boot task: started at its logon instead.
    $reason = $_.Exception.Message
    Register-OrreryTask $s $false
    $s.RegisteredTask = $true
    $s.StartsAt = "logon"
    Send-Step "task" "changed" "$TaskPath$TaskName"
    Send-BootWarning $s $reason
  }
}

function Test-OrreryHealth($s) {
  # The release `current.txt` names, answering as the task's own process. A first start creates
  # its store and credential file, so it gets a minute.
  $release = Get-Release $s
  $record = Read-Json (Join-Path $release ".orrery-release.json")
  Wait-Hello $s.Port (Get-RootPath $s "auth\local-client.token") $record (Join-Path $release "runtime\node.exe") $HealthSeconds $null
}

function Start-OrreryTask($s) {
  $active = [string](Get-OurTask).State -eq "Running"
  if (-not $active) { Start-ScheduledTask -TaskPath $TaskPath -TaskName $TaskName }
  Test-OrreryHealth $s
  $result = if ($active) { "ok" } elseif ($s.RegisteredTask -or $s.CreatedCurrent) { "changed" } else { "repaired" }
  Send-Step "start" $result "daemon healthy on 127.0.0.1:$($s.Port)"
}

# -- the update --------------------------------------------------------------------------------

function Test-OrreryStoreEpoch($s) {
  # Going back must stay possible, so both releases read the same store.
  $epochs = foreach ($version in @($s.From, $s.Version)) {
    (Read-Json (Join-Path (Get-Release (Get-AtVersion $s $version)) ".orrery-release.json")).compatibility.storeEpoch
  }
  if (-not $epochs[0] -or $epochs[0] -cne $epochs[1]) {
    Refuse "v$($s.Version) keeps its store in another format than v$($s.From), so this update could not be undone. Use the documented backup and migration (docs/UPDATING.md)."
  }
}

function Get-OrreryOthers($s, [int]$daemon) {
  # The processes running from a release here that are neither the daemon (-1: there is none) nor started by it:
  # an `orrery` command, or an ACP session, in the middle of its work.
  $releases = (Join-Path $s.Root "releases") + "\"
  $all = @{}
  foreach ($process in @(Get-CimInstance Win32_Process)) { $all[[int]$process.ProcessId] = $process }
  foreach ($process in @($all.Values)) {
    if (-not $process.ExecutablePath -or -not $process.ExecutablePath.StartsWith($releases, [StringComparison]::OrdinalIgnoreCase)) { continue }
    $at = $process
    $ours = $false
    for ($depth = 0; $null -ne $at -and $depth -lt 64; $depth++) {
      if ([int]$at.ProcessId -eq $daemon) { $ours = $true; break }
      $parent = $all[[int]$at.ParentProcessId]
      # A parent younger than its child only reuses the id of the real one.
      if ($null -ne $parent -and $parent.CreationDate -gt $at.CreationDate) { $parent = $null }
      $at = $parent
    }
    if (-not $ours) { [int]$process.ProcessId }
  }
}

function Assert-OrreryNoOthers($s, [int]$daemon) {
  $others = @(Get-OrreryOthers $s $daemon)
  if ($others.Count) { Refuse "Daemon busy: an Orrery command is running here (process $($others -join ', ')). Nothing was cancelled; update once it has finished." }
}

function Get-OrreryRunning($s) {
  # The hello of the daemon as `$s.Version` runs it here, checked against that release.
  $release = Get-Release $s
  $record = Read-Json (Join-Path $release ".orrery-release.json")
  $hello = Invoke-Hello $s.Port (Get-RootPath $s "auth\local-client.token") $record.compatibility.protocol
  Assert-Hello $hello $record (Join-Path $release "runtime\node.exe")
  return $hello
}

function Test-OrreryIdle($s) {
  # Before the first change: the daemon is the selected release's, and nothing else runs.
  Test-OrreryStoreEpoch $s
  $daemon = -1
  if ($s.Before.active) {
    $from = Get-AtVersion $s $s.From
    Test-OrreryHealth $from
    $daemon = [int](Get-OrreryRunning $from).processId
  }
  Assert-OrreryNoOthers $s $daemon
  $detail = if ($daemon -ge 0) { "v$($s.From) is healthy, and no Orrery command is running" } else { "the daemon is not running, and no Orrery command is either" }
  Send-Step "idle" "ok" $detail
}

function Invoke-OrreryAdmission($s, $hello, [string]$action, [string]$token) {
  # Ask the daemon that said `$hello` to prove it is idle and hold its admission, or release it.
  $target = [ordered]@{ workspaceId = $hello.identity.workspaceId; instanceId = $hello.identity.instanceId; processId = [int]$hello.processId }
  return (Invoke-DaemonRpc $s.Port (Get-RootPath $s "auth\local-client.token") $RuntimeMethod ([ordered]@{ action = $action; token = $token; target = $target }))
}

function Set-OrreryPhase($s, [string]$phase) {
  # Known here only once it is on disk.
  $previous = $s.Phase
  $s.Phase = $phase
  try { Write-OrreryJournal $s } catch { $s.Phase = $previous; throw }
}

function Close-OrreryAdmission($s) {
  $s.Token = [guid]::NewGuid().ToString()
  Set-OrreryPhase $s "closing"
  $daemon = -1
  if ($s.Before.active) {
    $hello = Get-OrreryRunning (Get-AtVersion $s $s.From)
    $daemon = [int]$hello.processId
    if (@($hello.methods) -notcontains $RuntimeMethod -or $null -eq (Get-Property $hello "identity")) {
      Refuse "Daemon busy: the daemon cannot show that it is idle ($RuntimeMethod is not available), so it was not stopped."
    }
    # A request that is just being answered is gone in a moment; running work is not waited out.
    $deadline = [DateTime]::UtcNow.AddSeconds($IdleSeconds)
    while ($true) {
      $reply = Invoke-OrreryAdmission $s $hello "prepare" $s.Token
      if (-not $reply.ok) { throw "Daemon refused to close admission: $(ConvertTo-JsonText $reply.error)" }
      if ($reply.result.outcome -eq "held") { break }
      if ([DateTime]::UtcNow -ge $deadline) { Refuse "Daemon busy: it is working ($(@($reply.result.active) -join ', ')). Nothing was cancelled; update once it is idle." }
      Start-Sleep -Milliseconds 500
    }
  }
  # From here every daemon started here starts closed, and the launchers start no command.
  $null = Write-TextFile (Get-Activation $s) ((ConvertTo-JsonText ([ordered]@{ by = $SetupMarker; from = $s.From; to = $s.Version; token = $s.Token })) + "`n")
  # One may have passed the launcher's check just before: give it the moment to show.
  Start-Sleep -Seconds 1
  Assert-OrreryNoOthers $s $daemon
  Send-Step "admission" "ok" "the server is idle and takes no new work"
}

function Open-OrreryAdmission($s, [string]$token) {
  # The running daemon takes work again. One that does not hold this token was never closed by it.
  $deadline = [DateTime]::UtcNow.AddSeconds($HealthSeconds)
  while ($true) {
    try {
      $hello = Invoke-Hello $s.Port (Get-RootPath $s "auth\local-client.token") (Read-Json (Join-Path (Get-Release (Get-AtVersion $s (Get-Lifecycle $s))) ".orrery-release.json")).compatibility.protocol
      if (@($hello.methods) -notcontains $RuntimeMethod -or $null -eq (Get-Property $hello "identity")) { return }
      $reply = Invoke-OrreryAdmission $s $hello "resume" $token
      if ($reply.ok -and $reply.result.outcome -eq "released") { return }
      if (-not $reply.ok -and (ConvertTo-JsonText $reply.error) -match "Runtime admission owner changed") { return }
      $said = if ($reply.ok) { ConvertTo-JsonText $reply.result } else { ConvertTo-JsonText $reply.error }
      throw "the daemon said $said"
    } catch {
      if ([DateTime]::UtcNow -ge $deadline) { throw "the daemon may still refuse new work: $($_.Exception.Message)" }
      Start-Sleep -Milliseconds 500
    }
  }
}

function Stop-OrreryCompletely($s) {
  # The task and every process of a release gone: the task starts only once it is not running.
  # Stopped again until it is so, since a task stopped just after it started may still get to
  # start its daemon.
  $deadline = [DateTime]::UtcNow.AddSeconds($StopSeconds)
  while ($true) {
    Stop-OrreryDaemon $s
    Start-Sleep -Milliseconds 500
    if ([string](Get-OurTask).State -ne "Running" -and -not @(Get-OrreryOthers $s -1).Count) { return }
    if ([DateTime]::UtcNow -ge $deadline) { throw "the daemon did not stop within $StopSeconds s" }
  }
}

function Switch-OrreryRelease($s) {
  Set-OrreryPhase $s "switching"
  Stop-OrreryCompletely $s
  $null = Write-TextFile (Get-RootPath $s "current.txt") ("v" + $s.Version + "`r`n")
  $s.CreatedCurrent = $true
  Send-Step "select" "changed" "current -> v$($s.Version)"
}

function Open-OrreryRelease($s) {
  # The one point of no return: from the journal's `opened` on, the new release may have work.
  Set-OrreryPhase $s "opened"
  [IO.File]::Delete((Get-Activation $s))
  Send-Step "open" "changed" "v$($s.Version) takes work"
}

function Restore-OrreryUpdate($s, $journal) {
  # Settle an update that did not finish, by how far its journal says it got. Returns what
  # could not be done or confirmed; `activation.json` then stays, and so does the closed door.
  $phase = Get-Property $journal "phase"
  $before = $journal.before
  $problems = New-Object System.Collections.Generic.List[string]
  try {
    if ($phase -eq "opened") {
      if ((Get-Selected (Get-Snapshot (Get-RootPath $s "current.txt"))) -ne $journal.version) { throw "current.txt no longer names v$($journal.version)" }
      [IO.File]::Delete((Get-Activation $s))
      return , $problems
    }
    if ($phase -eq "switching") {
      # The daemon was idle and closed when this was written, and every one started since is closed.
      Stop-OrreryCompletely $s
    }
    foreach ($problem in (Restore-OrreryState $s $before (Get-Property $journal "staging"))) { $problems.Add($problem) }
    if ($problems.Count) { return , $problems }
    if ($phase -eq "switching" -and $before.active) { Test-OrreryHealth (Get-AtVersion $s (Get-Selected $before.current)) }
    [IO.File]::Delete((Get-Activation $s))
    if ($phase -eq "closing" -and $before.active) { Open-OrreryAdmission $s ([string]$journal.token) }
  } catch {
    $problems.Add([string]$_.Exception.Message)
  }
  return , $problems
}

function Undo-OrreryRun($s) {
  # After a failure: everything back as this run found it, checked, and reported as `cleanup`.
  if ($null -eq $s.Before) { return }
  if ($s.Phase -eq "opened") {
    # Never put back: the new release may have work already.
    Send-Step "cleanup" "failed" "v$($s.Version) is selected and healthy, but the update could not finish opening it. The next run finishes it first."
    return
  }
  $problems = if ($s.Update) {
    Restore-OrreryUpdate $s ([pscustomobject]@{ version = $s.Version; phase = $s.Phase; token = $s.Token; before = $s.Before; staging = $s.Staging })
  } else {
    Restore-OrreryState $s $s.Before $s.Staging
  }
  $problems = @($problems)
  if ($problems.Count) {
    Send-Step "cleanup" "failed" ("Could not confirm everything is back as it was: " + ($problems -join "; ") + ". The next setup run puts it back first.")
    return
  }
  [IO.File]::Delete((Get-Journal $s))
  Send-Step "cleanup" "ok" "everything this run changed is back as it was"
}

function Invoke-OrreryInspect($s) {
  $step = "platform"
  try {
    foreach ($pair in @(@("platform", "Test-OrreryPlatform"), @("inventory", "Test-OrreryInventory"), @("existing", "Test-OrreryExisting"))) {
      $step = $pair[0]
      $null = & $pair[1] $s
    }
  } catch [OrreryRefused] {
    Send-Step $step "refused" $_.Exception.Message
    return 2
  } catch {
    Send-Step $step "failed" ([string]$_.Exception.Message)
    return 1
  }
  $selected = Get-Lifecycle $s
  $current = if ($selected -eq "none") { $null } else { $selected }
  Send-Line ([ordered]@{ inspected = $true; account = (Get-Account); root = $s.Root; current = $current })
  return 0
}

function Invoke-OrreryRun($s) {
  $step = "account"
  $done = $null
  $steps = @(@("account", "Test-OrreryAccount"), @("platform", "Test-OrreryPlatform"), @("inventory", "Test-OrreryInventory"),
    @("fence", "Enter-OrreryFence"), @("confirmed", "Test-OrreryConfirmed"), @("recover", "Invoke-OrreryRecover"),
    @("existing", "Test-OrreryExisting"), @("journal", "Start-OrreryJournal"))
  $setup = @(@("files", "Install-OrreryFiles"), @("stage", "Invoke-OrreryStage"), @("select", "Select-OrreryRelease"),
    @("task", "Install-OrreryTask"), @("start", "Start-OrreryTask"))
  $update = @(@("stage", "Invoke-OrreryStage"), @("idle", "Test-OrreryIdle"), @("files", "Install-OrreryFiles"), @("task", "Install-OrreryTask"),
    @("admission", "Close-OrreryAdmission"), @("select", "Switch-OrreryRelease"), @("start", "Start-OrreryTask"), @("open", "Open-OrreryRelease"))
  try {
    foreach ($pair in $steps) {
      $step = $pair[0]
      $null = & $pair[1] $s
      # The update this run asks for is done: what is left is what a setup of that release checks.
      if ($step -eq "recover" -and $s.Finished) { $s.Update = $false }
    }
    foreach ($pair in $(if ($s.Update) { $update } else { $setup })) {
      $step = $pair[0]
      $null = & $pair[1] $s
    }
    $step = "finish"
    $done = [ordered]@{ done = $true; root = $s.Root; command = (Get-RootPath $s "orrery.cmd"); account = (Get-Account)
      version = $s.Version; port = $s.Port; platform = $BundlePlatform; start = $s.StartsAt
    }
    [IO.File]::Delete((Get-Journal $s))
  } catch [OrreryRefused] {
    Send-Step $step "refused" $_.Exception.Message
    Undo-OrreryRun $s
    return 2
  } catch {
    $message = [string]$_.Exception.Message
    Send-Step $step "failed" $message.Substring(0, [Math]::Min(2000, $message.Length))
    Undo-OrreryRun $s
    return 1
  } finally {
    Exit-OrreryFence $s
  }
  Send-Line $done
  return 0
}

function Invoke-OrreryServerSetup($options) {
  # Arguments checked as the Linux setup's are; a bad one is a usage error (exit 2).
  $usage = {
    param([string]$message)
    [Console]::Error.WriteLine("orrery-server-setup: error: $message")
    return 2
  }
  $version = [string]$options.Version
  if ($version -notmatch $VersionPattern) { return (& $usage "-Version takes X.Y.Z or X.Y.Z-rc.N") }
  if ($options.Root -and -not [IO.Path]::IsPathRooted([string]$options.Root)) { return (& $usage "-Root must be absolute") }
  $port = if ($options.ContainsKey("Port")) { [int]$options.Port } else { 6722 }
  if ($port -lt 1024 -or $port -gt 65535) { return (& $usage "-Port must be 1024-65535") }
  if ($options.Update -and -not $options.ContainsKey("Port")) {
    # An update keeps the port the server has. One that cannot be read is refused as such later.
    $installed = if ($options.Root) { [string]$options.Root } else { Join-Path $env:LOCALAPPDATA "orrery-server" }
    try { if ([string](Read-Json (Join-Path $installed "deployment.json")).url -match '^http://127\.0\.0\.1:(\d{4,5})$') { $port = [int]$Matches[1] } } catch { $null = $_ }
  }
  if ($options.OfflineBundle -and -not $options.Bundle) { return (& $usage "-OfflineBundle needs -Bundle") }
  $bundle = if ($options.Bundle) { [IO.Path]::GetFullPath([string]$options.Bundle) } else { $null }
  $s = New-OrrerySetup $version ([string]$options.Root) $port $bundle ([bool]$options.OfflineBundle) `
    ([string]$options.ExpectAccount) ([string]$options.ExpectRoot) ([string]$options.ExpectCurrent) ([bool]$options.Update)
  if ($options.Inspect) { return (Invoke-OrreryInspect $s) }
  return (Invoke-OrreryRun $s)
}

if ($MyInvocation.InvocationName -ne ".") {
  $code = @(Invoke-OrreryServerSetup $PSBoundParameters)[-1]
  exit ([int]$code)
}
