# Authoring workflows

Workflows are YAML (or JSON) files matching `WorkflowDefinitionSchema`. Validate with
`orca-cli validate` (errors block, warnings inform) and draw with `orca-cli graph <id>`.

`orca-cli` is the command line desktop installs put on `PATH`
([MULTI-MACHINE.md](MULTI-MACHINE.md); `pnpm run orca …` in a source checkout).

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
        path: ".orca/work/{{ workItem.slug }}/implementation.md"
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

`inputs: {name: description}` remains documentation. Optional `inputSchema` declares
`fields` with typed constraints, defaults and sensitivity, plus explicit unknown-field
policy. Defaults are resolved before workflow `vars`, then launch vars; there is no
implicit engine coercion. Workflows without a schema retain legacy input behavior.

Use authorized `workflows.validateInputs` before launching, and pass its returned version
and revision to `runs.start` (or CLI `--workflow-version` and
`--expected-workflow-revision`). Admission validates before creating a run or provisioning
its workspace. Persisted runs resume their pinned definition and authoritative inputs.

Sensitive values live in protected execution storage rather than public run/event views.
See [typed declarations](workflow-inputs.md) and [runtime integration](runtime-foundation-integration.md)
for examples, client parsing, storage/backup boundaries and migration details.

## Node types

| type | purpose | key fields |
| --- | --- | --- |
| `start` / `end` | entry and exit; `end.outcome` = `success` (default) \| `failure` \| `cancelled` | `end.message`; `start` takes no fields |
| `agent` | run an agent turn and collect artifacts | `agent`, `template`/`prompt`, `inputs`, `produces`, `completion`, `vars` |
| `decision` | choose a branch | `source` (`expression` \| `artifact` \| `agent` \| `human` \| `matrix`), `options` (see below), `defaultOption` (an option id). An `artifact` or `agent` source's `field` reads an exact front-matter key first, then a dotted path into the artifact's data: `answers.conflict.choice` reaches a nested value when no key with that exact name exists |
| `gate` | human approval; can auto‑approve | `question`, `options` (see below), `autoApproveWhen`, `autoOption` (an option id) |
| `set` | assign run vars | `vars` |
| `loop` | repeat a nested graph / workflow as child runs | `mode` (`while` \| `until` \| `forEach`), `condition`/`items`, `itemVar`, `indexVar`, `maxIterations`, `body`, `breakOnFailure` |
| `parallel` | fan out child runs | `branches{}` or `forEach{items, body, key, dependsOn, workflow, workItemId}`, `concurrency`, `join` (`all` \| `any`), `failFast` (default `true`: stop once the join is decided) |
| `subworkflow` | run a registered workflow as a child | `workflow`, `vars` |
| `custom:<kebab-name>` | anything a plugin registers | free‑form |
| `custom:plan-register` | decomposition artifact → plan (items, dependencies, risks, decisions) | `artifact`, `plan`, `planName` |
| `custom:decision-matrix` | score a `decision-matrix` artifact, record the decision, expose `choice` | `artifact`, `decision` (template) |
| `custom:plan-schedule` | compute the schedule → `vars.schedule` + `schedule.md` | `plan`, `artifactPath`, `policy`, `record` |
| `custom:plan-dispatch` | run the item workflow for ready items, dependency‑ordered across the plan; claims each item so two dispatchers cannot both launch it | `workflow` (default `vars.itemWorkflow`), `concurrency`, `scope` (`request` \| `plan`), `leavesOnly` (default `true`), `onWaiting` (`defer` \| `wait`), `pollMs` (default 5000), `waitTimeoutMs` (default 30 min, `0` = forever), `failFast` (cancels the items still running), `policy` |
| `custom:plan-await` | (in item workflows) wait for this item's `phase` dependencies | `phase`, `pollMs`, `timeoutMs` |
| `custom:jev-eval` | (plugin, `docs/INTEGRATIONS.md`) ask JEV Choice/Score/Noul questions over explicit input artifacts → `evaluation` artifact + `result.data.answers` | `inputs`, `context`, `model`, `rubric`, `questions`, `maxStateChars`, `timeoutMs`, `onError`, `repeatable`, `produces` |

The plan nodes are described in `docs/PLANNING.md`. Every node also takes `name`,
`description` and `meta`; edges take `label`; a workflow takes `description`, `inputs`
(name → description, informational) and `meta`. Defaults not shown above: `loop.itemVar`
`item`, `loop.indexVar` `index`, `loop.maxIterations` 10, `parallel.concurrency` 4,
`completion.maxFollowUps` 1, `completion.maxAttempts` 1. `produces[]` entries carry
`name`, `mediaType`, `required` and `validate` (`requiredFields`, `fieldValues`,
`minBodyLength`; a field name reads an exact top-level key first, then a dotted path, so
`answers.conflict.choice` checks the leaf when no exact key exists); `inputs[]` entries carry
`kind`/`name`, `fromNode` and `as` (the alias under `inputs.<as>` in the prompt context).

A `custom:*` node's fields are the plugin's to check, and a plugin whose executor has a
`validate(node)` gets to do it here: `orca-cli validate` and bootstrap load the configured
plugins and report what the executor says under the node's path, so a missing field fails
the workflow before any agent has spent a turn (`docs/EXTENSIBILITY.md`). A custom node whose
type no loaded plugin registers is a warning saying its fields were not checked.

Wherever a node takes `vars` (`set`, `agent`, `subworkflow`), a string value starting
with `=` is evaluated as an expression and anything else is a literal, e.g.
`vars: { slug: "=vars.workItem.slug", stage: "build" }`.

### Loop iterations

Each iteration is its own child run, but an iteration can read what the previous ones
produced: artifact visibility includes earlier siblings — children of the same `loop` step
that finished before this one was spawned. A review‑then‑fix loop therefore works as a
`loop` node, with the builder declaring `inputs: [{ kind: review, required: false }]` and
picking up iteration N‑1's review (unresolved on the first iteration). The same holds for
the children a plugin's `custom:*` container runs one after another.

Fan‑out branches never see each other: not `parallel` branches, and not the item runs of
`custom:plan-dispatch`, even when a `concurrency` limit, `dependsOn` or a later wave starts
one only after another has finished. Nor do siblings bound to different work items, under
any container. So item B's first build never picks up item A's `review` or `testReport` as
feedback; in a plan, what an item needs from the items it depends on arrives explicitly, in
`vars.upstream`.

### Parallel fan-out

`concurrency` bounds how many branches are in flight; `join` decides the node's outcome
(`all` — every branch must succeed, `any` — one is enough). With `failFast` (the default)
the node stops as soon as a branch settles the join: the first branch that does not succeed
under `join: all`, or the first that does under `join: any`. Branches that have not started
are skipped and branches still running are cancelled, so a doomed fan-out stops burning
agent turns. A branch parked at a human gate settles nothing — the parent parks with it as
usual. Set `failFast: false` to always run every branch to completion.

A `forEach` fan-out can also be a small DAG. Every field below is an expression evaluated
per item with `itemVar`/`indexVar` in scope:

| field | meaning |
| --- | --- |
| `key` | stable branch key for the item (default: its index); resume re-attaches by it |
| `dependsOn` | keys that must **succeed** first (a string or a list) |
| `workflow` | workflow id to run for this item instead of `body`, when non-empty |
| `workItemId` | the `WorkItem` this branch stands for; its child run is bound to it |

An item whose prerequisite failed, was cancelled or was itself skipped never starts: the
step records a `branch.skipped` event with `reason: dependency` and `join: all` fails. A
prerequisite parked at a human gate blocks nothing permanently — its dependants simply wait
for the resume.

A branch with a `workItemId` also **claims** that item before it starts (see
`ClaimStore`): the claim is an atomic compare-and-set outside the event logs, so two
fan-outs over the same items — a program run and a dispatcher an operator started
alongside it — cannot both launch one item into two workspaces. The branch that loses the
claim is skipped with `reason: claimed` and, under `join: all`, its step fails rather than
reporting work it never did. A run re-claims its own branches, so resume and retry are
unaffected. A claim is never released automatically — a finished run keeps its items so
they are not dispatched twice — so an item held by a run that is gone for good stays
`claimed` for every later fan-out; `orca-cli claims` lists who holds what (with the owner's
status), and `orca-cli claims release <workItemId>` frees an item whose owner is finished or
whose log is gone (`--force` for a run that is merely paused and abandoned). A
request‑scoped fan‑out over the items `custom:materialize-work-items` puts in
`vars.leafWorkItems` looks like this (the shipped `workflows/program.yaml` uses
`custom:plan-dispatch` instead, which re‑schedules from the live plan after each
completion):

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

The node's result carries a per-branch `branches` list (`branch`, `workItemId`, `runId`,
`status`, `outcome`, `ok`) plus `skipped` that a later step can summarise.
`custom:plan-dispatch` publishes the equivalent as `vars.dispatched` /
`vars.dispatchOutcome`, which is what `templates/program/summary.md` renders.

## Routing rules

- Edges are evaluated in file order; the first `when` that is truthy wins; otherwise the
  first unconditional edge (validation rejects more than one on the built‑in node types);
  otherwise the run fails with `WORKFLOW_INVALID`.
- Decision/gate nodes expose their choice as `choice`; write `when: "choice == 'x'"`, where
  `x` is the option's **id** and never its label (see Options below).
- Any node may have conditional edges (e.g. `agent` → branch on
  `steps.build.result.data.stopReason` or `artifacts.spec.data.risk`).
- Loops in the *graph* (an edge pointing backwards) are allowed and are how `ai-sdlc`
  retries `build`; bound them with vars and a `set` node. `loop` *nodes* are for
  repeating a whole sub‑graph as isolated child runs.

## Options (`decision` and `gate`)

An option is either a bare word or a record. The two forms may be mixed in one list.

```yaml
  ship-it:
    type: gate
    question: "Ship {{ workItem.slug }}?"
    options:
      - approve                        # the short form: id and label are the same word
      - id: reject
        label: "Send back"
        consequence: "The build runs again from the spec."
      - id: abandon
        label: "Abandon the work item"
        consequence: "The run ends as a failure and the claim is released."
        destructive: true
```

