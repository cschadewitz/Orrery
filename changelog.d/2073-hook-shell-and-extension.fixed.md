- **hooks:** a trusted command hook that names a `shell` now runs; every one was refused before anything
  started. On Windows the trusted copy of a hook's program keeps its extension, so `.exe`, `.cmd` and
  `.ps1` programs can run. A command hook trusted on Windows by an earlier release has to be trusted
  again (#2073).
