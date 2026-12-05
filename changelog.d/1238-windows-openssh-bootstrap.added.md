- **app, cli, deploy:** A Windows machine on your tailnet can now have its OpenSSH Server turned
  on for Orrery. Add a machine shows a line for an administrator PowerShell there, and so does
  `orrery remote windows-ssh`. The line downloads `orrery-windows-ssh.ps1` for your version and runs
  it only if it matches the copy your Orrery install ships. When the OpenSSH Server is already on,
  it changes nothing. Otherwise it lists each change and asks before making any:
  - install the Windows feature;
  - allow SSH over the Tailscale adapter, and block it on every other network adapter and from
    every address outside Tailscale's, with a scheduled task that adds adapters appearing later to the
    block and tries to stop `sshd` when it cannot;
  - start `sshd`, only once that block is in place.

  This is best-effort repair for a machine you trust, not a Tailscale-only boundary: at startup or
  when an adapter appears, `sshd` can be running before the task updates the block, and it says so
  before it asks. It refuses when the block would not hold, such as a firewall profile that is off or a policy
  that turns local firewall rules off. Windows Update keeps the
  OpenSSH Server updated; Orrery does not bundle it (#1238).
