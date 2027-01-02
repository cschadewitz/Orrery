<#
The Windows server update (#2412) on a real Windows machine, between two real bundles:

  powershell -NoProfile -ExecutionPolicy Bypass -File update.ps1 -Bundle DIR -Version X.Y.Z `
    -FromBundle DIR -FromVersion A.B.C -FromScript orrery-server-setup.ps1

The server is first set up at A.B.C by -FromScript, the setup of a release that knew no updates,
then updated to X.Y.Z by this checkout's. As run.ps1: each case runs through wrapper.ps1, uses the
real scheduled task \Orrery\orrery-server, and throws when it fails, so only on a throwaway machine.
#>
param(
  [Parameter(Mandatory = $true)][string]$Bundle,
  [Parameter(Mandatory = $true)][string]$Version,
  [Parameter(Mandatory = $true)][string]$FromBundle,
  [Parameter(Mandatory = $true)][string]$FromVersion,
  [Parameter(Mandatory = $true)][string]$FromScript
)
$ErrorActionPreference = "Stop"
$wrapper = Join-Path $PSScriptRoot "wrapper.ps1"
. (Join-Path $PSScriptRoot "left-behind.ps1")
. (Join-Path $PSScriptRoot "crash.ps1")
$base = Join-Path ([IO.Path]::GetTempPath()) ("orrery-update-test-" + [guid]::NewGuid().ToString("n").Substring(0, 8))
$root = Join-Path $base "orrery-server"
# Not the default: an update keeps the port the server was set up with.
$port = 6733
$activation = Join-Path $root "activation.json"
$journal = Join-Path $root ".setup-journal.json"

# The PR's bundles are unsigned: a signature file that no signer made stands in for one.
$carried = Join-Path $base "carried"
$null = New-Item -ItemType Directory -Force $carried
foreach ($pair in @(@($Bundle, $Version), @($FromBundle, $FromVersion))) {
  $stem = "orrery-server-$($pair[1])-win-x64"
  Copy-Item (Join-Path $pair[0] "$stem.zip"), (Join-Path $pair[0] "$stem.manifest.json") $carried
  Set-Content -LiteralPath (Join-Path $carried "$stem.manifest.json.sigstore.json") -Value '{"mediaType":"application/vnd.dev.sigstore.bundle.v0.3+json"}'
}

function Invoke-Setup([string]$mode, [string]$version, [string[]]$more = @()) {
  if ($more -notcontains "-Update") { $more += @("-Port", "$port") }
  $previous = $ErrorActionPreference
  $ErrorActionPreference = "Continue"
  try {
    $lines = @(& powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $wrapper -Mode $mode `
        -Version $version -Root $root -Bundle $carried @more)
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

function Update-Server([string]$mode = "trust", [string]$to = $Version, [string]$expect = $FromVersion) {
  return Invoke-Setup $mode $to @("-Update", "-ExpectCurrent", $expect)
}

function Assert([bool]$condition, [string]$message) { if (-not $condition) { throw "FAILED: $message" } }

function Assert-Step($run, [string]$name, [string]$result, [string]$detail = "") {
  $step = @($run.steps | Where-Object { $_.step -eq $name }) | Select-Object -Last 1
  Assert ($null -ne $step) "no $name step"
  Assert ($step.result -eq $result) "$name is $($step.result), not $result ($($step.detail))"
  if ($detail) { Assert ($step.detail -match $detail) "$name says '$($step.detail)', not /$detail/" }
}

function Get-Daemons {
  $releases = (Join-Path $root "releases") + "\"
  @(Get-CimInstance Win32_Process -Filter "Name='node.exe'" | Where-Object {
      $_.ExecutablePath -and $_.ExecutablePath.StartsWith($releases, [StringComparison]::OrdinalIgnoreCase)
    })
}

function Invoke-Rpc([string]$method, $params, [int]$milliseconds = 10000) {
  $token = [IO.File]::ReadAllText((Join-Path $root "auth\local-client.token")).Trim()
  $body = ConvertTo-Json -Compress -Depth 6 @{ kind = "request"; id = 1; method = $method; params = $params }
  $request = [Net.WebRequest]::Create("http://127.0.0.1:$port/rpc")
  $request.Method = "POST"; $request.Proxy = $null; $request.Timeout = $milliseconds; $request.ContentType = "application/json"
  $request.Headers["authorization"] = "Bearer $token"
  $bytes = [Text.Encoding]::UTF8.GetBytes($body)
  $stream = $request.GetRequestStream()
  try { $stream.Write($bytes, 0, $bytes.Length) } finally { $stream.Dispose() }
  $response = $request.GetResponse()
  try { return (ConvertFrom-Json (New-Object IO.StreamReader($response.GetResponseStream())).ReadToEnd()) } finally { $response.Dispose() }
}

