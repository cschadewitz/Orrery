# Runs one Orrery update installer and observes it to the end (#995, incubating
# `update-go-back`). The app that is being replaced cannot watch its own update: it quits so the
# installer can replace its files, and the installer kills Orrery.exe processes. So the old app
# starts this script under Windows' own PowerShell (%SystemRoot%\System32\WindowsPowerShell\
# v1.0\powershell.exe, nothing from the install directory) from a private copy, and quits.
#
# Usage: powershell.exe -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass
#          -File <copy of this script> -Request <request.json> [-Detach]
#
# The request (written by src/main/update-supervisor.ts) names one launch: its launch id, the
# installer file with its SHA-512 and size, the approved signer names, the installer's
# arguments, the directory for completion records and a time limit. This script:
#
#   1. opens the installer and keeps it open, sharing read access only, until the installer
#      exits, so nothing can replace or change it between the checks and the run;
#   2. hashes it through that handle and requires the request's exact SHA-512 and size;
#   3. when the request names signers, requires a valid Authenticode signature by one of them
#      (an unsigned build's updater config names none, and electron-updater checks none then);
#   4. starts it, keeps the process handle, and waits for it to exit within the time limit;
#      the moment it has started, writes `outcome.json` beside the request with state
#      `launched` and the installer's pid: the app quits only on that acknowledgement. Every
#      refusal before the installer starts (exit codes 10-14) writes state `refused` instead, so
#      the app knows nothing was launched and installs the ordinary way. The file is created
#      once, published by rename (never replaced); no outcome at all means the app cannot tell,
#      and says so;
#   5. only on exit code 0 writes the completion record, `install-completions/<version>-<arch>.json`
#      (written to a temporary file, flushed to disk, then moved into place).
#
# Any other outcome writes nothing, so the update stays unproven and the app repairs forward.
# The record is the observation of one process exiting 0 for one launch id and digest. It
# proves nothing against a process running as the same Windows user, which could write the
# same file; the go-back protects against a failed update, not a hostile local process.
#
# Exit codes: 0 recorded; 10 bad request; 11 installer missing or wrong size; 12 wrong digest;
# 13 signature refused; 14 the installer did not start; 20 still running at the time limit;
# 21 the installer exited non-zero; 30 the record could not be written.
#
# -Detach (how the app starts it): the app's own children are in a job that Windows ends with
# the app, and a console-less (DETACHED_PROCESS) Windows PowerShell exits without running a
# script. So the app starts this script with -Detach in a hidden console; it starts the
# supervisor itself as its own child, in a new hidden console and therefore outside the app's
# job (which lets children leave silently), waits for it and exits with its code. Killing this
# launcher, as the app's exit does, leaves the supervisor running. Its output goes to
# supervisor.out.log and supervisor.err.log beside the request.
param([Parameter(Mandatory = $true)][string]$Request, [switch]$Detach)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2

$outcomePath = Join-Path (Split-Path -Parent $Request) 'outcome.json'
function Write-Outcome([hashtable]$fields) {
    $outcome = [ordered]@{ version = 1; kind = 'orrery-supervision-outcome' }
    foreach ($key in $fields.Keys) { $outcome[$key] = $fields[$key] }
    $bytes = (New-Object Text.UTF8Encoding $false).GetBytes(($outcome | ConvertTo-Json -Compress))
    # Published whole or not at all: written and flushed under a temporary name, closed, then
    # moved to the final name, which Move never replaces. The app never sees a partial answer.
    $temporary = "$outcomePath.$([Guid]::NewGuid()).tmp"
    $file = [IO.File]::Open($temporary, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
    try { $file.Write($bytes, 0, $bytes.Length); $file.Flush($true) } finally { $file.Dispose() }
    try { [IO.File]::Move($temporary, $outcomePath) } catch { [IO.File]::Delete($temporary); throw }
}
function Stop-With([int]$code, [string]$why) {
    Write-Output "orrery-update-supervisor: $why"
    # Before the installer started, say so: the app then knows nothing was launched.
    if ($code -ge 10 -and $code -le 14) {
        try { Write-Outcome @{ state = 'refused'; code = $code; reason = $why } } catch { }
    }
    exit $code
}

if ($Detach) {
    $dir = Split-Path -Parent $Request
    try {
        $supervisor = Start-Process -FilePath (Join-Path $PSHOME 'powershell.exe') -WindowStyle Hidden -PassThru `
            -RedirectStandardOutput (Join-Path $dir 'supervisor.out.log') `
            -RedirectStandardError (Join-Path $dir 'supervisor.err.log') `
            -ArgumentList @('-NoLogo', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass',
                '-File', "`"$PSCommandPath`"", '-Request', "`"$Request`"")
    } catch {
        # Nothing started: the same acknowledgement as any refusal before the installer.
        Stop-With 14 "the supervisor did not start: $($_.Exception.Message)"
    }
    $null = $supervisor.Handle  # keeps the exit code readable once it exits (PowerShell 5.1)
    $supervisor.WaitForExit()
    exit $supervisor.ExitCode
}

$uuid = '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
try {
    $req = Get-Content -LiteralPath $Request -Raw -Encoding UTF8 | ConvertFrom-Json
} catch { Stop-With 10 'the request does not parse' }
$names = @($req.PSObject.Properties | ForEach-Object { $_.Name })
$expected = @('version', 'kind', 'launchId', 'appVersion', 'arch', 'installer', 'sha512', 'size',
    'publisherNames', 'arguments', 'completions', 'timeoutSeconds')
