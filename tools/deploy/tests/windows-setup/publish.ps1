<#
How the setup publishes a release it staged and tested (#1238), Move-OrreryRelease:

  powershell -NoProfile -ExecutionPolicy Bypass -File publish.ps1

Windows refuses to rename a directory while a file inside it is open. Each check holds a real file
open and replaces only the wait between two tries, which lets it go, or does not. Exits non-zero on
the first check that fails.
#>
$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "..\..\orrery-server-setup.ps1")
$base = Join-Path ([IO.Path]::GetTempPath()) ("orrery-publish-test-" + [guid]::NewGuid().ToString("n").Substring(0, 8))

function Assert([bool]$condition, [string]$message) { if (-not $condition) { throw "FAILED: $message" } }

function Get-Failure([scriptblock]$run) {
  try { & $run; return "" } catch { return [string]$_.Exception.Message }
}

$checks = 0
function Check([string]$title) { $script:checks++; Write-Host "  - $title" }

function New-Stage {
  # A staged release with one file in it, and where it is published to.
  $at = Join-Path $base ([guid]::NewGuid().ToString("n"))
  $stage = Join-Path $at "release"
  $null = [IO.Directory]::CreateDirectory((Join-Path $stage "runtime"))
  [IO.File]::WriteAllText((Join-Path $stage "runtime\node.exe"), "staged")
  return [pscustomobject]@{ stage = $stage; file = (Join-Path $stage "runtime\node.exe"); release = (Join-Path $at "v1.0.0") }
}

function Open-Held([string]$path) {
  return [IO.File]::Open($path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
}

# The setup's wait between two tries, counted; $script:between is what happens meanwhile.
$script:waits = 0
$script:between = {}
function Start-Sleep([int]$Milliseconds) {
  $script:waits++
  & $script:between
  [Threading.Thread]::Sleep(20)
}

$held = $null
try {
  Check "a release nothing holds is published at the first try"
  $new = New-Stage
  Move-OrreryRelease $new.stage $new.release
  Assert ($script:waits -eq 0) "it waited $script:waits times"
  Assert ([IO.File]::Exists((Join-Path $new.release "runtime\node.exe"))) "the release is not there"

  Check "a file held open for a moment delays it, and it is published once the file is let go"
  $new = New-Stage
  $held = Open-Held $new.file
  $script:waits = 0
  $script:between = { if ($script:waits -eq 3) { $held.Dispose() } }
  Move-OrreryRelease $new.stage $new.release
  Assert ($script:waits -eq 3) "it waited $script:waits times, not 3"
  Assert ([IO.File]::ReadAllText((Join-Path $new.release "runtime\node.exe")) -eq "staged") "the release is not there"
  Assert (-not (Test-Path -LiteralPath $new.stage)) "the staged copy is still there"

  Check "a release that appears while it waits is never replaced"
  $new = New-Stage
  $held = Open-Held $new.file
  $script:between = { $held.Dispose(); $null = [IO.Directory]::CreateDirectory($new.release) }
  $message = Get-Failure { Move-OrreryRelease $new.stage $new.release }
  Assert ($message -like "*appeared while this setup staged it*") "it says '$message'"
  Assert (@(Get-ChildItem -LiteralPath $new.release -Force).Count -eq 0) "something was put in the release that appeared"
  Assert ([IO.File]::Exists($new.file)) "the staged copy is gone"

  Check "a file never let go ends it at the limit, with Windows' own reason and nothing published"
  $new = New-Stage
  $held = Open-Held $new.file
  $script:waits = 0
  $script:between = {}
  $PublishSeconds = 1
  $clock = [Diagnostics.Stopwatch]::StartNew()
  $message = Get-Failure { Move-OrreryRelease $new.stage $new.release }
  Write-Host "    $message"
  Assert ($message -like "*denied*") "it says '$message'"
  Assert ($script:waits -gt 0) "it never tried again"
  Assert ($clock.Elapsed.TotalSeconds -ge 1 -and $clock.Elapsed.TotalSeconds -lt 10) "it took $($clock.Elapsed.TotalSeconds) seconds"
  Assert (-not (Test-Path -LiteralPath $new.release)) "part of a release was published"
  Assert ([IO.File]::Exists($new.file)) "the staged copy is gone"

  Write-Host "  all $checks publish checks passed"
} catch {
  Write-Host $_.Exception.Message
  exit 1
} finally {
  if ($held) { $held.Dispose() }
  Remove-Item -LiteralPath $base -Recurse -Force -ErrorAction SilentlyContinue
}
exit 0
