<#
.SYNOPSIS
Install and sign in agents on a managed Windows Orrery server, from the client (#2414).

.DESCRIPTION
The Windows counterpart of orrery-host-agents.py, with the same commands, the same output and the
same rules, for a server orrery-server-setup.ps1 made. Windows has no Python, so the client
(`orrery remote agent`, the desktop app) sends this script over the profile's pinned ssh to the
server's own Windows PowerShell, with the reviewed package lock (host-agents.win-x64.lock.json,
shipped beside it) written into $EmbeddedLock: nothing is installed on the server to run it. It
works only under the server root the setup made, %LOCALAPPDATA%\orrery-server, whose path must
have no link or junction in it.

  -Command install -Scratch DIR   Install the agent the client carried into DIR (a courier
        directory, %LOCALAPPDATA%\orrery-courier\<random>). `agent.json` there must list
        exactly the lock's packages for that agent and version, and every tarball must hash to its
        sha512 in the lock. Only then is each one unpacked, member by member: one top directory,
        plain files and directories only, paths Windows takes as they are written, no path twice
        (in any case), bounded in entries and bytes. Into a staging directory holding the tree
        (`files\`), for an agent that runs on Node a copy of the selected release's own
        node.exe (`runtime\`: the release's path changes with every update, this one does not),
        and its record (`install.json`: every file's path, size and sha256), which becomes
        `agents\<agent>\<version>` in one rename. Installs of one agent hold
        `agents\<agent>\.install.lock`, so they never overlap. A failed install removes only its
        own staging directory. An install already there is accepted only if it is exactly this
        lock entry and its tree is exactly its record; nothing else is replaced.
  -Command status                 One line: the server root, each known agent's verified installed
        versions, any that are not what was installed, and whether its profile is signed in.
  -Command login -Agent ID        Run the agent's own sign-in on its profile, with no terminal, so
        it uses a device code: its link and code are printed for the client to show the person.
        The credential is written by the agent, on this server, in `agents\<agent>\home`. Claude
        Code is never signed in by Orrery: the person runs its own `auth login` here themselves,
        and Orrery never reads what it writes.

Nothing installed is run (status, sign-in) unless its tree is exactly its record. Every directory
from the account's profile down, and every file of an install, must be changeable only by this
account, SYSTEM and Administrators; the agent's profile must also be readable only by them. No
package's install script runs. It prints `orrery-agents: {json}` lines; anything else is the
agent's own output. Exit code 0, 1 (failed) or 2 (refused).

Dot-sourced (`. orrery-host-agents.ps1`), it only defines its functions: tests replace one and run
Invoke-OrreryHostAgents.
#>
param(
  [string]$Command,
  [string]$Scratch,
  [string]$Agent
)

$ErrorActionPreference = "Stop"

# The client writes the lock's base64 here (`hostAgentsProgram`); empty, the file beside this one is read.
$EmbeddedLock = ""
$LockFile = "host-agents.win-x64.lock.json"
$ServerDirectory = "orrery-server"
$RecordName = "install.json"
$TarballLimit = 1GB
$UnpackedLimit = 4GB
$EntryLimit = 100000
# Windows PowerShell's own limits for a file's and a directory's full path.
$FilePathLimit = 259
$DirectoryPathLimit = 247
$LoginSeconds = 16 * 60
$VersionForm = '^\d+\.\d+\.\d+$'
$ReleaseForm = '^v\d+\.\d+\.\d+(?:-(?:rc|beta|alpha)\.\d+)?$'
$PackageForm = '^node_modules/(?:@[a-z0-9][a-z0-9._-]*/)?[a-z0-9][a-z0-9._-]*(?:/node_modules/(?:@[a-z0-9][a-z0-9._-]*/)?[a-z0-9][a-z0-9._-]*)*$'
$IntegrityForm = '^sha512-[A-Za-z0-9+/]{86}==$'
# What Windows does not take as written: other characters than plain ASCII or one it reserves, an
# empty, `.` or `..` component, one ending in a dot or space (dropped), a device's name.
$BadMember = '[^\x20-\x7e]|[\\<>:"|?*]|(?:^|/)(?:/|$)|[. ](?:/|$)|(?:^|/)(?i:con|prn|aux|nul|conin\$|conout\$|com[0-9]|lpt[0-9])(?:\.[^/]*)?(?:/|$)'

# What this script knows how to run, by agent id: the executable inside an install, whether its
# adapter runs on Node, the variable that names its profile, its sign-in and its status check.
$Agents = @{
  codex = @{
    Binary = "node_modules\@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\bin\codex.exe"
    Node = $true; HomeVariable = "CODEX_HOME"; Login = @("login", "--device-auth"); Status = @("login", "status")
  }
  copilot = @{
    Binary = "node_modules\@github\copilot-win32-x64\copilot.exe"
    Node = $false; HomeVariable = "COPILOT_HOME"; Login = @("login", "--device-code"); Status = $null
  }
  claude = @{
    Binary = "node_modules\@anthropic-ai\claude-agent-sdk-win32-x64\claude.exe"
    Node = $true; HomeVariable = "CLAUDE_CONFIG_DIR"; Login = $null; Status = $null
  }
}

class OrreryRefused : System.Exception {
  OrreryRefused([string]$message) : base($message) {}
}

function Refuse([string]$message) { throw [OrreryRefused]::new($message) }

function Get-Refusal($failure) {
  # The refusal behind an error, or $null when it is any other failure.
  for ($exception = $failure.Exception; $null -ne $exception; $exception = $exception.InnerException) {
    if ($exception -is [OrreryRefused]) { return $exception.Message }
  }
  return $null
}

$Utf8 = New-Object System.Text.UTF8Encoding $false

function Send-Record($value) {
  # A session that went away loses the line, not the run.
  try {
    [Console]::Out.WriteLine("orrery-agents: " + (ConvertTo-Json -Compress -Depth 6 -InputObject $value))
    [Console]::Out.Flush()
  } catch {
    $null = $_
  }
}

# -- who can change what -----------------------------------------------------------------------

function Test-Present([string]$path) { return [IO.File]::Exists($path) -or [IO.Directory]::Exists($path) }

$AccessSeen = @{}

function Get-OrreryAccess([IO.FileSystemInfo]$item) {
  # Whether another account than this one, SYSTEM and Administrators (which can change anything
  # here anyway) owns or can change `item` (Writers), or has any access to it (Readers).
  $sections = [Security.AccessControl.AccessControlSections]::Access -bor [Security.AccessControl.AccessControlSections]::Owner
  $security = $item.GetAccessControl($sections)
  $key = $security.GetSecurityDescriptorSddlForm($sections)
  if ($AccessSeen.ContainsKey($key)) { return $AccessSeen[$key] }
  $user = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
  $trusted = @($user, "S-1-5-18", "S-1-5-32-544", "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464")
  $sid = [Security.Principal.SecurityIdentifier]
  $owner = $security.GetOwner($sid)
  $descriptor = New-Object Security.AccessControl.RawSecurityDescriptor($security.GetSecurityDescriptorBinaryForm(), 0)
  # No access list at all lets everyone do anything.
  $open = $null -eq $descriptor.DiscretionaryAcl
  $access = @{ Writers = ($open -or $null -eq $owner -or $trusted -notcontains $owner.Value); Readers = $open }
  # Write or append data and attributes, delete, delete children, change permissions, take
  # ownership, and the generic write and all rights.
  $writes = 0x500D0156
  if (-not $open) {
    foreach ($ace in $descriptor.DiscretionaryAcl) {
      if ($ace.AceQualifier -eq [Security.AccessControl.AceQualifier]::AccessDenied) { continue }
      # CREATOR OWNER on a directory: whoever makes a child, which only the writers can.
      if ($ace -is [Security.AccessControl.KnownAce]) {
        $who = $ace.SecurityIdentifier.Value
        if ($trusted -contains $who -or $who -eq "S-1-3-0") { continue }
        $access.Readers = $true
        if ($ace.AccessMask -band $writes) { $access.Writers = $true }
      } else {
        $access.Readers = $true
        $access.Writers = $true
      }
    }
  }
  $AccessSeen[$key] = $access
  return $access
}

function Test-Reparse([IO.FileSystemInfo]$item) {
  return ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0
}

function Test-OwnDirectory([string]$path) {
  # `path` as a plain directory closed to other writers; $false when nothing is there.
  if (-not (Test-Present $path)) { return $false }
  $item = New-Object IO.DirectoryInfo($path)
  if (-not $item.Exists -or (Test-Reparse $item) -or (Get-OrreryAccess $item).Writers) {
    Refuse "$path is not a directory of the Orrery server's own."
  }
  return $true
}

function Test-OwnFile([string]$path) {
  $item = New-Object IO.FileInfo($path)
  return $item.Exists -and -not (Test-Reparse $item) -and -not (Get-OrreryAccess $item).Writers
}

function New-OwnDirectory([string]$path) {
  if (-not (Test-OwnDirectory $path)) {
    $null = [IO.Directory]::CreateDirectory($path)
    $null = Test-OwnDirectory $path
  }
}

function New-PrivateDirectory([string]$path) {
  # Made with its access list in one step: this account, SYSTEM and Administrators, nothing inherited.
  $user = [Security.Principal.WindowsIdentity]::GetCurrent().User
  $security = New-Object Security.AccessControl.DirectorySecurity
  $security.SetAccessRuleProtection($true, $false)
  $security.SetOwner($user)
  foreach ($who in @($user.Value, "S-1-5-18", "S-1-5-32-544")) {
    $security.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule(
          (New-Object Security.Principal.SecurityIdentifier($who)), "FullControl", "ContainerInherit,ObjectInherit", "None", "Allow")))
  }
  $null = [IO.Directory]::CreateDirectory($path, $security)
}

function Test-PrivateProfile([string]$path) {
  # The agent's profile: a directory of this account's own that no other account can even read.
  if (-not (Test-OwnDirectory $path)) { return $false }
  if ((Get-OrreryAccess (New-Object IO.DirectoryInfo($path))).Readers) {
    Refuse "$path is open to other accounts: it holds the agent's sign-in."
  }
  return $true
}

function Set-AccountOwner {
  # An administrator's ssh session is elevated, and what it makes belongs to Administrators. The
  # daemon runs without that, and Orrery opens Copilot only on a profile that is the account's own.
  # So this process, and the agent it starts, make files as the account's from the start. No owner
  # of an existing file is ever changed: one in the profile can be a hard link to a file elsewhere.
  if (-not ("OrreryAgents.Token" -as [type])) {
    Add-Type -Namespace OrreryAgents -Name Token -MemberDefinition @'
[DllImport("kernel32.dll")] public static extern IntPtr GetCurrentProcess();
[DllImport("kernel32.dll", SetLastError = true)] public static extern bool CloseHandle(IntPtr handle);
[DllImport("advapi32.dll", SetLastError = true)] public static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
[DllImport("advapi32.dll", SetLastError = true)] public static extern bool SetTokenInformation(IntPtr token, int kind, ref IntPtr value, int length);
public static int SetOwner(byte[] sid) {
  IntPtr token;
  // TOKEN_QUERY and TOKEN_ADJUST_DEFAULT; then TokenOwner, which is one pointer to a SID.
  if (!OpenProcessToken(GetCurrentProcess(), 0x88, out token)) return Marshal.GetLastWin32Error();
  GCHandle held = GCHandle.Alloc(sid, GCHandleType.Pinned);
  try {
    IntPtr owner = held.AddrOfPinnedObject();
    return SetTokenInformation(token, 4, ref owner, IntPtr.Size) ? 0 : Marshal.GetLastWin32Error();
  } finally {
    held.Free();
    CloseHandle(token);
  }
}
'@
  }
  $user = [Security.Principal.WindowsIdentity]::GetCurrent().User
  $sid = New-Object byte[] $user.BinaryLength
  $user.GetBinaryForm($sid, 0)
  $code = [OrreryAgents.Token]::SetOwner($sid)
  if ($code) { throw "Windows did not let this session make files as the account's own (error $code)." }
}

# -- the lock and what was carried --------------------------------------------------------------

function Get-OrreryLock {
  # The reviewed lock: written in by the client, or the file shipped beside this one.
  if ($EmbeddedLock) { $text = $Utf8.GetString([Convert]::FromBase64String($EmbeddedLock)) }
  elseif ($PSScriptRoot -and [IO.File]::Exists((Join-Path $PSScriptRoot $LockFile))) {
    $text = [IO.File]::ReadAllText((Join-Path $PSScriptRoot $LockFile))
  } else { Refuse "This program came without its package lock." }
  try { $lock = ConvertFrom-Json -InputObject $text } catch { Refuse "This program's package lock is unreadable." }
  if ($lock.schema -cne "orrery-host-agents-lock/1" -or $lock.platform -cne "win-x64" -or $null -eq $lock.agents) {
    Refuse "This program's package lock is not one it understands."
  }
  $entries = @{}
  foreach ($property in $lock.agents.PSObject.Properties) {
    if (@($Agents.Keys) -cnotcontains $property.Name) { continue }
    $id = $property.Name
    if ([string]$property.Value.version -notmatch $VersionForm) { Refuse "This program's package lock has an unusable entry for $id." }
    $packages = New-Object 'System.Collections.Generic.SortedDictionary[string,string]' ([StringComparer]::Ordinal)
    foreach ($package in @($property.Value.packages)) {
      $path = [string]$package.path
      if ($path -cnotmatch $PackageForm -or $packages.ContainsKey($path) -or [string]$package.integrity -cnotmatch $IntegrityForm) {
        Refuse "This program's package lock has an unusable package for $id."
      }
      $packages.Add($path, [string]$package.integrity)
    }
    if (-not $packages.Count) { Refuse "This program's package lock has no packages for $id." }
    $entries[$id] = @{ Version = [string]$property.Value.version; Packages = $packages }
  }
  return $entries
}

function Read-Carried([string]$directory, $lock) {
  # `agent.json` in the courier directory: exactly the lock's entry for that agent.
  try {
    $carried = ConvertFrom-Json -InputObject ([IO.File]::ReadAllText((Join-Path $directory "agent.json")))
  } catch {
    Refuse "The carried agent has no readable agent.json."
  }
  $id = [string]$carried.agent
  if (@($lock.Keys) -cnotcontains $id) { Refuse "The carried agent is not one this server can install." }
  if ([string]$carried.version -cne $lock[$id].Version) {
    Refuse "The carried $id is not the version this Orrery pins ($($lock[$id].Version))."
  }
  $files = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::Ordinal)
  $listed = New-Object 'System.Collections.Generic.SortedDictionary[string,string]' ([StringComparer]::Ordinal)
  $pinned = $lock[$id].Packages
  foreach ($package in @($carried.packages)) {
    $path = [string]$package.path
    $file = [string]$package.file
    if ($file -cnotmatch '^[0-9]{3}\.tgz$' -or -not $files.Add($file) -or $listed.ContainsKey($path)) {
      Refuse "The carried agent's package list is malformed."
    }
    if (-not $pinned.ContainsKey($path) -or $pinned[$path] -cne [string]$package.integrity) {
      Refuse "The carried $id is not exactly the packages this Orrery pins. Nothing was changed."
    }
    $listed.Add($path, $file)
  }
  if ($listed.Count -ne $pinned.Count) { Refuse "The carried $id is not exactly the packages this Orrery pins. Nothing was changed." }
  return @{ Agent = $id; Version = $lock[$id].Version; Files = $listed; Packages = $pinned }
}

function Get-FileDigest([string]$path, [string]$algorithm) {
  $hasher = [Security.Cryptography.HashAlgorithm]::Create($algorithm)
  $stream = New-Object IO.FileStream($path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read, 1048576)
  try { return , $hasher.ComputeHash($stream) } finally { $stream.Dispose(); $hasher.Dispose() }
}

function Get-Sha256Text([string]$path) {
  return [BitConverter]::ToString((Get-FileDigest $path "SHA256")).Replace("-", "").ToLowerInvariant()
}

# -- unpacking ----------------------------------------------------------------------------------

function Read-Full($stream, [byte[]]$buffer, [int]$count) {
  # Up to `count` bytes, fewer only at the end.
  $have = 0
  while ($have -lt $count) {
    $read = $stream.Read($buffer, $have, $count - $have)
    if ($read -le 0) { break }
    $have += $read
  }
  return $have
}

function Get-HeaderText([byte[]]$header, [int]$at, [int]$length) {
  $end = [Array]::IndexOf($header, [byte]0, $at, $length)
  if ($end -lt 0) { $end = $at + $length }
  return $Utf8.GetString($header, $at, $end - $at)
}

function Expand-OrreryPackage([string]$tarball, [string]$files, [string]$prefix, $budget) {
  # One npm tarball into `files\<prefix>`, without its top directory, each member checked before it
  # is written. npm packs plain files under one directory in ustar form: any other kind of member
  # is refused, not interpreted. `budget` holds every output path of the install so far (Seen, in
  # any case, as Windows compares them) and the entries and bytes left.
  $name = [IO.Path]::GetFileName($tarball)
  $header = New-Object byte[] 512
  $buffer = New-Object byte[] 1048576
  $made = @{}
  $top = $null
  $source = [IO.File]::OpenRead($tarball)
  $stream = New-Object IO.Compression.GZipStream($source, [IO.Compression.CompressionMode]::Decompress)
  try {
    while ($true) {
      $have = Read-Full $stream $header 512
      if ($have -eq 0) { break }
      if ($have -ne 512) { Refuse "$name is cut short." }
      if ($header[0] -eq 0) { break }
      if ((Get-HeaderText $header 257 5) -cne "ustar") { Refuse "$name is not a package npm packs." }
      $member = Get-HeaderText $header 0 100
      $above = Get-HeaderText $header 345 155
      if ($above) { $member = "$above/$member" }
      $kind = $header[156]
      $octal = (Get-HeaderText $header 124 12).Trim()
      if ($octal -notmatch '^[0-7]{1,11}$') { Refuse "$name holds a member with no plain size ($member)." }
      $size = [Convert]::ToInt64($octal, 8)
      $directory = $kind -eq 0x35
      if (-not $directory -and $kind -ne 0x30 -and $kind -ne 0) { Refuse "$name holds a link or special file ($member)." }
      if ($directory -and $size -ne 0) { Refuse "$name holds a directory with contents ($member)." }
      if (--$budget.Entries -lt 0) { Refuse "The carried agent has more than $EntryLimit entries." }
      $budget.Bytes -= $size
      if ($budget.Bytes -lt 0) { Refuse "The carried agent unpacks to more than 4 GiB." }
      $cut = $member.IndexOf("/")
      $head = if ($cut -lt 0) { $member } else { $member.Substring(0, $cut) }
      $rest = if ($cut -lt 0) { "" } else { $member.Substring($cut + 1) }
      if ($null -eq $top) { $top = $head }
      if (-not $head -or $head -cne $top) { Refuse "$name is not one package directory." }
      if ($directory) {
        if (-not $rest) { continue }
        if ($rest.EndsWith("/")) { $rest = $rest.Substring(0, $rest.Length - 1) }
      }
      if ($rest -match $BadMember) { Refuse "$name holds a path that is not plain ($member)." }
      $output = "$prefix/$rest"
      if (-not $budget.Seen.Add($output)) { Refuse "$name writes $output twice." }
      $target = [IO.Path]::Combine($files, $output.Replace("/", [string][IO.Path]::DirectorySeparatorChar))
      $parent = if ($directory) { $target } else { [IO.Path]::GetDirectoryName($target) }
      if ($target.Length -gt $FilePathLimit -or $parent.Length -gt $DirectoryPathLimit) {
        Refuse "$output is too long a path for Windows under $files."
      }
      if (-not $made.ContainsKey($parent)) {
        $null = [IO.Directory]::CreateDirectory($parent)
        $made[$parent] = $true
      }
      if ($directory) { continue }
      $file = New-Object IO.FileStream($target, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
      try {
        for ($left = $size; $left -gt 0; $left -= $want) {
          $want = [int][Math]::Min($left, [long]$buffer.Length)
          if ((Read-Full $stream $buffer $want) -ne $want) { Refuse "$name is cut short." }
          $file.Write($buffer, 0, $want)
        }
      } finally {
        $file.Dispose()
      }
      $padding = [int]((512 - ($size % 512)) % 512)
      if ($padding -and (Read-Full $stream $buffer $padding) -ne $padding) { Refuse "$name is cut short." }
    }
  } finally {
    $stream.Dispose()
    $source.Dispose()
  }
  if ($null -eq $top) { Refuse "$name is empty." }
}

# -- an install and its record ------------------------------------------------------------------

function Get-Tree([string]$top, [string[]]$within) {
  # Every directory and file under `top` in `within`, one JSON line each: path, kind, and for a file
  # its size and sha256. Refuses anything that is not a plain directory or file closed to other
  # writers. Every name was checked when it was unpacked: none needs escaping but the separator.
  $entries = New-Object System.Collections.Generic.List[string]
  $pending = New-Object System.Collections.Generic.Stack[IO.FileSystemInfo]
  foreach ($name in $within) { $pending.Push((New-Object IO.DirectoryInfo([IO.Path]::Combine($top, $name)))) }
  while ($pending.Count) {
    $item = $pending.Pop()
    if (Test-Reparse $item) { Refuse "$($item.FullName) is a link or special file." }
    if ((Get-OrreryAccess $item).Writers) { Refuse "$($item.FullName) can be changed by other accounts." }
    $relative = $item.FullName.Substring($top.Length + 1).Replace("\", "/")
    if ($relative -match '["\x00-\x1f]') { Refuse "$($item.FullName) is not a file this setup installed." }
    if ($item -is [IO.DirectoryInfo]) {
      $entries.Add("[""$relative"",""dir""]")
      foreach ($child in $item.GetFileSystemInfos()) { $pending.Push($child) }
    } else {
      $entries.Add("[""$relative"",""file"",$($item.Length),""$(Get-Sha256Text $item.FullName)""]")
    }
  }
  $sorted = $entries.ToArray()
  [Array]::Sort($sorted, [StringComparer]::Ordinal)
  return ($sorted -join ",`n")
}

