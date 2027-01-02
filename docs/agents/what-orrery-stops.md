# What Orrery stops, route by route

An agent starts other programs: commands, watchers, dev servers. This page says which of them end with
the agent, and when (#1952). Your agent's own page says how each route works.

| Route | Normal close | Forced stop | Orrery crashes |
| --- | --- | --- | --- |
| **Claude, Agent SDK, on Orrery's machine (Linux)** | Claude Code only. What it left in the background keeps running | Claude Code and what it started | Claude Code keeps running until `orrery serve` next starts and stops it |
| **Claude, Agent SDK, on Orrery's machine (macOS)** | As on Linux | Claude Code and its process group. Claude Code gives each command a group of its own, so commands can keep running | Nothing stops it. End it yourself |
| **Claude, Agent SDK, on Orrery's machine (Windows)** | As on Linux | Claude Code only | Windows normally ends Claude Code. What it started can keep running |
| **Claude, Agent SDK, on an SSH host** | Claude Code only. What it left in the background keeps running there | Claude Code and what it started | The host stops both itself when Orrery's heartbeat ends |
| **Any agent over ACP** | The agent's own process only | The same | Orrery stops nothing. The agent's input closes; whether it exits then is up to the agent |
| **Codex app-server, on Orrery's machine** | The app-server's own process only | The same | As over ACP |
| **Codex app-server, on an SSH host** | Codex and what it started | The same | The host stops them itself when Orrery's heartbeat ends |
| **Codex's exec gate** (not available yet) | Everything in the gate's pid namespace | The same | Not stated until the route opens |

- **A normal close** is the end of a step whose agent answered. The Claude SDK route leaves background
  programs running on purpose (#1951): a dev server Claude started for you stays up, on an SSH host too (#1952).
  Nothing watches it afterwards, so end it yourself when you no longer need it.
- **On an SSH host**, only a close that Orrery itself asked for, and could announce, counts as a normal
  one. When the connection is lost, or Claude Code ends by itself, what it started is stopped as well. Some
  hosts end everything a login started when it logs out (`KillUserProcesses=yes` in `logind.conf`); there,
  nothing stays.
- **A forced stop** is a session that failed, or one that did not end its turn in time after a cancel.
- **MCP servers** on the Claude SDK route are not among what Claude Code starts: Orrery runs them itself,
  and no other MCP configuration loads ([MCP servers](claude-agent-sdk.md)).
- **Stopping `orrery serve`** (Ctrl+C, or SIGTERM) closes its sessions first. On the Claude SDK route
  this was observed to end Claude Code and the command it was running.
- **"What it started"** on Linux, and on an SSH host, means every process that carries the launch's marker in its
  environment, `ORRERY_CLAUDE_SDK_LAUNCH` or `ORRERY_CODEX_APP_SERVER_LAUNCH`. Programs inherit it, even
  ones that detach themselves with `setsid`. One started with a cleared environment, or by a service that
  was already running (`systemd-run`, `docker run`), is not found.

What a real Claude Code does here is checked by `packages/cli/test/claude-sdk-left-running-real-1954.test.ts`
on Linux. The other rows are read from Orrery's code, and what those agents do when their input closes
has not been tested.
