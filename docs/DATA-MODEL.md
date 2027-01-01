# Data model

All types are zod schemas in `packages/core/src/model/` and exported from `@orrery/core`, and
from `@orrery/core/schemas` for code that has to run in a browser (see `packages/core/src/schemas.ts`).
Generated temporal identifiers are prefixed ULIDs (`req_…`, `wi_…`, `run_…`, `step_…`, `art_…`, `evt_…`, `sess_…`,
`plan_…`, `dep_…`, `risk_…`, `dec_…`, `pev_…`, `hi_…` for human‑input requests).
Keyed planning entities also use deterministic IDs from `keyedId` in
`packages/core/src/ids.ts`. Treat all IDs as opaque; do not infer a timestamp from every ID.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/diagrams/data-model-dark.svg">
  <img alt="The data model: a Plan holds Requests, Dependencies, Risks, Decisions and PlanEvents; a Request has WorkItems; a WorkItem has at most one Run; a Run has StepRuns and OrreryEvents; a StepRun has Artifacts and child Runs." src="assets/diagrams/data-model-light.svg">
</picture>

## Request (`model/request.ts`)

The large ask. `source` records where it came from (`manual`, `issue`, `kepler-task`,
`t3code-thread`, `acp-session`, `api`). `programRunId` links to the program run.

## WorkItem

One deliverable slice. `slug` is stable and human‑readable (used in artifact paths and
branch names; unique per plan). `dependsOn` holds the dependency *references* as written
(see below); once registered, `Dependency` records are authoritative. `parentId` builds an
epic → feature → task tree. `status` moves `pending → in-progress → done | failed | cancelled | blocked` (the schema
also declares `ready`, which nothing writes today).
`runId` links to the SDLC run that delivered it. Both are *projected* from the dispatching
run's event log rather than written by the dispatcher (`blocked` excepted - see
`docs/PLANNING.md`). Planning fields: `planId`, `priority`
(`critical | high | normal | low`), `produced` (artifact kind → newest artifact id, what
stage‑level dependencies test) and `deferredReason`. The `decomposition` artifact's front
matter (`DecompositionSchema`: `items[]`, `risks[]`, `decisions[]`, `rationale`) is the
agent‑facing shape that `custom:plan-register` turns into plan records.

## Plan, Dependency, Risk, Decision (`model/plan.ts`)

| entity | fields worth knowing |
| --- | --- |
| `Plan` | `key`, `requestIds`, `policy` (`strategy`, `concurrency`, `riskAppetite`, `holdAboveAppetite`, `mitigateFirst`, `orderSoftDependencies`, `weights`), `riskMatrix` (`scale`, `thresholds`) |
| `Dependency` | `from` (item id), `target` (`{kind: work-item, workItemId, stage?}` \| `{kind: decision, decisionId}` \| `{kind: external, key}`), `type` (`blocks` \| `soft` \| `informs`), `requiredBy` (phase, default `start`), `status` (`open` \| `satisfied` \| `failed` \| `waived`), `origin`, `resolution` |
| `Risk` | `key`, `category`, `likelihood`, `impact`, `status` (`open → mitigating → mitigated | accepted | realized → closed`), `mitigation`, `contingency`, `triggers`, `affects[]`, `mitigatedBy[]` |
| `Decision` | `key`, `question`, `criteria[]` (`weight`, `direction`), `options[]` (`scores{}`), `scale`, `result` (ranking, margin, confidence, pivotal criteria), `chosen`, `decidedBy` (`matrix` \| `agent` \| `human`); the items it gates are derived from `Dependency` records (`decisionBlocks`) |

Dependency references (`DependencyRef`, string or `{ on, type, stage, requiredBy, rationale }`):
`other`, `other@spec`, `other#build`, `soft:other`, `informs:other@spec`, `decision:key`,
`external:key`. `parseDependencyRef()` normalises them; `on` takes the same grammar as the
string form, and an object field that contradicts a prefix or suffix in `on` is an error.
Only `parseDependencyRef()` checks the grammar (the schema checks shape), so every intake
path runs it and reports failures. Agent‑facing input shapes are
`RiskInputSchema`, `DecisionInputSchema`, `RiskRegisterSchema` (front matter of a
`risk-register`) and `DecisionMatrixArtifactSchema` (front matter of a `decision-matrix`).

