- **agents, cli:** Codex through its ACP adapter no longer sends a session's first prompt to a second model for a chat title
  (#2507). That request ran in a thread of its own that ignored `ownMemory: off`, so Codex's own memories could reach the
  model. Orrery now names the session itself, and with `ownMemory: off` it refuses a session whose adapter does not take
  the name.
