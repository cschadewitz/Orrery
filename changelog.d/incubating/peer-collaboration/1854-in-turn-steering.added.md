- **engine:** A node that opts in to steering can take text into its running turn: a peer's
  `steer` request, and a person's guidance for any agent step, through one live delivery that
  steers natively on Codex app-server (`turn/steer`) and on the Claude Agent SDK (Orrery's
  PostToolUse hook at the turn's next tool call), and otherwise waits for the next prompt. Never a
  second prompt; bounded per step visit and per minute; every attempt audited by ids, sizes and
  fixed reasons, never text or an error's message. Claude Code does not confirm that a hook's text reached the model, so a peer message
  steered there is also delivered again at the next checkpoint, marked as a possible repeat. A
  Claude Agent SDK session that takes steers starts cold, without a prewarmed spare. Off behind
  `peer-collaboration`.