| field | meaning |
| --- | --- |
| `id` | what the answer *is*. Compared by `defaultOption`, `autoOption` and every `when: "choice == '<id>'"` edge, and what `human.answered` records |
| `label` | the words a person reads. Reword it freely: no edge and no recorded answer depends on it |
| `consequence` | one clause on what choosing this does. The desktop app shows it under the label |
| `destructive` | marks the choice a UI must not make easy to hit by accident — safe choices sort first, then destructive choices; the first nine get number keys. If all choices are destructive, the first still gets `1`, although none is selected by default. The stronger design intent remains a verification item in the [historical review reconciliation](../Current_State/addenda/2026-10-01-main-reconciliation.md) |

`approve` on its own means `{ id: approve, label: approve }`, so every workflow written
before options had fields keeps working unchanged and needs no migration. A `gate` with no
`options` still defaults to approve / reject.

## Human gates

`gate` nodes and `decision` nodes with `source: { kind: human }` go through the configured
`humanInput` channel (`orca.config.yaml`):

- `pause` (default): the run is parked — `human.requested`, `step.waiting`, `run.paused` — and
  the process exits with code 3, printing the request id. Parents park with their children, so a
  gate inside a work item's `ai-sdlc` run pauses the whole program run. `orca-cli answer <requestId>
  <option>` (any process with access to the store) appends `human.answered`, resumes the topmost
  paused run and re‑attaches to the same child runs; the gate is re‑attempted and picks the
  recorded answer up. `orca-cli answer` with no arguments lists open questions; `orca-cli status <runId>`
  shows them too. Agent `ask` permissions cannot be parked and are cancelled in this mode.
- `cli`: prompt on the terminal running ORCA.
- `auto`: pick the first option (or `option:`) — demos and tests. An agent `ask` permission is
  *refused* in this mode rather than auto‑allowed, unless `option:` happens to name one of the
  ids the agent offered: a permission request's options are the agent's own and the first of
  them is conventionally "allow once", so taking it would undo the policy that asked.
- Inside an ACP host (`orca-cli acp`) gates are forwarded as `session/request_permission`.

## Permissions

Every `session/request_permission` an agent raises is decided by that agent's policy in
`orca.config.yaml` — `default`, plus an ordered list of `rules`, first match wins:

```yaml
    permissions:
      default: ask
      rules:
        - { match: { kind: execute, titlePattern: "rm -rf|git push --force" }, decision: deny }
        - { match: { kind: edit, scope: workspace }, decision: allow }
        - { match: { kind: read, path: config/keys.env }, decision: deny }
```

A `match` may name a tool `kind`, a `titlePattern` (a regular expression over the tool call
title), an exact `path`, a `pathPrefix`, and a `scope` — `workspace` when every location of
the call is inside the run's workspace, `outside-workspace` when any of them is not. Paths
are matched both as written and workspace‑relative, so a rule survives the next git worktree.
The `decision` is `allow`, `deny` or `ask`.

**An agent that declares no `permissions:`, or declares one without a `default:`, gets a
conservative policy** (#140): reads,
searches, edits, deletes and moves *inside the workspace* are allowed, and everything else —
`execute` anywhere, the network, any path outside the workspace — is `ask`. `execute` is asked
about wherever it runs because ORCA sees a shell command only as the permission title: the
agents that matter run commands in their own process rather than through ACP's `terminal`, so
there is nothing to scope by, and an agent that may run any command may do anything at all.

This is a property of the agent, not of how the run was launched — the same config behaves
the same way attended or not. Opt out in one explicit line, which is right for a sandbox:

```yaml
    permissions: { default: allow }
```

### The three layers

A permission is decided against three rule lists concatenated in this order, first match wins:

1. **your `rules:`**, exactly as `orca.config.yaml` spells them out;
2. **`orca.permissions.json`**, the sidecar "allow always" and "reject always" write to;
3. **the defaults** — the in‑workspace allows above, plus `think` — *only if you left
   `default:` out*.

Then `default:` (`ask` when you left it out) decides anything none of them matched.

So a hand‑written `deny` beats everything, a recorded `reject_always` beats the default allow
that made the prompt appear, and nothing a machine wrote can undo a rule you wrote (ADR 0009).

**Writing `default:` opts out of the third layer entirely** — `ask` just as much as `allow`.
`permissions: { default: ask }` with no rules means what it says: ask about everything,
including reads inside the workspace. That is not the same as leaving `permissions:` off, and
it is the line to write when you want an agent on a short leash. `default: allow` is the other
end and is right for a sandbox. Leave `default:` out and you get the table above.

Spelling the default rules out in your own `rules:` is therefore not a way to get them back
unchanged: it moves them *ahead* of the sidecar, where a recorded `reject_always` can no longer
reach them. `config.get` labels every effective rule with the layer it came from (`config`,
`permissions`, `default`), so the Config surface shows which is which.

Two things about the sidecar are not yours to choose. An `allow` there that says nothing about
what it allows — no `kind`, or a kind and nothing that narrows it, or an `execute` without a
`titlePattern` — is ignored with a warning: ORCA only ever writes scoped grants, so a wildcard
in that file is the shape of an agent's work. Write a wildcard in `orca.config.yaml`, where it
still applies. And a sidecar that cannot be read makes every `allow` decided after it an `ask`
until it is repaired, because the `deny` it may hold would otherwise be skipped.

### ORCA's own files

Ahead of all three layers, and beyond the reach of any of them, an agent may not edit, write,
move or delete the config file, `orca.permissions.json` or the store (`.orca`, or your
`storeDir`), and may not even read `auth/` or the store's key directories. `default: allow`
does not change that. With no `workspace:` set, these files sit in the agent's workspace, and
an agent that could edit the sidecar could otherwise allow itself anything. The same applies to
ORCA's `fs/read_text_file` and `fs/write_text_file` handlers. The store's `work/` and
`program/` stay the policy's, because that is where the deliverables above go when the
workspace holds the store — so a deliverable you put under `.orca/` belongs in one of them. An
agent's own built‑in tools do not ask ORCA at all, so in a hardened setup keep the config
directory out of the workspace (ADR 0009).

### Calls the agent does not ask about

An agent asks ORCA only when its own permission check has no answer. Once it remembers a
grant (Claude's "always allow", a rule in its own settings), the same call never reaches ORCA
again, so a grant you revoke in ORCA, or a rule you add, does not apply to it.

For the Claude and Codex ACP adapters on the daemon's own machine, ORCA can narrow that gap
with a `PreToolUse` hook it installs in the agent's sessions (#704, #705).

> **Experimental, not guard-qualified.** The hook is opt-in per agent: with `nativeToolHook`
> omitted or `off` it is not installed, `on` is refused, and only `experimental` installs it. No
> agent has qualified under ORCA's enforcement acceptance suite (#706): the support matrix
> gives every agent tier `none`. What is known about it comes from acceptance runs against the
> real agents driven by a scripted stand-in for the model, which show the behaviour below at
> the pinned versions; they are diagnostic evidence, not a qualification, and say nothing about
> an agent that tries to get around the hook. ORCA checks the adapter, the runtime and (for
> Codex) the hook's installation **once, when the session opens**; that check is not evidence
> that the hook keeps being run for the rest of the session, and ORCA does not check it again.
> Calls the hook does not see, per agent, are listed in
> [agent-hook-coverage.md](agent-hook-coverage.md). Treat it as an extra layer, not a sandbox.

> **Codex: read the IPC caveat before you opt in.** When the hook runs, it decides whether
> Codex may run a command or apply a patch. It does not see what an allowed command then
> connects to. On the
> same machine that can include programs listening on unix sockets, local TCP ports or named
> pipes, such as a desktop session bus, a container engine's socket, an SSH or credential agent,
> or a local development server. Through them, an allowed command can make something happen
> that the hook never decided on. ORCA has not verified that Codex's sandbox keeps a command
> away from them. When a Codex session opens with the hook, ORCA logs the potential endpoints
> it observes from its own daemon. See [The IPC caveat](agent-hook-coverage.md#the-ipc-caveat)
> for what that list covers. The list is a diagnostic, not a control or a proof. When it
> finds nothing, the log says "None detected at startup; isolation has not been verified."
> Opting in does not loosen Codex's own sandbox or approvals, and nothing here asks you to.

It is opt-in, per agent, with the explicit value `experimental`, which is your acknowledgement
of the above:

```yaml
  - id: claude
    command: claude-agent-acp
    nativeToolHook: experimental
