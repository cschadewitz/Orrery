- **daemon:** Coordinator watches and notifications (#1895, experimental flag `coordinator`). The
  agent may watch a run the person can read with `watch_run` (until it finishes, needs attention or
  changes step) and tell the person something with `notify_user`. Both are coordinator-only tools,
  never offered over MCP. A watch is a daemon-side subscription on the run's log, never model
  polling. When it fires, the daemon starts one turn in the thread, after checking the owner's
  current credential again. That turn may only read, notify and turn watches off. A change in it
  runs only if a mandate granted earlier covers it, and nothing is left waiting as a card. Watches
  are bounded: 8 a thread, 24 hours and 50 wake-ups each. They end with their run, with
  `coordinator.stop` and with the thread. Watches start at most 12 turns an hour and a thread sends
  at most 10 notifications an hour. Notifications are kept in the thread's journal, and a daemon
  that restarts catches up on a watched run from where it left off. A `--read-only` daemon runs no
  watches.
