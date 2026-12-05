- **agents:** the experimental Codex app-server driver (the gate route is still refused at admission) can run with
  Orrery's exec gate as each thread's only executor (`driver: codex-app-server` with
  `codexExecGate: experimental`). Orrery tells Codex of the gate with `environment/add` and a
  per-session bearer token the gate checks on every connection (the address itself carries no
  secret), waits until Codex reports it ready, and starts or resumes every thread with the gate
  as its only environment. A thread Codex reports on any other environment, the gate's
  environment disconnecting, MCP servers on this route, and an SSH host all end or refuse the
  session; nothing falls back to Codex's own executor (#1171).
