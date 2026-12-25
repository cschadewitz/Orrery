<#
A command hook for the job-object cases (#2073): it starts `node hook.mjs sleep 20000`, with none of
its own handles, in one of two ways that could take a process out of the hook's Job Object, writes
{ "error": <Win32 code, 0 when it started>, "pid": <its pid> } to -Out and answers with an empty
decision, leaving the child running.

- `breakaway`: asks Windows for it outright (CREATE_BREAKAWAY_FROM_JOB).
- `parent`: names the process -Parent, one of the same account outside the job, as the child's parent
  (PROC_THREAD_ATTRIBUTE_PARENT_PROCESS).
#>
param(
  [Parameter(Mandatory)][ValidateSet("breakaway", "parent")][string]$How,
  [Parameter(Mandatory)][string]$Out,
  [Parameter(Mandatory)][string]$Node,
  [Parameter(Mandatory)][string]$Hook,
  [int]$Parent = 0
)
$ErrorActionPreference = "Stop"
Add-Type -TypeDefinition @"
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;
public static class LeaveJob {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct StartupInfo {
    public int cb; public IntPtr reserved, desktop, title;
    public int x, y, xSize, ySize, xChars, yChars, fill, flags;
    public short show, reservedBytes; public IntPtr reserved2, stdin, stdout, stderr;
  }
  [StructLayout(LayoutKind.Sequential)]
  struct StartupInfoEx { public StartupInfo info; public IntPtr attributes; }
  [StructLayout(LayoutKind.Sequential)]
  struct ProcessInformation { public IntPtr process, thread; public int pid, tid; }
  [DllImport("kernel32.dll", SetLastError = true)]
  static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
  [DllImport("kernel32.dll", SetLastError = true)]
  static extern bool InitializeProcThreadAttributeList(IntPtr list, int count, int flags, ref IntPtr size);
  [DllImport("kernel32.dll", SetLastError = true)]
  static extern bool UpdateProcThreadAttribute(IntPtr list, uint flags, IntPtr attribute, IntPtr value, IntPtr size, IntPtr previous, IntPtr returned);
  [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
  static extern bool CreateProcessW(string application, StringBuilder line, IntPtr process, IntPtr thread, bool inherit,
    uint flags, IntPtr environment, string directory, ref StartupInfoEx startup, out ProcessInformation made);
  static void Check(bool ok) { if (!ok) throw new Win32Exception(Marshal.GetLastWin32Error()); }

  /* { Win32 error, pid }: the child's own start is the one call whose failure is an answer. */
  public static int[] Start(string line, int parent) {
    const uint Breakaway = 0x01000000, NoWindow = 0x08000000, Extended = 0x00080000, CreateUnder = 0x0080;
    StartupInfoEx startup = new StartupInfoEx();
    uint flags = NoWindow;
    if (parent == 0) {
      startup.info.cb = Marshal.SizeOf(typeof(StartupInfo));
      flags |= Breakaway;
    } else {
      IntPtr under = OpenProcess(CreateUnder, false, parent);
      Check(under != IntPtr.Zero);
      IntPtr size = IntPtr.Zero;
      InitializeProcThreadAttributeList(IntPtr.Zero, 1, 0, ref size);
      startup.attributes = Marshal.AllocHGlobal(size);
      Check(InitializeProcThreadAttributeList(startup.attributes, 1, 0, ref size));
      IntPtr value = Marshal.AllocHGlobal(IntPtr.Size);
      Marshal.WriteIntPtr(value, under);
      Check(UpdateProcThreadAttribute(startup.attributes, 0, (IntPtr)0x00020000, value, (IntPtr)IntPtr.Size, IntPtr.Zero, IntPtr.Zero));
      startup.info.cb = Marshal.SizeOf(typeof(StartupInfoEx));
      flags |= Extended;
    }
    ProcessInformation made;
    if (!CreateProcessW(null, new StringBuilder(line), IntPtr.Zero, IntPtr.Zero, false, flags, IntPtr.Zero, null, ref startup, out made))
      return new int[] { Marshal.GetLastWin32Error(), 0 };
    return new int[] { 0, made.pid };
  }
}
"@
$under = if ($How -eq "parent") { $Parent } else { 0 }
$started = [LeaveJob]::Start("`"$Node`" `"$Hook`" sleep 20000", $under)
[IO.File]::WriteAllText($Out, (@{ error = $started[0]; pid = $started[1] } | ConvertTo-Json -Compress))
[Console]::Out.Write("{}")
