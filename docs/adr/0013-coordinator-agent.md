# ADR 0013 — Coordinator agent: a daemon service that hosts a tool-only session behind an approval gate

**Status:** accepted (incubating behind the `coordinator` flag)

## Context
Orrery has no orchestrator agent. `Orchestrator` (`packages/engine/src/orchestrator.ts`) is the
deterministic run driver, the planner is an ordinary step agent, and outside agents drive Orrery
through the MCP operator server (`orrery mcp`) or the ACP facade (`orrery acp`). A person who is
not in an editor has no one to ask "what is running, why did it fail, start this again on those
three items".

Most of the parts exist separately: the operator tools and their bounds, the step session
factory, the guarded method table and its presets, live session controls, inputs, enrollment of
remote daemons, and a store journal added without a format change (the memory journal, ADR
0012). None of them is joined to a long-lived conversation with a person on the other end.

## Decision
- **One coordinator service per daemon**, so one per workspace. `CoordinatorService` is built with
  the daemon and reaches method handlers as `MethodContext.coordinator`, present only while the
  flag is on, as `MethodContext.memory` is. It keeps many threads and, by default, one live
  agent session. A thread belongs to the principal who opened it and is scoped to the daemon's
  workspace. The app talks to the coordinator on the daemon it is focused on. Not an app feature
  (the app imports only `@orrery/protocol` and `@orrery/design`, ADR 0008) and not a workflow run
  (a run that never ends does not fit the run model).
- **A thread is a journal.** One append-only log per thread, `<store>/coordinator/<threadId>.jsonl`,
  written through `JsonlLogDir` with a reducer in core, in the shape of the memory journal: a new
  directory an older Orrery never opens, so no store epoch change and no SQLite migration. The
  journal is the source of truth; an agent's own transcript is a cache. Tool arguments and
  results are kept as identifiers and digests, not bodies. A closed thread can be purged.
- **Hosting: an agent with no tools of its own.** Any agent in `agents[]` (`coordinator.agent`),
  opened through the same `SessionFactory` the engine uses, so every existing guard, secret rule
  and host check applies. Its working directory is an empty scratch directory under the store; a
  built-in profile denies every tool of the agent's own (commands, edits, reads, network, other
  MCP servers) and allows only the coordinator's; no judge, no secrets beyond the agent's own
  login. One reserved session slot outside `limits.maxAgentSessions`.
- **Transport: a stable ACP agent with a stdio tool server first.** The session's MCP servers name
  `orrery mcp --toolset coordinator`, holding a per-session capability token that may call only
  `coordinator.tools.list` and `coordinator.tools.call` for its own thread, lives in memory only
  and ends with the session. The stdio host and the token are one shared component, built by the
  peer-collaboration workstream (`orrery mcp --toolset <name>`). In-process transports (the Claude
  ACP relay, the Claude Agent SDK, Codex app-server) follow in a later phase; all of them call one
  gateway.
- **One tool registry.** The operator tool table moves to `packages/protocol/src/operator-tools.ts`
  with an effect class (read, message, mutate, run), an approval rule and an audience per tool.
  The MCP operator server and the coordinator read the same definitions; the coordinator adds its
  tools there rather than starting a second surface. Outside MCP clients get the shared tools
  under their own credential; mandates, watches and notifications stay coordinator-only.
- **The model never holds authority to act.** A read runs as the thread's owner, narrowed to the
  coordinator preset's read permissions. Any other call becomes a pending action in the journal
  and returns "waiting for approval". A person decides it with `coordinator.use` plus the
  permission the underlying method needs, and the daemon executes it as that person, with an
  optional `via` naming the thread and action on the event and the audit record. A denial is a
  tool result; an undecided action expires, never into a yes.
- **Bounded mandates.** One approved card may cover a named series: listed tools and target
  patterns, a maximum number of actions and an expiry, within `coordinator.mandates`. A mandate
  never covers publishing a workflow, answering an input, revising one, the first use of a linked
  daemon, or a daemon it does not name. Each use is still an action in the journal and the audit
  log. Mandates are visible in the thread and revocable at the next call.
- **It never answers a permission ask.** The coordinator lists inputs and can carry a person's own
  click on a decision or question card; it refuses an input of kind `permission` and never
  offers "always", so shell is never auto-allowed by construction. A turn nobody asked for (a
  watch firing) may only read and notify unless a mandate covers the call.
- **Linked daemons.** A coordinator reaches other daemons only by dialling out over a link it was
  enrolled on, through the existing `remotes:` enrollment (`orrery remote enroll <id>
  --coordinator`): host key pinned first, then a credential issued by the remote over the pinned
  connection with a new `coordinator` preset (runs, artifacts, workflows, plans and agents;
  start, control and answer; no configuration, standing rules, secrets, memory or maintenance).
  It is a separate credential generation from the delegation one, so either is revoked alone.
  Approval is given and recorded on the coordinator's daemon; the linked daemon checks the
  coordinator principal like any credential. A linked daemon one release behind offers fewer
  tools: the coordinator leaves out any tool whose method its `hello.methods` lacks.
- **App relay for the bundled daemon.** No daemon can dial the app's bundled daemon, so a remote
  coordinator reaches it only through the open app: per remote daemon, off by default, the
  app's main process forwards the methods behind coordinator tools, and an action passes only
  with an approval given in that app for that exact call. No credential leaves the computer and
  no listener is added.
- **Relations.** The ACP facade stays a separate front door for an editor; the two share engine
  and store, not a surface. The MCP operator is the same surface with different authority: an
  outside agent's writes run as its credential, the coordinator's wait for a recorded approval.
  Project memory stays the long-term memory: a thread gets the brief a step gets and may later
  search and propose, never write a linked daemon's memory. Judges, the planner and the engine's
  `Orchestrator` are untouched. In peer collaboration the coordinator joins a team as the
  principal's participant through the reserved `peers.participate` grant; live delivery to a
  running agent reuses that workstream's steer-or-checkpoint module rather than a second one.
- **Landing.** An incubating flag on `main`, `coordinator`, with fragments under
  `changelog.d/incubating/coordinator/`, in small pull requests. Nothing here breaks the store or
  the protocol: every wire change is a new method, notification or optional field, found by
  method name in `hello.methods`, and a daemon with the flag off lists none of it. Protocol
  minors 2.83 to 2.90 are reserved for it. The flag moves to `experimental` for single-daemon use
  once approvals, authoring, runs and mandates land; linked daemons stay incubating until their
  acceptance matrix passes.

## Consequences
+ The coordinator is composition: one new service, one journal, one permission (`coordinator.use`),
  one preset and one optional audit field, and no new engine path. Every call lands on a guarded
  method, so policy, claims, leases and admission stay in force.
+ Text injected into a run log or artifact cannot change anything by itself: every change is an
  action a person approves, or falls inside a mandate approved before the text was read.
+ Runs started through the coordinator are owned by the approver, so ownership checks keep working
  after the thread is gone.
− A fourth persistence shape beside run events, plan documents and memory: a thread's state is
  derived from its journal, and backup and the recovery inventory must learn the directory.
− The stdio transport hands the agent process a token it can read; it is worthless outside the
  gateway, and the in-process transports remove it later.
− Linked daemons are polled (`RemoteDaemonClient` has no push), so a watch on one lags and costs
  requests.
− Approval fatigue is a real risk; cards stay short and specific, and mandates are bounded and
  expire.
