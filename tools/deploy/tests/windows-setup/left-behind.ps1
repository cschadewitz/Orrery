# Dot-sourced by run.ps1 and update.ps1: what a failed case left in the server's directory (#2492).
# The scheduled task discards the daemon's output, so this is the trace of a daemon that did not
# start: a lock directory that stays, or a first-start file half made (#2491). Names, sizes and
# times only: the files hold credentials.
function Write-LeftBehind([string]$root) {
  Write-Host "`nleft in ${root} at $([DateTime]::UtcNow.ToString('HH:mm:ss.fff')) UTC:"
  try {
    $task = Get-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server" -ErrorAction SilentlyContinue
    if ($task) { Write-Host "  the task is $($task.State), last result $(($task | Get-ScheduledTaskInfo).LastTaskResult)" } else { Write-Host "  no task" }
    foreach ($name in @(".orrery", "auth")) {
      $path = Join-Path $root $name
      if (-not (Test-Path -LiteralPath $path)) { Write-Host "  no $name"; continue }
      Get-ChildItem -LiteralPath $path -Recurse -Force | Select-Object -First 200 | ForEach-Object {
        $size = if ($_.PSIsContainer) { "directory" } else { "$($_.Length) bytes" }
        Write-Host "  $($_.LastWriteTimeUtc.ToString('HH:mm:ss.fff')) $($_.FullName.Substring($root.Length + 1)) ($size)"
      }
    }
  } catch {
    # Never in place of the failure it explains.
    Write-Host "  could not be read: $($_.Exception.Message)"
  }
}