function Get-Hello {
  $contract = Get-Content (Join-Path $PSScriptRoot "..\..\..\..\release-compatibility.json") -Raw | ConvertFrom-Json
  $reply = Invoke-Rpc "hello" @{ client = "update-test"; protocol = $contract.protocol }
  Assert ($reply.ok) "hello was refused: $(ConvertTo-Json -Compress $reply)"
  return $reply.result
}

function Assert-Serving([string]$expected) {
  # The server runs exactly this release, open for work, with nothing of an update left behind.
  Assert ([IO.File]::ReadAllText((Join-Path $root "current.txt")).Trim() -eq "v$expected") "current.txt does not name v$expected"
  $hello = Get-Hello
  Assert ($hello.orreryVersion -eq $expected) "hello reports $($hello.orreryVersion), not $expected"
  Assert (-not (Test-Path $activation)) "activation.json was left behind"
  Assert (-not (Test-Path $journal)) "the journal was left behind"
  Assert (-not (Get-ChildItem -Force $root -Filter ".setup-stage-*")) "staging scratch was left behind"
  $listed = Invoke-Rpc "runs.list" @{}
  Assert ($listed.ok) "the daemon takes no work: $(ConvertTo-Json -Compress $listed)"
  $said = & (Join-Path $root "orrery.cmd") --version
  Assert ($LASTEXITCODE -eq 0 -and "$said".Trim() -eq $expected) "orrery.cmd --version says $said"
  return $hello
}

function Get-Launchers {
  return (@("orrery.cmd", "orrery-acp.cmd", "orrery-daemon.cmd") | ForEach-Object { (Get-FileHash -Algorithm SHA256 (Join-Path $root $_)).Hash }) -join ","
}

$case = 0
function Case([string]$title) { $script:case++; Write-Host "`n[$script:case] $title" }

