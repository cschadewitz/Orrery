# Authoring workflows

This page is for people who write Orrery workflows and configure the agents that run them. It is
the reference for node types, routing, gates, permissions, completion, session caps, delegation
to another daemon, MCP servers, skills, secrets and templates.

Workflows are YAML or JSON files matching `WorkflowDefinitionSchema`. Check them with
`orrery validate` (errors block, warnings inform) and draw one with `orrery graph <id>`.

`orrery` is the command line desktop installs put on `PATH`
([MULTI-MACHINE.md](MULTI-MACHINE.md); `pnpm run orrery …` in a source checkout).

```yaml
id: ai-sdlc            # kebab-case, unique
name: AI-native SDLC loop
version: "1"
vars: { maxBuildAttempts: 3, buildAttempt: 0 }   # defaults; run inputs override
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }          # or an agent id, or { id: claude-local }
    template: sdlc/build              # or `prompt: |` inline
    inputs: [{ kind: spec }, { name: review, required: false }]
    produces:
      - kind: implementation
        path: ".orrery/work/{{ workItem.slug }}/implementation.md"
        validate: { requiredFields: [status, branch] }
    completion: { mode: turn-end, maxFollowUps: 2, maxAttempts: 2 }
  verdict:
    type: decision
    source: { kind: artifact, artifact: review, field: verdict }
    options: [approve, changes-requested]
  done: { type: end, outcome: success }
edges:
  - { from: start, to: build }
  - { from: build, to: verdict }
  - { from: verdict, to: done, when: "choice == 'approve'" }
  - { from: verdict, to: build, when: "choice == 'changes-requested' && vars.buildAttempt < vars.maxBuildAttempts" }
  - { from: verdict, to: done }      # default edge (no `when`)
```

## Typed launch inputs

- `inputs: {name: description}` is documentation only.
- `inputSchema` declares typed `fields` with constraints, defaults, sensitivity and an explicit
  policy for unknown fields. Schema defaults apply first, then workflow `vars`, then launch
  vars. There is no implicit coercion. Workflows without a schema behave as before.
- Call `workflows.validateInputs` before launching and pass its version and revision to
  `runs.start` (CLI: `--workflow-version`, `--expected-workflow-revision`). Admission validates
  before it creates a run or a workspace. A resumed run uses its pinned definition and inputs.
- Sensitive values go to protected execution storage, not public run or event views.

See [typed workflow inputs](workflow-inputs.md).

## Node types

