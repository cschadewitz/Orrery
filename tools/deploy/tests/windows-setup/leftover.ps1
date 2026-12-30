<#
What recovery ends of a run that was cut off while it tested its release (#2634), Remove-OrreryScratch:

  powershell -NoProfile -ExecutionPolicy Bypass -File leftover.ps1

The list of processes is a moment old when it is acted on, so an id in it may be gone, or another
process's. Each check runs real processes and replaces only that list. Exits non-zero on the first
check that fails.
#>
$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "..\..\orrery-server-setup.ps1")
$base = Join-Path ([IO.Path]::GetTempPath()) ("orrery-leftover-test-" + [guid]::NewGuid().ToString("n").Substring(0, 8))
$node = (Get-Command node.exe).Source
$started = New-Object System.Collections.Generic.List[object]

function Assert([bool]$condition, [string]$message) { if (-not $condition) { throw "FAILED: $message" } }

$checks = 0
function Check([string]$title) { $script:checks++; Write-Host "  - $title" }

function New-Scratch {
  # A staging directory with a program in it.
  $scratch = Join-Path $base (".setup-stage-" + [guid]::NewGuid().ToString("n").Substring(0, 12))
  $null = [IO.Directory]::CreateDirectory($scratch)
  Copy-Item -LiteralPath $node (Join-Path $scratch "node.exe")
  return $scratch
}

function Start-Program([string]$file) {
  $process = Start-Process -PassThru -WindowStyle Hidden $file -ArgumentList "-e", "setTimeout(()=>{},600000)"
  # Held, so the id stays this process's until the test is over.
  $null = $process.Handle
  $started.Add($process)
  return $process
}

# The list of processes as the setup reads it: what $script:listed says, or the real one.
$script:listed = $null
function Get-CimInstance {
  if ($null -ne $script:listed) { return $script:listed }
  return CimCmdlets\Get-CimInstance @args
}

try {
  Check "a program that runs from the scratch is ended, and the scratch removed; one beside it is left alone"
  $scratch = New-Scratch
  $beside = "$scratch-beside"
  $null = [IO.Directory]::CreateDirectory($beside)
  Copy-Item -LiteralPath $node (Join-Path $beside "node.exe")
  $left = Start-Program (Join-Path $scratch "node.exe")
  $other = Start-Program (Join-Path $beside "node.exe")
  Remove-OrreryScratch $scratch
  Assert ($left.HasExited) "the program still runs"
  Assert (-not (Test-Path -LiteralPath $scratch)) "the scratch is still there"
  Assert (-not $other.HasExited) "a program outside the scratch was ended"

  Check "an id that is another process's by now is not ended"
  $scratch = New-Scratch
  $script:listed = @([pscustomobject]@{ ProcessId = [uint32]$other.Id; ExecutablePath = (Join-Path $scratch "node.exe") })
  Remove-OrreryScratch $scratch
  Assert (-not $other.WaitForExit(1000)) "the process that has the id now was ended"
  Assert (-not (Test-Path -LiteralPath $scratch)) "the scratch is still there"

  Check "an id that is no process's any more changes nothing"
  $scratch = New-Scratch
  $id = $left.Id
  $left.Dispose()
  $null = $started.Remove($left)
  $script:listed = @([pscustomobject]@{ ProcessId = [uint32]$id; ExecutablePath = (Join-Path $scratch "node.exe") })
  Remove-OrreryScratch $scratch
  Assert (-not (Test-Path -LiteralPath $scratch)) "the scratch is still there"
  Assert (-not $other.HasExited) "another process was ended"

  Write-Host "  all $checks leftover checks passed"
} catch {
  Write-Host $_.Exception.Message
  exit 1
} finally {
  foreach ($process in $started) { if (-not $process.HasExited) { $process.Kill(); $null = $process.WaitForExit(10000) }; $process.Dispose() }
  Remove-Item -LiteralPath $base -Recurse -Force -ErrorAction SilentlyContinue
}
exit 0
