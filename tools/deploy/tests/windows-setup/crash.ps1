# Dot-sourced by run.ps1 and update.ps1: what the daemon's launcher does once its daemon ended
# (#2727), through the real scheduled task. Uses their Assert and Case.
$crashTask = @{ TaskPath = "\Orrery\"; TaskName = "orrery-server" }

function Get-CrashTaskState { return [string](Get-ScheduledTask @crashTask).State }

function Get-CrashDaemons([string]$root) {
  $releases = (Join-Path $root "releases") + "\"
  return , @(Get-CimInstance Win32_Process -Filter "Name='node.exe'" | Where-Object {
      $_.ExecutablePath -and $_.ExecutablePath.StartsWith($releases, [StringComparison]::OrdinalIgnoreCase)
    })
}

function Get-CrashLaunchers([string]$root) {
  $launcher = Join-Path $root "orrery-daemon.cmd"
  return , @(Get-CimInstance Win32_Process -Filter "Name='cmd.exe'" | Where-Object {
      $_.CommandLine -and $_.CommandLine.IndexOf($launcher, [StringComparison]::OrdinalIgnoreCase) -ge 0
    })
}

function Get-CrashHello([string]$root, [int]$port) {
  # An authenticated hello, or $null while no daemon answers.
  try {
    $token = [IO.File]::ReadAllText((Join-Path $root "auth\local-client.token")).Trim()
    $protocol = (Get-Content (Join-Path $PSScriptRoot "..\..\..\..\release-compatibility.json") -Raw | ConvertFrom-Json).protocol
    $body = ConvertTo-Json -Compress -Depth 6 @{ kind = "request"; id = 1; method = "hello"; params = @{ client = "crash-test"; protocol = $protocol } }
    $reply = Invoke-RestMethod -Method Post -Uri "http://127.0.0.1:$port/rpc" -TimeoutSec 5 -ContentType "application/json" `
      -Headers @{ authorization = "Bearer $token" } -Body $body
    if ($reply.ok) { return $reply.result }
  } catch {
    $null = $_
  }
  return $null
}

function Assert-CrashRecovers([string]$root, [int]$port) {
  # Kill the daemon, and see another take its place with nobody's help: no setup runs here.
  $before = Get-CrashHello $root $port
  Assert ($null -ne $before) "no healthy daemon to kill"
  $launcher = Get-CrashLaunchers $root
  Assert ($launcher.Count -eq 1) "$($launcher.Count) launchers run"
  Stop-Process -Id $before.processId -Force
  $hello = $null
  $deadline = [DateTime]::UtcNow.AddSeconds(90)
  while ($null -eq $hello -and [DateTime]::UtcNow -lt $deadline) {
    Start-Sleep -Seconds 1
    Assert ((Get-CrashDaemons $root).Count -le 1) "more than one daemon runs"
    $hello = Get-CrashHello $root $port
  }
  Assert ($null -ne $hello) "no daemon came back"
  Assert ($hello.processId -ne $before.processId) "the killed daemon still answers"
  Assert ($hello.orreryVersion -eq $before.orreryVersion) "v$($hello.orreryVersion) came back for v$($before.orreryVersion)"
  $daemons = Get-CrashDaemons $root
  Assert ($daemons.Count -eq 1 -and $daemons[0].ProcessId -eq $hello.processId) "the daemon that answers is not the one of this directory"
  $after = Get-CrashLaunchers $root
  Assert ($after.Count -eq 1 -and $after[0].ProcessId -eq $launcher[0].ProcessId) "another launcher runs"
  Assert ($daemons[0].ParentProcessId -eq $launcher[0].ProcessId) "the launcher did not start it"
  Assert ((Get-CrashTaskState) -eq "Running") "the task is $(Get-CrashTaskState)"
}

function Assert-CrashStaysStopped([string]$root, [int]$seconds, [string]$after) {
  $deadline = [DateTime]::UtcNow.AddSeconds($seconds)
  while ([DateTime]::UtcNow -lt $deadline) {
    Assert ((Get-CrashDaemons $root).Count -eq 0) "a daemon runs after $after"
    Assert ((Get-CrashLaunchers $root).Count -eq 0) "a launcher runs after $after"
    Assert ((Get-CrashTaskState) -eq "Ready") "the task is $(Get-CrashTaskState) after $after"
    Start-Sleep -Milliseconds 500
  }
}

function Wait-CrashTaskEnd([int]$seconds) {
  $deadline = [DateTime]::UtcNow.AddSeconds($seconds)
  while ((Get-CrashTaskState) -eq "Running" -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 500 }
  Assert ((Get-CrashTaskState) -ne "Running") "the task still runs after $seconds s"
}

function Test-CrashCases([string]$root, [int]$port) {
  # Leaves the server stopped, with the release it had selected.
  Case "a daemon that is killed is started again by its launcher, with nobody's help"
  Assert-CrashRecovers $root $port

  Case "stopping the task while the launcher waits to start the daemon again keeps it stopped"
  Stop-Process -Id (Get-CrashHello $root $port).processId -Force
  Start-Sleep -Seconds 3
  Assert ((Get-CrashDaemons $root).Count -eq 0) "the launcher did not wait"
  Assert ((Get-CrashLaunchers $root).Count -eq 1) "no launcher waits"
  Stop-ScheduledTask @crashTask
  Wait-CrashTaskEnd 10
  # The task can show as stopped a moment before its launcher is gone. That has to be well before
  # the launcher's 10 s wait is over, or it would start a daemon again.
  $clock = [Diagnostics.Stopwatch]::StartNew()
  while ((Get-CrashLaunchers $root).Count -and $clock.Elapsed.TotalSeconds -lt 4) { Start-Sleep -Milliseconds 100 }
  Assert ((Get-CrashLaunchers $root).Count -eq 0) "the launcher outlived its stopped task by 4 s"
  Write-Host "    the launcher was gone $([int]$clock.ElapsedMilliseconds) ms after its task showed as stopped"
  Assert-CrashStaysStopped $root 30 "the task was stopped"

  # A release whose program only notes its start and ends with a chosen code.
  $current = Join-Path $root "current.txt"
  $selected = [IO.File]::ReadAllText($current)
  $stub = Join-Path $root "releases\vcrash"
  $starts = Join-Path $stub "starts.txt"
  $null = New-Item -ItemType Directory -Force (Join-Path $stub "runtime")
  Copy-Item (Join-Path $root "releases\$($selected.Trim())\runtime\node.exe") (Join-Path $stub "runtime\node.exe")
  $program = {
    param([int]$code)
    [IO.File]::WriteAllText($starts, "")
    [IO.File]::WriteAllText((Join-Path $stub "orrery-daemon.mjs"),
      "import { appendFileSync } from 'node:fs';`nappendFileSync(new URL('starts.txt', import.meta.url), 'x');`nprocess.exit($code);`n")
  }
  try {
    [IO.File]::WriteAllText($current, "vcrash`r`n")

    Case "a daemon that ends without an error is not started again"
    & $program 0
    Start-ScheduledTask @crashTask
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while (-not [IO.File]::ReadAllText($starts) -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 200 }
    Wait-CrashTaskEnd 10
    Assert-CrashStaysStopped $root 20 "it ended with 0"
    Assert ([IO.File]::ReadAllText($starts).Length -eq 1) "started $([IO.File]::ReadAllText($starts).Length) times"
    Assert ((Get-ScheduledTaskInfo @crashTask).LastTaskResult -eq 0) "last result $((Get-ScheduledTaskInfo @crashTask).LastTaskResult)"

    Case "a daemon that keeps failing is started six times, then neither its launcher nor Task Scheduler starts it"
    & $program 7
    $hour = (Get-Date).Hour
    Start-ScheduledTask @crashTask
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while (-not [IO.File]::ReadAllText($starts) -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 200 }
    Wait-CrashTaskEnd 180
    $count = [IO.File]::ReadAllText($starts).Length
    # The count begins again with an hour of the clock: a run across one sees up to twice as many.
    $most = if ((Get-Date).Hour -eq $hour) { 6 } else { 11 }
    Assert ($count -ge 6 -and $count -le $most) "started $count times"
    Assert ((Get-ScheduledTaskInfo @crashTask).LastTaskResult -eq 7) "last result $((Get-ScheduledTaskInfo @crashTask).LastTaskResult), not the daemon's 7"
    # The task is registered with a restart interval of one minute, up to three times.
    Assert-CrashStaysStopped $root 200 "the launcher gave up"
    Assert ([IO.File]::ReadAllText($starts).Length -eq $count) "started again after the launcher gave up"
  } finally {
    Stop-ScheduledTask @crashTask -ErrorAction SilentlyContinue
    [IO.File]::WriteAllText($current, $selected)
    Start-Sleep -Seconds 1
    Remove-Item -LiteralPath $stub -Recurse -Force
  }
}
