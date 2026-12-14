- **agents:** closing a `driver: claude-agent-sdk` session now stops Claude Code itself and leaves
  what it started running (a dev server, a watcher), as the ACP route does. A Claude Code that has
  not exited 5 seconds after its input ends gets SIGTERM, then SIGKILL. Its whole process group is
  still killed when a host grant is revoked, a turn does not end after an interrupt, the session
  fails or never opens, and for a prewarmed Claude Code no session took. SSH hosts are unchanged.
