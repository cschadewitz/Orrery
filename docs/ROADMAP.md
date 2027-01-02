# Roadmap and current capabilities

This page is for anyone deciding what to build next or checking whether Orrery already does
something. It lists what main implements, its known limits, and the open work, with the issue that
owns each item. Issues are the source of truth: re-read one before scheduling work, and follow
[Contributing](../CONTRIBUTING.md) to change it.

Main carries work for the next minor release; each release is cut from its own `release/X.Y`, and the
[releases page](https://github.com/cschadewitz/orrery/releases) shows the latest. The wire protocol is
`PROTOCOL_VERSION` in [`version.ts`](../packages/protocol/src/version.ts), and the store epoch is
**`operator-journals-v4`**. A source version is not a deployed build or a native release verdict.
Release history is in the [changelog](../CHANGELOG.md); pending notes are in
[`changelog.d/`](../changelog.d/README.md).
Older dated reviews are in the [archive](archive/README.md); this page supersedes their
classifications.

"Implemented" means the source and its tests are on main. A merged PR does not complete every
acceptance criterion on its issue.

An **experimental** feature is off until the owner opts in, for one daemon, under `experimental:` in
`orrery.config.yaml` (`tailnet-hosts` also turns on `tailnet-https` unless that is set to `false`). An
**incubating** one is unfinished and only a developer can turn it on
([Workstreams](WORKSTREAMS.md)). The flags are in
[`features.ts`](../packages/core/src/features.ts); #1918 says what each needs to move on. None is
stable yet.

## What main implements

| Capability | Read | Known limits |
| --- | --- | --- |
| ACP agents on local and SSH hosts; persisted role, model and per-item workflow; prompt packs | [Integrations](INTEGRATIONS.md), [agent support](agent-support.md) | Each real provider and client pairing needs its own evidence. No automatic `session/load` or ACP terminal support. |
| Seven desktop surfaces (and Views with `agent-ui` on, Evals with `evals`, Memory with `project-memory`), five Plan modes, workflow drafts, visual editor, validation panel, dry run (#180–#183) | [Planning](PLANNING.md), [workflow editing](design/70-workflow-editing.md), [workflows](WORKFLOWS.md) | No run percentage or ETA, capacity scheduling or automatic Maintain. Agent cost is recorded only where a route reports it. |
| Authenticated HTTP/WS, per-operation authorization, target identity, draft isolation | [Daemon security](daemon-security.md), [connections](daemon-connection.md) | Remote listeners need explicit credentials and trusted TLS. Loopback is not identity. |
| Typed launch inputs, immutable workflow identities, built-in node validation | [Workflow inputs](workflow-inputs.md), [built-in validation](builtin-node-validation.md) | Changed content under the same version is refused for new launches. |
| Save and apply as separate steps; configuration generations; redacted launch provenance | [Configuration generations](configuration-generations.md) | Roles, defaults and assets reload for new work. Agents, hosts and providers need a restart. |
| Structured config editing, guided Request and direct launch, template and pack authoring | [Request submission](request-submission.md) | Real-agent, signed arm64 and physical first-run acceptance are separate. |
| Settings (was Config): short view with Edit YAML, one-step save and apply, Connect an agent, in-app agent sign-in, Test connection; create, rename and delete workflows and templates; Prompts tab on Workflows; Launch work on Runs (#1362–#1381, #1606) | [Connect an agent](agents/connect.md), [workflows](WORKFLOWS.md) | Agent, host and provider changes still need a restart. |
| Agent questions: an agent can ask the person a question mid-turn (#1133, #1135, #1170) | [Agent questions](agent-questions.md) | A question is live only: it does not survive a daemon restart or the end of the turn. |
| Shared admission with durable retry receipts and retention (`orrery store retries reclaim` and `compact`, #399) | [Request submission](request-submission.md), [admission retry](admission-retry.md), [retention](admission-retry-retention.md) | Acceptance is not execution or delivery. |
| Durable gates; live permission callbacks owned by the original session | [Live input](live-input-continuity.md) | An expired callback is not a durable gate. |
| Claude through the Claude Agent SDK (`driver: claude-agent-sdk`, #1118–#1151): live session controls, typed step results, file restore, caps, prewarm, judged reads and hosts; session fork and roles as subagents | [Claude Agent SDK](agents/claude-agent-sdk.md) | Experimental flag `claude-agent-sdk`, off by default. Linux and macOS daemons, local or SSH; Windows daemons on their own computer only (#1803, #2419). The app warns that the integration is not officially approved by Anthropic. Fork (`session-fork`, #1140) and subagents (`role-subagents`, #1141) are incubating until each is checked against the real Claude Code. |
| Codex through its app-server (`driver: codex-app-server`, #1154–#1187): questions, steer, live controls, fork and rewind, review and command steps, usage limits, judged network hosts | [Codex app-server](agents/codex-app-server.md) | Experimental flag `codex-app-server`, off by default. Local hosts only, on Linux x64 with one pinned Codex build (#1806, #1808). |
| Protected human revisions and continuation | [Revision input](revision-input.md) | No generic automatic resume. |
| Inbound MCP reads, preflight, mutations and receipts | [MCP operator](mcp-operator.md) | No outbound tunnel yet (#392). Scope can leave out Request, plan and config operations. |
| Scoped MCP servers, skills and secret references per agent session (#335–#337) | [Secret use authority](secret-use-authority.md), [workflows](WORKFLOWS.md#secret-references) | Secrets resolve only at the execution boundary. |
| Fenced leases, claims, per-file locks with a liveness heartbeat (#103), protected history | [Protected storage](protected-execution-storage.md), [file locks](storage/file-locks.md) | Plan queues are per instance. Multi-record changes are not atomic. |
| Store contracts, optional SQLite metadata, operations dashboard and history, daemon search (#338–#341, #255) | [SQLite metadata](storage/sqlite-metadata.md), [ADR 0011](adr/0011-sqlite-metadata-graph-and-kv-deferred.md), [data model](DATA-MODEL.md) | Graph and key-value stores are deferred. |
| Checkpoint recovery with side-effect review (#357) | [Recovery](recovery.md) | Multi-record recovery needs its own evidence. |
| Opt-in owned root worktrees | [Root isolation](root-worktree-isolation.md) | Built-in local Linux host only. Shared Git metadata is not a sandbox against hostile users. |
| Windows NSIS updates, the Linux `.deb` update notice, held Mac update and recovery; automatic store carryover after a desktop update, Windows included (#947) | [Updating](UPDATING.md), [Linux install](INSTALL-LINUX.md) | Mac production updates are held until signed N/N+1 acceptance. Maintenance never installs packages over RPC. |
| Advisory daemon-host resources | [Host resources](host-resources.md), [access policy](host-resource-access-policy.md) | `orrery serve` mounts the collector on token daemons; the owner and client presets hold host telemetry; workstream counts need a bounded run index (#490). Full readings are Linux only (#1819). |
| Several machines: SSH profiles, one-step server setup, watching several daemons, step delegation | [Multi-machine](MULTI-MACHINE.md), [delegation](WORKFLOWS.md#delegating-steps-to-another-daemon) | Text artifacts only; no code sync beyond an allowed `gitRef` or a pushed repository. No capacity placement (#343), host registry (#342) or budgets (#346). |
| Tailnet hosts (#1225–#1239): enroll over your own tailnet, Linux and Windows hosts, host agents and repositories, `orrery remote push-repo`, pools with drain | [Multi-machine](MULTI-MACHINE.md) | Experimental flag `tailnet-hosts`, off by default. A pool picks its least-used member; it does not reserve capacity. Windows hosts passed on one real Windows 11 machine (#2416). In 0.11.0 a Windows server's daemon stays stopped after a crash; from 0.11.1 it starts again by itself, up to five times within an hour (#2727). It is the first candidate for stable (#2448). |
| Tailnet HTTPS (#1644–#1646): a daemon's ingress behind `tailscale serve`, and saved HTTPS connections in the app | [Daemon connections](daemon-connection.md), [multi-machine](MULTI-MACHINE.md) | Experimental flag `tailnet-https`, off by default; opting in to `tailnet-hosts` turns it on too unless it is set to `false`. Only vetted Tailscale releases are accepted. No Windows hosts. |
| Project memory (#1387, #1393–#1402): remembered facts per person and repository, admission, consolidation | [Project memory](PROJECT-MEMORY.md), [ADR 0012](adr/0012-project-memory.md) | Experimental flag `project-memory` (#1814): off unless the owner opts in (`experimental:` in `orrery.config.yaml`); the daemon logs its warning. Stable only when the benchmark gate (#1391) passes. |
| Feedback-triggered workflows (#1852): enroll a GitHub repository once; reviews from enrolled reviewers are polled, batched per pull request and addressed by an `address-feedback` run in an owned root worktree, then published through an effect outbox | [Feedback triggers](feedback-triggers.md) | Experimental flag `feedback-triggers`: off unless the owner opts in (`experimental:` in `orrery.config.yaml`); the daemon logs its warning. Not a certified guard. `orrery serve` runs intake, batching, dispatch, recovery and publication with the flag on, and idles while no repository is enrolled. A push is published only on input-bound verify evidence (Linux with bubblewrap), which `serve` produces only with sealed verify set (`feedbackTriggers.verifyIsolation`) and offered, and only with the binding's publish token, handed to git for that push alone. One live round on a scratch repository pushed and commented as designed (2026-12-22, #1852). Stable only once a route is certified (#1026). |
| Coordinator agent (#1875): a chat coordinator in the daemon that reads freely and acts only on a person's approval or a bounded mandate | [Coordinator](COORDINATOR.md), [ADR 0014](adr/0014-coordinator-agent.md) | Experimental flag `coordinator` (#1908), off by default: the owner opts in with `experimental: { coordinator: true }`, for one daemon. Reaching other daemons (linked daemons, the app relay) stays incubating behind `coordinator-remote` until the topology matrix (#1902) passes. |
| Peer collaboration (#1853, #373–#377, #1854–#1856): agents in one request find each other and exchange short, durable messages; checkpoint delivery, in-turn steering, the delegation bridge, operator inspection and cancel | [Peer collaboration](peer-collaboration.md), [ADR 0013](adr/0013-peer-mailboxes.md) | Experimental flag `peer-collaboration`, off by default: the owner opts in with `experimental: { peer-collaboration: true }`, for one daemon; the daemon logs its warning. The peer tools' stdio shim needs its own `peer-stdio-shim` opt-in. Two live runs used a real Claude, one with two agents and one with five (#1856); the CI evidence uses a scripted model ([Evidence](peer-collaboration.md#evidence)). Load, reconnect and the wider fault matrix are open (#2368). |
| Lifecycle hooks (#1950): handlers the owner configures and trusts at run, step, prompt, tool-call and permission points; at a gate a hook can only make Orrery stricter | [Hooks](hooks.md) | Experimental flag `hooks`, off by default. A trusted hook runs with the daemon's own account, outside any agent sandbox. A command hook's answer counts only on Windows or on a Linux host with bubblewrap; on macOS command hooks do not run (#2073). |
| Daemon dashboard (#2002): a read-only web page each daemon can serve, and a hub that shows several daemons | [Daemon dashboard](daemon-dashboard.md), [ADR 0015](adr/0015-daemon-dashboard.md) | Experimental flag `daemon-dashboard`, off by default, and served only with `orrery serve --dashboard`. Every browser signs in. Never expose it to the public internet. Live checks on a tailnet, a local network and two real daemons are open (#2020). |
| Agent-designed views (#1963): an agent proposes a view from a fixed catalog; the person looking keeps, revises or deletes it | [Agent-designed views](AGENT-UI.md), [ADR 0016](adr/0016-agent-designed-ui.md) | Experimental flag `agent-ui`, off by default. A view shows only what its viewer may read, and nothing in it can act. In one recorded pass with three real Claude models, planted text did not change what they proposed (#2253). |
| Mobile companion (#472–#477, #1848): pair an iPhone from Settings › Devices; it reads runs and what needs attention within its scope (and short text artifacts only where the owner grants artifact bodies), gets attention alerts through a push provider, and, only where the owner allows commands, cancels runs and answers gates a workflow marks `phone: continue-or-stop`; other gates stay on the desktop. A view-only Apple Watch app shows what the iPhone sends it (#2480) | [Daemon security](daemon-security.md#device-credentials), [iPhone app](../apps/ios/README.md) | Experimental flag `mobile-companion`, off by default: the owner opts in with `experimental: { mobile-companion: true }`, for one daemon; the daemon logs its warning. A phone reaches the daemon through the tailnet ingress, which needs the experimental `tailnet-https` flag. Commands stay off per phone until the owner allows them; a phone answers only gates marked `phone: continue-or-stop` whose two routes the daemon verifies (`phoneSafeGate`), and every other gate is refused. The read-only phone cases of the device acceptance passed (#477, 10 cases). Not done: the accessibility pass, a reinstall check, a live denial run, signed-device acceptance of cancel and of Continue/Stop answers, a signed Watch build, and, separately, recovery acceptance (a lost reply, a relaunch or a reconnect with a command pending). |
| Maintenance MCP contract | [Maintenance MCP](maintenance-mcp.md) | Refusal-only. No host collector, restart or management authority. |

### Being built, off for everyone

These are on main behind an incubating flag. Do not plan on them until they are experimental.

| Work | Flag | Read | What is left |
| --- | --- | --- | --- |
| The coordinator reaching other daemons | `coordinator-remote` | [Topologies](MULTI-MACHINE.md#coordinator-topologies-incubating) | The topology matrix has to be accepted (#1902); its tailnet row is proven in CI, not on a person's own tailnet. |
| One-off workflows: the coordinator runs a graph it wrote for one task, on one approval | `one-off-workflows` | [Coordinator](COORDINATOR.md#one-off-workflows) | The check, the approval card, the start, and saving a finished graph as a workflow are in. One recorded request ran to the end with a real Claude (#2447). What promotion needs is in #2440. |
| Evals: test a workflow or prompt against a set of cases and compare versions | `evals` | [Evals](EVALS.md), [ADR 0017](adr/0017-evals.md) | Suites can be written, run, graded and compared, on the command line and in the app. A real Claude run found the weaker prompt worse and an identical one not clear (#2477). Someone new to evals has not yet tried the guide. |
| Server in Docker: signed amd64 and arm64 images, and connecting the app to one | `docker-images` | [Docker security](docker-security.md) | The flag covers the daemon and app side. The images of 0.10.0, 0.11.0 and 0.11.1 each passed acceptance on both architectures before they were published, the last two as upgrades from 0.10.0 (#1869). Pin a version tag: the floating tags (`latest`, `preview`, `X.Y`) are not published yet (#1866). A live check of the app connection is open too (#1863). |
| Planning trackers: read issues from a tracker, GitHub first, as plan items; nothing is written back | `planning-trackers` | [ADR 0018](adr/0018-tracker-contract.md) | Use on a real repository, and writing back (#350). |
| Usage ledger: what each agent turn used, and where each figure came from | `usage-ledger` | [Data model](DATA-MODEL.md#usage-ledger-modelusage-ledgerts) | Each run is recorded as it ends, and `orrery usage` sums it up on the command line. The app has no screen for it yet (#345). |
| Files from remote workspaces: open a run's files in the app, wherever its host is | `remote-files` | [Files from remote runs](remote-files.md), [Daemon security](daemon-security.md) | Files can be listed, opened, saved and kept for when their machine is away. What is left is in #2533. |
| The daemon in Rust: `orrery serve` starts a Rust program that should behave the same | `rust-daemon` | [ADR 0018](adr/0018-rust-daemon.md), [guide](../rust/README.md) | Matching the TypeScript daemon in every suite, and packaging (#2519). TypeScript stays the default. |
| Going back by itself when a Windows desktop update cannot start | `update-go-back` | [Updating](UPDATING.md#automatic-go-back-after-a-failed-update-995-incubating) | Not every stage is wired or proven on a signed installer (#995). |

Other standing limits:

- An agent's own tools can still write Orrery's files when the config directory is its workspace
  ([ADR 0009](adr/0009-permission-grants-in-a-workspace-sidecar.md)).
- Watching for pushes by outside writers is incomplete.
- A realized risk records state; it does not create a follow-up Request.
- No remote workspace synchronization, calendar or capacity planning, or autonomous Maintain.

## Open priorities

These are the owner's priorities, not dates or promises.

| Outcome | Open issues |
| --- | --- |
| Operate Orrery safely through an MCP client | #392 outbound MCP tunnel; #598 scoped reads and live revocation through the real connector. |
| Bring features out of experimental | #2448 criteria for stable, tailnet hosts first; #1918 every other flag; #1132 and #1168 the default Claude and Codex drivers. |
| Pre-Mac preparation | #385 signing and private delivery; #386 first run; #387 updates; #388 packaged tests; #416 manual and crash-surviving diagnostics (capture stays off by default). |
| Live Apple Silicon acceptance | #602 signed delivery and packaged execution; #603 live upgrades and protected-state restore; #390 invited journeys on a physical Mac, diagnostics included. |

Mac acceptance is a native gate: do not erase journals or reset the Keychain to get a pass.
Linux source checks and packaging config cannot prove Gatekeeper, TCC or physical usability. The
Mac bundle identity is `com.schadewitz.orrery`; Windows keeps `dev.orca.desktop`.

## Wider backlog

Grouped by primary ship-group label. "Needs" is a hard dependency recorded on the issue.

| Ship group | Issues | Order |
| --- | --- | --- |
| `ship-group:managed-fleet` | #223 host monitor; #342 managed hosts; #343 capacity and fencing; #344 drain and recovery | #342 needs #223; #343 needs #342; #344 needs #343. |
| `ship-group:usage-routing` | #345 attributable usage; #346 budgets; #347 account routing | #346 needs #345; #347 needs #346. Orrery records cost only where an agent route reports it. |
| `ship-group:github-planning` | #348 tracker contract; #349 GitHub import; #350 conflict-safe outbox | #349 needs #348; #350 needs #349. The contract, a read-only GitHub issue reader and `orrery trackers` (preview, turn on, sync once or on a schedule, and picking issues for a plan) are built, incubating ([ADR 0018](adr/0018-tracker-contract.md)). |
| `ship-group:ado-planning`, `jira-planning`, `linear-planning`, `beads-planning` | #351, #352, #353, #354 | Each needs #350; they can run in parallel. |

## Evidence

Keep source, review and CI evidence apart from the deployed build, transport, scope and native
candidate. A docs-only CI success may skip every runtime job. A failed run stays failed after a
fix is published. See [documentation-only review](DEVELOPMENT.md#documentation-only-review).
