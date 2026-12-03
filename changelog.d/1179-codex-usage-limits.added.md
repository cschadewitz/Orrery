- **agents, app:** the usage windows of the login an agent runs on show on its Agents card
  (protocol 2.71, optional `usageLimits` on `AgentView`), and a workflow with
  `usageLimits.holdBelowPercentLeft` holds an agent step while a window has less left, until the
  person says to start it. Only the experimental Codex app-server driver reports limits, for a
  ChatGPT login (#1179).
