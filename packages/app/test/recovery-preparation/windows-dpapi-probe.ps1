# Synthetic CurrentUser DPAPI only; no Electron/key-store/account or permission changes.
param(
  [ValidateSet('run', 'protect', 'restart', 'tamper', 'entropy', 'park')]
  [string]$Mode = 'run',
  [string]$Directory
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Security.Cryptography.ProtectedData
$orreryPlaintext = [byte[]](0..31 | ForEach-Object { [byte]($_ + 17) })
$orreryEntropy = [Text.Encoding]::UTF8.GetBytes('Orrery-synthetic-DPAPI-probe-v1')
$orreryScope = [Security.Cryptography.DataProtectionScope]::CurrentUser
if ($Mode -ne 'run') {
  if ([IO.Path]::GetFileName($Directory) -notlike 'orrery-dpapi-*' -or
      [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($Directory)) -ne [IO.Path]::GetTempPath().TrimEnd('\')) {
    throw 'Disposable probe directory required'
  }
  $orreryWrapperPath = Join-Path $Directory 'wrapper.bin'
  if ($Mode -in @('protect', 'park')) {
    $orreryWrapped = [Security.Cryptography.ProtectedData]::Protect($orreryPlaintext, $orreryEntropy, $orreryScope)
    if ($orreryWrapped.Length -le $orreryPlaintext.Length) { throw 'Protection failed' }
    [IO.File]::WriteAllBytes($orreryWrapperPath, $orreryWrapped)
    if ($Mode -eq 'park') {
      [IO.File]::WriteAllText((Join-Path $Directory 'ready'), 'synthetic-ready')
      Start-Sleep -Seconds 15
    }
  } else {
    $orreryWrapped = [IO.File]::ReadAllBytes($orreryWrapperPath)
    if ($Mode -eq 'tamper') { $orreryWrapped[[Math]::Floor($orreryWrapped.Length / 2)] = $orreryWrapped[[Math]::Floor($orreryWrapped.Length / 2)] -bxor 1 }
    if ($Mode -eq 'entropy') { $orreryEntropy = [Text.Encoding]::UTF8.GetBytes('Orrery-wrong-synthetic-entropy') }
    $orreryRefused = $false
    try { $orreryRecovered = [Security.Cryptography.ProtectedData]::Unprotect($orreryWrapped, $orreryEntropy, $orreryScope) }
    catch [Security.Cryptography.CryptographicException] { $orreryRefused = $true }
    if ($Mode -eq 'restart') {
      if ($orreryRefused -or ![Linq.Enumerable]::SequenceEqual[byte]($orreryPlaintext, $orreryRecovered)) { throw 'Restart recovery failed' }
    } elseif (!$orreryRefused) { throw 'Invalid wrapper was accepted' }
  }
  exit 0
}
$orreryTemporary = [IO.Path]::GetTempPath()
$orreryOwned = Join-Path $orreryTemporary ('orrery-dpapi-' + [Guid]::NewGuid().ToString('N'))
[IO.Directory]::CreateDirectory($orreryOwned) | Out-Null
$orreryChildren = [Collections.Generic.List[Diagnostics.Process]]::new()
function Start-OrreryProbeChild([string]$ChildMode) {
  $orreryInfo = [Diagnostics.ProcessStartInfo]::new((Get-Process -Id $PID).Path)
  $orreryInfo.UseShellExecute = $false
  $orreryInfo.CreateNoWindow = $true
  $orreryInfo.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
  foreach ($orreryArgument in @('-NoProfile', '-NonInteractive', '-File', $PSCommandPath, '-Mode', $ChildMode, '-Directory', $orreryOwned)) {
    $orreryInfo.ArgumentList.Add($orreryArgument)
  }
  $orreryInfo.RedirectStandardOutput = $true
  $orreryInfo.RedirectStandardError = $true
  $orreryChild = [Diagnostics.Process]::Start($orreryInfo)
  $orreryChildren.Add($orreryChild)
  return $orreryChild
}
function Complete-OrreryProbeChild([string]$ChildMode) {
  $orreryChild = Start-OrreryProbeChild $ChildMode
  if (!$orreryChild.WaitForExit(10000)) { $orreryChild.Kill($true); throw 'Synthetic child deadline exceeded' }
  if ($orreryChild.ExitCode -ne 0) { throw "Synthetic $ChildMode child failed" }
}
try {
  Complete-OrreryProbeChild 'protect'
  Complete-OrreryProbeChild 'restart'
  Complete-OrreryProbeChild 'restart'
  Complete-OrreryProbeChild 'tamper'
  Complete-OrreryProbeChild 'entropy'
  $orreryParked = Start-OrreryProbeChild 'park'
  $orreryDeadline = [DateTime]::UtcNow.AddSeconds(10)
  while (!(Test-Path -LiteralPath (Join-Path $orreryOwned 'ready'))) {
    if ([DateTime]::UtcNow -ge $orreryDeadline -or $orreryParked.HasExited) { throw 'Synthetic commit barrier failed' }
    Start-Sleep -Milliseconds 20
  }
  $orreryParked.Kill($true)
  if (!$orreryParked.WaitForExit(5000)) { throw 'Synthetic writer cessation unconfirmed' }
  Complete-OrreryProbeChild 'restart'
  [ordered]@{
    platform = 'win32'; osVersion = [Environment]::OSVersion.Version.ToString(); backend = 'System.Security.Cryptography.ProtectedData / CurrentUser DPAPI';
    syntheticBytes = 32; separateProcessRestart = $true; secondRestart = $true;
    tamperRefused = $true; wrongEntropyRefused = $true; supervisedWriterTerminated = $true; committedWrapperSurvivesProcessTermination = $true;
    differentUserRefusal = 'not run'; ElectronAsyncSafeStorage = 'not run'; diagnosticsRecovery = 'not exercised';
    method = 'Bounded hidden PowerShell children, synthetic bytes/entropy, disposable temp wrapper. No account identity, plaintext, ciphertext, paths, boot identity or errors retained. No power-loss, native diagnostics storage, inherited DACL or two-account proof.'
  } | ConvertTo-Json -Depth 3 -Compress
} finally {
  foreach ($orreryChild in $orreryChildren) {
    if (!$orreryChild.HasExited) { $orreryChild.Kill($true); $orreryChild.WaitForExit(5000) | Out-Null }
    $orreryChild.Dispose()
  }
  $orreryResolved = [IO.Path]::GetFullPath($orreryOwned)
  if ([IO.Path]::GetDirectoryName($orreryResolved) -ne $orreryTemporary.TrimEnd('\') -or [IO.Path]::GetFileName($orreryResolved) -notlike 'orrery-dpapi-*') { throw 'Cleanup target refused' }
  Remove-Item -LiteralPath $orreryResolved -Recurse -Force
}
