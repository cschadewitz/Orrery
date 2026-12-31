# Roadmap and current capabilities

This page is for anyone deciding what to build next or checking whether Orrery already does
something. It lists what main implements, its known limits, and the open work, with the issue that
owns each item. Issues are the source of truth: re-read one before scheduling work, and follow
[Contributing](../CONTRIBUTING.md) to change it.

Main's root version is **0.8.0** (0.9.0 is cut on `release/0.9`), wire protocol **2.106**, store
epoch **`operator-journals-v4`**. A source version is not a deployed build or a native release
verdict. Release history is in the
[changelog](../CHANGELOG.md); pending notes are in [`changelog.d/`](../changelog.d/README.md).
Older dated reviews are in the [archive](archive/README.md); this page supersedes their
classifications.

"Implemented" means the source and its tests are on main. A merged PR does not complete every
acceptance criterion on its issue.

## What main implements

| Capability | Read | Known limits |
| --- | --- | --- |
| ACP agents on local and SSH hosts; persisted role, model and per-item workflow; prompt packs | [Integrations](INTEGRATIONS.md), [agent support](agent-support.md) | Each real provider and client pairing needs its own evidence. No automatic `session/load` or ACP terminal support. |
| Seven desktop surfaces, five Plan modes, workflow drafts, visual editor, validation panel, dry run (#180–#183) | [Planning](PLANNING.md), [workflow editing](design/70-workflow-editing.md), [workflows](WORKFLOWS.md) | No run percentage or ETA, capacity scheduling or automatic Maintain. Agent cost is recorded only where a route reports it. |
| Authenticated HTTP/WS, per-operation authorization, target identity, draft isolation | [Daemon security](daemon-security.md), [connections](daemon-connection.md) | Remote listeners need explicit credentials and trusted TLS. Loopback is not identity. |
| Typed launch inputs, immutable workflow identities, built-in node validation | [Workflow inputs](workflow-inputs.md), [built-in validation](builtin-node-validation.md) | Changed content under the same version is refused for new launches. |
| Save and apply as separate steps; configuration generations; redacted launch provenance | [Configuration generations](configuration-generations.md) | Roles, defaults and assets reload for new work. Agents, hosts and providers need a restart. |
| Structured config editing, guided Request and direct launch, template and pack authoring | [Request submission](request-submission.md) | Real-agent, signed arm64 and physical first-run acceptance are separate. |
| Settings (was Config): short view with Edit YAML, one-step save and apply, Connect an agent, in-app agent sign-in, Test connection; create, rename and delete workflows and templates; Prompts tab on Workflows; Launch work on Runs (#1362–#1381, #1606) | [Connect an agent](agents/connect.md), [workflows](WORKFLOWS.md) | Windows preview-form acceptance is carried to the release candidate. |
| Agent questions: an agent can ask the person a question mid-turn (#1133, #1135, #1170) | [Agent questions](agent-questions.md) | A question is live only: it does not survive a daemon restart or the end of the turn. |
| Shared admission with durable retry receipts and retention (`orrery store retries reclaim` and `compact`, #399) | [Request submission](request-submission.md), [admission retry](admission-retry.md), [retention](admission-retry-retention.md) | Acceptance is not execution or delivery. |
| Durable gates; live permission callbacks owned by the original session | [Live input](live-input-continuity.md) | An expired callback is not a durable gate. |
| Claude through the Claude Agent SDK (`driver: claude-agent-sdk`, #1118–#1151): live session controls, typed step results, file restore, caps, prewarm, judged reads and hosts; session fork and roles as subagents | [Claude Agent SDK](agents/claude-agent-sdk.md) | Experimental flag `claude-agent-sdk`, off by default; Linux and macOS, local or SSH. The app warns that the integration is not officially approved by Anthropic. Fork and subagents are incubating. |
| Codex through its app-server (`driver: codex-app-server`, #1154–#1187): questions, steer, live controls, fork and rewind, review and command steps, usage limits, judged network hosts | [Codex app-server](agents/codex-app-server.md) | Experimental flag `codex-app-server`, off by default. Local hosts only. |
| Protected human revisions and continuation | [Revision input](revision-input.md) | No generic automatic resume. |
| Inbound MCP reads, preflight, mutations and receipts | [MCP operator](mcp-operator.md) | #594 exact-command approval is required before the Mac beta. Scope can leave out Request, plan and config operations. |
| Scoped MCP servers, skills and secret references per agent session (#335–#337) | [Secret use authority](secret-use-authority.md), [workflows](WORKFLOWS.md#secret-references) | Secrets resolve only at the execution boundary. |
| Fenced leases, claims, per-file locks with a liveness heartbeat (#103), protected history | [Protected storage](protected-execution-storage.md), [file locks](storage/file-locks.md) | Plan queues are per instance. Multi-record changes are not atomic. |
| Store contracts, optional SQLite metadata, operations dashboard and history, daemon search (#338–#341, #255) | [SQLite metadata](storage/sqlite-metadata.md), [ADR 0011](adr/0011-sqlite-metadata-graph-and-kv-deferred.md), [data model](DATA-MODEL.md) | Graph and key-value stores are deferred. |
| Checkpoint recovery with side-effect review (#357) | [Recovery](recovery.md) | Multi-record recovery needs its own evidence. |
| Opt-in owned root worktrees | [Root isolation](root-worktree-isolation.md) | Built-in local Linux host only. Shared Git metadata is not a sandbox against hostile users. |
| Windows NSIS updates, the Linux `.deb` update notice, held Mac update and recovery; automatic store carryover after a desktop update, Windows included (#947) | [Updating](UPDATING.md), [Linux install](INSTALL-LINUX.md) | Mac production updates are held until signed N/N+1 acceptance. Maintenance never installs packages over RPC. |
| Advisory daemon-host resources | [Host resources](host-resources.md), [access policy](host-resource-access-policy.md) | `orrery serve` mounts the collector on token daemons; the owner and client presets hold host telemetry; workstream counts need a bounded run index. |
| Several machines: SSH profiles, one-step server setup, watching several daemons, step delegation | [Multi-machine](MULTI-MACHINE.md), [delegation](WORKFLOWS.md#delegating-steps-to-another-daemon) | Text artifacts only; no code sync beyond an allowed `gitRef` or a pushed repository. No capacity placement (#343), host registry (#342) or budgets (#346). |
| Tailnet hosts (#1225–#1239, #1644–#1646): enroll over your own tailnet, Linux and Windows hosts, host agents and repositories, `orrery remote push-repo`, pools with drain, HTTPS ingress and saved HTTPS connections | [Multi-machine](MULTI-MACHINE.md) | Experimental flag `tailnet-hosts`, off by default. A pool picks its least-used member; it does not reserve capacity. |
| Project memory (#1387, #1393–#1402): remembered facts per person and repository, admission, consolidation | [Project memory](PROJECT-MEMORY.md), [ADR 0012](adr/0012-project-memory.md) | Experimental flag `project-memory` (#1814): off unless the owner opts in (`experimental:` in `orrery.config.yaml`); the daemon logs its warning. Stable only when the benchmark gate (#1391) passes. |
| Feedback-triggered workflows (#1852): enroll a GitHub repository once; reviews from enrolled reviewers are polled, batched per pull request and addressed by an `address-feedback` run in an owned root worktree, then published through an effect outbox | [Feedback triggers](feedback-triggers.md) | Experimental flag `feedback-triggers`: off unless the owner opts in (`experimental:` in `orrery.config.yaml`); the daemon logs its warning. Not a certified guard. `orrery serve` runs intake, batching, dispatch, recovery and publication with the flag on, and idles while no repository is enrolled. A push is published only on input-bound verify evidence (Linux with bubblewrap), which `serve` produces only with sealed verify set (`feedbackTriggers.verifyIsolation`) and offered, and only with the binding's publish token, handed to git for that push alone. One live round on a scratch repository pushed and commented as designed (2026-12-22, #1852). Stable only once a route is certified (#1026). |
| Coordinator agent (#1875): a chat coordinator in the daemon that reads freely and acts only on a person's approval or a bounded mandate | [ADR 0014](adr/0014-coordinator-agent.md) | Experimental flag `coordinator` (#1908), off by default: the owner opts in with `experimental: { coordinator: true }`, for one daemon. Reaching other daemons (linked daemons, the app relay) stays incubating behind `coordinator-remote` until the topology matrix (#1902) passes. |
| Peer collaboration (#1853, #373–#377, #1854–#1856): agents in one request find each other and exchange short, durable messages; checkpoint delivery, in-turn steering, the delegation bridge, operator inspection and cancel | [Peer collaboration](peer-collaboration.md), [ADR 0013](adr/0013-peer-mailboxes.md) | Experimental flag `peer-collaboration`, off by default: the owner opts in with `experimental: { peer-collaboration: true }`, for one daemon; the daemon logs its warning. The peer tools' stdio shim needs its own `peer-stdio-shim` opt-in. What its evidence does and does not cover, including that no run uses a real model, is listed under [Evidence](peer-collaboration.md#evidence). |
| Mobile companion (#472–#477, #1848): pair an iPhone from Settings › Devices; it reads runs and what needs attention within its scope (and short text artifacts only where the owner grants artifact bodies), gets attention alerts through a push provider, and, only where the owner allows commands, cancels runs. Gate answers stay on the desktop until a phone-safe gate format exists | [Daemon security](daemon-security.md#device-credentials), [iPhone app](../apps/ios/README.md) | Experimental flag `mobile-companion`, off by default: the owner opts in with `experimental: { mobile-companion: true }`, for one daemon; the daemon logs its warning. A phone reaches the daemon through the tailnet ingress, which needs the experimental `tailnet-https` flag. Commands stay off per phone until the owner allows them; the daemon refuses every gate answer from a phone (`phoneSafeGate`) while a phone-safe gate format is designed. The read-only phone cases of the device acceptance passed (#477, 10 cases). Not done: the accessibility pass, a reinstall check, a live denial run, signed-device acceptance of cancel, and, separately, recovery acceptance (a lost reply, a relaunch or a reconnect with a command pending). |
| Maintenance MCP contract | [Maintenance MCP](maintenance-mcp.md) | Refusal-only. No host collector, restart or management authority. |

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
| Operate Orrery safely through an MCP client | #392 outbound MCP tunnel; #594 exact-command approval (required before the Mac beta). |
| Pre-Mac preparation | #385 signing and private delivery; #416 and #469 manual and crash-surviving diagnostics (capture stays off by default). |
| Live Apple Silicon acceptance | #602 signed delivery and packaged execution; #603 live upgrades and protected-state restore; #604 diagnostics; #390 invited journeys on a physical Mac. |

Mac acceptance is a native gate: do not erase journals or reset the Keychain to get a pass.
Linux source checks and packaging config cannot prove Gatekeeper, TCC or physical usability. The
Mac bundle identity is `com.schadewitz.orrery`; Windows keeps `dev.orca.desktop`.

## Wider backlog

Grouped by primary ship-group label. "Needs" is a hard dependency recorded on the issue.

| Ship group | Issues | Order |
| --- | --- | --- |
| `ship-group:managed-fleet` | #223 host monitor; #342 managed hosts; #343 capacity and fencing; #344 drain and recovery | #342 needs #223; #343 needs #342; #344 needs #343. |
| `ship-group:usage-routing` | #345 attributable usage; #346 budgets; #347 account routing | #346 needs #345; #347 needs #346. Orrery records cost only where an agent route reports it. |
| `ship-group:github-planning` | #348 tracker contract; #349 GitHub import; #350 conflict-safe outbox | #349 needs #348; #350 needs #349. The contract, a read-only GitHub issue reader and `orrery trackers` (preview, turn on, sync) are built, incubating ([ADR 0018](adr/0018-tracker-contract.md)). Still open in #349: putting imported items in a plan, and syncing on a schedule. |
| `ship-group:ado-planning`, `jira-planning`, `linear-planning`, `beads-planning` | #351, #352, #353, #354 | Each needs #350; they can run in parallel. |

## Evidence

Keep source, review and CI evidence apart from the deployed build, transport, scope and native
candidate. A docs-only CI success may skip every runtime job. A failed run stays failed after a
fix is published. See [documentation-only review](DEVELOPMENT.md#documentation-only-review).
