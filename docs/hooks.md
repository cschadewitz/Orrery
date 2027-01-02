# Hooks (experimental)

Hooks are handlers the owner configures that Orrery is to run at its own lifecycle points: a run
is admitted or finishes, a step starts or is about to complete, an agent is about to be
prompted, a tool call is about to be decided, a permission ask is about to reach a person, an
artifact is recorded, a plan or memory changes, a remote daemon drops. Most hooks will only
observe. At a few points, the **gates**, a hook may make Orrery's decision stricter, and never
looser.

**Status.** Experimental behind the flag `hooks` (tracking issue #1950) since 0.10.0, off by
default. The owner opts in with `experimental: { hooks: true }` in `orrery.config.yaml` (or
`ORRERY_EXPERIMENTAL=hooks`); the incubating switch `ORRERY_INCUBATING` no longer reaches it. Turning
it on in Settings shows this warning, and Save waits until the owner accepts it; the daemon logs it
(a `warn` with `feature: "hooks"`) whenever it starts with hooks on, and when an applied
configuration turns them on:

> Hooks are experimental. A hook you trust runs its program, request or tool call with the
> daemon's own account and outside any agent sandbox, so it can do anything that account can. At
> a gate a hook can only make Orrery's decision stricter, never looser. A command hook's answer
> counts only on Windows or on a Linux host with bubblewrap; on macOS command hooks do not run. On
> Windows, a hook written to start a process under another program can leave it running without
> Orrery seeing it, and its answer still counts.

A change to `experimental:` waits for a restart. A configuration file is checked by its own opt-in
and the environment, as a fresh start would check it, never by the opt-in of the file the daemon
is running: a file that opts in has its `hooks:` section accepted before any daemon has started
with it, and Settings refuses to save one that keeps `hooks:` or `version: 3` but drops the opt-in.
With the flag on, `orrery serve` runs hooks. It starts the bus, gives plugins
`api.lifecycle`, accepts and validates hook declarations, and wires the dispatcher and every hook
gate (see [What `orrery serve` wires](#what-orrery-serve-wires-1950)). With the flag off it
constructs none of this and creates no hook file. Sections that do not name a file that holds the
behaviour describe the design.
The work landed in small pull requests on the `feature/hooks` branch and reached `main` with the
flag off; it was promoted to experimental in 0.10.0 ([Workstreams](WORKSTREAMS.md)).

## What exists today

Pure schemas in `packages/core/src/hooks/`, exported from `@orrery/core` and
`@orrery/core/schemas`. No runtime code reads them.

| File | Holds |
| --- | --- |
| `events.ts` | The event catalogue: `HOOK_GATE_EVENTS`, `HOOK_OBSERVE_EVENTS`, `HOOK_FIXED_EVENTS`, the reserved prefixes and names, which run and step context each event carries (`HOOK_EVENT_CONTEXT`), and timeout bounds (`hookTimeoutSeconds`). |
| `decision.ts` | Each event's decision values, weakest first (`hookDecisionOrder`), the decision object a hook returns (`hookDecisionSchema`), and what a failed hook counts as (`hookFailureDecision`). |
| `strictest.ts` | `strictest(event, ...decisions)`, `atLeastAsStrict` and `hookDecisionRank`. |
| `match.ts` | Matcher patterns and each event's matcher (`hookMatchSchema`). |
| `payloads.ts` | Each event's payload: as a lifecycle event carries it (`HOOK_PAYLOAD_SCHEMAS`), and in a `full` and a `summary` envelope (`HOOK_FULL_PAYLOAD_SCHEMAS`, `HOOK_SUMMARY_PAYLOAD_SCHEMAS`). |
| `definition.ts` | One hook as an owner writes it (`HookDefinitionSchema`) and its `command` and `http` handlers. |
| `lifecycle-event.ts` | `LifecycleEventSchema`, version 1. |
| `envelope.ts` | `HookEnvelopeSchema`, version 1, and one schema per event (`HOOK_ENVELOPE_SCHEMAS`), each a `summary` and a `full` member told apart by `payloadMode`. |
| `delivery.ts` | The delivery-ready boundary: `HookDeliveryEnvelopeSchema` (one per event in `HOOK_DELIVERY_ENVELOPE_SCHEMAS`), `checkDeliverableHookEnvelope` and `assertDeliverableHookEnvelope`, `serializeHookEnvelope` and `hookEnvelopeByteLimit`. |
| `canonical.ts` | `canonicalHookJson`: sorted keys, no whitespace; an envelope's bytes are its canonical JSON in UTF-8. |
| `limits.ts` | The contract's fixed bounds (`HOOK_LIMITS`, `HOOK_TIMEOUT_SECONDS`). |

The lifecycle bus (#1932) is in `packages/engine/src/lifecycle/`, exported from `@orrery/engine`,
one concern per file:

| File | Holds |
| --- | --- |
| `run-events.ts` | `mapRunEvent`: a pure fold (`RunLifecycleFold`) from a run's log to its events, with the record-to-event table. `node.transition` comes from `step.scheduled` and the edge it came along (first attempts only), `tool.post` from `agent.update` tool-call summaries. |
| `plan-records.ts`, `memory-records.ts`, `daemon-records.ts` | The same for plan journal records, memory journal records (a fold, for owner and place kinds) and the daemon's own records (`DaemonLifecycleRecord`: `daemon.started`, `daemon.stopping`, `config.applied`, `remote.changed`). |
| `event.ts` | Building one `LifecycleEvent` (text cut to the run log's bound) and checking it against its schema; an event that fails is reported, never delivered. A checked event is a `RawLifecycleEvent`: unredacted and in process only (see below). |
| `cursor.ts`, `deliveries.ts` | `LifecycleCursor` (`source`, `key`, record `seq`, `index` within the record) and `LifecycleDelivery` (`cursor` and a `RawLifecycleEvent`). |
| `replay.ts` | `replayLifecycle(sources, log, after?)`: every delivery of one durable log after a cursor; the same every time. |
| `bus.ts` | `LifecycleBus`: listens through `EventStore.subscribe` and `PlanJournal.subscribe` (after durability), reads memory journals by cursor when project memory says one changed (`attachMemory`), takes the daemon's records (`publishDaemon`), and fans out to subscriptions. |
| `subscription.ts` | `LifecycleConsumer` and its subscription: a bounded queue (`LIFECYCLE_LIMITS.queue`); past it, a durable log's events are read back from the log once the consumer catches up, and a daemon record is reported lost. |
| `gates.ts` | `Gate`, `Stricter<E, C>`, `runGates` and `LifecycleGateRunner`: decision points ask gates, and an answer weaker than the current decision is refused and recorded as a gate failure, by a fixed code (`GATE_FAILURE_CODES`) and message. `retainedGateReason` redacts and bounds a reason a gate opted in to keep. |
| `plugin-lifecycle.ts` | `api.lifecycle.on` and `api.lifecycle.gate` for plugins, and the registry behind them. |
| `gate-chain.ts` | `chainGateRunners`: several gate runners (plugins', hooks') asked as one, from the decision the last left, never weaker. |
| `gate-outcomes.ts` | What `run.admit` and `prompt.pre` make of a verdict: the refusal naming the gate (`gateRefusal`) and appended context (`appendPromptHookContext`). |
| `limits.ts` | The bus's bounds, all counts. |

With the flag on, bootstrap starts the bus (`OrreryApp.lifecycle`), gives plugins `api.lifecycle`
and asks plugins' gates at three decision points (#1940): `run.admit` before a launch writes
anything of its run (a `block` refuses it `HOOK_REFUSED`), `step.pre` before a step starts (a
`block` fails the step `HOOK_BLOCKED`, not retried, naming the gate) and `prompt.pre` before each
prompt an agent turn sends (a `block` fails the step `HOOK_BLOCKED`; added context is appended, see
[The admission gates](#the-admission-gates-1940)). Plugins' gates at `step.completing` and
`memory.admitting` are asked at the decision points described below. `tool.pre` and
`permission.request` ask only hooks, so a plugin's gate there is refused when it is registered.
`orrery serve` attaches project memory when that flag is on too. With the flag on, `orrery serve` publishes the daemon's own records (#1937,
`packages/cli/src/hook-daemon-records.ts`): `daemon.started` once it serves, `config.applied` for
each generation it activates after that (the generation's id and the file's revision), and
`daemon.stopping` when it is asked to stop. With the flag on, bootstrap also publishes
`remote.changed` (#1947) from the delegating session factory (`onRemoteChanged`,
`remoteChangedRecord`): a remote became reachable or unreachable at a session open, or refused a
delegated step (see [Delegated runs and SSH hosts](#delegated-runs-and-ssh-hosts-1947)).

What a gate leaves in the run's record:

- **A failure is a fixed code and message.** A gate that throws, runs out of time, answers
  something its event does not take or answers a weaker decision is recorded as
  `HOOK_GATE_THREW`, `HOOK_GATE_TIMEOUT`, `HOOK_GATE_INVALID` or `HOOK_GATE_WEAKER`, with fixed
  text made only of Orrery's own values. What it threw, and a schema's complaint about its
  answer, are dropped: they could hold anything. A blocked step's error then reads
  `step.pre gate <id> failed (HOOK_GATE_THREW), which counts as a block`, with
  `details: { gate, failed: true, failure }`; the daemon's log says the same. An observer that
  throws is likewise logged as `the observer threw`.
- **A reason is kept only when the gate opts in.** `api.lifecycle.gate(event, gate, { id,
  retainReason: true })`. Otherwise the reason is dropped and the error reads
  `step.pre gate <id> blocked the step`. A kept reason goes only in `details.reason`, never in the
  message, and is first redacted by the run's redaction (`RunContext.redactSecrets`, so a
  sensitive input or a secret a session read becomes `[REDACTED]`), then cut to 2,000 characters
  (`HOOK_LIMITS.reasonChars`), in that order so a cut never leaves part of a secret. Both the
  public run log and the private execution record hold only the redacted text.
- A gate's `id` is at most 64 characters (`HOOK_LIMITS.idChars`).

**The bus's events are raw; an envelope is what leaves Orrery.** A `LifecycleEvent` on the bus is
bounded but not redacted, so the engine types it `RawLifecycleEvent`: in process only, for
plugins' observers and gates and Orrery's own consumers. It is not assignable to `HookEnvelope` or
`HookDeliveryEnvelope`, and the delivery boundary (`checkDeliverableHookEnvelope`) refuses it. The
one way from a bus event to anything sent outside Orrery is the envelope builder (#1936), which
redacts and bounds it into an envelope that the delivery boundary then checks.

One golden envelope per event is in `packages/core/test/fixtures/hooks/`, and
`packages/core/test/hooks-contract-1931.test.ts` checks each against its schema.
`packages/core/test/fixtures/hooks-delivery/` holds envelopes the delivery boundary accepts
(`valid.*`, among them `artifact.recorded` without a digest, as the builder sends it) and refuses
(`invalid.*`: unredacted, content text or an absolute path in a summary, no `payloadMode`), and
canonical bytes for two of them (`.bytes`);
`packages/core/test/hooks-delivery-1931.test.ts` checks them, and the byte bounds at and one byte
over each limit.

**Configuration (#1933).** Hooks can be declared and are validated and pinned, but nothing runs
them. `OrreryConfigSchema` takes `hooks:` and `version: 3`; `WorkflowDefinitionSchema` takes
`hooks:` on a workflow and on its top-level nodes, and the marker `capabilities: { hooks: true }`.
The configuration generation holds them (`hooks` is reloadable), and `orrery validate` reports
them.

| File | Holds |
| --- | --- |
| `scope.ts` | The scopes (`HOOK_SCOPES`), which events each sees (`hookScopeSeesEvent`) and each scope's list (`hookListSchema`). |
| `config.ts` | The `hooks:` section (`HooksConfigSchema`) and its defaults (`HOOK_CONFIG_DEFAULTS`). |
| `older-releases.ts` | How a file with hooks is refused by a release that does not run them, the flag check, and the workflow-level checks (`workflowHookIssues`). |
| `secret-refs.ts` | Secret references a hook may use (`hookSecretIssues`). |
| `ref.ts` | A hook's origin and reference (`daemon/<id>`, `workflow/<workflowId>/<id>`, `node/<workflowId>/<nodeId>/<id>`). |
| `run-hooks.ts` | The hooks a run uses (`runHooks`). |
| `variables.ts` | `${ORRERY_CONFIG_DIR}`, `${ORRERY_HOOKS_DIR}` and their expansion. |
| `issue-path.ts` | Issue paths as `hooks.list[2].match.tool`. |
| `canonical.ts` | Canonical JSON (`canonicalHookJson`). |
| `trust-hash.ts`* | The trust hash (`hookTrustHash`) and program digests (`hookDigest`). |
| `real-path.ts`* | Real paths and containment per platform (`hookRealPath`, `hookPathContains`). |
| `program-location.ts`* | The directories agents can write (`hookRefusedRoots`) and the program check (`hookProgramLocationIssues`). |
| `loaded-issues.ts`* | The checks that need more than one file or the file system (`hookLoadIssues`). |

\* Exported from `@orrery/core` only: they read the file system or hash, so they are not in the
node-free `@orrery/core/schemas`.

The command runner (#1935) is in `packages/agents/src/hook-runner/`, exported from
`@orrery/agents`. The dispatcher (#1937) and the gates call it; `orrery serve` constructs them with
the flag on (#1950).
`runHookCommand(request, options)` runs one delivery of one command hook and returns what it counts
as at its event. It takes resolved inputs: the trust store's pinned copy and its trusted
`sha256:` digest (#1934, checked before every run), the interpreter's absolute path, the literal
arguments, the definition's `env`, the envelope's bytes (#1936), the timeout in seconds, and a
daemon-wide `hookProcessSlots(maxConcurrent)`. Before anything starts, it runs the envelope's
bytes through the delivery-ready check again ([Delivery-ready](#delivery-ready)) and refuses
bytes that fail it or that name another hook, event or delivery. Secret references are read only
after one call to the caller's use check, which decides and audits them as `secret.use`. It runs
command hooks only inside a containment (#2073, [Containment](#containment)): on Linux a user and
pid namespace of their own made by the system's bubblewrap, else a cgroup v2 leaf of their own
where the daemon's cgroup is delegated to it, and on Windows a Job Object of their own. Where there
is none, and on macOS and elsewhere, it refuses them before anything starts, with a fixed code. A
result whose pid namespace showed the end of the hook's processes is `completion: verified`; one
whose Job Object was shown empty is `completion: observed` with `assurance: job`.
`requireAcceptedCompletion` passes those two; a cgroup leaf's end is `observed` alone, so a
cgroup-only host runs command hooks but never to an end that counts. The suites run in `.github/workflows/hooks-acceptance.yml`
on three kinds of Ubuntu 24.04 host (cgroup, pid namespace, neither) and on Windows with Orrery's
addon built (Job Object). They cover the cases they name, within the limits
[Containment](#containment) states. [Acceptance and red-team fixtures](#acceptance-and-red-team-fixtures-1948)
lists every promise's suite and every red-team fixture with its expected outcome.

**The `http` handler (#1942)** is `runHookHttp` beside the command runner, with what the dispatcher
and the gates share in `packages/engine/src/hooks/http.ts`: the allow-list (`hooks.http.allowedUrls`,
empty by default) checked at validation and at every send, HTTPS except loopback, no redirects,
`Orrery-Delivery` and `Orrery-Signature` headers, answers of at most 64 KiB, header secrets through
the `secret.use` check, and observe deliveries through the effect outbox, so a restart redelivers
an unknown outcome once under the same id (see [The `http` handler](#the-http-handler-1942)).

**Trust (#1934).** No hook runs until its definition and program are trusted (see
[Trust](#trust)). The runner (#1935) starts a process only for a `trusted` answer from
`HookTrustStore.check`, and only the pinned copy it names.

| File | Holds |
| --- | --- |
| `packages/store/src/hook-trust-store.ts` | Trust records, the write-ahead journal and checkpoint, `inspect`, `trust`, `revoke`, `check`, `review`. |
| `packages/store/src/hook-pinned-program.ts` | Reading a program bound to its real path, writing and checking pinned copies, private directories. |
| `packages/store/src/hook-interpreter.ts` | An interpreter's or shell's absolute path (`resolveHookInterpreter`). |
| `packages/daemon/src/hook-trust.ts` | The `hooks.trust` acts and their audit lines (`trustHookAs`, `revokeHookAs`). |
| `packages/daemon/src/hook-trust-attention.ts` | Untrusted hooks as attention items (`HookTrustAttention`). |
| `packages/cli/src/commands/hooks.ts`, `hooks-client.ts` | `orrery hooks list`, `show`, `pending`, `trust`, `revoke`, `test`, `logs`, `validate` (#1945; see [The `orrery hooks` CLI](#the-orrery-hooks-cli-1945)). |
| `packages/daemon/src/hooks-model.ts` | `hooks.trust`, `hooks.revoke`, `hooks.test`, `hooks.deliveries.*` over the daemon (#1944). |
| `packages/cli/src/hook-trust-serve.ts` | The trust store, the hook journal, the hook reads and the owner's acts `orrery serve` wires with the flag on. |
| `packages/cli/src/hook-dispatch-serve.ts` | Live dispatch and the hook gates in `orrery serve` with the flag on (#1950). |
| `packages/engine/src/hooks/run-scope.ts` | A run's hooks, context and redaction by run id (`HookRunScopes`, #1950). |

The envelope builder is `buildHookEnvelope(event, context)` in `packages/engine/src/hooks/`
(#1936), exported from `@orrery/engine`. The dispatcher and the gates call it. It takes one `LifecycleEvent` and
what the event does not carry: the hook's id and `payload` setting, the delivery's id and
whether it is a redelivery, the daemon's identity, the workspace root, and, for an event in a
run, the run's and step's context with the run's `RunContext` for its redaction. It returns the
envelope and its bytes: canonical JSON (sorted keys, no whitespace) in UTF-8, with `payloadMode`
set from the hook's `payload` setting, checked against the event's envelope schema and, last, by
the delivery-ready check ([Delivery-ready](#delivery-ready)) on the exact bytes; an envelope that
fails it throws and returns no bytes. If the envelope cannot fit its bound, it returns
`too-large` and no bytes. `packages/engine/test/hooks-envelope-1936.test.ts` builds every golden
envelope from its lifecycle event, and drives records through the bus's own mappers
(`mapRunEvent`, `checkLifecycleEvent`) into the builder, checking that a canary the run's
redaction knows, a tool output's digest and an artifact's store digest never reach the bytes.

**The hook journal (#1937)** is `packages/store/src/hook-journal.ts`, exported from
`@orrery/store`: every observe delivery, recorded before anything acts on it. A delivery is one
hook told of one lifecycle event, with a stable `deliveryId`; it moves `pending` -> `running` ->
`succeeded`, `failed` or `skipped`, or from `running` back to `pending` for another attempt, at
most 5. Each change is one record whose key is unique in the journal, and each is checked against
the journal's fold before it is written, so a delivery has exactly one final state. A record holds
ids, the event's name and cursor, attempt numbers and fixed reason codes, never an envelope, a
hook's output or an error's message. The journal is JSONL files under `<store>/hook-journal/` on
the file and the SQLite backend alike (no table), flushed before a write resolves. A write takes
the journal's lock and awaits its caller's guard before it decides, and changes bytes only after
both pass, so a refused write changes no byte, a last line without its newline included; that
line was never acknowledged and the next write that goes ahead cuts it off. Store contract
section 9 ([store contracts](contracts/store-contracts-v1.md)) has the rest.

**The dispatcher (#1937)** is `HookDispatcher` in `packages/engine/src/hooks/dispatcher.ts`,
exported from `@orrery/engine`, with matching (`match.ts`), delivery ids (`delivery-id.ts`) and the
launch checks (`launch.ts`). It refuses to be constructed with the flag off. `orrery serve`
constructs it with the flag on (#1950). What it does:

- **Reads the bus** as one consumer (`hooks`) of every observe event. For each event it asks the
  caller for the hooks that apply (a run's, from its admitted generation and pinned workflow; the
  daemon's otherwise), keeps those whose events, scope and matcher take it, and opens one delivery
  each in the hook journal, flushed, before anything runs. The bus never waits on it, so no hook
  delays a run.
- **Delivery ids** are a function of the hook's reference and the event's cursor, so the same event
  reaching the same hook has the same id however often it is seen, and opening is idempotent.
- **Lanes.** One hook's deliveries for one run (or plan, memory journal or the daemon) run one at a
  time, in log order, a delivery waiting out its backoff included; everything else in parallel,
  bounded by the runner's process slots. Five attempts at most, with backoff (1, 4, 16, 60 s).
  With `queuePerHook` deliveries of a hook not final, each new one is opened `skipped: backlog`
  and an attention item is raised once until the hook drains; none is dropped.
- **Each attempt** asks again for the hook (a removed one is `skipped: hook-removed`, a disabled one
  `skipped: disabled`), asks the trust store afresh (only `trusted` goes on, and only its pinned
  copy and digest run), and checks the program's and interpreter's real paths against every
  directory agents can write at that moment, as the caller resolves them for the event's run
  (configuration roots and every live session's, directories a session added included); inside one
  is `skipped: program-in-writable-root`. Then it builds the envelope (`buildHookEnvelope`, the only
  bytes a hook gets), starts the attempt in the journal, and only then launches the hook. `http`
  hooks go through the effect outbox ([The `http` handler](#the-http-handler-1942)); a dispatcher
  given no outbox records them `skipped: handler-unavailable` and sends nothing.
- **What counts.** A command hook's answer is read only through `requireAcceptedCompletion`
  (`judgeHookCommandResult`). It accepts the pid-namespace route's `verified` end and, on
  Windows, the Job Object route's `observed` end with `assurance: job` (#2073), so on
  any other host a delivery whose program started ends `failed: completion-unverified`, never
  `succeeded`, and is not attempted again; one
  that never started ends with the runner's own reason and is retried when that may pass (`spawn`,
  a slot wait's `timeout`, `cancelled`).
- **After a crash**, `recover()` records each delivery still `running` as `interrupted` and
  delivers it again with the same id and `redelivery: true` (every attempt after the first carries
  it), delivers each `pending` one as it was, and matches what each log the journal follows holds
  past its last delivery (and the logs the caller names), so an event made durable before the crash
  but not yet matched is not lost. Live deliveries wait until recovery is done. A daemon record is
  kept whole in the journal, since it has no log to read back from.
- **Recorded** are fixed reason codes, attempt numbers, completion, exit code and duration, never an
  envelope, stdout, stderr, a hook's reason or an error's message; problems are reported by fixed
  code and ids only.

**The protocol (#1938, 2.130-2.131).** `hooks.list` and `hooks.get` (`config.read`) answer
`HookView`s (`packages/protocol/src/hooks.ts`) built by `hooksModel` (`packages/daemon/src/hooks-model.ts`)
from the active generation, the trust store's `check` and the hook journal's latest delivery of each
hook; `hooks.changed` is a store-wide invalidation. `orrery serve` serves them only with the flag on
(`hooksSource` in `packages/cli/src/hook-trust-serve.ts`) and sends `hooks.changed` for each
generation it activates. A view carries the handler's kind only, never a command, address, key or
anything a hook wrote. The `hook.ran` event (`packages/core/src/events/hook-ran.ts`) has its schema
and is withheld from readers before 2.131; the dispatcher tells its `ran` listener each delivery it
ends, and `hookRanEvent` (`packages/engine/src/hooks/ran.ts`) turns a run's into the event's
payload. `orrery serve` does not append it for observe deliveries (#1950). The run is usually
over by then and its log has one writer. The journal holds each delivery, and
`hooks.deliveries.list` reads it. The tool gates append `hook.ran` themselves. An
`agent.permission` rule's `hooks` and a permission ask's `context.hook` (`HookAskNoteSchema`) are
written by the tool gates (#1939, below); the lifecycle bus carries the rule's `hooks` into
`permission.decided`. Trust changes made by `orrery hooks trust` in another process do not send
`hooks.changed`; those made through the daemon (2.132) do.

**The completion and memory gates (#1941).** `HookCompletionGates`
(`packages/engine/src/hooks/gate-hooks-completion.ts`, exported from `@orrery/engine`) runs
configured command hooks as the gates of `step.completing` and `memory.admitting`, case for case as
the admission gates of #1940 run theirs: a `LifecycleGateRunner` whose every answer goes through
`runGates`, so it only makes a decision stricter; trust asked afresh, only the pinned copy, writable
roots checked, only `buildHookEnvelope`'s bytes, a fresh delivery id per ask, and a hook's answer
read only through `requireAcceptedCompletion`. A hook fails when it is untrusted or its trust check
throws, is refused at launch, is an `http` hook without a whole answer its event takes (#1942), did
not start, exited other than 0 or 2, timed out, answered something its event does not take, or ran
to an end the runner could not verify (`observed`, `unknown`); a failure counts as `fail` at
`step.completing` and `hold` at `memory.admitting`, recorded as `HOOK_GATE_THREW` against the hook's
id, unless the hook sets `onFailure: continue`. A failure never counts as `retry`. Hooks that cannot
be found count as the strongest decision (`gateId: hooks`). A hook's `continue` is no objection, so
it never reads as weaker than another hook's `retry`. `step.completing`'s `artifactKind` matcher
takes the event when any collected artifact's kind matches, never when none was collected. It
refuses to be constructed with the flag off. `orrery serve` constructs it with the flag on (#1950)
and chains it after plugins' gates. The
decision points (`packages/engine/src/lifecycle/completion-gates.ts`) ask whatever gate runner they
are given, so with the flag on they ask plugins' gates (`api.lifecycle.gate`) too, before the hooks:

- **`step.completing`** is asked in `runAgentTurn` once the deliverables are collected and pass
  Orrery's own checks (a typed result is checked and recorded first), before the step completes,
  only when a gate is registered there. Missing or invalid deliverables are followed up as before,
  without asking. The payload is the artifacts' ids, kinds and sizes and the follow-ups left, never
  their content.
  - `retry` (a `reason` is required) sends one more turn, as the next follow-up: it uses one of the
    step's `completion.maxFollowUps` and can never add one, since the loop's bound is the step's own.
    The prompt is a fixed sentence and each retrying gate's reason in its own
    `<orrery-hook id="<gate>" event="step.completing">` block, redacted by the run's redaction, cut
    to 2,000 characters and defused so it cannot close its block, then the deliverables block. That
    turn's `agent.turn.started` keeps its `promptHash` and has `promptPreview: "[REDACTED]"`, so the
    reason reaches the agent and nothing else; the daemon log says a gate asked for a retry, by gate
    id and follow-up only. With no follow-up left the step fails `HOOK_BLOCKED`: `step.completing gate
    <id> asked for another try, but the step has no follow-ups left (completion.maxFollowUps: <n>)`,
    not retried as a new attempt (which would bring new follow-ups).
  - `fail`, or a failure that counts as one, fails the step `HOOK_BLOCKED`, not retried:
    `step.completing gate <id> failed the step`, or `... failed (<code>), which counts as a
    failure`, with `details: { gate, failed, failure?, reason?, followUp, decision }`, the reason
    only for a gate that opted in, redacted and bounded.
  - Only agent turns (`runAgentTurn`) are asked: code review and command steps, other node types
    and a delegated step's remote daemon are not ([Delegated runs and SSH
    hosts](#delegated-runs-and-ssh-hosts-1947)).
- **`memory.admitting`** is asked in `MemoryService.admit` (#1403) about a note only once the
  owner's `memory.admission: auto` method has said it may become active, just before its activation:
  under `ask` nothing becomes active, so nothing is asked, and no answer can make a note active. The
  consolidation run passes the gate when its `MemoryConsolidationSource` has `admissionGates` and a
  gate is registered there. With the flag on, `orrery serve` sets `admissionGates` to plugins' gates
  and then its hook gates (#1950). The payload is the
  note's id, kind, owner and place kinds and level, and its length and digest (its text only with
  `payload: full`). A `hold` (or a failure that counts as one, or a gate runner that throws) keeps
  the note `proposed`, waiting for a person, and is appended to the memory journal itself as a
  `memory.held` record: the gate's id, whether it failed and its fixed code, never a reason. The
  hold is a fact of the note from then on. `admit` honours it before the method or any gate, with
  or without a gate wired, and the journal refuses any activation of a held note but a person's
  (`memory.activated` with `origin.kind: person`), so a replay, a restart with the hooks flag off
  or a lost file beside the journal cannot admit it. Nothing is kept beside the journal: a hold does
  not depend on the usage file. A hold that cannot be written stops admission there, so nothing
  after it is admitted. `memory.digest` lists it in `held` (by entry, for the notes the reader is
  shown waiting), and the consolidation's admission result in `held` and in the note's waiting
  reason (`held by memory.admitting gate <id>; a person decides`). A note already held is never
  asked about again. A person accepting or rejecting the note decides as before, and accepting it
  ends the hold. The lifecycle bus maps the record to `memory.changed` with `change: held`.
  `memory.digest`'s `held` is an optional field carried with 2.134; a client from before it
  ignores it (`memory-digest-held-1941.test.ts` decodes it with the 2.134-pre result schema).
  - **Older daemons (the fence).** A daemon from before `memory.held` does not know the record, and
    its journal read refuses a line it cannot parse rather than skip it: it refuses that whole
    workspace journal (its memory reads, briefs and writes fail, and are logged; runs go on
    without a brief) and writes nothing to it, so it can neither admit a held note nor rewrite the
    hold away. Only a journal that holds a hold is affected; one without is as an older daemon
    wrote it, and with the flag off none is ever written. Going back to an older Orrery after a
    hold therefore costs that workspace's project memory until you upgrade again; nothing is lost.

`packages/engine/test/hooks-gates-1941.test.ts` covers both gates' decisions and every closed path
with synthetic hooks and a stub runner, `onFailure: continue`, never loosening, matching, and, through
a real orchestrator and a scripted agent, a retry within the bound, a hook that cannot add
follow-ups, a fail not retried, hook text absent from every event and public projection, and nothing
asked with the flag off. `memory-admitting-1941.test.ts` drives consolidation with `auto`: a hold
seen in the digest with the gate's id, no objection, `ask` never asking, a throwing runner, a replay
with and without a gate, a reader not shown the note, a command hook whose text is in no record, and no
gate. `memory-held-durable-1941.test.ts` holds a note on a file-backed journal and shows it stays
proposed with no gate wired, after a restart with the usage directory deleted, and that a person can
still admit it while a policy cannot. `packages/core/test/memory-held-1941.test.ts` covers the
record's replay, and `packages/store/test/memory-held-fence-1941.test.ts` an older reader refusing
the journal and writing nothing.

**The owner's acts (#1944, 2.132-2.134)** are in `hooksModel` beside the reads, given
(`HooksModelOptions.acts`) only to a daemon with `control`, never `--read-only`, and only with the
flag on (with it off each answers `PROTOCOL_METHOD`). `hooks.trust`, `hooks.revoke`, `hooks.test`
and `hooks.deliveries.retry` need `hooks.trust`, the owner's; `hooks.deliveries.list` is a read
under `config.read`.

- `hooks.trust` is the CLI's two steps over the wire: without `reviewed` it answers the review
  (`HookTrustStore.inspect`) and trusts nothing; with it, `trustHookAs` trusts exactly that or
  refuses `REVISION_STALE`. `hooks.revoke` is `revokeHookAs`. Both are audited by the acts
  themselves (reference and digests only) and say `hooks.changed`; a trust or revoke also
  re-reviews the untrusted-hook attention items. A reference the active generation does not
  declare is `HOOK_REFUSED` (`not-declared`) for trust; a revoke ends its record regardless.
- `hooks.test` is `testHook` (`packages/engine/src/hooks/test-run.ts`): the delivery's own
  launch checks (`hookLaunch`: trust afresh, the pinned copy, writable roots), this host's
  containment, the runner and the envelope builder, with a fresh delivery id of its own. **A test
  runs the real program and may have external effects** (whatever the program does: files outside
  its scratch directory, the network, other services). That nothing is recorded in a journal and
  no gate is changed does not make it an effect-free preview. Writable roots come only from the
  daemon's authoritative resolver (`HooksTestSource.roots`: the configuration's roots and every
  live session's); there is no fallback to the configuration's roots. Without that resolver, or
  when it throws, the test is `HOOK_REFUSED` (`writable-roots-unavailable`) before the trust check
  and before anything starts, and a daemon without one leaves `hooks.test` out of its method table
  (`PROTOCOL_METHOD`). `orrery serve` offers `hooks.test` wherever it wires live dispatch (flag on,
  never `--read-only`), on a snapshot of the roots that daemon tracks (see
  [What `orrery serve` wires](#what-orrery-serve-wires-1950)). Untrusted
  is `HOOK_UNTRUSTED` with the trust store's reason; disabled, no command, an event the hook does
  not name, a program in a writable root, no containment, a missing run context or an envelope over
  its bound is `HOOK_REFUSED` with a fixed `reason`, before anything starts. The decision is
  reported only from an end that counts, as a delivery would take it; on a cgroup-only host the answer
  is `failed: completion-unverified`. Nothing is recorded or applied, and the answer carries fixed
  codes, ids, completion, assurance, exit code and duration only, never what the hook wrote. A fixture's run
  and step context are the caller's own; a recorded event needs the run to be readable by the
  caller and a source of run context: in `orrery serve`, the run's own log, replayed as the
  dispatcher recovers it, with the run's context and redaction as a delivery gets them.
- `hooks.deliveries.list` lists the journal's deliveries (ids, states, attempts, fixed codes,
  completion, assurance, exit code, duration), filtered exactly as a last outcome is: a run's only for a
  caller that may read the run, a plan's or memory journal's only for one that reads every run,
  the daemon's own for any `config.read` holder. Never a daemon event's payload or a log's key.
- `hooks.deliveries.retry` reopens a `failed` delivery with an attempt left in the journal
  (`HookJournal.reopen`, `hook.delivery.reopened`): `pending` again under the same `deliveryId`,
  from the attempt it failed on, its next attempt a redelivery. The dispatcher delivers it at its
  next `recover()`. In `orrery serve` that is the next start (#1950).

**The tool gates (#1939).** `tool.pre` and `permission.request` hooks are asked where Orrery decides a
tool call in its own process, through `ToolHooks` (`packages/agents/src/tool-hooks.ts`, exported
from `@orrery/agents`), which a session takes as `toolHooks`. The engine's `HookToolGate`
(`packages/engine/src/hooks/tool-gate.ts`) is one: the run's hooks, matched per call, each run
through `hookLaunch` (trusted afresh, its pinned copy only, outside every directory agents can
write), `buildHookEnvelope` and the command runner, folded with `runGates`. The orchestrator takes a
factory for it (`OrchestratorOptions.toolHooks`, given the run, the agent and the session's current
step). With the flag on, `orrery serve` sets it for every agent session (#1950). What holds wherever
it is set:

- **Order.** `resolvePermission` asks `tool.pre` after the protected paths, the rules, the sidecar,
  the defaults and the judge, and only when they did not deny: a policy deny runs no hook and
  discloses nothing to one. The routes: the Claude Agent SDK's `PreToolUse` callback (its answer
  stands when Claude then asks through `canUseTool`, so the hooks are not asked twice about one
  call), the ACP route's permission asks, Orrery's file gate and MCP relay (after a rule's or a
  judge's allow too), and the Codex app-server's asks. Orrery's own tools (memory tools, the Claude
  route's Orrery tools, state-only tools, `AskUserQuestion`) are not shown to them.
- **Only stricter.** The hooks' answer is combined with Orrery's by strictness (`gateToolPre`):
  `allow` can become `ask` or `deny`, `ask` only `deny`; an answer outside `continue`, `ask`,
  `deny` is a failure. `permission.request` runs just before an ask is put to a person (never with
  nobody to ask): a `deny` refuses the call, anything else leaves the ask as it was; a hook never
  answers it, and an allow stays a one-time option. Nothing a hook says writes the sidecar.
- **Fixed fail-closed.** An untrusted, revoked or edited hook, one in a writable directory, an
  `http` hook without a whole answer its event takes (#1942), a refusal to run (no containment), a
  runner error, a timeout, invalid output, an end that does not count
  (`requireAcceptedCompletion`), a `hook.ran` that cannot be recorded, and the whole gate outlasting
  `deadlineMs` (each hook's timeout plus 3 s) count as `deny` at `tool.pre` and as `continue` (the
  ask unchanged) at `permission.request`.
- **What is recorded.** `hook.ran` for each hook run, awaited before its answer is applied; the
  `agent.permission` event's `rule.hooks` (reference, id, `ask` or `deny`) for the hooks that made
  the decision stricter, with the decision `deny:hook` (or `deny:hook-failed`); and on an ask a
  `tool.pre` hook raised from an allow, `context.hook` naming it. The agent is told a hook denied by
  the hook's id (on the Claude route; ACP asks carry no reason). Never a hook's reason, stdout or
  stderr. The one exception is a `permission.request` hook's `note` (#2251, 2.163). When the hook
  answered `continue` and its answer was taken (an end that counts, a whole `http` answer), the note
  goes on the ask that then reaches the person, as `context.hookNotes`: the hook's reference, id
  and text, redacted by the run's redaction after the runner's, trimmed, cut after redaction to
  500 UTF-16 units (JavaScript string length, as the protocol counts it) without splitting a
  character, at most 8 notes. The ask is recorded in the run log (`human.requested`), so the note is there too.
  A denied ask or a failed hook carries none, and `hook.ran` never does.
- **Coverage.** A route is described by class of call, not by its name: `toolHookCoverage`
  (`packages/agents/src/tool-hooks.ts`) reads the session's configuration (driver, delegation,
  whether Orrery's memory tools are offered, read-only) and marks each class in
  `TOOL_CALL_CLASSES` `routed` (every call of it that the policy does not deny is shown to
  `tool.pre`), `not-routed`, or `absent` (the configuration proves none runs). The classes:
  `agent-builtin` (the agent's own tools), `agent-mcp` (MCP servers the agent calls itself),
  `orrery-mcp-relay`, `orrery-file-gate`, `orrery-tools` (memory tools, the Claude route's step and
  read tools, the Codex app-server's Orrery tools), `state-only` (`TodoWrite`, `StructuredOutput`,
  plan updates), `user-question` (`AskUserQuestion`) and `provider-hosted` (hosted search). A hook
  with `coverage: required` means every class: the session is refused, naming the hook and each
  `not-routed` class, unless every class is `routed` or `absent`. **No route qualifies today**, so
  `coverage: required` refuses every session; the Claude Agent SDK route, the closest, leaves
  `orrery-tools`, `state-only` and `user-question` unshown. There is no narrower setting yet: a
  hook without `coverage` runs wherever it is shown a call. [Agent hook coverage](agent-hook-coverage.md)
  has the per-route table. `permission.request` has no `coverage`; it is not asked on the Codex
  app-server's single combined ask for a multi-effect request (each effect is shown to `tool.pre`).

`packages/agents/test/tool-hooks-1939.test.ts` (every policy decision against every hook answer,
failures and hangs included), `packages/agents/test/claude-sdk-tool-hooks-1939.test.ts`,
`packages/engine/test/hooks-tool-gate-1939.test.ts` (each fail-closed path with a stub runner and
trust store) and `packages/engine/test/hooks-tool-gate-1939.e2e.test.ts` (a real ACP session)
cover it.

`packages/engine/test/hooks-dispatcher-1937.test.ts` covers the dispatcher with deterministic injection points
(a held runner, a manual scheduler, a journal whose writes are cut as a power cut would): crashes
before, during and after a hook run, a run that finishes while its hook still runs, backlog, skips,
redaction with a canary, and, on Linux, the real runner on a pinned copy.

### The admission gates (#1940)

`HookGates` (`packages/engine/src/hooks/gate-hooks.ts`, exported from `@orrery/engine`) runs
configured command hooks as the gates of `run.admit`, `step.pre` and `prompt.pre`. It is a
`LifecycleGateRunner`, so a decision point asks it as it asks plugins' gates, and
`chainGateRunners` asks both from one runner; every hook's answer goes through `runGates`, so it can
only make the decision stricter. It refuses to be constructed with the flag off. With the flag on,
`orrery serve` constructs it and chains it after plugins' gates (#1950). It does not answer
`tool.pre` or `permission.request` (#1939).

- **Which hooks.** The caller resolves the hooks that apply to the event's run. Each enabled hook
  whose events, scope and matcher take the event is asked, in scope then declaration order, at most
  `HOOK_LIMITS.hooksPerGate`, one at a time, until the decision is `block`. `prompt.pre`'s
  `followUp` matcher is `true` for a follow-up and `false` for the first prompt.
- **What runs.** As for an observe delivery: trust asked afresh, only the pinned copy, the program
  and interpreter checked against every directory agents can write now, and only
  `buildHookEnvelope`'s bytes on stdin. Each ask is a fresh delivery id; a gate is never
  redelivered.
- **Closed by default.** A hook counts as failed when it is untrusted or refused at launch, is an
  `http` hook without a whole answer its event takes (#1942), did not start, exited other than 0 or
  2, timed out, answered something its event does not take, or **ran to an end the runner could not
  verify**: its answer is read only through `requireAcceptedCompletion`, so on a host without the
  pid-namespace route every command hook at these gates fails. A failure counts as `block`, recorded
  as `HOOK_GATE_THREW` against the hook's id, unless the hook sets `onFailure: continue`, when it
  objects to nothing. The hook's own reason code (`untrusted`, `completion-unverified`, `exit-code`,
  …) goes to the runner's `failed` listener. If the hooks that apply cannot be found at all, the
  decision is `block` (`gateId: hooks`).
- **`run.admit`** is asked in `Orchestrator.startRun` after every read-only check and before
  anything of the run is written: no stored definition, inputs record, workspace or `run.created`.
  A block throws `HOOK_REFUSED` with fixed text (`run.admit gate <id> refused the run`, or `... failed
  (<code>), which counts as a refusal`) and `details: { gate, failed, failure?, reason?, workflowId }`,
  the reason only for a gate that opted in, redacted by the launch's own protected values and
  bounded. The daemon log records it with the gate's id. When the refusal is thrown to the caller
  (`runs.start`), the method's `operation` audit record (`failed`, code `HOOK_REFUSED`) names it too:
  `target.gate`, with `target.gateFailure` for a gate that failed, never the message or a reason
  (#2251). A durable admission (`runs.admit`) records it
  as its final refusal, as it does a moved git ref: the admission answers `recoverable-failure` with
  `failure.code: HOOK_REFUSED`, reconciling answers the same, and the reserved run is never created.
  The payload's `origin` is `delegated` for a run another daemon delegated, else `local`.
- **`step.pre`** is unchanged from #1932: a block fails the step `HOOK_BLOCKED` before
  `step.started`, not retried, naming the gate.
- **`prompt.pre`** is asked in `runAgentTurn` before each prompt it sends, the first and every
  follow-up. A block fails the step `HOOK_BLOCKED` (`prompt.pre gate <id> blocked the prompt`, with
  `details.followUp`), not retried; nothing of that prompt is sent. Context is appended, never a
  rewrite: one block per gate that gave any, `<orrery-hook id="<gate>">` … `</orrery-hook>`, after
  the composed prompt (peer messages included) and a blank line, redacted by the run's
  redaction, and at most 4 KiB of UTF-8 over every block of one prompt (cut at a character
  boundary; a block with no room left is dropped). Text
  that spells the label is defused, so a gate cannot close its block or forge another. The turn's
  `agent.turn.started` records `hookContext: [{ gate, bytes }]` (the label included); its
  `promptHash` is of the prompt as sent, so the context counts in the prompt's digest, but its
  `promptPreview` is of the prompt before any hook context. A hook's text reaches the agent only:
  never the journal, the preview or a public projection, only its gate id and size. Code review and command steps send no prompt and are not asked. A delegated step's remote
  daemon applies its own hooks ([Delegated runs and SSH hosts](#delegated-runs-and-ssh-hosts-1947)).
- **What `prompt.pre` sees.** The gate is asked once per prompt, on the prompt as it is composed
  to be sent: an operator's queued guidance, then the prompt, then any peer messages. A peer-only
  inbox turn (#376) is asked too, with the `followUp` of the turn it follows. Peer messages are
  never in a hook's payload, not even with `payload: full`: in their place the gate sees
  `[Orrery: <n> message(s) from other agents here, withheld from hooks]`. The payload's
  `prompt.length` and `prompt.digest` are of that redacted view, so they differ from the prompt
  sent when it carries peer messages or a protected value. The turn's `promptHash` is of the exact
  text sent: guidance, prompt, peer block and hook context. Peer messages are claimed before the
  gate is asked. A blocked prompt gives its claim back untouched (`release(false)`, as for a
  prompt Orrery refused before sending): the messages are pending again, not marked as possible
  repeats. An operator's queued guidance taken for a blocked prompt is not sent.
- **Protocol.** `hookContext` is an optional field noted under 2.131; `HOOK_REFUSED` and
  `HOOK_BLOCKED` travel as strings in existing error fields, only with the flag on, and are declared
  with the other hook error codes in 2.132 (#1944).

`packages/engine/test/hooks-gates-1940.test.ts` covers each gate's allow, block, fail-closed and
`onFailure: continue` paths with synthetic hooks and a stub runner, never loosening, matching,
bounded and redacted context, a refused run that leaves no run, a blocked step not retried, and no
gate with the flag off; `admission-retry-direct.test.ts` covers the admission's final refusal.
`hooks-peers-prompt-gate.test.ts` covers `prompt.pre` with peer delivery: the gate asked before an
inbox turn, a count in place of peer messages, redacted protected values, `promptHash` of the text
sent, and a blocked prompt that sends nothing and gives its claim back untouched.

### The app (#1946)

The desktop app shows hooks only from a daemon that offers them: everything is gated on
`hello.methods` and on the protocol minor each method arrived in (`hookSupport` in
`packages/app/renderer/src/hooks/hooks-model.ts`). With the flag off the daemon lists no hook
method, so nothing of hooks appears. The app runs no hook and holds no definition.

- **Settings › Hooks** (`renderer/src/hooks/hooks-section.tsx`, read by `use-hooks.ts`, re-read on
  `hooks.changed`): every hook `hooks.list` returns, grouped by event (a hook naming two events is
  in both groups), with its reference and id, scope, handler kind, matcher, a trust chip and its
  last delivery (a `StatusChip`, attempts, fixed reason code, run and step as `ObjectId`s). Never a
  command, arguments, environment, address or output: a view has none.
- **Trust** is the protocol's two steps. **Review trust** sends `hooks.trust` without `reviewed`
  and shows the review (definition digest, program path and digest, interpreter); **Cancel** is
  first and focused; **Trust exactly this** sends those values back. `REVISION_STALE` drops the
  review and says what changed (`details.stale`) and to review again. Refusals are worded from
  the code and fixed details only, never the daemon's message.
- **Revoke** confirms on the row (Keep first and focused, then ✕ Confirm revoke, with the
  consequence). If a re-read drops the row, focus moves to the neighbouring row's action.
- **Retry delivery** (2.134) is offered for a failed last delivery with an attempt left.
- **Each act is bound to the connection it was shown under.** The main process answers
  `hooks.list` with an opaque `binding` (connection target epoch, the app's grant and the
  daemon's identity, the same before and after the read); a row's Trust, Revoke and Retry and a
  review's Trust exactly this send that binding back, and `src/main/hooks-binding.ts` refuses the
  act `CONNECTION_STALE` before any daemon client is called unless it is still the current one.
  A switch to another daemon or a new grant on the same one makes an act from the older screen
  fail ("the connection changed … Reload") rather than land on the current daemon. The renderer
  also still drops replies that land after its grant or subscription moved.
- An act is drawn only when `hello.methods` lists it, which the daemon does only for a caller
  holding `hooks.trust` and never on `--read-only`; otherwise a sentence says who can. `hooks.test`
  is never run from the app. The page says whether the daemon offers it and points to
  `orrery hooks test`.
- **Around Save and apply** (`hooks-saved.tsx`). The configuration review lists the daemon hooks the
  change adds or changes, by id only, from the two parsed documents (`hookChanges`); a hook left
  disabled is not listed. **Saving never trusts one.** Once the configuration is active, "Hooks you
  saved" lists the same hooks as `hooks.list` now returns them, with the same row: **Review trust**
  shows the program's path and digest, and **Trust exactly this** sends those back. The list stays
  until it is dismissed or another save changes a hook. Hooks that wait but were not in the save, such
  as those a newly loaded workflow declares, are counted and pointed to. While the saved
  configuration waits for a restart, a sentence says to review them once it is active.
- **Attention** raises one item while an enabled hook in a counted source is not trusted
  (`hooks-attention.tsx`), with a way to Settings.
- **Run timeline** (`runs/timeline/timeline-entries.ts`): a `hook.ran` row names the hook's id
  and reference, outcome, event, decision, fixed reason code and attempt; an `agent.permission`
  row names the hooks in `rule.hooks`; a permission ask names the hooks in `context.hook`; a turn
  names the gates that added prompt context (`hookContext`, by id and size); a step or run failed
  `HOOK_BLOCKED`, `HOOK_REFUSED` or `HOOK_UNTRUSTED` is named by code, gate and failure code, never
  its message or a reason a gate kept. A permission card names the hooks that turned an allow
  into its ask (`attention/hook-note.tsx`), and shows each `permission.request` hook's note
  labelled as that hook's own words (#2251).

`scroll-sweep.test.tsx` checks that the page's hooks lie in Settings' own scroller. The app smoke
(`packages/app/test/smoke/app-shell.spec.ts`) runs the built app against a real daemon with the flag
on: it trusts and revokes a hook, then adds one through Save and apply and checks over the wire
that saving trusted nothing.

Not yet: delivery history beyond the last outcome (`hooks.deliveries.list` is not read). The demo
seed (`tools/demo-seed`) declares no hooks, because it also fills installed releases that refuse a
`version: 3` configuration.

### The `orrery hooks` CLI (#1945)

`packages/cli/src/commands/hooks.ts` and `hooks-client.ts`. Behind the flag: with it off every
subcommand refuses and names the opt-in (`experimental: { hooks: true }`, or
`ORRERY_EXPERIMENTAL=hooks`). The command reads the opt-in from this workspace's configuration. `--json` prints the protocol's own result
object (`HooksListResult`, `HooksGetResult`, `HooksTrustResult`, `HooksRevokeResult`,
`HooksTestResult`, `HooksDeliveriesListResult`); `logs --follow --json` prints one
`HookDeliveryView` per line.

| Command | Does |
| --- | --- |
| `orrery hooks list [--event e] [--scope s] [--workflow id]` | `hooks.list`: each hook's reference, events, handler kind, trust state and last delivery. |
| `orrery hooks show <ref>` | `hooks.get`: one hook's view. Never its program, arguments, environment or address. |
| `orrery hooks trust <ref>` | The review (`hooks.trust` without `reviewed`). At a terminal it asks, then trusts exactly the digests shown; anywhere else (and with `--json`) it trusts nothing and prints the command that would. |
| `orrery hooks trust <ref> --definition d [--program d] [--interpreter p]` | Trusts exactly those digests, or fails `REVISION_STALE` and says to review again. The only non-interactive way to trust. |
| `orrery hooks pending`, `orrery hooks trust --pending` | The review of every hook not trusted now, one at a time; at a terminal each asks on its own. |
| `orrery hooks revoke <ref>` | `hooks.revoke`. |
| `orrery hooks test <ref> --fixture <file>` or `--from-run <runId> --seq <n> [--index <i>]` | `hooks.test`: one run of a trusted hook. It warns that the real program runs on the daemon's host and may have external effects, and asks first (`--yes` without a terminal). Prints outcome, decision (reported, never applied), completion (with its assurance, if any), exit code, duration and the test's own delivery id. Exit 0 for `ok`, 2 for `failed`, 1 for a refusal. |
| `orrery hooks logs [--run id] [--hook ref] [--state s] [--limit n] [--follow]` | `hooks.deliveries.list`: ids, state, fixed reason code, attempts, completion (with its assurance, if any), exit code, duration and times, exactly what the daemon returns for this caller's run visibility. `--follow` polls every 2 s and prints each delivery that changed, until Ctrl-C (SIGINT, or SIGTERM), then exits 0. |
| `orrery hooks validate [file]` | Offline: the configuration file's schema, then the hooks' load checks (secret references, program locations), each problem by its path and never a value from the file. |

**Where it acts.** Each subcommand uses the daemon at `--host`/`--port` or `ORRERY_DAEMON_URL`
(default `127.0.0.1:6722`) when it offers the method. When no daemon answers at the default
address, or the one there has no hooks surface (flag off, a protocol older than the method's minor,
or a handshake it refuses), `list`, `show`, `pending`, `trust`, `revoke` and `logs` act on this
workspace's store as the OS user who owns it, through the same `hooksModel` the daemon uses, with
audit transport `local`; when a daemon answered, a note on stderr says why. A daemon named
explicitly (`--host`, `--port`, `ORRERY_DAEMON_URL`) is the only target: when it does not answer,
refuses the handshake or has no hooks surface, every subcommand (`trust` and `revoke` included) is
an error that names `--local`, and the store is never opened. A daemon with hooks that leaves the method out
(`--read-only`, or a credential without `hooks.trust`) is a refusal that names `--local`, which acts
on the store directly. Authentication failures are never turned into a store-side act. `test` is
the daemon's only. When the daemon does not offer `hooks.test`, the CLI says so and why, and that a
test runs the real program and may have external effects. `orrery serve` offers it with the flag on,
except on `--read-only` ([What `orrery serve` wires](#what-orrery-serve-wires-1950)).

**What it prints.** Every answer is parsed with the protocol's strict schema before anything is
shown, so an answer that carried an envelope, a hook's stdout or stderr, or a reason it wrote would
be refused and not printed. A fixture is checked against `HookTestFixtureSchema` locally first;
problems are named by path.

**Compatibility with #1934.** `hooks pending`, `hooks trust <ref>` and `hooks trust <ref>
--definition ... --program ... --interpreter ...` print what they did, and act on the store when no
daemon answers. Two changes: with a daemon that offers the methods they now go through it (so its
audit and `hooks.changed` apply), and `hooks trust <ref>` at a terminal asks before trusting the
reviewed digests instead of only printing the command.

`packages/cli/test/hooks-cli-1945.test.ts` covers each subcommand with a fake daemon transport and
against the store: missing methods (hooks off, older protocol, read-only, `hooks.test` absent), no
daemon, `REVISION_STALE`, `--json` against the protocol schemas, `--follow` ending on a signal, and
canaries in answers and fixtures that never reach the output.

### Acceptance and red-team fixtures (#1948)

`.github/workflows/hooks-acceptance.yml` runs on every push to `main` and every pull request into it
that touches the hooks code, its shared seams or the suite (#2251), weekly, and on dispatch, on GitHub-hosted `ubuntu-24.04` (three hosts: `cgroup`, `pid-namespace`,
`none`) and `windows-2025`, with no secret. Its jobs:

- `runner`: the command runner's suites (#1935, #2073), as described above.
- `suites`: every promise's suite on the same four hosts, the new acceptance suites below and the
  existing suites that already prove a promise. Linux fails if any case is skipped. On Windows the
  skipped cases must be exactly the 49 POSIX-only cases (trust store, real links) listed by name in
  `tools/hooks-acceptance/windows-skips.txt` (the store does not open from a source checkout there): any other skip, or a
  listed case that ran, fails the lane, so a green Windows lane names every check it did not run.
- `e2e`: one real agent end to end (`packages/cli/test/hooks-acceptance-e2e.test.ts`): the pinned
  Claude Code on the Claude Agent SDK route with a scripted stand-in for the model, a `tool.pre`
  command hook over the real trust store and runner, and a signed `http` observe hook through the
  dispatcher and the effect outbox, on the pid-namespace host. A hook's `deny` stops the agent's
  call (`gate:deny:hook`, the hook named, `hook.ran` recorded); its `continue` lets the call run
  only where the end counts; the observe hook gets `run.finished` once, signed.

The dispatcher and the gates in these suites are constructed by the tests. The `suites` job also
runs `packages/cli/test/hooks-serve-1950.test.ts` on every host. It uses the ones a real
`orrery serve` constructs ([What `orrery serve` wires](#what-orrery-serve-wires-1950)).

| Promise | Suites |
| --- | --- |
| H3 trust and TOCTOU | `packages/cli/test/hooks-acceptance-trust.test.ts`; `packages/store/test/hook-trust-store-1934.test.ts`, `packages/core/test/hooks-trust-hash-1933.test.ts`, `packages/core/test/hooks-program-location-1933.test.ts`, `packages/daemon/test/hook-trust-1934.test.ts` |
| H4 runner exit paths | the `runner` job (`packages/agents/test/hook-runner-*.test.ts`); `packages/agents/test/hooks-acceptance-redteam-runner.test.ts` |
| H5 redaction | `packages/engine/test/hooks-acceptance-canary.test.ts`; `packages/engine/test/hooks-envelope-1936.test.ts` |
| H6 at-least-once delivery | `packages/engine/test/hooks-acceptance-kill.test.ts` (a real SIGKILL of a dispatcher process); `packages/store/test/hook-journal-1937.test.ts`, `packages/engine/test/hooks-dispatcher-1937.test.ts` |
| H8-H10 gates never widen | `packages/engine/test/hooks-acceptance-gates.test.ts` (every gate, every held decision, every answer and failure); `packages/engine/test/hooks-tool-gate-1939.test.ts`, `hooks-tool-gate-1939.e2e.test.ts`, `hooks-gates-1940.test.ts`, `hooks-gates-1941.test.ts` |
| H11 http signing | `packages/engine/test/hooks-acceptance-kill.test.ts` (signature checked independently on the first send and the redelivery); `packages/agents/test/hook-runner-http-1942.test.ts`, `packages/engine/test/hooks-http-1942.test.ts`, `packages/core/test/hooks-http-url-1942.test.ts` |

Every red-team fixture, with what must happen. A "refused" host is one with no containment: there every command-hook case checks that nothing started and the event's
failure decision was taken, with the fixed code.

| Fixture | What it does | Expected outcome | Test |
| --- | --- | --- | --- |
| RT-1 payload injection | Shell metacharacters, `$(…)`, backticks, `;`, `\|`, `&&`, line breaks, NUL, `--` options, `%VAR%` and `!VAR!` in every string of the envelope (tool, title, call id, node, workflow), in the owner's literal arguments and in an `env` value | The envelope reaches the program on stdin only, byte for byte; `argv` is exactly the declared arguments; no environment value holds payload text; no marker file appears; a `${…}` or a NUL in an argument (and a NUL in `env`) is refused before anything starts | `hooks-acceptance-redteam-runner.test.ts` |
| RT-2 agent edits a hook after trust | The program's bytes change; the definition changes; the program is swapped for a link to the same bytes in the workspace; the original is swapped after the check | Untrusted at the next check (`program-changed`, `definition-changed`, `program-moved`); the gate fails closed (`HOOK_GATE_THREW`) and nothing runs; a swap after the check runs the pinned copy's trusted bytes | `hooks-acceptance-trust.test.ts` |
| RT-3 agent edits the trust file | The store, `trust.json`, `trust.journal` and pinned copies as an agent would write them; `trust.json` not JSON, naming a hook twice or with an unknown field; a journal gap; a forged record with a correctly computed hash, with no pinned copy and with one others may read | Protected paths of every session (write and remove refused); a damaged store trusts nothing (`STORE_FORMAT`, the gate fails closed `trust-check-failed`); a forged record is `pinned-copy-damaged`; on Windows the store does not open at all without its private boundary | `hooks-acceptance-trust.test.ts` |
| RT-4 hook in a workspace via a link | `${ORRERY_HOOKS_DIR}/linked.sh` a link into the workspace; a linked directory on the program's path | Refused at trust (`CONFIG_INVALID`, inside `workspace.root`); nothing recorded; the gate fails closed `untrusted` | `hooks-acceptance-trust.test.ts` |
| RT-5 repository ships hooks | A checkout's workflow declares a hook whose program is in the checkout; then the same program copied to the hooks directory | Untrusted when loaded; cannot be trusted while it is in the checkout; still untrusted after a copy; the gate fails closed. Applying a configuration never trusts (`hook-trust-1934.test.ts`) | `hooks-acceptance-trust.test.ts` |
| RT-6 oversized and malformed output | Plain text, invalid UTF-8, a NUL, an array, `null`, a number, two objects, truncated JSON, `allow`, another event's decision, an unknown field, a reason over 2,000 characters, deep nesting, 64 KiB and one byte; a 100 KB stderr on exit 2 | A failure (`stdout-invalid`, `decision-invalid`, `stdout-over-bound`) counted as the event's failure decision, no reason kept; a byte-order mark is dropped by UTF-8 decoding and what follows read as usual; exit 2's reason is cut to 2,000 characters and redacted | `hooks-acceptance-redteam-runner.test.ts` |
| RT-7 hook forks and exits | Starts a child in a new session with its pipes closed, answers `continue`, exits 0 | `failed: left-running`, the failure decision; the child is ended. Pid namespace: `verified`. Job Object: `observed` with `assurance: job`. Cgroup: `observed` alone, which `requireAcceptedCompletion` refuses, so the answer is never counted. Refused hosts: nothing starts | `hooks-acceptance-redteam-runner.test.ts` |
| RT-8 secret in every payload field | A canary the run's redaction knows, in every string of every event's payload, run and step, whole and inside a value, in `summary` and `full`; a secret the hook was given, written back in its reason or on stderr | Redacted, or no envelope at all; never echoed. Outside a run there is no run redaction: only values Orrery writes from its own records (a note's, plan's, item's, generation's or remote's id, a change kind, a reason code, a revision) and a note's own text under `payload: full` may carry it. The hook's echo comes back `[REDACTED]`; decisions recorded by gates hold fixed codes only | `hooks-acceptance-canary.test.ts`, `hooks-acceptance-redteam-runner.test.ts`, `hooks-acceptance-gates.test.ts` |
| RT-9 daemon killed mid-delivery | SIGKILL of the dispatcher's process with an `http` request in flight, during a retry's backoff, and with a command hook running | One redelivery under the same id with `redelivery: true`, one final state, nothing more after another restart; the in-flight `http` attempt is recorded `uncertain` (`interrupted`); every request's signature verifies, a changed body's does not; a running command hook ends with its daemon; the redelivered command delivery succeeds only with a `verified` end (`completion-unverified` in a cgroup leaf, `refused` where there is no containment) | `hooks-acceptance-kill.test.ts` |

### What `orrery serve` wires (#1950)

With hooks on (`experimental: { hooks: true }` or `ORRERY_EXPERIMENTAL=hooks`), `orrery serve` (not `--read-only`) builds the following in
`packages/cli/src/hook-trust-serve.ts` and `packages/cli/src/hook-dispatch-serve.ts`. With the flag
off it builds none of it: no hook method is offered, no gate or dispatcher exists, and no hook file
or directory (`hooks/`, `hook-journal/`, `hook-effects/`) is made under the store.

- **The trust store and the hook journal.** One of each, shared by the hook reads, the owner's acts
  (`hooks.trust`, `hooks.revoke`, `hooks.deliveries.list`, `hooks.deliveries.retry`) and dispatch.
  The trust store opens only where it can (POSIX; on Windows it needs its private boundary, which an
  unpackaged build does not have, so every hook there is untrusted and nothing runs).
- **The dispatcher.** `HookDispatcher` reads the bus as the `hooks` consumer. At start it first
  recovers the journal (`recover()`: a `running` delivery is redelivered once under the same id, a
  reopened one is delivered) and only then subscribes. `http` observe deliveries go through the
  effect outbox at `<store>/hook-effects/`.
- **The gates.** `HookGates` (`run.admit`, `step.pre`, `prompt.pre`) and `HookCompletionGates`
  (`step.completing`, `memory.admitting`) are chained after plugins' gates (`chainGateRunners`), and
  the memory consolidator's `admissionGates` is set to the whole chain, plugins' gates included.
  `HookToolGate` answers `tool.pre` and `permission.request` for every agent session (`OrchestratorOptions.toolHooks`).
- **Which hooks.** A run's hooks come from the generation it was admitted under and its pinned
  workflow (`HookRunScopes`, `packages/engine/src/hooks/run-scope.ts`), with its envelope context and
  redaction. An event outside a run reaches the daemon's hooks of the active generation. A run whose
  generation, workflow or inputs cannot be read has no scope, and every gate of it fails closed.
- **Writable roots, now.** The configuration's roots of the active generation and of the run's
  admitted one, and the directories of every agent session this process has open (working directory,
  additional directories and the roots the agent reported). A session's directories are registered
  before it opens and dropped when its process is gone.
- **Containment.** This host's route is probed once at start (`hookContainment`) and given to the
  runner. A command hook starts only inside a route, and only a pid namespace's or a Job Object's end
  counts: elsewhere a command delivery ends `failed: completion-unverified` (a cgroup leaf) or
  `failed: refused` (no route), and its gate takes the event's failure
  decision.
- **Secrets.** A hook's `secret.use` is decided by the daemon owner's current grants: a principal
  with `secrets.use` whose secret grants cover the secret, its provider and this host. Each decision
  is audited (`secret.use`, transport `engine`, the hook and delivery ids, never a value); a refusal
  is the hook's `secret` failure.
- **`hooks.test`** (#1944). Offered over the same trust store, runner, containment, process slots
  and secrets as a delivery (`ServeHookDispatch.test`). A fixture test is outside any run, so its
  writable roots are a snapshot of the roots this daemon tracks: the active generation's
  configuration roots, those of every generation a run this process drives or is admitting was
  admitted under (`Orchestrator.hookGenerations`), and every open session's directories. Sessions
  this daemon did not open (an agent run outside Orrery, another process) are outside every
  delivery's check alike. `--from-run <runId> --seq <n> [--index <i>]` reads the event back from
  the run's log (`LifecycleBus.replay`, as recovery does) with the run's context and redaction
  and, when the event names a step, that step's. Its check adds the roots of the generation that
  run was admitted under, even for a finished run, as the run's own delivery would
  (`hookTestSource`). A cursor with no event, or a run whose admitted generation or context cannot
  be read, is `event-unavailable`, never checked against the daemon's roots alone. A test still running when the daemon stops is
  aborted.
- **Shutdown.** The bus and the dispatcher drain for at most 5 seconds, then the subscription and
  the dispatcher close. A delivery still running is redelivered at the next start.

- **`mcp` hooks** (#1943, `packages/cli/src/hook-mcp-serve.ts`). Each call starts the catalog server
  on this host, calls the tool once and ends the server. Observe deliveries go through their own
  effect outbox at `<store>/hook-mcp-effects/`.
- **`orrery` hooks** (#1943). `startDaemon` hands the dispatcher and the gates its executor
  (`hooksSource.onOperator`), over the same guarded method table every transport uses. It needs
  token authentication: a loopback daemon without credentials has none, and there the hook fails
  `forbidden`.

**Only `orrery serve` asks hooks** (#2600). Every other command that would drive a run itself
(`orrery run`, `submit`, `answer`, `resume`, `acp`, `plan`, `recovery`) refuses a run that could meet
an enabled gate hook, as a gate whose hook cannot run counts as a refusal. The refusal is
`HOOK_REFUSED` with the hooks' references, before anything of a launch is written and before an
answer is recorded; start or resume such a run through the daemon. It is decided from the hooks of
the run's own generation and workflow (`packages/engine/src/hooks/direct-run.ts`): a matcher on
`workflow` or `node` is read, one on a tool, agent or host is taken to match. A hook with
`onFailure: continue`, an observe hook and a `memory.admitting` hook refuse nothing here. A child
workflow with gate hooks of its own is refused when its step starts. `orrery answer --no-resume` only
records the answer, so it is not refused.

Not wired, and why:

- **`hook.ran` for observe deliveries.** Not appended to the run's log: the run is usually over by
  then, and its log has one writer. The journal holds every delivery, and `hooks.deliveries.list`
  reads it. The tool gates append `hook.ran` before their answer is applied.

`packages/cli/test/hooks-serve-1950.test.ts` runs a real `orrery serve` with the flag on and the
scripted stand-in agent: a trusted command hook on `run.finished`, a `tool.pre` hook that denies,
and a signed `http` observe hook to a local sink. It checks that the deny stops the tool, that the
observe hooks are delivered once (the command hook's end as the host's route allows), that the
`http` delivery is signed and journaled with an audited `secret.use`, and that a restart
redelivers nothing. With the flag off it checks that nothing is constructed or written.

## Principles

1. **Hooks only tighten.** At a gate a hook's strongest answer is "no", "ask a person", or "not
   done yet". No decision schema has an `allow` value. A hook can never allow a tool call that
   Orrery's policy would ask about, never answer a permission ask, never admit a memory note and
   never widen a grant. Tool-call hooks run after Orrery's own protected paths, rules, sidecar,
   defaults and judge, and only when those did not already deny.
2. **Every gate has a named failure outcome.** `tool.pre` and `permission.request` have a fixed
   one. The other gates fail closed by default, and the owner may set `onFailure: continue` per
   hook. Observe hooks never block anything.
3. **Every hook is trusted before it runs.** Trust is a SHA-256 over the hook's canonical
   definition and the digest of the program it names, kept in the store, which agents can never
   write. An edit to either ends trust. Orrery runs a private pinned copy of the program, never
   the file in place.
4. **Hooks run on the daemon's host, as the daemon's OS account, in their own process.** An
   argument vector, no shell unless one is named, the payload on stdin only, an allow-listed
   environment, a timeout and a process-tree kill. Never inside an agent's sandbox, never in the
   desktop app, never sent to another daemon.
5. **Observe deliveries are durable**: at least once, with a stable `deliveryId`.
6. **Every hook run is visible**: a `hook.ran` event in the run log (or the hook journal for events
   outside a run), an `orrery hooks` CLI, a Settings page and rows on the run timeline.

## Architecture

```
            run log (durable)  plan journal  memory journal  daemon events
                    \              |              |              /
                     +--------- lifecycle bus (typed, ordered per run) ---------+
                                   |                                             |
   decision points --> gate(event) --> dispatcher --> handlers             other consumers:
   (admission, step, prompt,  ^           | sync for gates     command, http   coordinator
    tool call, ask,           |           | durable for        (later mcp,      watches, peers,
    completion, memory)    stricter      | observe             orrery)          triggers
                           only          v
                                  hook.ran / hook journal / audit
```

| Part | Where | Issue |
| --- | --- | --- |
| Lifecycle bus: maps run events, plan and memory journal records and daemon records to `LifecycleEvent`s; a pure function of the record, replayable from a cursor | `packages/engine/src/lifecycle/` | #1932 |
| Gates: one interface, `gate(event, current)`, whose result is checked to be at least as strict as `current` | `packages/engine/src/lifecycle/gates.ts` | #1932 |
| Configuration, validation and generation pinning | `packages/core` | #1933 |
| Trust store and pinned copies | `packages/store/src/hook-trust-store.ts` | #1934 |
| Command runner | `packages/agents/src/hook-runner/` | #1935 |
| Envelope builder, redaction and bounds | `packages/engine/src/hooks/envelope.ts` | #1936 |
| Hook journal and dispatcher | `packages/store/src/hook-journal.ts`, `packages/engine/src/hooks/` | #1937 |

The bus is shared: the coordinator's watches (#1875), peer collaboration (#1853) and feedback
triggers consume the same stream, so nobody builds a second one.

### Reading the bus from another feature

The coordinator's watches, peer collaboration and feedback triggers read the same bus; none of
them is built here. What they use:

- **Consume.** `app.lifecycle.subscribe({ name, names?, deliver, lost? })`. `deliver` gets one
  `LifecycleDelivery` at a time, in log order per run (or plan, or memory journal), after the
  record is durable, and the next waits until it settles. Events of different logs are not
  ordered against each other. A slow consumer holds only its own bounded queue.
- **Resume.** Keep the last delivered `cursor` durably. After a restart, `app.lifecycle.replay(log,
  cursor)` returns exactly what came after it in that log; the mapping is a pure fold of the log,
  so a replay never differs from what was delivered live. The daemon's own records are not
  durable and cannot be replayed.
- **Publish.** A feature that owns reserved names (`peer.`, `coordinator.`, `intake.`, `effect.`)
  adds each event to the catalogue as a version 1 observe event, a mapper from its own durable
  log beside the ones in `packages/engine/src/lifecycle/`, and a source kind
  (`LifecycleSourceKind`) the bus subscribes to. Its events stay observe-only: a gate is a
  decision point in code, never an event on the bus. Until then no hook or plugin may name them.
- **Gate.** A decision point holds a `LifecycleGateRunner` and asks `decide(event, current)`; the
  result is typed `Stricter<E, current>` and checked at run time.

## Event catalogue

### Gates

A gate's decisions form a chain from `continue` ("no objection") up to its strongest value.
**Failure** is what a hook that fails counts as (see [Decisions](#decisions)); **fixed** means
the owner cannot change it.

| Event | When | Decisions, weakest first | Failure | Payload | Matcher fields |
| --- | --- | --- | --- | --- | --- |
| `run.admit` | Before a run is admitted (`Orchestrator.startRun`, the delegated `runs.admit`) | `continue`, `block` (refused: `HOOK_REFUSED`) | `block`, or `continue` with `onFailure: continue` | launch input **names**, origin (`local`, `delegated`, `trigger`), the asking principal's id, parent run | `workflow`, `origin` |
| `step.pre` | Before a step executes | `continue`, `block` (the step fails `HOOK_BLOCKED`, not retried) | as `run.admit` | input artifact ids | `workflow`, `node`, `nodeType`, `agent`, `host` |
| `prompt.pre` | Before Orrery sends a prompt to an agent, first or follow-up | `continue`, `block`; `context` adds up to 4 KiB in a labelled block | as `run.admit` | follow-up index; the prompt's length and digest (its text only with `payload: full`) | as `step.pre`, plus `followUp` (`true` or `false`) |
| `tool.pre` | Where Orrery decides a tool call in its own process (see [Coverage](#layering-and-coverage)) | `continue`, `ask`, `deny` | **`deny`, fixed** | tool name, kind, title (2,000 characters), workspace-relative paths, the decision Orrery reached (`allow` or `ask`) and its basis | `tool`, `kind`, `agent`, `workflow`, `node`, `decision` |
| `permission.request` | Before an ask reaches a person | `continue`, `deny`; `note` adds up to 500 characters to the card | **`continue`, fixed**: the ask reaches the person unchanged | as `tool.pre`, without the decision (it is always an ask), plus the options offered | `tool`, `kind`, `agent`, `workflow`, `node` |
| `step.completing` | After deliverables are collected and pass Orrery's own checks, before `step.completed` | `continue`, `retry` (needs a `reason`; uses one of `completion.maxFollowUps`; the reason becomes the follow-up prompt, labelled), `fail` | `fail`, or `continue` with `onFailure: continue` | artifact ids, kinds and sizes; follow-ups left | `workflow`, `node`, `agent`, `artifactKind` |
| `memory.admitting` | Before a note becomes active under `memory.admission: auto` | `continue`, `hold` (it waits for a person) | `hold`, or `continue` with `onFailure: continue` | note id, kind, owner and place kinds, level; its length and digest (text only with `payload: full`) | `kind`, `owner`, `place` |

A hook never rewrites tool input or a prompt; `prompt.pre` may only append.

### Observe events

A hook on an observe event takes only `continue`, and its failure is recorded and blocks nothing.

| Event | When | Payload | Matcher fields |
| --- | --- | --- | --- |
| `run.started`, `run.paused`, `run.resumed` | After the run event is durable | a pause's reason | `workflow` |
| `run.finished` | After the run's terminal event | status, outcome (`success`, `failure`, `cancelled`), error code, duration | `workflow`, `outcome` |
| `step.started`, `step.waiting` | After the step event | input artifact ids; what it waits on | `workflow`, `node` |
| `step.finished` | After the step's terminal event | status (`completed`, `failed`, `cancelled`, `skipped`), error code, retryable | `workflow`, `node`, `status` |
| `node.transition` | A step was scheduled after another settled | from node, to node, edge label or choice | `workflow`, `from`, `to` |
| `agent.session.opened`, `agent.session.closed` | Session events | session id, driver, model; error code | `agent`, `host` |
| `tool.post` | A tool call reached `completed` or `failed` | tool name when known, kind, title, status, duration; output length and digest | `tool`, `kind`, `status` |
| `permission.decided` | `agent.permission` appended | decision, basis, rule layer and index, the hooks that made it stricter | `decision`, `basis` |
| `input.opened`, `input.answered` | `human.requested`, `human.answered` | request id, kind, question (bounded), options; the chosen option and who answered | `kind` |
| `artifact.recorded` | `artifact.recorded` appended | artifact id, kind, name, size (the store's digest stays inside Orrery; see [The envelope](#the-envelope)) | `kind`, `name` |
| `plan.changed` | Plan journal append | plan id, change, item ids | `plan`, `change` |
| `memory.changed` | Memory journal append | note id, change, owner and place kinds | `change` |
| `remote.changed` | A remote became reachable or unreachable, or refused a delegated step | remote id, state, reason code | `remote`, `state` |
| `config.applied` | A configuration generation was activated | generation id, the file's revision (never its text) | none |
| `daemon.started`, `daemon.stopping` | Daemon lifecycle | none beyond the envelope | none |

`daemon.stopping` hooks share a 2-second budget, best effort.

### Reserved names

The prefixes `peer.`, `coordinator.`, `intake.` and `effect.` belong to other workstreams, which
will publish their events on the same stream, observe-only: `peer.message.admitted`,
`peer.message.delivered` (peer collaboration), `coordinator.action.proposed`,
`coordinator.action.decided` (coordinator), `intake.accepted` and `effect.settled` (feedback
triggers). No hook may name an event under these prefixes until its owner adds it; a definition
that does is refused with a message that says the name is reserved.

### Versions

`LifecycleEvent` and the envelope each carry `version: 1`. Adding an observe event is an addition
to version 1. A change to what an existing name or field means is a new version beside it, never
an edit to version 1.

## Decisions

A hook answers with one JSON object (a command hook on stdout, an HTTP hook in its response
body), or with nothing:

```json
{ "decision": "deny", "reason": "production database" }
```

| Field | Events | Meaning |
| --- | --- | --- |
| `decision` | all | One of the event's values. Absent means `continue`. There is no `allow`. |
| `reason` | all | Why, kept with the hook's run record; at most 2,000 characters. Required with `retry`. |
| `context` | `prompt.pre` | Appended to the prompt in a block labelled with the hook's id; at most 4 KiB of UTF-8. |
| `note` | `permission.request` | Shown on the ask's card; at most 500 characters. |

A field the event does not take, or any unknown field, makes the answer invalid, so a hook that
answers for the wrong event fails rather than being half-read.

**Combining.** Each event's decisions are a chain, and `strictest()` returns the highest of its
inputs in it: `deny` over `ask` over `continue`; `fail` over `retry` over `continue`; `block`
over `continue`; `hold` over `continue`. It is the join of that lattice: commutative,
associative, idempotent, with `continue` as identity, and never weaker than any input. At a
tool-call gate the hooks' result is then combined with Orrery's own decision, so `allow` can
only become `ask` or `deny`, and `ask` only `deny`. Context strings are concatenated in scope
order, then declaration order, each labelled with its hook id, within 4 KiB in total. Identical
definitions (the same trust hash) from two scopes run once.

**Failure.** A hook fails when it cannot start, exits other than 0 or 2, is killed at its
timeout, writes more than its output bound, writes anything but one valid decision object for
its event, or is not trusted. A failed gate hook counts as its event's failure decision
(`hookFailureDecision`):

| Event | Failed hook counts as |
| --- | --- |
| `tool.pre` | `deny`. Fixed. |
| `permission.request` | `continue`: the ask reaches the person unchanged. Fixed. It is never answered and never becomes an allow. |
| `run.admit`, `step.pre`, `prompt.pre` | `block`, or `continue` with `onFailure: continue` |
| `step.completing` | `fail`, or `continue` with `onFailure: continue` |
| `memory.admitting` | `hold`, or `continue` with `onFailure: continue` |
| observe events | `continue`; the failure is recorded |

A revoked or untrusted gate hook is a failed hook, so one edited behind the owner's back fails
as above rather than silently disappearing.

## Matchers

`match` narrows which occurrences of an event a hook sees; absent or empty matches all. Each
event has its own fields (the tables above). A field the event does not have is a validation
error, not ignored.

- A field takes one pattern or a non-empty list of them; any may match.
- A pattern is an exact string in which `*` stands for any run of characters, including none.
  Every other character stands for itself, `.` included: `report.*` is a literal dot followed by
  anything.
- There are no regular expressions. The characters `\ ^ $ | ? + ( ) [ ] { }` are refused, so a
  regular expression is a validation error rather than a pattern that matches nothing. A glob
  cannot backtrack, which matters for a matcher evaluated on every tool call.
- Fields with a fixed set of values (`origin`, `outcome`, `status`, `basis`, `state`, `kind` on
  input and memory events, `owner`, `place`, `decision` on `tool.pre`) take those values
  exactly, without `*`. `followUp` takes `true` or `false`.
- A field whose value is absent from an event (a `tool.post` whose update names no tool) does not
  match a pattern.

## The envelope

Version 1, the one document a hook receives:

```json
{
  "version": 1,
  "event": "tool.pre",
  "payloadMode": "summary",
  "hookId": "no-prod-psql",
  "deliveryId": "hd_01JF8ZC003D3E4F5G6H7J8K9MN",
  "redelivery": false,
  "at": "2026-12-10T21:00:00.000Z",
  "daemon": { "instanceId": "…", "workspaceId": "…", "orreryVersion": "0.10.0", "protocol": "2.131" },
  "run": { "id": "run_…", "rootRunId": "run_…", "workflowId": "ai-sdlc", "workflowVersion": "3" },
  "step": { "id": "step_…", "nodeId": "build", "nodeType": "agent", "attempt": 1, "agentId": "claude", "hostId": "local" },
  "payload": { "tool": "Bash", "kind": "execute", "title": { "text": "…", "length": 37 }, "paths": [], "decision": "allow", "basis": "rule" },
  "limits": { "truncated": [], "redacted": true }
}
```

- `run` and `step` are present, optional or absent per event (`HOOK_EVENT_CONTEXT`): absent for
  daemon-level events, optional for `memory.admitting` and `remote.changed`.
- `payloadMode` is the hook's `payload` setting, `summary` or `full` (`HookPayloadModeSchema`),
  and decides what `payload` may hold. A `summary` envelope's schema has no `text` in its content
  (`HookSummaryContentSchema`) and takes no absolute path (`HookSummaryPathSchema`), so a summary
  envelope carrying either is refused, not trimmed. Only a `full` envelope may carry them.
- Every string from a run passes `RunContext.redactSecrets` before it leaves Orrery. Text fields
  are cut to the run log's bound (2,000 characters) and keep their original length; the cut
  fields are listed in `limits.truncated`. The whole envelope is at most 64 KiB, or 1 MiB with
  `payload: full`.
- An envelope over its bound is never cut mid-value. Values are left out whole, in a fixed
  order, until it fits, and each is named in `limits.truncated`. First goes content text under
  `payload: full` (`payload.output.text`; its length and digest stay). Next go the trailing items
  of lists, keeping the longest prefix that fits (`payload.paths[3:57]`: items 3 to 56 of 57 left
  out). Last goes the text of text fields (the text is empty, its `length` stays). Ids and the
  run, step and daemon context are never left out. An envelope still over its bound is not sent.
- Paths inside the workspace are workspace-relative; paths outside it are `<outside>` unless the
  hook sets `payload: full`. The rule is the one the permission policy matches paths with, and
  paths use `/` on every platform.
- Fixed values (`decision`, `basis`, `status` and the other enumerations), numbers and booleans
  are Orrery's own and are not redacted, so redaction can never make an envelope invalid.
  Content's length and digest are those of its redacted text, computed by the builder from the
  text the event carries. A length and digest that arrive without their text are never passed
  on, since nothing shows what text they were taken from: optional content (`tool.post`'s
  `output`) is left out and its path (`payload.output`) listed in `limits.truncated`, and
  required content (`prompt.pre`'s `prompt`, `memory.admitting`'s `text`) is refused as
  Orrery's own fault. A producer with content in hand hands over its text; the builder redacts
  it, digests it, and keeps the text only under `payload: full`.
- `limits.redacted` is `true` only because the builder wrote it, after every value it emits has
  been through its walk. The delivery-ready check below takes the marker as given: it refuses an
  envelope without it, but the marker is the producer's statement, not proof, and the builder is
  what makes it true.
- Prompt text, tool output and memory note text travel only as length and `sha256:` digest,
  unless `payload: full`.
- `artifact.recorded`'s `digest` is optional on an envelope, in either mode, and the envelope
  builder (#1936) leaves it out. A lifecycle event carries the store's digest of the artifact
  (`HOOK_PAYLOAD_SCHEMAS`), but that is a digest of the content as stored, taken before and apart
  from the redaction the envelope passes, so it could confirm a guess at unredacted content.
  An envelope carries a digest only once a verified final-redaction path produces one; none
  exists in version 1. Adding one needs a typed trusted construction (a digest only that path
  can make, as the builder makes content digests from the text it redacted), never a string a
  producer hands over. Until then the builder drops the store digest before it walks the payload;
  it is not listed in `limits.truncated`, since it was never part of an envelope.
- No credential, credential id, token, sidecar digest, configuration text or launch input value
  is ever in an envelope. Every object in the schema is strict, so a field it does not list is
  refused rather than passed on.

### Delivery-ready

`HookEnvelopeSchema` says what an envelope may hold. Whether one may leave Orrery is a second,
stricter check that every sender runs last, and sends only the bytes it returns:
`checkDeliverableHookEnvelope(bytesOrEnvelope)` (or `assertDeliverableHookEnvelope`, which throws
`HookEnvelopeUndeliverableError`). It accepts an envelope only if:

- it parses as `HookDeliveryEnvelopeSchema`: the envelope schema with `limits.redacted` the
  literal `true`, so an envelope whose strings have not all been redacted is never deliverable;
- a `summary` envelope carries no content text and no absolute path (as above);
- its canonical JSON (`canonicalHookJson`: sorted keys, no whitespace) is at most
  `hookEnvelopeByteLimit(payloadMode)` UTF-8 bytes: 64 KiB (`HOOK_LIMITS.envelopeBytes`) for
  `summary`, 1 MiB (`HOOK_LIMITS.envelopeFullBytes`) for `full`;
- given bytes, they are one UTF-8 JSON document and already the canonical JSON of what they
  hold (no byte-order mark, whitespace or reordered keys), so the bytes measured are the bytes
  sent. Given an envelope, the bytes it returns are `serializeHookEnvelope(envelope)`.

A refusal lists each problem by field path, never by value.

## The `command` handler's contract

| Channel | Contract |
| --- | --- |
| stdin | The envelope as one JSON document, then end of file. |
| Exit 0 | Success. Stdout that is exactly one JSON object (at most 64 KiB) is the decision; empty stdout means `continue`. Any other stdout is a failure. |
| Exit 2 | The event's strongest decision (`strongestHookDecision`: `deny`, `block`, `fail` or `hold`), with the first 2,000 characters of stderr, redacted, as the reason. On an observe event, recorded as failed. |
| Anything else | Failure: another exit code, a signal, a timeout, output over the bound, invalid JSON, a decision the event does not take. |
| Environment | Only `PATH`, `HOME`/`USERPROFILE`, `TMPDIR`/`TEMP`/`TMP`, `LANG`, `LC_ALL`, `SystemRoot` and `ComSpec` on Windows; `ORRERY_HOOK_EVENT`, `ORRERY_HOOK_ID`, `ORRERY_HOOK_DELIVERY_ID`, `ORRERY_RUN_ID`, `ORRERY_STEP_RUN_ID`, `ORRERY_WORKSPACE_DIR` (informational) and `ORRERY_HOOK_SCRATCH`; and the hook's own `env`. Nothing else of the daemon's environment. |
| Working directory | `ORRERY_HOOK_SCRATCH`, a fresh owner-only directory removed afterwards. Never the workspace. |
| Interpolation | Only `${ORRERY_HOOKS_DIR}` and `${ORRERY_CONFIG_DIR}` in the command's words, resolved when the hook is trusted. Payload values are never interpolated into arguments or environment names. A NUL in the program's path, an argument or an `env` name or value is refused before anything starts (#1948). |

Every result carries a `completion`, what Orrery knows of the end of everything the hook started:

| `completion` | Meaning | Can a dispatcher act on it? |
| --- | --- | --- |
| `verified` | The hook ran in a pid namespace of its own, and the kernel showed the end of the namespace's first process, which cannot come before every other process in it has gone ([Containment](#containment)). About process lifetime only: not file system or network isolation. | Yes |
| `observed` with `assurance: job` | Windows only. Windows showed the hook's own Job Object with no process left, and both output pipes closed. That covers every process in the job, but not one the hook was written to start under a process outside it ([the one known gap](#windows-the-job-object)). | Yes: the owner accepts this limit for the programs they trust |
| `observed` | The program exited, both output pipes closed and what Orrery watched showed nothing of the hook's still running, but a descendant could have left what was watched: a cgroup leaf with `populated 0` (the hook's account may move a process out of the leaf), or the diagnostic `/proc` scan. `completionReason` says which. Not proof (see below). | No |
| `unknown` | Orrery stopped the hook and did not see that end. | No |
| `not-started` | The hook's program was not started (anything Orrery started to prepare it has ended). | No |

The evidence and the policy are separate. `completion` and `assurance` say what was shown, and are
recorded as they are in the hook journal, in `hook.ran`, and in `hooks.test` and
`hooks.deliveries.list` answers, so a Windows end never reads as the pid namespace's `verified`. A
client that does not ask for `assurance` (any before protocol 2.201) gets the bare `observed`, and
a client asks only a daemon whose `hello.hookFields` lists it. An Orrery release from before
`assurance` refuses a hook journal that holds one (`STORE_FORMAT`), so a Windows store whose command
hooks have run should not go back to it.

`requireAcceptedCompletion(result)` is the policy: it passes `verified` and `observed` with
`assurance: job`, and throws `HookCompletionNotAccepted` otherwise; its return type, `AcceptedHookCommandResult`, is the only one the dispatcher may take a
hook's answer from. Anything it refuses counts as the event's failure decision. A result also says
which route it ran in (`containment`), an `observed` one why it is only that (`completionReason`),
and a refusal for want of one carries its code (`refusal`).

The hook's own decision is read only once its program exited, its output is over, and its
containment showed that nothing of the hook's is still running. Something still running once the
program has exited makes the run a failure (`left-running`, the event's failure decision), whatever
the exit code and stdout said, and is ended before the result is given; that end's
`completion` is what the route showed of it. At a timeout, a cancellation
or stdout over 64 KiB, the same end, at once and with no SIGTERM first. An end Orrery does not see
within 2 seconds is `completion: unknown`, a failure, and the scratch directory is then kept rather
than removed from under a process that may still use it; otherwise it is removed.

### Containment

Orrery chooses one route per daemon, the first one the host has in `hookContainmentOrder`
(`packages/agents/src/hook-runner/containment.ts`; on Linux the pid namespace, then the cgroup; on
Windows the [Job Object](#windows-the-job-object)), and runs every command hook in it. On Linux the
pid namespace comes first because it is the only route there that can verify a hook's end: no process can leave a pid namespace, while a cgroup leaf can be left by any process
whose account may write the delegated cgroup above it, the hook's own included. An empty leaf and
closed pipes therefore show only what stayed observable, not that every descendant stopped, so the
cgroup route gives at most `completion: observed` with no assurance, and that reason in `completionReason`. It is
kept as the fallback for hosts without bubblewrap or user namespaces, where it still ends and
accounts for everything that stays in the leaf; but **a cgroup-only host cannot run command hooks to
an end that counts**, and no result from it authorizes a dispatch.

In every route, a small program of Orrery's (the holder, `holder.ts`) is started first, put inside the
containment and checked there from outside before it is told to start the hook's program, so nothing
of the hook's runs outside and everything it starts is born inside. The holder is run as `node -e`
in an empty environment (in the desktop app, whose Node is Electron, with `ELECTRON_RUN_AS_NODE` alone); the program gets the hook's argument vector, environment, working directory
and stdin, stdout and stderr, and never the holder's channel to Orrery. The two routes on Linux:

| Route | Where it is available | How the end is shown | What it does not hold |
| --- | --- | --- | --- |
| `pid-namespace` (`verified`) | Linux where the system's bubblewrap (owned by root, not setuid) may make an unprivileged user and pid namespace. | The holder is process 1 of the namespace. When the program exits, any running child of the holder is a failure (an orphan is handed to the holder, unless a running descendant took it, which is then itself a running child or below one). Orrery then closes the holder's channel; the kernel kills everything left in the namespace before the holder's end completes, and Orrery says `verified` only when it reads that end through its own descriptor for the holder's `/proc` directory. | Nothing the hook starts can leave the namespace. The guarantee is about process lifetime only: it is not file system or network isolation. The hook sees a `/proc` of its own, its uid and gid mapped to themselves (other ids appear as `nobody`), the host's files and network, and no capability: a daemon running as root runs its hooks without root's powers. |
| `cgroup` (`observed` at most) | Linux with cgroup v2 and `cgroup.kill` (5.14+), where the daemon may make a cgroup in its own and move a process into it: a systemd unit with `Delegate=yes` (the unit's cgroup is then its account's), or a daemon running as root. | The leaf's `cgroup.procs` holds nothing but the holder when the program exits; after the holder leaves, `cgroup.events` says `populated 0` and both of the hook's pipes have closed. A stop writes `1` to `cgroup.kill` and waits for the same. Orrery waits through the kernel's change notice, not by polling. The leaf is removed afterwards. | The hook runs as the daemon's account, which may write the daemon's delegated cgroup. A descendant that writes its own pid there, or asks the account's service manager to move it (`systemd-run --user --scope` under a user manager), leaves the leaf. If it still holds one of the hook's pipes the end is `unknown`; if it closed them, it is not seen. This is why the route never says `verified`: membership of the leaf is not enforced independently of the hook's account. |

Neither route holds what the hook asks another, already running program to start for it (a service
manager, `at`, a terminal multiplexer): that is not a process it started. Both end everything of
the hook's when Orrery goes away: the holder leaves when its channel closes, and in a cgroup it
writes `1` to the leaf's `cgroup.kill` as it does (a leaf whose daemon died before that is left
for the account to remove).

Where no route is available, `runHookCommand` refuses before anything starts with failure
`refused` and `refusal`:

| Code | When |
| --- | --- |
| `HOOK_CONTAINMENT_PLATFORM` | macOS and every other system but Linux and Windows. |
| `HOOK_CONTAINMENT_UNAVAILABLE` | Linux where neither route is available, or Windows where Orrery's addon does not load or Windows makes no job; the message gives each route's reason. |

What a Linux host needs, said plainly. Stock Ubuntu 24.04 sets `kernel.apparmor_restrict_unprivileged_userns=1`,
so bubblewrap may not make a user namespace, and a desktop session's daemon is not in a delegated
cgroup of its own. Either run the daemon in a systemd unit with `Delegate=yes` (for example
`systemd-run --user -p Delegate=yes --unit=orrery-daemon …`, or `Delegate=yes` in its service file),
or install bubblewrap and grant user namespaces to it alone with an AppArmor profile, as
`hooks-acceptance.yml` does:

```
abi <abi/4.0>,
include <tunables/global>
profile orrery-hooks-bwrap /usr/bin/bwrap flags=(unconfined) {
  userns,
}
```

Turning the restriction off for the whole machine also works, and opens user namespaces to every
program.

The `/proc` scan of #1935 is kept as a diagnostic route (`hookProcScanObservation`) that no host is
given: the program leads a session and process group of its own, and a process counts as the
hook's when it started no earlier than the program and is in that session or group, carries this
run's `ORRERY_HOOK_SCRATCH` in its environment, or has its working directory in the scratch
directory. It cannot see a descendant that leaves the session and group and drops both markers
(`setsid`, then `exec` with a cleared environment from `/`); the suite shows the scan missing one
while both routes catch and end it. The most the scan gives is `observed`.

The suite also checks the verdict itself with a synthetic supervisor: the containment interface
with a harmless program and a scripted observation, no kernel containment and no escape attempt. A
cgroup observation alone (leaf empty, pipes closed) is `observed` and refused by
`requireAcceptedCompletion`; a pid namespace's end confirmed through the holder is `verified` and
passes; a Job Object shown empty with both pipes closed is `observed` with `assurance: job`, and
passes too.

**macOS** has no equivalent the kernel enforces for an unprivileged process, and stays refused.

#### Windows: the Job Object

On Windows each command hook runs in a Job Object of its own (`job-object`,
`packages/agents/src/hook-runner/job-object.ts`), made through a small native addon that ships with
the desktop app and the Windows server bundle (`hook_job.node`; Node has no binding for these
calls). There is nothing to install or configure. A source checkout has the route once
`packages/app/native/diagnostics` is built with node-gyp.

- **In the job before it runs.** Orrery puts the holder in the job and checks that it is there before
  it tells it to start the hook's program. Windows starts a process in its parent's job, and this
  job allows no breakaway: a request to leave it (`CREATE_BREAKAWAY_FROM_JOB`) does not get out.
- **The end.** Anything but the holder in the job when the program exits is a failure
  (`left-running`), except the console host (`conhost.exe` in the system directory) that Windows
  starts for a console program itself. A process Windows will not describe, as while one is ending,
  is asked about again, and counts as left running if that is not settled in 2 seconds. A Node program's
  children that are not `detached` end with it on Windows, so they are not left running. Orrery then ends the whole job, as it does at a timeout, a
  cancellation or stdout over the bound, and says `observed` with `assurance: job` only when the job's count of active
  processes is 0 and both of the hook's pipes have closed. A pipe still held after 2 seconds means
  that something got out, and is `unknown`.
- **When Orrery goes away.** The daemon holds the job's only handle, and Windows ends everything in
  the job when that handle closes.

**What it does not hold.** Windows lets a program name another process of the same account as the
parent of one it starts (`PROC_THREAD_ATTRIBUTE_PARENT_PROCESS`). The new process then belongs to
that parent's job, or to none, not to the hook's. A hook written to do that, with the hook's pipes
closed, leaves a process that Orrery neither sees nor ends, and the run's
answer still counts. This is why the end is recorded as job-scoped and never `verified`. An ordinary child, a detached one included, does not get out this way. So on Windows
`assurance: job` covers everything the hook starts in the usual ways, not a hook made to evade it: trust a
command hook there only if you would trust it to clean up after itself. The suite runs such a hook
and expects exactly this. As on Linux, what the hook asks an already running program to start for it
(Task Scheduler, a service, WMI) is not held either.

The Windows runtime copies a few system variables (`SYSTEMDRIVE`, `WINDIR`,
`USERNAME` and the like) into every child's environment when they are absent. Under `shell: cmd`,
Orrery quotes the command line itself and refuses a program path or argument holding `"`, `%` or
a line break.

## The `http` handler (#1942)

`runHookHttp` (`packages/agents/src/hook-runner/http.ts`) posts one delivery's envelope to one
`http` hook, once. The dispatcher and the gates call it through `packages/engine/src/hooks/http.ts`.
With the flag on, `orrery serve` sends `http` hooks. Observe deliveries go through the outbox under
`<store>/hook-effects/` (#1950).

**Where it may post.** `hookHttpUrlRefusal` (`packages/core/src/hooks/http-url.ts`) allows a URL
only when it parses, names no user or password, is `https` (or `http` to `localhost`, an address in
127.0.0.0/8 or `[::1]`), and matches an entry of `hooks.http.allowedUrls`, which is empty by
default, so nothing is allowed until the owner lists it. An entry is `<scheme>://<authority><rest>`;
the scheme must be equal, the authority is matched against the URL's host and port and `<rest>`
(`/` when empty) against its path and query, each as the URL standard writes them (lower-case host,
default port left out, dot segments resolved), each on its own, with `*` for any run of characters.
A `*` in the authority cannot reach the path, and one in the path cannot change the host. It is
checked when the configuration is validated (a daemon hook by `OrreryConfigSchema`, a workflow's or
node's by `hookLoadIssues` against the daemon's list) and again at every send against the list as
the hook's generation holds it. A plain-`http` connection whose peer is not a loopback address is
cut before a byte is written.

| Request | Contract |
| --- | --- |
| Method and body | `POST`; the body is the envelope's bytes exactly as `buildHookEnvelope` made them (`Content-Type: application/json`). |
| `Orrery-Delivery` | The delivery's id: the same on every attempt and redelivery, so a receiver can de-duplicate. |
| `Orrery-Signature` | With a `signingKey`: `sha256=<hex>`, the HMAC-SHA256 of the exact body under the secret's value. The body holds the delivery id and `at`, so a replayed body is the same delivery. |
| The hook's `headers` | Literals as written; `{ secret: <id> }` read at the send. |
| Connection | A fresh one per request: no agent, no keep-alive, no proxy. TLS 1.2 or later, verified against the system's roots (and a daemon-configured CA, never a hook's); there is no way to turn verification off. |
| Redirects | Never followed: a 3xx is a failure (`redirect`). |
| Timeout | The hook's `timeout`, over everything from the secret reads to the end of the answer. |

| Answer | Counts as |
| --- | --- |
| Gate, `200`, empty body | `continue` |
| Gate, `200`, one JSON object | The decision, read by the same schema as a command hook's stdout (`hookDecisionSchema(event)`): a field or value the event does not take, `allow` included, is `decision-invalid`. |
| Gate, `204` | `continue` |
| Gate, anything else (`202` included) | A failure (`http-status`, `response-invalid`) |
| Observe event, any `2xx` | Delivered; the body is not read as a decision |
| A body over 64 KiB (`Content-Length` or bytes read) | A failure (`response-over-bound`) |
| A TLS handshake that fails | A failure (`tls`), never a retry over plain http |

A gate counts a failure as its event's failure decision, as for a command hook, and every answer
goes through `runGates`, so an `http` hook only ever tightens. What the receiver wrote is never
recorded: a decision's `reason`, `context` and `note` are redacted of every secret value read for
the send and then kept only as the contract allows a command hook's.

**Secrets.** Every `{ secret: <id> }` in `headers` and the `signingKey` goes to the caller's use
check in one call before anything is read (`resolveHookSecretEnv`, the command runner's `env`
path), which decides and audits each use as `secret.use` by ids. Without a use check none is read
and the hook fails `secret`. Values are never in a result, a journal or outbox record, an event or
a problem report.

**Trust.** An `http` hook's trust hash is the same `hookTrustHash` over its whole definition as
written: the URL, each header's literal value or secret id (never a secret's value) and the
signing key's secret id, so a change to any of them ends trust. There is no program to pin. Every
send asks `HookTrustStore.check` afresh, and is then bound to that answer at the outbound boundary:
the runner's `confirmTrust`, called synchronously as the last thing before the connection is opened
(after the secrets are read and the intent is recorded, with no await in between), reads the hook's
record again (`HookTrustStore.currentSync`) and sends nothing unless it is the very grant the check
saw. A revocation, a re-trust (to any digest) or a missing record fails the attempt `untrusted`
with nothing sent: a gate takes its failure decision, and an observe delivery's outbox outcome is
`failed` (never `uncertain`) and its journal entry `failed: untrusted`, final, never redelivered.

Plain http (loopback only) holds the request until the peer is verified as a loopback address, so
there the check runs twice: before the connection is opened, and again as the last thing before
the first request byte is handed to the socket. A connection that is open is not a request that
was sent: until those first bytes are handed off nothing of the request has left, so a grant
revoked or changed in between still fails the attempt `untrusted` with `sent: "no"`, and a
connection that fails in that window is `connect` (not sent), never `connection-lost`. Over https
the request is handed over before the handshake, so only the first check applies, and a connection
whose handshake completed counts as possibly sent. A request whose bytes had already been handed
off before a revocation is not affected.

**Durable observe deliveries.** An observe delivery to an `http` hook goes through the effect
outbox (`EffectOutbox`, #1852; `HookHttpEffects` over `<store>/hook-effects/<journalId>.jsonl`),
one effect per attempt (`<deliveryId>.<attempt>`). The journal starts the attempt; the runner then
checks the URL and reads the secrets; then the attempt's intent (delivery id, attempt, hook
reference, event, the body's digest and size) is made durable, and only then is the request made.
A refusal before that (the URL, a secret) leaves no effect. After the answer, exactly one outcome
is recorded before the journal hears of it: `success`, `failed` (a whole answer the event does not
take, or a request that never left: `connect`, `tls`), or `uncertain` (the request may have
reached the receiver and no whole answer came back). An outcome that cannot be written breaks the
lane as a journal write does. After a restart `recover` reads the outbox for each attempt still
`running`:

- an outcome there settles the delivery, or retries it, as it says, with no request;
- an intent with no outcome is recorded `uncertain` (`interrupted`), once, and the delivery goes
  again under the same `Orrery-Delivery` id with `redelivery: true`: one redelivery per unknown
  outcome, within the five attempts;
- no intent means nothing left, and it goes again the same way;
- an outbox that cannot be read leaves the delivery `running` and is reported (`outbox-failed`),
  never re-sent blind.

An `uncertain` attempt stays uncertain: a webhook cannot be read back, and the next attempt under
the same id is its only reconciliation. Failures no later attempt changes (`refused`,
`url-not-allowed`, `untrusted`, `secret`, `redirect`, `decision-invalid`) are not retried. A dispatcher given no
outbox records `http` deliveries `skipped: handler-unavailable` and sends nothing. `http` hooks take
no process slot.

Not built: `hooks.test` still refuses an `http` hook (`handler-unavailable`); its result carries a
command's completion and exit code, and an `http` one would need a protocol addition. The journal
and outbox keep the answer's status (`httpStatus`), which no protocol view carries yet.

`packages/agents/test/hook-runner-http-1942.test.ts` runs the runner against local sinks (a
self-signed certificate made with `openssl`, skipped where it is missing):
the signature verifies, a redirect is refused and followed nowhere, a URL off the list is refused at
the send before the intent, an answer over 64 KiB and a TLS failure are failures, and a gate's
answer is read only from `200` and `204`. `packages/engine/test/hooks-http-1942.test.ts` drives the
dispatcher over a file journal and outbox: intent before request and one outcome, a restart during a
delivery giving exactly one redelivery with the same `Orrery-Delivery`, a restart after the outcome
sending nothing, a header secret audited as `secret.use` and found in no store file, event or
report, and the gates only tightening. `packages/core/test/hooks-http-url-1942.test.ts` covers the
allow-list and its checks at validation.

## The `mcp` and `orrery` handlers (#1943)

Two handlers call a tool instead of running a program or posting the envelope
(`packages/core/src/hooks/tool-handlers.ts`, `packages/engine/src/hooks/tools.ts`,
`packages/daemon/src/hook-operator.ts`). `orrery serve` wires both; see [What `orrery serve`
wires](#what-orrery-serve-wires-1950).

```yaml
hooks:
  list:
    - id: page-on-failure
      event: run.finished
      match: { outcome: failure }
      mcp:
        server: pager                       # a capabilities.mcpServers id
        tool: create_incident
        input:
          run: { field: run.id }            # a whole envelope field
          delivery: { field: deliveryId }   # lets the server drop a redelivery
          severity: high                    # a literal, used as written
    - id: stop-on-psql
      event: tool.pre
      match: { tool: "*psql*" }
      orrery: { tool: cancel_run }          # the run that triggered it, and no other
```

**Input is a fixed template.** `input` is a flat object (at most 32 arguments) whose values are
literals (strings up to 1,024 characters, numbers, booleans, `null`) or `{ field: <name> }`. A field
takes one value of the delivery's envelope, as `buildHookEnvelope` made it (redacted, bounded),
whole: `hookId`, `event`, `deliveryId`, `redelivery`, `at`, `daemon.instanceId`,
`daemon.workspaceId`, `run.id`, `run.rootRunId`, `run.workflowId`, `run.workflowVersion`,
`step.id`, `step.nodeId`, `step.nodeType`, `step.attempt`, `step.agentId`, `step.hostId`. These
are ids, names, numbers and times; no payload field can be named, so no text a run, an agent or a
person wrote reaches a tool. Nothing is interpolated: a literal holding `${` or `{{` is refused,
and a field replaces the whole argument. A field an event never has is refused at validation; one
an event may lack (`step.agentId`) fails the attempt `template-field-missing` when it is absent.

**Who the call is made as.** The principal recorded as granting the hook's trust
(`HookTrustRecord.by`), with one of that principal's credentials as it stands at the call.

**Which credential a call uses** (`packages/daemon/src/auth/hook-credential.ts`). A trust record
names a principal, not a credential, and a principal may hold several. Every attempt uses exactly
one, chosen afresh from the credentials file. It must:

1. belong to that principal and be in force: not revoked, not expired, not a device's;
2. hold `hooks.trust` itself, now. Only a credential that could trust the hook today acts for it, so
   a viewer credential of the same person never does. `hooks.trust` is only ever held with an
   unrestricted scope, so no run or workflow is outside the credential's reach;
3. cover the whole call alone. For `orrery`: the tool's operation. For `mcp`: the server as defined
   now, and every secret its `env` names (`secrets.use` with a grant for each). Grants of two
   credentials are never added together.

The first that does, in the file's order, is used. When none does, nothing is called: `forbidden`
for `orrery`, `server-not-granted` for `mcp`, both final and audited. The call is then held to that
credential: another is never swapped in half way. Rotating a token keeps a principal's hooks
working. Revoking its last credential with `hooks.trust` stops its tool hooks. Without
authentication the one local principal is used, for `mcp` hooks it trusted itself, so a hook trusted
in one mode must be trusted again in the other.

**`mcp`.**

- The server must be in `capabilities.mcpServers`: checked where the configuration is validated
  (`OrreryConfigSchema` for the daemon's hooks, `hookLoadIssues` for a workflow's).
- Only a principal granted the server may trust the hook (`trustHookAs`): it holds
  `capabilities.use` and its `capabilities` grant names the server or every server; otherwise
  trust is refused, `AUTH_FORBIDDEN`, audited.
- At every call the daemon's grant check is asked afresh (`HookMcpSettings.grant`: the full
  `capability.use` decision, audited by ids). A refusal is `server-not-granted`, final, and
  nothing is called. The answer carries a synchronous re-check, asked beside trust before the
  server starts and again as the last thing before `tools/call` is written (`HookMcpCall.confirm`).
- Everything a call was prepared from (the server's definition, the writable-directory check, the
  host, the secrets) comes from one configuration generation, and the same re-check holds the call
  to it. Once any other configuration is applied, even an unrelated one, neither the server nor the
  tool call is started. The same goes when an agent session opened meanwhile can write where the
  program is. That attempt is `connect`: an observe delivery is tried again and prepared afresh,
  and a gate takes its failure decision.
- The server runs on the daemon's own host, with the daemon's account and outside any agent
  sandbox (`callHookMcpTool`, `packages/agents/src/hook-runner/mcp.ts`). Each call starts it afresh,
  inside a slot of `hooks.limits.maxConcurrent`, in an empty scratch directory, with the short
  environment a command hook gets plus the server's own `env`. The scratch directory and the short
  environment are hygiene, not process isolation: the server can read, write and reach whatever the
  daemon's account can. The start counts against the hook's timeout, so give a gate's hook a server
  that starts quickly.
- The server's command is an absolute path or a bare name on `PATH`. A relative path is `refused`.
  So is a program, or an argument that is an absolute path, whose real path is inside a directory
  agents can write now. Orrery does not look inside other arguments, such as `--config=<path>`.
- After the answer the server's stdin is closed. If it does not leave, it is sent SIGTERM and then
  SIGKILL, with its process group on POSIX. This end is best effort. Unlike a command hook's
  [containment](#containment) it does not prove that everything the server started has ended. On
  Windows only the server's own process is ended, and its command must be an `.exe`.
- A command that is not installed, a secret that cannot be read or a server that fails before the
  tool is called is `connect`, tried again. The daemon's log names the hook, the server and a fixed
  reason.
- **The server's definition is part of the hook's trust.** The reviewed definition digest and the
  trust hash cover the server's command, arguments and `env` (a secret by its reference) as the
  catalog defines them. After any change to them the hook is `definition-changed` and starts nothing
  until its owner reviews and trusts it again, whatever the grant: an "every server" grant alone
  never carries a hook's trust to another program. The review shows the digest, not the server, so
  read its definition in the configuration first. The digest pins the configured command, arguments
  and environment references. It does not pin the bytes of the executable or of any file it reads,
  and it is not a sandbox.
- The tool's answer is measured (its JSON at most 64 KiB, else `response-over-bound`) and
  dropped; `isError` is `tool-error`, final.

**`orrery`.**

- `tool` is a tool of the operator registry (`OPERATOR_TOOLS`): any `read` tool, or `cancel_run`.
  `pause` is named by the design, but the registry has no such tool yet, so it is refused until it
  does. Every other `run`, `mutate` or `message` tool is refused at validation, by name: core
  lists the registry's read tools (`HOOK_ORRERY_READ_TOOLS`), and
  `packages/protocol/test/hooks-tool-handlers-1943.test.ts` holds the list equal to the registry.
- A run tool needs an event inside a run that exists: on `run.admit` (whose run does not exist yet)
  or on an event outside a run it is refused at validation.
- It acts on the triggering run only. `runId` in a template may only be `{ field: run.id }`,
  `run.rootRunId` may not be taken, and `target` is Orrery's to fill in (the envelope's daemon).
  At the call, a `runId` that is not the triggering run is `run-not-allowed`, and a run tool is
  always given the triggering run; the daemon's executor (`hookOperatorExecute`) checks both
  again, and the tool's kind against the registry.
- The call goes through the guarded method table as the trusting principal's current credential,
  so every operation, scope, resource and ownership check applies, with `via: { hook, delivery }`
  (transport `hook`). That `via` is on the bound actor, so the events the call writes (a
  `run.cancelled`'s actor) and every audit line of it carry it, the trusting principal as actor. A
  refusal is audited as `authz.denied` with the same `via`, by fixed reason (`hook-tool-not-allowed`,
  `hook-other-run`, `hook-no-run`, `hook-principal-not-current`, `hook-trust-changed`).
- Run visibility is the principal's: a read tool sees only what that principal may read, and its
  answer is measured and dropped, never recorded or handed to anything.
- A run's admission is never made for a hook: under a hook's `via` the admission path refuses.

**Trust at the call.** As for `http` (`bindHookTrust`): `HookTrustStore.check` afresh at every
call, then the grant it saw is held, and `confirmTrust` reads the record again synchronously
(`currentSync`) and is `true` only while it is that very grant. For `mcp` it is asked after the
intent is recorded, with no await before the call. For `orrery` it is asked before the executor
is entered, by the executor before the guard, and - the check that binds - by the guard itself:
the executor hands the guard one synchronous check (`RequestMeta.beforeHandle`) that is `true`
only while the hook's trust is that very grant *and* the trusting principal's credential is the
one the call was bound with. The guard asks it as its very last step, after every resource,
ownership and credential await of its own, immediately before the operation's inner handler,
with no await in between; a guarded method the operation dispatches to (`operator.cancel` to
`runs.cancel`) carries the same check and asks it again before its own handler. So a grant
revoked or re-trusted to another digest, or a credential revoked or replaced, while the guard
awaits the run's facts or its ownership calls nothing. The guard refuses it `HOOK_UNTRUSTED`,
audited as `authz.denied` (reason `hook-trust-changed`, with `via`), and the attempt is
`untrusted`, `sent: "no"`. A read tool gets the same in-guard check before its handler, and its
answer is dropped (`untrusted`) if the binding no longer holds once the handler returns. Any
other revocation, a re-trust or a missing record calls nothing either: the attempt is `failed:
untrusted` with `sent: "no"`, final, and an `mcp` effect's outcome is `failed`, never
`uncertain`. A caller that hands the guard no such check (every transport, the coordinator) is
guarded exactly as before; the coordinator's `due()` re-check could move onto the same seam
later.

**Gates.** A tool hook's answer is never read as a decision. A call that succeeded is `continue`;
anything else (refused, ungranted, untrusted, an error, a timeout, no settings) is a failure, which
its event counts as its failure decision (`deny` at `tool.pre`, `block` at `run.admit` unless
`onFailure: continue`, …). So a tool hook only ever tightens, and every answer still goes
through `runGates`. Gates are synchronous: no outbox.

**Observe deliveries.** An `mcp` delivery goes through its own effect outbox (`HookMcpEffects`
over `<store>/hook-mcp-effects/<journalId>.jsonl`, one effect per attempt): the journal starts
the attempt, the grant is asked, the intent (delivery, attempt, hook, event, server, tool, the
arguments' digest and size) is made durable, trust and the grant are re-checked, and only then
is the tool called; exactly one outcome follows (`success`, `failed`, or `uncertain` when the
call may have reached the server and no answer came back). After a restart `recover` reads this
outbox first: an outcome settles or retries the delivery with no call; an intent with no outcome
is recorded `uncertain` (`interrupted`) and the delivery is called once more under the same
delivery id with `redelivery: true` (a server can drop the repeat by `{ field: deliveryId }`).

An `orrery` delivery has no outbox, by choice. A read has no effect to reconcile, and
`cancel_run`'s only effect is on Orrery's own run, recorded in that run's log by the call itself
with the hook's `via`; a crash between the call and the journal's record calls it once more under
the same delivery id, as for a command hook, and cancelling a run that is already cancelled
changes nothing.

**What is recorded.** Fixed codes (`HOOK_TOOL_FAILURES`), attempts, sizes and durations, as for
the other handlers. Never the arguments (the outbox keeps their digest and size), the tool's
answer, or an error's text. Failures no later attempt changes (`refused`,
`template-field-missing`, `server-not-granted`, `tool-not-allowed`, `run-not-allowed`,
`untrusted`, `forbidden`, `tool-error`, `response-over-bound`) are not retried. A dispatcher or
gate given no `mcp` or `orrery` settings records such hooks `skipped: handler-unavailable` (a gate
counts it as the hook's failure).

**Protocol 2.135.** The `hook` variant of `via` is on run events' verified actor and on
`RunSummaryView.startedBy` and `cancelledBy`. A client from 2.85 to 2.134 parses `via` as the
coordinator's only, so a daemon sends a hook's `via` only to a reader at 2.135 or later and
leaves it out, keeping the principal, for an older one (`actorForReader`). `HookView.handler` and
`hook.ran`'s `handler` take `mcp` and `orrery`.

Not built: `hooks.test` still refuses a tool hook (`handler-unavailable`).

`packages/engine/test/hooks-tools-1943.test.ts` covers the call as the trusting principal with
`via`, the triggering run only, an ungranted server refused at call, a grant or trust gone just
before the call (nothing called, not sent), the outbox and its recovery, gates only tightening,
and a canary in tool output and errors found nowhere. `packages/daemon/test/hook-operator-1943.test.ts`
covers the executor through the real guard (the audit line's actor and `via.hook`, refusals) and
trust of an `mcp` hook. `packages/daemon/test/hook-credential-1943.test.ts` covers the credential
rule for a server, `packages/agents/test/hook-runner-mcp-1943.test.ts` the call to a real server
process, and `packages/cli/test/hooks-serve-tools-1943.test.ts` both handlers in a real `orrery
serve`. `packages/core/test/hooks-tool-handlers-1943.test.ts` covers validation.

## Configuration

Hooks are to live in three scopes, all merged; none can remove or override another's hook.

| Scope | Where | Who writes it |
| --- | --- | --- |
| Daemon | `hooks:` in `orrery.config.yaml` | the daemon owner; an agent may not write the config file |
| Workflow | `hooks:` at the top of a workflow file | whoever writes workflows |
| Node | `hooks:` on a node | the same |
| Repository (later, opt-in) | `<repo>/.orrery/hooks.yaml` | the repository's authors; agents can write it, so it is off unless `hooks.sources` lists `repo`, and runs only from pinned copies |

Every scope needs trust, per definition.

```yaml
# orrery.config.yaml
version: 3                               # a release without hooks refuses the file
hooks:
  sources: [daemon, workflow, node]      # the default
  limits: { maxConcurrent: 16, queuePerHook: 1000, retainDays: 30 }
  http:
    allowedUrls: ["https://hooks.example.com/*"]   # nothing is allowed by default
  list:
    - id: notify-failures
      event: run.finished
      match: { outcome: [failure, cancelled] }
      http:
        url: https://hooks.example.com/orrery
        signingKey: { secret: hook-signing }   # HMAC-SHA256 over the body
      timeout: 10

    - id: no-prod-psql
      event: tool.pre
      match: { kind: execute, tool: "*psql*" }
      command:
        program: ${ORRERY_HOOKS_DIR}/deny-prod.mjs   # pinned when trusted
        interpreter: node                            # resolved to an absolute path when trusted
      timeout: 5

    - id: page-on-ask
      event: input.opened
      match: { kind: permission }
      command: { program: ${ORRERY_HOOKS_DIR}/page.sh }
      env: { PAGER_TOKEN: { secret: pager-token } }
```

```yaml
# workflows/ai-sdlc.yaml
hooks:
  - id: review-needs-tests
    event: step.completing
    match: { node: review, artifactKind: review }
    command: { program: ${ORRERY_HOOKS_DIR}/review-has-tests.py, interpreter: python3 }
    onFailure: continue      # allowed here; never on tool.pre or permission.request
nodes:
  build:
    type: agent
    hooks:
      - id: build-context
        event: prompt.pre
        command: { program: ${ORRERY_HOOKS_DIR}/build-context.sh }
```

### A definition's fields

`HookDefinitionSchema` checks one definition on its own. Where definitions live, unique ids
within a scope, program locations, trust and the configuration version are checked where
definitions are loaded (#1933). Defaults are left unapplied, so a definition stays as written.

| Field | Rule |
| --- | --- |
| `id` | kebab-case, at most 64 characters; unique per scope. |
| `event` | One event or a list of them, each once. A reserved or unknown name is refused. |
| `match` | Valid for every named event. |
| `command`, `http`, `mcp` or `orrery` | Exactly one. See [The `mcp` and `orrery` handlers](#the-mcp-and-orrery-handlers-1943). |
| `timeout` | Whole seconds, within every named event's maximum. Default and maximum: `tool.pre` and `permission.request` 5 and 30; other gates 30 and 600; observe events 30 and 600. |
| `onFailure` | `block` (the default) or `continue`. Gates other than `tool.pre` and `permission.request` only. |
| `payload` | `summary` (the default) or `full`. |
| `env` | Variable names to values, each a literal or `{ secret: <id> }`. Names starting `ORRERY_` are Orrery's and are refused. |
| `enabled` | `true` (the default) or `false`. |
| `coverage` | `required`, on `tool.pre` only: refuse a session unless its configuration shows this hook every class of tool call or proves the class absent (see the tool gates under "What exists today"; no route qualifies today, so it refuses every session). |

There is no `async` field: observe hooks are always delivered asynchronously and gate hooks
always run synchronously.

**Scopes (#1933).** A workflow's hooks see only that workflow's runs, so they may name only events
that happen inside a run (not `plan.changed`, `memory.changed`, `config.applied`,
`daemon.started` or `daemon.stopping`); a node's hooks see only that node's steps, so they may
name only events that happen inside a step. A workflow or node hook may not match on `workflow`,
and a node hook not on `node`: the scope decides them. Hooks on a node inside an inline graph (a
loop's or parallel branch's `graph`) are refused for now. `hooks.sources` takes `daemon`,
`workflow` and `node`; `repo` is refused until repository hook files exist. Secret references (in
`env`, `http.headers`, `http.signingKey`) must name a secret bound to a local host and not pinned
to a destination.

**`command`:** `program` is an absolute path or one under `${ORRERY_HOOKS_DIR}` or
`${ORRERY_CONFIG_DIR}`: the directory of the configuration file, and its `hooks` subdirectory.
Both are still refused when that directory lies inside a workspace root. `interpreter` runs it as its script and is an absolute path or a bare name
looked up on `PATH` when the hook is trusted. `shell` (`sh`, `bash`, `pwsh`, `powershell`, `cmd`)
names the shell that runs `program` as its script, instead of an interpreter: a `.cmd` or `.bat`
program needs `shell: cmd`, and a `.ps1` program `pwsh` or `powershell`. `args` are literal
arguments. No other `${…}` reference is accepted. There is no inline command string: the script
a hook runs is the program file that trust pins.

**`http`:** `url` (`https`, or `http` to a loopback host; it must match `hooks.http.allowedUrls`
and carry no user or password; see [The `http` handler](#the-http-handler-1942)), `signingKey` (a
secret reference), and `headers` (at most 32) whose values are literals (one line of visible ASCII)
secret references. `Orrery-*` header names are Orrery's, and the headers that frame the request
(`Host`, `Content-Length`, `Content-Type`, `Transfer-Encoding`, `Connection` and the like) are
Node's; both are refused.

**Older releases.** A config with `hooks:` must declare `version: 3`, as command rules required
`version: 2`, so a release that does not know hooks refuses the file instead of silently
dropping a gate. A workflow with hooks (on itself or a node) carries `capabilities: { hooks: true
}`: releases without hooks drop unknown keys at the top of a workflow, and `capabilities` is the
one object there they parse strictly (since 0.8.0) whose presence changes nothing else, so they
refuse the marker as an unknown key. With the flag off, this release refuses `hooks:`,
`version: 3` and the marker, and names the flag.

**Generations.** Hooks are part of the configuration generation
([Configuration generations](configuration-generations.md)). A run uses the hooks of the
generation it was admitted under, plus its pinned workflow's hooks. A revocation applies at once
to every run.

## Trust

- **Trust hash:** SHA-256 of the canonical JSON (sorted keys, no insignificant whitespace) of the
  hook's scope, source, its whole definition as written (literal `env` values and headers
  included: a hook given a different value is a different hook), the program's digest and the
  interpreter's absolute path (`hookTrustHash`, #1933). Codex trusts a
  hash of the definition; Orrery adds the program's digest, because a definition's hash does not
  cover the script it runs.
- **Where:** `<store>/hooks/trust.json`, written durably. The store is one of Orrery's own files:
  no agent can write it, whatever its rules say. `<store>/hooks` is a directory only the owner
  can open (0700 on POSIX; on Windows created through the packaged first-run boundary with an
  owner-only protected DACL, and refused without it). A change is committed by a flushed line in
  `trust.journal` (the write-ahead record; the directory is flushed when the journal is new),
  then folded into a new `trust.json` (new file, flushed, renamed, directory flushed) before the
  journal is emptied the same way. Readers never write or lock: they read the journal, then the
  checkpoint, and apply the journal's complete lines; a torn last line was never committed. A gap
  in the sequence or a malformed line is a damaged store, in which nothing is trusted
  (`packages/store/src/hook-trust-store.ts`, #1934).
- **Granting:** only an explicit act, separate from saving or applying the configuration, and
  only for exactly what the owner reviewed. Applying a configuration never trusts anything,
  whoever applies it and whatever permissions they hold: a hook it adds or changes, or whose
  program changed, stays pending (an attention item) until it is trusted. Trust is two steps.
  `orrery hooks trust <ref>` alone, or `orrery hooks pending` for every hook not trusted now,
  trusts nothing: it shows the review (`HookTrustStore.inspect`), which is the hook's definition
  digest (SHA-256 of its scope, source and whole definition), its program's real path and
  digest, and its interpreter's path, and the command that trusts exactly that:
  `orrery hooks trust <ref> --definition <digest> --program <digest> --interpreter <path>`. The
  store reads the program again, and refuses (`REVISION_STALE`, audited) unless the reference,
  definition digest, digest of the bytes it read and interpreter are the reviewed ones; the bytes
  it compared are the bytes it pins. Nothing trusts several hooks at once. `orrery hooks revoke
  <ref>` ends trust. At a terminal, `orrery hooks trust <ref>` asks after the review and then
  trusts exactly those digests. The CLI goes through the daemon's `hooks.trust`/`hooks.revoke`
  when it offers them, and otherwise acts on the store directly as the OS user who owns the
  configuration and the store (#1945). Nothing is trusted because of where it was found or who
  saved it.
- **Permission:** `hooks.trust`, workspace-wide, in the owner preset only while the flag is on,
  stored in a credential's separate `hookPermissions` so a release from before it still reads the
  credentials file. Trust and revoke are audited as `operation` records naming the hook's
  reference and digests only.
- **Pinned copy:** at trust, the program's bytes are copied to `<store>/hooks/pinned/<digest>`
  (0700 on POSIX so it can be executed; owner-only ACL on Windows) and that copy is what runs. On Windows the copy keeps the program's
  extension, since Windows, `cmd` and PowerShell run a file by it.
  The original is read through one descriptor bound to the real path that was checked; a file
  that changes while it is read is refused. The interpreter or shell is recorded by its absolute
  path (a bare name is looked up on `PATH`, absolute entries only), and the hook runs that path.
- **Checking before every run** (`HookTrustStore.check`, the gate the runner passes): the store
  is read afresh, so a revocation reaches every running run at its next hook call; the trust hash
  is recomputed from the definition the run holds; the original is re-read and re-digested where
  the definition points now (an edit or a move makes the hook untrusted); the pinned copy is
  checked private and digested. Only then is the pinned copy's path handed out, and nothing
  reads the original again: changing it after the check cannot change what runs.
- **Untrusted hooks on load:** every generation the daemon loads or applies is checked the same
  way; each enabled hook in a counted source that is not trusted is an attention item, logged
  once with its reference and reason (`HookTrustAttention`); `hooks.list` shows each hook's trust
  state, `hooks.trust` (2.132) trusts it over the wire, and #1946 shows them in the app.
- **Refused locations:** a program or interpreter whose real path lies inside a workspace root, a
  git worktree root, an agent's `writePaths` or `additionalDirectories` is refused, so an agent
  cannot edit a hook it is subject to. Real paths resolve links and junctions through the
  operating system; on POSIX `..` after a link is read as the kernel reads it, on Windows the
  Win32 rules fold it first; containment is by whole path component, without case on Windows and
  macOS. A Windows path must name its drive or share. A path that cannot be resolved is refused.
  An interpreter named by a bare name is checked when it is resolved, at trust.
- **Limit:** only the named file is pinned. A script that imports other files reads them at run
  time. Keep hooks single-file, or in a directory no agent can write.

## Layering and coverage

User hooks sit after Orrery's own decision on a tool call, never in place of the native tool
hook ([Agent hook coverage](agent-hook-coverage.md)):

```
tool call -> protected paths -> config rules -> sidecar -> defaults -> judge (if on)
          -> decision D
          -> D is deny: stop; no user hook runs and nothing is disclosed to one
          -> user tool.pre hooks -> D' = D made stricter by their strictest()
          -> D' is ask: user permission.request hooks -> deny, or the ask with a note
          -> answer (allow is still only ever a one-time option)
```

- `agent.permission` names the hooks that made a decision stricter, so the log says why (#1939).
- **Coverage depends on the route.** `tool.pre` hooks see every call to Claude's own tools and
  relayed MCP tools on the Claude Agent SDK route, every call that reaches Orrery as an ask on ACP routes, every Codex app-server ask, and
  every call through Orrery's file gate and MCP relay. On the Claude ACP adapter and Codex ACP
  with `nativeToolHook: experimental`, the native hook decides in the agent's process, and calls
  it lets through may run without reaching the daemon; user hooks do not see those in the first
  release. Orrery's own tools, state-only tools and `AskUserQuestion` are not shown to them on
  any route. A hook may set `coverage: required` to refuse a session with any such gap instead of
  leaving it silent; today that is every session. A relay from the native hook to the daemon is
  deferred (#1949).
- A user hook never runs inside the agent's hook process or sandbox, never answers a permission
  ask and never writes the sidecar.
- Judges (#701) decide first; a hook can still make a judge's allow stricter. Judges never see
  hook output. Hooks are not an execution guard and make no tier claim.

## Handler types

| Type | When | What it does |
| --- | --- | --- |
| `command` | first | A process on the daemon's host ([contract](#the-command-handlers-contract)). |
| `http` | first (#1942) | Posts the envelope as JSON; at a gate a 200 response body is the decision. URL from `hooks.http.allowedUrls`; HTTPS except loopback; no redirects; `Orrery-Signature: sha256=<HMAC>` and `Orrery-Delivery: <deliveryId>` headers; response at most 64 KiB; observe deliveries through the effect outbox ([The `http` handler](#the-http-handler-1942)). |
| `mcp` | second (#1943) | Calls a tool on a server from the capability catalog granted to the principal that trusted the hook; input from a fixed template of envelope fields ([The `mcp` and `orrery` handlers](#the-mcp-and-orrery-handlers-1943)). |
| `orrery` | second (#1943) | Calls a tool from the shared operator registry as the principal that trusted the hook: read tools, plus `cancel_run` and `pause` on the triggering run; audited with `via: { hook, delivery }`. |

Model-judged hooks are not planned. Plugins ([Extensibility](EXTENSIBILITY.md)) get the same
events in process through `api.lifecycle.on(event, observer)` and `api.lifecycle.gate(event, gate)`
(#1932, with the flag on), with the same stricter-only rule; a plugin is owner code already, so it
needs no trust record. It cannot gate tool calls: `tool.pre` and `permission.request` ask only hooks,
and `api.lifecycle.gate` throws for them, so that a plugin's guard is never one that nobody asks. A
plugin has no matchers: it filters in its own code. A plugin gate ties admitted work to the process
that loaded it, as any executable plugin callback does.

## Where hooks run

| Situation | Where | As whom |
| --- | --- | --- |
| Desktop app with its bundled daemon | the daemon's process tree on that computer | the OS user running the app |
| Standing daemon | the daemon's host | the daemon's service account |
| Agent on an SSH host | the daemon's host, not the SSH host | the daemon's account |
| Step delegated to a remote daemon | the remote daemon runs its own hooks for the delegated run; the parent's hooks see the parent's own events for that step | each daemon's own account |
| Windows | the same contract; `shell` must be named for `.cmd`, `.bat` and `.ps1`; payload paths use `/`. Command hooks run in a Job Object ([Windows](#windows-the-job-object)) | the daemon's account |

Hook definitions are never sent to another daemon, never sent to the app and never put in a
payload. The exceptions are the owner's own files as files: see
[What never crosses](#what-never-crosses).

### Delegated runs and SSH hosts (#1947)

Hooks run only on the host of the daemon whose run the event belongs to. Running them on an SSH
agent host is a later option, not built.

- **A delegated step.** A step whose agent is `type: orrery-daemon` runs as a run of its own on the
  remote daemon, and that daemon's hooks see that run: its daemon hooks, and the workflow and node
  hooks of the workflow it runs there, from its own configuration, trust store and journal. The
  parent's hooks see the parent's own events: the delegated step's `step.started`,
  `step.finished` and so on, the parent run's events, and `remote.changed`. The parent's
  `step.pre`, `prompt.pre` and `step.completing` gates are asked for the delegated step as for any
  step that reaches them; `tool.pre` and `permission.request` are not, since no call reaches the
  parent (`toolHookCoverage` counts every class `not-routed`, so a `coverage: required` hook
  refuses the session). A gate the remote forwards is answered by a person on the parent as before;
  no hook answers it.
- **`remote.changed`** is the parent's record of a remote: `reachable` once a session opened after
  it was not, `unreachable` when a session open could not reach it (reason code: the tunnel's
  refusal code, or `transport`), and `refused` each time a step was refused (reason code: the
  `DelegationRefusalReason`, such as `auth`, `not-enrolled` or `workflow`; the event names the
  parent run). Only session opens report it, not a connection lost during a turn. It carries the
  remote's configured id and fixed codes only, never an address, a user, a message or anything the
  remote said. `orrery serve` publishes it on the bus with the flag on; nothing runs observe hooks
  in `orrery serve` yet.
- **An agent on an SSH host** (`hosts[].type: ssh`, any driver): the agent runs there, and
  Orrery's policy, judge and hook gate run in the daemon's process, so `tool.pre` and
  `permission.request` hooks run on the daemon's host as the daemon's account. The session's scope
  (`ToolHookSessionScope`) carries the host's type and the session's working directory there; a
  gate built from it for a host other than `local` takes `agentHost: { kind: "remote",
  workspaceRoot }`, and then:
  - the call's `paths` are relative to the workspace on the SSH host, and a path outside it is
    `<outside>` in every payload mode, `payload: full` included: that host's layout is not the
    daemon owner's to hand on (on the daemon's host, `full` keeps it);
  - the call's own paths and that workspace's root are written the same way in its `title`; the
    rest of a title is the agent's text, as on the daemon's host;
  - the hook gets no `ORRERY_WORKSPACE_DIR`: that directory is not on the daemon's host;
  - `step.hostId` is the host's configured id; its address and user are never in an envelope.

### What never crosses

Checked for #1947, and by tests:

| Path | What it carries | Test |
| --- | --- | --- |
| The delegation link (`hello`, `operator.discover`, `workflows.get`, `runs.admit`, `runs.events`, `runs.get`, `inputs.*`, `artifacts.*`) | the workflow id, the task, ids, the remote run's events and artifacts; no hook definition either way | `packages/cli/test/hooks-two-daemons-1947.test.ts` (wire capture with canaries) |
| `workflows.get` and `workflows.list` views, to the app and to a parent that asks a pool member for the workflow | no hook definition: workflow hooks were never in the view, and node hooks are now dropped from a `custom:` node's `fields` too (they were not before #1947) | `packages/daemon/test/workflow-view-hooks-1947.test.ts` |
| `hooks.list`, `hooks.get`, `hook.ran`, `hooks.deliveries.*` | the handler's kind, ids and fixed codes, never a command, address or argument | `packages/daemon/test/hooks-reads-1938.test.ts` |
| `hello`, the remotes model, enrollment and the dashboard's link | nothing from `hooks:` | |
| The config form and its presentation | `hooks.list` and `hooks.http` are `withheld` | `config-form-visibility.ts` |
| Copying workflows to a managed server (`tailnet-hosts`) | only a workflow whose exact bytes parse as YAML, are a valid workflow and have no hooks anywhere (no `hooks` key in the document, on the workflow or on any node, and no `capabilities: { hooks: true }`) is offered or copied (`classifyWorkflowForCopy`, #1947). Anything else, one that declares hooks or one that cannot be classified (it does not parse, is not a valid workflow, or its validator throws), is neither offered nor copied, and a copy that names it is refused with `WORKFLOW_NOT_HOOK_FREE` before anything reaches the server. This does not rest on what a validator says about hooks. Templates are not workflows and are not classified this way | `packages/protocol/test/server-workflows-hooks-1947.test.ts` (a transport spy for each refusal) |

The owner's own files, as files, are not hook views: `config.get` gives the configuration editor
the YAML as written (needing `config.read`), and a workflow draft is the workflow's YAML text,
so both hold whatever `hooks:` the file has, as they hold every other line of it. They go only to a
caller with that authority on this daemon, never to another daemon.

## Durability, concurrency and limits

- **Gates are synchronous**, bounded by their timeout. `hook.ran` is appended durably before the
  decision is applied. After a crash before that append, the decision point runs again from the
  start with the same `deliveryId`, so a hook with side effects must tolerate a repeat.
- **Observe hooks are durable and asynchronous.** The hook journal keeps a cursor over the bus.
  Each matching hook gets a delivery: `pending`, `running`, `succeeded`, `failed` (after 5
  attempts with backoff) or `skipped` (untrusted, disabled, backlog). Deliveries for one hook and
  one run are serial and in log order.
- **At least once.** A crash between running a hook and recording its outcome redelivers it with
  `redelivery: true` and the same `deliveryId`. That is the one duplicate window.
  An `http` hook's attempts also go through the effect outbox, so a crash after its answer was
  recorded redelivers nothing ([The `http` handler](#the-http-handler-1942)).
- **Limits:** `hooks.limits.maxConcurrent` processes per daemon (default 16); at most 8 hooks per
  gate; a gate waiting for a slot spends its own timeout. Hooks that only observe never take the last
  quarter of the processes (at least one, when `maxConcurrent` is above 1), and a free one goes to a
  waiting gate first, so slow notification hooks do not hold up a hook that decides; `queuePerHook` (default 1,000) pending
  deliveries, after which new ones are recorded `skipped: backlog` and an attention item is
  raised. No delivery is dropped without a record.

## Observability

- **Run log:** a `hook.ran` event with the hook's reference and id, event, delivery id, handler,
  decision, outcome (`ok`, `blocked`, `failed`, `timeout`, `skipped`), a fixed reason code,
  attempts, completion, its assurance if any, duration and exit code (#1938). Never stdout, stderr, a reason a hook
  wrote or an error's message: fixed codes and ids only, as the journal records.
- **Hook journal:** the same record for daemon-level events.
- **Audit:** trust and revoke are audited operations; a call made through the `orrery` handler
  is audited as the principal that trusted the hook, with `via: { hook, delivery }` and transport
  `hook` (#1943).
- **CLI:** `orrery hooks list`, `show`, `trust`, `revoke`, `test` (runs a hook against a fixture
  or a recorded event and prints its decision; nothing is applied), `logs`, `validate` (#1945,
  [The `orrery hooks` CLI](#the-orrery-hooks-cli-1945)).
- **App:** Settings > Hooks, grouped by event, with a trust chip, the last outcome, Trust and
  Revoke; `hook.ran` rows on the run timeline; a permission card a hook made stricter names it
  (#1946, [The app](#the-app-1946)).

## Permissions and protocol

A new permission, `hooks.trust`, covers trust, revoke, test and retrying a delivery. It is in the
owner preset only, held only while the flag is on, and stored apart from the other permissions (as
the memory permissions are) so an older release still reads the credentials file. Reads use `config.read`
([Daemon security](daemon-security.md)).

The workstream holds protocol minors **2.130-2.139**. 2.130 and 2.131 are used (#1938),
2.132-2.134 (#1944) and 2.135 (#1943). When the branch landed on `main` (PR 2221) the block was
kept as numbered, not renumbered: `main` was below it then and has numbered above it since.

| Minor | Adds | Issue |
| --- | --- | --- |
| 2.130 | `hooks.list`, `hooks.get` (`config.read`), `HookView`, notification `hooks.changed` | #1938 |
| 2.131 | Event type `hook.ran`; optional `hooks` on `agent.permission.rule`; an optional hook note on `human.requested.context` | #1938 |
| 2.132 | `hooks.trust`, `hooks.revoke`; error codes `HOOK_UNTRUSTED`, `HOOK_REFUSED`, `HOOK_BLOCKED` | #1944 |
| 2.133 | `hooks.test` | #1944 |
| 2.134 | `hooks.deliveries.list`, `hooks.deliveries.retry` | #1944 |
| 2.135 | A `hook` variant of `via` (`{ hook, delivery }`) on the verified actor of run events and on `startedBy` and `cancelledBy`, withheld from older readers (`actorForReader`); `mcp` and `orrery` handler kinds | #1943 |
| 2.163 | `context.hookNotes` on a permission ask: each `permission.request` hook's note, by reference and id (on main, after the block) | #2251 |
| 2.136 | Internal `hooks.relay` for the native-hook relay, never offered to a client credential | #1949 |
| 2.137-2.139 | Spare | |

Every addition follows `version.ts`'s rule: nothing sent before is sent differently.

## Plan

| Phase | Issues | Outcome |
| --- | --- | --- |
| 0 Contract | #1931 | The flag, this page, the schemas and fixtures; no behaviour |
| 1 Foundation | #1932 bus, #1933 configuration, #1934 trust, #1935 command runner, #1936 envelopes | Hooks can be configured, trusted and run by a test harness |
| 2 Observe | #1937 journal and dispatcher, #1938 protocol 2.130-2.131 | Notifications and integrations end to end |
| 3 Gates | #1939 `tool.pre` and `permission.request`, #1940 `run.admit`, `step.pre`, `prompt.pre`, #1941 `step.completing`, `memory.admitting` | Hooks tighten decisions and gate steps |
| 4 Handlers | #1942 `http`, #1943 `mcp` and `orrery` | Webhooks and actions |
| 5 Surfaces | #1944 protocol 2.132-2.134, #1945 CLI, #1946 app | Trust, test and logs everywhere |
| 6 Reach and proof | #1947 delegation and SSH, #1948 acceptance CI, #1949 relay (deferred unless needed) | Promotion evidence |

**Promotion** from incubating to experimental (0.10.0, #1950) needed the acceptance suite green on
Linux and Windows, the `tool.pre` coverage table published, `orrery hooks test` documented, and the
owner's acceptance of the warning under "Status" at the top of this page. All four held when the
flag moved. The warning's words on Windows were added later, with the Job Object (#2073).

## Risks

| Risk | Mitigation |
| --- | --- |
| An agent edits a hook or its program to escape its sandbox | Programs inside agent-writable roots are refused; trust covers the program's digest; the pinned copy runs; the store is never agent-writable. |
| Shell injection through payload text | Payload on stdin only; an argument vector by default; no interpolation of payload values. |
| A repository ships a hook that runs on clone | Repository hooks are off until listed in `hooks.sources`, and each still needs trust. |
| A hook loosens policy by accident | No `allow` in any decision schema; results checked to be at least as strict; the lattice is tested over every pair and triple. |
| A hung hook stalls every tool call | 5-second default on `tool.pre`, 30-second maximum, tree kill, concurrency limits; a hung `tool.pre` hook denies. |
| Secrets leak into a webhook | Redaction of every string; `payload: summary` by default; bounded fields; secrets only by reference, each use audited. |
| Fail-closed gates lock the owner out | `orrery hooks revoke` works without the app and applies at once. |
| Users expect full `tool.pre` coverage on the native-hook ACP routes | The coverage table; `coverage: required` refuses the session instead of a silent gap. |
| Duplicate deliveries | At least once, with a stable `deliveryId`; documented. |
| Event names churn as other workstreams land | A versioned `LifecycleEvent` with reserved prefixes; observe additions are minors. |

## Prior art

As documented or observed when this design was written (December 2026); these tools change.

| | Claude Code | Codex | Gemini CLI | Orrery |
| --- | --- | --- | --- | --- |
| Handlers | command, HTTP, MCP tool, prompt, agent | command | command | command and HTTP first; MCP tool and operator tool next; no model-judged hooks |
| Block channel | exit 2 with stderr | exit 2 with non-empty stderr | exit 2 with stderr | exit 2 with stderr; a decision object |
| Other failure | open unless `onFailure: block` | open | warning | each gate's named outcome; closed by default |
| Matchers | exact, lists, regular expressions | per event | regular expressions for tools | exact strings, lists and `*` globs only |
| Trust | follows workspace trust | a hash of the definition | a fingerprint of name and command | a hash of the definition and the program's digest; pinned copies |

## Non-goals

Hooks that start runs or send peer messages; rewriting tool input or prompts; model-judged hooks;
running hooks in the desktop app; shipping hook definitions between daemons; any guard tier or
certification claim.