$worker = $null
try {
  Case "there is nothing to update before a first install, and nothing is written"
  $run = Invoke-Setup "trust" $Version @("-Update")
  Assert ($run.code -eq 2) "exit $($run.code), not 2"
  Assert-Step $run "fence" "refused" "no Orrery server"
  Assert (-not (Test-Path $root)) "the setup directory was made"

  Case "a server set up at $FromVersion by the setup of a release that knew no updates"
  $run = Invoke-Setup "trust" $FromVersion @("-Script", $FromScript)
  Assert ($run.code -eq 0) "exit $($run.code)"
  $first = Assert-Serving $FromVersion
  $launchers = Get-Launchers

  Case "a plain setup of another version refuses, naming the update"
  $run = Invoke-Setup "trust" $Version
  Assert ($run.code -eq 2) "exit $($run.code), not 2"
  Assert-Step $run "existing" "refused" "update the server"

  Case "an update confirmed against another release is refused before any change"
  $run = Update-Server "trust" $Version "0.0.0"
  Assert ($run.code -eq 2) "exit $($run.code), not 2"
  Assert-Step $run "fence" "refused" "^Server moved: it runs $([regex]::Escape($FromVersion)), not the 0\.0\.0"

  Case "a signature from no pinned signer changes nothing"
  $run = Update-Server "real"
  Assert ($run.code -eq 1) "exit $($run.code), not 1"
  Assert-Step $run "stage" "failed" "Bundle signature refused"
  Assert-Step $run "cleanup" "ok"
  $now = Assert-Serving $FromVersion
  Assert ($now.processId -eq $first.processId) "the daemon was restarted"
  Assert ((Get-Launchers) -eq $launchers) "a launcher changed"
  Assert (-not (Test-Path (Join-Path $root "releases\v$Version"))) "an unverified release was published"

  Case "an archive that is not the signed one changes nothing"
  $zip = Join-Path $carried "orrery-server-$Version-win-x64.zip"
  Copy-Item $zip "$zip.good"
  $file = [IO.File]::Open($zip, "Open", "ReadWrite")
  try { $file.Position = [long]($file.Length / 2); $byte = $file.ReadByte(); $file.Position--; $file.WriteByte($byte -bxor 1) } finally { $file.Dispose() }
  $run = Update-Server
  Move-Item -Force "$zip.good" $zip
  Assert ($run.code -eq 1) "exit $($run.code), not 1"
  Assert-Step $run "stage" "failed" "does not match its signed manifest digest"
  Assert-Step $run "cleanup" "ok"
  Assert ((Assert-Serving $FromVersion).processId -eq $first.processId) "the daemon was restarted"

  Case "an update still testing its release, or cut off there, is no foreign installation: another run waits for it, then clears it"
  $run = Update-Server "exit-in-stage"
  Assert ($run.code -eq 9) "exit $($run.code), not 9"
  $scratch = @(Get-ChildItem -Force $root -Filter ".setup-stage-*")
  Assert ($scratch.Count -eq 1) "$($scratch.Count) staging directories"
  $left = @(Get-CimInstance Win32_Process -Filter "Name='node.exe'" | Where-Object {
      $_.ExecutablePath -and $_.ExecutablePath.StartsWith($scratch[0].FullName, [StringComparison]::OrdinalIgnoreCase)
    })
  Assert ($left.Count -eq 1) "$($left.Count) processes run from the staged release"
  # As while the first update still runs: it holds the locks.
  $held = [IO.File]::Open((Join-Path $root "update.lock"), "OpenOrCreate", "ReadWrite", "None")
  try {
    $run = Update-Server
    Assert ($run.code -eq 2) "exit $($run.code), not 2"
    Assert-Step $run "inventory" "ok"
    Assert-Step $run "fence" "refused" "^Another setup, an update"
    Assert ($null -ne (Get-Process -Id $left[0].ProcessId -ErrorAction SilentlyContinue)) "a refused run ended the other run's process"
  } finally {
    $held.Dispose()
  }
  # Refused at the signature, so it changes nothing after the recovery.
  $run = Update-Server "real"
  Assert ($run.code -eq 1) "exit $($run.code), not 1"
  Assert-Step $run "recover" "repaired" "put back v$([regex]::Escape($FromVersion))"
  Assert-Step $run "stage" "failed" "Bundle signature refused"
  Assert ($null -eq (Get-Process -Id $left[0].ProcessId -ErrorAction SilentlyContinue)) "the cut-off run's process was left running"
  Assert ((Assert-Serving $FromVersion).processId -eq $first.processId) "the daemon was restarted"

  Case "a release that keeps its store in another format is refused, and stays staged"
  $run = Update-Server "other-epoch"
  Assert ($run.code -eq 2) "exit $($run.code), not 2"
  Assert-Step $run "idle" "refused" "could not be undone"
  Assert ((Assert-Serving $FromVersion).processId -eq $first.processId) "the daemon was restarted"

  Case "an Orrery command that is running is left alone, and the update refused"
  $worker = Start-Process -PassThru -WindowStyle Hidden (Join-Path $root "releases\v$FromVersion\runtime\node.exe") -ArgumentList "-e", "setTimeout(()=>{},600000)"
  Start-Sleep -Seconds 1
  $run = Update-Server
  Assert ($run.code -eq 2) "exit $($run.code), not 2"
  Assert-Step $run "idle" "refused" "^Daemon busy: an Orrery command is running here \(process $($worker.Id)\)"
  Assert (-not $worker.HasExited) "the running command was stopped"
  Assert ((Assert-Serving $FromVersion).processId -eq $first.processId) "the daemon was restarted"
  Stop-Process -Id $worker.Id -Force
  $worker = $null

  Case "a new release that never turns healthy: the server is back on $FromVersion, healthy, and says so"
  $run = Update-Server "fail-target"
  Assert ($run.code -eq 1) "exit $($run.code), not 1"
  Assert-Step $run "select" "changed"
  Assert-Step $run "start" "failed" "unhealthy"
  Assert-Step $run "cleanup" "ok"
  $null = Assert-Serving $FromVersion
  Assert ((Get-Launchers) -eq $launchers) "a launcher was not put back"
  Assert (@(Get-Daemons).Count -eq 1) "$(@(Get-Daemons).Count) daemons run"

  Case "an update cut off once admission closed: the next run opens the daemon again, without a restart"
  $before = Get-Hello
  $run = Update-Server "exit-in-closing"
  Assert ($run.code -eq 9) "exit $($run.code), not 9"
  Assert ((Test-Path $journal) -and (Test-Path $activation)) "the update left no trace to recover from"
  Assert (-not (Invoke-Rpc "runs.list" @{}).ok) "the daemon still took work"
  cmd /c "$(Join-Path $root "orrery.cmd") --version >nul 2>nul"
  Assert ($LASTEXITCODE -eq 1) "a command started during the update"
  $run = Invoke-Setup "trust" $FromVersion
  Assert ($run.code -eq 0) "exit $($run.code)"
  Assert-Step $run "recover" "repaired" "put back v$([regex]::Escape($FromVersion))"
  Assert ((Assert-Serving $FromVersion).processId -eq $before.processId) "the daemon was restarted"

  Case "running work is not cancelled: the update is refused and the run goes on"
  $slow = @"
id: slow
name: Slow
version: "1"
start: s
nodes:
  s: { type: start }
  work: { type: agent, name: Work, agent: { role: builder }, prompt: "Take your time.", produces: [{ kind: note, path: note.md }] }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"@
  $agent = (Join-Path $root "releases\v$FromVersion").Replace('\', '/')
  $config = Join-Path $root "orrery.config.yaml"
  $original = [IO.File]::ReadAllText($config)
  [IO.File]::WriteAllText((Join-Path $root "slow.yaml"), $slow)
  [IO.File]::WriteAllText($config, @"
version: 1
workflows: [slow.yaml]
templates: []
agents:
  - id: slow
    command: "$agent/runtime/node.exe"
    args: ["$agent/scripted-agent/main.js"]
    env: { ORRERY_PLAYBOOK_JSON: '{"default":{"delayMs":600000}}' }
    roles: [builder]
"@)
  Stop-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server"
  Get-Daemons | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
  Start-Sleep -Seconds 2
  $run = Invoke-Setup "trust" $FromVersion
  Assert ($run.code -eq 0) "exit $($run.code)"
  $before = Get-Hello
  # The call answers when the run ends: it is left to run.
  try { $said = ConvertTo-Json -Compress -Depth 5 (Invoke-Rpc "runs.start" @{ workflowId = "slow" } 5000) } catch { $said = "" }
  Assert ($said -eq "") "the run ended at once: $said"
  $run = Update-Server
  Assert ($run.code -eq 2) "exit $($run.code), not 2"
  Assert-Step $run "admission" "refused" "^Daemon busy: it is working \("
  Assert-Step $run "cleanup" "ok"
  Assert ((Assert-Serving $FromVersion).processId -eq $before.processId) "the daemon was restarted"
  $runs = ConvertTo-Json -Compress -Depth 8 (Invoke-Rpc "runs.list" @{}).result
  Assert ($runs -match '"status":"running"') "the run did not go on: $runs"
  # The work ends with its daemon; the server is as before it.
  Stop-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server"
  Get-Daemons | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
  Start-Sleep -Seconds 2
  [IO.File]::WriteAllText($config, $original)
  Remove-Item (Join-Path $root "slow.yaml")

  Case "an update cut off once the new release was selected: the next run puts $FromVersion back, then updates"
  $run = Invoke-Setup "trust" $FromVersion
  Assert ($run.code -eq 0) "exit $($run.code)"
  $run = Update-Server "exit-in-switching"
  Assert ($run.code -eq 9) "exit $($run.code), not 9"
  Assert (@(Get-Daemons).Count -eq 0) "a daemon runs"
  $run = Invoke-Setup "trust" $Version @("-Update", "-Inspect")
  Assert ($run.code -eq 0) "inspect exits $($run.code)"
  Assert ($run.inspected.current -eq $FromVersion) "inspect says the server runs $($run.inspected.current)"
  Assert (Test-Path $activation) "inspect recovered the update"
  $run = Update-Server
  Assert ($run.code -eq 0) "exit $($run.code)"
  Assert-Step $run "recover" "repaired" "put back v$([regex]::Escape($FromVersion))"
  Assert-Step $run "stage" "ok" "already staged"
  Assert-Step $run "admission" "ok"
  Assert-Step $run "start" "changed" "healthy"
  Assert-Step $run "open" "changed"
  Assert ($run.done.version -eq $Version -and $run.done.start -eq "boot") "done $(ConvertTo-Json -Compress $run.done)"
  $null = Assert-Serving $Version

  Case "a server set up by the older release has the new launcher once updated: a killed daemon comes back"
  Assert ((Get-Launchers) -ne $launchers) "the update left the older release's launchers"
  Assert-CrashRecovers $root $port
  $null = Assert-Serving $Version

  Case "the updated server verifies as a server set up at $Version, and an update to it, or back, is refused"
  $run = Invoke-Setup "trust" $Version
  Assert ($run.code -eq 0) "exit $($run.code)"
  foreach ($name in @("files", "existing", "stage", "select", "task", "start")) { Assert-Step $run $name "ok" }
  foreach ($to in @($Version, $FromVersion)) {
    $run = Update-Server "trust" $to $Version
    Assert ($run.code -eq 2) "exit $($run.code), not 2"
    Assert-Step $run "existing" "refused" "only moves forward"
  }

  # Each way back in after an update was cut off once it was recorded as done: the app's own retry,
  # still confirmed against the release the update left, and a plain setup of the new release.
  foreach ($retry in @("the same update", "a setup")) {
    Case "an update cut off once it was recorded as done is finished by $retry, never undone"
    # Back to the old release by hand, as no update would: this directory is only the test's.
    Stop-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server"
    Get-Daemons | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
    Start-Sleep -Seconds 2
    [IO.File]::WriteAllText((Join-Path $root "current.txt"), "v$FromVersion`r`n")
    $run = Invoke-Setup "trust" $FromVersion
    Assert ($run.code -eq 0) "exit $($run.code)"
    $run = Update-Server "exit-in-opened"
    Assert ($run.code -eq 9) "exit $($run.code), not 9"
    $before = Get-Hello
    Assert ($before.orreryVersion -eq $Version) "hello reports $($before.orreryVersion)"
    Assert (-not (Invoke-Rpc "runs.list" @{}).ok) "the new release took work before the update opened it"
    if ($retry -eq "a setup") {
      $run = Invoke-Setup "trust" $Version
    } else {
      # Neither another confirmation nor another release may pass for that update.
      foreach ($stale in @(@($Version, "0.0.0"), @("99.0.0", $FromVersion))) {
        $run = Update-Server "trust" $stale[0] $stale[1]
        Assert ($run.code -eq 2) "exit $($run.code), not 2"
        Assert-Step $run "fence" "refused" "^Server moved: it runs $([regex]::Escape($Version))"
        Assert ((Test-Path $journal) -and (Test-Path $activation)) "a refused update settled the pending one"
      }
      $run = Update-Server
    }
    Assert ($run.code -eq 0) "exit $($run.code)"
    Assert-Step $run "recover" "repaired" "finished an interrupted update"
    Assert-Step $run "start" "ok"
    Assert (-not @($run.steps | Where-Object { $_.step -in @("idle", "admission", "open") })) "a second update was started"
    Assert ($run.done.version -eq $Version) "done $(ConvertTo-Json -Compress $run.done)"
    Assert ((Assert-Serving $Version).processId -eq $before.processId) "the daemon was restarted"
  }

  Case "the same update sent once more is told it is done, but never while another update is pending"
  $run = Update-Server
  Assert ($run.code -eq 2) "exit $($run.code), not 2"
  Assert-Step $run "confirmed" "refused" "^Already updated: it runs $([regex]::Escape($Version)), and no update is pending"
  # The next update, from here to another release, holding the locks and then cut off.
  $held = [IO.File]::Open((Join-Path $root "update.lock"), "OpenOrCreate", "ReadWrite", "None")
  try { $run = Update-Server } finally { $held.Dispose() }
  Assert ($run.code -eq 2) "exit $($run.code), not 2"
  Assert-Step $run "fence" "refused" "^Another setup, an update"
  $by = (Get-Content -Raw (Join-Path $root ".orrery-setup.json") | ConvertFrom-Json).by
  $next = @{ by = $by; operation = "update"; version = "99.0.0"; root = $root; phase = "closing"; token = "t"; before = @{ current = "v$Version`r`n" } }
  [IO.File]::WriteAllText($journal, (ConvertTo-Json -Compress -Depth 4 $next))
  $run = Update-Server
  Assert ($run.code -eq 2) "exit $($run.code), not 2"
  Assert-Step $run "fence" "refused" "^Server moved: it runs $([regex]::Escape($Version))"
  Assert (Test-Path $journal) "a refused update settled the pending one"
  Remove-Item $journal
  Assert ((Assert-Serving $Version).processId -eq $before.processId) "the daemon was restarted"

  Write-Host "`nall $case cases passed"
} catch {
  Write-LeftBehind $root
  throw
} finally {
  if ($worker) { Stop-Process -Id $worker.Id -Force -ErrorAction SilentlyContinue }
  Stop-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server" -ErrorAction SilentlyContinue
  Get-Daemons | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
  Unregister-ScheduledTask -TaskPath "\Orrery\" -TaskName "orrery-server" -Confirm:$false -ErrorAction SilentlyContinue
}