function Get-RecordHead([string]$id, [string]$version, $packages) {
  # The lock entry an install came from. Every value here has a form with nothing to escape.
  $list = foreach ($path in $packages.Keys) { "[""$path"",""$($packages[$path])""]" }
  return "{""agent"":""$id"",""version"":""$version"",""packages"":[`n$($list -join ",`n")],`n""tree"":[`n"
}

function Get-InstallParts([string]$id) {
  if ($Agents[$id].Node) { return @("files", "runtime") }
  return @("files")
}

function Get-VerifiedInstall([string]$root, $lock, [string]$id, [string]$version) {
  # The executable of `id` `version` as recorded, or a refusal saying why it cannot be used.
  $target = [IO.Path]::Combine($root, "agents", $id, $version)
  if (-not (Test-OwnDirectory $target)) { Refuse "$id $version is not installed." }
  $parts = @(Get-InstallParts $id)
  $found = @((New-Object IO.DirectoryInfo($target)).GetFileSystemInfos() | ForEach-Object { $_.Name } | Sort-Object)
  if (($found -join "|") -cne ((@($parts) + $RecordName | Sort-Object) -join "|")) {
    Refuse "$target is not an install of Orrery's own."
  }
  $record = [IO.Path]::Combine($target, $RecordName)
  if (-not (Test-OwnFile $record)) { Refuse "$target has no install record of its own." }
  if ($lock[$id].Version -cne $version) { Refuse "$target is not the version this Orrery pins." }
  $recorded = [IO.File]::ReadAllText($record)
  $head = Get-RecordHead $id $version $lock[$id].Packages
  if (-not $recorded.StartsWith($head, [StringComparison]::Ordinal)) {
    Refuse "$target was installed from other packages than this Orrery pins."
  }
  if ($recorded -cne ($head + (Get-Tree $target $parts) + "]}`n")) { Refuse "$target has changed since it was installed." }
  $binary = [IO.Path]::Combine($target, "files", $Agents[$id].Binary)
  if (-not [IO.File]::Exists($binary)) { Refuse "$target has no executable $id." }
  return $binary
}

function Get-ServerRoot {
  # %LOCALAPPDATA%\orrery-server where Windows puts it, with no link on the way and nothing on it
  # another account can change.
  $account = [IO.Path]::GetFullPath($env:USERPROFILE).TrimEnd("\")
  $local = [IO.Path]::Combine($account, "AppData", "Local")
  if ([IO.Path]::GetFullPath($env:LOCALAPPDATA).TrimEnd("\") -ne $local) {
    Refuse "This account's local application data is not in its own profile, so Orrery cannot install agents here."
  }
  $root = [IO.Path]::Combine($local, $ServerDirectory)
  if (-not [IO.File]::Exists([IO.Path]::Combine($root, ".orrery-setup.json"))) {
    Refuse "This machine is not an Orrery server yet: set it up first."
  }
  foreach ($path in @($account, [IO.Path]::Combine($account, "AppData"), $local, $root)) {
    $item = New-Object IO.DirectoryInfo($path)
    if (-not $item.Exists -or (Test-Reparse $item)) { Refuse "$root leads through $path, which is a link or not a directory." }
    if ((Get-OrreryAccess $item).Writers) {
      Refuse "$path can be changed by other accounts: the Orrery server's directory must not be."
    }
  }
  return $root
}

function Get-ReleaseNode([string]$root) {
  # The selected release's own node.exe.
  $selection = [IO.Path]::Combine($root, "current.txt")
  $selected = if (Test-OwnFile $selection) { [IO.File]::ReadAllText($selection).Trim() } else { "" }
  if ($selected -notmatch $ReleaseForm) { Refuse "This server has no Orrery release selected: set it up first." }
  $path = $root
  foreach ($part in @("releases", $selected, "runtime")) {
    $path = [IO.Path]::Combine($path, $part)
    if (-not (Test-OwnDirectory $path)) { Refuse "This server's Orrery $selected has no $path. Set it up again." }
  }
  $node = [IO.Path]::Combine($path, "node.exe")
  if (-not (Test-OwnFile $node)) { Refuse "This server's Orrery $selected has no $node of its own. Set it up again." }
  return $node
}

function Move-Install([string]$staging, [string]$target) {
  # One rename publishes the tree with its record; it never replaces anything. A virus scanner can
  # still hold a file it was just shown, which refuses the rename until it lets go.
  $clock = [Diagnostics.Stopwatch]::StartNew()
  while ($true) {
    if (Test-Present $target) { Refuse "$target appeared during the install. Nothing was changed." }
    try {
      [IO.Directory]::Move($staging, $target)
      return
    } catch {
      if ($clock.Elapsed.TotalSeconds -ge 30) { throw }
      Start-Sleep -Milliseconds 500
    }
  }
}

function Open-InstallLock([string]$directory, [string]$id) {
  $path = [IO.Path]::Combine($directory, ".install.lock")
  if ((Test-Present $path) -and -not (Test-OwnFile $path)) { Refuse "$path is not the install lock of the Orrery server's own." }
  try {
    return [IO.File]::Open($path, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
  } catch {
    Refuse "Another install of $id is running on this server. Nothing was changed."
  }
}

function Install-OrreryAgent([string]$carriedIn) {
  $lock = Get-OrreryLock
  $root = Get-ServerRoot
  $couriers = [IO.Path]::Combine([IO.Path]::GetDirectoryName($root), "orrery-courier")
  if (-not $carriedIn -or [IO.Path]::GetDirectoryName($carriedIn) -ne $couriers -or
    [IO.Path]::GetFileName($carriedIn) -cnotmatch '^[0-9a-f]{32}$' -or
    -not (Test-OwnDirectory $couriers) -or -not (Test-OwnDirectory $carriedIn)) {
    Refuse "The carried agent is not in a courier directory."
  }
  $carried = Read-Carried $carriedIn $lock
  $id = $carried.Agent
  $version = $carried.Version
  foreach ($path in $carried.Files.Keys) {
    $file = [IO.Path]::Combine($carriedIn, $carried.Files[$path])
    if (-not (Test-OwnFile $file) -or (New-Object IO.FileInfo($file)).Length -gt $TarballLimit) {
      Refuse "$($carried.Files[$path]) did not arrive as a file."
    }
    if ("sha512-" + [Convert]::ToBase64String((Get-FileDigest $file "SHA512")) -cne $carried.Packages[$path]) {
      Refuse "$path does not match its pinned integrity."
    }
  }
  $directory = [IO.Path]::Combine($root, "agents", $id)
  New-OwnDirectory ([IO.Path]::Combine($root, "agents"))
  New-OwnDirectory $directory
  $agentHome = [IO.Path]::Combine($directory, "home")
  if (-not (Test-PrivateProfile $agentHome)) {
    New-PrivateDirectory $agentHome
    $null = Test-PrivateProfile $agentHome
  }
  $target = [IO.Path]::Combine($directory, $version)
  $done = [ordered]@{
    step = "install"; agent = $id; version = $version; dir = $target; home = $agentHome
    binary = [IO.Path]::Combine($target, "files", $Agents[$id].Binary); result = "ok"
  }
  $held = Open-InstallLock $directory $id
  try {
    if (Test-Present $target) {
      try {
        $null = Get-VerifiedInstall $root $lock $id $version
      } catch {
        $why = Get-Refusal $_
        if ($null -eq $why) { throw }
        Refuse "$target holds another install of $id ${version}: $why Nothing was changed."
      }
      Send-Record $done
      return
    }
    $staging = [IO.Path]::Combine($directory, ".staging-" + [guid]::NewGuid().ToString("n").Substring(0, 12))
    try {
      $files = [IO.Path]::Combine($staging, "files")
      $null = [IO.Directory]::CreateDirectory($files)
      $budget = @{
        Seen = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
        Entries = $EntryLimit; Bytes = [long]$UnpackedLimit
      }
      # A package's own path is never also a file of the one it is nested in.
      foreach ($path in @($carried.Files.Keys | Sort-Object { $_.Split("/").Count })) {
        if (-not $budget.Seen.Add($path)) { Refuse "$path is written twice." }
        Expand-OrreryPackage ([IO.Path]::Combine($carriedIn, $carried.Files[$path])) $files $path $budget
      }
      if (-not [IO.File]::Exists([IO.Path]::Combine($files, $Agents[$id].Binary))) {
        Refuse "The carried $id has no executable at $($Agents[$id].Binary)."
      }
      if ($Agents[$id].Node) {
        $runtime = [IO.Path]::Combine($staging, "runtime")
        $null = [IO.Directory]::CreateDirectory($runtime)
        [IO.File]::Copy((Get-ReleaseNode $root), [IO.Path]::Combine($runtime, "node.exe"), $false)
      }
      $text = (Get-RecordHead $id $version $carried.Packages) + (Get-Tree $staging (Get-InstallParts $id)) + "]}`n"
      $record = New-Object IO.FileStream([IO.Path]::Combine($staging, $RecordName), [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
      try {
        $bytes = $Utf8.GetBytes($text)
        $record.Write($bytes, 0, $bytes.Length)
        $record.Flush($true)
      } finally {
        $record.Dispose()
      }
      Move-Install $staging $target
    } catch {
      # Only this run's own staging directory; one left by an interrupted install is not known to be ours.
      if ([IO.Directory]::Exists($staging)) { Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue }
      throw
    }
    $done.result = "changed"
    Send-Record $done
  } finally {
    $held.Dispose()
  }
}

# -- running an agent ---------------------------------------------------------------------------

function New-AgentStart([string]$root, [string]$id, [string]$binary, [string[]]$arguments) {
  # The agent on its own profile, with only what Windows programs need of this session's environment.
  Set-AccountOwner
  $info = New-Object System.Diagnostics.ProcessStartInfo
  $info.FileName = $binary
  $info.Arguments = $arguments -join " "
  $info.UseShellExecute = $false
  $info.CreateNoWindow = $true
  $info.RedirectStandardInput = $true
  $info.WorkingDirectory = [IO.Path]::Combine($root, "agents", $id, "home")
  $info.EnvironmentVariables.Clear()
  foreach ($name in @("SystemRoot", "SystemDrive", "windir", "ComSpec", "PATHEXT", "OS", "PROCESSOR_ARCHITECTURE",
      "NUMBER_OF_PROCESSORS", "TEMP", "TMP", "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "USERNAME", "USERDOMAIN",
      "COMPUTERNAME", "APPDATA", "LOCALAPPDATA", "ProgramData", "ProgramFiles", "ProgramFiles(x86)")) {
    $value = [Environment]::GetEnvironmentVariable($name)
    if ($value) { $info.EnvironmentVariables[$name] = $value }
  }
  $system = [Environment]::GetFolderPath("System")
  $info.EnvironmentVariables["PATH"] = "$system;$env:SystemRoot;$system\Wbem;$system\WindowsPowerShell\v1.0"
  $info.EnvironmentVariables[$Agents[$id].HomeVariable] = $info.WorkingDirectory
  return $info
}

function Get-SignedIn([string]$root, [string]$id, [string]$binary) {
  $agentHome = [IO.Path]::Combine($root, "agents", $id, "home")
  try {
    if (-not (Test-PrivateProfile $agentHome)) { return "no" }
  } catch {
    return "unknown"
  }
  # Claude Code's sign-in is the person's own; what it wrote is never read here.
  if ($id -eq "claude") { return "unknown" }
  try {
    if ($id -eq "copilot") {
      $config = [IO.Path]::Combine($agentHome, "config.json")
      if (-not (Test-Present $config)) { return "no" }
      if (-not (Test-OwnFile $config)) { return "unknown" }
      # Copilot writes `//` comment lines above its JSON.
      $value = ConvertFrom-Json -InputObject ([IO.File]::ReadAllText($config) -replace '(?m)^\s*//.*$', '')
      if (@($value.loggedInUsers | Where-Object { $_ }).Count) { return "yes" }
      return "no"
    }
    $info = New-AgentStart $root $id $binary $Agents[$id].Status
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $process = [System.Diagnostics.Process]::Start($info)
    $process.StandardInput.Close()
    # Read and dropped: it can name the account.
    $null = $process.StandardOutput.ReadToEndAsync()
    $null = $process.StandardError.ReadToEndAsync()
    if (-not $process.WaitForExit(60000)) {
      $process.Kill()
      return "unknown"
    }
    if ($process.ExitCode -eq 0) { return "yes" }
    if ($process.ExitCode -eq 1) { return "no" }
  } catch {
    $null = $_
  }
  return "unknown"
}

function Get-InstalledAgent([string]$root, $lock, [string]$id) {
  # The verified install of `id` this Orrery pins, if any, and what else is there.
  $found = @{ Binary = $null; Others = @(); Problem = $null }
  try {
    $directory = [IO.Path]::Combine($root, "agents", $id)
    if (-not (Test-OwnDirectory ([IO.Path]::Combine($root, "agents"))) -or -not (Test-OwnDirectory $directory)) { return $found }
    $names = @((New-Object IO.DirectoryInfo($directory)).GetFileSystemInfos() | ForEach-Object { $_.Name })
    $found.Others = @($names | Where-Object { $_ -match $VersionForm -and $_ -cne $lock[$id].Version } | Sort-Object)
    if ($names -ccontains $lock[$id].Version) { $found.Binary = Get-VerifiedInstall $root $lock $id $lock[$id].Version }
  } catch {
    $why = Get-Refusal $_
    $found.Problem = if ($null -ne $why) { $why } else { "Its install could not be read: $($_.Exception.Message)" }
  }
  return $found
}

function Get-OrreryAgentStatus {
  $lock = Get-OrreryLock
  $root = Get-ServerRoot
  $status = @(foreach ($id in @($lock.Keys | Sort-Object)) {
      $found = Get-InstalledAgent $root $lock $id
      $item = [ordered]@{ agent = $id; versions = @(); others = @($found.Others); signedIn = "no" }
      if ($found.Binary) {
        $item.versions = @($lock[$id].Version)
        $item.signedIn = Get-SignedIn $root $id $found.Binary
      }
      if ($found.Problem) { $item.problem = $found.Problem }
      $item
    })
  Send-Record ([ordered]@{ root = $root; status = $status })
}

function Invoke-OrreryAgentLogin([string]$id) {
  if (@($Agents.Keys) -cnotcontains $id) { Refuse "No agent called '$id' can be signed in here." }
  if ($null -eq $Agents[$id].Login) { Refuse "Orrery does not sign $id in. Sign it in on this server yourself." }
  $lock = Get-OrreryLock
  $root = Get-ServerRoot
  if (-not $lock.ContainsKey($id)) { Refuse "$id is not one this server can install." }
  $found = Get-InstalledAgent $root $lock $id
  if ($found.Problem) { Refuse "$($found.Problem) Install it again from Orrery." }
  if (-not $found.Binary) { Refuse "$id is not installed on this server yet." }
  $agentHome = [IO.Path]::Combine($root, "agents", $id, "home")
  if (-not (Test-PrivateProfile $agentHome)) { Refuse "$id has no profile on this server. Install it again from Orrery." }
  Send-Record ([ordered]@{ step = "login"; result = "started"; agent = $id; version = $lock[$id].Version })
  # No terminal and no browser here: the agent prints a link and a one-time code instead, straight
  # to this session's output. Its input is closed.
  $process = [System.Diagnostics.Process]::Start((New-AgentStart $root $id $found.Binary $Agents[$id].Login))
  try {
    $process.StandardInput.Close()
    if (-not $process.WaitForExit($LoginSeconds * 1000)) { return 1 }
    return $process.ExitCode
  } finally {
    if (-not $process.HasExited) { try { $process.Kill() } catch { $null = $_ } }
  }
}

function Invoke-OrreryHostAgents([string]$command, [string]$scratch, [string]$agent) {
  # The exit code.
  try {
    switch -CaseSensitive ($command) {
      "install" { Install-OrreryAgent $scratch; return 0 }
      "status" { Get-OrreryAgentStatus; return 0 }
      "login" { return (Invoke-OrreryAgentLogin $agent) }
      default { Refuse "No command called '$command'." }
    }
  } catch {
    $why = Get-Refusal $_
    $detail = if ($null -ne $why) { $why } else { "The server could not finish this ($command): $($_.Exception.Message)" }
    Send-Record ([ordered]@{ step = $command; result = "refused"; detail = $detail })
    if ($null -ne $why) { return 2 }
    return 1
  }
}

if ($MyInvocation.InvocationName -ne ".") {
  exit ([int]@(Invoke-OrreryHostAgents $Command $Scratch $Agent)[-1])
}
