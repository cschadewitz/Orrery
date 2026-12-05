- **agents:** with the experimental Codex app-server driver and `diagnostics.toolCalls: keep`, Orrery
  also keeps what Codex reports beside its tool calls: every hook run, with a failed pre-tool or
  permission hook marked as a possible fail-open, and each applied file's diff, redacted and bounded
  (#1182).
