<#
The Windows server setup (#1238) on a real Windows machine, against a real bundle:

  powershell -NoProfile -ExecutionPolicy Bypass -File run.ps1 -Bundle DIR -Version X.Y.Z

DIR holds orrery-server-X.Y.Z-win-x64.zip and its manifest, as server-bundle.py assembles them.
Each case runs tools/deploy/orrery-server-setup.ps1 in its own Windows PowerShell through
wrapper.ps1 and reads its `orrery-setup:` lines. It registers and removes the real scheduled task
\Orrery\orrery-server, so it runs only on a throwaway machine (a CI runner). Throws on the first
case that fails.
#>
param(
  [Parameter(Mandatory = $true)][string]$Bundle,
  [Parameter(Mandatory = $true)][string]$Version
)
$ErrorActionPreference = "Stop"
$wrapper = Join-Path $PSScriptRoot "wrapper.ps1"
. (Join-Path $PSScriptRoot "left-behind.ps1")
$base = Join-Path ([IO.Path]::GetTempPath()) ("orrery-setup-test-" + [guid]::NewGuid().ToString("n").Substring(0, 8))
$root = Join-Path $base "orrery-server"
$stem = "orrery-server-$Version-win-x64"

# The PR's bundle is unsigned: a signature file that no signer made stands in for one.
$carried = Join-Path $base "carried"
$null = New-Item -ItemType Directory -Force $carried
Copy-Item (Join-Path $Bundle "$stem.zip"), (Join-Path $Bundle "$stem.manifest.json") $carried
Set-Content -LiteralPath (Join-Path $carried "$stem.manifest.json.sigstore.json") -Value '{"mediaType":"application/vnd.dev.sigstore.bundle.v0.3+json"}'

function Invoke-Setup([string]$mode, [string]$at = $root, [string]$from = $carried, [string]$version = $Version, [string[]]$more = @()) {
  $previous = $ErrorActionPreference
  $ErrorActionPreference = "Continue"
  try {
    $carry = if ($from) { @("-Bundle", $from) } else { @() }
    $lines = @(& powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $wrapper -Mode $mode `
        -Version $version -Root $at @carry @more)
    $code = $LASTEXITCODE
  } finally {
    $ErrorActionPreference = $previous
  }
  $values = @($lines | Where-Object { $_ -like "orrery-setup: *" } | ForEach-Object { ConvertFrom-Json $_.Substring("orrery-setup: ".Length) })
  $lines | ForEach-Object { Write-Host "    $_" }
  return [pscustomobject]@{
    code = $code
    steps = @($values | Where-Object { $null -ne $_.PSObject.Properties["step"] })
    done = (@($values | Where-Object { $null -ne $_.PSObject.Properties["done"] }) | Select-Object -First 1)
    inspected = (@($values | Where-Object { $null -ne $_.PSObject.Properties["inspected"] }) | Select-Object -First 1)
  }
}

function Assert([bool]$condition, [string]$message) { if (-not $condition) { throw "FAILED: $message" } }

function Get-Step($run, [string]$name) { return @($run.steps | Where-Object { $_.step -eq $name }) | Select-Object -Last 1 }

function Assert-Step($run, [string]$name, [string]$result, [string]$detail = "") {
  $step = Get-Step $run $name
  Assert ($null -ne $step) "no $name step"
  Assert ($step.result -eq $result) "$name is $($step.result), not $result ($($step.detail))"
  if ($detail) { Assert ($step.detail -match $detail) "$name says '$($step.detail)', not /$detail/" }
}

function Get-Task { Get-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server" -ErrorAction SilentlyContinue }

function Get-Daemons([string]$under) {
  $releases = (Join-Path $under "releases") + "\"
  @(Get-CimInstance Win32_Process -Filter "Name='node.exe'" | Where-Object {
      $_.ExecutablePath -and $_.ExecutablePath.StartsWith($releases, [StringComparison]::OrdinalIgnoreCase)
    })
}

function Stop-Daemon {
  Stop-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server" -ErrorAction SilentlyContinue
  Get-Daemons $root | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
  Start-Sleep -Seconds 2
}

$case = 0
function Case([string]$title) { $script:case++; Write-Host "`n[$script:case] $title" }

try {
  Case "the download policy: HTTPS redirects only, a size bound, one deadline over the whole download, no signed query shown"
  & powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "download.ps1") | ForEach-Object { Write-Host "  $_" }
  Assert ($LASTEXITCODE -eq 0) "the download checks failed"

  Case "the OpenSSH Server bootstrap: silent when it is on, otherwise every change listed and asked for first"
  & powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "openssh.ps1") | ForEach-Object { Write-Host "  $_" }
  Assert ($LASTEXITCODE -eq 0) "the OpenSSH bootstrap checks failed"

  Case "publishing a tested release waits for a file something still holds open, up to a limit"
  & powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "publish.ps1") | ForEach-Object { Write-Host "  $_" }
  Assert ($LASTEXITCODE -eq 0) "the publish checks failed"

  Case "recovery ends only what really runs from a cut-off run's scratch, never a process that has its id now"
  & powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "leftover.ps1") | ForEach-Object { Write-Host "  $_" }
  Assert ($LASTEXITCODE -eq 0) "the leftover checks failed"

  Case "an archive entry outside its root is refused before anything is unpacked, and the run is put back"
  $evil = Join-Path $base "evil"
  $null = New-Item -ItemType Directory -Force $evil
  $evilStem = "orrery-server-9.9.9-win-x64"
  Add-Type -AssemblyName System.IO.Compression
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  $zipPath = Join-Path $evil "$evilStem.zip"
  $zip = [IO.Compression.ZipFile]::Open($zipPath, [IO.Compression.ZipArchiveMode]::Create)
  try {
    $null = $zip.CreateEntry("$evilStem/")
    $writer = New-Object IO.StreamWriter($zip.CreateEntry("$evilStem/../escaped.txt").Open())
    $writer.Write("outside")
    $writer.Dispose()
  } finally {
    $zip.Dispose()
  }
  $manifest = [ordered]@{
    schema = "orrery-server-bundle/1"; name = "orrery-server"; version = "9.9.9"; platform = "win-x64"; root = $evilStem
    entry = "orrery-daemon.mjs"; node = @{ path = "runtime/node.exe" }; sourceSha = ("0" * 40)
    archive = [ordered]@{ name = "$evilStem.zip"; sha256 = (Get-FileHash -Algorithm SHA256 $zipPath).Hash.ToLowerInvariant(); size = (Get-Item $zipPath).Length }
  }
  Set-Content -LiteralPath (Join-Path $evil "$evilStem.manifest.json") -Value (ConvertTo-Json -Depth 5 $manifest)
  Set-Content -LiteralPath (Join-Path $evil "$evilStem.manifest.json.sigstore.json") -Value "{}"
  $evilRoot = Join-Path $base "evil-root"
  $run = Invoke-Setup "trust" $evilRoot $evil "9.9.9"
  Assert ($run.code -eq 1) "exit $($run.code), not 1"
  Assert-Step $run "stage" "failed" "Bundle entry refused"
  Assert-Step $run "cleanup" "ok"
  Assert (-not (Get-ChildItem -Recurse -Force $base -Filter escaped.txt)) "an entry was written outside its root"
  Assert ($null -eq (Get-Task)) "a task was left behind"
  Assert (-not (Test-Path (Join-Path $evilRoot "deployment.json"))) "deployment.json was left behind"

  Case "with no carried bundle, the release's recorded files are downloaded, checked against the record, and staged"
  $feed = Join-Path $base "feed"
  $null = New-Item -ItemType Directory -Force $feed
  $files = @("$stem.zip", "$stem.manifest.json", "$stem.manifest.json.sigstore.json")
  foreach ($name in $files) { Copy-Item (Join-Path $carried $name) $feed }
  $digests = @($files | ForEach-Object { (Get-FileHash -Algorithm SHA256 (Join-Path $feed $_)).Hash.ToLowerInvariant() })
  $publish = {
    param([string]$body, [string[]]$assetDigests)
    $assets = for ($i = 0; $i -lt 3; $i++) {
      [ordered]@{ name = $files[$i]; digest = "sha256:$($assetDigests[$i])"; browser_download_url = "https://example.invalid/download/$($files[$i])" }
    }
    $release = [ordered]@{ draft = $false; prerelease = $Version.Contains("-"); tag_name = "v$Version"; body = $body; assets = @($assets) }
    Set-Content -LiteralPath (Join-Path $feed "release.json") -Value (ConvertTo-Json -Depth 5 $release)
  }
  $record = "<!-- orrery-server-win-x64-run: 4242 sha256:$($digests[0]) sha256:$($digests[1]) sha256:$($digests[2]) -->"
  & $publish "Release notes.`n`n$record" $digests
  $run = Invoke-Setup "fail-health" (Join-Path $base "feed-a") "" -more @("-Feed", $feed)
  Assert-Step $run "stage" "changed" "staged from the signed bundle"
  Assert-Step $run "cleanup" "ok"
  Assert ($null -eq (Get-Task)) "a task was left behind"

  Case "a release whose Windows bundle is not recorded yet is not fetched"
  & $publish "Release notes, the Windows bundle still being attached." $digests
  $run = Invoke-Setup "trust" (Join-Path $base "feed-b") "" -more @("-Feed", $feed)
  Assert ($run.code -eq 1) "exit $($run.code), not 1"
  Assert-Step $run "stage" "failed" "no complete Windows server bundle yet"
  Assert-Step $run "cleanup" "ok"
  Assert ($null -eq (Get-Task)) "a task was left behind"

  Case "an asset that is not the recorded file is refused before it is used"
  & $publish "Release notes.`n`n$record" @(("0" * 64), $digests[1], $digests[2])
  $run = Invoke-Setup "trust" (Join-Path $base "feed-c") "" -more @("-Feed", $feed)
  Assert ($run.code -eq 1) "exit $($run.code), not 1"
  Assert-Step $run "stage" "failed" "missing or not the recorded one"
  Assert-Step $run "cleanup" "ok"
  Assert (-not (Test-Path (Join-Path $base "feed-c\releases\v$Version"))) "an unrecorded release was published"

  Case "a signature from no pinned signer is refused by the real pinned cosign, and the first install is put back"
  $run = Invoke-Setup "real"
  Assert ($run.code -eq 1) "exit $($run.code), not 1"
  Assert-Step $run "stage" "failed" "Bundle signature refused"
  Assert-Step $run "cleanup" "ok"
  Assert (Test-Path (Join-Path $root "tools\cosign-v3.1.4-windows-amd64.exe")) "the pinned cosign was not fetched"
  Assert (-not (Test-Path (Join-Path $root "current.txt"))) "current.txt was left behind"
  Assert (-not (Test-Path (Join-Path $root "releases\v$Version"))) "an unverified release was published"
  Assert (-not (Get-ChildItem -Force $root -Filter ".setup-stage-*")) "staging scratch was left behind"
  Assert ($null -eq (Get-Task)) "a task was left behind"

  Case "inspect changes nothing and names the account, the directory and a first install"
  $run = Invoke-Setup "trust" -more @("-Inspect")
  Assert ($run.code -eq 0) "exit $($run.code)"
  Assert ($run.inspected.root -eq $root -and $null -eq $run.inspected.current) "inspected $(ConvertTo-Json -Compress $run.inspected)"
  Assert ($run.inspected.account -eq [Security.Principal.WindowsIdentity]::GetCurrent().Name) "account $($run.inspected.account)"

  Case "a daemon that never turns healthy: the task, the selection and the files are put back, the verified release stays"
  $run = Invoke-Setup "fail-health"
  Assert ($run.code -eq 1) "exit $($run.code), not 1"
  Assert-Step $run "stage" "changed"
  Assert-Step $run "task" "changed"
  Assert-Step $run "start" "failed" "unhealthy"
  Assert-Step $run "cleanup" "ok"
  Assert ($null -eq (Get-Task)) "the task was left behind"
  Assert (-not (Test-Path (Join-Path $root "current.txt"))) "current.txt was left behind"
  Assert (-not (Test-Path (Join-Path $root "deployment.json"))) "deployment.json was left behind"
  Assert (Test-Path (Join-Path $root "releases\v$Version\runtime\node.exe")) "the verified release was removed"
  Assert ((Get-Daemons $root).Count -eq 0) "the daemon is still running"

  Case "a run cut off before its task: the next run puts back what it did, then finishes the setup"
  $run = Invoke-Setup "exit-at-task"
  Assert ($run.code -eq 9) "exit $($run.code), not 9"
  Assert (Test-Path (Join-Path $root ".setup-journal.json")) "no journal was left for the next run"
  $run = Invoke-Setup "trust"
  Assert ($run.code -eq 0) "exit $($run.code)"
  Assert-Step $run "recover" "repaired"
  Assert-Step $run "existing" "ok" "staged and verified"
  Assert-Step $run "stage" "ok"
  Assert-Step $run "select" "changed"
  Assert-Step $run "task" "changed" "at boot"
  Assert-Step $run "start" "changed" "healthy"
  Assert ($null -eq (Get-Step $run "boot")) "the task does not start at boot"
  Assert ($run.done.version -eq $Version -and $run.done.root -eq $root) "done $(ConvertTo-Json -Compress $run.done)"
  Assert ($run.done.start -eq "boot") "a first install as this runner account says start $($run.done.start), not boot"
  Assert (-not (Test-Path (Join-Path $root ".setup-journal.json"))) "the journal was not retired"
  $task = Get-Task
  Assert ($task.Principal.LogonType -eq "S4U") "the task logs on as $($task.Principal.LogonType)"
  Assert ([string]$task.State -eq "Running") "the task is $($task.State)"
  $said = & (Join-Path $root "orrery.cmd") --version
  Assert ($LASTEXITCODE -eq 0 -and "$said".Trim() -eq $Version) "orrery.cmd --version says $said"

  Case "a second run verifies and changes nothing"
  $run = Invoke-Setup "trust"
  Assert ($run.code -eq 0) "exit $($run.code)"
  foreach ($name in @("files", "existing", "stage", "select", "task", "start")) { Assert-Step $run $name "ok" }

  Case "a stopped daemon is started again"
  Stop-Daemon
  $run = Invoke-Setup "trust"
  Assert ($run.code -eq 0) "exit $($run.code)"
  Assert-Step $run "start" "repaired" "healthy"

  Case "stopping the task by hand ends the daemon, and starting it again at once brings up a new one"
  $daemon = @(Get-Daemons $root)
  Assert ($daemon.Count -eq 1) "$($daemon.Count) daemons run"
  Stop-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server"
  Start-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server"
  $null = Wait-Process -Id $daemon[0].ProcessId -Timeout 30 -ErrorAction SilentlyContinue
  Assert (-not (Get-Process -Id $daemon[0].ProcessId -ErrorAction SilentlyContinue)) "the daemon outlived its task"
  $run = Invoke-Setup "trust"
  Assert ($run.code -eq 0) "exit $($run.code)"
  Assert-Step $run "start" "ok" "healthy"
  Assert (@(Get-Daemons $root).Count -eq 1) "$(@(Get-Daemons $root).Count) daemons run"
  Stop-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server"
  $deadline = [DateTime]::UtcNow.AddSeconds(30)
  while (@(Get-Daemons $root).Count -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 500 }
  Assert (@(Get-Daemons $root).Count -eq 0) "the daemon outlived its task"
  # Stopped again while the new daemon still waits for the port: it must end, not serve once the port is free.
  $held = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 6722)
  $held.ExclusiveAddressUse = $true
  $held.Start()
  try {
    Start-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server"
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while (-not @(Get-Daemons $root).Count -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 200 }
    Assert (@(Get-Daemons $root).Count -eq 1) "no daemon waits for the port"
    Start-Sleep -Seconds 5
    Assert (@(Get-Daemons $root).Count -eq 1) "the daemon did not wait for the port"
    Stop-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server"
  } finally {
    $held.Stop()
  }
  $deadline = [DateTime]::UtcNow.AddSeconds(5)
  while (@(Get-Daemons $root).Count -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 200 }
  Assert (@(Get-Daemons $root).Count -eq 0) "the daemon stopped while it waited still runs"
  Start-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server"
  $run = Invoke-Setup "trust"
  Assert ($run.code -eq 0) "exit $($run.code)"
  Assert-Step $run "start" "ok" "healthy"

  Case "a daemon that crashes is started again, and one that keeps crashing is not started without end"
  $crashed = @(Get-Daemons $root)[0].ProcessId
  Stop-Process -Id $crashed -Force
  $deadline = [DateTime]::UtcNow.AddSeconds(60)
  while (-not @(Get-Daemons $root | Where-Object { $_.ProcessId -ne $crashed }).Count -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 500 }
  Assert ([string](Get-Task).State -eq "Running") "the task ended with the daemon that crashed"
  $run = Invoke-Setup "trust"
  Assert ($run.code -eq 0) "exit $($run.code)"
  Assert-Step $run "start" "ok" "healthy"
  # Counted by the hour of the clock, so a run across a new hour sees up to twice as many starts.
  $crashes = 1
  $deadline = [DateTime]::UtcNow.AddSeconds(240)
  while ([string](Get-Task).State -eq "Running" -and [DateTime]::UtcNow -lt $deadline) {
    foreach ($daemon in @(Get-Daemons $root)) { Stop-Process -Id $daemon.ProcessId -Force -ErrorAction SilentlyContinue; $crashes++ }
    Start-Sleep -Seconds 1
  }
  Assert ([string](Get-Task).State -ne "Running") "still started again after $crashes crashes"
  Assert ($crashes -ge 6 -and $crashes -le 12) "given up after $crashes crashes"
  $run = Invoke-Setup "trust"
  Assert ($run.code -eq 0) "exit $($run.code)"
  Assert-Step $run "start" "repaired" "healthy"

  Case "a failed repair registers the managed task back as it was, still this setup's, still running"
  $xml = [string](Export-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server")
  # Same owner, identity and trigger, another action (cmd.exe by name, not by its full path):
  # a repair registers it again.
  $drifted = $xml -replace '<Command>[^<]*</Command>', '<Command>cmd.exe</Command>'
  Assert ($drifted -ne $xml) "the task has no command to change"
  $null = Register-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server" -Xml $drifted -Force
  $run = Invoke-Setup "fail-health"
  Assert ($run.code -eq 1) "exit $($run.code), not 1"
  Assert-Step $run "task" "changed"
  Assert-Step $run "cleanup" "ok"
  $restored = Get-Task
  Assert ($restored.Actions[0].Execute -eq "cmd.exe") "the task was not put back as it was: $($restored.Actions[0].Execute)"
  Assert ([string]$restored.Description -like "orrery-server-setup:*") "the restored task lost its owner: $($restored.Description)"
  Assert ([string]$restored.State -eq "Running") "the restored task is $($restored.State)"
  $run = Invoke-Setup "trust" -more @("-Inspect")
  Assert ($run.code -eq 0) "inspect after the rollback exits $($run.code)"
  $run = Invoke-Setup "trust"
  Assert ($run.code -eq 0) "exit $($run.code)"
  Assert-Step $run "task" "changed"
  Assert ((Get-Step $run "start").detail -match "healthy") "the repaired task's daemon is not healthy"
  Assert ((Get-Task).Actions[0].Execute -ne "cmd.exe") "the repair did not register the task again"

  Case "an account that may not register a boot task gets a logon task, told so, and a later elevated run moves it to boot"
  Stop-Daemon
  $xml = [string](Export-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server")
  $null = Register-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server" -Force `
    -Xml ($xml -replace '<Command>[^<]*</Command>', '<Command>cmd.exe</Command>')
  $run = Invoke-Setup "no-boot"
  Assert ($run.code -eq 0) "exit $($run.code)"
  Assert-Step $run "task" "changed"
  Assert-Step $run "boot" "warning" "elevated session to start it at boot"
  Assert ($run.done.start -eq "logon") "the done line says start $($run.done.start), not logon"
  $task = Get-Task
  Assert (@($task.Triggers)[0].CimClass.CimClassName -eq "MSFT_TaskLogonTrigger") "the fallback task starts on $(@($task.Triggers)[0].CimClass.CimClassName)"
  Assert ([string]$task.Principal.LogonType -eq "Interactive") "the fallback task logs on as $($task.Principal.LogonType)"
  $run = Invoke-Setup "no-boot"
  Assert ($run.code -eq 0) "exit $($run.code)"
  Assert-Step $run "task" "ok"
  Assert-Step $run "boot" "warning"
  Assert ($run.done.start -eq "logon") "a second run says start $($run.done.start), not logon"
  $run = Invoke-Setup "trust"
  Assert ($run.code -eq 0) "exit $($run.code)"
  Assert-Step $run "task" "changed" "now started at boot"
  Assert ($null -eq (Get-Step $run "boot")) "the run that registered the boot task still warns"
  Assert ($run.done.start -eq "boot") "the elevated run says start $($run.done.start), not boot"
  $task = Get-Task
  Assert (@($task.Triggers)[0].CimClass.CimClassName -eq "MSFT_TaskBootTrigger") "the moved task starts on $(@($task.Triggers)[0].CimClass.CimClassName)"
  Assert ([string]$task.Principal.LogonType -eq "S4U") "the moved task logs on as $($task.Principal.LogonType)"
  Assert ((Get-Step $run "start").detail -match "healthy") "the moved task's daemon is not healthy"

  Case "a managed task whose privilege changed is refused, not reused, with the same action and description"
  $xml = [string](Export-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server")
  $task = Get-Task
  $task.Principal.RunLevel = "Highest"
  $null = Register-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server" -InputObject $task -Force
  try {
    Assert ([string](Get-Task).Principal.RunLevel -eq "Highest") "the test could not raise the task's privilege"
    $run = Invoke-Setup "trust"
    Assert ($run.code -eq 2) "exit $($run.code), not 2"
    Assert-Step $run "existing" "refused" "Highest privileges"
    Assert ([string](Get-Task).Principal.RunLevel -eq "Highest") "the refused task was changed"
  } finally {
    $null = Register-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server" -Xml $xml -Force
  }

  Case "a setup directory reached through a junction, or on a volume that is not a fixed local disk, is refused before anything there or its task is touched"
  $snapshot = {
    $files = Get-ChildItem -LiteralPath $root -Force -File | Sort-Object Name | ForEach-Object { "$($_.Name)=$((Get-FileHash -Algorithm SHA256 $_.FullName).Hash)" }
    ($files -join ";") + "|" + [string](Export-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server")
  }
  $before = & $snapshot
  # The directory itself a junction to the managed one, marker and all; and a junction above it.
  $linked = Join-Path $base "linked-root"
  $null = New-Item -ItemType Junction -Path $linked -Target $root
  $above = Join-Path $base "linked-parent"
  $null = New-Item -ItemType Junction -Path $above -Target $base
  try {
    foreach ($at in @($linked, (Join-Path $above "orrery-server"))) {
      foreach ($more in @(@(), @("-Inspect"))) {
        $run = Invoke-Setup "trust" $at -more $more
        Assert ($run.code -eq 2) "$at exits $($run.code), not 2"
        Assert-Step $run "inventory" "refused" "link or junction"
        Assert (@($run.steps | Where-Object { $_.step -in @("fence", "recover", "journal", "cleanup") }).Count -eq 0) "$at got past the inventory"
      }
    }
    # A drive letter whose volume Windows reports as a network share, or cannot classify.
    foreach ($kind in @("Network", "Unknown")) {
      foreach ($more in @(@(), @("-Inspect"))) {
        $run = Invoke-Setup "drive-$kind" -more $more
        Assert ($run.code -eq 2) "a $kind drive exits $($run.code), not 2"
        Assert-Step $run "inventory" "refused" "on a $kind drive"
        Assert (@($run.steps | Where-Object { $_.step -in @("fence", "recover", "journal", "cleanup") }).Count -eq 0) "a $kind drive got past the inventory"
      }
    }
    Assert ((& $snapshot) -ceq $before) "the managed directory or its task changed"
    Assert ([string](Get-Task).State -eq "Running") "the daemon was stopped"
  } finally {
    cmd /c rmdir "$linked"
    cmd /c rmdir "$above"
  }
  Assert (Test-Path (Join-Path $root "current.txt")) "removing the junctions removed what they led to"

  Case "a setup confirmed as a first install refuses a repair, and changes nothing"
  $run = Invoke-Setup "trust" -more @("-ExpectCurrent", "none")
  Assert ($run.code -eq 2) "exit $($run.code), not 2"
  Assert (@($run.steps | Where-Object { $_.result -eq "refused" }).Count -eq 1) "nothing was refused"
  Assert ($null -eq (Get-Step $run "cleanup")) "a refusal before any change still cleaned up"
  Assert ([string](Get-Task).State -eq "Running") "the daemon was stopped"

  Case "a release changed since it was staged is refused, never started"
  $inside = Join-Path $root "releases\v$Version\orrery-server.json"
  $original = [IO.File]::ReadAllText($inside)
  [IO.File]::AppendAllText($inside, " ")
  $run = Invoke-Setup "trust"
  Assert ($run.code -eq 2) "exit $($run.code), not 2"
  Assert-Step $run "existing" "refused" "changed since this setup staged"
  [IO.File]::WriteAllText($inside, $original)

  Case "a scheduled task for Orrery this setup did not make is refused"
  $action = New-ScheduledTaskAction -Execute "cmd.exe" -Argument "/c exit 0"
  $null = Register-ScheduledTask -TaskName "orrery-by-hand" -Action $action -Force
  try {
    $run = Invoke-Setup "trust"
    Assert ($run.code -eq 2) "exit $($run.code), not 2"
    Assert-Step $run "inventory" "refused" "orrery-by-hand"
  } finally {
    Unregister-ScheduledTask -TaskName "orrery-by-hand" -Confirm:$false
  }

  Case "with everything back, the setup verifies again"
  $run = Invoke-Setup "trust"
  Assert ($run.code -eq 0) "exit $($run.code)"
  Assert-Step $run "existing" "ok" "selected and verified"
  Write-Host "`nall $case cases passed"
} catch {
  Write-LeftBehind $root
  throw
} finally {
  Stop-Daemon
  Unregister-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server" -Confirm:$false -ErrorAction SilentlyContinue
}