A plan key (`PlanKeySchema`) is kebab‑case, at most 48 characters (`SLUG_MAX_LENGTH`, kept
beside the schema so `slugify` cannot drift from it) and never starts or ends with `-` —
the same shape whether Orrery generated it or an agent wrote it in front matter (#117).

## Plan journal (`model/plan-events.ts`)

`{ id, seq, planId, at, type, origin, payload }` with `origin.kind` ∈ `decomposition | artifact |
agent | human | api | system` (+ `runId`, `artifactId`, `actor`). Types: `plan.created/updated`,
`request.linked`, `work-item.added/updated`, `dependency.added/resolved/bound`,
`risk.raised/updated`, `signals.rejected`, `decision.opened/updated/resolved`, `schedule.computed`,
`dispatch.started/finished/deferred`. Stored as `plans/<planId>.jsonl`, sequenced on disk the
same way as a run's event log: an append holds `plans/<planId>.jsonl.lock` while it numbers
and writes the record, so two processes over one store extend one journal.

## Memory entry and journal (`model/memory.ts`, `model/memory-events.ts`)

Experimental behind the `project-memory` flag (#1387, #1814); see [PROJECT-MEMORY.md](PROJECT-MEMORY.md). The design is
[ADR 0012](adr/0012-project-memory.md). A `MemoryEntry` (`mem_…`) has `kind`, `owner`
(`{kind: shared}` \| `{kind: user, principal}`), `place` (`{kind: everywhere}` \|
`{kind: project, workspace}` by workspace identity \| `{kind: repo, repo}` by `repoIdentity`: `github.com/owner/name` on github.com, the remote's transport and path as written elsewhere),
`text`, `why`, `topic`, `sources` (at least one), `trust`, `level` (`L1`–`L3`), `status`
(`proposed | active | stale | superseded`), `visibility`, `validFrom`, `lastConfirmed`,
`supersedes` / `supersededBy` and `copyOf` / `copies`. The journal (`mev_…`, gap-free `seq` from
0) holds `memory.added/activated/confirmed/marked-stale/superseded/level-moved/forgotten`;
`reduceMemory` (`memory/reduce.ts`) folds it into the entries, and `memoryInScope` /
`selectMemory` (`memory/scope.ts`) decide what a session may read.

## Coordinator thread and journal (`model/coordinator.ts`)

Experimental, behind the `coordinator` flag (#1908); the design is [ADR 0014](adr/0014-coordinator-agent.md).
A thread (`thr_…`) is one conversation between a person and the daemon's coordinator agent,
owned by the principal who opened it. Its journal (`cev_…`, gap-free `seq` from 0) is the source
of truth: `thread.opened/renamed/closed`, `message.user/agent`, `turn.started/finished/interrupted`,
`tool.called/result` (arguments and results as `sha256:` digests and the ids they named, never
bodies) and the action gate's `action.proposed/decided/started/executed` (#1885). `reduceCoordinatorThread`
(`coordinator/reduce.ts`) folds it into the thread and refuses an event that does not follow.
An action (`act_…`) names the exact call it gates: the same tool and `argsDigest` as the recorded
`tool.called`, and it keeps the arguments themselves (`args`, at most 64 KiB) because they are what
the person approves; a thread page leaves them out and `coordinator.actions.list` returns them. Only
the thread's owner decides an action as a person, and an approval names the `argsDigest` it
approves. Both deadlines are checked against event time: an approval at or after the proposal's
`expiresAt` is refused, the approval sets an execution deadline `executeBy`, and an `action.started`
at or after it is refused; the daemon may expire a proposed action from `expiresAt` and lapse an
approval whose call never started from `executeBy`, never earlier, and never a started one.
`action.started` carries the call's idempotency key (`coordinator:<actionId>`); `action.executed`
follows it, repeating its time, with an outcome `ok`, `failed` or `unknown` (a restart found the
start and no outcome, or the call's answer did not fit the tool's contract, `receipt-malformed`)
and the receipt. `attempted: false` marks a call the daemon refused before dispatch (`failed`
only; for example `lapsed`, when `executeBy` passed while the call was being prepared), so no
effect was attempted. Every time is an ISO 8601 instant with an offset, compared
as an instant (`coordinatorInstant`, `coordinatorDeadlinePassed`). A gated call's final `tool.result` follows its action
(`denied` after a denial, expiry or withdrawal; `ok` or `error` after its execution). A call that
is no action of its own but was covered by an executed, ok approval (a workflow draft's, #1891)
names it in its `tool.result` as `coveredBy`. A publish action's `args` (#1892) hold, under
`reviewed`, the daemon's review of the draft it publishes (the diff the card shows, and under
`reviewed.writes` every other file publish writes: a starter's new templates and the layout
sidecar); its `callArgsDigest` is then the agent's call. `action.decided` with a `mandateId` is refused for the
`ask-always` tools (`COORDINATOR_ASK_ALWAYS_TOOLS`): answers, `continue_run` and publishing. A thread
does not close while an approved action has neither run nor lapsed. The journal's ordinary appends
are plain; the `action.*` events go through `appendDurable`, keyed by the action id and the record's
kind and fsynced with the directory before it returns, and a key already present is answered as it
is (`fresh: false`) rather than written twice. The daemon makes an approved call only after the
approval and `action.started` are durable, and only the writer that lands `action.started` fresh
makes it. The verified actor on run events (`MutationActor`, and `RunActor` in views) may carry
`via: { coordinator, action }` when the call was made for a coordinator action, and `via.mandate` (2.88)
when a mandate rather than a card decided it. A mandate (`mnd_…`, #1894) is a bounded standing
approval from the thread's owner: `mandate.granted` is written by the daemon while carrying out an
approved `request_mandate` action, and records the approver, the credential they approved with, a
scope (tools, exact workflow ids, exact run ids), `maxActions` and `expiresAt`. A use is an
`action.decided` that names the `mandateId`; the reducer checks coverage at event time
(`coordinatorMandateCovers`: active, unexpired, a use left, a coverable tool on a named workflow or
run, no linked `daemon`) and records the approver as the decider. `mandate.used` lists the runs a
covered admission started, which the mandate then covers for its run tools; `mandate.ended` closes
it (`revoked`, `stopped`, `expired`, `exhausted`), and `thread.closed` ends what is left. A mandate
never covers a permission answer, an input revision, a continuation, publishing a draft or another
`request_mandate`. The `mandate.*` events are durable keyed appends. `turn.started` names the agent
session it was started for, and only that session writes the turn's messages and calls. Stored as
`coordinator/<threadId>.jsonl` through `JsonlLogDir` (`packages/store/src/coordinator-store.ts`);
reads see only newline-terminated events, refuse a journal that opens another thread, and never
create the directory. A purge rewrites a closed thread's events to `thread.redacted` at the same
`seq`: the opening keeps the thread's id and owner, and every other event keeps only its id, `seq`,
time and former type, written by the daemon. No content, principal or session is left; the number,
types and times of the events are.

The coordinator's host session (#1881) keeps one empty working directory per thread under
`private-execution/coordinator-scratch/<threadId>`; nothing is written there by Orrery and no
store format reads it. Which earlier agent session a thread resumes is held in memory only: after
a restart a fresh session is primed from the journal.

## View and journal (`model/ui-view.ts`)

Incubating behind the `agent-ui` flag (#1963); the design is
[ADR 0016](adr/0016-agent-designed-ui.md). A `UiView` (`view_…`) is a screen somebody asked for,
kept as data: `owner` (the principal whose credential saved it; another principal's view answers
as one that does not exist), `title`, `status` (`draft` until its owner keeps it, then `kept`),
`pinned`, `currentRevision` (what the owner sees; only their own call moves it),
`latestRevision`, `revisions` and `feedback`. A revision has a `number` from 1, the `spec` as
canonical JSON text with its `digest` (`sha256:…`), the `author` the daemon recorded from the
call it verified (`{kind: person, principal, credentialId?}` for a call with the owner's
authority, `{kind: agent, principal, credentialId?, via?}` for one that may only propose, or
`{kind: system}`; never a claim from the request), `at` and an optional `note`. An agent's `via`
is the daemon's own record of the route (#1973): `route` is `credential` for a proposal-only
credential and `coordinator` for the daemon's own gateway, which alone adds the `threadId` of the
session that made the call (and, with the action gate, the `actionId` it approved). No request
field sets it, it names no owner and grants nothing. Core treats the spec as opaque sealed JSON
(`ui-view/spec.ts`): its schema is `@orrery/protocol`'s view spec, which the daemon validates
before every append and again on read.

The journal (`vev_…`, gap-free `seq` from 0) holds `view.created` (with revision 1),
`view.revised`, `view.activated`, `view.kept`, `view.pinned`, `view.unpinned`, `view.renamed`,
`view.feedback.added`, `view.feedback.resolved` and `view.deleted`; `reduceUiView`
(`ui-view/reduce.ts`) folds it into the view and refuses an event that does not apply. Stored
as `ui-views/<viewId>.jsonl` on every backend, sequenced on disk like a plan's journal. The
directory is new, so no store format or epoch changes, and nothing creates it until the first
view is saved with the flag on. Two rewrites replace events with content-free `view.redacted`
ones at the same `seq`: a purge after a delete (title, specs, notes and comments) and a
compaction of the revisions the quota dropped. The daemon's view service
(`packages/daemon/src/ui/view-service.ts`) is the journal's one writer and holds the per-owner
bounds: 100 views, 20 drafts, and a draft removed 14 days after it last changed. A view holds
50 revisions.

A comment in `feedback` (#1972) is the owner's own: its `id` is the id of the
`view.feedback.added` event that recorded it, and it has the `revision` it was written on, an
optional `nodeId` (a node of that revision's spec, which the service checks; the whole view when
absent), `text` of at most 1000 characters, `author` (always a person: the service writes one
only for a call with the owner's authority, and the reducer refuses any other author), `at`, `addressedIn`
(the latest revision whose `view.revised` named it in `addresses`) and `resolvedAt`. It is open
until its owner resolves it; a revision that addresses it leaves it open. A view holds 200
comments: past that the oldest resolved one is dropped, and a new one is refused while all are
open.

## Experiment and journal (`model/evals.ts`)

Incubating behind the `evals` flag (#2463); the design is [ADR 0017](adr/0017-evals.md). An
experiment (`exp_…`) is one execution of an eval suite. Its journal, `evals/<experimentId>.jsonl` on
every backend, holds `experiment.created` (the whole suite, the pins and the trial plan),
`trial.started`, `trial.finished`, `trial.graded`, `experiment.cancelling` and `experiment.ended`, with a gap-free `seq` from
0. `ExperimentFold` (`evals/reduce.ts`) folds it into `ExperimentState` and refuses an event that
does not apply with `EXPERIMENT_INVALID`:

- A trial starts once. Only one that finished as `not-run` may start again, with a new run id.
- Only a trial whose run `finished` is graded. Each grading is a new `round`; earlier ones stay in
  the journal.
- After `experiment.cancelling` no trial starts, also after a restart.
- An experiment ends with no trial running, and as `completed` only when every trial has a status.
  After that only grades follow.

`packages/store/src/experiment-store.ts` checks and writes each event under the log's lock and syncs
it before it answers. An unfinished last line was never acknowledged, so it is left out. Any other
line that does not fit is reason `damaged`: that experiment is refused as a whole and its file is
left as it is.

## Tracker item and mapping (`model/trackers.ts`)

Incubating behind the `planning-trackers` flag (#348); the design is
[ADR 0018](adr/0018-tracker-contract.md).

- A `TrackerItem` is an issue as an adapter read it. Its identity is provider, installation,
  namespace and the provider's own id (`trackerItemKey`). `unread` lists the fields the read says
  nothing about, and `notes` what has no counterpart here.
- A `TrackerMapping` (`trackers/import.ts`) links one item to one plan item, by a `slug` that never
  changes. `planTrackerImport` folds what was read into the mappings and returns the changes, as
  `PlanItemProposal`s, without making them.
- A `TrackerSourceRecord` (`trackers/sync.ts`) is one repository this workspace reads: its links, how
  far it is read, whether it is on, and the id of the secret its token comes from. It is one file,
  `<store>/trackers/<id>.json` (`FileTrackerSourceStore`), replaced whole, so links and position are
  never apart. Only `orrery trackers` writes it. A save names the `creation` and `revision` it was
  read at. A slug is unique across sources.
  `orrery trackers pick` makes a plan item from a link, under a Request with source `issue`.

## Usage ledger (`model/usage-ledger.ts`)

Incubating behind the `usage-ledger` flag (#345). One entry for each agent turn, with the id
`<runId>#<seq>` of its `agent.turn.started`, so reading a run again or an event delivered twice names
the same entry. `runUsageEntries` (`usage/run-entries.ts`) makes them from a run's log by the rule the
run board's figure uses, so the entries of a run add up to it. Each of `tokens` and `cost` has a state:

| state | meaning |
| --- | --- |
| `reported` (tokens) | the agent's own count; `partial` when it says it did work these leave out |
| `estimated` (cost) | worked out by the agent, or by Orrery from a named price list |
| `actual` (cost) | what the provider says it charged. Nothing collects this yet |
| `carried` | the turn ended without a report, and a later turn's figure includes it (`to`) |
| `unknown` | no figure, and why: `not-reported`, or `fork-unsettled`. It is never counted as zero |

A corrected entry is written again with the next `revision`; the old one stays as the trace, and sums
use the last. An older reading of a log never replaces a newer one, also when the newer one changed no
figure: it is then written again at the same revision with its later `throughSeq`. An estimate never
replaces an actual charge. What turn an entry is of never changes (its `at`, run, workflow, step, session,
agent, host and project), and an entry that says otherwise is refused, in whichever month. `summarizeUsage` sums a window (`from` included, `to` not) by the time each turn
started, for each agent, model, project, account, workflow or step, and keeps currencies, estimates
and actual charges apart. Turns whose figure is in a later turn's are counted as `carried`, because that
turn can be in another window or group: a sum with some is not all its turns used. An entry holds no prompt, output, credential or provider payload.

`packages/store/src/usage-ledger-store.ts` keeps `usage/<YYYY-MM>.jsonl`, a file for each UTC month
turns started in, on every backend. A damaged file is refused with `USAGE_INVALID`; the run logs still
hold what it did, so moving it away and recording the runs again writes it anew.

The daemon (`packages/daemon/src/usage-model.ts`) records a run when it ends. `usage.summary` first
records the runs it finds missing or still going, so a run that ended with no daemon up is counted
too. A run counts as recorded only by its receipt in `usage/runs.jsonl` (`UsageReceiptSchema`): the last
event read that entries are made from, and a digest of the run's records, written after all of them. After
a later such event, a changed or missing record or a recording that was cut short, no receipt fits, and the
run is read again; a `--read-only` daemon counts it in `missingRuns`.

A run is recorded from one log. If another took its place, as when runs are put back from an older backup,
recording it is refused. It stays in `missingRuns`, and what the old log said stays in the sums of a caller
that may see every run. A caller limited to some runs gets nothing of a run in `missingRuns`, because the
log that says who may see it is not known to be the one its records are from.

`usage/sources.ts` declares what each way of running an agent can say: no usage API is assumed to exist for
every provider.

## Artifact (`model/artifact.ts`)

| field | meaning |
| --- | --- |
| `kind` | kebab‑case category: `intent`, `spec`, `plan`, `implementation`, `test-report`, `review`, `deploy-report`, `decomposition`, `decision`, `risk-register`, `decision-matrix`, `schedule`, `request`, `metrics-report`, `generic`, or any plugin‑registered kind |
| `name` | logical name within a run (`testReport`, `review`); defaults to kind |
| `version` | increments each time a step produces an artifact with the same name (re‑runs, loops) |
| `path` | where it was materialised on the host (absolute) |
| `mediaType` | taken from the deliverable's `mediaType`, else from a common binary extension (`.png`, `.pdf`, …), else `text/markdown` (`application/json` for `.json`) |
| `contentHash` / `size` | content‑addressed blob in the ArtifactStore: sha‑256 over the body's **bytes**, and its length in bytes |
| `data` | structured part: YAML front matter (or the JSON body for `.json`); empty for a binary body |
| `producedBy` | run, step, node, agent session, agent id, host id |
| `parents` | ids of the input artifacts the producing step saw |

A body is bytes in the store (#226): `ArtifactStore.put` takes a `string` or a `Uint8Array`,
`content(id)` decodes UTF‑8 for text callers, and `bytes(id)` returns the blob untouched, so a PNG
or a PDF round‑trips. `mediaType` is what says which of the two views is meaningful
(`isTextMediaType` in `model/media-types.ts`); the index records nothing else about it. A step
hands a binary deliverable in as bytes (#2535, `packages/engine/src/binary-artifact.ts`).

`ArtifactSpec` (on a node's `produces:`) says what to expect: kind, name, `path` template,
`required`, and `validate` (`requiredFields`, `fieldValues`, `minBodyLength`).
`ArtifactRef` (on `inputs:`) says how to find one: by `kind`, `name` or `fromNode`, with
an `as` alias for the template context.

## Workflow (`model/workflow.ts`)

`WorkflowDefinition = { id, name, version, vars, inputs } + WorkflowGraph`,
`WorkflowGraph = { start, nodes: Record<id, NodeDef>, edges: Edge[] }`,
`Edge = { from, to, when?, label? }`.

Node types: `start`, `end`, `agent`, `decision`, `gate`, `set`, `loop`, `parallel`,
`subworkflow`, `custom:<name>`. Container nodes hold `SubworkflowRef = { workflow } | { graph }`.
Decision sources: `expression`, `artifact`, `agent`, `human`, `matrix`. Shipped custom nodes:
`custom:plan-register`, `custom:decision-matrix`, `custom:plan-schedule`, `custom:plan-dispatch`,
`custom:plan-await` (and the request‑scoped `custom:materialize-work-items`, whose
items a plain `parallel` `forEach` fans out over). See `docs/WORKFLOWS.md` for the
authoring guide.

## Run / StepRun / RunState (`model/run.ts`)

`Run` carries workflow id+version, status (`created → running ⇄ waiting → completed | failed | cancelled`,
plus `paused` while parked at a human gate awaiting `orrery answer`),
outcome, `workspace` (host id + cwd + repo/branch, plus `previousBranch` when the `local`
provider switched a shared checkout to the work item's `orrery/<slug>` branch), `vars`,
parent links, and `overrides` — the run's selection record (`RunOverrides`: `roles`,
`model`, `itemWorkflow`, `templatePack`), present only on runs started with one.
`StepRun` is one execution attempt of one node: attempt number, iteration, agent session id,
input artifact ids (accumulated from `step.inputs` as the executor resolves them), `result` (`choice`, `outcome`, `message`, `artifactIds`, `data`), error, child run ids.
`children` lists the same child runs with their `branch` key (loop index, branch name, work‑item
slug), last known status/outcome, and `resumed: true` when a re‑attempted step re‑attached to a
child spawned by the interrupted attempt instead of spawning a new one. `skippedBranches`
lists the branches the step decided not to run (`reason`: `dependency`, `claimed`, …);
the WorkItem projection reads it alongside `children`.
`RunState` is the projection: run, steps (+ order), artifacts, human‑input requests, last seq.

## Events (`events/events.ts`)

Every event is `{ id, seq, runId, at, type, payload }`. Types:

- run: `created started paused resumed completed failed cancelled`, `vars.set`
- step: `scheduled started inputs waiting completed failed cancelled skipped`
- step, later: `effect.reviewed` (recovery side-effect review), `files.restore.started` and
  `files.restored` (restoring a step's files, #1139)
- agent: `session.opened turn.started update permission turn.completed session.closed`
- agent, later: `session.controlled` (a live session control, #1144, #1181), `memory.marked`
  (project memory), `fs.authorized`, `fs.completed` and `file.observed` (owned file access)
- `artifact.recorded`, `artifact.rejected`, `plan.signals.rejected`
- `decision.resolved`, `loop.iteration`, `child.spawned`, `child.finished`, `branch.skipped`
- `human.requested`, `human.answered`, `revision.recorded` (a person's correction),
  `continuation.recorded`

`agent.update` stores a compact `AgentUpdateSummary` (kind, text, tool call id/title/kind/status,
locations, args, result, plan entries) rather than the raw ACP payload; text chunks are coalesced.
A tool call's `args` and `result` are each capped at `TOOL_BODY_MAX_CHARS` (2,000) when the event
is written, and stored as `{ text, length }` where `length` is what the body measured before the
cap — so a tool call that reads a large file leaves the size in the log, not the file.

An agent also returns pictures and audio, encoded in its update (#2536). They are taken out before
anything is logged, on every route: the summary has the note `[image]`, `[audio]` or `[file]` where
the encoded bytes were. What counts is a block that says it holds encoded bytes, or a value that is
wholly an image or audio `data:` URL; base64 that a command printed as text is text. A picture given
by address, file id or path is never fetched or read.

With the incubating flag `remote-files` on, the pictures and audio the agent returned (not those a tool was
called with) are kept, and the `agent.update` names them:

- `media: [{ id, mediaType, size, contentHash, name? }]`. The bytes are in the store's `media/`
  folder under their SHA-256, once however often they are returned, and durable before the event is
  appended. `mediaType` is what the agent declared if the first bytes agree (PNG, JPEG, GIF, WebP,
  MP3, WAV, Ogg), else `application/octet-stream`. `name` is the agent's, without folders: untrusted text.
- `mediaOmitted: [{ reason, detail }]` for each one left out: over 20 MiB (`tooLarge`), past 200 MiB
  for the run (`runLimit`), past 32 in one update (`tooMany`), not base64 (`malformed`), holding a
  value the run protects (`protected`), not written by the store (`notStored`), or not copied from the
  daemon a step was delegated to (`notCopied`, #2543). The step goes on.

The check for protected values looks for each value the run knows at that moment, of four bytes or more, as plain
text in the bytes. It does not see text drawn in a picture, spoken in a recording, or compressed or
encoded inside the file, and a picture cannot be redacted: treat kept media as able to show whatever
the agent could see.

`readRunMedia` (`daemon/src/run-media.ts`) reads one back by run and media id, only if that run's
events name it. Bytes that no log names, after a crash or once run logs are removed, are harmless;
`collectUnnamedMedia` (`store/src/media-store.ts`) removes those stored more than a day ago. Nothing
calls it yet.

A delegated run's media is copied from the daemon that ran it into this store, by the same rules, and
the event here names the copy by an id of its own (#2543). With the flag on, the store also has one small
file for each attempt of a delegated step in `delegations/steps/`: the remote, and the run there that the
attempt followed. An older Orrery does not read them.

`human.requested.options` is a list of `{ id, label, consequence?, destructive? }`. `human.answered`
carries the chosen option's `id`, never its label, so rewording a label cannot orphan an answer
already in a log. A log written before v0.4.0 holds bare strings here; each reads as
`{ id: s, label: s }` (`toGateOption`), which needs no migration. `human.requested` also
carries `agent?` (`{ id, hostId }`) — whose turn the ask is holding open, recorded at the
moment of asking so the `input.opened` push stays a pure function of one event — and
`human.answered` carries `note?`, the free text a person wrote beside the answer. Both are
absent on older logs and on the cases that have nothing to say (a workflow gate has no agent,
an answer given without a note has no note), and a reader must not turn that into an empty
string on screen.

`run.created` carries `workspace` and `vars` and, since v0.6.0, three optional additions: the
`overrides` record described above, which a replay uses to resolve the same agents the live
run did; `workspace.previousBranch`; and `workflowStored: true`, which says the definition the
run started on is in the store's `workflows/<id>@v<version>.json` (#179). Resume prefers
the live definition when its version matches, otherwise the stored copy; legacy runs
can fall back to current. Same-version edits are not immutable recipe snapshots.
`agent.session.opened` gains an optional `model`, the
model the session was opened on (#187). All are absent on older logs and read as "none".

`run.created` may also carry `coordinator: { workspaceId, threadId, actionId, attribution }` (#1893,
protocol 2.87, flag `coordinator`): the coordinator workspace, thread and approved action a
run was admitted through. `attribution` is the admitting daemon's: `verified` when its own
coordinator made the call for an approved action (matching `via`), `caller-reported` for any other
caller's statement, which nothing has verified and which surfaces show as that caller's report. `Run.coordinator` and `RunSummary.coordinator` project it. It is part of the
admission's sealed command, so a replay of the same action's key must carry the same record, and
the admission's execution policy checks the root records it. It is a record and never authority;
absent on every other run and on older logs.

`run.created` may also carry `collaboration: { group, workspaceId, scopeId }` (#376, protocol 2.102,
experimental flag `peer-collaboration`): on a daemon that took a delegated step in a peer
collaboration group, the group, the parent's workspace and the parent's peer scope its admission
named. `Run.collaboration` and `RunSummary.collaboration` project it. It is part of the admission's
sealed command (a replay of the key must carry the same record), and the bridge's methods serve a
run only from it, so a restarted daemon still serves the bridge for that run and only for the
workspace it names. The parent's delegation receipt (`delegation/receipts`) keeps the same field,
so a delegating `DaemonSession` that recovers the step from its receipt re-sends it on a
replayed admission. Absent on every other run and on older logs and receipts.

### Store format: turn limits

A root run can be admitted with a turn limit (#2443, `engine/src/turn-limit.ts`; incubating flag
`one-off-workflows`, which also needs `coordinator`): how many prompts it and every child run below
it may send to agents. Only in-process callers can set one; no config key or protocol method does.
No migration: runs without one, and older logs, have none of these records.

- The limit is `turnLimit` in the run's private execution inputs, and each child run inherits it from
  its parent's. A checkpoint attempt inherits its source's, and goes on with the source's count.
  The root run's `run.created`, an attempt's included, also carries `turnLimit: { max }` for whoever
  reads the run (see [one-off workflows](#store-format-one-off-workflows)). Enforcement reads only
  the private record.
- Each turn is a write-once record in the execution store, `run-turn:<runId>:<n>`, written just
  before the turn is recorded and its prompt sent. First prompts, retries, follow-ups, code reviews
  and peer inbox turns count. A command step sends no prompt and does not. A person's steering of a
  turn that is already running does not either. A step delegated to another daemon counts its own
  prompt here; the turns the other daemon's run takes are not counted.
- A turn whose prompt then never left (a crash or an error between the two) stays counted, so the
  count is never behind the prompts sent.
- With no turn left, the step asks a `decision` before its next prompt and the run pauses. `continue`
  adds the limit's number of turns again, once per limit reached (`run-turn-more:<runId>:<allowed>`)
  however many branches ask. A step stopped between two of its own prompts starts over. Anything else
  stops the run: `run-turn-stop:<runId>` is written and every run of the tree ends `cancelled`.
- A recorded stop wins over turns that are left. No turn is taken after it, and it is read again as
  each prompt is handed to its session, so a branch that already took a turn does not send it. A
  prompt an agent already has is not recalled.
- An unattended run (`humanInput: auto`) stops at the limit, whatever answer it is configured with.
- A peer inbox turn is extra, so with no turn left it is not taken and nobody is asked; its messages
  wait for the participant's next prompt.

### Store format: dry runs

A dry run (#183, `engine/src/dry-run.ts`) is stored like any run, in the same event log and
artifact store - there is no second store and no migration. What marks it is the optional
`dryRun` on its `run.created` (`{ definitionRevision, draftRevision?, configGeneration?,
fixtures, capabilities }`: the exact definition, draft revision, configuration, fixtures and
capability manifests it was bound to), which every child run of it carries too, so each event in
the log is known to be simulated from the run it belongs to. `Run.dryRun` and
`RunSummary.dryRun` project it. Its runs record the version `<version>+dryrun.<16 hex of its
revision>`, and its definition never enters the workflow-version store, where live admission and
version discovery look. Instead the exact definition each of its runs walked (root, inline graph
or registered child) is kept privately in the execution store under `dry-run-definition:<runId>`,
written before that run's `run.created`, and no launch path reads it. A dry run's artifacts are fixtures or placeholders, its gate and decision choices
are `decision.resolved` events with `source` `dry-run:fixture` or `dry-run:default` (never
`human.answered`), and it is bound to no Request or work item. The ordinary orchestrator refuses
to drive or recover a dry run, and a dry run's orchestrator drives nothing else. Absent on every
other run, and on every log written before it.

Over the daemon (protocol 2.9), `workflowDrafts.dryRun` simulates the exact revision of the
caller's own draft and answers once the tree has stopped, with the root's row and the report;
`runs.dryRunReport` reads the report again. Dry runs stay out of `runs.list` unless asked
(`dryRuns: "include" | "only"`; naming runs by id or parent includes them), and out of a
workflow's recorded versions. A dry run is driven only by the daemon that started it, so one
left unfinished by a daemon that stopped is cancelled when the next one starts.

An agent step of a dry run plans its deliverables and composes its prompt exactly as a live turn
does (`composeAgentPrompt` in `core/src/template/deliverables.ts`: the rendered task, the
paragraph that fences the turn to its inputs and output slot, and the deliverables block), with
deliverable paths under the placeholder workspace. Its `step.completed` data keeps only
`promptHash` of that text (before #1380, a hash of the task alone). The text itself is never
persisted: the simulation holds it in memory, and since protocol 2.32 the `workflowDrafts.dryRun`
answer, and only that answer, returns it as `simulatedPrompts` (`{ prompts: [{ runId, nodeId,
text, truncated? }], omitted }`). It is bounded in wire bytes: each text at most 64 KiB as
UTF-8 JSON, cut at a character boundary, and the whole value at most 512 KiB, with visits past
that counted in `omitted`. `runs.dryRunReport` and run views never carry it.

A step's `output`, `review` or `command` records its artifact in a dry run too (#1809), in the
shape a live step stores, from a fixture or a placeholder: see
[dry runs of agent steps](WORKFLOWS.md#dry-runs-of-agent-steps). A review or command step sends no
prompt, so it has no `promptHash` and no entry in `simulatedPrompts`.

### Store format: eval trials

An eval trial (#2465, incubating flag `evals`) is an ordinary run that an experiment started. What
marks it is the optional `evalTrial` on its `run.created` (`{ experimentId, trialId, caseId,
variantId, repeat }`), which every run below it carries too, taken from the parent's log. A
checkpoint attempt of a trial carries its source's. `Run.evalTrial` and `RunSummary.evalTrial`
project it. Only trusted in-process code sets it (`StartRunOptions.evalTrial`), on a root run bound
to no Request or work item, and only with the flag on; the wire refuses it. `trialId` is not unique
among runs: a trial that never ran properly may be tried again. Absent on every other run, and on
every log written before it.

A trial stays out of every store-wide list, count and search unless asked for (`evalTrials`, or
naming the run). It is not out of what keeps a store safe: a daemon restart, a drain and a store
upgrade see its runs like any other. It gets no project memory brief and no memory tools, and the
memory consolidation nodes refuse to run in one, so Orrery learns nothing from it. A step whose agent
is another daemon (`type: orrery-daemon`) fails with `NOT_SUPPORTED` before anything is sent: that
daemon would list the run as work and give it its own memory. Two things are outside this guarantee:
an agent's own memory, which is the agent's to switch off, and hooks, which run for a trial as for
any other run.

### Store format: one-off workflows

A one-off workflow (#2440, incubating flag `one-off-workflows`) runs a graph the coordinator wrote for
one task. Two optional fields on the root run's `run.created` belong to it; the runs below do not
repeat them, and both are absent on every other run and on every log written before them:

- `oneOff` (`{ task, graphRevision }`): what the graph was written for, and the digest of the graph
  as it was checked (`oneOffRevision` in `core/src/workflow/one-off.ts`). The run's `coordinator` record names the thread and
  the approved action.
- `turnLimit` (`{ max }`): the most agent turns the run and every run below it may take together.

`Run` and `RunSummary` project both.

The graph is never registered: no list, configuration file or generation names it. Starting it records
it in the workflow-version store under an id Orrery makes, `orrery-one-off-<32 hex digits>`, from the
approved action and the graph's digest (`oneOffWorkflowId` in `core/src/workflow/unlisted.ts`), so an
action has one run at most. The start (`daemon/src/coordinator/one-off-start.ts`) admits the run under
the approver's own authority, after checking again, against the configuration then in use, the graph,
its inputs and the revision of every published workflow it can reach. A difference refuses it with
nothing started. A start that was cut short is reported as unknown, never as refused, and is not tried
again. Every other way to start that id and version is refused, except a checkpoint attempt of the run
itself. A user's registered workflow whose id has the same form still starts, but only as the
definition that is registered now: once it changes, its older recorded versions no longer start,
because nothing shows that they were the user's.

## Expression / template context

Built by `RunContext.evalContext()` (`packages/engine/src/run-context.ts`):

| key | contents |
| --- | --- |
| `vars` | run vars (workflow defaults ⊕ run inputs ⊕ `set` nodes ⊕ loop scope) |
| `artifacts` | visible artifacts by **name**, each with `content` and `data`; a binary one's `content` says what it is and where |
| `artifactsByKind` | newest visible artifact per **kind** |
| `inputs` | (agent steps) the node's resolved `inputs:` keyed by `as` alias |
| `steps` | latest StepRun per node id in this run |
| `step` | the StepRun being executed (and, while routing, `result` = its result) |
| `choice` | most recent decision choice in this run |
| `iteration`, `item`, `index` | loop scope (also present in `vars`) |
| `request`, `workItem`, `workspace`, `run`, `now` | context records |
| `riskMatrix` | (step context) current plan's `scale` and `thresholds`, or configured planning defaults before registration |
| `deliverables` | (agent steps) the planned outputs with absolute paths |
| `vars.schedule` | (after `custom:plan-schedule`) compact schedule: `ready[]`, `waiting[]`, `held[]`, `unschedulable[]`, `waves`, `criticalPath` + `criticalPathLength` (remaining work only), `risk`, `openDecisions` (each with the items its still-waiting `blocks` dependencies hold back) |
| `vars.upstream` | (item runs in a plan) upstream items this item depends on, with their artifacts (`slug`, `title`, `status`, `type`, `stage`, `requiredBy`, `artifacts{kind: {id, path, data}}`) |
| `vars.openDecisions`, `vars.decision` | (program) decisions to make; the current one inside the `decide` loop |
| `vars.planId`, `vars.plan`, `vars.workItems`, `vars.workItemIds`, `vars.registration` | (after `custom:plan-register`) the plan and the items this request registered |
| `vars.dispatched`, `vars.dispatchOutcome` | (after `custom:plan-dispatch`) per‑item summary (`status`, `runId`, `reason`) and `complete` \| `partial` \| `failed` |

Visibility of artifacts is own run + all ancestors + all descendants + each
ancestor's *earlier siblings* (children of the same container step that were
spawned before it, had already finished when it was created, and are bound to the
same work item as it, or like it to none), newest `version` per name — so a
sub‑workflow sees its caller's spec, a caller sees what its loop body produced,
and loop iteration N sees what iteration N‑1 produced. The children of a fan‑out
step (`parallel`, `custom:plan-dispatch`) have no earlier siblings: a branch that
started only after another finished (a `concurrency` limit, `dependsOn`, a later
wave) still never sees that branch's artifacts, and neither counts the other's
when versioning. In a plan, context from the items a work item depends on is
`vars.upstream`.

## Config (`config.ts`)

`orrery.config.yaml`: `storeDir`, `limits{maxAgentSessions}`, `capabilities{mcpServers, skills,
workspace}` (the MCP server and skill catalog and the workspace scope, #335), `hosts[]` (`local` | `ssh`, each
with an optional `maxSessions`), `agents[]` (command, args, env,
hostId, roles, permissions, mcpServers, capabilities, sessionMode, turnTimeoutMs, cancelGraceMs, maxSessions, and the
declared `models[]` — `{ id, name, description? }` — with `defaultModel`, which a run's
`overrides.model` is checked against), `roles{}`,
`workflows[]`/`templates[]` globs, `program{workflow,itemWorkflow}`,
`planning{plan, planName, policy, riskMatrix}`, `workspace`
(`local` | `git-worktree` | `kepler`), `humanInput` (`pause` | `cli` | `auto`), `plugins[]`.
Later keys: `admissionRetry` (retry receipt limits), `secrets` (secret references), `review`
(the plain-language rule judge), `remotes[]` and `pools[]` (remote daemons and, with
`tailnet-hosts`, pools), `experimental` (owner opt-ins by flag name) and `memory` (project
memory). An agent's `driver` picks ACP (the default), `claude-agent-sdk` or `codex-app-server`;
driver-specific settings live under `claudeCode`, `codexExecGate` and similar keys
(`model/agent.ts`).
