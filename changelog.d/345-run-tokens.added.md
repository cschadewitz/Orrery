- **app/daemon:** the run board's **Usage** shows the tokens a run's agents reported, input (cached
  input included) and output, beside the estimated cost. Codex on the app-server route reports
  tokens and no cost, so its runs now show usage too. A session that reported nothing is said to be
  not counted, and a total that leaves out a Codex subagent's work reads "at least". Agents
  connected over ACP report no tokens. Only turns run after this update are counted (#345).
