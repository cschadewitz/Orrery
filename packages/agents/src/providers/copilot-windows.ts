/** Windows profile ownership, access rules and reparse checks for Copilot CLI (#2258). */
import { execFile } from "node:child_process";
import { win32 } from "node:path";
import { promisify } from "node:util";

// Windows PowerShell 5.1 exposes the raw NTFS security descriptor without loading a module.
// Pass the path as data, never as part of the script. Inspect the whole chain in one process.
const inspect = `
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$user = $identity.User.Value
# Elevated Windows runners can create files owned by the token's default group.
$owners = @($user)
if ($identity.Owner.Value -eq 'S-1-5-32-544') { $owners += $identity.Owner.Value }
$trusted = @($user, 'S-1-5-18', 'S-1-5-32-544', 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')

function Check-PathAccess([IO.FileSystemInfo]$item, [bool]$profile) {
  $path = $item.FullName
  if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "$path is a reparse point" }
  $bytes = $item.GetAccessControl().GetSecurityDescriptorBinaryForm()
  $sd = [Security.AccessControl.RawSecurityDescriptor]::new($bytes, 0)
  if ($sd.Owner.Value -notin $trusted -or ($profile -and $sd.Owner.Value -notin $owners)) {
    throw "$path belongs to another user ($($sd.Owner.Value))"
  }
  if ($null -eq $sd.DiscretionaryAcl) { throw "$path has no access restrictions" }
  # As in acl-policy.h, creating a sibling does not let a writer replace an existing
  # ancestor. Inside the profile (or its creation directory), creation is unsafe too.
  $mask = 0x500d0150
  if ($profile) { $mask = $mask -bor 6 }
  foreach ($ace in $sd.DiscretionaryAcl) {
    if (!$profile -and $ace.AceFlags.HasFlag([Security.AccessControl.AceFlags]::InheritOnly)) { continue }
    if ($ace.AceType -eq 'AccessDenied') { continue }
    if ($ace.AceType -ne 'AccessAllowed') { throw "$path has an unsupported access rule" }
    if ($ace.SecurityIdentifier.Value -notin $trusted -and ($ace.AccessMask -band $mask)) {
      throw "$path can be changed by other users"
    }
  }
}

try {
  $dir = [IO.DirectoryInfo]::new($env:ORRERY_PROFILE_DIR)
  $drive = [IO.DriveInfo]::new($dir.Root.FullName)
  if ($drive.DriveType -ne 'Fixed' -or $drive.DriveFormat -ne 'NTFS') { throw 'use a local NTFS volume' }
  $chain = [Collections.Generic.Stack[IO.DirectoryInfo]]::new()
  for ($p = $dir.Parent; $null -ne $p; $p = $p.Parent) { $chain.Push($p) }
  foreach ($p in $chain) { Check-PathAccess $p $false }
  Check-PathAccess $dir $true
  if ($env:ORRERY_PROFILE_EXISTS -eq '1') {
    foreach ($entry in $dir.EnumerateFileSystemInfos()) { Check-PathAccess $entry $true }
  }
  'ok'
} catch { $_.Exception.Message }
`;

export async function windowsProfileProblems(dir: string, exists: boolean): Promise<string[]> {
  const root = process.env.SystemRoot;
  if (root && win32.isAbsolute(root)) {
    try {
      const { stdout } = await promisify(execFile)(
        win32.join(root, "System32", "WindowsPowerShell", "v1.0", "powershell.exe"),
        ["-NoProfile", "-NonInteractive", "-Command", inspect],
        {
          env: { SystemRoot: root, ORRERY_PROFILE_DIR: dir, ORRERY_PROFILE_EXISTS: exists ? "1" : "0" },
          timeout: 10000,
          windowsHide: true,
        },
      );
      const result = stdout.trim();
      if (result === "ok") return [];
      if (result) return [`COPILOT_HOME: ${result}`];
    } catch {
      // An unavailable or interrupted check must never count as a private profile.
    }
  }
  return [`COPILOT_HOME: cannot verify Windows permissions for ${dir} with Windows PowerShell`];
}