```

`nativeToolHook: on` is kept for a hook that has qualified, which none has yet, so ORCA
refuses a session with `on` and says to use `experimental`. A config that set `on` while the
hook was not available therefore stays inactive until you opt in again.

The agent then runs the hook before **every** tool call it hooks, remembered or not, and the
hook decides the call against the same three layers as above, read fresh each time:

| ORCA decides | Claude | Codex |
| --- | --- | --- |
| `allow` | Nothing is added: Claude's own permission check runs as before, so ORCA never allows more than Claude would | The same: Codex's own approval and sandbox still apply |
| `ask` | Claude asks even if it remembers a grant, and the ask comes to ORCA like any other | **Blocked.** Codex cannot pause a call for a person from a hook, and letting it run would make the ask an allow. Give the agent `rules:` for what it should run |
| `deny` | The call does not run | The call does not run |

ORCA's own files, and the hook program itself, are refused to the agent's built-in tools as
well (Codex's patches included), and a hook that cannot decide blocks the call. An allowed
call whose working directory is outside the workspace is asked about (so, in Codex, blocked).

With the hook on, calls the agent used to run by its own allow rules follow ORCA's instead,
so an unattended run may meet asks (or, in Codex, blocks) it did not before; give the agent
`rules:` for them. Because a Codex ask is blocked, the hook does not bring the plain-language rule judge
to Codex: see [plain-language-rules.md](plain-language-rules.md#codex).

`nativeToolHook: experimental` is a promise that the agent's calls are checked, so ORCA opens the
session only where it has tested the hook and **refuses it everywhere else**, rather than run
it unguarded:

- the adapter must be one ORCA has verified, at a verified version, and must say so when it
  starts: `@agentclientprotocol/claude-agent-acp` or `@agentclientprotocol/codex-acp`;
- the runtime the session actually runs (Claude Code, or Codex) must be the exact build
  verified with that adapter. The adapter's word is not enough (an environment variable can
  point it at another Claude Code or Codex), and so is anything the runtime says about
  itself: ORCA only ever learns which **process** to look at, and then checks from its own
  side that the process runs under the agent ORCA started and hashes the image it actually
  runs, accepting only the digest pinned for the pair. Nothing ORCA is told to look at is
  executed. The process is named differently per agent: for Claude, a session-start hook
  records its own parent before `session/new` returns; for Codex, ORCA finds the Codex
  `app-server` among the agent's own processes. Today the verified pairs are exactly
  **adapter 0.109.1 with Claude Code 2.1.330 (linux-x64)** and **codex-acp 2.9.0 with Codex
  0.171.0 (linux-x64)**;
- the agent must run on the daemon's own machine, on Linux x64;
- for Codex, ORCA also asks the adapter at startup and refuses unless Codex lists ORCA's hook
  as trusted and enabled, and runs the hook once the way Codex will on a call it must block,
  and refuses unless it blocks with a receipt only ORCA's hook can sign for that call: an exit
  status alone is not proof. "The way Codex will" is exact: the probe runs in the shell Codex
  runs hooks in (the account's login shell from the user database, with `-c`; not `$SHELL`,
  and not as a login shell), with the environment ORCA reads off the running Codex process,
  which is the one Codex gives its hooks, `codex-path` first on `PATH` included. A login shell
  other than bash, zsh or sh is refused, since ORCA cannot say which shell Codex would use. A
  refused probe says how it ended as a fixed reason code with bounded numbers (exit status,
  signal, timeout, how many bytes it wrote, whether a receipt was there), never what the
  command wrote: a login shell's profile writes there too. An agent whose own `CODEX_CONFIG`
  already sets hooks is refused.

Each is what ORCA's acceptance tests run against the real agent, including sessions pointed
at another Claude Code or Codex, which are refused. Without
`nativeToolHook: experimental` (or with `off`), no hook is installed and nothing is refused.

Until those checks have passed, the session is **held**: it is started, but ORCA answers none
of its file reads or writes and puts none of its permission asks to anybody, and a session
that fails a check is refused everything it asked for while it waited. Only the daemon's
session factory installs the hook; `orca-cli ping` with no daemon answering, and an `orca-daemon`
agent's delegation, refuse an agent with `nativeToolHook: experimental` instead of starting it unhooked.
Ping it through a running daemon instead.

**MCP servers.** Claude Code would start a session's MCP servers itself, before ORCA has
checked the Claude Code it runs, and would be handed their commands and environment, secrets
included. With the hook on, ORCA runs a Claude agent's `mcpServers` instead and serves them to
Claude Code over the ACP connection (MCP over ACP): Claude Code is told each server's name and
nothing else, a server starts only for the first request after the session's checks pass, and
its tools go through the hook like any other call. Passing the checks is not a standing
permission: ORCA checks every request again when it sends it on. Listing a server's tools
needs only a live session. A tool call needs the session's live prompt turn and ORCA's rules,
read at that moment, deciding `<server>: <tool>` (kind `other`, the same call the hook decides):
a deny never reaches the server, and an ask is put to a person as a one-time allow for that
call. Each call is decided again on the policy as it is when it reaches the head of the line
to the server, and a request's 10 minutes run from its arrival and bound everything it waits on: the session's
admission, a person's
answer (the ask is withdrawn when the request ends), its server's start and the policy read
before it is sent. One that ran out while it was decided starts no server, and one that ends
while its policy is being read does not hold up the requests behind it. Any other MCP request (resources, prompts) is refused. A request ends with
its turn, or at that deadline, and the server is told it was cancelled; only a request ORCA
has handed to the server can be answered; a server that has not
answered `initialize` within 30 seconds, or is still starting when the session closes, or
when the agent's connection is lost, is stopped, even if a write to it is stuck. A request
still waiting in line for the server when its turn or deadline ends is never sent, and a
server that answers in a way MCP does not allow fails that request at once; one whose answer
matches no request is stopped and started again for the next. A server
runs without the variables ORCA withholds from the agent, and its errors reach the agent as
a code and a short message with secret values redacted, never anything else it attached. A
Claude adapter that does not offer MCP over ACP is refused when the agent has servers. Codex keeps its servers as configured: its
runtime is checked before `session/new` hands them over.

**The agent's own secrets.** A `{ secret: … }` in the agent's own `env` reaches the agent as an
environment variable, with or without the hook, since that is how agents read their keys. An
agent can print its environment if a tool call asks it to; ORCA's logs and errors redact the
values. How the value is delivered is one strategy in ORCA (`ENV_SECRET_DELIVERY`), so a key
store or broker can replace it without changing anything else.

What the hook does not see, said plainly (details in
[agent-hook-coverage.md](agent-hook-coverage.md)): a hook is not an operating-system boundary;
it sees one call's input, not every file a command goes on to touch. In Codex, text typed
into a command that is already running (`write_stdin`) is never shown to it, and its
hosted web search is not a local call at all; Codex's own hook runner, not ORCA, decides that
a hook it cannot run (a broken shell, a timeout) lets the call through, which is why
ORCA probes the hook when the session opens.

Other agents (Gemini, pi) take no hook yet (#705): with `nativeToolHook: experimental` they are
refused; without it, ORCA decides only what they ask about.
[agent-hook-coverage.md](agent-hook-coverage.md) lists, for each qualified agent and
version, which calls reach ORCA and which the agent runs on its own. `orca-cli agents` shows an
advisory, not a guard: the known settings it can see in an agent's command line and
environment that let calls run without asking ORCA (for Gemini CLI today: YOLO or auto-edit
in a trusted workspace, allowed-tools and policy flags, a trusted workspace, and the user's
own Gemini home; for pi, always, because pi never asks). It reads no settings file, so an empty advisory is not proof.

#### Codex through ORCA's gate (`codexExecGate`, experimental, refused for now)

A second route for Codex, separate from the hook (#1026): Codex would run every command, every
byte typed into a running command, every patch and every file request through ORCA's gate in
its executor path, into an executor in namespaces ORCA makes and checks, with nothing to fall
back to. It is opt-in per agent, never together with `nativeToolHook`:

```yaml
  - id: codex
    command: codex-acp
    codexExecGate: experimental
```

**Every session that asks for it is refused today**, before the agent starts, with each reason
ORCA found, numbered. Nothing falls back to the hook or to running Codex without the gate:
remove `codexExecGate` to run the agent without it. The reasons, in order:

- **Layout.** ORCA's config directory, its store, and the directory of a config file loaded
  with `--config` (both where it is named and, for a link, where it leads) must be outside every directory the agent may write (the workspace and any
  additional directory), and none of those may be inside them, compared by resolved path. The
  default layout, where the config directory is the workspace, is refused: set `workspace:` to a
  directory outside the config directory. A single file in a directory a command can write
  cannot be kept from it, so ORCA keeps the whole directory apart.
- **Host.** Linux x64, the system's own bubblewrap and `unshare`, and no `/etc/codex` (host-wide
  Codex configuration can override or add to the settings ORCA would give Codex; an
  administrator-configured host is a separate configuration).
- **The closed executor.** What it still cannot close: a named pipe a program outside reads,
  what a command leaves in its writable directories, and that the filter in place is not read
  back. These are stated, not probed; admission starts nothing. Whether a host lets ORCA make
  the closed executor at all is checked by a separate probe (`tools/codex-exec-host-probe.mjs`).
- **Wiring.** ORCA does not start Codex on this route yet.

The route claims no support tier.

#### Codex through its app-server (`driver: codex-app-server`, experimental)

A second way to talk to Codex (#1154, tracking #1189), off unless the owner sets
`experimental: { codex-app-server: true }`, and then on ORCA's own machine only: instead of starting the `codex-acp`
adapter, ORCA is to start the user's installed Codex CLI as `codex app-server` and speak its
protocol directly. `command` then names the Codex native binary of a pinned version (an npm
install's `codex` command is a Node script, which ORCA does not start; see below); ORCA appends
the `app-server` subcommand after the agent's own `args`. Setup, the first-run review and what
the driver does not fix are on [its own page](agents/codex-app-server.md):

```yaml
  - id: codex
    command: /path/to/node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex
    driver: codex-app-server
