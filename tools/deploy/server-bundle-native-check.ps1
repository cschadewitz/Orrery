<#
Run server-bundle-native-check.mjs on an unpacked Windows server bundle as a standard user, the way
a host's scheduled task runs the daemon (limited privileges). An elevated CI account will not do:
Windows gives the files it creates to the Administrators group, and the daemon rightly refuses
those as not private to its user.

  pwsh server-bundle-native-check.ps1 -Bundle DIR [-NoHooks]

-NoHooks is for a release line from before command hooks ran on Windows (#2073).

Needs an elevated session (GitHub's Windows runners are one) to make the temporary account, which is
removed afterwards with the copy of the bundle it worked on. DIR itself is not touched.
#>
param([Parameter(Mandatory)][string]$Bundle, [switch]$NoHooks)
$ErrorActionPreference = "Stop"
$name = "orrery_native"
$work = Join-Path $env:SystemDrive ("orrery-native-" + [guid]::NewGuid().ToString("n").Substring(0, 8))
$bytes = [byte[]]::new(24)
[Security.Cryptography.RandomNumberGenerator]::Fill($bytes)
$secret = ConvertTo-SecureString ("Aa1!" + [Convert]::ToBase64String($bytes)) -AsPlainText -Force
New-LocalUser -Name $name -Password $secret -PasswordNeverExpires -UserMayNotChangePassword | Out-Null
try {
  # Users only: never Administrators.
  if (Get-LocalGroupMember -Group Administrators | Where-Object { $_.Name -like "*\$name" }) { throw "the check's user is an administrator" }
  # Only this account, Administrators and SYSTEM: a folder under C:\ is otherwise writable by every user.
  New-Item -ItemType Directory -Path $work | Out-Null
  icacls $work /inheritance:r /grant "${name}:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-18:(OI)(CI)F" | Out-Null
  if ($LASTEXITCODE -ne 0) { throw "icacls failed" }
  $copy = Join-Path $work "bundle"
  $profileDir = Join-Path $work "profile"
  Copy-Item -LiteralPath $Bundle -Destination $copy -Recurse
  New-Item -ItemType Directory -Path $profileDir | Out-Null
  $script = Join-Path $work "check.mjs"
  Copy-Item -LiteralPath (Join-Path $PSScriptRoot "server-bundle-native-check.mjs") -Destination $script
  $arguments = @($script, $copy)
  if ($NoHooks) { $arguments += "--no-hooks" }
  $out = Join-Path $work "out.txt"
  $err = Join-Path $work "err.txt"
  # The process inherits this session's environment, whose folders belong to the elevated account.
  $names = @("TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA")
  $before = @{}
  foreach ($key in $names) {
    $before[$key] = [Environment]::GetEnvironmentVariable($key)
    [Environment]::SetEnvironmentVariable($key, $profileDir)
  }
  try {
    $process = Start-Process -FilePath (Join-Path $copy "runtime\node.exe") -ArgumentList $arguments `
      -Credential ([pscredential]::new($name, $secret)) -LoadUserProfile -WorkingDirectory $work -NoNewWindow -Wait -PassThru `
      -RedirectStandardOutput $out -RedirectStandardError $err
  } finally {
    foreach ($key in $names) { [Environment]::SetEnvironmentVariable($key, $before[$key]) }
  }
  Get-Content $out
  Get-Content $err
  if ($process.ExitCode -ne 0) { throw "the bundle's daemon does not use its native files (exit $($process.ExitCode))" }
} finally {
  Remove-LocalUser -Name $name -ErrorAction SilentlyContinue
  Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
