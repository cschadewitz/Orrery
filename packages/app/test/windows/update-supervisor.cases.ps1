# The update supervisor (#995), packages/app/build/win/orrery-update-supervisor.ps1, run under
# Windows' own PowerShell on a throwaway Windows runner (windows-update-supervisor.yml), the
# way the app starts it. A copy of cmd.exe stands in for the installer, so each case controls
# the "installer's" exit: `/c exit N`, or a long `ping` to kill or outlast.
#
# Only an installer the supervisor held, verified and saw exit 0 may leave a completion record.
# Every other outcome must leave none: a bad request, a missing or swapped installer, a refused
# signer, a non-zero exit, an installer killed mid-run, one still running at the time limit, and
# a supervisor that is itself killed before the installer exits.
#
# Usage: powershell.exe -File update-supervisor.cases.ps1 -Script <path to the supervisor>
param([Parameter(Mandatory = $true)][string]$Script)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2

$powershell = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
$root = Join-Path ([IO.Path]::GetTempPath()) ("orrery-supervisor-cases-" + [Guid]::NewGuid())
[void][IO.Directory]::CreateDirectory($root)
$installer = Join-Path $root 'Orrery-0.9.1-win-x64.exe'
Copy-Item (Join-Path $env:SystemRoot 'System32\cmd.exe') $installer
$bytes = [IO.File]::ReadAllBytes($installer)
$sha = [Security.Cryptography.SHA512]::Create()
$digest = [Convert]::ToBase64String($sha.ComputeHash($bytes))
$completions = Join-Path $root 'install-completions'
$record = Join-Path $completions '0.9.1-x64.json'
$failures = 0

