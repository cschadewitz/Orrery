- **agents, daemon, cli, app:** The plain-language rule judge (#701) can be one of your own agents, on
  the sign-in it already has, instead of a hosted model on an API key: set
  `review.plainRules.judge.provider` to `{ kind: claude-agent-sdk, agent: <id>, model: <model> }`, or
  `codex-app-server` or `acp`. Off unless configured, and the first two also need their experimental
  feature on and are asked only while signed in with a plan. An ACP agent cannot say which bill it uses, so
  it needs `billing: unverified`. Codex and ACP agents only advise; Claude may allow single reads, as the hosted judge does.
  It needs its own `--judge-disclosure` grant and keeps the same daily budget and time limit.
- **protocol:** 2.169 adds `state: "agent"` to `judge.status`'s `config` (#701).
