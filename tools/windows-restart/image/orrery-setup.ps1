# First-logon setup of the Windows 11 restart check image (#1768), run once as Administrator from
# the second CD by autounattend.xml, which build-image.mjs fills with this script and the test
# key. It leaves a Windows 11 PC that:
# - accepts SSH with the test key, as Administrator and as `orrery`, a standard user who installs
#   and runs Orrery (a per-user install, as a person's own);
# - does no Windows Update work in the background (it competes for the disk and restarts the PC
#   on its own schedule);
# - is activated (an unactivated evaluation shuts itself down hourly).
# Everything else, including Fast Startup and hibernation, stays as Windows 11 ships it.
# It logs to C:\orrery-setup.log and powers off when done; build-image.mjs waits for that.
$ErrorActionPreference = 'Stop'
Start-Transcript -Path 'C:\orrery-setup.log' -Force
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
function Report([string]$line) {
  try {
    $port = [System.IO.Ports.SerialPort]::new('COM1', 115200)
    $port.Open(); $port.WriteLine($line); $port.Close()
  } catch { Write-Output "serial: $_" }
}
try {
  # OpenSSH Server is a Feature on Demand on Windows 11, fetched through Windows Update, so it is
  # added before updates are turned off.
  $capability = Get-WindowsCapability -Online -Name 'OpenSSH.Server*' | Select-Object -First 1
  if ($capability.State -ne 'Installed') {
    for ($attempt = 1; $attempt -le 5; $attempt++) {
      try { Add-WindowsCapability -Online -Name $capability.Name | Out-Null; break }
      catch { if ($attempt -eq 5) { throw }; Write-Output "OpenSSH install attempt $attempt failed: $_"; Start-Sleep -Seconds (30 * $attempt) }
    }
  }
  foreach ($name in 'wuauserv', 'UsoSvc') {
    Stop-Service -Name $name -Force -ErrorAction SilentlyContinue
    Set-Service -Name $name -StartupType Disabled -ErrorAction SilentlyContinue
  }
  $au = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU'
  New-Item -Path $au -Force | Out-Null
  Set-ItemProperty -Path $au -Name NoAutoUpdate -Value 1 -Type DWord
  Set-ItemProperty -Path $au -Name NoAutoRebootWithLoggedOnUsers -Value 1 -Type DWord

  # The standard user that installs and runs Orrery.
  $bytes = [byte[]]::new(24); [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
  $secret = ConvertTo-SecureString ('Aa1!' + [Convert]::ToBase64String($bytes)) -AsPlainText -Force
  New-LocalUser -Name 'orrery' -Password $secret -PasswordNeverExpires -UserMayNotChangePassword | Out-Null
  Add-LocalGroupMember -Group 'Users' -Member 'orrery'
  $credential = [pscredential]::new('orrery', $secret)
  Start-Process -FilePath 'cmd.exe' -ArgumentList '/c', 'exit' -Credential $credential -LoadUserProfile -WorkingDirectory 'C:\' -Wait -WindowStyle Hidden
  $profilePath = (Get-CimInstance Win32_UserProfile | Where-Object { $_.SID -eq (Get-LocalUser orrery).SID.Value }).LocalPath
  if (-not $profilePath) { throw 'the profile of orrery was not created' }

  Set-Service -Name sshd -StartupType Automatic
  Start-Service sshd
  Stop-Service sshd
  $ssh = Join-Path $env:ProgramData 'ssh'
  $key = Get-Content -Raw -Path (Join-Path $here 'orrery-test-key.pub')
  if (Get-LocalGroup -Name 'OpenSSH Users' -ErrorAction SilentlyContinue) { Add-LocalGroupMember -Group 'OpenSSH Users' -Member 'orrery' }
  $path = Join-Path $ssh 'administrators_authorized_keys'
  Set-Content -Path $path -Value $key -Encoding ascii
  icacls.exe $path /inheritance:r /grant 'SYSTEM:F' /grant '*S-1-5-32-544:F' | Out-Null
  $userSsh = Join-Path $profilePath '.ssh'
  New-Item -ItemType Directory -Path $userSsh -Force | Out-Null
  Set-Content -Path (Join-Path $userSsh 'authorized_keys') -Value $key -Encoding ascii
  icacls.exe $userSsh /setowner orrery /T | Out-Null
  New-Item -Path 'HKLM:\SOFTWARE\OpenSSH' -Force | Out-Null
  Set-ItemProperty -Path 'HKLM:\SOFTWARE\OpenSSH' -Name DefaultShell -Value "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
  Get-NetFirewallRule -Name 'OpenSSH-Server-In-TCP' -ErrorAction SilentlyContinue | Remove-NetFirewallRule
  New-NetFirewallRule -Name 'OpenSSH-Server-In-TCP' -DisplayName 'OpenSSH Server (sshd)' -Profile Any -Enabled True -Direction Inbound -Protocol TCP -Action Allow -LocalPort 22 | Out-Null
  Start-Service sshd

  # Where the check copies the installer and the probe; orrery reads them.
  New-Item -ItemType Directory -Path 'C:\orrery' -Force | Out-Null
  icacls.exe 'C:\orrery' /grant 'orrery:(OI)(CI)RX' | Out-Null

  cscript.exe //NoLogo "$env:SystemRoot\System32\slmgr.vbs" /ato
  cscript.exe //NoLogo "$env:SystemRoot\System32\slmgr.vbs" /xpr
  'ok' | Set-Content -Path 'C:\orrery-setup.done' -Encoding ascii
  $secure = try { Confirm-SecureBootUEFI } catch { "unknown: $_" }
  $tpm = try { (Get-Tpm).TpmPresent } catch { "unknown: $_" }
  Report "ORRERY-PC secureBoot: $secure; tpm: $tpm; sshd: $((Get-Service sshd).Status)"
  Report 'ORRERY-SETUP-OK'
} catch {
  Write-Output "setup failed: $_"
  Report "ORRERY-SETUP-FAILED: $_ at line $($_.InvocationInfo.ScriptLineNumber)"
  $_ | Out-String | Set-Content -Path 'C:\orrery-setup.failed' -Encoding ascii
} finally {
  Stop-Transcript
  Stop-Computer -Force
}