```

Codex runs on the user's own `codex login`: ORCA passes the agent's environment through as
configured, sets no Codex variable of its own (so Codex reads the usual `CODEX_HOME`), never
signs in, never asks Codex to refresh a token and never reads Codex's credential files. A
Codex that needs a login and reports none is to be refused with "run `codex login`".

**It is experimental and not qualified as a guard (#1165).** The session factory opens it on
ORCA's own machine, logging for every session that the driver is experimental and not
qualified; on an SSH host (#1166) the factory still refuses it until the route is qualified, and
config rejects it on an `orca-daemon` agent and together with `nativeToolHook`. Together with
`codexExecGate: experimental` it is the exec gate route (#1171), where ORCA's gate is each
thread's only executor; that route is refused at the gate's admission, with every reason, as on
the ACP route, and runs only on ORCA's own machine. On every session of this driver, a `CODEX_EXEC_SERVER_*` variable
(such as `CODEX_EXEC_SERVER_URL`) in Codex's environment, ORCA's own included, or as a secret
reference refuses the session before anything starts, since Codex would take its executor from
it. The factory's options for it: a session gets ORCA's permission files and protected
paths, its answerer, judge advice on commands, resume and the run's secrets (each
app-server's secret values reach the run's redaction before ORCA sends it anything), with
`on-request` and a `workspace-write` sandbox, and is refused, rather than run without, when
it is given additional directories, a judge for edits or MCP calls, or an ACP- or hook-route
option. The agent's own `mcpServers` are carried (#1163): Codex runs them for the thread, given
in `thread/start` (never on the command line, since their environment can carry secrets), and
every call, one its server marks read-only included, is asked about and decided by ORCA's
policy as `<server>: <tool>`, one time each. An MCP server in Codex's own config, or one the
thread runs that ORCA did not configure (a plugin's), refuses the session; a server that fails
to start is logged with Codex's reason and the session goes on, that server's calls failing. Nothing falls back to
the ACP adapter: to run Codex through it, remove `driver` (or set `driver: acp`, the default)
and set `command` back to the adapter (for example `codex-acp`), since `codex` itself is not an
ACP agent.
The driver claims no support tier and is not a guard.

The driver is to run only with a Codex version whose app-server protocol ORCA has pinned
(today 0.171.0): ORCA checks in the types that Codex generates
(`packages/agents/src/codex-protocol/<version>/`, written by `tools/codex-protocol.mjs`) and
refuses a session whose Codex reports another version, or whose protocol lacks a method the
session needs. The **Codex app-server protocol** workflow regenerates the types from the pinned
Codex and fails on any drift.

ORCA checks the Codex it starts against the builds it verified (#1162). Each verified version
has a SHA-256 per platform for Codex's native binary (today 0.171.0 on `linux-x64`; the ACP
route's verified pairs read the same digests). Before every start, including a restart, ORCA
resolves `command` to the file itself and hashes it through one open descriptor that must stay
unchanged while it is read (bounded in time); a file that is not a verified build for this
machine is not started, so the host reads no secret for it. A machine with no verified build is
refused before anything starts, and a close or cancel during the check starts nothing. Then,
before ORCA sends it anything, ORCA opens the image the kernel runs for its own child once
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

ORCA sets the thread's approval policy (`on-request`: Codex 0.171.0 refuses `untrusted` at
startup, so ORCA refuses a session asked for it before starting Codex), the reviewer `user` and
the sandbox (`read-only` or `workspace-write`; never full access) as session flags
(`codex -c approval_policy=… app-server`) and as thread parameters, then reads back what Codex
will run with (`config/read`, `configRequirements/read`, `hooks/list`), before the thread starts
and again on it. The session is refused, naming the setting and where it comes from, when:

- a `config.toml` in force (user, project, system or managed) sets the approval policy,
  reviewer or sandbox to anything else, or a managed layer overrides ORCA's value;
- managed requirements do not allow ORCA's approval policy or sandbox;
- Codex's config adds an MCP server, or Codex would run any hook (ORCA's own hook is not
  offered on this driver);
- the thread comes back with another sandbox, or one whose writable roots (the working
  directory, extra roots, `/tmp` and `$TMPDIR` unless excluded) overlap a path ORCA protects.

What ORCA verified (the three settings, the layer each came from, which layers were in force,
and whether managed requirements were present) is logged with the session. No other config
value reaches a log or an error: a setting is repeated only when it is one of Codex's known
values, and anything else is summarized. A path ORCA cannot resolve (a link it cannot follow,
a `..` segment) is refused rather than guessed. ORCA's `thread/start` names no working
directory (the app-server already runs in it), because Codex records a named directory as a
trusted project in the user's own `config.toml` when the sandbox can write it; ORCA leaves the
user's Codex profile unchanged.

ORCA reads the account and usage limits from Codex itself (`account/read`,
`account/rateLimits/read` for a ChatGPT login, and Codex's `account/updated` and
`account/rateLimits/updated`), and keeps the kind of login, the ChatGPT plan and each limit
window's use and reset time, each limit bucket (`limitId`) apart; never the email, workspace
name or credentials. A usage-limit read never overwrites an update Codex sent after the read
began. A turn Codex ends on a usage or rate limit fails with the window and its reset time named
only when what Codex reported during that turn shows exactly one window at its limit; otherwise
the failure says no single window was reported, and a reset time no date can hold is left out.

When Codex reports the account changed, new turns wait for ORCA to read it again (a prompt
cancelled or past its deadline while it waits ends cancelled, without starting a turn), the
usage limits reported so far are withdrawn (`onRateLimits(null)`), a usage-limit read begun
before is dropped unread, no usage is reported until the account is confirmed and allowed, and
turns are refused with what to do (`codex login`, or a new session) while the user is signed
out, on another account than the session started on, or the account could not be read again. An
update Codex sends while a session opens or its app-server restarts is read before the session
takes turns on it; a restart onto another account stops the session. Codex reports a user id
only for ChatGPT logins, so for an API-key (or other) login ORCA can confirm only the kind of
login, not that it is the same account, and says so in its log rather than claiming it. A
running app-server does not notice a `codex logout` run elsewhere (Codex keeps the login it
started with), so this covers what Codex itself reports.

ORCA's pre-tool hook (`nativeToolHook: experimental`, #705) has an app-server form (#1161): the
same hook, installed through ORCA's own session flags, required by the config check as the only
hook (trusted and enabled, with hosted web search off), and admitted with the same fail-closed
line and probe against each app-server ORCA starts, before any thread. Config still refuses
`nativeToolHook` on this driver, and the factory refuses the driver, until qualification. See
[agent-hook-coverage.md](agent-hook-coverage.md) for what the hook does and does not cover.
Codex's runner still lets a call through when the hook fails to run.

Codex's command and file change asks (`item/commandExecution/requestApproval`,
`item/fileChange/requestApproval`) are decided by ORCA's permission policy, as on the ACP
route: the agent's rules and sidecars, ORCA's protected paths, the run's answerer and, when
configured, a judge's command advice. An ask with several effects is decided effect by effect,
and one refused effect declines the whole ask: a command and the network access it asks for,
and each change of a patch with its own kind (an edit, an addition, a deletion, and a move
checked as the move, as a write of its destination and as a deletion of its source). A person is asked once, shown
every effect with Codex's reason, working directory and parsed command actions. A file change
is decided by the files of the change Codex started for it in that turn. A permissions ask
(`item/permissions/requestApproval`) is a grant for the rest of the turn that ORCA's one-call
policy cannot decide, so it is declined without asking anybody and granted nothing. ORCA
answers each other ask once, with `accept`, `decline` or `cancel`: never `acceptForSession`, an
exec-policy or network-policy amendment, a session-scoped grant or `strictAutoReview`, so Codex
stores nothing that would let a later call skip ORCA, and the same command asks again on its
next call and in a new thread. ORCA's own "always" answers go to its sidecar as today. An ask
that is not about the live turn, comes once Codex reported the turn complete or after it was
cancelled, writes to a running terminal (whose input the ask does not show), asks for a write
root for the rest of the session, or carries something ORCA cannot show is declined without
asking anybody; an ask still open when a person stops the turn is answered `cancel`. Codex's
legacy v1 approvals are declined, and questions and MCP elicitations are
refused (#1170). ORCA's checks read this machine's filesystem, so a command ask that does not
name Codex's `local` environment is declined without asking anybody, and when Codex connects
any thread to another environment (or reports a connection ORCA cannot read), the session
stops, or its open or restart is refused before the thread takes a prompt.

Codex's `decline` carries no message, so when a person declines an ask and writes a note beside
the answer, ORCA hands the note to the model itself (#1174): once the decline is answered it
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
not restore files**: Codex 0.171.0 keeps whatever the dropped turns wrote (tested), so a rewind is
a conversation rewind only. It is refused while a turn runs (Codex itself would accept it), no
prompt starts while it runs, and words held for the next prompt are dropped with the turns.

An `ask` is routed to the `humanInput` channel above, or upstream when ORCA runs as an ACP
agent. **An `ask` nobody can answer is refused, never parked**: a permission cannot outlive
the agent session that raised it, so `pause` cancels it, `auto` refuses it, and either way
the agent is told `cancelled` and the *tool call* fails while the run carries on. The
`agent.permission` event records which it was (`ask:allow`, `ask:deny`, `ask:cancelled`,
`ask:no-answerer`).

#### Claude's permission mode, settings sources and sandbox (`claudeCode`)

ORCA puts a recognized Claude session in Claude Code's `default` (Manual) permission mode
when it opens, new or loaded, and again before each prompt, and refuses its own requests to
switch it away (#1190). The Claude ACP adapter would otherwise start it in `auto`, where
Claude Code settles calls itself and they never reach ORCA's policy. Manual is not a
guarantee that every call reaches ORCA: Claude's own rules still settle calls, and the mode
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
  still take precedence over everything else, ORCA's settings included. A
  checkout left out can no longer add rules, hooks or MCP servers ORCA did not choose. The
  adapter still reads the checkout's starting mode itself, which ORCA's Manual pin overrides,
  and leaving out `project` or `local` also turns bypass mode off.
- `sandbox: on` runs Claude Code's Bash commands in its sandbox (bubblewrap and socat on
  Linux, Seatbelt on macOS). The session fails to start if the sandbox cannot, no command may
  ask to leave it, and a sandboxed command is still asked about like any other. Sandboxed
  commands cannot write ORCA's read-only files or anywhere in its store, and cannot read or
  write its private paths (credentials, private execution and diagnostics); they can still
  *read* the store's ordinary state and ORCA's config. An agent's output reaches the store's
  work area through Claude's file tools, which ORCA's permission checks govern. It
  needs `settingSources: []`: Claude Code merges sandbox exceptions from every settings file it
  loads, so a user file's `allowWrite` or `Edit(...)` allow rules would widen it.

Both go to Claude Code in `session/new`, so ORCA refuses the session if the agent turns out
not to be the Claude adapter, rather than run it without them.

#### Claude through the Claude Agent SDK (`driver: claude-agent-sdk`, experimental, off by default)

A second way to run Claude (#1118, tracking #1153), behind the experimental `claude-agent-sdk`
feature: turn it on with `experimental: { claude-agent-sdk: true }`. The integration is not
officially approved by Anthropic and is used at your own risk (#1132). ORCA drives the Claude
Agent SDK itself against your own installed, unmodified `claude`, signed in with your own
`claude auth login`. ORCA offers no login and never reads Claude's credentials. Setup and
limits: [docs/agents/claude-agent-sdk.md](agents/claude-agent-sdk.md).

```yaml
  - id: claude
    driver: claude-agent-sdk
    # command: /path/to/claude   # optional; `claude` on PATH when left out
```

ORCA checks the executable and the login, then runs the session through the SDK (#1120): one
Claude Code process per session, with no settings files unless `claudeCode.settingSources`
lists some (`claudeCode.sandbox` applies here too, see above). Linux and macOS only; Windows is
refused. Leave `driver` out to run Claude over ACP as before.

#### The agent's own memory (`ownMemory`, incubating)

With project memory on (incubating flag `project-memory`, #1387), ORCA switches off the memory
an agent keeps for itself between sessions (Claude Code's auto memory, Codex's memories), so
what is remembered comes from ORCA alone. `ownMemory: on` keeps the agent's own memory on
beside ORCA's; `off` is the meaning of leaving it out. Workspace instruction files (`CLAUDE.md`,
`AGENTS.md`) are read either way. With the flag off it does nothing. Which agents have a switch,
and what each session records about it, is in [agent-support.md](agent-support.md).

```yaml
agents:
  - id: claude
    command: npx
    args: ["@agentclientprotocol/claude-agent-acp"]
    ownMemory: on              # keep Claude Code's auto memory beside ORCA's
