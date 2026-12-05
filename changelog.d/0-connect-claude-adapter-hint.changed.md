- **app:** Connect an agent says which part of Claude is missing. When the preset's `claude-agent-acp`
  adapter is not found on this computer, the sheet also looks for Claude Code's own `claude`
  and says whether Claude Code is installed and only its adapter is missing, or neither is. The
  shipped example configs and the multi-machine and integration guides now name
  `claude-agent-acp`, the adapter the Claude Code preset installs, instead of the retired
  `claude-code-acp`.
