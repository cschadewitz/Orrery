# First-logon setup of the Windows power-cut test image (#947), run once as Administrator from
# the second CD by autounattend.xml, which build-image.mjs fills with this script and the test
# key. It leaves a Server Core VM that:
# - accepts SSH with the test key, as Administrator and as `orrery`, a standard user who runs
#   the probe (Orrery's store is a per-user store, and the probe refuses to run elevated);
# - brings every new disk online, so the data disk the test attaches gets its letter;
# - does no Windows Update work in the background;
# - is activated (an evaluation copy shuts itself down hourly if it is not, after ten days).
# It logs to C:\orrery-setup.log and powers off when done; build-image.mjs waits for that.
$ErrorActionPreference = 'Stop'
Start-Transcript -Path 'C:\orrery-setup.log' -Force
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
# build-image.mjs reads the outcome from the VM's first serial port.
function Report([string]$line) {
  try {
    $port = [System.IO.Ports.SerialPort]::new('COM1', 115200)
    $port.Open(); $port.WriteLine($line); $port.Close()
  } catch { Write-Output "serial: $_" }
}
try {
  # No background updates: they compete for the disk and can restart the VM mid-run.
  foreach ($name in 'wuauserv', 'UsoSvc') {
    Stop-Service -Name $name -Force -ErrorAction SilentlyContinue
    Set-Service -Name $name -StartupType Disabled -ErrorAction SilentlyContinue
  }
  $au = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU'
  New-Item -Path $au -Force | Out-Null
  Set-ItemProperty -Path $au -Name NoAutoUpdate -Value 1 -Type DWord
  # A real shutdown, not hibernation.
  powercfg.exe /hibernate off
  # New disks come online with their letters (Server's default leaves shared-bus disks offline).
  'san policy=OnlineAll' | Set-Content -Path 'C:\orrery-san.txt' -Encoding ascii
  diskpart.exe /s 'C:\orrery-san.txt'
  Remove-Item 'C:\orrery-san.txt'
  # The probe and its Node live here; scanning them only slows each run.
  Add-MpPreference -ExclusionPath 'C:\orrery' -ErrorAction SilentlyContinue

  # The standard user that runs the probe.
  $bytes = [byte[]]::new(24); [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
  $secret = ConvertTo-SecureString ('Aa1!' + [Convert]::ToBase64String($bytes)) -AsPlainText -Force
  New-LocalUser -Name 'orrery' -Password $secret -PasswordNeverExpires -UserMayNotChangePassword | Out-Null
  Add-LocalGroupMember -Group 'Users' -Member 'orrery'

  # OpenSSH server ships with Windows Server 2025; install it only if this build lacks it.
  $capability = Get-WindowsCapability -Online -Name 'OpenSSH.Server*' | Select-Object -First 1
  if ($capability.State -ne 'Installed') { Add-WindowsCapability -Online -Name $capability.Name | Out-Null }
  Set-Service -Name sshd -StartupType Automatic
  # The first start writes the default sshd_config.
  Start-Service sshd
  Stop-Service sshd
  $ssh = Join-Path $env:ProgramData 'ssh'
  $key = Get-Content -Raw -Path (Join-Path $here 'orrery-test-key.pub')
  foreach ($file in 'administrators_authorized_keys', 'orrery_authorized_keys') {
    $path = Join-Path $ssh $file
    Set-Content -Path $path -Value $key -Encoding ascii
    icacls.exe $path /inheritance:r /grant 'SYSTEM:F' /grant '*S-1-5-32-544:F' | Out-Null
  }
  icacls.exe (Join-Path $ssh 'orrery_authorized_keys') /grant 'orrery:R' | Out-Null
  $config = Join-Path $ssh 'sshd_config'
  Add-Content -Path $config -Encoding ascii -Value "`r`nMatch User orrery`r`n       AuthorizedKeysFile __PROGRAMDATA__/ssh/orrery_authorized_keys`r`n"
  # Commands sent over SSH run in Windows PowerShell.
  New-Item -Path 'HKLM:\SOFTWARE\OpenSSH' -Force | Out-Null
  Set-ItemProperty -Path 'HKLM:\SOFTWARE\OpenSSH' -Name DefaultShell -Value "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
  # QEMU's user network is an unidentified (Public) network; allow SSH on every profile.
  Get-NetFirewallRule -Name 'OpenSSH-Server-In-TCP' -ErrorAction SilentlyContinue | Remove-NetFirewallRule
  New-NetFirewallRule -Name 'OpenSSH-Server-In-TCP' -DisplayName 'OpenSSH Server (sshd)' -Profile Any -Enabled True -Direction Inbound -Protocol TCP -Action Allow -LocalPort 22 | Out-Null
  Start-Service sshd

  New-Item -ItemType Directory -Path 'C:\orrery' -Force | Out-Null
  icacls.exe 'C:\orrery' /grant 'orrery:(OI)(CI)RX' | Out-Null

  # Activate the evaluation over the VM's NAT network. A failure is logged, not fatal: the image
  # is rebuilt monthly, well inside the ten days an unactivated copy runs without shutting down.
  cscript.exe //NoLogo "$env:SystemRoot\System32\slmgr.vbs" /ato
  cscript.exe //NoLogo "$env:SystemRoot\System32\slmgr.vbs" /xpr
  'ok' | Set-Content -Path 'C:\orrery-setup.done' -Encoding ascii
  $adapters = (Get-NetAdapter | ForEach-Object { "$($_.Name)=$($_.Status)/$($_.InterfaceDescription)" }) -join '; '
  $address = (Get-NetIPAddress -AddressFamily IPv4 | ForEach-Object { $_.IPAddress }) -join ','
  Report "ORRERY-NET adapters: $adapters; ipv4: $address; sshd: $((Get-Service sshd).Status)/$((Get-Service sshd).StartType)"
  Report 'ORRERY-SETUP-OK'
} catch {
  Write-Output "setup failed: $_"
  Report "ORRERY-SETUP-FAILED: $_ at line $($_.InvocationInfo.ScriptLineNumber)"
  $_ | Out-String | Set-Content -Path 'C:\orrery-setup.failed' -Encoding ascii
} finally {
  Stop-Transcript
  Stop-Computer -Force
}
