- **engine/agents:** The mechanism for feedback triggers' bound verify inputs (#1852, #2150), not
  used yet. It writes a snapshot tree into a fresh directory by its object id, with no filter,
  hook or attribute conversion and no `.git`, and proves the directory against the tree file by
  file; it digests a whole work directory; and it runs a command through the system's bubblewrap
  with the work directory read-only (writable for prepare), no network, a cleared environment,
  scratch `HOME` and `/tmp` of its own, and of the host only an explicitly scoped toolchain,
  read-only: the system's program and library roots with `/usr/local` covered, the dynamic
  linker's and alternatives' entries of `/etc` (not `/etc` itself, nor `/opt`, `/var` or a home),
  and the toolchain directories the daemon names. A probe shows the namespace holds exactly those
  mounts, read-only, before it is offered. A trusted step's grant may carry the
  runner its own code bound, which the Codex session calls in place of `command/exec` once the
  command is allowed; the policy and a deny rule still decide first. Linux with bubblewrap only.
  Incubating, not a certified guard.
