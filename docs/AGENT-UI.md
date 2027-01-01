# Agent-designed views

This page is for anyone who turns agent-designed views on, writes a view spec, gives an agent
the tools to propose one, or adds a component or a data source. It says what a view is, how one
is proposed and kept, what it may be made of, what bounds it, and what the security model does
and does not cover.

Agent-designed views are **experimental**, behind the flag `agent-ui` (#1963, promoted in #1978).
The flag is off by default. The owner turns it on for the daemon, and for the CLI in that
workspace for `orrery ui`, in one of these ways ([Workstreams](WORKSTREAMS.md)):

- **Settings in the app.** A change that turns the flag on shows its warning in the review, and
  Save stays disabled until the owner accepts it for that exact review.
- **`experimental: { agent-ui: true }` in `orrery.config.yaml`, edited directly**, or
  **`ORRERY_EXPERIMENTAL=agent-ui`** in the environment. Neither passes through that review, so
  neither asks for an acceptance first.

Whichever path turned it on, a daemon names the warning in its log (a `warn` line with
`feature: "agent-ui"`) when it starts with the flag on, and again when an applied configuration
turns it on. The warning says that views are experimental, that an agent holding `ui.propose`
can save views the person will see, that a view shows only what its viewer may read, read by
the daemon as them, that nothing in a view can act, and that without the `coordinator` flag
only outside agents and `orrery ui` can propose views.

With the flag off a daemon lists no `ui.*` method, creates no `ui-views` directory, and the app
shows the seven surfaces it always had.

Read next:

| For | Read |
| --- | --- |
| The decision and its threat table | [ADR 0016](adr/0016-agent-designed-ui.md) |
| What the security tests prove, fixture by fixture | [AGENT-UI-SECURITY.md](AGENT-UI-SECURITY.md) |
| The permissions and the method matrix | [daemon-security.md](daemon-security.md) |
| The tools an agent gets, and `orrery ui` | [mcp-operator.md](mcp-operator.md#agent-designed-ui-tools-1973) |
| The Views surface in the app | [design/100-agent-designed-views.md](design/100-agent-designed-views.md) |
| The journal a view is stored in | [DATA-MODEL.md](DATA-MODEL.md#view-and-journal-modelui-viewts) |
| What a phone could draw of a view | [`fixtures/agent-ui-v1/MOBILE.md`](../packages/protocol/fixtures/agent-ui-v1/MOBILE.md) |

The tables on this page between `generated:agent-ui` comments are made from the registries in
`@orrery/protocol`. Do not edit them by hand: see [Regenerating the tables](#regenerating-the-tables).

## What a view is

A view is a screen somebody asked for, kept as data. An agent, or a person at a terminal,
writes a **view spec**: one JSON object that names components from a closed catalog and binds
them by name to read-only data sources from a second closed catalog. The daemon stores the
spec, and fills it in for the person looking at it.

```json
{
  "spec": { "major": 1, "minor": 0 },
  "title": "Waiting on me",
  "data": {
    "waiting": { "source": "inputs.list", "limit": 20 }
  },
  "root": {
    "id": "root",
    "kind": "stack",
    "children": [
      {
        "id": "open",
        "kind": "stat",
        "label": "Open inputs",
        "value": { "data": "waiting", "field": "$count" },
        "noun": "input"
      },
      {
        "id": "inputs",
        "kind": "table",
        "data": "waiting",
        "columns": [
          { "field": "run", "label": "Run" },
          { "field": "question", "label": "Question" },
          { "field": "openedAt", "label": "Opened" }
        ],
        "empty": "Nothing is waiting on you."
      }
    ]
  }
}
```

- `spec` is the spec version. `title` is one line, shown in Orrery's frame around the view, in
  the list and in the palette. `summary` is optional.
- `data` maps a binding id to `{ source, params?, limit? }`. `source` is an id from the
  data-source catalog; `params` must fit that source's own strict schema.
- `root` is a tree of nodes. A node is `{ id, kind, ...props, children? }`: `kind` is an id
  from the component catalog and the other keys are exactly that kind's props.

What a spec cannot hold:

- **No code and no markup.** Every schema is strict, so a key no schema names (`style`,
  `class`, `html`, `href`, `src`, an `on*` handler, an expression) is an error
  (`unknown-key`), never passed through. There is no way to compute, format, concatenate or
  branch.
- **No data.** A spec names queries. It never carries a row.
- **No URL that is followed.** A URL in a `note` is text. A row links to its own object from a
  typed id the daemon returned, never from a string in the spec.
- **No control.** The catalog has no input, form, button, link, image, dialog, menu or tab,
  and no free colour or tone.
- **No hidden text.** Every string is NFC, trimmed and bounded, and holds no control, bidi,
  zero-width, private-use or other invisible character.

`validateUiSpec` (`packages/protocol/src/agent-ui-spec.ts`) is the one validator. The daemon
runs it before a spec is stored and again when one is read, the app runs it before anything is
drawn, and the CLI runs it for a person. It answers the parsed spec with any warnings, or a
bounded list of issues `{ path, code, message }`.

### Spec versions

<!-- generated:agent-ui:spec:start -->
This build reads and writes spec `1.1`.

| Spec | Added |
| --- | --- |
| `1.0` | The ten component kinds and twelve data sources of v1. |
| `1.1` | Sources runs.countByTime, plan.dependencies, workflow.nodes and workflow.edges; kinds timeline, workflow-graph and dependency-graph. |
<!-- generated:agent-ui:spec:end -->

`spec.major` must be this build's, or nothing is drawn. A spec uses a kind or a source only
when its own `spec.minor` is at least the minor that kind or source arrived in (`spec-version`
otherwise). A writer (the daemon at save, `ui.views.validate`, the CLI) refuses a spec whose
minor is newer than its own. A reader (the app) keeps each node of a kind it does not know as
a placeholder that holds the node's id and the kind's name and nothing else, and draws the
rest of the view; a daemon that does not know a source answers that binding `unavailable`.

## How a view is proposed, revised and kept

Two authorities act on a view, and the daemon tells them apart by the credential a call came
through, never by anything the call says.

| Who | Holds | May |
| --- | --- | --- |
| A proposer: an agent | `ui.read`, `ui.propose` | Read the catalog, validate a spec, list and read the principal's own views and the comments on them, and save a draft or a revision. |
| The owner: the person, through the app or the CLI | those, and `ui.manage`, `ui.data.read` | Everything a proposer may, and: choose the revision they see, keep, pin, unpin, rename, delete, write and resolve a comment, and see a view's data. |

<!-- generated:agent-ui:grants:start -->
| Grant | Methods |
| --- | --- |
| `ui.read` | `ui.catalog`, `ui.views.validate`, `ui.views.list`, `ui.views.get`, `ui.feedback.list` |
| `ui.propose` | `ui.views.save` |
| `ui.manage` | `ui.views.activate`, `ui.views.pin`, `ui.views.unpin`, `ui.views.rename`, `ui.views.delete`, `ui.feedback.add`, `ui.feedback.resolve` |
| `ui.data.read` | `ui.data.query` |
<!-- generated:agent-ui:grants:end -->

`ui.changed`, the notification that a view changed, also needs `ui.read`, and is sent only to
the view's owner.

1. **Propose.** `ui.views.save` with a spec and no `viewId` makes a new view. It is a
   **draft**, its first revision is the current one, and its title is the spec's `title`. An
   agent does this with the `propose_ui_view` tool; a person can with `orrery ui save`.
2. **Revise.** `ui.views.save` with `viewId` and `expectedRevision` (the view's latest revision
   as the writer read it) appends a revision. A save never moves the current revision, whoever
   makes it. The new revision waits as the view's latest. It may carry a `note` saying what
   changed, and `addresses`, the ids of open comments it answers.
3. **Comment.** The person writes a comment on a revision, or on one component of it by node
   id (`ui.feedback.add`). A proposer can read comments (`ui.feedback.list`) and can write or
   resolve none. A revision that says it addresses a comment marks it and leaves it open; only
   the person resolves one (`ui.feedback.resolve`), and nothing reopens it.
4. **Keep.** The person makes a revision the one they see with `ui.views.activate`, which also
   keeps a draft. Pinning (`ui.views.pin`) keeps a draft too. A draft nobody keeps is removed
   by the daemon 14 days after it last changed.
5. **Delete.** `ui.views.delete` removes the view: the daemon records the deletion first, and
   from then on the view answers as one that does not exist. Removing the view is not the same
   as erasing its text. After recording the deletion the daemon rewrites the view's local
   journal to drop the title, specs, notes and comments; if that rewrite fails, the delete
   still succeeds, answers `purged: 0`, and the daemon tries the rewrite again at its next
   start that is not read-only. So a successful delete does not by itself prove the text was
   erased from disk. The answer also says where copies may remain that the daemon cannot
   reach: backups and exported copies.

A view belongs to the principal whose credential saved it. No request names an owner, and
another principal's view answers every method exactly as a view that does not exist
(`UI_VIEW_INVALID`, `details.reason: "missing"`).

The daemon records who wrote each revision from the call it verified
(`packages/daemon/src/ui/caller.ts`): a `person` when the credential holds `ui.manage` and the
call did not come through the daemon's coordinator gateway, and an `agent` in every other case, with the credential id
and the route (`credential`, or `coordinator` for the daemon's own coordinator gateway). A view
belongs to a coordinator thread only when that gateway made the call for the thread's session.
`ui.views.save` has no field for an author, a route or a thread, and its strict params refuse
one.

### Asking the coordinator for a view

With both the `coordinator` and `agent-ui` flags on, a person can get a view from the
coordinator and change it by talking to it (#1974). The loop:

1. **Ask once.** In a coordinator thread, the person asks for a view ("show me a dashboard of
   active work"). The coordinator calls `propose_ui_view`. The first proposal of a view in a
   thread is an approval card, in the panel and in Attention. The card is drawn from the
   daemon's own reading of the spec (`proposed`, protocol 2.164), never from the spec itself:
   whether it is a new view or a revision of which view from which revision, the title as
   text, every data source it reads with the permission that read needs, the number of
   components, of notes in the coordinator's words and of comments it says it addresses, and
   the spec's size. A proposal with no reading the app can draw offers Deny only. Approving
   covers later revisions of the same view from the same thread; each later revision is made
   without a card.
2. **Preview on Views.** The proposal is a draft, or a proposed revision beside the one the
   person sees. In the panel, the proposal's tool row names the view as a link that opens it
   on the Views surface, with the panel still docked beside it. Nothing the person sees
   elsewhere changes until they keep it.
3. **Comment.** The person turns Comment on and writes comments on the view or on one of its
   components.
4. **Ask the coordinator to revise.** A view the daemon bound to a thread (its `threadId`)
   has this control on the Views surface. It reads the view's open comments again and sends
   the person's own message to that thread: the view's title and id, the revision on screen,
   and up to 20 open comments by id, place and text. The coordinator can read them itself
   with `get_ui_feedback`. The message is bound to the connection the view was shown under,
   and is not sent once that moved. The control is off, saying why, when the daemon has no
   coordinator, when no thread proposed the view, and while the daemon is not answering.
   Once the message is sent, the thread opens in the docked panel.
5. **Compare, then keep.** The coordinator's revision arrives as a proposed revision. The
   person compares it with the one they see, and uses it (and pins it), or not. Only the
   person's own `ui.views.activate` changes what they see.

The scripted suite (`packages/daemon/test/coordinator-views-1974.test.ts`) runs this loop with a
stand-in model in every CI run. With a real model it is the `coordinator-views` live case of
`memory-live-acceptance.yml` (`packages/cli/test/coordinator-views-live-1974.test.ts`, opt-in,
dispatched by hand on main, $5 at most by the shared proxy's estimate). Its comment is made from the
model's own first draft: drop one column of the first table and show fewer rows. Revision 2 must make
both changes on that table and keep its source and filters. That case uploads a
redacted recording of the run: the specs proposed, the daemon's reading of each, the tool calls and
the outcome. The passing recording of run 51193099683 (`claude-haiku-5-5`, about $0.38) is committed at
`packages/protocol/fixtures/agent-ui-v1/recorded/coordinator-views-1974.json` and listed in the
fixtures' manifest under `recorded`. From then on CI checks that every spec in it still validates
and every `proposed` still reads as recorded
(`packages/daemon/test/coordinator-views-recorded-1974.test.ts`).

### What is not built yet

- **The coordinator only proposes.** It cannot keep, pin, use or delete a view, and a turn
  nobody asked for (a watch waking it) cannot propose one. Outside the coordinator, a view is
  proposed by an outside MCP client on a proposer's credential, or saved with `orrery ui save`.
- **No preview inside the chat panel.** A proposal is looked at on the Views surface.
- **The app cannot author a spec.** It has no call for `ui.views.save`.
- **No agent-authored code.** There is no sandboxed frame and no `agent-ui-sandbox` flag in
  the flag registry. ADR 0016 names it as a possible later phase.
- **A view does not act.** No component runs, cancels, answers or publishes anything.
- **No phone renderer**, no sharing of a view between principals, and no view on a linked
  daemon.

## The component catalog

`UI_COMPONENTS` in `packages/protocol/src/agent-ui-catalog.ts`. A node's `kind` is one of
these, and its other keys are exactly the props listed. A key ending in `?` is optional. A
kind with children needs at least one.

<!-- generated:agent-ui:components:start -->
| Kind | Since | Children | Draws | Props | What it is |
| --- | --- | --- | --- | --- | --- |
| `stack` | `1.0` | yes | none | None | Children top to bottom. |
| `grid` | `1.0` | yes | none | `columns`: a whole number, 1 to 4 | Children in one to four columns, which collapse when the view is narrow. |
| `section` | `1.0` | yes | none | `title`: text, at most 80 characters | A titled region with children. |
| `note` | `1.0` | no | none | `text`: text, at most 600 characters | Short plain prose from the view's author. Never markup; a URL in it is text. |
| `stat` | `1.0` | no | `record`, `rows` | `label`: text, at most 80 characters; `value`: { data, field }; `of?`: { data, field }; `noun?`: text, at most 40 characters | One count with its noun, optionally of a second count. A count field, or $count of a rows binding. |
| `status-counts` | `1.0` | no | `groups` | `label?`: text, at most 80 characters; `data`: an id | Runs per status: each status present as glyph, word and count. |
| `bar-list` | `1.0` | no | `groups` | `data`: an id; `label`: { field, as? }; `value`: { field }; `noun?`: text, at most 40 characters; `empty?`: text, at most 120 characters | Labelled rows with one quiet bar each and the count printed. |
| `table` | `1.0` | no | `rows` | `data`: an id; `columns`: 1 to 8 of { field, label, as? }; `empty?`: text, at most 120 characters | Rows and typed columns. |
| `list` | `1.0` | no | `rows` | `data`: an id; `primary`: { field, as? }; `status?`: { field, as? }; `meta?`: { field, as? }; `empty?`: text, at most 120 characters | Compact rows: a primary field, an optional status and an optional meta. |
| `key-value` | `1.0` | no | `record` | `data`: an id; `pairs`: 1 to 12 of { field, label, as? } | Named values of one record. |
| `timeline` | `1.1` | no | `rows` | `data`: an id; `label?`: text, at most 80 characters; `noun?`: text, at most 40 characters; `empty?`: text, at most 120 characters | Runs over time: one bar per bucket with a segment per status, every count printed. Draws runs.countByTime. |
| `workflow-graph` | `1.1` | no | `rows` | `nodes`: an id; `edges`: an id; `steps?`: an id; `label?`: text, at most 80 characters; `empty?`: text, at most 120 characters | One workflow's graph, read-only: workflow.nodes and workflow.edges of the same workflow, optionally with one run's steps (run.steps) overlaid. |
| `dependency-graph` | `1.1` | no | `rows` | `items`: an id; `edges`: an id; `label?`: text, at most 80 characters; `empty?`: text, at most 120 characters | One plan's dependency graph, read-only: plan.items and plan.dependencies of the same plan. |
<!-- generated:agent-ui:components:end -->

`{ data, field }` names one value of one binding. `{ field, as? }` names a field of the
binding the component is bound to, and `{ field, label, as? }` gives it a heading.

The 1.1 kinds bind by what a source answers, not by a source's name (`UI_NEEDED_FIELDS`). The
two bindings of a graph must name the same workflow or the same plan (`UI_GRAPH_SUBJECT`).

## The data-source catalog

`UI_DATA_SOURCES` in the same file. A binding names one of these ids; nothing else can be
queried. Each source reads one existing daemon method, as the viewer, and needs the permission
that method needs.

<!-- generated:agent-ui:sources:start -->
| Source | Since | Reads through | Needs | Answers | Params | Asked again after | What it is |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `runs.list` | `1.0` | `runs.list` | `runs.read` | `rows` (50 by default, at most 100) | `status?`: 1 to 16 of: `running`, `waiting`, `succeeded`, `failed`, `cancelled`, `blocked`, `held`, `stale`; `outcome?`: 1 to 16 of: `success`, `failure`, `cancelled`; `workflowId?`: an id; `roots?`: true or false; `parentRunId?`: an id; `requestId?`: an id; `workItemId?`: an id; `createdWithin?`: `PT1H`, `P1D`, `P7D`, `P30D` | `run.changed` | Runs, newest first. |
| `runs.countByStatus` | `1.0` | `runs.list` | `runs.read` | `groups` (at most 8) | `outcome?`: 1 to 16 of: `success`, `failure`, `cancelled`; `workflowId?`: an id; `roots?`: true or false; `parentRunId?`: an id; `requestId?`: an id; `workItemId?`: an id; `createdWithin?`: `PT1H`, `P1D`, `P7D`, `P30D` | `run.changed` | How many runs are in each status. |
| `runs.countByWorkflow` | `1.0` | `runs.list` | `runs.read` | `groups` (at most 20) | `status?`: 1 to 16 of: `running`, `waiting`, `succeeded`, `failed`, `cancelled`, `blocked`, `held`, `stale`; `outcome?`: 1 to 16 of: `success`, `failure`, `cancelled`; `workflowId?`: an id; `roots?`: true or false; `parentRunId?`: an id; `requestId?`: an id; `workItemId?`: an id; `createdWithin?`: `PT1H`, `P1D`, `P7D`, `P30D` | `run.changed` | How many runs each workflow has, largest first; the top twenty. |
| `run.steps` | `1.0` | `runs.get` | `runs.read` | `rows` (50 by default, at most 100) | `runId`: an id | `step.changed` | The step attempts of one run, in scheduling order. |
| `inputs.list` | `1.0` | `inputs.list` | `runs.read` | `rows` (50 by default, at most 100) | `kind?`: 1 to 16 of: `decision`, `permission`, `question`; `runId?`: an id | `input.opened`, `input.answered`, `input.invalidated` | Open inputs: what is waiting on a person. |
| `agents.list` | `1.0` | `agents.list` | `agents.read` | `rows` (50 by default, at most 100) | None | `agent.changed` | The configured agents and their health. |
| `agents.sessionSlots` | `1.0` | `agents.list` | `agents.read` | `record` | None | `agent.changed` | Agent sessions open and queued, and the cap when one is set. |
| `claims.list` | `1.0` | `claims.list` | `runs.read` | `rows` (50 by default, at most 100) | `runId?`: an id | `run.changed` | Work items claimed by a run. |
| `plans.list` | `1.0` | `plans.list` | `plan.read` | `rows` (50 by default, at most 100) | None | `plan.changed` | The plans in this workspace. |
| `plan.items` | `1.0` | `items.list` | `plan.read` | `rows` (50 by default, at most 100) | `planId`: an id; `status?`: 1 to 16 of: `pending`, `ready`, `in-progress`, `blocked`, `done`, `failed`, `cancelled`; `classification?`: 1 to 16 of: `ready`, `running`, `waiting`, `held`, `unschedulable`, `done`, `failed`; `requestId?`: an id | `plan.changed` | The work items of one plan. |
| `plan.schedule` | `1.0` | `schedule.get` | `plan.read` | `record`, `groups` (at most 7) | `planId`: an id | `plan.changed` | One plan's schedule: how many items are in each class, open risks and open decisions. |
| `workflows.list` | `1.0` | `workflows.list` | `workflows.read` | `rows` (50 by default, at most 100) | None | `workflows.changed` | The registered workflows. |
| `runs.countByTime` | `1.1` | `runs.list` | `runs.read` | `rows` (30 by default, at most 30) | `window`: `P1D`, `P7D`, `P30D`; `by?`: `created`, `finished`; `outcome?`: 1 to 16 of: `success`, `failure`, `cancelled`; `workflowId?`: an id; `roots?`: true or false; `parentRunId?`: an id; `requestId?`: an id; `workItemId?`: an id | `run.changed` | Runs per hour over a day, or per day over a week or thirty days, counted by the status each run has now. |
| `plan.dependencies` | `1.1` | `dependencies.list` | `plan.read` | `rows` (100 by default, at most 100) | `planId`: an id; `status?`: 1 to 16 of: `open`, `satisfied`, `failed`, `waived` | `plan.changed` | The dependencies of one plan: the edges its dependency graph draws, oldest first. |
| `workflow.nodes` | `1.1` | `workflows.get` | `workflows.read` | `rows` (100 by default, at most 100) | `workflowId`: an id | `workflows.changed` | The nodes of one workflow's top-level graph, as written on disk. |
| `workflow.edges` | `1.1` | `workflows.get` | `workflows.read` | `rows` (100 by default, at most 100) | `workflowId`: an id | `workflows.changed` | The edges of one workflow's top-level graph, by node id. |
<!-- generated:agent-ui:sources:end -->

An aggregate (`runs.countByStatus`, `runs.countByWorkflow`, `runs.countByTime`, `$count`)
counts the rows the caller can see. It is never a store-wide total.

### Fields

A source answers only the fields listed here. The list is an allowlist: a value it does not
name never leaves the daemon through a view. No source reads event text, agent output,
artifact bodies, configuration, secrets, memory or host telemetry, and no field is a number
the runtime does not have (no percentage, ETA or cost).

<!-- generated:agent-ui:fields:start -->
| Source | Shape | Field | Type | What it is |
| --- | --- | --- | --- | --- |
| `runs.list` | `rows` | `run` | `id` (`run`) | The run, by name. |
| `runs.list` | `rows` | `status` | `status` | The run's status. |
| `runs.list` | `rows` | `outcome` | `machine` | How a finished run ended: success, failure or cancelled. |
| `runs.list` | `rows` | `workflowId` | `machine` | The workflow the run runs. |
| `runs.list` | `rows` | `workflowVersion` | `machine` | The version of that workflow. |
| `runs.list` | `rows` | `waitingOn` | `machine` | What a parked run is parked on. |
| `runs.list` | `rows` | `waitingSince` | `time` | When the run entered the wait it is in. |
| `runs.list` | `rows` | `createdAt` | `time` | When the run was created. |
| `runs.list` | `rows` | `startedAt` | `time` | When the run started. |
| `runs.list` | `rows` | `finishedAt` | `time` | When the run finished. |
| `runs.list` | `rows` | `durationMs` | `duration` | Start to finish, or start to now while it runs. |
| `runs.list` | `rows` | `agentId` | `machine` | The agent of the run's most recent session. |
| `runs.list` | `rows` | `workItem` | `id` (`workItem`) | The work item the run is about. |
| `runs.list` | `rows` | `errorCode` | `machine` | The error code of a failed run. |
| `runs.countByStatus` | `groups` | `status` | `status` | The status the group counts. |
| `runs.countByStatus` | `groups` | `count` | `count` | How many rows are in the group. |
| `runs.countByWorkflow` | `groups` | `workflowId` | `machine` | The workflow the group counts. |
| `runs.countByWorkflow` | `groups` | `count` | `count` | How many rows are in the group. |
| `run.steps` | `rows` | `step` | `id` (`step`) | The step attempt, by its node. |
| `run.steps` | `rows` | `nodeId` | `machine` | The workflow node the step ran. |
| `run.steps` | `rows` | `status` | `status` | The step's status. |
| `run.steps` | `rows` | `attempt` | `count` | Which attempt at the node this is. |
| `run.steps` | `rows` | `startedAt` | `time` | When the step started. |
| `run.steps` | `rows` | `durationMs` | `duration` | Start to finish, or start to now while it runs. |
| `run.steps` | `rows` | `agentId` | `machine` | The agent the step ran on. |
| `inputs.list` | `rows` | `gate` | `id` (`gate`) | The open input. |
| `inputs.list` | `rows` | `kind` | `machine` | decision, permission or question. |
| `inputs.list` | `rows` | `run` | `id` (`run`) | The run that is waiting. |
| `inputs.list` | `rows` | `question` | `text` | What is being asked, cut to 200 characters. |
| `inputs.list` | `rows` | `openedAt` | `time` | When the input opened. |
| `agents.list` | `rows` | `agent` | `id` (`agent`) | The agent, by name. |
| `agents.list` | `rows` | `kind` | `machine` | Which coding agent it is. |
| `agents.list` | `rows` | `host` | `machine` | The host it runs on. |
| `agents.list` | `rows` | `health` | `health` | Its handshake health. |
| `agents.list` | `rows` | `defaultModel` | `machine` | The model it runs when a step names none. |
| `agents.sessionSlots` | `record` | `inUse` | `count` | Agent sessions open now. |
| `agents.sessionSlots` | `record` | `queued` | `count` | Steps queued for a session. |
| `agents.sessionSlots` | `record` | `max` | `count` | The daemon-wide session cap, when one is configured. |
| `claims.list` | `rows` | `workItem` | `id` (`workItem`) | The claimed work item. |
| `claims.list` | `rows` | `run` | `id` (`run`) | The run holding the claim. |
| `claims.list` | `rows` | `claimedAt` | `time` | When it was claimed. |
| `plans.list` | `rows` | `plan` | `id` (`plan`) | The plan, by title. |
| `plans.list` | `rows` | `key` | `machine` | The plan's key. |
| `plan.items` | `rows` | `item` | `id` (`workItem`) | The work item, by title. |
| `plan.items` | `rows` | `slug` | `machine` | The item's key within its request. |
| `plan.items` | `rows` | `status` | `machine` | The item's own status (not a run status). |
| `plan.items` | `rows` | `classification` | `schedule` | Where the scheduler puts the item. |
| `plan.items` | `rows` | `priorityBand` | `machine` | critical, high, normal or low. |
| `plan.items` | `rows` | `riskLevel` | `machine` | The item's risk exposure level. |
| `plan.items` | `rows` | `claimRun` | `id` (`run`) | The run holding a claim on the item. |
| `plan.items` | `rows` | `updatedAt` | `time` | When the item last changed. |
| `plan.schedule` | `record` | `ready` | `count` | Items ready to run. |
| `plan.schedule` | `record` | `running` | `count` | Items running. |
| `plan.schedule` | `record` | `waiting` | `count` | Items waiting on dependencies. |
| `plan.schedule` | `record` | `held` | `count` | Items held for risk. |
| `plan.schedule` | `record` | `unschedulable` | `count` | Items that cannot be scheduled. |
| `plan.schedule` | `record` | `done` | `count` | Items done. |
| `plan.schedule` | `record` | `failed` | `count` | Items failed. |
| `plan.schedule` | `record` | `openRisks` | `count` | Open risks. |
| `plan.schedule` | `record` | `highestRiskLevel` | `machine` | The highest level among open risks. |
| `plan.schedule` | `record` | `openDecisions` | `count` | Decisions not made yet. |
| `plan.schedule` | `groups` | `classification` | `schedule` | The schedule class the group counts. |
| `plan.schedule` | `groups` | `count` | `count` | How many rows are in the group. |
| `workflows.list` | `rows` | `workflow` | `id` (`workflow`) | The workflow, by name. |
| `workflows.list` | `rows` | `version` | `machine` | The version on disk. |
| `workflows.list` | `rows` | `nodeCount` | `count` | Nodes in its top-level graph. |
| `workflows.list` | `rows` | `edgeCount` | `count` | Edges in its top-level graph. |
| `runs.countByTime` | `rows` | `start` | `time` | When the bucket starts. |
| `runs.countByTime` | `rows` | `end` | `time` | When the bucket ends; later than the answer's asOf for the bucket in progress. |
| `runs.countByTime` | `rows` | `total` | `count` | Runs in the bucket. |
| `runs.countByTime` | `rows` | `running` | `count` | Runs in the bucket that are running now. |
| `runs.countByTime` | `rows` | `waiting` | `count` | Runs in the bucket that are waiting now. |
| `runs.countByTime` | `rows` | `succeeded` | `count` | Runs in the bucket that are succeeded now. |
| `runs.countByTime` | `rows` | `failed` | `count` | Runs in the bucket that are failed now. |
| `runs.countByTime` | `rows` | `cancelled` | `count` | Runs in the bucket that are cancelled now. |
| `runs.countByTime` | `rows` | `blocked` | `count` | Runs in the bucket that are blocked now. |
| `runs.countByTime` | `rows` | `held` | `count` | Runs in the bucket that are held now. |
| `runs.countByTime` | `rows` | `stale` | `count` | Runs in the bucket that are stale now. |
| `plan.dependencies` | `rows` | `from` | `id` (`workItem`) | The dependent work item. |
| `plan.dependencies` | `rows` | `to` | `id` (`workItem`) | The work item it depends on, when the target is one. |
| `plan.dependencies` | `rows` | `targetKind` | `machine` | What it depends on: work-item, decision or external. |
| `plan.dependencies` | `rows` | `type` | `machine` | blocks, soft or informs. |
| `plan.dependencies` | `rows` | `requiredBy` | `machine` | The dependent's phase by which it must hold; start means before dispatch. |
| `plan.dependencies` | `rows` | `status` | `machine` | The stored status: open, satisfied, failed or waived. |
| `plan.dependencies` | `rows` | `state` | `machine` | The scheduler's live evaluation: satisfied, waiting, failed or waived. |
| `plan.dependencies` | `rows` | `updatedAt` | `time` | When the dependency last changed. |
| `workflow.nodes` | `rows` | `node` | `machine` | The node's id within its workflow. |
| `workflow.nodes` | `rows` | `type` | `machine` | The node's type: start, end, agent, decision, gate and so on. |
| `workflow.nodes` | `rows` | `name` | `text` | The author's name for the node, when it has one. |
| `workflow.edges` | `rows` | `from` | `machine` | The node the edge leaves. |
| `workflow.edges` | `rows` | `to` | `machine` | The node the edge enters. |
<!-- generated:agent-ui:fields:end -->

### Field types

The field's type decides how a value is drawn, never the spec: machine text is mono, a name is
sans, a status is a glyph and a word. Each type allows one presentation in v1; any other `as`
is refused (`presentation-not-allowed`).

<!-- generated:agent-ui:field-types:start -->
| Field type | Presentations (`as`), the default first |
| --- | --- |
| `id` | `object` |
| `status` | `status` |
| `health` | `health` |
| `schedule` | `schedule` |
| `time` | `time` |
| `duration` | `duration` |
| `count` | `count` |
| `machine` | `machine` |
| `text` | `text` |

- Id kinds: `run`, `step`, `gate`, `workItem`, `plan`, `agent`, `workflow`.
- Data shapes: `rows`, `record`, `groups`. Every `rows` binding also has `$count`: how many rows match.
- Windows a filter may name: `PT1H`, `P1D`, `P7D`, `P30D`.
- Windows a count over time may cover: `P1D` (24 buckets of an hour), `P7D` (7 buckets of a day), `P30D` (30 buckets of a day); by `created` or `finished`.
<!-- generated:agent-ui:field-types:end -->

A relative window is resolved by the daemon against its own clock when the binding is queried.
A spec never holds an instant.

## How a view gets its data

`ui.data.query` names a view, a revision and optionally some of that revision's bindings. It
never takes a source or params of the caller's own: only a query that sits in a stored,
validated revision of the caller's own view can run.

For each binding the daemon calls the source's method through the guarded method table again,
as the caller, with the caller's credential read again at each read
(`packages/daemon/src/ui/data/access.ts`). The operation check, the run and plan scopes and
the list filters are then exactly those of a direct call. Each binding answers on its own:

| State | Means |
| --- | --- |
| `ok` | The shapes the source declares, with `asOf` and the notifications after which a client asks again. |
| `forbidden` | The caller lacks the permission the source's method needs. The answer names the permission. |
| `not-found` | A run, plan or workflow the binding names that the caller cannot see. The same answer as one that does not exist. |
| `unavailable` | A source or params this daemon does not know, a read that failed, or an answer that does not fit the bounds even with no rows. |

An answer lists its fields with their types once, then values by field name, so a reader
without the catalog entry still knows what each value is. Where every row belongs to one object,
the answer names it once as `subject` (`{ idKind, id }`, protocol 2.188): the run of `run.steps`
and the workflow of `workflow.nodes`. The daemon reads that id from the method's result, no spec
can name it, and it is how a node of a workflow graph opens its step or its workflow. A run's `subject` also has
`workflowId`, the workflow it ran: the graph overlays no run of another workflow, and offers a
step only where the two ids match. A value is a string, a number,
`{ id, name? }` or `null`. Every text and machine cell is made one inert line of at most 200
characters by the daemon (`uiInertText`). Rows past a byte bound are left out from the end and
the answer says `truncated`.

Past 60 calls a minute a principal, the call answers `UI_RATE_LIMITED` with
`details.retryAfterMs`. A call through the coordinator's gateway is refused whatever its
principal holds.

## Limits

<!-- generated:agent-ui:limits:start -->
A spec (`UI_LIMITS`), checked by the validator:

| Limit | Value | What it bounds |
| --- | --- | --- |
| `specBytes` | 65536 (64 KiB) | A spec as canonical JSON (sorted keys, no white space), in UTF-8 bytes. |
| `nodes` | 200 | Components in a view, the root included. |
| `depth` | 8 | Levels of nesting, the root being level 1. |
| `bindings` | 16 | Data bindings a view may declare. |
| `columns` | 8 | Columns of a `table`. |
| `rows` | 100 | Rows one binding answers, and the most a `limit` may ask for. |
| `rowsDefault` | 50 | Rows a binding answers when it names no `limit`. |
| `drawnRows` | 1000 | The render budget: rows a whole view may draw, summed over every component that draws data. |
| `groups` | 20 | Groups a `groups` binding answers, and rows a `bar-list` draws. |
| `pairs` | 12 | Pairs of a `key-value`. |
| `gridColumns` | 4 | Columns of a `grid`. |
| `gridNesting` | 2 | Grids on one path from the root: a grid may hold a grid, and no deeper. |
| `notes` | 6 | `note` components in a view. |
| `graphs` | 4 | `workflow-graph` and `dependency-graph` components in a view (spec 1.1). |
| `timeBuckets` | 30 | Buckets a `runs.countByTime` binding answers, and bars a `timeline` draws (spec 1.1). |
| `noteChars` | 600 | Characters of one `note`. |
| `noteLines` | 8 | Lines of one `note`. |
| `titleChars` | 80 | Characters of a view's `title`. |
| `summaryChars` | 200 | Characters of a view's `summary`. |
| `labelChars` | 80 | Characters of a label, a section title or a column heading. |
| `emptyChars` | 120 | Characters of the line a data component shows when its binding answers nothing. |
| `nounChars` | 40 | Characters of the noun a count agrees with. |
| `idChars` | 64 | Characters of a node id or a binding id. |
| `refChars` | 200 | Characters of an id a binding's params name (a run, a plan, a workflow). |
| `filterValues` | 16 | Values of one enumerated filter. |
| `issues` | 50 | Issues one validation answers; the rest are counted, not listed. |

A view's data (`UI_DATA_LIMITS`), held by the daemon:

| Limit | Value | What it bounds |
| --- | --- | --- |
| `bindingBytes` | 65536 (64 KiB) | One binding's answer as JSON, in bytes. |
| `resultBytes` | 262144 (256 KiB) | A whole `ui.data.query` result, in bytes. |
| `cellChars` | 200 | A text or machine cell, in UTF-16 units; the daemon cuts a longer value. |
| `callsPerMinute` | 60 | `ui.data.query` calls a principal may make in a minute. |

What the daemon keeps (`UI_VIEW_QUOTAS`):

| Quota | Value | What it bounds |
| --- | --- | --- |
| `views` | 100 | Views one owner holds, drafts and kept together. |
| `drafts` | 20 | Drafts one owner holds. |
| `revisions` | 50 | Revisions one view holds; past it the oldest that is neither current nor latest is dropped. |
| `draftDays` | 14 | Days after its last change that a draft nobody kept is removed. |
| `noteChars` | 500 | Characters of a revision's change note. |
| `feedbackChars` | 1000 | Characters of one comment. |
| `feedback` | 200 | Comments one view holds, open and resolved together. |
| `addresses` | 50 | Comments one revision may say it addresses. |
<!-- generated:agent-ui:limits:end -->

The validator checks the spec limits before a spec is stored and the app checks them again
before it draws (`packages/app/renderer/src/agent-ui/budget.ts`, which reads the same numbers).

**The render budget.** `drawnRows` is the rows a whole view may draw, summed over every
component that draws data. A `table` or `list` counts its binding's `limit`, or the source's
default when it names none. A `bar-list` or `status-counts` counts the most groups its source
answers. A `key-value` counts its pairs and a `stat` counts one. A `timeline` counts its
buckets, and a `workflow-graph` or `dependency-graph` counts its nodes and its edges. Many
components on one binding each count: the binding is read once and drawn once a component. A
view over the budget is refused with `too-many-rows` at `root`. `uiDrawnRows(spec)` and
`uiNodeDrawnRows(node, data)` are exported, and a renderer draws at most `uiNodeDrawnRows`
rows for a node, so a daemon that answers more rows than the spec asked for cannot spend more
than the budget.

### Issue codes

The codes this build's validator writes. `emoji` and `sentence-case` are advice beside a valid
spec and never a refusal. A reader takes any well-formed code, so a later minor can add one.

<!-- generated:agent-ui:issue-codes:start -->
`not-json`, `too-large`, `too-deep`, `too-many-nodes`, `too-many-bindings`, `too-many-notes`, `too-many-rows`, `spec-version`, `invalid`, `unknown-key`, `forbidden-key`, `forbidden-character`, `not-nfc`, `untrimmed`, `too-many-lines`, `too-long`, `too-many-items`, `unknown-kind`, `unknown-source`, `invalid-params`, `limit-not-allowed`, `duplicate-id`, `unknown-binding`, `unused-binding`, `wrong-data-shape`, `unknown-field`, `wrong-field-type`, `presentation-not-allowed`, `grid-nesting`, `too-many-issues`, `emoji`, `sentence-case`
<!-- generated:agent-ui:issue-codes:end -->

## The security model

A view spec is untrusted input, whoever wrote it. That includes the daemon's own coordinator:
what an agent read may be trying to steer it. The design does not depend on a model resisting
an instruction.

| Claim | Where it is held |
| --- | --- |
| A spec is data over a closed catalog. | Strict schemas; no key passes through. Spec strings reach the page as text nodes and `title` attributes only. `agent-ui-guard.test.ts` reads the renderer folder's source and fails on `dangerouslySetInnerHTML`, on an `href`, `src` or `style` attribute, and on a class name that is not written out in the source. |
| A view shows its viewer nothing their own calls would not. | Each binding is resolved by the daemon as the caller, through the guarded method table. Out of scope answers as not found. |
| An agent reads no view's data. | `ui.data.query` needs `ui.data.read`, which a proposer does not hold, and no tool calls it. |
| An agent proposes; only a person keeps. | Every decision about a view and every comment needs `ui.manage`. The guard refuses a proposer and audits the denial, and the view service refuses again. A save never moves the current revision. |
| No request says who wrote a revision. | The author, the route and the thread are recorded from the verified call. |
| A view cannot make a renderer or the daemon work without bound. | The limits above, the render budget, per-node error boundaries in the app, row and byte caps, the rate limit and the quotas. |
| The app does not trust that a daemon validated. | It runs the budget and `validateUiSpec` itself, and parses every answer against the protocol's schema, before it draws. |
| A view cannot pass as Orrery. | No control, link, image or tone in the catalog. The frame around a view (its name, who designed the revision, when its data was read) is Orrery's and outside what a spec can draw. A view's name never reaches the title bar, Attention, the waiting count or an OS notification. |

ADR 0016 has the full threat table, and [AGENT-UI-SECURITY.md](AGENT-UI-SECURITY.md) says which
test holds each row.

### What it does not cover

- **A false note.** A view can say something untrue, in at most six notes of 600 characters,
  each labelled as the author's. It cannot make Orrery do anything.
- **A badly designed view.** A person can keep one.
- **Who is on the other end of a credential.** The daemon tells a person from an agent by the
  grants of the credential a call came through. A person who hands an agent their own
  credential, one that holds `ui.manage`, has given it their authority, and the daemon records
  its saves as theirs. The MCP adapter offers no `propose_ui_view` on such a credential, which
  keeps the common mistake from passing silently; it cannot prevent a program from calling the
  daemon directly with it.
- **How often a real model is steered.** The injection tests use a scripted agent that obeys
  everything. That bounds the outcome and says nothing about a model's rate. One recorded pass
  with three Claude models (#2253) had none of them put the planted text in a view; it is one run,
  not a rate ([AGENT-UI-SECURITY.md](AGENT-UI-SECURITY.md)).
- **The approval card is the coordinator's only gate.** Through the coordinator, the first
  proposal of a view in a thread is a card the person approves (#1974), and that approval covers
  later revisions of the same view from the same thread. Nothing reads a `threadId` or any other
  field as proof that somebody approved a proposal: the daemon finds the approval in the thread's
  own journal.
- **Look-alike letters and stacked combining marks.** They are visible, normal text and the
  validator accepts them. The defence is the frame, the note style, and a renderer that clips
  a note to its own box.
- **Rate limits on saves and validations.** Only `ui.data.query` is rate limited.
  `ui.views.save` is bounded by the quotas and `ui.views.validate` by the transport's request
  size and the validator's bounds.
- **Erasure.** A delete removes the view at once, but rewriting its journal to drop the text
  can fail and is then retried at the next writable start, so an acknowledged delete is not
  proof that the text is gone from the store. It never reaches backups or exported copies,
  and says so.

## Adding a component or a data source

Both catalogs are registries: one definition in `@orrery/protocol` and exactly one
implementation per host. An addition is a spec minor and a protocol minor (block 2.140 to
2.149 is reserved; `packages/protocol/src/version.ts`). Ask first whether the catalog should
grow: it deliberately has nothing that acts, links, loads or styles, and no source over free
text.

### A component

1. Add the kind to `UI_COMPONENTS` with `since` set to the new minor, a one-line `summary`,
   whether it takes `children`, the data shapes it draws and a strict `props` schema built
   from the bounded pieces (`uiText`, `UiIdSchema`, `UiFieldRefSchema`). Raise
   `UI_SPEC_VERSION.minor` and add a line to `UI_SPEC_MINORS`.
2. In `agent-ui-spec.ts`, add the node schema and its type to the union, the checks that bind
   its fields to a source's, and, if it draws data, a case in `uiNodeDrawnRows`. A test holds
   every kind that draws data to a count, so a new kind cannot be added outside the render
   budget.
3. In the app, add one component under `packages/app/renderer/src/agent-ui/components/`, its
   entry in `registry.ts` and its word in `outline.ts`. Both tables are typed by the catalog,
   so the renderer does not compile until each has the kind. Compose the design system's
   primitives and read [design/RULES.md](design/RULES.md) first; a new primitive goes in
   `@orrery/design`.
4. Add a valid fixture and the invalid ones that matter under
   `packages/protocol/fixtures/agent-ui-v1/` and list them in `manifest.json`.
   `packages/protocol/test/agent-ui-catalog.test.ts` names the kinds the catalog holds; update
   it on purpose.
5. Regenerate the tables on this page, add the kind to
   [`MOBILE.md`](../packages/protocol/fixtures/agent-ui-v1/MOBILE.md) (a test fails while it is
   missing), and add a changelog fragment.

### A data source

1. Add the source to `UI_DATA_SOURCES`: the daemon read method it calls and the permission
   that method needs, a strict `params` schema of enumerated values, typed ids, booleans and
   fixed windows only, the shapes it answers with a field allowlist (a type and a path on the
   read model for every field), and the notifications that make an answer stale.
2. Add its resolver to `UI_DATA_RESOLVERS` in `packages/daemon/src/ui/data/resolvers.ts`. The
   table is typed by the catalog, so the daemon does not compile without it. A resolver
   reaches data only through `env.invoke`, the guarded table called as the viewer. It never
   reads a store or a read model, and an aggregate counts the viewer's own rows.
3. The catalog test checks that every declared field exists on the read model and that the
   params are closed. The daemon's scope and canary tests
   (`ui-data-scope-1968.test.ts`, `ui-data-canary-1968.test.ts`) compare each source with the
   caller's own direct call and look for planted secrets in every answer. Extend them where
   the new source needs a case of its own.
4. Add a canned answer under `fixtures/agent-ui-v1/data/` if a renderer needs one, then do
   steps 4 and 5 above. In `MOBILE.md`, say which fields a device projection would have to
   withhold.

## Regenerating the tables

The generator is `packages/protocol/test/fixtures/agent-ui-docs.ts`, and
`packages/protocol/test/agent-ui-docs.test.ts` fails when a table on this page is not what the
registries make. To rewrite the page after changing a registry:

```sh
ORRERY_WRITE_FIXTURES=1 pnpm exec vitest run packages/protocol/test/agent-ui-docs.test.ts
```

Markdown is not formatted by Prettier in this repository, so there is no formatter to run
after. The same test checks that the example spec on this page validates with no warnings.
