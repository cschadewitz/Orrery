- **hooks:** command hooks now run on Windows (experimental; #2073). Each runs in a Windows Job Object
  of its own, so what it starts ends with it, and with the daemon; a process still running when the
  hook exits makes the run a failure. The answer counts, as it does on Linux with bubblewrap. One
  limit: a hook written to start a process under another program can leave it running without
  Orrery seeing it. So a Windows run is recorded as `completion: observed` with `assurance: job`, not
  as `verified`. macOS still refuses command hooks. See `docs/hooks.md`, "Windows: the Job Object".
