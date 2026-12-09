- **agents:** the experimental Codex app-server driver now checks before every start whether the
  start is sealed: Codex's executable and its pinned package files, and every directory and link
  on the way to them, owned by root and writable by no one else, so no process of your own user
  can change what Orrery checked before Codex starts. It logs whether the start is sealed, and a
  session opened with `launchSeal: "require"` refuses an install that is not (#1286).
