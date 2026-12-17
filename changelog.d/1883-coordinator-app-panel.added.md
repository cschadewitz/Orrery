- **app, design:** The desktop app talks to the focused daemon's coordinator in the docked panel,
  beside whichever surface is on screen: its threads, one thread's conversation with the person's
  text and the coordinator's prose drawn as plain text, compact tool rows whose run, gate and work
  item ids open through the route table, and a composer. `orrery://coordinator/<thread>` opens a
  thread, and the palette opens the panel, starts a thread or jumps to one. A thread id has its own
  kind, `⇄`. A daemon that does not list the coordinator methods says why. Offered only by a daemon
  with the `coordinator` flag on.