```

## Completion policies (agent steps)

- `mode: turn-end` (default): wait for the agent's prompt turn to finish, then collect.
- `mode: artifact-present`: poll the host while the turn runs and cancel the turn as soon
  as all **required** files exist (useful for chatty agents). Optional deliverables are not
  watched, so a step whose deliverables are all `required: false` behaves like `turn-end`
  (`orca-cli validate` warns about that combination). The poll asks for all watched paths in a
  single host round trip, roughly every 1.5 s, and never starts a check while the previous
  one is still in flight — a slow host is simply polled less often (up to 30 s apart).
- `maxFollowUps`: how many "your deliverable is missing/invalid" follow‑ups to send in the
  same session before failing the attempt.
- `maxAttempts`: whole‑step retries (fresh session each time). Any node type can set
  `maxAttempts` directly on the node; for an agent node the node‑level value wins over
  `completion.maxAttempts`. A step is only retried when its executor reports the failure
  as retryable, and only when the failed attempt cannot have acted outside ORCA: an agent step
  that already sent the agent a prompt is not retried automatically (it waits for a
  [side-effect review](recovery.md#side-effect-review)), so for an agent node `maxAttempts`
  covers failures before the first prompt, such as the agent failing to start.
- `timeoutMs`: per‑turn wall clock (defaults to the agent's `turnTimeoutMs`).
  When it elapses ORCA sends `session/cancel`; an agent that does not end the turn within
  its `cancelGraceMs` (default 10s) is killed and the step fails with `AGENT_TRANSPORT`.

An agent node can also set caps on the node, not under `completion`:
`limits: { maxTurns: 2, maxBudgetUsd: 0.5 }` (#1138). Claude Code enforces them itself, so only
an agent with `driver: claude-agent-sdk` takes them; a step with `limits` for any other agent is
refused before it starts. A cap hit fails the step with `AGENT_CAP_REACHED` and the usage so far.
See [Turn and budget caps](agents/claude-agent-sdk.md#turn-and-budget-caps).

## Typed step results (`output`)

An agent step can ask for its result as JSON of a given shape instead of a file (#1172). Give
`output.schema` a JSON Schema whose root is `type: object`; the agent's final answer must match
it. ORCA asks the agent for that shape, checks the answer, and records it as an artifact with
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
read-only, and ORCA records the findings, as the agent wrote them up, as a `text/markdown`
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
install, build, test or verify, under the same sandbox the agent's commands run in. ORCA's
permission rules decide the command first, as they would the agent's own command (matched by
`kind: execute` and its command line as the title). It runs only on an explicit allow: a rule
you wrote in the config or recorded in the permission sidecar, or a person's one-time allow. A
deny always wins. When the rules say ask, or the only allow is the policy's `default`, a
built-in default rule or a judge's recommendation, a person is asked; with nobody to ask, the
command does not run. ORCA records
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
- Only the Codex app-server driver (`driver: codex-app-server`, held, #1189) runs one, with
  Codex's `command/exec` in the sandbox ORCA checked when the thread started. On any other agent,
  and on the exec gate route (`codexExecGate`, #1171), where `command/exec` would bypass ORCA's
  gate, the step fails with `NOT_SUPPORTED` before anything runs.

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

Nothing limits how many agent sessions a daemon opens unless you say so: `parallel`
concurrency and plan dispatch concurrency shape one run or one plan, and two runs can each
fan out. Three optional caps in `orca.config.yaml` bound the whole daemon (#873):

```yaml
limits:
  maxAgentSessions: 6        # every agent session this daemon holds open, across all runs
  agentSlotWaitMs: 3600000   # optional: fail a step that waited an hour for a slot
hosts:
  - { id: box-b, type: ssh, host: box-b.example, maxSessions: 3 }   # sessions on that host
agents:
  - { id: claude, command: claude-code-acp, maxSessions: 2 }        # one provider/account
```

- **The default is unlimited.** A cap applies only when it is written; none is derived
  from the machine's cores or memory. Each must be a positive integer.
- A step takes one slot from every cap that applies to it when it opens an agent session.
  The cap bounds live agent processes, so the slot comes back only once the session's
  process is confirmed gone - after the step, at the end of the run for a `per-run` session
  (which holds its slot for the whole run), after a failed open (once the process it spawned
  has exited, even if cleanup gave up waiting), or after the agent's
  connection drops and ORCA has cleaned the process up. A queued open never starts beside a
  process that is still shutting down.
- Runs are still admitted at once. A step that cannot have a slot waits *before* it spawns
  anything: `step.waiting` with `on: agent-slot` and a detail such as
  `waiting for an agent slot: 3 of 3 in use on host box-b`. The run shows as blocked, the
  timeline shows the reason, and `orca-cli plan explain <slug>` lists it for a dispatched item.
  Cancelling the run takes the step out of the queue; restarting the daemon loses nothing,
  because a waiting step never opened a session.
- Waiters for the same cap go in order: steps in a plan by plan priority, other steps by
  age, and the two sides by age. A step bound for another host or agent is not held up by a
  full one.
- Caps are read from the current configuration each time, so applying an edit that raises
  one lets waiting steps go at once.
- A `per-run` agent keeps its slot until its run ends, and a run cannot move on while one of
  its own steps waits. So when a cap is full only of `per-run` sessions of the waiting step's
  **own** run (two `per-run` agents in one run under a daemon cap of one), no slot can ever
  come back: that step fails at once with `CONFIG_INVALID`, naming the cap and the agents
  holding it. Raise the cap or make those agents `per-step`.
- When the slots in the way are pinned by runs *above* the step, or by other runs whose own
  children wait on the queue, the wait may never end - but not provably (a `parallel` with
  `join: any` can finish another way and cancel the waiting branch). Those steps are never
  failed as impossible: their wait reason adds "it may never be granted", and
  `limits.agentSlotWaitMs`, when you set it, fails any wait longer than that with
  `STEP_TIMEOUT`. With no deadline set, a long queue is never cut off. A session already
  being torn down never counts as stuck.
- A delegating agent (`type: orca-daemon`) is also held to its **remote daemon's** cap
  (#884): that daemon's own `limits.maxAgentSessions`, as its `hello` reports it at each
  delegated session. This daemon never holds more delegated sessions open to one remote than
  that cap; the rest wait here with a detail such as
  `waiting for an agent slot: 2 of 2 in use on remote build-box (its limits.maxAgentSessions)`.
  A remote with no cap is unlimited. Until a remote has answered once since this daemon
  started, its cap is taken to be 1, so a fan-out never runs ahead of a limit nobody has read
  yet. The remote enforces its cap itself too, which is what bounds several parents that
  share it: their steps beyond it wait there.
- A slot whose agent process exit cannot be confirmed stays held - the process may still be
  running - and `agents.list` reports it as `teardownUnconfirmed`, with a warning in the log.
- A cancel always wins: a step cancelled while waiting, or after its slot was granted but
  before its session opened, spawns nothing and gives the slot back.
- `hello` reports the daemon-wide cap, sessions open and queue depth; `agents.list` adds the
  per-agent and per-host caps and use (optional fields; older clients ignore them).

## Delegating steps to another daemon

An agent of `type: orca-daemon` does not start a process: it hands each of its steps to
another ORCA daemon, which runs a named workflow there as one of its own runs (#883). The
remote is reached over SSH with the same tunnel the desktop app's SSH profiles use (#874):
typed fields only, no ssh config file read. A remote takes delegated steps only once it is
enrolled, and only over the host keys and with the credential enrollment recorded.
[Running across machines](MULTI-MACHINE.md) compares this with SSH-hosted agents and the
app watching several daemons, with a worked worker and parent config.

```yaml
remotes:
  - id: build-box
    name: Build box
    destination: ci@build-box.example     # user@host
    identityFile: /home/me/.ssh/id_ed25519
    # sshPort, jump: {destination, sshPort, identityFile}, remotePort (default 6722)
agents:
  - id: remote-builder
    type: orca-daemon
    profile: build-box                    # a remotes[].id
    workflow: build                       # the workflow the remote daemon runs per step
    # promptVar: prompt                   # the remote workflow variable the task arrives in
    # gitRef: refs/heads/release/0.8      # a full branch or tag the remote allows (below)
    roles: [builder]
