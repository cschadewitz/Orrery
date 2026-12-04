- **app:** An agent's arguments and environment are edited in the settings form, so Codex, Gemini
  CLI, OpenCode, Copilot CLI and Cline can be finished without Edit YAML. Arguments are
  write-only: the form says how many are set and lets you add one, replace them all or clear
  them, and shows the values only after **Show arguments** for that agent. Environment variables
  are bound to a declared secret; a literal value is written in Edit YAML. Review summaries still
  withhold every value.
- **daemon:** An agent's `env` is described like a catalog MCP server's: variable names are
  shown and every value stays opaque. `args` stays withheld.
