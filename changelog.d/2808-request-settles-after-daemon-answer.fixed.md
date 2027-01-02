- **engine:** A request whose run ends after it was answered or resumed through the daemon (the
  app, `orrery` against a running daemon) is now marked completed, failed or cancelled, as one
  answered from the command line already was. Before, it stayed in progress, and project memory
  never consolidated it.
