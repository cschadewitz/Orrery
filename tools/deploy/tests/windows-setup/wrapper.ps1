# Runs tools/deploy/orrery-server-setup.ps1 as the client does (its own Windows PowerShell), with
# one of its functions replaced for a test (#1238). The bundle a pull request builds is not signed
# by the release workflow, so `trust` accepts its signature; everything else runs as shipped.
#
#   real          nothing replaced: the pinned cosign checks the signature
#   trust         the signature check accepts the bundle
#   fail-health   trust, and the daemon's health check fails at once, so the daemon is ended during
#                 its first start; the next one must work over what that left (#2491)
#   exit-at-task  trust, and the process ends where the task would be registered, as a cut
#                 ssh session ends it
#   drive-KIND    trust, and Windows says the setup directory's volume is KIND (Network, Unknown)
#   no-boot       trust, and registering a task that starts at boot fails, as it does for an
#                 account that may not; the task is not started (a logon task runs only in a
#                 logged-on session, which a CI runner has none of)
#   fail-target   trust, and the daemon's health check fails for -Version only: an update's new
#                 release, never the one it goes back to; as fail-health, during its start
#   exit-in-stage trust, and the process ends while it tests the staged release, whose daemon runs on
#   exit-in-STEP  trust, and an update's process ends as a cut ssh session ends it: once the
#                 daemon's admission is closed (`closing`), once the new release is selected
#                 (`switching`), or once the update is recorded as done (`opened`)
#   other-epoch   trust, and -Version keeps its store in another format
#
# -Script runs another release's setup script in place of this checkout's.
#
# With -Feed DIR, downloads are served from DIR instead of the network: the release's API record
# from DIR\release.json, any other URL from the DIR file its last segment names.
param(
  [Parameter(Mandatory = $true)][string]$Mode,
  [string]$Version,
  [string]$Root,
  [int]$Port = 6722,
  [string]$Bundle,
  [switch]$Inspect,
  [switch]$Update,
  [string]$ExpectCurrent,
  [string]$Feed,
  [string]$Script
)
$options = @{}
foreach ($key in $PSBoundParameters.Keys) { if ($key -notin @("Mode", "Feed", "Script")) { $options[$key] = $PSBoundParameters[$key] } }
$mode = $Mode
$script:feed = $Feed
$setup = if ($Script) { $Script } else { Join-Path $PSScriptRoot "..\..\orrery-server-setup.ps1" }
# Its own parameters start out empty here, so what this run was given is read from $options below.
. $setup
if ($mode -ne "real") {
  function Test-OrrerySignature { param($s, $manifest, $signature, $trustedRoot) }
}
if ($mode -eq "fail-health") {
  function Test-OrreryHealth { param($s) throw "the test says the daemon is unhealthy" }
}
if ($mode -eq "exit-at-task") {
  function Install-OrreryTask { param($s) [Environment]::Exit(9) }
}
if ($mode -eq "fail-target") {
  $script:target = $options.Version
  $script:health = ${function:Test-OrreryHealth}
  function Test-OrreryHealth { param($s) if ($s.Version -eq $script:target) { throw "the test says the new daemon is unhealthy" }; & $script:health $s }
}
if ($mode -eq "exit-in-stage") {
  function Test-OrreryRuns {
    param($s, [string]$stage, $record, [string]$scratch)
    $null = Start-Process -WindowStyle Hidden (Join-Path $stage "runtime\node.exe") -ArgumentList "-e", "setTimeout(()=>{},600000)", "orrery-daemon"
    [Environment]::Exit(9)
  }
}
if ($mode -eq "exit-in-closing") {
  function Switch-OrreryRelease { param($s) [Environment]::Exit(9) }
}
if ($mode -eq "exit-in-switching") {
  function Start-OrreryTask { param($s) [Environment]::Exit(9) }
}
if ($mode -eq "exit-in-opened") {
  function Open-OrreryRelease { param($s) Set-OrreryPhase $s "opened"; [Environment]::Exit(9) }
}
if ($mode -eq "other-epoch") {
  $script:record = Join-Path "v$($options.Version)" ".orrery-release.json"
  $script:readJson = ${function:Read-Json}
  function Read-Json {
    param([string]$path)
    $value = & $script:readJson $path
    if ($path.EndsWith($script:record)) { $value.compatibility.storeEpoch = "another-epoch" }
    return $value
  }
}
if ($mode -like "drive-*") {
  $script:driveKind = $mode.Substring(6)
  function Get-OrreryDriveType { param($drive) $script:driveKind }
}
if ($mode -eq "no-boot") {
  function Register-OrreryTask {
    param($s, [bool]$atStartup)
    if ($atStartup) { throw "Access is denied (the test refuses a boot task)." }
    $null = Register-ScheduledTask -TaskPath $TaskPath -TaskName $TaskName -InputObject (New-OrreryTaskDefinition $s $false) -Force
  }
  function Start-OrreryTask { param($s) Send-Step "start" "ok" "not started by the test" }
}
if ($script:feed) {
  function Invoke-OrreryDownload {
    param([string]$url, [string]$target, [long]$limit, [int]$seconds, [string]$accept)
    if (-not $url.StartsWith("https://")) { throw "Downloads must use HTTPS: $url" }
    $name = if ($url -like "https://api.github.com/repos/*/releases/tags/*") { "release.json" } else { $url.Split("/")[-1] }
    $source = Join-Path $script:feed $name
    if (-not (Test-Path -LiteralPath $source)) { throw "Download failed with HTTP 404: $url" }
    if ((Get-Item -LiteralPath $source).Length -gt $limit) { throw "Download exceeds $limit bytes: $url" }
    if (Test-Path -LiteralPath $target) { throw "$target already exists" }
    Copy-Item -LiteralPath $source -Destination $target
  }
}
$code = @(Invoke-OrreryServerSetup $options)[-1]
exit ([int]$code)
