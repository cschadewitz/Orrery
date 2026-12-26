- **agents:** Claude through the Claude Agent SDK (experimental) now runs on a Windows daemon, on its own computer (#1803).
  It takes `claude.exe` from PATH, or the one behind npm's `claude.cmd`. The command sandbox, the
  verified-image check (`nativeToolHook: experimental`) and SSH hosts stay refused there. See
  `docs/agents/claude-agent-sdk.md`, "On Windows".