| Type | Purpose | Key fields |
| --- | --- | --- |
| `start` / `end` | Entry and exit. `end.outcome` is `success` (default), `failure` or `cancelled`. | `end.message`; `start` has none |
| `agent` | Run an agent turn and collect artifacts | `agent`, `template`/`prompt`, `inputs`, `produces`, `completion`, `vars` |
| `decision` | Choose a branch | `source` (`expression`, `artifact`, `agent`, `human`, `matrix`), `options`, `defaultOption` |
| `gate` | Human approval; can auto-approve | `question`, `options`, `autoApproveWhen`, `autoOption`, `phone` ([phone gates](#phone-gates-phone-continue-or-stop)) |
| `set` | Assign run vars | `vars` |
| `loop` | Repeat a nested graph or workflow as child runs | `mode` (`while`, `until`, `forEach`), `condition`/`items`, `itemVar`, `indexVar`, `maxIterations`, `body`, `breakOnFailure` |
| `parallel` | Fan out child runs | `branches{}` or `forEach{items, body, key, dependsOn, workflow, workItemId}`, `concurrency`, `join` (`all`, `any`), `failFast` (default `true`) |
| `subworkflow` | Run a registered workflow as a child | `workflow`, `vars` |
| `custom:<kebab-name>` | Anything a plugin registers | Free-form |
| `custom:plan-register` | Decomposition artifact → plan | `artifact`, `plan`, `planName` |
| `custom:decision-matrix` | Score a `decision-matrix` artifact, record the decision, expose `choice` | `artifact`, `decision` |
| `custom:plan-schedule` | Compute the schedule → `vars.schedule` and `schedule.md` | `plan`, `artifactPath`, `policy`, `record` |
| `custom:plan-dispatch` | Run the item workflow for ready items, in dependency order; claims each item | `workflow` (default `vars.itemWorkflow`), `concurrency`, `scope` (`request`, `plan`), `leavesOnly` (default `true`), `onWaiting` (`defer`, `wait`), `pollMs` (default 5000), `waitTimeoutMs` (default 30 min; `0` waits forever), `failFast`, `policy` |
| `custom:plan-await` | In item workflows: wait for this item's `phase` dependencies | `phase`, `pollMs`, `timeoutMs` |
| `custom:jev-eval` | Plugin ([INTEGRATIONS](INTEGRATIONS.md)): ask JEV questions over input artifacts → `evaluation` artifact | `inputs`, `context`, `model`, `rubric`, `questions`, `maxStateChars`, `timeoutMs`, `onError`, `repeatable`, `produces` |

The plan nodes are described in [PLANNING](PLANNING.md).

**Common fields.** Every node takes `name`, `description` and `meta`. Edges take `label`. A
workflow takes `description`, `inputs` (informational) and `meta`.

**Defaults not shown above:** `loop.itemVar` `item`, `loop.indexVar` `index`,
`loop.maxIterations` 10, `parallel.concurrency` 4, `completion.maxFollowUps` 1,
`completion.maxAttempts` 1.

**`produces[]`** entries take `name`, `mediaType`, `required` and `validate` (`requiredFields`,
`fieldValues`, `minBodyLength`). **`inputs[]`** entries take `kind`/`name`, `fromNode` and `as`
(the alias under `inputs.<as>` in the prompt context).

**Binary deliverables.** A deliverable whose `mediaType` is not text (`image/png`,
`application/pdf`) is stored byte for byte. With no `mediaType`, common image, audio, video, PDF
and archive extensions say so (`chart.png`); any other file, `.svg` included, is text.

- It may be at most 256 MiB. A larger file is a problem the agent is asked to fix.
- It has no front matter, so its `data` is empty, and a `validate` rule on it always fails:
  `requiredFields`, `fieldValues` and `minBodyLength` are for text.
- A secret value the run was given cannot be redacted in it, so a file that holds one is refused.
  Only the plain value is found, not one the file holds compressed or encoded.
- In a prompt, `inputs.<as>.content` and `artifacts.<name>.content` give its name, type, size and
  path. The path is on the host of the step that made it.

**Field paths.** A `field` in a decision source or a validation rule reads an exact top-level
front-matter key first, then a dotted path: `answers.conflict.choice` reaches the nested value
when no key has that exact name.

**Expressions in `vars`.** Wherever a node takes `vars` (`set`, `agent`, `subworkflow`), a string
starting with `=` is an expression; anything else is a literal:
`vars: { slug: "=vars.workItem.slug", stage: "build" }`.

**Custom nodes.** A plugin executor with `validate(node)` checks its node's fields during
`orrery validate` and bootstrap, so a missing field fails before any agent turn
([EXTENSIBILITY](EXTENSIBILITY.md)). A custom type no loaded plugin registers is a warning that
its fields were not checked.

### Loop iterations

Each iteration is its own child run, but it can read artifacts from earlier finished siblings
of the same `loop` step. So a review-then-fix loop works: the builder declares
`inputs: [{ kind: review, required: false }]` and gets iteration N-1's review. The same holds for
children a plugin's `custom:*` container runs one after another.

Fan-out branches never see each other: not `parallel` branches, not `custom:plan-dispatch` item
runs (even when one starts only after another finished), and not siblings bound to different
work items. In a plan, what an item needs from its dependencies arrives in `vars.upstream`.

### Parallel fan-out

- `concurrency` bounds branches in flight. `join: all` needs every branch to succeed; `join: any`
  needs one.
- With `failFast` (default), the node stops as soon as the join is decided. Unstarted branches
  are skipped and running ones cancelled. A branch parked at a gate decides nothing; the parent
  parks with it. `failFast: false` runs every branch to the end.

A `forEach` fan-out can be a small DAG. Each field is an expression per item, with
`itemVar`/`indexVar` in scope:

| Field | Meaning |
| --- | --- |
| `key` | Stable branch key (default: the index). Resume re-attaches by it. |
| `dependsOn` | Keys that must succeed first (string or list). |
| `workflow` | Workflow to run for this item instead of `body`, when non-empty. |
| `workItemId` | The `WorkItem` this branch stands for. Its child run is bound to it. |

An item whose prerequisite failed, was cancelled or was skipped never starts: the step records
`branch.skipped` with `reason: dependency`, and `join: all` fails. A prerequisite parked at a gate
just makes its dependants wait.

**Claims.** A branch with a `workItemId` claims the item first, with an atomic compare-and-set
in the `ClaimStore`. Two fan-outs over the same items cannot both launch one. The loser is
skipped with `reason: claimed`, and under `join: all` its step fails. A run re-claims its own
branches, so resume and retry work. Claims are never released automatically.

- `orrery claims` lists who holds what, with the owner's status.
- `orrery claims release <workItemId>` frees an item whose owner finished or whose log is gone.
  Add `--force` for a run that is paused and abandoned.

A request-scoped fan-out over `custom:materialize-work-items`' `vars.leafWorkItems` looks like
this. The shipped `program.yaml` uses `custom:plan-dispatch` instead.

```yaml
dispatch:
  type: parallel
  concurrency: 2
  forEach:
    items: vars.leafWorkItems
    itemVar: workItem
    key: workItem.slug
    dependsOn: workItem.dependsOn
    workItemId: workItem.id
    workflow: workItem.workflowId   # falls back to `body` when the item names none
    body: { workflow: ai-sdlc }
```

The result has a `branches` list (`branch`, `workItemId`, `runId`, `status`, `outcome`, `ok`)
and `skipped`. `custom:plan-dispatch` publishes the same as `vars.dispatched` and
`vars.dispatchOutcome`, which `templates/program/summary.md` renders.

## Routing rules

1. Edges are evaluated in file order. The first truthy `when` wins; otherwise the first
   unconditional edge; otherwise the run fails with `WORKFLOW_INVALID`. Validation rejects more
   than one unconditional edge on built-in node types.
2. Decision and gate nodes expose `choice`. Write `when: "choice == 'x'"`, where `x` is the
   option's **id**, never its label.
3. Any node may have conditional edges, for example on `steps.build.result.data.stopReason` or
   `artifacts.spec.data.risk`.
4. Back-edges are allowed; `ai-sdlc` retries `build` that way. Bound them with vars and a `set`
   node. Use a `loop` node to repeat a whole sub-graph as isolated child runs.

## Options (`decision` and `gate`)

An option is a bare word or a record. You can mix both in one list.

```yaml
  ship-it:
    type: gate
    question: "Ship {{ workItem.slug }}?"
    options:
      - approve                        # short form: id and label are the same word
      - id: reject
        label: "Send back"
        consequence: "The build runs again from the spec."
      - id: abandon
        label: "Abandon the work item"
        consequence: "The run ends as a failure and the claim is released."
        destructive: true
```

| Field | Meaning |
| --- | --- |
| `id` | What the answer is. Used by `defaultOption`, `autoOption`, `when` edges and `human.answered`. |
| `label` | The words a person reads. Change it freely. |
| `consequence` | One clause on what the choice does. The app shows it under the label. |
| `destructive` | Safe choices sort first, then destructive ones. The first nine get number keys. If all are destructive, the first still gets `1`, but none is preselected. |

`approve` alone means `{ id: approve, label: approve }`, so older workflows need no change. A
`gate` with no `options` defaults to approve / reject.

## Human gates

`gate` nodes and `decision` nodes with `source: { kind: human }` use the `humanInput` channel in
`orrery.config.yaml`:

| Channel | Behaviour |
| --- | --- |
| `pause` (default) | The run parks (`human.requested`, `step.waiting`, `run.paused`) and the process exits with code 3, printing the request id. Parents park with their children. `orrery answer <requestId> <option>` from any process with store access appends `human.answered`, resumes the topmost run and re-attaches to the same children. `orrery answer` alone lists open questions; `orrery status <runId>` shows them too. |
| `cli` | Prompts on the terminal running Orrery. |
| `auto` | Picks the first option, or `option:`. For demos and tests. |
| ACP host (`orrery acp`) | Gates are forwarded as `session/request_permission`. |

Agent `ask` permissions cannot be parked; see [Unanswerable asks](#unanswerable-asks).

### Phone gates (`phone: continue-or-stop`)

Experimental, behind the `mobile-companion` flag (#476). A paired phone whose owner allowed
commands can answer a gate only when the workflow marks it, and only when the graph shows what
each answer does. Nothing is guessed from option ids, labels or the question.

```yaml
nodes:
  deploy:
    type: gate
    phone: continue-or-stop
    question: "Ship {{ vars.release }} to production?"
    options:
      - { id: ship, label: "Ship it" }
      - { id: halt, label: "Stop the release", destructive: true }
  publish: { type: agent, agent: deployer, prompt: "..." }
  stopped: { type: end, outcome: cancelled }
edges:
  - { from: deploy, to: publish, when: "choice == 'ship'" }
  - { from: deploy, to: stopped, when: "choice == 'halt'" }
```

Loading the workflow (and `orrery validate`) refuses a marked gate, at `nodes.<id>.phone`, unless
all of these hold:

- `phone` is `continue-or-stop`, the only shape there is.
- The gate offers exactly two options and declares no `revision`.
- It has exactly two outgoing edges. Each picks one option with exactly
  `when: "choice == '<id>'"` (single or double quotes), or has no `when` and takes the option the
  other edge does not name. Any other condition is refused, because it could send an answer
  somewhere the check cannot see.
- **Stop:** one option's edge goes to an `end` with `outcome: cancelled` or `outcome: failure`.
  The run ends there without success.
- **Continue:** the other option's edge goes anywhere else. An `end` with `outcome: success`
  counts: the run finishes past the gate.
- The gate's id is at most 80 characters. The phone shows it as the step name.

The phone never sees the question, the labels, the consequences or any prompt. It shows Orrery's
sentence, built from the workflow id, the gate's id and how long it has waited: "Let release
continue past deploy?", with **Continue** and **Stop the run**. The desktop shows the gate as
usual, with its own words, and marks it "Can be answered from your phone". An answer from the
phone is recorded as a desktop answer is: it does not resume the run. The run takes the chosen
edge when it is resumed on the desktop. An unmarked gate, including every gate of a release that
does not know `phone`, is answered on the desktop only.

## Permissions

Each `session/request_permission` is decided by the agent's policy in `orrery.config.yaml`: a
`default` and an ordered list of `rules`. First match wins.

```yaml
    permissions:
      default: ask
      rules:
        - { match: { kind: execute, titlePattern: "rm -rf|git push --force" }, decision: deny }
        - { match: { kind: edit, scope: workspace }, decision: allow }
        - { match: { kind: read, path: config/keys.env }, decision: deny }
```

A `match` can name:

- `kind`, the tool kind;
- `titlePattern`, a regular expression over the tool call title;
- `path` (exact) or `pathPrefix`. Paths match as written and relative to the workspace, so a
  rule survives a new git worktree. A call that names several files, such as a move, is decided
  for each of them and the strictest answer stands, so allowing one end does not allow the other;
- `scope`: `workspace` when every location is inside the run's workspace, `outside-workspace`
  when any is not.

`decision` is `allow`, `deny` or `ask`.

**Default policy (#140).** An agent with no `permissions:`, or with no `default:`, may read,
search, edit, delete and move inside the workspace. Everything else is `ask`: `execute`
anywhere, the network, any path outside. Orrery sees a shell command only as a title, so it cannot
scope `execute`. This depends on the agent's config, not on how the run was launched. For a
sandbox, opt out in one line:

```yaml
    permissions: { default: allow }
```

### The three layers

Rules are checked in this order; first match wins:

1. your `rules:` in `orrery.config.yaml`;
2. `orrery.permissions.json`, the sidecar that "allow always" and "reject always" write to;
3. the defaults (the in-workspace allows above, plus `think`), **only if you left `default:`
   out**.

Then `default:` (`ask` if omitted) decides anything unmatched.

- The sidecar keeps each agent's rules under its `id`. No agent can be called `__proto__`, because rules
  under that name would be lost: the config and the sidecar are refused while they hold it.
- A hand-written `deny` beats everything. Nothing a machine wrote can undo a rule you wrote
  (ADR 0009).
- **Writing `default:` turns off layer 3**, whether it is `ask` or `allow`.
  `permissions: { default: ask }` with no rules asks about everything, workspace reads included.
- Copying the defaults into your `rules:` does not restore them unchanged: it moves them ahead of
  the sidecar, where a recorded `reject_always` cannot reach them.
- `config.get` labels each effective rule with its layer (`config`, `permissions`, `default`).
- A sidecar `allow` that does not narrow anything (no `kind`; a kind and nothing else; an
  `execute` without `titlePattern`) is ignored with a warning. Orrery writes only scoped grants.
  Put wildcards in `orrery.config.yaml`.
- An unreadable sidecar turns every later `allow` into `ask` until it is fixed, so its `deny`
  rules are never skipped.

### Orrery's own files

Ahead of all three layers, and beyond any rule, an agent may not:

- edit, write, move or delete the config file, `orrery.permissions.json` or the store (`.orrery`, or
  your `storeDir`);
- read `auth/` or the store's key directories.

`default: allow` does not change this. Orrery's `fs/read_text_file` and `fs/write_text_file`
handlers enforce it too. The store's `work/` and `program/` stay under the policy, because
deliverables go there when the workspace holds the store. An agent's built-in tools do not ask
Orrery, so in a hardened setup keep the config directory outside the workspace (ADR 0009).

### Calls the agent does not ask about

An agent asks Orrery only when its own check has no answer. Once it remembers a grant (Claude's
"always allow", a rule in its own settings), that call never reaches Orrery again, so revoking a
grant in Orrery does not affect it.

For the Claude and Codex ACP adapters on the daemon's own machine, Orrery can install a
`PreToolUse` hook in the agent's sessions to close that gap (#704, #705).

> **Experimental and not guard-qualified.** No agent has passed Orrery's enforcement acceptance
> suite (#706); the support matrix gives every agent tier `none`. Acceptance runs against the
> real agents with a scripted model show the behaviour below at the pinned versions. That is
> diagnostic evidence, not a qualification, and says nothing about an agent that tries to evade
> the hook. Orrery checks the adapter, the runtime and (for Codex) the hook's installation **once,
> when the session opens**, and not again. [Agent hook coverage](agent-hook-coverage.md) lists
> the calls the hook does not see. Treat it as an extra layer, not a sandbox.

> **Codex: the IPC caveat.** The hook decides whether Codex may run a command or apply a patch.
> It does not see what an allowed command then connects to: unix sockets, local TCP ports or
> named pipes such as a session bus, a container engine, an SSH or credential agent, or a local
> server. Orrery has not verified that Codex's sandbox keeps commands away from them. When a Codex
> session opens with the hook, Orrery logs the endpoints it can see from its own daemon. That list
> is a diagnostic, not a control. When it finds none, the log says "None detected at startup;
> isolation has not been verified." Opting in does not loosen Codex's sandbox or approvals. See
> [the IPC caveat](agent-hook-coverage.md#the-ipc-caveat).

Opt in per agent with `experimental`, which acknowledges the above:

```yaml
  - id: claude
    command: claude-agent-acp
    nativeToolHook: experimental
```

| `nativeToolHook` | Result |
| --- | --- |
| omitted or `off` | No hook is installed and nothing is refused. |
| `experimental` | The hook is installed, after the checks below. |
| `on` | Refused: it is reserved for a qualified hook. Use `experimental`. |

With the hook, the agent runs it before every hooked tool call, remembered or not. The hook
decides against the same three layers, read fresh each time:

| Orrery decides | Claude | Codex |
| --- | --- | --- |
| `allow` | Nothing added; Claude's own check still runs. Orrery never allows more than Claude would. | The same; Codex's approval and sandbox still apply. |
| `ask` | Claude asks even if it remembers a grant, and the ask comes to Orrery. | **Blocked.** A Codex hook cannot pause for a person. Give the agent `rules:` for what it should run. |
| `deny` | The call does not run. | The call does not run. |

- Orrery's own files and the hook program are refused to the agent's built-in tools too, Codex
  patches included. A hook that cannot decide blocks the call.
- An allowed call whose working directory is outside the workspace is asked about (in Codex,
  blocked).
- Calls the agent's own allow rules used to let through now follow Orrery's rules, so an
  unattended run may meet new asks (or Codex blocks). Add `rules:` for them.
- Because Codex blocks asks, the plain-language rule judge does not reach Codex
  ([plain-language rules](plain-language-rules.md#codex)).

**Where Orrery allows it.** Orrery refuses a hooked session anywhere it has not tested the hook:

1. The adapter must be `@agentclientprotocol/claude-agent-acp` or
   `@agentclientprotocol/codex-acp` at a verified version, and must say so at startup.
2. The runtime must be the exact build verified with that adapter. Orrery does not trust the
   adapter's or runtime's word. It learns only which process to inspect, checks that the process
   runs under the agent Orrery started, and hashes the image it runs against the pinned digest.
   Nothing it is told to look at is executed. For Claude, a session-start hook records its parent
   before `session/new` returns; for Codex, Orrery finds the Codex `app-server` among the agent's
   processes. Verified pairs today: **adapter 0.109.1 with Claude Code 2.1.330 (linux-x64)** and
   **codex-acp 2.18.0 with Codex 0.180.0 (linux-x64)**.
3. The agent runs on the daemon's machine, on Linux x64.
4. For Codex, Orrery also checks at startup that Codex lists Orrery's hook as trusted and enabled,
   and runs the hook once as Codex will on a call it must block. It must block with a receipt
   only Orrery's hook can sign; an exit status is not proof. The probe runs in the account's login
   shell from the user database with `-c` (not `$SHELL`, not as a login shell), with the
   environment of the running Codex process, `codex-path` first on `PATH`. A login shell other
   than bash, zsh or sh is refused. A refused probe reports a fixed reason code with bounded
   numbers, never the command's output. An agent whose own `CODEX_CONFIG` sets hooks is refused.

Until the checks pass, the session is **held**: started, but Orrery answers none of its file reads
or writes and forwards none of its asks. A session that fails is refused everything it asked for
while waiting. Only the daemon's session factory installs the hook. `orrery ping` with no daemon
answering, and `orrery-daemon` delegation, refuse an agent with `nativeToolHook: experimental`
instead of starting it unhooked. Ping it through a running daemon.

**MCP servers with the hook.** Claude Code would start a session's MCP servers itself, before Orrery
checked it, and would get their commands and secrets. With the hook on, Orrery runs a Claude
agent's `mcpServers` itself and serves them over the ACP connection (MCP over ACP):

- Claude Code learns each server's name only.
- A server starts on the first request after the session's checks pass. Each request is checked
  again when sent.
- Listing tools needs a live session. A tool call needs the live prompt turn, and Orrery's rules
  decide `<server>: <tool>` (kind `other`) at that moment. A deny never reaches the server; an ask
  goes to a person as a one-time allow.
- Each call is decided again when it reaches the head of the server's queue. A request has 10
  minutes from arrival for everything it waits on: admission, a person's answer, server start and
  the policy read. One that times out starts no server.
- Other MCP requests (resources, prompts) are refused. A request ends with its turn or deadline,
  and the server is told it was cancelled. A request still queued at that point is never sent.
- A server that has not answered `initialize` within 30 seconds, is still starting when the
  session closes, or loses the agent connection, is stopped. A server that answers in a way MCP
  does not allow fails that request; one whose answer matches no request is restarted.
- Servers run without the variables Orrery withholds from the agent. Their errors reach the agent
  as a code and a short, redacted message.
- A Claude adapter without MCP over ACP is refused when the agent has servers. Codex keeps its
  servers as configured; its runtime is checked before `session/new` hands them over.

**The agent's own secrets.** A `{ secret: … }` in the agent's `env` reaches it as an environment
variable, hook or not. An agent can print its environment if asked; Orrery's logs and errors redact
the values. Delivery is one strategy (`ENV_SECRET_DELIVERY`), replaceable by a key store or broker.

**What the hook does not see** ([details](agent-hook-coverage.md)): it is not an OS boundary and
sees one call's input, not every file a command touches. In Codex, text typed into a running
command (`write_stdin`) and hosted web search never reach it, and Codex's hook runner (not Orrery)
lets a call through if the hook cannot run, which is why Orrery probes it at session open.

**Other agents.** Gemini and pi take no hook yet (#705). With `nativeToolHook: experimental` they
are refused; without it, Orrery decides only what they ask about. `orrery agents` shows an advisory
(not a guard) of settings it sees in an agent's command line and environment that let calls skip
Orrery: for Gemini CLI, YOLO or auto-edit in a trusted workspace, allowed-tools and policy flags, a
trusted workspace, the user's own Gemini home; for pi, always, because pi never asks. It reads no
settings files, so an empty advisory proves nothing.

#### Codex through Orrery's gate (`codexExecGate`, experimental, refused for now)

A second route for Codex, separate from the hook (#1026): every command, every byte typed into a
running command, every patch and every file request would go through Orrery's gate into an executor
in namespaces Orrery creates and checks. Opt in per agent, never with `nativeToolHook`:

```yaml
  - id: codex
    command: codex-acp
    codexExecGate: experimental
```

**Every session that asks for it is refused today**, before the agent starts, with each reason
numbered. Nothing falls back to the hook or to running without the gate; remove `codexExecGate`
to run the agent without it. Reasons, in order:

1. **Layout.** Orrery's config directory, its store, and the directory of a `--config` file (where
   named and, for a link, where it leads) must be outside every directory the agent may write,
   and none of those may be inside them, by resolved path. The default layout (config directory
   is the workspace) is refused: set `workspace:` outside the config directory.
2. **Host.** Linux x64, the system's bubblewrap and `unshare`, and no `/etc/codex`.
3. **The closed executor.** Stated gaps, not probed: a named pipe a program outside reads, what a
   command leaves in writable directories, and that the filter in place is not read back. A
   separate probe (`tools/codex-exec-host-probe.mjs`) checks whether a host can create the
   executor.
4. **Wiring.** Orrery does not start Codex on this route yet.

The route claims no support tier.

#### Codex through its app-server (`driver: codex-app-server`, experimental)

A second way to talk to Codex (#1154, tracking #1189), off unless the owner sets
`experimental: { codex-app-server: true }`, and then on Orrery's own machine only: instead of starting the `codex-acp`
adapter, Orrery is to start the user's installed Codex CLI as `codex app-server` and speak its
protocol directly. `command` then names the Codex native binary of a pinned version (an npm
install's `codex` command is a Node script, which Orrery does not start; see below); Orrery appends
the `app-server` subcommand after the agent's own `args`. Setup, the first-run review and what
the driver does not fix are on [its own page](agents/codex-app-server.md):

```yaml
  - id: codex
    command: /path/to/node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex
    driver: codex-app-server
```

Codex runs on the user's own `codex login`: Orrery passes the agent's environment through as
configured, sets no Codex variable of its own (so Codex reads the usual `CODEX_HOME`), never
signs in, never asks Codex to refresh a token and never reads Codex's credential files. A
Codex that needs a login and reports none is to be refused with "run `codex login`".

**It is experimental and not qualified as a guard (#1165).** The session factory opens it on
Orrery's own machine, logging for every session that the driver is experimental and not
qualified; on an SSH host (#1166) the factory still refuses it until the route is qualified, and
config rejects it on an `orrery-daemon` agent and together with `nativeToolHook`. Together with
`codexExecGate: experimental` it is the exec gate route (#1171), where Orrery's gate is each
thread's only executor; that route is refused at the gate's admission, with every reason, as on
the ACP route, and runs only on Orrery's own machine. On every session of this driver, a `CODEX_EXEC_SERVER_*` variable
(such as `CODEX_EXEC_SERVER_URL`) in Codex's environment, Orrery's own included, or as a secret
reference refuses the session before anything starts, since Codex would take its executor from
it. The factory's options for it: a session gets Orrery's permission files and protected
paths, its answerer, judge advice on commands, resume and the run's secrets (each
app-server's secret values reach the run's redaction before Orrery sends it anything), with
`on-request` and a `workspace-write` sandbox, and is refused, rather than run without, when
it is given additional directories, a judge for edits or MCP calls, or an ACP- or hook-route
option. The agent's own `mcpServers` are carried (#1163): Codex runs them for the thread, given
in `thread/start` (never on the command line, since their environment can carry secrets), and
every call, one its server marks read-only included, is asked about and decided by Orrery's
policy as `<server>: <tool>`, one time each. An MCP server in Codex's own config, or one the
thread runs that Orrery did not configure (a plugin's), refuses the session. Orrery starts Codex
with its `apps` feature off (`-c features.apps=false`), so the `codex_apps` connector server a
ChatGPT sign-in turns on is not started; a managed config that turns it on still refuses. A server that fails
to start is logged with Codex's reason and the session goes on, that server's calls failing. Nothing falls back to
the ACP adapter: to run Codex through it, remove `driver` (or set `driver: acp`, the default)
and set `command` back to the adapter (for example `codex-acp`), since `codex` itself is not an
ACP agent.
The driver claims no support tier and is not a guard.

The driver is to run only with a Codex version whose app-server protocol Orrery has pinned
(today 0.180.0): Orrery checks in the types that Codex generates
(`packages/agents/src/codex-protocol/<version>/`, written by `tools/codex-protocol.mjs`) and
refuses a session whose Codex reports another version, or whose protocol lacks a method the
session needs. The **Codex app-server protocol** workflow regenerates the types from the pinned
Codex and fails on any drift.

Orrery checks the Codex it starts against the builds it verified (#1162). Each verified version
has a SHA-256 per platform for Codex's native binary (today 0.180.0 on `linux-x64`; the ACP
route's verified pairs read the same digests). Before every start, including a restart, Orrery
resolves `command` to the file itself and hashes it through one open descriptor that must stay
unchanged while it is read (bounded in time); a file that is not a verified build for this
machine is not started, so the host reads no secret for it. A machine with no verified build is
refused before anything starts, and a close or cancel during the check starts nothing. Then,
before Orrery sends it anything, Orrery opens the image the kernel runs for its own child once
(`/proc/<pid>/exe`, the child checked to be the same before and after) and requires the inode
and digest of that descriptor to be those of the file it checked, or the process is stopped. The
version `initialize` reports must be that build's. A restart onto another build ends the
session. Nothing a process reports is executed or trusted for this.

This holds under a trusted-install assumption: the file is still started by its path after the
check, so a same-user process that rewrites or replaces it in between gets a start, with the
session's environment and secrets, before the child check stops it ahead of any thread. Starting
exactly the checked bytes is tracked in #1286.

`command` must name the native `codex` binary: an npm install's `codex` command is a Node script
that then starts the binary, and is refused (with npm, the binary is
`node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex` under the
`@openai/codex` install).

Orrery sets the thread's approval policy (`on-request`: Codex 0.180.0 refuses `untrusted` at
startup, so Orrery refuses a session asked for it before starting Codex), the reviewer `user` and
the sandbox (`read-only` or `workspace-write`; never full access) as session flags
(`codex -c approval_policy=… app-server`) and as thread parameters, then reads back what Codex
will run with (`config/read`, `configRequirements/read`, `hooks/list`), before the thread starts
and again on it. The session is refused, naming the setting and where it comes from, when:

- a `config.toml` in force (user, project, system or managed) sets the approval policy,
  reviewer or sandbox to anything else, or a managed layer overrides Orrery's value;
- managed requirements do not allow Orrery's approval policy or sandbox;
- Codex's config adds an MCP server, or Codex would run any hook (Orrery's own hook is not
  offered on this driver);
- the thread comes back with another sandbox, or one whose writable roots (the working
  directory, extra roots, `/tmp` and `$TMPDIR` unless excluded) overlap a path Orrery protects.

What Orrery verified (the three settings, the layer each came from, which layers were in force,
and whether managed requirements were present) is logged with the session. No other config
value reaches a log or an error: a setting is repeated only when it is one of Codex's known
values, and anything else is summarized. A path Orrery cannot resolve (a link it cannot follow,
a `..` segment) is refused rather than guessed. Orrery's `thread/start` names no working
directory (the app-server already runs in it), because Codex records a named directory as a
trusted project in the user's own `config.toml` when the sandbox can write it; Orrery leaves the
user's Codex profile unchanged.

Orrery reads the account and usage limits from Codex itself (`account/read`,
`account/rateLimits/read` for a ChatGPT login, and Codex's `account/updated` and
`account/rateLimits/updated`), and keeps the kind of login, the ChatGPT plan and each limit
window's use and reset time, each limit bucket (`limitId`) apart; never the email, workspace
name or credentials. A usage-limit read never overwrites an update Codex sent after the read
began. A turn Codex ends on a usage or rate limit fails with the window and its reset time named
only when what Codex reported during that turn shows exactly one window at its limit; otherwise
the failure says no single window was reported, and a reset time no date can hold is left out.

When Codex reports the account changed, new turns wait for Orrery to read it again (a prompt
cancelled or past its deadline while it waits ends cancelled, without starting a turn), the
usage limits reported so far are withdrawn (`onRateLimits(null)`), a usage-limit read begun
before is dropped unread, no usage is reported until the account is confirmed and allowed, and
turns are refused with what to do (`codex login`, or a new session) while the user is signed
out, on another account than the session started on, or the account could not be read again. An
update Codex sends while a session opens or its app-server restarts is read before the session
takes turns on it; a restart onto another account stops the session. Codex reports a user id
only for ChatGPT logins, so for an API-key (or other) login Orrery can confirm only the kind of
login, not that it is the same account, and says so in its log rather than claiming it. A
running app-server does not notice a `codex logout` run elsewhere (Codex keeps the login it
started with), so this covers what Codex itself reports.

Orrery's pre-tool hook (`nativeToolHook: experimental`, #705) has an app-server form (#1161): the
same hook, installed through Orrery's own session flags, required by the config check as the only
hook (trusted and enabled, with hosted web search off), and admitted with the same fail-closed
line and probe against each app-server Orrery starts, before any thread. Config still refuses
`nativeToolHook` on this driver, and the factory refuses the driver, until qualification. See
[agent-hook-coverage.md](agent-hook-coverage.md) for what the hook does and does not cover.
Codex's runner still lets a call through when the hook fails to run.

Codex's command and file change asks (`item/commandExecution/requestApproval`,
`item/fileChange/requestApproval`) are decided by Orrery's permission policy, as on the ACP
route: the agent's rules and sidecars, Orrery's protected paths, the run's answerer and, when
configured, a judge's command advice. An ask with several effects is decided effect by effect,
and one refused effect declines the whole ask: a command and the network access it asks for,
and each change of a patch with its own kind (an edit, an addition, a deletion, and a move
checked as the move, as a write of its destination and as a deletion of its source). A person is asked once, shown
every effect with Codex's reason, working directory and parsed command actions. A file change
is decided by the files of the change Codex started for it in that turn. A permissions ask
(`item/permissions/requestApproval`) is a grant for the rest of the turn that Orrery's one-call
policy cannot decide, so it is declined without asking anybody and granted nothing. Orrery
answers each other ask once, with `accept`, `decline` or `cancel`: never `acceptForSession`, an
exec-policy or network-policy amendment, a session-scoped grant or `strictAutoReview`, so Codex
stores nothing that would let a later call skip Orrery, and the same command asks again on its
next call and in a new thread. Orrery's own "always" answers go to its sidecar as today. An ask
that is not about the live turn, comes once Codex reported the turn complete or after it was
cancelled, writes to a running terminal (whose input the ask does not show), asks for a write
root for the rest of the session, or carries something Orrery cannot show is declined without
asking anybody; an ask still open when a person stops the turn is answered `cancel`. Codex's
legacy v1 approvals are declined, and questions and MCP elicitations are
refused (#1170). Orrery's checks read this machine's filesystem, so a command ask that does not
name Codex's `local` environment is declined without asking anybody, and when Codex connects
any thread to another environment (or reports a connection Orrery cannot read), the session
stops, or its open or restart is refused before the thread takes a prompt.

Codex's `decline` carries no message, so when a person declines an ask and writes a note beside
the answer, Orrery hands the note to the model itself (#1174): once the decline is answered it
steers the running turn (`turn/steer`, bound to that turn's id) with "A person declined …
and wrote this note: …". A turn that already ended, or that Codex will not steer (a review or
a compaction: Codex answers the steer with an error), gets the note ahead of the next prompt
instead, and keeps it until Codex accepts a turn that carries it: a prompt that is cancelled
before it starts, or whose `turn/start` Codex refuses, does not use it up. A steer with no usable
answer (it timed out, or the connection ended) may have reached the turn, so the note is not sent
again; it stays in the run log beside the answer, and the session logs the miss. A note beside an
allow is not sent. Only a live answer carries a note to the session.

A person can also send guidance into a Codex turn while it runs (#1174; the session's
`steer`): the words go in with `turn/steer`, bound to the running turn's id, as "A person sent
you this guidance while you work: …". A steer sent before `turn/start` has answered waits for
the turn's id. With no turn running, a cancelled or code review turn, or a steer Codex refuses,
the words go ahead of the next prompt the same way a decline note does, and a steer with no
usable answer is not sent again. Empty guidance, and guidance to a closed or stopped session, is
refused.

In the app, a running Codex step's Live session section has a Guidance box: its words are the
`steer` live control (`runs.controlSession`, at most 16,384 bytes). The daemon answers where the
words went (into the running turn, held for the next prompt, or sent without Codex confirming the
turn took them), and the run's log keeps that line, never the words. Guidance to a step that has
let go of its session is refused and nothing is sent. Guidance held for the next prompt is the
step's own: if the step ends without another prompt, it is dropped unsent (the log says so), so
another step handed the same pooled session never receives it.

When the app-server exits under a session, the running turn fails, an ask it raised is never
answered, and the next prompt starts a new app-server on the same thread (`thread/resume`, held
to the same checks of the thread and of Codex's config as the open; a config that no longer
holds stops the session). After three exits or
failed restarts within five minutes, waiting 0, 1 and 2 seconds before the restarts, the
session stops. A protocol error, a turn that outlives the cancel grace, or a `turn/start` whose
outcome is unknown stops the session at once. A session can also resume a thread by id: its
history is replayed as session updates, and a thread that cannot be resumed starts a new one
unless recovery is required.

A session can also branch a thread or take it back (#1175). Opened with `fork` (the source's
thread id, the fixed turn the fork keeps history up to, the source's workspace and every root it
could write, and the caller's check of authority for that history), it starts from `thread/fork`:
the new thread keeps the source's turns up to and including that turn, whatever the source did
since, and goes on independently; the source never sees the fork's turns. The caller's check is
asked for that fixed boundary three times, against authority as it is each time: before the
app-server starts, right before Codex copies the history, and before any of it is published. A
fork is refused before Codex is asked to copy anything when it names no boundary, when its
workspace is in or around any of the source's roots, when a root on either side cannot be
resolved, when the source's roots are not given, or when the check refuses; and after, with none
of the copied history published, when the roots Codex reports for the fork meet the source's, the
fork does not end at the boundary, or the last check refuses. This keeps the two workspaces
apart and nothing more: the machine's shared `/tmp` and `$TMPDIR`, which any thread may write,
are left out of the comparison and are **not** isolated between a fork and its source. A fork is
never turned into a fresh thread. A session's `workspaceRoots` are the roots
it reported at the open, and its `forkPoint` is its thread's last turn that is not running, so
read before a step's first turn it names the context the step began with. `rewindConversation`
takes the session's thread back to such a point with `thread/revert`, dropping every later turn
from what the model sees next, and counts only when Codex then answers for this thread and its
history, read back, ends right before the dropped turn; anything else stops the session. **It does
not restore files**: Codex 0.180.0 keeps whatever the dropped turns wrote (tested), so a rewind is
a conversation rewind only. It is refused while a turn runs (Codex itself would accept it), no
prompt starts while it runs, and words held for the next prompt are dropped with the turns.

### Unanswerable asks

An `ask` goes to the `humanInput` channel, or upstream when Orrery runs as an ACP agent. **An ask
nobody can answer is refused, never parked**: a permission cannot outlive its session. `pause`
cancels it; `auto` refuses it, unless `option:` names one of the agent's own option ids (the
agent's first option is usually "allow once", so taking it would defeat the policy). Either way
the agent is told `cancelled`, the tool call fails, and the run continues. The `agent.permission`
event records `ask:allow`, `ask:deny`, `ask:cancelled` or `ask:no-answerer`.

#### Claude's permission mode, settings sources and sandbox (`claudeCode`)

Orrery puts a recognized Claude session in Claude Code's `default` (Manual) permission mode
when it opens, new or loaded, and again before each prompt, and refuses its own requests to
switch it away (#1190). The Claude ACP adapter would otherwise start it in `auto`, where
Claude Code settles calls itself and they never reach Orrery's policy. Manual is not a
guarantee that every call reaches Orrery: Claude's own rules still settle calls, and the mode
is not watched during a turn. Nor is it the native hook's assurance, which covers the calls
the hook covers (see `docs/agent-hook-coverage.md`), not every call.

An agent that is the Claude ACP adapter can also narrow what Claude Code loads and where its
commands run (#1134):

```yaml
agents:
  - id: claude
    command: npx
    args: ["@agentclientprotocol/claude-agent-acp"]
    claudeCode:
      settingSources: []       # none of Claude Code's own settings files
      sandbox: on              # Bash in Claude Code's OS sandbox
```

- `settingSources` picks which of Claude Code's own settings files it reads: `user`,
  `project` (the checkout's `.claude/settings.json`, and CLAUDE.md) and `local`
  (`.claude/settings.local.json`). Leave it out for all three, as before; `[]` reads none of
  the three. Managed (administrator) policy settings are not one of them: they still load and
  still take precedence over everything else, Orrery's settings included. A
  checkout left out can no longer add rules, hooks or MCP servers Orrery did not choose. The
  adapter still reads the checkout's starting mode itself, which Orrery's Manual pin overrides,
  and leaving out `project` or `local` also turns bypass mode off.
- `sandbox: on` runs Claude Code's Bash commands in its sandbox (bubblewrap and socat on
  Linux, Seatbelt on macOS). The session fails to start if the sandbox cannot, no command may
  ask to leave it, and a sandboxed command is still asked about like any other. Sandboxed
  commands cannot write Orrery's read-only files or anywhere in its store, and cannot read or
  write its private paths (credentials, private execution and diagnostics); they can still
  *read* the store's ordinary state and Orrery's config. An agent's output reaches the store's
  work area through Claude's file tools, which Orrery's permission checks govern. It
  needs `settingSources: []`: Claude Code merges sandbox exceptions from every settings file it
  loads, so a user file's `allowWrite` or `Edit(...)` allow rules would widen it.

Both go to Claude Code in `session/new`, so Orrery refuses the session if the agent turns out
not to be the Claude adapter, rather than run it without them.

#### Claude through the Claude Agent SDK (`driver: claude-agent-sdk`, experimental, off by default)

A second way to run Claude (#1118, tracking #1153), behind the experimental `claude-agent-sdk`
feature: turn it on with `experimental: { claude-agent-sdk: true }`. The integration is not
officially approved by Anthropic and is used at your own risk (#1132). Orrery drives the Claude
Agent SDK itself against your own installed, unmodified `claude`, signed in with your own
`claude auth login`. Orrery offers no login and never reads Claude's credentials. Setup and
limits: [docs/agents/claude-agent-sdk.md](agents/claude-agent-sdk.md).

```yaml
  - id: claude
    driver: claude-agent-sdk
    # command: /path/to/claude   # optional; `claude` on PATH when left out
```

Orrery checks the executable and the login, then runs the session through the SDK (#1120): one
Claude Code process per session, with no settings files unless `claudeCode.settingSources`
lists some (`claudeCode.sandbox` applies here too, see above; the sandbox is not
available on Windows). Leave `driver` out to run Claude over ACP as before.

#### The agent's own memory (`ownMemory`, experimental)

With project memory on (experimental flag `project-memory`, #1387), Orrery switches off the memory
an agent keeps for itself between sessions (Claude Code's auto memory, Codex's memories), so
what is remembered comes from Orrery alone. `ownMemory: on` keeps the agent's own memory on
beside Orrery's; `off` is the meaning of leaving it out. Workspace instruction files (`CLAUDE.md`,
`AGENTS.md`) are read either way. With the flag off it does nothing. Which agents have a switch,
and what each session records about it, is in [agent-support.md](agent-support.md).

```yaml
agents:
  - id: claude
    command: npx
    args: ["@agentclientprotocol/claude-agent-acp"]
    ownMemory: on              # keep Claude Code's auto memory beside Orrery's
```

## Completion policies (agent steps)

| Field | Meaning |
| --- | --- |
| `mode: turn-end` (default) | Wait for the prompt turn to end, then collect. |
| `mode: artifact-present` | Poll while the turn runs and cancel it once all **required** files exist. Optional files are not watched, so all-optional deliverables behave like `turn-end` (`orrery validate` warns). One host round trip per poll, about every 1.5 s, never overlapping; a slow host is polled less often, up to 30 s apart. |
| `maxFollowUps` | "Your deliverable is missing or invalid" follow-ups in the same session before the attempt fails. |
| `maxAttempts` | Whole-step retries with a fresh session. Any node can set it; on an agent node the node-level value wins over `completion.maxAttempts`. A step is retried only for a retryable failure that cannot have acted outside Orrery. An agent step that already sent a prompt is not retried; it waits for a [side-effect review](recovery.md#side-effect-review). So for agent nodes, `maxAttempts` covers failures before the first prompt. |
| `timeoutMs` | Per-turn wall clock (default: the agent's `turnTimeoutMs`). Orrery then sends `session/cancel`. An agent that does not end the turn within `cancelGraceMs` (default 10 s) is killed and the step fails with `AGENT_TRANSPORT`. If it does end the turn, what it answered then does not count as finishing. A step with a typed result (`output`), or with no required deliverable, fails with `STEP_TIMEOUT`. Any other step is judged by its required deliverables: it completes if they are all there and valid, and otherwise gets its follow-ups and then fails with `ARTIFACT_MISSING`. |

An agent node can also set caps on the node, not under `completion`:
`limits: { maxTurns: 2, maxBudgetUsd: 0.5 }` (#1138). Claude Code enforces them itself, so only
an agent with `driver: claude-agent-sdk` takes them; a step with `limits` for any other agent is
refused before it starts. A cap hit fails the step with `AGENT_CAP_REACHED` and the usage so far.
See [Turn and budget caps](agents/claude-agent-sdk.md#turn-and-budget-caps).

## Typed step results (`output`)

An agent step can ask for its result as JSON of a given shape instead of a file (#1172). Give
`output.schema` a JSON Schema whose root is `type: object`; the agent's final answer must match
it. Orrery asks the agent for that shape, checks the answer, and records it as an artifact with
media type `application/json`, of `output.kind` (default `generic`) and named `output.name`
(default: the node id). Its fields are the artifact's data, so the next step reads them as
`inputs.<name>.data.<field>`.

```yaml
verdict:
  type: agent
  agent: { role: reviewer }
  prompt: "Review the change."
  output:
    kind: decision
    schema:
      type: object
      properties: { approve: { type: boolean }, reason: { type: string } }
      required: [approve, reason]
      additionalProperties: false
```

- An answer that is not JSON, or JSON of another shape, fails the step with `ARTIFACT_INVALID`.
  It is not asked for again: `maxFollowUps` covers `produces` files only.
- Only the Claude Agent SDK driver (`driver: claude-agent-sdk`, experimental, #1137) and the Codex
  app-server driver (`driver: codex-app-server`, experimental, #1189) can ask for a shape. On any
  other agent the step fails with `NOT_SUPPORTED` before a prompt is sent.
- Claude Code takes the schema only when it starts, so on the Claude Agent SDK driver a step with
  `output` always gets a Claude session of its own, opened with that schema and closed with the
  step, even when the agent has `sessionMode: per-run`. As for a step with `secretEnv`, the run's
  idle shared session is closed first, so the next step starts a new one. Claude Code checks the
  answer too and asks Claude again a few times; when it gives up, the step fails with
  `ARTIFACT_INVALID`.
- `output` needs `completion.mode: turn-end`: an `artifact-present` step is cancelled before its
  final answer.
- A secret value the run's sessions read is redacted before the answer is stored, as in any
  artifact. If the redacted answer no longer matches the schema, the step fails and nothing is
  recorded.
- A step can declare both `output` and `produces`; the files are collected first.
- Give every property in `required` and set `additionalProperties: false`, as above: Codex passes
  the schema to the model as a strict response format, and the answer then has no fields the next
  step does not expect.

## Code review steps (`review`)

An agent step can run the agent's own code review instead of a prompt (#1176). The step sends no
prompt: the agent reviews `review.target` in a session of the step's own whose sandbox is
read-only, and Orrery records the findings, as the agent wrote them up, as a `text/markdown`
artifact of `review.kind` (default `review`) named `review.name` (default: the node id). The
next step reads them as `inputs.<name>.content`.

```yaml
check:
  type: agent
  agent: { role: reviewer }
  review: { target: uncommitted-changes }   # or base-branch + branch, or commit + sha (+ title)
fix:
  type: agent
  agent: { role: coder }
  prompt: "Address these findings:\n\n{{ inputs.check.content }}"
  inputs: [{ name: check }]
```

- Targets: `uncommitted-changes` (staged, unstaged and untracked), `base-branch` with `branch`
  (the changes since the merge base with that branch), and `commit` with `sha` and an optional
  `title`.
- A review step sets no `prompt` or `template`, `inputs`, `produces` or `output`, and needs
  `completion.mode: turn-end`.
- Only the Codex app-server driver (`driver: codex-app-server`, experimental, #1189) runs one. On any
  other agent the step fails with `NOT_SUPPORTED` before anything runs.
- Codex's sandbox for the review is read-only for the workspace: a command that writes there
  fails, and any ask to go beyond the sandbox is declined without asking anyone, whatever the
  agent's policy says. It does not limit what the review reads, or what it writes up.
- The review session starts none of the agent's MCP servers, and reads none of the secrets only
  they use. An ordinary step of the same agent still gets them.
- A review that ends without findings fails the step with `ARTIFACT_MISSING`. A secret value the
  run's sessions read is redacted before the findings are stored.

## Command steps (`command`)

An agent step can run one command in the agent's own sandbox, without a model turn (#1180):
install, build, test or verify, under the same sandbox the agent's commands run in. Orrery's
permission rules decide the command first, as they would the agent's own command (matched by
`kind: execute` and its command line as the title). It runs only on an explicit allow: a rule
you wrote in the config or recorded in the permission sidecar, or a person's one-time allow. A
deny always wins. When the rules say ask, or the only allow is the policy's `default`, a
built-in default rule or a judge's recommendation, a person is asked; with nobody to ask, the
command does not run. (The one other way, used only by the experimental `feedback-triggers` nodes
that run a binding's own `prepare` and `verify` commands, is a grant from Orrery's own code for
exactly that argv in that one run, re-checked against the binding just before it runs; a deny
still wins, an ask with nobody to answer it is left to the grant, and any other decision refuses; a workflow cannot ask for one.) Orrery records
`{ exitCode, stdout, stderr }` as an `application/json` artifact of `command.kind` (default
`command`) named `command.name` (default: the node id), which the next step reads as
`inputs.<name>.data.exitCode` and so on.

```yaml
test:
  type: agent
  agent: { role: coder }
  command: { run: [pnpm, test] }      # argv: no shell unless you name one, e.g. [sh, -c, "..."]
```

- `run` is an argv vector, taken literally: no templating, and no shell unless it names one.
- A command that is not allowed fails the step with `COMMAND_DENIED`, before it runs. One that
  exits non-zero fails the step with `COMMAND_FAILED`, after its output is recorded. Neither is
  run again: the command may have changed the workspace.
- A command step sets no `prompt` or `template`, `inputs`, `produces`, `output` or `review`, and
  needs `completion.mode: turn-end`. `completion.timeoutMs` (or the agent's `turnTimeoutMs`)
  bounds it, and a cancelled step stops it. The stopped step's `agent.turn.completed` says
  `cancelled` when the agent confirmed the command ended, or `cancelled:unconfirmed` when it may
  still be running, in which case nothing more runs on that session.
- Each stream keeps at most 1 MiB. A secret value the run's sessions read is redacted before the
  output is stored.
- Only the Codex app-server driver (`driver: codex-app-server`, experimental, #1189) runs one, with
  Codex's `command/exec` in the sandbox Orrery checked when the thread started. On any other agent,
  and on the exec gate route (`codexExecGate`, #1171), where `command/exec` would bypass Orrery's
  gate, the step fails with `NOT_SUPPORTED` before anything runs.

## Dry runs of agent steps

A [dry run](design/70-workflow-editing.md#validation-and-dry-run) of a draft calls no agent, runs no
command and reviews nothing. Each agent step still records its artifacts, so the steps after it can
read them (#1809). A caller of `workflowDrafts.dryRun` can give their text in
`fixtures.agents.<node id>.artifacts`, by artifact name; the rest are placeholders.

| Step | Name in the fixture | Fixture text | Placeholder |
| --- | --- | --- | --- |
| `produces` | the entry's `name`, else its `kind` | the file's content | a document that passes the entry's `validate` |
| `output` | `output.name`, else the node id | JSON that matches `output.schema` | JSON shaped by `output.schema` |
| `review` | `review.name`, else the node id | the findings | one sentence that says nothing was reviewed |
| `command` | `command.name`, else the node id | JSON `{ exitCode, stdout, stderr }`, each optional | exit code 0 and one sentence that says no command ran |

```yaml
agents:
  verdict: { artifacts: { verdict: '{ "approve": false, "reason": "No tests." }' } }
  test: { artifacts: { test: '{ "exitCode": 1, "stderr": "2 tests failed" }' } }
```

- A fixture that breaks the step's rules fails the step with `DRY_RUN_FIXTURE_INVALID`. A command
  fixture with an exit code other than 0 fails it with `COMMAND_FAILED` after its output is
  recorded, as a live command does.
- The placeholder for a typed result takes each property's `default`, `const` or first `enum`
  value, else `true`, the number nearest zero that fits, or the text `dry-run`. When it cannot find
  a value that matches (a string with a `pattern`, for example), or only one over 65,536 characters
  as recorded or nested more than 64 levels deep, the step records no result and the
  report's assumptions say so. Give a fixture, or set a `default` in the schema.
- When a step's `output` has the same name as one of its `produces` entries, the fixture is for the
  `produces` entry.
- The editor's **Dry run** panel sets choices only, so there every one of these is a placeholder.

## Usage holds (`usageLimits`)

A workflow can hold an agent step before it starts while its agent's login is low on usage
(#1179). With `usageLimits.holdBelowPercentLeft`, each agent step (a code review step too) first
checks the usage windows its agent last reported. When a window has less than that share left,
the step is held and the person is asked, as at a gate:

```yaml
id: refactor
name: Refactor
usageLimits:
  holdBelowPercentLeft: 20   # hold while any window of the agent's login has under 20% left
```

- The question names the window, how much is left and when it resets. **Start the step now**
  (`start`) starts it; **Stop the step** (`stop`) fails it with `CANCELLED`, and it is not retried.
  A run in pause mode parks on the question and asks once: the resumed attempt takes the answer,
  before it looks at the usage again (a stop holds even when the window has reset meanwhile). The
  answer serves only the next attempt of that step, for the same agent and threshold.
  An unattended run (`humanInput: auto`) answers `start`, as it passes a gate.
- The limits are the last ones the agent's sessions reported, kept for the agent (the Agents
  surface shows them on its card). Only the Codex app-server driver reports them today, and only
  for a ChatGPT login (an API key has no usage windows). An agent that has reported none, or a
  window whose reset time has passed, holds nothing; the first step after the daemon starts is
  never held, since no session has reported yet.
- The hold reads; it never changes the account, buys credits or picks another agent.

## Agent session caps

Nothing limits how many sessions a daemon opens unless you set a cap. Three optional caps bound
the whole daemon (#873):

```yaml
limits:
  maxAgentSessions: 6        # every agent session this daemon holds open, across all runs
  agentSlotWaitMs: 3600000   # optional: fail a step that waited an hour for a slot
hosts:
  - { id: box-b, type: ssh, host: box-b.example, maxSessions: 3 }   # sessions on that host
agents:
  - { id: claude, command: claude-code-acp, maxSessions: 2 }        # one provider/account
```

1. **Unlimited by default.** A cap applies only when written, as a positive integer.
2. **Slots.** Opening a session takes one slot from every cap that applies. The slot returns only
   once the agent process is confirmed gone: after the step, at the end of the run for `per-run`
   sessions, after a failed open once its process exited, or after a dropped connection is
   cleaned up. A queued open never starts beside a process still shutting down.
3. **Waiting.** Runs are admitted at once. A step without a slot waits before spawning anything,
   with `step.waiting`, `on: agent-slot` and a detail such as
   `waiting for an agent slot: 3 of 3 in use on host box-b`. `orrery plan explain <slug>` shows it.
   Cancelling removes the step from the queue. A daemon restart loses nothing.
4. **Order.** Plan steps by plan priority, others by age, the two sides by age. A step for a
   different host or agent is not held up by a full one.
5. **Live config.** Caps are re-read each time, so raising one releases waiters at once.
6. **Impossible waits fail.** When a cap is full only of `per-run` sessions of the waiting step's
   own run, no slot can return. The step fails at once with `CONFIG_INVALID`, naming the cap and
   agents. Raise the cap or make those agents `per-step`.
7. **Possibly endless waits do not fail.** When slots are held by runs above the step, or by runs
   whose children wait in the queue, the wait reason adds "it may never be granted". Only
   `limits.agentSlotWaitMs`, if set, fails such a wait, with `STEP_TIMEOUT`.
8. **Remote caps (#884).** A `type: orrery-daemon` agent is also held to its remote daemon's
   `limits.maxAgentSessions`, as its `hello` reports it. Until a remote has answered once since
   startup, its cap is taken as 1. The remote also enforces its cap, which bounds several parents.
9. **Unconfirmed exits.** A slot whose process exit cannot be confirmed stays held; `agents.list`
   reports `teardownUnconfirmed` and the log warns.
10. **Cancel wins.** A step cancelled while waiting, or after getting a slot but before opening,
    spawns nothing and returns the slot.
11. **Reporting.** `hello` reports the daemon cap, open sessions and queue depth. `agents.list`
    adds per-agent and per-host caps and use.

## Delegating steps to another daemon

An agent of `type: orrery-daemon` starts no process. It hands each step to another Orrery daemon,
which runs a named workflow as one of its own runs (#883). The remote is reached over SSH through
the same tunnel as the app's SSH profiles (#874), with typed fields only and no ssh config file. A
remote takes delegated steps only once enrolled, and only over the enrolled host keys with the
enrolled credential. [Running across machines](MULTI-MACHINE.md) compares the options.

```yaml
remotes:
  - id: build-box
    name: Build box
    destination: ci@build-box.example     # user@host
    identityFile: /home/me/.ssh/id_ed25519
    # sshPort, jump: {destination, sshPort, identityFile}, remotePort (default 6722)
agents:
  - id: remote-builder
    type: orrery-daemon
    profile: build-box                    # a remotes[].id
    workflow: build                       # the workflow the remote daemon runs per step
    # promptVar: prompt                   # the remote workflow variable the task arrives in
    # gitRef: refs/heads/release/0.8      # a full branch or tag the remote allows (below)
    roles: [builder]
```

### Enrolling a remote

```sh
# on build-box: its host key's fingerprint
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
# on this machine
orrery remote enroll build-box --host-key SHA256:...    # plus --jump-host-key for a jump host
```

1. **Host keys.** Enrollment trusts a key only if it is pinned in
   `auth/remotes/<id>.known_hosts` (`.jump` for a jump host) or matches a fingerprint you give.
   Any other key is refused before anything is sent.
2. **Credential.** With none saved, the remote's own CLI issues one over the verified ssh:
   `<serverCommand> auth issue delegate-<this workspace id> --preset client --workflow-scope
   <each delegated workflow>` (plus `--config <serverConfig>` when set). It may start only those
   workflows and see only its own runs. It is saved as `auth/remotes/<id>.<credential id>.token`,
   readable only by this user. Enrolling again reuses it while route and host keys are unchanged;
   `orrery remote enroll <id> --issue` replaces it. The ssh login must be able to run
   `remotes[].serverCommand`: `orrery` for a 0.9.0 or later server. Omitted, it is `orca`, the <!-- rename-keep: the legacy default command -->
   CLI's name before 0.9.0, which on Ubuntu Desktop is the screen reader, so always set it.
3. **Checks.** Before saving, enrollment checks that the remote takes delegated runs and that the
   credential can start every delegated workflow. An issued credential must be scoped to exactly
   those workflows and its own runs; one that no longer fits is replaced.
4. **Record.** Enrollment pins the keys and writes `auth/remotes/<id>.json` last, naming the
   remote's workspace, principal and credential id (never the secret). A failed or interrupted
   enrollment leaves the previous one in use.

A workspace the desktop app set up in first-run refuses `orrery remote enroll`, because only the
daemon the app launched may write it. Enroll there from the app's Settings surface, under
**Remote daemons**: the app's daemon runs the same enrollment through `remotes.enroll`, with
the same lock, checks and files ([#1206](https://github.com/cschadewitz/Orrery/issues/1206),
[multi-machine setup 4](MULTI-MACHINE.md#4-a-parent-daemon-delegating-to-remote-daemons)).

Rules around enrollment:

- One enrollment per remote at a time (`auth/remotes/<id>.json.lock`). A lock whose process on this
  host is gone is taken over. Any other counts as in use: also one that cannot be read, that
  names nobody, or that has the process id of the daemon itself, which a restarted container can
  leave. If no enrollment is running, remove that file. Two containers that share both a host name
  and this folder cannot judge each other's locks, so enrolling from both at once is not
  supported. None runs while delegations to that remote are in progress; one whose run here has
  ended does not count.
- A delegated step that starts during an enrollment waits for it. If the record it was about to
  use was replaced, the step is refused with nothing sent and can be retried.
- Each file is flushed with its directory, so the order survives a power loss. Windows cannot
  flush a directory, so there enrollment does not issue credentials; save one by hand.
- Every issued credential has a unique label and is listed in
  `auth/remotes/<id>.json.pending-revoke` before the request and before a newer enrollment
  replaces it. A listed credential is revoked only on the daemon that issued it, over the same
  route and keys, once that daemon lists the label. Anything that cannot be proven or revoked
  stays listed with a reason and a warning; the next enrollment retries. Otherwise run
  `orrery auth revoke <credential id>` on that daemon and remove the entry.
- Enroll again after replacing the credential, or after the remote's workspace or host keys
  change on purpose (delete the old `known_hosts` file first for new keys).

To use a hand-issued credential, save it, then enroll as above:

```sh
# on build-box, in the remote daemon's workspace
orrery auth issue parent-daemon --preset client --json > build-box.token
# on this machine
install -m 600 build-box.token auth/remotes/build-box.token   # or set remotes[].credentialFile
```

From then on, a delegated step opens SSH trusting only the enrolled keys, sends the bearer only if
the credential file still holds the enrolled credential, and admits nothing unless the remote names
the enrolled workspace and principal.

### How a delegated step runs

- **One remote run per task.** The rendered prompt (without Orrery's deliverable instructions) goes
  to the remote workflow's `prompt` variable. The run is admitted with `runs.admit` under a key
  derived from this run and the step's first attempt. A receipt is written under the store's
  `delegations/` first, bound to the enrollment, target and workflow; after re-enrollment or
  retargeting, an old receipt is never acted on. A retry or restart reads the receipt: it resends
  the same key while the answer is unknown, follows an admitted run, brings back artifacts of one
  that succeeded, and starts new work only once the earlier run is known to have failed or never
  been admitted.
- **Protected values stay protected (#363).** If the task holds a value this run protects (a
  `sensitive` input or a secret read for the run), the admission names the prompt variable in
  `sensitiveVars` and sends each value in `protectedValues`. The remote stores the prompt
  encrypted and redacts each value in run views, events, notifications, logs and served artifact
  bodies. The value stays in bytes the agent wrote.
  - Only a remote whose `hello` lists both fields in `admitFields` (protocol 2.11) gets such a
    task. Each admission opens its own connection, checks `hello` names the enrolled workspace and
    lists both fields, and admits on that same connection. Otherwise: reason `protocol` (fields
    missing) or `scope-changed` (other or no workspace). A broken connection restarts the
    attempt with a new check.
  - An artifact that held a protected value comes back redacted. The remote's `maxBytes` applies
    to the redacted body. The copy is checked against the size and digest the remote reports;
    that proves it arrived intact, not that redaction was complete.
  - Detection matches values as they appear in the task. A transformed value (encoded, split) is
    not recognised. Keep sensitive inputs out of delegated prompts where you can.
- **The work belongs to the remote daemon.** It shows in that daemon's run list, owned by the
  credential's principal.
- **Origin.** A remote whose `hello` lists `origin` in `admitFields` (protocol 2.6) records this
  daemon's workspace id, parent run and step as the run's `origin`. The origin is what the
  principal stated; the principal is what the remote authenticated. A step whose earlier
  admission stated an origin is refused (reason `protocol`) by a remote that no longer takes it.
- **Progress** from the remote shows as the step's agent output.
- **Remote gates are asked here** and answered back. Free-text remote questions are answered on
  the remote.
- **Cancel** cancels the remote run and never starts one. So does the turn timeout
  (`turnTimeoutMs`, default 30 minutes). If cancelled while an admission's answer is unknown, the
  key is fenced (`admissions.fence`) so no late admission can start a run. A cancel is done only
  once the remote run is seen ended.
- **Dropped connections reattach** using the stored run id and log position, until the turn's
  deadline. An answer given to a remote gate while the connection is down is sent when it returns.
- **Work an ended run left behind is stopped later.** If this daemon's run ended while the remote
  could not be reached (cancelled, timed out, or its credential was refused), the daemon keeps
  trying to cancel the remote run, first every few seconds and then at most every 5 minutes, also
  after a restart. It uses the enrollment on file, so after a revoked credential it goes on once
  you enroll again for the same workspace under the same credential name. A `client` credential
  with another name cannot see that run: cancel it on the remote, and check there before you
  assume that the work and its cost have stopped.
- **Artifacts come back** when the remote run succeeds. Each `produces` entry is matched to an
  artifact of the remote run's succeeded steps by `name` (or `kind`), checked against the
  remote's size and sha256, and written where the step collects it. A binary one comes back with the
  incubating flag `remote-files` on at both daemons ([below](#files-from-a-delegated-run-2543)).
- **Typed failures.** `DELEGATION_REFUSED` (not retried): refused credential, incompatible
  protocol, a daemon that admits no runs, unknown workflow, not enrolled, wrong credential, wrong
  workspace or principal, changed host key, failed SSH sign-in. `AGENT_TRANSPORT`: unreachable.
  `DELEGATED_RUN_FAILED`: the remote run ended without success; its error is in the step's
  details.
- **Not supported yet:** `secretEnv` on a delegating step.

### Files from a delegated run (#2543)

With the incubating flag `remote-files` on at both daemons, more than text comes back:

- **Binary artifacts.** One that a `produces` entry with a `mediaType` asks for is read in pieces and
  written where the step collects it, only once its sha256 is the one the remote recorded. This
  daemon's size limits and its search for protected values then apply, as to any agent's output.
  After a dropped connection it goes on at the piece it was at. When the remote sends nothing new for
  five minutes the step fails (`AGENT_TRANSPORT`), and a retry reads the finished run's file.
- **Pictures and recordings** the remote run's agents returned are copied into this daemon's store and
  named in the step's log under ids of its own, with the limits of a local step's. One that does not
  arrive within a minute, or within a minute of the remote run's end, is left out, and the log says so.
- **The remote's workspace.** A file of the delegated step's workspace is read from the remote, in the
  run that attempt followed, by whoever may read a local step's: see
  [Security](daemon-security.md#a-file-of-a-step-another-daemon-ran-2543). This needs `files.read` on this
  daemon's credential at the remote. An enrollment from before the flag was on there does not have it:
  run `orrery remote enroll <id> --issue` again, with `ORRERY_INCUBATING=remote-files` in the environment
  of the `orrery` command on the remote.

A remote that is older, or has the flag off, sends text as before. The step's output has the note that a
binary artifact was not brought back, and why. Only the daemon a step was handed to is asked: a file
that is on a third one, because the remote handed work on, is not brought to view here.

### Working from a named git ref

With `gitRef`, each remote run works from that full branch or tag name (`refs/heads/feature/login`,
`refs/tags/v1.2.0`). Short names and commit ids are refused. The remote checks the ref, fetches it
from `workspace.fetchRemote` (default `origin`), and gives the run its own checkout, recorded as
`workspace.rootProvisioning` (`ref`, `baseCommit`). A retried or resumed run keeps that commit.

Choosing a ref is the remote administrator's decision. A `runs.admit` grant never lets a caller
pick one. The remote lists allowed refs in `workspace.allowedRefs` (full refs or prefixes ending
in `/*`); every other ref is refused, and all are refused when the list is empty. It also needs a
workspace that gives each run its own checkout:

```yaml
# the remote daemon's config
workspace:
  provider: git-worktree
  repo: /srv/checkouts/app
  isolateRoots: true          # each root run gets its own worktree (local Linux host)
  allowedRefs:                # the refs a delegated run may name; none by default
    - refs/heads/main
    - refs/heads/release/*
  # fetchRemote: origin
```

- **Exact ref.** The remote looks the ref up under exactly its name (never Git's suffix matching),
  remembers the object (the tag object for an annotated tag), fetches only that ref into a
  run-private ref, and refuses if the fetched object differs. The admission keeps that object, so
  creating and recovering the run use it without looking the ref up again.
- **A moved ref (#956).** If the ref moved before the run was created, admission ends with
  `GIT_REF_MOVED`. That is final for the idempotency key, even if the ref moves back. The step
  fails with `DELEGATION_REFUSED`, reason `git-ref`; a retry admits again under a new key. The
  refusal is stored with the reserved run's write-once record, so an older worker never creates
  that run. If the worker cannot record it, it answers a reconcilable failure instead.
- **An expected object (#1852).** A caller that knows which commit it means sends it as
  `expectedGitRefObject` with the ref (protocol 2.78, listed in `hello.admitFields`). Admission
  then ends with `GIT_REF_MOVED` unless the ref names exactly that object when it is checked,
  final for the key like any moved ref. Without it, admission pins whatever the ref names then.
- **A quiet fetch.** No remote-tracking refs, pruning, `FETCH_HEAD`, tags, submodules or automatic
  maintenance. No prompts (no terminal, askpass or credential manager; batch-mode SSH unless
  `core.sshCommand` is set). Deadlines: 30 seconds to list, 2 minutes to fetch.
- **A safe checkout.** Prepared outside any agent sandbox: no hooks, no fsmonitor, no submodule
  recursion, every filter driver off. Git LFS files arrive as pointers.
- **Delegation never pushes.** The ref must already be on the remote. (The experimental feedback
  triggers' publisher is a separate actor that may push a tested candidate to an enrolled pull
  request's own branch, only on input-bound verify evidence and with the binding's publish token. See [feedback triggers](feedback-triggers.md).)
- **Refusals.** Another workspace provider, a disallowed, unknown or short ref, or a failing fetch
  fails the step with `DELEGATION_REFUSED`, reason `git-ref`, before admission. A remote whose
  `hello` does not list `gitRef` in `admitFields` (before protocol 2.7) is refused with reason
  `protocol`.

## MCP servers and skills for agent steps

Orrery can give an agent session **outbound** MCP servers (in ACP `session/new`) and **skills**
(#335). This is unrelated to Orrery's **inbound** MCP interface (`orrery mcp`,
[MCP operator](mcp-operator.md)).

Define each server and skill once in a catalog, then select at four scopes, each applied over the
one before:

```yaml
capabilities:
  mcpServers:                       # the catalog: id -> definition
    github: { command: github-mcp-server, args: [stdio] }
    db: { command: db-mcp }
  skills:
    review-checklist: { path: skills/review-checklist, version: "3" }   # relative to this file
  workspace:                        # workspace scope: what every agent starts with
    mcpServers: { enable: [github] }
agents:
  - id: claude
    command: claude-code-acp
    mcpServers: [{ name: notes, command: notes-mcp }]   # legacy inline form, still on
    capabilities:                   # agent scope
      mcpServers: { available: [db] }   # off by default; a workflow or node may turn it on
```

```yaml
# a workflow
capabilities:                       # workflow scope, for every agent step in this file
  mcpServers: { disable: [notes] }
nodes:
  migrate:
    type: agent
    agent: { role: builder }
    capabilities:                   # node scope, for this step only
      mcpServers: { enable: [db] }
```

### Selection rules

- A selection is `replace: [...]`, or `enable` and/or `disable`. `replace` cannot be combined with
  the others.
- The config scopes (`capabilities.workspace`, `agents[].capabilities`) may list `available`:
  off by default, but a workflow or node may turn it on.
- **A workflow or node never grants more than the config permits.** It may enable only what the
  workspace or agent scope enabled or made `available`; an agent-scope `disable` or `replace`
  removes that. Anything else fails before the run, naming the field, for example
  `workflow.nodes.migrate.capabilities.mcpServers.enable[0]: ... agent 'claude' is not permitted to use it`.
- Unknown ids, duplicates, an id in both `enable` and `disable`, and a legacy inline server named
  like a catalog entry are errors at the field that caused them. Config scopes are checked at
  load; workflow and node scopes at validation and again at launch.
- **Legacy `agents[].mcpServers` still work**, as if enabled at the agent scope. Workflows and
  nodes can `disable` one by `name`.
- **One resolver decides**, used by validation, the launch preview, the launch record and session
  open. The preview lists every agent step (nested ones under qualified ids such as
  `review-loop::review`) with each server's and skill's id and deciding scope (`source`), plus a
  skill's version and digest. Never a command, argument or environment value. A nested graph uses
  its workflow's scope; a `subworkflow` uses its own workflow's.
- **Who decides.** The workspace and agent scopes are in `orrery.config.yaml`, which needs config
  authority. A role override picks another configured agent, whose ceiling then applies. The host
  is the agent's configured `hostId`; a run cannot move it.
- A `per-run` session is reused only by steps with the same set.

### When a catalog server is delivered

The agent's own inline `mcpServers` are delivered as configured. A catalog server reaches a
session only when, at that session open (#337):

1. **One** current credential of the run's owner has `capabilities.use` with a grant covering the
   step's whole set, each server as defined now, on the agent's host and endpoint
   (`orrery auth issue <principal> --mcp-server github@local`, or `--mcp-server '*'`; the `owner`
   preset grants all). Grants on two credentials do not combine. A grant does not follow a server
   redefined to another command or a host id moved to another machine. The decision is asked
   again after a slot wait, right before `session/new`, and before every prompt. A `per-run`
   session refused there is closed.
2. The command resolves on the **agent's host** to an executable regular file, and the agent gets
   that absolute path. Over SSH that is one `command -v`. Orrery never installs a server or tries
   another host.

Otherwise the step is refused before anything starts, naming step and server. A run with no
recorded owner, or a daemon with no use decision, refuses catalog servers at launch.

What a named grant covers:

| Part | Rule |
| --- | --- |
| Executable | Only a **trusted executable**, checked on the agent's host at every delivery: an absolute, canonical path (no symlink, `.` or `..`, no extension appended, no `PATH`), an executable regular file, owned with every parent directory up to `/` by root or the agent's account, writable by neither group nor others, with no ACL. Anything else (under `/tmp`, a symlinked `/bin/...`, a group-writable `/usr/local`, any Windows host) needs `'*'`. Bare names and relative paths need `'*'`; `orrery auth issue` refuses a named grant for them. |
| Arguments | Passed exactly as configured and pinned by the grant. |
| Environment | The server's `env` is pinned, with secret references read on the agent's host under `secrets.use`. Anything else is inherited from the agent process; Orrery does not control that. |

A present executable does not prove the server works; the agent starts it over stdio.

**Availability is not permission.** Orrery decides which servers a session gets and evaluates the
[permission requests](#permissions) the agent sends. MCP calls an agent makes without asking are
between it and the server. Nothing in a skill grants anything.

### Skills

A skill is a directory or single file on the daemon's machine. Orrery never fetches or installs one.

- **Identity:** catalog id, the author's `version` label, and a content digest (`sha256:` over each
  file's relative path, size and bytes). Symlinks inside are refused.
- **Pinning:** set `digest: sha256:...` on the entry. A skill that no longer matches is refused,
  and the error shows the digest found. A step whose skill changed since launch is refused.
- **Delivery (#337):** in the prompt, not through any file system. Every prompt the step sends
  starts with each skill file as an ACP `resource` block, inline, named
  `orrery-skill://<id>/<file>?digest=<sha256:...>`. Skills reach SSH hosts the same way.
- **Grant:** the run owner's single credential with `capabilities.use` must cover servers and
  skills together. A named skill grant pins the digest (`orrery auth issue <principal> --skill review`),
  so an edited skill needs a new grant. `--skill '*'` and the `owner` preset cover all skills.
  Wildcards are per kind. The decision is asked again before every prompt.
- **Reading:** once at session open, hashed over exactly the bytes sent. The path is resolved once;
  every parent directory must be changeable only by root or the daemon's account (sticky
  directories like `/tmp` are fine). The walk uses open descriptors and never follows symlinks, so
  it needs a Linux daemon; elsewhere only single-file skills work, and none on Windows.
- **Budget per step:** 256 KiB in total (content plus each naming block) and 64 files and
  directories. Files must be UTF-8; a leading byte-order mark is kept.
- **Agent support:** the agent must report `promptCapabilities.embeddedContext` at `initialize`.
  Otherwise it is refused before `session/new` configures any MCP server, and the step fails. Orrery
  never drops the skill or pastes it as plain text.
- **A skill is instructions, not authority.** Orrery cannot stop an agent loading its own skills
  (for example from the user's home); those are not shown as selected.

## Secret references

An agent's `env`, or an MCP server's `env`, can name a credential instead of holding it (#336):

```yaml
secrets:
  github-token: { host: local, provider: env, name: GITHUB_TOKEN }    # the daemon's environment
  db-password:  { host: build-box, provider: file, path: /etc/orrery/db-password }
agents:
  - id: claude
    command: claude-code-acp
    env:
      GITHUB_TOKEN: { secret: github-token }
      LOG_LEVEL: info                       # a literal, as before
    mcpServers:
      - name: github
        command: github-mcp-server
        env: { GITHUB_PERSONAL_ACCESS_TOKEN: { secret: github-token } }
```

- **Delivered only under a grant.** At every session open the daemon asks whether the run's owner
  (the root run's recorded starter) may use each secret, with its provider, on its host, from
  their credentials as they are now. One credential must cover the whole use, the run's workflow
  included. Grant with `orrery auth issue <principal> --secret github-token@local` (repeatable) or
  `--secret '*'`. The `owner` preset (used by the local bootstrap credential) grants all; no other
  preset grants any. A denial fails the step before anything is read, with `reason: unauthorized`.
  - Standalone mode (no credentials file): the verified OS user owns the config and its secrets.
  - `orrery serve --unauthenticated-loopback`: every local run may use every reference.
  - A direct `orrery run` with `--cwd` or `--agent`/`--model` records no owner and cannot use
    references. `agents.ping` never starts an agent that uses one.
  - See [secret use authority](secret-use-authority.md).
- **Only the location is configured.** `provider: env` reads a variable from the host's
  environment (the daemon's locally; the remote login shell's over SSH). `provider: file` reads an
  absolute path whole, dropping one trailing newline.
- **Read only on its own host.** Each secret is bound to one `host`. An agent may refer only to
  secrets on its `hostId`, or the config fails to load, naming the field:
  `agents[0].env.GITHUB_TOKEN: secret 'db-password' is bound to host 'build-box', but this agent runs on 'local'`.
  There is no fallback. A catalog MCP server's reference is read on its agent's host.
- **Read at every session open**, right before the agent starts, never cached. A missing value
  refuses the step before anything spawns
  (`secret 'github-token' is unavailable: environment variable GITHUB_TOKEN is not set on host 'local'`).
  A `per-run` session keeps its values for its lifetime.
- **One connection.** Locally the daemon reads values just before starting the agent. Over SSH the
  remote shell reads them, exports them, reports them back on the same connection (for redaction
  and MCP env), then becomes the agent. The remote needs `base64` and `printenv`.
- **Never on a command line.** Values travel only through environment and shell variables.
- **Only through a reference.** Every variable a `provider: env` secret reads is removed from what
  agents on that host inherit, `orrery agent ping` included.
- **Never written.** Config, drafts, launch records, events and logs hold the reference, not the
  value. A read value is also replaced with `[REDACTED]` in later events and logs of the run and
  its parents, in artifact bodies before they are stored or parsed, and in session errors and
  stderr tails. This catches verbatim copies only, and does not touch files in the agent's
  workspace.
- **Moving from literals.** A literal in `env` still works but is stored in plain text and shown
  to config readers. Put the value where the host can read it, add a `secrets` entry, and replace
  the literal with `{ secret: <id> }`.

### Choosing the secret at launch

A workflow can let whoever starts the run choose which configured secret a step uses (#363):

```yaml
inputSchema:
  fields:
    deployToken: { type: secret, required: true }
nodes:
  deploy:
    type: agent
    agent: { role: deployer }
    prompt: "Deploy {{ vars.target }}; the token is in $DEPLOY_TOKEN."
    secretEnv: { DEPLOY_TOKEN: deployToken }
```

- **The launcher names a secret, never a value:** `orrery run deploy --var deployToken=prod-deploy`.
  An unknown id, or one bound to another host than the step's agent, is refused before the run is
  written (`reason` `not-found` or `wrong-host`).
- **Agent environment only.** The session gets `{ secret: <id> }` under that variable and reads it
  like any reference. The value never enters the prompt or the store; `{{ vars.deployToken }}`
  renders the id.
- **Sealed at launch.** The id comes from the launch record in the private store, never from
  working vars, so a later step cannot redirect it. Inline graphs (loop bodies, parallel branches)
  get the same choice. A registered child workflow is launched on its own inputs.
- **A process per step.** A `secretEnv` step always gets its own agent process, even for a
  `per-run` agent, and holds its slot for that step only. An idle pooled session is closed first
  so it does not hold the slot (one mid-turn is closed when the turn ends). Each step asks for the
  grant and reads the value again.
- **Validated:** every `secretEnv` entry must name a top-level `secret` input. Nested `secret`
  inputs are refused.
- **Not across daemons:** a delegating step cannot use `secretEnv` (`reason: unsupported`). A daemon
  with no use check refuses it with `reason: unauthorized`.

### Forking an earlier step's session

An agent step can branch the agent session of an earlier step of the same run instead of
starting with no history (#1140). It is incubating:
the step is refused with `NOT_SUPPORTED` unless the daemon runs with
`ORRERY_INCUBATING=session-fork`, until forks are verified against the real Claude Code. Use it to start a
reviewer from the exact context a step began with, or to try a second approach from where a
step finished:

```yaml
nodes:
  implement: { type: agent, agent: { role: coder }, template: implement }
  review:
    type: agent
    agent: { role: coder }
    template: review
    fork: { from: implement, at: start }   # or at: end
```

- **What it branches.** The session that ran the latest completed step of `from` in this run.
  `at: start` (the default) keeps that session's history up to the moment that step's first
  turn began; `at: end` keeps it up to where that step's last turn ended. Whatever came after
  that point is not part of the fork, and the source session is not changed.
- **A checkout of its own.** The fork works in its own git worktree,
  `<worktreeRoot>/forks/<stepRunId>` on branch `<branchPrefix>forks/<stepRunId>`, made from the
  commit the run's workspace has checked out when the step starts. Uncommitted changes are not
  carried over. Its deliverables are written and read there. A workspace provider that gives a
  fork no checkout of its own (the shared `local` one) refuses the step with `NOT_SUPPORTED`.
- **A session of its own.** The fork step opens its own session, even for a `per-run` agent,
  and does not take or leave a pooled one. It must run on the agent and host that ran the
  source session, which keep its transcript.
- **Which agents.** Only an agent whose sessions can be forked (`driver: claude-agent-sdk`). Any
  other agent, or a source step whose session did not record where its turns began and ended,
  refuses the step before anything starts. A fork that the agent cannot open is never
  replaced by a fresh session. The one exception: if the source step began with no history
  (`at: start` on the run's first turn), the fork starts fresh in its own checkout and the log
  says `empty`.
- **In the run log.** `agent.session.opened` of the fork has
  `fork: { fromStepRunId, fromSessionId, at }`. A forkable session's `agent.session.opened`
  has its `acpSessionId`, and its `agent.turn.started` and `agent.turn.completed` events have
  the `forkPoint` they began and ended at.
- **Only history the step may see.** A fork copies the source session's transcript up to the
  fork point, which can hold turns of earlier steps too. The step is refused with
  `NOT_SUPPORTED`, before anything starts, if any step whose turns would be copied had secret
  inputs (`secretEnv`), ran with other MCP servers or skills than the fork step gets, or had a
  protected prompt. Forking at the start of a step copies none of that step's own turns.
  A source session that was itself a fork, or that loaded an earlier conversation, carries
  history this run's log cannot attribute to steps, so forking it is refused the same way
  (unless it began with no history).
- **In the app.** The run tree draws a fork step right after the step it forked, at the same
  level, marked "fork of implement, from its start" (or end, or "started fresh"), so two
  approaches from one point read as sibling attempts. When the forked step was attempted more
  than once, the mark names the attempt it came from ("fork of implement attempt 1 of 2, from
  its end"). `runs.get` carries it as the step's `forkedFrom` (protocol 2.66).
- **Checked when the workflow is validated.** `fork.from` must name another agent node of the
  same graph.

### Roles as subagents of a step's agent

An agent step can hand its agent Orrery roles as subagents that run inside its own session (#1141),
for lighter work that does not need a session of its own.
It is incubating: the step is refused with `NOT_SUPPORTED` unless the daemon runs with
`ORRERY_INCUBATING=role-subagents`, until it is verified against the real Claude Code:

```yaml
nodes:
  implement:
    type: agent
    agent: { role: coder }
    template: implement
    subagents:
      - role: reviewer
        description: Reviews a change before it is handed back
        prompt: You review the change you are given and report problems.
        tools: [Read, Grep, Glob]
        model: sonnet
      - { role: planner, description: Plans the next steps, prompt: You plan., background: true }
```

- **Each role's rules still apply.** A tool call a role's subagent makes is decided by the rules
  of the agent that fills that role in this run (its configured `permissions` and sidecar
  rules) and by the step's agent's rules, the stricter winning: a role can narrow what the
  session may do, never widen it. A call from any other subagent the agent starts by itself is
  decided by the step's agent's rules alone. A call whose caller Orrery cannot place (a subagent
  id of no task Claude Code reported, an id and a type that disagree, or no id while a role
  subagent is running) is held to the step agent's and every role's rules, the strictest
  winning, and logged as `subagent: unattributed`. A role that no agent fills refuses the step
  with `CONFIG_INVALID`.
- **Not with Orrery's read.** An agent with `claudeCode.read: orrery` refuses a step with
  `subagents` (`NOT_SUPPORTED`): Orrery's read cannot hold a role's read to the role's rules yet.
- **Attributed.** An ask for a role subagent's call names the role in its title
  (`reviewer: Fetch …`) and in `_meta.claudeAgentSdk.subagentRole`, and each decision in the run
  log (`agent.permission`) carries `subagent: <role>`.
- **Its own prompt, tools and model.** `description` tells the agent when to use it; `tools`
  (absent: the session's) and `model` (an alias or id; absent: Claude Code's default for
  subagents) are the subagent's own. `background: true` lets the turn that starts it go on
  without waiting.
- **Stopping one.** The session lists the role subagents it started (`subagentTasks`) and stops
  one with `stopSubagent(taskId)` (Claude Code's `stopTask`); the turn that started it keeps
  running. There is no app or daemon control for it yet.
- **A session of its own.** A step with `subagents` does not take or leave a pooled session, and
  never starts on a prewarmed Claude Code: the roles are sent when Claude Code starts.
- **Which agents.** Only `driver: claude-agent-sdk`. Any other agent refuses the step with
  `NOT_SUPPORTED` before anything starts. Each role is defined once per step; names are letters,
  digits, `-` and `_`.

## Prompt templates

A **prompt template** is the reusable prompt an agent step sends: its `template:` names one
by id. The text written directly on a step, `prompt:`, is that step's **prompt**. The app
uses the same two words: the Prompts tab of Workflows lists prompt templates, and a step's
inspector has a Prompt template field and a Prompt field.

Three words come with them:

- A **partial** is a prompt template that other prompt templates include by exact id
  (`{{> partials/… }}`). No step uses it directly.
- A **pack** is a named set of variants a run can select (below).
- A **variant** is a pack's version of one prompt template, with the id `<pack>/<id>`.

Two kinds of input are easy to confuse. A step's **inputs** (`inputs:`, "Step inputs" in the
app) are the artifacts it reads. A workflow's **launch inputs** (`inputSchema`, "Launch
inputs" in Launch work) are the values asked for when it is launched. A prompt template's
`requires` is neither: it lists the run context it reads.

Prompt templates are Markdown with front matter (`id`, `name`, `description`, `version`, `requires`,
`produces`; anything else goes to `meta`). They support `{{ expr }}`,
`{{#if}}…{{else}}…{{/if}}`, `{{#each xs as x, i}}…{{/each}}`, `{{> partial-id}}` and
`{{!-- comments --}}`. The expression language is in `packages/core/src/expr/README.md`; the
context in [DATA-MODEL](DATA-MODEL.md).

Orrery appends the **deliverables block** to every node that declares `produces`. Do not list the
files by hand. Tell the agent what good looks like: sections and front-matter fields.

### Prompt template packs

A pack lets a run swap some prompt templates without editing the workflow (#191). It is a directory
`templates/<pack>/` whose files have front-matter ids `<pack>/<id>`; the default `templates` glob
loads it.

- Select it with `--template-pack <name>` (CLI), `orrery/template-pack` (ACP session) or
  `overrides.templatePack` (selection record).
- Every agent step resolves `<pack>/<id>` first, then `<id>`. Partials are not looked up in the
  pack.
- `orrery validate --template-pack <name>` lists which templates the pack overrides and which are
  inherited. A pack that overrides nothing fails with `TEMPLATE_NOT_FOUND`, and `run`, `submit`
  and `plan dispatch` refuse it the same way.
- The shipped example is `templates/strict/`, which replaces `sdlc/review`.

## Shipped workflows

| Workflow | Flow |
| --- | --- |
| `workflows/ai-sdlc.yaml` | plan → design → spec-gate → await-deps → build ⇄ test → review ⇄ build → deploy. High-risk specs stop at the gate; `await-deps` holds the build until build-phase dependencies are met; test and review loop back with bounded budgets. |
| `workflows/program.yaml` | decompose → register → assess-risks → decide (a matrix per open decision) → schedule → plan-gate → dispatch → summarize. |
| `workflows/plan-resume.yaml` | schedule → gate → dispatch with `scope: plan`. Picks up deferred work (`orrery plan dispatch`). |
| `workflows/memory-consolidate.yaml` | Project memory consolidation (#1402; experimental flag `project-memory`, opt-in with `memory.consolidate.enabled`). Orrery starts it after a request ends; nobody starts it by hand. It proposes notes; the admission policy decides which become active. |
| `workflows/address-feedback.yaml` | Review feedback on an enrolled pull request (#1852; experimental flag `feedback-triggers`; a feedback trigger's dispatcher admits it, which `orrery serve` runs with the flag on). load → prepare → address → snapshot → verify → report → candidate. A feedback trigger starts it in an owned checkout of the pull request's head; its nodes refuse any other actor, and any item whose text is not exactly what the batch sealed. Prepare and verify run the binding's own fixed commands as command steps (Codex app-server driver), each under a per-run grant that checks the run, the binding revision and the exact argv again; a deny rule still wins. The snapshot records the agent's change as one tree on the batch's head; verify runs (after prepare again) in a fresh checkout of exactly that tree beside the run's own, never in the agent's, and each receipt records its exact argv, that tree, its exit code and the tree after it. The report checks the agent's answer against the batch, one status per item, and counts only the verify step's own receipts. When every verify command passed on that tree, the candidate node commits exactly it with a fixed identity and batch and run trailers. Where the daemon gives the source a host that binds verify inputs (Linux with bubblewrap; `orrery serve` does with sealed verify set), verify instead writes that tree by object id into a fresh directory, proves it, runs prepare there in a namespace with no network, digests it, and runs each command read-only in a namespace of its own; those receipts and the candidate are `assurance: "input-bound"` with the inputs they ran on. Anywhere else they are `assurance: "provisional"` (candidate artifact `v: 2`): the verify checkout is writable, ignored inputs are not bound, and an unchanged tree does not show what a check read, so the candidate is not proof and not usable for publication. The agent never commits; nothing here pushes. A separate publisher may push an input-bound candidate later, and holds a provisional one (`verify-provisional`) ([feedback triggers](feedback-triggers.md)). Experimental, not a certified guard. |

**Which item workflow runs.** Neither shipped program pins it on `custom:plan-dispatch`. Both
default `vars.itemWorkflow` to `ai-sdlc`, and `orrery submit` and `orrery plan dispatch` set it from
`program.itemWorkflow` in `orrery.config.yaml`. First match wins:

1. the item's own `workflowId`;
2. the node's `workflow`;
3. `overrides.itemWorkflow` (#186), set by `--item-workflow <id>` on `orrery submit` and
   `orrery plan dispatch`;
4. `vars.itemWorkflow`.

A node pin that differs from the selection logs a warning. The dispatch result's
`itemWorkflowSource` says which applied (`node`, `override`, `var`). `--workflow` on
`orrery plan dispatch` picks the program workflow to run instead of `plan-resume`, never the item
workflow; one without a `custom:plan-dispatch` node is refused with `CONFIG_INVALID` (#126).

Draw any of them as Mermaid with `pnpm run orrery graph <id>` or `orrery validate --mermaid`.
