- **daemon:** `orrery serve` goes on when nothing reads its output any more. The next line it wrote
  ended a server's daemon at once, and made the CLI's use a whole CPU core, answer nothing and
  ignore SIGTERM.
- **app:** The daemon that the desktop app starts now closes in order when the app crashes, so it no
  longer stays behind on the same workspace. Work that is running then may still be interrupted, and for
  a few seconds the reopened app may not be able to control it while the old daemon closes.
