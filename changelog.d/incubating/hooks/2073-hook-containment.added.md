- **agents:** Command hooks run inside a containment whose end the kernel shows (#2073, tracking
  #1950), behind the incubating `hooks` flag. On Linux each hook gets a user and pid namespace of
  its own made by the system's bubblewrap, else a cgroup v2 leaf of its own where the daemon's
  cgroup is delegated to it (a systemd unit with `Delegate=yes`, or root). A small holder of
  Orrery's is put inside first and starts the program only once Orrery has seen it there. A hook's
  answer is read only once nothing it started is seen running. Only the end of the namespace's
  first process is `completion: verified`, the only result `requireVerifiedCompletion` passes, and
  it is about process lifetime, not file system or network isolation; a cgroup leaf's `populated 0`
  is only `observed` (with `completionReason`), since the hook's account may move a descendant out
  of the leaf, so a cgroup-only host never reaches a verified end. Something left running,
  including a descendant that called `setsid` and cleared its environment and working directory,
  fails as `left-running` and is ended with `cgroup.kill` or the namespace. Windows, macOS, and Linux hosts with neither route are
  refused before anything starts with `HOOK_CONTAINMENT_PLATFORM` or `HOOK_CONTAINMENT_UNAVAILABLE`.
  The `/proc` scan is kept only as a diagnostic route that gives `observed`. `hooks-acceptance.yml`
  runs the suites on Ubuntu 24.04 with a delegated cgroup, with bubblewrap, and with neither, and
  checks the refusal on Windows.