```

One-time setup: enroll the remote. With no credential saved for it, enrollment has the
remote's own ORCA CLI issue one over the same verified ssh:

```sh
# on build-box: its host key's fingerprint
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
# on this machine
orca-cli remote enroll build-box --host-key SHA256:...    # plus --jump-host-key for a jump host
```

The remote runs `<serverCommand> auth issue delegate-<this workspace id> --preset client
--workflow-scope <each workflow this config's agents delegate there>` (with `--config
<serverConfig>` when set): a credential that may start only those workflows and see only the
runs it started. Enrollment checks it like any other and saves it in its own file,
`auth/remotes/<id>.<credential id>.token`, readable only by this user; the enrollment record
names that file. Enrolling again reuses it while the route and host keys are unchanged.
`orca-cli remote enroll <id> --issue` replaces it. The ssh login must be able to run that CLI
(`remotes[].serverCommand`: `orca-cli` for a desktop install; omitted, it is `orca`, as before
0.8.1, which on Ubuntu Desktop is the screen reader).

A workspace the desktop app set up in first-run refuses `orca-cli remote enroll`, because only the
daemon the app launched may write it. Enroll there from the app's Config surface, under
**Remote daemons**: the app's daemon runs the same enrollment through `remotes.enroll`, with
the same lock, checks and files ([#1206](https://github.com/cschadewitz/Project_Orca/issues/1206),
[multi-machine setup 4](MULTI-MACHINE.md#4-a-parent-daemon-delegating-to-remote-daemons)).

Before anything is saved, enrollment checks what the credential may actually do there: the
remote must take delegated runs, and the credential must be able to start every workflow this
config delegates to it. An issued one must be scoped to exactly those workflows and to its own
runs; one that no longer fits (the config now delegates other workflows) is replaced.

The enrollment record is written last, so an enrollment that fails or is cut off at any step
leaves the previous one in use. Only one enrollment of a remote runs at a time
(`auth/remotes/<id>.json.lock`; a lock left by a process that is gone is taken over), and none
runs while delegations to that remote are still in progress, since a new enrollment would
strand them. The other way round, a delegated step that starts while its remote is being
enrolled waits for the enrollment to finish before it sends anything; if the enrollment
replaced the record it was about to use, the step is refused with nothing sent and can be
retried. Each file enrollment writes is flushed together with its directory, so the order holds
across a power loss. Windows cannot flush a directory, so there enrollment does not issue
credentials: save one by hand, as below.

Every credential enrollment issues carries a label unique to that request, and is listed in
`auth/remotes/<id>.json.pending-revoke` before the request is sent and again before a newer
enrollment replaces it. A listed credential is revoked only on the daemon that issued it: over
the same route and host keys, at the same workspace, and only once that daemon's own credential
list shows the label. Anything that cannot be proven or revoked yet (another daemon issued it,
a delegation still uses it, or the request never arrived) stays listed with the reason and a
warning. The next enrollment retries; otherwise run `orca-cli auth revoke <credential id>` on the
daemon that issued it and remove the entry.

To use a credential issued by hand instead, save it first and enroll as above:

```sh
# on build-box, in the remote daemon's workspace
orca-cli auth issue parent-daemon --preset client --json > build-box.token
# on this machine
install -m 600 build-box.token auth/remotes/build-box.token   # or set remotes[].credentialFile
```

`orca-cli remote enroll` trusts a host key only when it is already pinned in
`auth/remotes/<id>.known_hosts` (`.jump` for the jump host) or matches a fingerprint you give.
A host that presents any other key is refused before anything, the credential included, is
sent to it. Enrollment then pins the keys, checks the credential, and records in
`auth/remotes/<id>.json` the workspace and principal the remote daemon names and the
credential's id (never the secret). From then on a delegated step:

- opens SSH trusting only the enrolled keys; a changed or missing key refuses the step before
  any byte reaches the remote;
- sends the bearer only if the credential file still holds the enrolled credential;
- refuses before admitting anything unless the remote daemon names the enrolled workspace and
  principal, and binds the admission to them.

Enroll again after replacing the credential, or after the remote's workspace or host keys
change on purpose (remove the old `known_hosts` file first for new host keys).

- **The step's task becomes a remote run, once.** The step's rendered prompt (without ORCA's
  deliverable instructions) is passed as the remote workflow's `prompt` variable, and the run
  is admitted with `runs.admit` under a key derived from this run and the step's first
  attempt. Before anything is sent, a receipt is written under the store's `delegations/`,
  bound to the enrollment and to the remote target and workflow: after a re-enrollment or a
  retarget, an earlier delegation's receipt is never acted on (its step is refused instead).
  A retried step, or this daemon after a restart, reads the receipt: it sends the same key
  again while the answer is unknown (the remote replays it), follows a run that was admitted
  (and brings back the artifacts of one that already succeeded: a succeeded run stays the
  step's result across its retries), and starts new remote work only once the earlier run is
  known to have ended without success, or known never to have been admitted.
- **A protected value stays protected on the remote (#363).** When the task holds a value
  this run protects (a `sensitive` launch input, or a secret value read for the run), the
  admission names the prompt variable in `sensitiveVars` and sends each original protected
  value the task holds in `protectedValues`, on the same authenticated admission. The remote
  keeps the prompt as it would a declared `sensitive` input, in its encrypted execution store,
  and redacts each value on its own wherever it appears: run views, events, notifications,
  logs and artifact bodies it serves. An agent there that repeats the value apart from the
  rest of the task is redacted too. The value stays in the bytes the agent wrote (its checkout
  and the stored artifact blob), as on this daemon.
  - Only a remote whose `hello` lists both `sensitiveVars` and `protectedValues` in
    `admitFields` (protocol 2.11) is sent such a task. Every admission opens a connection of
    its own, asks `hello` on it, and goes on that same connection only if the answer
    positively names the enrolled workspace and still lists both fields; a `hello` with no
    workspace identity is not a match. A remote that no longer lists them (a restart onto an
    older build) is refused the step (reason `protocol`), and another workspace or none is
    refused with `scope-changed`. If the connection breaks after the check, the admission is
    not sent on another one: the attempt starts again with a new connection and a new check.
    A remote that does not know the fields refuses the admission outright, since its
    parameters are strict.
  - An artifact whose body held a protected value comes back redacted. The remote's
    `maxBytes` limit applies to the body as sent, so one that redaction makes too long is not
    sent. The copy is checked against the size and digest the remote reports for what it
    sent: that proves the copy arrived intact, not that the redaction was complete.
  - Detection matches the values as they appear in the task, so a value transformed by the
    template (encoded, split) is not recognised; keep sensitive inputs out of delegated
    prompts where you can.
- **The work is the remote daemon's.** It appears in that daemon's run list, owned by the
  credential's principal, and its audit log names that principal on the admission.
- **The remote run records where it came from.** A remote whose `hello` lists `origin` in
  `admitFields` (protocol 2.6) records
  this daemon's workspace id, the parent run and the step as the run's `origin` (on
  `runs.list` and `runs.get`); its audit record of the admission names the principal and that
  run (the origin itself stays out of the audit log). The origin is what the admitting
  principal stated; the principal is what the remote authenticated. Only canonical ids are
  taken, and an origin a remote secret happens to match is left off the remote's public view.
  A remote that does not list it is delegated to without one; a step whose earlier admission
  stated one is refused (reason `protocol`) by a remote that no longer takes it, rather than
  replayed differently.
- **Progress shows on the step.** Remote step milestones and the remote agents' updates
  appear as the step's agent output.
- **Remote gates are asked here.** A question the remote run (or a child run the remote's
  records tie to it) opens is forwarded as a question on this step; the answer is sent back
  to the remote. Free-text remote questions
  are left to be answered on the remote daemon.
- **Cancelling cancels the remote run, and never starts one.** So does the step's turn
  timeout (`turnTimeoutMs`, 30 minutes by default; raise it for long remote work). Cancelled
  while an admission's answer is unknown, this daemon fences the key (`admissions.fence`:
  from then on no admission under it can start a run, however late it arrives) or, if a run
  was already admitted, cancels it. A cancel counts as done only once the remote run is seen
  ended; until then every later session to that remote takes it up again.
- **A dropped connection reattaches.** The session keeps the remote run id and its place in
  the run's log and keeps trying until the turn's deadline. Once the log shows the run ended,
  the session reads the run's result until it gets it.
- **Artifacts come back.** When the remote run succeeds, each of the step's `produces`
  entries is matched to an artifact of the remote run's own succeeded steps with the same
  `name` (or, without a name, the same `kind`). Its text is checked against the remote's
  record (size and sha256) and written where the step collects it.
- **Failures are typed.** `DELEGATION_REFUSED` (not retried) means the remote or the way to
  it refused for a reason a retry cannot fix: a refused credential, an incompatible
  protocol, a daemon that admits no runs (read-only, or an older ORCA), an unknown workflow,
  a remote that is not enrolled, a credential other than the enrolled one, a remote that
  names another workspace or principal, a changed or missing host key, failed SSH sign-in. `AGENT_TRANSPORT` means the remote could
  not be reached. `DELEGATED_RUN_FAILED` means the remote run ended without success; its
  error is in the step's error details.

### Working from a named git ref

With `gitRef`, each remote run works from that branch or tag, named in full
(`refs/heads/feature/login`, `refs/tags/v1.2.0`): a short name could match a branch and a tag,
and a commit id is not accepted because a commit the remote's repository happens to hold says
nothing about where it came from. The remote daemon checks the ref before it admits the run,
then fetches it from its workspace's fetch remote (`workspace.fetchRemote`, default `origin`)
and gives the run its own checkout of the commit it named, recorded as the run's
`workspace.rootProvisioning` (`ref` and `baseCommit`). A retried or resumed run keeps that
commit; nothing is fetched twice.

Choosing a ref replaces the remote's default checkout, so it is the remote administrator's
decision, not the caller's: a `runs.admit` grant alone never lets a caller pick one. The remote
names the refs it allows in `workspace.allowedRefs`, each a full ref or a prefix ending in
`/*`, and refuses every other ref (and every ref when the list is absent or empty). It also
needs a workspace that gives each run its own checkout:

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

The remote checks the ref under exactly its name on the fetch remote (never Git's suffix
matching) and remembers the object it names (for an annotated tag, the tag object). It then
fetches only that ref, into a run-private ref, and refuses the run if the fetched object is
not the one it checked. The admission keeps that object
with its own record, so creating the run, and recovering an interrupted admission, use exactly
it rather than looking the ref up again. A ref that moved before the run was created ends the
admission with the failure code `GIT_REF_MOVED`, naming the ref (#956). That is final: no run
is ever created under that idempotency key, and replaying or reconciling it answers the same,
even if the ref moves back. The delegating step fails at once with `DELEGATION_REFUSED`, reason
`git-ref`, and a retry of the step admits again under a new key, from where the ref is now. The
same holds whether the move is seen before creation starts or only when provisioning fetches the
ref. The refusal is kept with the reserved run's own write-once record, so an older worker started on
the same store also never creates that run. If the worker cannot record the refusal, it answers
the usual reconcilable failure instead, and the next reconcile decides again. The fetch leaves the rest of the
repository alone: no remote-tracking refs, pruning, `FETCH_HEAD`, tags, submodules or automatic
maintenance. Listing and fetching run
with no prompts (no terminal, askpass or credential-manager prompt, and batch-mode SSH unless
`core.sshCommand` is set) and a deadline (30 seconds to list, 2 minutes to fetch); a remote
that does not answer refuses the ref. The checkout is prepared outside any agent sandbox, so
it runs no repository hook, fsmonitor command or submodule recursion, and every configured
filter driver is switched off: files are written as stored (a Git LFS file arrives as its
pointer).

ORCA does not push anything: the ref must already be on that remote (code sync beyond
fetching a named ref is out of scope). A remote that cannot check the ref out (another
workspace provider, a ref it does not allow, an unknown ref, a ref that is not a full branch
or tag name, a fetch remote that fails or times out) fails the step with `DELEGATION_REFUSED`
and reason `git-ref` before any run is admitted. A remote whose `hello` does not list `gitRef`
in `admitFields` (older than protocol 2.7) is refused with reason `protocol`, never run
without the ref.

Not yet: binary artifacts.

## MCP servers and skills for agent steps

ORCA can pass an agent session **outbound** MCP servers (servers the *agent* talks to, given
in ACP `session/new`) and select **skills** for it (#335). This is unrelated to ORCA's own
**inbound** MCP interface (`orca-cli mcp`, [mcp-operator.md](mcp-operator.md)), which lets an MCP
client drive ORCA.

Define each server and skill once, in a catalog in `orca.config.yaml`, then select from it at
four scopes, each applied over the one before:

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

- A selection is `replace: [...]`, or `enable: [...]` and/or `disable: [...]`. `replace` sets
  the whole list from that scope on and cannot be combined with the other two.
- The config scopes (`capabilities.workspace` and `agents[].capabilities`) may also list
  `available`: entries the agent does not get by default but a workflow or node may turn on.
- **A workflow or node can never grant more than the config permits.** It may turn on only
  what the workspace or agent scope enabled or listed as `available`, and an agent-scope
  `disable` or `replace` takes that permission away again. Anything else fails before the
  run starts, naming the field: `workflow.nodes.migrate.capabilities.mcpServers.enable[0]:
  ... agent 'claude' is not permitted to use it`.
- Unknown ids, an id listed twice, the same id in `enable` and `disable`, and a legacy inline
  server named like a catalog entry are all errors at the field that caused them: the config
  scopes when the config loads, workflow and node scopes when the workflow is validated and
  again when a run is launched under its role overrides.
- **Legacy `agents[].mcpServers` keep working unchanged.** Each inline server is on for its
  agent, as if it were in the catalog and enabled at the agent scope, so a config with no
  `capabilities` behaves exactly as before. Workflows and nodes can `disable` one by its `name`.
- One resolver decides what a step gets, and validation, the launch preview, the run's launch
  record and the session open all call it, so they agree. The preview lists every agent step,
  nested loop and parallel bodies included (a nested step under its qualified id, such as
  `review-loop::review`), with each server's and skill's id and the scope that decided it
  (`source`), plus a skill's version and content digest - never a command, argument or
  environment value. A nested graph runs under its workflow's scope; a `subworkflow` that
  names another workflow runs under that workflow's own.
- **What reaches an agent session.** The agent's own inline `mcpServers`, narrowed by any
  scope, as configured. A catalog server selected for a step reaches that step's session
  only when, at that session open (#337):
  1. the run's owner holds **one** current credential with `capabilities.use` whose grant
     covers the step's whole selected set: each server as it is defined now, on the
     agent's host and that host's endpoint (`orca-cli auth issue <principal> --mcp-server
     github@local`, or `--mcp-server '*'`; the `owner` preset grants every server). Grants
     on two credentials do not combine. A grant does not follow a server redefined to
     another command or a host id pointed at another machine, and a revoked or expired
     credential stops the next step, even one that would reuse a `per-run` session. The
     decision is asked again after any wait for a session slot, immediately before
     `session/new` hands the agent its servers, and before every prompt, so authority
     revoked while a step waits is not used; a `per-run` session refused there is closed
     and never handed to another step;
  2. the server's command resolves on the **agent's host** to an executable regular file,
     and the agent is handed that absolute path, so it starts what was checked and does
     not search again. Over SSH that is one quiet `command -v` on that host. ORCA never
     installs one, and never tries another host.

  Otherwise the step is refused before anything starts, naming the step and the server. A
  run with no recorded owner, or a daemon with no use decision, refuses catalog servers at
  launch.

  What a grant covers when a server is launched:
  - **The executable.** A grant for named servers covers only a server whose `command` is
    a **trusted executable** on the agent's host, checked there at every delivery: an
    absolute path that is the file itself (no extension appended, no `PATH`), canonical
    (no symbolic link, `.` or `..` anywhere on it), an executable regular file, and owned,
    with every directory above it up to `/`, by root or the account the agent runs as,
    writable by neither group nor others and carrying no ACL. So only an administrator of
    that host, or the agent's own account, can put another program at the granted path.
    Anything else (a file under `/tmp`, a symlinked `/bin/...`, a group-writable
    `/usr/local`, any Windows machine, whose permissions this check cannot read) runs only
    under `'*'`. A bare name
    (searched on the server's literal `env.PATH`, else the agent's, else the host's) or a
    relative path (resolved against the session's working directory, which is the run's
    workspace) is covered only by `'*'`, and `orca-cli auth issue` refuses to write a named
    grant for one.
  - **Arguments** are passed exactly as configured, and the grant pins them. ORCA does not
    resolve them; a relative path in an argument is the server's to interpret, in the
    session's working directory.
  - **Environment.** The server's configured `env` is pinned by the grant, with secret
    references read on the agent's host under `secrets.use`. Anything else the server
    inherits comes from the agent process that starts it: the agent's configured `env` and
    what the agent passes on. That is the agent's behaviour, not something ORCA enforces.

  The executable being there is not proof the server works: the agent starts it, over
  ACP's stdio transport, which every ACP agent supports. Skills are delivered under the
  same decision; see [Skills](#skills).
- **Who decides.** The workspace and agent scopes live in `orca.config.yaml`, which only
  config authority can change. A workflow or node can only narrow that, or turn on what the
  agent permits. A caller's role override picks a different configured agent, and then that
  agent's ceiling applies (an override cannot name an unconfigured agent). The host is the
  agent's configured `hostId`: a run cannot move an agent to another host.
- A `per-run` session is reused only by steps that resolve to the same set; a step with a
  different set gets its own session.
- **Availability is not permission, and ORCA does not see every MCP call.** ORCA decides
  which servers an agent session is given and evaluates the
  [permission requests](#permissions) the agent sends over ACP. Calls an agent makes to an
  MCP server without asking are between the agent and that server: whether a given agent
  asks before each MCP tool call is its own behaviour, not something ORCA enforces. Nothing
  in a skill grants anything.

### Skills

A skill is a directory (or a single file) on the daemon's machine. ORCA never fetches or
installs one. Its identity is its catalog id, the author's `version` label, and a content
digest: `sha256:` over every file's relative path, size and bytes. A symbolic link inside a
skill is refused rather than followed. Set `digest: sha256:...` on the catalog entry to pin
the content; a skill whose files no longer hash to the pin is refused, and the error shows
the digest it found so you can review the change and update the pin. A run is pinned to its
configuration, so only a skill's files could change under it: a step whose skill no longer
hashes to what its launch recorded is refused rather than given the edited skill.

**How a skill reaches a session (#337).** A step's selected skills travel in its prompts,
not through any host's filesystem: every prompt the step sends starts with each skill file
as an ACP `resource` block, its text inline, named
`orca-skill://<id>/<file>?digest=<sha256:...>`. So no host path is involved, and a skill
on the daemon's machine reaches an agent on an SSH host the same way.

- The run's owner must hold one current credential with `capabilities.use` whose grant
  covers the step's whole set, servers and skills together. A named skill grant pins the
  content digest (`orca-cli auth issue <principal> --skill review`), so an edited skill needs a
  new grant; `--skill '*'` (and the `owner` preset) covers every skill. A wildcard is per
  kind: `--mcp-server '*'` grants no skill, and `--skill '*'` no server.
- The skill is read once at session open, hashed over exactly the bytes that are sent, and
  refused if that is not what the launch recorded. The configured path is resolved to its
  real place once, and every directory above it must be one only root or the daemon's
  account can change (owned by one of them, writable by no one else unless sticky, like
  `/tmp`). The walk goes through each directory's open descriptor, so a rename meanwhile
  cannot lead it outside the skill; every file and directory is opened without following a
  symbolic link and checked by its descriptor to be what the walk found. That walk needs a
  Linux daemon: elsewhere only a single-file skill can be delivered, and on Windows none.
  A step's skills share one budget, spent as they are read and never checked after: at most
  256 KiB together, counting each file's content and the block that names it (so empty
  files are paid for), and at most 64 files and directories together. A directory is
  listed one entry at a time and never past what is left.
  Every file must be UTF-8 text; a leading byte-order mark is kept in the text, so what is
  sent is exactly the bytes the digest names.
- The use decision is asked again before every prompt that carries the skills, so a grant
  revoked while the step waits sends nothing.
- The agent must say at `initialize` that it accepts embedded context
  (`promptCapabilities.embeddedContext`). One that does not is refused right after
  `initialize`, before `session/new` or `session/load` configures any MCP server, and the
  step fails; a `per-run` session that could not take the skills is closed rather than kept
  in the pool. ORCA does not fall back to leaving the skill out or pasting it in as plain
  text.
- **A skill is instructions, not authority.** It grants nothing: tool calls still go through
  the agent's permission policy and ORCA's asks. ORCA delivers the skills it lists in the
  preview and nothing else, but it cannot stop an agent from also loading skills of its own
  (for example from the user's home directory); those are not shown as selected.

## Secret references

An agent's `env`, or an MCP server's `env`, can name a credential instead of holding it
(#336). Say once in `orca.config.yaml` where each credential lives and on which host, then
refer to it by id:

```yaml
secrets:
  github-token: { host: local, provider: env, name: GITHUB_TOKEN }    # the daemon's environment
  db-password:  { host: build-box, provider: file, path: /etc/orca/db-password }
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

- **Delivered only under a grant.** At every session open the daemon asks whether the
  principal that owns the run (the root run's starter, as durably recorded) may use each
  secret, with its provider, on the host it is bound to, from that principal's credentials
  as they are *now*: a revoked or expired credential stops the next open. One credential
  must cover the whole use, including the run's workflow in its scope. A credential grants
  references with `orca-cli auth issue <principal> --secret github-token@local` (repeatable) or
  `--secret '*'`; the `owner` preset, which the local client's bootstrap credential uses,
  grants every reference, and no other preset grants any. A denial fails that step before
  anything is read, with `reason: unauthorized`. In standalone mode (no credentials file)
  the verified OS user owns the config and its secrets outright; with `orca-cli serve
  --unauthenticated-loopback` every local run may use every reference. A direct `orca-cli run`
  with `--cwd` or `--agent`/`--model` overrides records no owner and cannot use references,
  and `agents.ping` never starts an agent that uses one. See
  [secret-use-authority.md](secret-use-authority.md).
- **Only where it lives is configured, never the value.** `provider: env` reads a variable
  from the host's environment: the daemon's own on a local host, the remote login shell's on
  an SSH host. `provider: file` reads a file on the host whole, dropping one trailing newline;
  the path must be absolute.
- **A secret is only ever read on its own host.** Each definition is bound to one `host`. An
  agent may only refer to secrets bound to the host it runs on (its `hostId`), and the config
  does not load otherwise, naming the field: `agents[0].env.GITHUB_TOKEN: secret
  'db-password' is bound to host 'build-box', but this agent runs on 'local'`. There is no
  fallback: ORCA never uses a value of the same name from the daemon's environment, another
  host, or an earlier session. A reference in a catalog MCP server is read on the host
  of the agent it is given to, like any other in that session (#337).
- **Read at every session open.** The value is read on the host immediately before the agent
  process starts, and not cached, so a rotated value is used by the next session and a
  revoked one stops working then. A missing or unreadable value refuses the step before
  anything is spawned (`secret 'github-token' is unavailable: environment variable
  GITHUB_TOKEN is not set on host 'local'`). A `per-run` session keeps the values it was
  started with for its lifetime; a step that needs a fresh value needs a fresh session.
- **Read and delivered in one step, on one connection.** A local host reads the values in
  the daemon immediately before it starts the agent. Over SSH, the remote shell that is about
  to start the agent reads them itself, exports them, reports them back to ORCA on that same
  connection (for redaction and for MCP server env), and then becomes the agent: the machine
  that read a value is always the machine the agent runs on, never a second connection to
  something with the same host name. The remote host needs `base64` and `printenv`
  (coreutils).
- **Never on a command line.** Values travel through environment and shell variables only,
  so neither machine's process list shows them.
- **Only through a reference.** Every environment variable a secret on a host is read from
  (`provider: env`) is removed from what each agent on that host inherits, the
  `orca-cli agent ping` check included. An agent gets a credential only under the variables
  whose references name it.
- **Never written.** Config, drafts, launch records, provenance, events and logs hold the
  reference (`{ secret: github-token }`), never the value. As defense in depth, a value ORCA
  read is replaced with `[REDACTED]` in every event and log line the run writes afterwards,
  the run's parents included, in every artifact body ORCA records from then on (before it is
  stored, hashed, parsed for structured data or handed to planning), and in every error the
  session reports, its stderr tail included, before it is returned or written. This catches the
  value copied verbatim, not encodings, transformations or fragments of it, and it does not
  rewrite the files an agent leaves in its own workspace.
- **Moving from literal values.** A literal in `env` keeps working, but it is stored in
  `orca.config.yaml` as written, shown to anyone who can read the config, and only redacted
  from run output where ORCA recognises it as a credential. To move one, put the value where
  the host can read it (an environment variable of the daemon, or a file only the daemon's
  user can read), add a `secrets` entry bound to that host, and replace the literal with
  `{ secret: <id> }`.

### Choosing the secret at launch

A workflow can let whoever starts the run pick which configured secret a step uses (#363),
for example the deploy token of the target environment. Declare a launch input of type
`secret` and map it to an environment variable of the step's agent with `secretEnv`:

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

- **The launcher names a secret, never a value.** The input's value is the id of an entry in
  `secrets` (`orca-cli run deploy --var deployToken=prod-deploy`). Anything else, an unknown id,
  or a secret bound to another host than the step's agent is refused before the run is
  written, with `reason` `not-found` or `wrong-host`.
- **Agent environment only.** The step's session gets `{ secret: <id> }` under that variable
  and reads it like any other reference: on the agent's host, at session open, under the run
  owner's grant, redacted from everything the run writes. The value never enters the prompt,
  the model's context or the store; `{{ vars.deployToken }}` renders the id.
- **The secret the launch chose.** The id is read from the launch record in the private
  execution store, never from the run's working vars, so nothing a step sets later can point
  a step at another secret. Steps inside the workflow's own inline graphs (loop bodies,
  parallel branches) get the same sealed choice, whatever the working vars or a loop or
  branch overlay say by then. A registered child workflow is launched on its own inputs,
  checked and sealed when it starts, like any launch.
- **A process per step.** A step with `secretEnv` always gets an agent process of its own,
  opened for that step and closed with it, even for a `per-run` agent: it neither takes the
  pooled session nor leaves its own for the next step. Its agent slot is held for that step
  only. The run's pooled session, if idle, is closed first so it does not keep the slot the
  step needs under a cap (one still in a turn is closed when that turn ends, never under it),
  and the steps after it pool again. Each step's open asks for the grant
  again and reads the value again, so a revoked grant stops the next step before its process
  starts, and a rotated value is what the next step gets.
- **Checked when the workflow is validated.** Every `secretEnv` entry must name a top-level
  input of type `secret`. A `secret` input nested inside an object or array is refused.
- **Not across daemons.** A step whose agent delegates to another daemon cannot take a
  `secretEnv` mapping, and the launch is refused with `reason: unsupported`. A daemon with
  no use check refuses it with `reason: unauthorized`, as for any reference.

### Forking an earlier step's session

An agent step can branch the agent session of an earlier step of the same run instead of
starting with no history (#1140, held branch `feature/claude-agent-sdk`). It is incubating:
the step is refused with `NOT_SUPPORTED` unless the daemon runs with
`ORCA_INCUBATING=session-fork`, until forks are verified against the real Claude Code. Use it to start a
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

An agent step can hand its agent ORCA roles as subagents that run inside its own session (#1141,
held branch `feature/claude-agent-sdk`), for lighter work that does not need a session of its own.
It is incubating: the step is refused with `NOT_SUPPORTED` unless the daemon runs with
`ORCA_INCUBATING=role-subagents`, until it is verified against the real Claude Code:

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
  decided by the step's agent's rules alone. A call whose caller ORCA cannot place (a subagent
  id of no task Claude Code reported, an id and a type that disagree, or no id while a role
  subagent is running) is held to the step agent's and every role's rules, the strictest
  winning, and logged as `subagent: unattributed`. A role that no agent fills refuses the step
  with `CONFIG_INVALID`.
- **Not with ORCA's read.** An agent with `claudeCode.read: orca` refuses a step with
  `subagents` (`NOT_SUPPORTED`): ORCA's read cannot hold a role's read to the role's rules yet.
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

Prompt templates are Markdown files with front matter (`id`, `name`, `description`, `version`, `requires`,
`produces`; anything else lands in `meta`), rendered with
`{{ expr }}`, `{{#if}}…{{else}}…{{/if}}`, `{{#each xs as x, i}}…{{/each}}`,
`{{> partial-id}}` and `{{!-- comments --}}`. The expression language is documented in
`packages/core/src/expr/README.md`; the context in `docs/DATA-MODEL.md`.

ORCA appends the **deliverables block** to the rendered prompt of every node that declares
`produces`; do not repeat the file list by hand. Tell the agent *what good looks like* (sections, front‑matter fields).

### Prompt template packs

A workflow names its prompt templates by literal id (`template: sdlc/review`), and a **prompt
template pack** lets a run swap some of them without editing the YAML (#191). A pack is a directory
under `templates/<pack>/` whose files carry the front‑matter id `<pack>/<id>`; the default
`templates` glob loads it with everything else. When a run selects a pack — `--template-pack
<name>` on the CLI, `orca/template-pack` in an ACP session, `overrides.templatePack` on the
record — every agent step resolves `<pack>/<id>` first and falls back to `<id>`, so a pack
that overrides two of six templates inherits the other four. Partials (`{{> partials/… }}`)
are not looked up in the pack. `orca-cli validate --template-pack <name>` lists which templates
the pack overrides and which the validated workflows inherit, and fails with
`TEMPLATE_NOT_FOUND` on a pack that overrides nothing, so a typo cannot silently run the base
set; `run`, `submit` and `plan dispatch` refuse such a pack the same way. The shipped example is
`templates/strict/`, which replaces `sdlc/review` with a stricter review.

## Shipped workflows

- `workflows/ai-sdlc.yaml` — plan → design → spec‑gate → await‑deps → build ⇄ test → review ⇄ build → deploy.
  High‑risk specs stop at the gate; `await-deps` holds the build until build‑phase
  dependencies are satisfied; tests and review loop back with bounded budgets.
- `workflows/program.yaml` — decompose → register (plan) → assess‑risks → decide (matrix per
  open decision) → schedule → plan‑gate → dispatch (the item workflow per item,
  dependency‑ordered across the plan) → summarize.
- `workflows/plan-resume.yaml` — schedule → gate → dispatch with `scope: plan`; picks up
  work deferred by earlier requests (`orca-cli plan dispatch`).

Neither pins the item workflow on its `custom:plan-dispatch` node: both default
`vars.itemWorkflow` to `ai-sdlc`, and `orca-cli submit` / `orca-cli plan dispatch` override it with
`program.itemWorkflow` from `orca.config.yaml`, so the same setting steers both. The
precedence, stated once: an item that names its own `workflowId` wins; otherwise the node's
`workflow` pin, then `overrides.itemWorkflow` from the run's selection record (#186), then
`vars.itemWorkflow`. A pin that differs from the selection is logged as a warning, and the
dispatch result's `itemWorkflowSource` says which one applied (`node`, `override`, `var`).
On the command line, `--item-workflow <id>` on `orca-cli submit` and `orca-cli plan dispatch` writes
`overrides.itemWorkflow`, so it beats `program.itemWorkflow` for that one run without a config
edit. `--workflow` on `orca-cli plan dispatch` keeps its meaning: it picks the *program* workflow
to run instead of `plan-resume`, never the item workflow, and one with no
`custom:plan-dispatch` node is refused with `CONFIG_INVALID` before anything starts (#126).

Render any of them as Mermaid with `pnpm run orca graph <id>` (or `orca-cli validate --mermaid`).
