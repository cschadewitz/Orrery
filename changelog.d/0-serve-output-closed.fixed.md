- **daemon:** `orrery serve` goes on when nothing reads its output any more. The next line it wrote
  ended a server's daemon at once, and made the CLI's use a whole CPU core, answer nothing and
  ignore SIGTERM.
- **app:** The daemon that the desktop app starts now closes in order when the app crashes. One could
  stay behind on the same workspace, holding runs that the reopened app could not cancel.