function Request([hashtable]$patch = @{}) {
    $request = [ordered]@{
        version        = 1
        kind           = 'orrery-update-supervision'
        launchId       = [Guid]::NewGuid().ToString()
        appVersion     = '0.9.1'
        arch           = 'x64'
        installer      = $installer
        sha512         = $digest
        size           = $bytes.Length
        publisherNames = @()
        arguments      = @('/c', 'exit', '0')
        completions    = $completions
        timeoutSeconds = 60
    }
    foreach ($key in $patch.Keys) { $request[$key] = $patch[$key] }
    # Its own directory, as the app makes one per launch: the acknowledgement lands beside it.
    $dir = Join-Path $root ([Guid]::NewGuid())
    [void][IO.Directory]::CreateDirectory($dir)
    $path = Join-Path $dir 'request.json'
    [IO.File]::WriteAllText($path, ($request | ConvertTo-Json -Depth 4), (New-Object Text.UTF8Encoding $false))
    return @{ Path = $path; LaunchId = $request.launchId; Outcome = (Join-Path $dir 'outcome.json') }
}
function Run([hashtable]$request) {
    $output = & $powershell -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $Script -Request $request.Path
    Write-Host "    $output"
    return $LASTEXITCODE
}
function Clear-Record { if (Test-Path $record) { Remove-Item $record } }
function Check([string]$name, [bool]$ok, [string]$detail = '') {
    if ($ok) { Write-Host "ok   $name" } else { Write-Host "FAIL $name $detail"; $script:failures++ }
}
function Outcome([hashtable]$request) {
    if (Test-Path $request.Outcome) { Get-Content $request.Outcome -Raw | ConvertFrom-Json } else { $null }
}
# What the app reads before it quits: `refused` (with the code) for anything stopped before the
# installer started, `launched` for everything after.
function Acknowledged([hashtable]$request, [int]$code) {
    $outcome = Outcome $request
    if (-not $outcome -or $outcome.kind -cne 'orrery-supervision-outcome') { return $false }
    if ($code -ge 10 -and $code -le 14) { return $outcome.state -ceq 'refused' -and $outcome.code -eq $code }
    return $outcome.state -ceq 'launched' -and $outcome.installerPid -gt 0
}
function Expect-NoRecord([string]$name, [hashtable]$patch, [int]$code) {
    Clear-Record
    $request = Request $patch
    $exit = Run $request
    $acknowledged = Acknowledged $request $code
    Check $name (($exit -eq $code) -and -not (Test-Path $record) -and $acknowledged) `
        "(exit $exit, expected $code; record: $(Test-Path $record); acknowledged: $acknowledged)"
}
# The stand-in installer the supervisor started; not the console host Windows gives it too.
function Children([int]$parent) {
    @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $parent AND Name = 'Orrery-0.9.1-win-x64.exe'")
}

try {
    # The one outcome that records: the held, verified installer exited 0.
    Clear-Record
    $request = Request
    $exit = Run $request
    $written = if (Test-Path $record) { Get-Content $record -Raw | ConvertFrom-Json } else { $null }
    $fields = if ($written) { @($written.PSObject.Properties | ForEach-Object { $_.Name }) -join ',' } else { '' }
    Check 'records a launch whose installer exited 0' (
        $exit -eq 0 -and (Acknowledged $request 0) -and $written -and $written.launchId -eq $request.LaunchId -and $written.sha512 -ceq $digest -and
        $written.size -eq $bytes.Length -and $written.exitCode -eq 0 -and $written.observer -ceq 'update-supervisor-v1' -and
        $written.kind -ceq 'orrery-install-completion' -and $written.completedAt -match '^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$' -and
        $fields -ceq 'version,kind,launchId,appVersion,arch,sha512,size,exitCode,observer,completedAt'
    ) "(exit $exit, fields '$fields')"
    # A later completed launch of the same version replaces the record.
    $again = Request
    $exit = Run $again
    $written = Get-Content $record -Raw | ConvertFrom-Json
    Check 'a later completed launch replaces the record' ($exit -eq 0 -and $written.launchId -eq $again.LaunchId)
    Check 'leaves no temporary file behind' (@(Get-ChildItem $completions -Filter '*.tmp' -Force).Count -eq 0)

    Expect-NoRecord 'refuses a request of another kind' @{ kind = 'something-else' } 10
    Expect-NoRecord 'refuses a malformed launch id' @{ launchId = '..\x' } 10
    Expect-NoRecord 'refuses a relative installer path' @{ installer = 'Orrery.exe' } 10
    Expect-NoRecord 'refuses an installer argument with a quote' @{ arguments = @('/c', '"exit 0"') } 10
    Expect-NoRecord 'refuses a missing installer' @{ installer = (Join-Path $root 'missing.exe') } 11
    Expect-NoRecord 'refuses an installer of another size' @{ size = $bytes.Length + 1 } 11
    Expect-NoRecord 'refuses an installer that is not the launched bytes' @{ sha512 = [Convert]::ToBase64String($sha.ComputeHash([byte[]](1, 2, 3))) } 12
    Expect-NoRecord 'refuses a signer that is not approved' @{ publisherNames = @('Not The Publisher') } 13
    # Started from a PowerShell 7 parent (the app inherits its environment), Windows PowerShell
    # sees that parent's PSModulePath. A module path that breaks the signature check must give a
    # refusal with its acknowledgement, never an exit without one.
    $savedModulePath = $env:PSModulePath
    $bogus = Join-Path $root 'bogus-modules\Microsoft.PowerShell.Security'
    [void][IO.Directory]::CreateDirectory($bogus)
    Set-Content -Path (Join-Path $bogus 'Microsoft.PowerShell.Security.psm1') -Value "throw 'not this module'"
    Set-Content -Path (Join-Path $bogus 'Microsoft.PowerShell.Security.psd1') -Value "@{ ModuleVersion = '99.0'; RootModule = 'Microsoft.PowerShell.Security.psm1' }"
    $env:PSModulePath = "$(Join-Path $root 'bogus-modules');$savedModulePath"
    try {
        Expect-NoRecord 'refuses an unapproved signer under a foreign PSModulePath' @{ publisherNames = @('Not The Publisher') } 13
    } finally { $env:PSModulePath = $savedModulePath }
    $signature = Get-AuthenticodeSignature -LiteralPath $installer
    if ($signature.Status -eq 'Valid') {
        $cn = $signature.SignerCertificate.GetNameInfo('SimpleName', $false)
        Clear-Record
        $exit = Run (Request @{ publisherNames = @($cn) })
        Check "accepts the approved signer ('$cn')" ($exit -eq 0 -and (Test-Path $record)) "(exit $exit)"
    } else { Write-Host "skip the approved-signer case: the copied stand-in reports $($signature.Status)" }
    Expect-NoRecord 'records nothing when the installer exits non-zero' @{ arguments = @('/c', 'exit', '3') } 21
    Expect-NoRecord 'records nothing when the installer outlasts the time limit' @{
        arguments = @('/c', 'ping', '-n', '20', '127.0.0.1'); timeoutSeconds = 2
    } 20

    # -Detach, as the app starts it: a launcher that starts the supervisor as its own child and
    # passes its exit code on. A refusal is acknowledged the same way through it.
    $request = Request @{ publisherNames = @('Not The Publisher') }
    $output = & $powershell -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $Script -Request $request.Path -Detach
    $exit = $LASTEXITCODE
    Check 'a detached refusal passes on its code and acknowledgement' (($exit -eq 13) -and (Acknowledged $request 13)) "(exit $exit; $output)"

    # Killing the launcher (the app's exit kills it) leaves the supervisor to finish and record.
    Clear-Record
    $request = Request @{ arguments = @('/c', 'ping', '-n', '6', '127.0.0.1') }
    $launcher = Start-Process $powershell -PassThru -WindowStyle Hidden -ArgumentList @(
        '-NoLogo', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', "`"$Script`"",
        '-Request', "`"$($request.Path)`"", '-Detach')
    $deadline = (Get-Date).AddSeconds(30)
    while (-not (Acknowledged $request 0) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
    $launched = Acknowledged $request 0
    Stop-Process -Id $launcher.Id -Force
    $deadline = (Get-Date).AddSeconds(30)
    while (-not (Test-Path $record) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
    $written = if (Test-Path $record) { Get-Content $record -Raw | ConvertFrom-Json } else { $null }
    $out = Join-Path (Split-Path $request.Path) 'supervisor.out.log'
    Check 'a detached supervisor outlives its killed launcher and records' (
        $launched -and $written -and $written.launchId -eq $request.LaunchId -and (Test-Path $out)
    ) "(acknowledged: $launched; record: $([bool]$written))"

    # The installer killed mid-run (an aborted install).
    Clear-Record
    $request = Request @{ arguments = @('/c', 'ping', '-n', '30', '127.0.0.1') }
    $supervisor = Start-Process $powershell -PassThru -WindowStyle Hidden -ArgumentList @(
        '-NoLogo', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', "`"$Script`"", '-Request', "`"$($request.Path)`"")
    $deadline = (Get-Date).AddSeconds(20)
    while (-not (Children $supervisor.Id) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
    Children $supervisor.Id | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
    $supervisor.WaitForExit()
    Check 'records nothing when the installer is killed mid-run' (
        $supervisor.ExitCode -eq 21 -and -not (Test-Path $record) -and (Acknowledged $request 21)) "(exit $($supervisor.ExitCode))"

    # The supervisor itself killed while the installer still runs: nobody saw it finish.
    Clear-Record
    $request = Request @{ arguments = @('/c', 'ping', '-n', '4', '127.0.0.1') }
    $supervisor = Start-Process $powershell -PassThru -WindowStyle Hidden -ArgumentList @(
        '-NoLogo', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', "`"$Script`"", '-Request', "`"$($request.Path)`"")
    $deadline = (Get-Date).AddSeconds(20)
    # Killed after it acknowledged the launch: the app has quit, and nobody sees the end.
    while (-not (($children = Children $supervisor.Id) -and (Test-Path $request.Outcome)) -and (Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 200
    }
    Stop-Process -Id $supervisor.Id -Force
    foreach ($child in $children) { try { (Get-Process -Id $child.ProcessId).WaitForExit() } catch { } }
    Start-Sleep -Seconds 1
    Check 'records nothing when the supervisor is killed before the installer exits' (
        -not (Test-Path $record) -and (Acknowledged $request 0))

    # While the supervisor holds the installer, nothing can swap it.
    Clear-Record
    $request = Request @{ arguments = @('/c', 'ping', '-n', '4', '127.0.0.1') }
    $supervisor = Start-Process $powershell -PassThru -WindowStyle Hidden -ArgumentList @(
        '-NoLogo', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', "`"$Script`"", '-Request', "`"$($request.Path)`"")
    $deadline = (Get-Date).AddSeconds(20)
    while (-not (Children $supervisor.Id) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
    $swapped = $true
    try { [IO.File]::WriteAllBytes($installer, [byte[]](1, 2, 3)) } catch { $swapped = $false }
    $supervisor.WaitForExit()
    Check 'holds the installer so it cannot be rewritten while it runs' (-not $swapped -and $supervisor.ExitCode -eq 0)
} finally {
    Remove-Item -Recurse -Force $root -ErrorAction SilentlyContinue
}
if ($failures) { Write-Host "$failures case(s) failed"; exit 1 }
Write-Host 'all supervisor cases passed'
