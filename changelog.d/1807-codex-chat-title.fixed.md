- **agents:** Codex through its ACP adapter no longer sends a session's first prompt to a second model for a chat title
  (#1807). That request ran in a thread of its own that ignored `ownMemory: off`, so Codex's own memories could reach the
  model, and with codex-acp 2.18.0 it would also have run without Orrery's pre-tool hook. Orrery now names the session itself.
