- **engine, agents:** The owner's `tool.pre` and `permission.request` hooks can gate tool calls
  (#1939, tracking #1950), behind the incubating `hooks` flag. They run after Orrery's protected
  paths, rules, sidecar, defaults and judge, and only when those did not deny; they only tighten:
  an allow may become an ask or a deny, an ask only a deny, and a `permission.request` hook may deny
  an ask before it reaches a person but never answers it. Both are fixed fail-closed: a hook that
  is untrusted, cannot run, errors, times out (its timeout plus 3 s at most), answers invalid
  output or ends without a verified completion counts as `deny` at `tool.pre` and leaves the ask
  unchanged at `permission.request`. The gates are asked on the Claude Agent SDK route's
  `PreToolUse` callback and `canUseTool`, the ACP route's permission asks, Orrery's file gate and
  MCP relay, and the Codex app-server's asks. `hook.ran` is recorded before a hook's answer is
  applied, `agent.permission.rule.hooks` names the hooks that made a decision stricter, and an ask
  a hook raised carries `context.hook`; nothing a hook wrote is stored or sent. Each session's
  configuration is read for which classes of tool call reach the hooks (`TOOL_CALL_CLASSES`: the
  agent's own tools, its own MCP servers, Orrery's MCP relay and file gate, Orrery's own tools,
  state-only tools, `AskUserQuestion`, provider-hosted tools); a hook with `coverage: required`
  means every class, and a session that leaves any class unshown is refused, naming the hook and
  the classes. No route qualifies today: the Claude Agent SDK route shows the agent's own and
  relayed MCP calls but not Orrery's own tools, state-only tools or `AskUserQuestion`. Nothing in
  `orrery serve` constructs the gate yet: the engine takes it as `OrchestratorOptions.toolHooks`.