if ((Compare-Object $names $expected) -or $req.version -ne 1 -or $req.kind -cne 'orrery-update-supervision') {
    Stop-With 10 'not a supervision request'
}
if ($req.launchId -cnotmatch $uuid) { Stop-With 10 'bad launch id' }
if ($req.appVersion -cnotmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$') { Stop-With 10 'bad version' }
if ($req.arch -cnotin @('x64', 'arm64')) { Stop-With 10 'bad arch' }
if ($req.sha512 -cnotmatch '^[A-Za-z0-9+/]{86}==$') { Stop-With 10 'bad digest' }
if ($req.size -isnot [int] -and $req.size -isnot [long] -or $req.size -lt 1) { Stop-With 10 'bad size' }
if ($req.timeoutSeconds -isnot [int] -or $req.timeoutSeconds -lt 1 -or $req.timeoutSeconds -gt 3600) {
    Stop-With 10 'bad time limit'
}
foreach ($path in @($req.installer, $req.completions)) {
    if (-not [IO.Path]::IsPathRooted($path) -or $path -notmatch '^[A-Za-z]:\\' -or $path.Contains('..')) {
        Stop-With 10 "not an absolute local path: $path"
    }
}
foreach ($arg in @($req.arguments)) {
    if ($arg -cnotmatch '^[A-Za-z0-9/_.:=-]+$') { Stop-With 10 "unexpected installer argument: $arg" }
}
$signers = @($req.publisherNames | Where-Object { $_ -ne $null })

try {
    $stream = [IO.File]::Open($req.installer, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
} catch { Stop-With 11 'the installer cannot be opened' }
try {
    if ($stream.Length -ne [long]$req.size) { Stop-With 11 'the installer has the wrong size' }
    $sha = [Security.Cryptography.SHA512]::Create()
    try { $digest = [Convert]::ToBase64String($sha.ComputeHash($stream)) } finally { $sha.Dispose() }
    if ($digest -cne $req.sha512) { Stop-With 12 'the installer is not the launched bytes' }

    if ($signers.Count -gt 0) {
        # Windows PowerShell's own module, by path: an inherited PSModulePath (a PowerShell 7
        # parent's, say) must not decide which Get-AuthenticodeSignature runs, or whether one
        # loads at all. A check that cannot run is a refusal, never a silent exit.
        try {
            Import-Module -Name (Join-Path $PSHOME 'Modules\Microsoft.PowerShell.Security\Microsoft.PowerShell.Security.psd1')
            $signature = Microsoft.PowerShell.Security\Get-AuthenticodeSignature -LiteralPath $req.installer
            $cn = if ($signature.SignerCertificate) { $signature.SignerCertificate.GetNameInfo('SimpleName', $false) } else { '' }
        } catch { Stop-With 13 "the installer's signature could not be checked: $($_.Exception.Message)" }
        if ($signature.Status -ne 'Valid' -or $signers -cnotcontains $cn) {
            Stop-With 13 "the installer's signature is refused ($($signature.Status), '$cn')"
        }
    }

    $start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName = $req.installer
    $start.Arguments = (@($req.arguments) -join ' ')
    $start.UseShellExecute = $false
    try { $process = [Diagnostics.Process]::Start($start) } catch { Stop-With 14 'the installer did not start' }
    if (-not $process) { Stop-With 14 'the installer did not start' }
    # The acknowledgement the app waits for: the installer is running, and this script owns it.
    # If it cannot be written, the app sees no outcome and reports the install as unknown.
    try { Write-Outcome @{ state = 'launched'; installerPid = $process.Id } } catch { }
    if (-not $process.WaitForExit([int]$req.timeoutSeconds * 1000)) {
        Stop-With 20 'the installer is still running at the time limit'
    }
    $process.WaitForExit()  # lets the exit code settle
    if ($process.ExitCode -ne 0) { Stop-With 21 "the installer exited $($process.ExitCode)" }
} finally {
    $stream.Dispose()
}

try {
    $record = [ordered]@{
        version     = 1
        kind        = 'orrery-install-completion'
        launchId    = $req.launchId
        appVersion  = $req.appVersion
        arch        = $req.arch
        sha512      = $digest
        size        = [long]$req.size
        exitCode    = 0
        observer    = 'update-supervisor-v1'
        completedAt = [DateTime]::UtcNow.ToString("yyyy-MM-dd'T'HH:mm:ss.fff'Z'", [Globalization.CultureInfo]::InvariantCulture)
    }
    $bytes = (New-Object Text.UTF8Encoding $false).GetBytes(($record | ConvertTo-Json -Compress))
    [void][IO.Directory]::CreateDirectory($req.completions)
    $target = Join-Path $req.completions "$($req.appVersion)-$($req.arch).json"
    $temporary = Join-Path $req.completions ".$($req.launchId).tmp"
    $file = [IO.File]::Open($temporary, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
    try { $file.Write($bytes, 0, $bytes.Length); $file.Flush($true) } finally { $file.Dispose() }
    # [NullString]: a plain $null reaches .NET as an empty string, which Replace refuses as a path.
    if ([IO.File]::Exists($target)) { [IO.File]::Replace($temporary, $target, [NullString]::Value) }
    else { [IO.File]::Move($temporary, $target) }
} catch { Stop-With 30 "the completion record could not be written: $($_.Exception.Message)" }
Stop-With 0 "recorded the completion of launch $($req.launchId)"
