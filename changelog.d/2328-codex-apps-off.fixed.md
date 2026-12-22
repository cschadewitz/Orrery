- **agents:** Codex app-server: Orrery now starts Codex with its `apps` feature off (`-c features.apps=false`). A Codex signed in with ChatGPT turns that feature on, and the `codex_apps` server it starts made Orrery refuse every session (`codex-mcp-unconfigured`) (#2328).
  A managed Codex config that turns it back on still refuses, and the refusal now says where to turn it off.
