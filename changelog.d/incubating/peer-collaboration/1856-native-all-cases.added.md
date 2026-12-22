- **testing:** the native peer evidence (#1856) now runs all eleven required cases through real
  Claude Code processes, so its report can be `passed`. Nine steps share one scope: one runs on an
  SSH host over loopback ssh, one is delegated to a second `orrery serve` over SSH, and one runs on
  an ACP agent without MCP over ACP that a daemon restart moves onto the stdio shim. The run kills
  a sender's agent after its message was admitted, revokes the owner's `peers.use` while a
  delivery is claimed, and cuts the delegation tunnel with a message pending. The **Peers native**
  workflow installs sshd and the ACP adapter, and fails unless the report is `passed`. It runs on
  one Linux runner over loopback and shows nothing about a real model's behaviour.
- **testing:** a two-daemon test that an agent on an SSH host gets the peer tools through the
  session tunnel and reads, acknowledges and replies with them (#2254).
