- **app:** a run's pictures open with the connection cut (#2546). When a run on another machine
  finishes or stops to ask, the app fetches its artifacts and the pictures and recordings its agents
  returned, newest first: up to 25 MiB for a file and 200 MiB for a run, for runs you started or have
  on screen. Files in a workspace are not fetched ahead. It is one call at a time, and only while no
  other file is being fetched. It waits while the computer runs on battery. A metered connection is
  not noticed. A file that opens without its daemon says when it was last checked, and is checked
  again when the connection is back; a permission withdrawn meanwhile is not known until then.
  The run has to be in the window already when the connection drops: the run's own record is not kept.
  **Space for files from other machines** in Settings chooses how much is kept (1 GiB unless you
  choose; **None** keeps nothing and fetches nothing ahead) and has **Clear**. Off behind the
  `remote-files` flag.
