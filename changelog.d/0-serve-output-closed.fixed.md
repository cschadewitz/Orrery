- **daemon:** `orrery serve` goes on when nothing reads its output any more, for example after the
  app that started it crashed. The next line it wrote ended the desktop app's and the server's daemon
  at once, and made the CLI's use a whole CPU core, answer nothing and ignore SIGTERM.
