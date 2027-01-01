- **cli, app:** Agents install and sign in on a Windows server too (#2414): `orrery remote agent
  install|status|login`, `orrery remote add --agent` and **Agents** in the app put the pinned Windows
  builds of Codex, GitHub Copilot CLI and Claude Code there from this computer, each checked on the
  server against the shipped lock, with no Python or npm needed on it (experimental
  `tailnet-hosts`).
