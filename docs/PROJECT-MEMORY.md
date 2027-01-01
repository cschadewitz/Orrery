# Project memory (experimental)

Project memory is what Orrery remembers for agent sessions in a workspace: conventions,
preferences, lessons. It is **experimental**: everything here is off unless the owner opts in,
on the daemon and where `orrery memory` runs, with this in the workspace's `orrery.config.yaml`
(or `ORRERY_EXPERIMENTAL=project-memory` in the environment):

```yaml
experimental:
  project-memory: true
```

`experimental:` waits for a restart of the daemon. The daemon logs the feature's warning when it
starts with the flag on, and the Settings review shows it before a change that turns it on is
saved: Orrery keeps notes across requests in its store and puts a short brief of them into each
agent step's prompt, so the agent's model provider sees that brief. It may change before it is
stable; it becomes stable only when the [memory benchmark's gate](performance/memory-benchmark/GATE.md)
passes (#1391). Turning it off again stops briefs, tools and learning; notes already kept stay
in the store until you forget them. The
design is [ADR 0012](adr/0012-project-memory.md); the entry model is in
[DATA-MODEL.md](DATA-MODEL.md#memory-entry-and-journal-modelmemoryts-modelmemory-eventsts).

## Who you are to memory

The running daemon (`orrery serve`) is the only writer. It decides who a caller is from the exact
credential the call presents: the daemon owner (an owner credential, or the local bootstrap
token the CLI reads beside the workspace) has their own entries and states entries that are
active at once. Anyone else (an operator, a viewer, a bot's bounded credential) sees shared
entries only and may only propose a shared entry. Reading needs `memory.read` and writing
`memory.write`, which only the owner preset gives, and only while the flag is on
([daemon-security.md](daemon-security.md)).

## Commands

Every `orrery memory` command goes through the daemon at `--host`/`--port` (or
`ORRERY_DAEMON_URL`; default `127.0.0.1:6722`). Without a daemon that keeps project memory they
say so and change nothing.

| Command | What it does |
| --- | --- |
| `orrery memory list [--status proposed,active,stale,superseded] [--json]` | The entries you may see: shared ones and your own. |
| `orrery memory show <id> [--json]` | One entry with its sources, owner, place, trust, level and status. |
| `orrery memory history <id> [--json]` | The moves one entry has made, oldest first: written, admitted, confirmed, marked stale, pinned or unpinned, replaced; when, by whom, and any reason given. |
| `orrery memory add <text> --kind <kind> [--why text] [--topic t] [--mine] [--place everywhere\|project\|repo] [--shareable]` | Remember something. `--mine` makes it your own (owner only); the place defaults to this workspace; `repo` needs `memory.repo` in the workspace config. |
| `orrery memory supersede <id> <text> --kind <kind> [...]` | Replace an entry with a new one in the same owner and place kind. |
| `orrery memory pin <id> [--reason text]` / `unpin` | Move an entry into or out of the pinned core every brief starts with. |
| `orrery memory forget <id> [--yes]` | Forget an entry and purge its text from Orrery's store. Asks first; says where copies may remain (agent transcripts, backups). |
| `orrery memory digest [--since t] [--until t] [--json]` | What Orrery made active on its own in a period (default the last seven days), each with whether it can still be undone, and the proposals waiting for you. |
| `orrery memory accept <id> [<your wording>]` | Accept a proposal: it becomes active with trust `confirmed`. With your own wording, the accepted note is replaced by it (trust `stated`). |
| `orrery memory reject <id>` | Reject a proposal: it is forgotten and its text purged. |
| `orrery memory undo <id>` | Undo a note the admission policy made active: it is forgotten and its text purged. |

Kinds: `preference`, `convention`, `lesson`, `person`, `rationale`, `context`.

Entries are `private` unless `--shareable`. Orrery does not know whether a repository is public,
so a private entry is told to agent sessions only where the workspace sets
`memory.privateEntries: true`.

## What a session is told

Each agent step gets a short brief composed from what its run may read: the pinned core first,
then notes ranked by how closely their place matches the session, within `memory.briefTokens`
(1,500 by default). The run log records which entries were given and the brief's hash, never
its text.

### Searching mid-turn

Searching is a separate way for memory to reach an agent, so it is off until the owner sets
`memory.search: true`. A run gets it only when the settings it was admitted under and the live
ones both turn it on, and each call checks again: turned off since, a call answers that search
is off. With it on, an agent on one of these routes is given Orrery's own `memory_search` tool; on any
other, the session still gets the brief:

| Route | How the agent sees the tool |
| --- | --- |
| Claude Code through its ACP adapter, with `nativeToolHook: experimental` | `memory_search` on a server named `orrery-memory`, over Orrery's relay |
| Claude Code with `driver: claude-agent-sdk` (experimental) | `mcp__orrery__memory_search`, on Orrery's in-process server (#1815) |
| Codex with `driver: codex-app-server` (experimental) | `orrery.memory_search`, among Orrery's own tools (#1815) |

The tool, its limits and its rules are the same on all three. It takes `query` (1 to 500
characters) and an optional `limit` (1 to 20, 8 by default). It searches exactly what the step's
brief could draw on: the same run, the same place, active entries, private ones only where
`memory.privateEntries` allows them in a brief. Results are ranked by how many of the query's
words an entry's text, why or topic holds (a topic counts double), then as the brief ranks them,
and shown as brief lines. A search can find notes the brief left out for its budget. One answer
holds at most 4,000 characters, the note about what was left out included, and a search has five
seconds.

- A call is answered only in the session's live turn, and each call is recorded on the step as
  an `agent.permission` event titled `orrery-memory: memory_search`.
- Opting in is what allows it: it stands in for the default decision of the agent's permission
  policy, so a default of `ask` or `deny` does not stop it and a run never waits on a person for
  it. A rule that matches `orrery-memory: memory_search` still decides it as it would any tool: a
  rule that asks puts the call to a person, and a rule that denies refuses it. This holds at each
  point that decides the call: Claude Code's own permission ask, Orrery's pre-tool hook, and where
  Orrery serves the call (read there again just before it is answered). This exception is for
  exactly that server and tool; any other tool Orrery serves itself is decided by the policy like
  a configured server's.
- A refused or failed call never reads like a search that found nothing: the agent gets a tool error
  that says the policy denied it, a person declined it, search is off, or it ran out of time.
- Claude Code otherwise defers MCP tools behind its `ToolSearch` tool, which the default policy
  asks a person about. On the Claude Agent SDK route only these tools are marked to be listed from
  the start. In a session given them over the relay Orrery sets `ENABLE_TOOL_SEARCH=false` for
  the whole session, so they are in the model's tool list from the start. That also loads the
  session's other MCP tools (any configured server Orrery relays) and Claude Code's own deferred
  tools up front: a longer prompt on every request, and none of them waits on `ToolSearch`. Each
  is still decided by the policy as before.
- A search that fails or runs out of time answers a tool error. The turn goes on.
- Not given the tool: Codex through its ACP adapter, Gemini and other agents Orrery does not relay MCP
  servers for; a delegated worker (`orrery-daemon`); a Codex code review step; and a Claude Agent SDK
  session that defines roles as subagents, since Orrery decides these calls by the session agent's
  rules alone and could not hold a role to its own. A configured MCP server named `orrery-memory`
  keeps its name; Orrery's tool is then left out.
- A Claude Agent SDK session with these tools always starts cold, never from a prewarmed spare
  (`claudeCode.prewarm`): Claude Code takes its tools only when it starts.
- Codex keeps a thread's tools with the thread. A thread first started without the tool does not gain
  it when resumed. One that has it is answered by what the resuming session may read now, and refused
  if that session is not offered it.

### Marks and proposals

With `memory.marks: true` (off by default, admitted and live like the other settings), the same
server also offers two tools for leaving something behind without stopping work:

- `memory_mark` takes a `label` (up to 80 characters) and an optional `line` (up to 300). It
  records an `agent.memory.marked` event on the step (protocol 2.16) and nothing else: a mark is
  L0, never an entry, never in a brief or a search, and is there for consolidation to read
  (#1402). At most 10 per turn.
- `memory_propose` takes a `kind`, `text` (up to 1,000 characters), and optionally `why` and a
  kebab-case `topic`. It always lands as a proposal: private, inferred, placed in the run's repo
  when its scope names one and otherwise in the project, sourced to the run, with the agent as
  its origin. It stays in the run's own audience: it is the own entry of the person the run works
  for, so no other reader lists it, and a run that works for nobody (a bounded client's, a
  delegated one) cannot propose. A person accepts it before any agent is told it. At most 3 per
  turn.

What an agent writes here is untrusted output: bounded, and redacted of the run's secrets before
it is kept (a topic that holds one is dropped). Each write is fenced where it lands: under the
run's write lock for a mark and the journal's lock for a proposal, it is written only if the call,
its turn and the opt-in still hold. Once it passes that point the agent is told the truth, even if
the call's deadline passes while the write finishes. Past a per-turn bound, a call answers a tool
error and the turn goes on. Both tools share the search tool's exception to the agent-tool
policy's default, for exactly these names: a rule that asks about either still asks, and one that
denies either refuses it.

Searching the run event log as well is left for later. It needs all of these first: a run-read
check per event for the step's reader (a step must not find another run's events it could not
read); redaction of event payloads as the public log redacts them; an index, so a search stays
inside its deadline on a long-lived workspace; and a benchmark result showing the extra recall
helps.

## Consolidation

Nobody curates memory by hand: after a request ends, consolidation reads what happened in it and
proposes notes (#1402). It is off by default (`memory.consolidate.enabled`).

- **What it is shown.** The request (its title and body) and, from its program run and every run
  below it, what people answered and wrote in review notes, the questions they were asked, what
  agents marked, which steps failed, and which decisions, deliverables and plan signals were made
  or refused. Each item carries the id it can be cited by and whose words it holds: a person's, an
  agent's, Orrery's, or text from elsewhere (a request taken from an issue). Words count as a
  person's only with verified provenance: an answer or review that records the verified actor
  who gave it (and, for an answer, the question it answers), or a request written by hand whose
  run a verified person started. An unattended default, a legacy answer with no actor, or an
  answer with no question in the record is context only, never quotable. A choice among a gate's
  options is the workflow's words; only what the person typed is theirs. Agent transcripts
  and tool output are not shown: anyone can plant text in a repository file or a web page. The
  whole is bounded (24,000 characters by default, 100,000 at most), a person's words kept first.
- **What it answers.** For each thing worth keeping: `add` a note, `update` a note it refines,
  `supersede` a note the record contradicts, or `confirm` a note that still holds, each citing
  the events it rests on by id and kind, optionally quoting them. At most 20.
- **The check.** Deterministic, and it cannot be steered the way a model reading planted text can.
  A candidate is dropped, with its reason logged, unless every event it cites is in what it was
  shown and is of the kind it claims, and every quote appears verbatim in that event's own words.
  So text planted in a repository file cannot pass for something a person said: no person's event
  holds it. It can be quoted only from where it really is (an agent's mark that copied it), and
  then the source says so.
- **Reconcile before adding.** A candidate in the same words as a note the person has (ignoring
  case, spacing and punctuation) adds nothing: it confirms that note when it is active, and is
  dropped otherwise, which also keeps a retried consolidation from proposing anything twice.
- **What is written.** Every surviving `add`, `update` and `supersede` is a proposal like an
  agent's: private, inferred, owned by the person the request's run works for, placed where it
  works, sourced to the events it cites. An `update` or `supersede` names the note it would
  replace, and replaces nothing until a person or the admission policy accepts it (#1403). A
  `confirm` records when an active note was confirmed, and only for a note in the project's
  journal (a personal note kept everywhere is in its owner's home). A request whose run works for
  nobody is consolidated for no one. Text is redacted of the run's secrets, and a topic that holds
  one is dropped.
- **All or nothing, once.** One consolidation is one journal event holding all its proposals and
  confirmations, written under a key made from the request and every item of its record, and synced to disk before it is acknowledged. A
  consolidation stopped before the write leaves memory as it was. The journal takes each key once,
  so one retried after it was written (it stopped before anyone heard, even mid-line) syncs that
  write again and changes nothing, not even when a note was last confirmed. A new event in the request's record makes a new key.

### When it runs

The configuration has to list the workflow and its prompt template, like any other. Copy
`workflows/memory-consolidate.yaml` and `templates/memory/consolidate.md` to folders that
`workflows:` and `templates:` name. The desktop app has both under `resources/starters/` of its
install folder (`/opt/Orrery/resources/starters` on Linux), a checkout at its root, and a managed
server under `${ORRERY_RELEASE}`, which the configuration can name without a copy. Without the
workflow, a save that turns consolidation on is refused and says so.

With `memory.consolidate.enabled`, the daemon runs the shipped `memory-consolidate` workflow after
each request ends, one at a time. At daemon start it catches up on requests that ended in the last
14 days and were not consolidated (the daemon was down, or a run failed), at most five per start.
Requests never tried go first, newest first, then those tried longest ago, so requests that keep
failing cannot keep an older one from its turn; the daemon log says how many were left for a later
start. A request whose run works for nobody, or one already consolidated, starts nothing.

Each consolidation is one agent turn. `evidenceChars` limits how much of the record that turn is
shown; it is not a spend cap. That is `maxBudgetUsd`:

- **The spend cap.** `memory.consolidate.maxBudgetUsd` is the most one request's consolidation may
  spend, in US dollars, all its attempts together (the lower of the admitted and the live
  configuration's, where either sets one; absent, there is no cap). Each attempt's agent step is
  capped at what earlier attempts left, and the run records that grant with its launch vars. A
  request with nothing left is not tried again, at the next start or ever.
- **Who enforces it.** Claude Code does, on its own estimate of the spend, so the call that
  crosses the cap is spent and the total can end slightly above it. So with a cap set, only an
  agent with `driver: claude-agent-sdk` consolidates: any other agent is refused before its
  session opens (nothing spent, nothing written), never run uncapped.
- **How spend is counted.** From the record of every consolidation Orrery started for the request,
  whatever workflow it ran (changing `memory.consolidate.workflow` forgets nothing), and the runs
  below them: for
  each agent session that took a turn, the most it reported spending (the `usage_update` cost,
  kept with the update, or the spend a cap failure recorded). A session that took a turn and
  reported nothing counts as the whole cap its run was granted, so a crash is never counted as
  free. A run that never reached an agent turn spent nothing.
- **Reserved, one step at a time.** Every agent step of a consolidation run, or of a run below
  one, reserves what is left just before its session opens, under a lock per request, so two
  steps side by side never both get the same allowance: the second gets what the first left
  unreserved, which is nothing, and is refused. The reservation holds until the step lets its
  session go (or is released at once when none opened); from then on the record counts what the
  step spent. A cap lowered meanwhile holds for the next step.

- **The workflow.** Three nodes: one reads the request's record and the notes the agent may be
  shown, one agent (the `reviewer` role, or `memory.consolidate.agent` for this run only) answers
  with a `memory-candidates` deliverable, and one checks that answer and writes what survives.
  The agent is shown shared, shareable notes only: never a person's own notes, and never a private
  shared note even with `memory.privateEntries` on, since what it is shown stays in the run's
  record for the request's readers, who need no memory access to read it. For the same reason the
  agent gets no ordinary brief and no `memory_search` or marks tools in a consolidation run.
- **Nobody starts it by hand.** Both custom nodes refuse a run a client or another run started, or
  one with a parent, so a client cannot feed them a record of its choosing.
- **Only the request's readers see it.** A consolidation run's vars, log and deliverable carry the
  request's record, so the daemon shows that run only to who may read the request's program run,
  whatever the consolidation's own workflow or owner. Reading is all they get: cancelling,
  resuming or answering a consolidation run is for an unrestricted principal alone. An operator who may see other runs but not
  that request does not see it in the run list, its events, its artifacts or a search. The
  daemon log says only how many candidates were dropped; the reasons stay in the run.
- **Opted in twice, checked at the write.** Consolidation runs only while both the configuration
  the run was admitted under and the live one enable it, and uses the smaller record bound and the repository only while both agree. Both are
  checked again under the journal's lock just before the write: turning it off stops a write
  already waiting there, and neither a proposal nor a confirmation is written.
- **Failure changes nothing.** A run that fails or stops writes nothing and is tried again at the
  next daemon start. A record that changed between the two nodes is refused, not written.
- **It counts.** A consolidation run is a run like any other: it counts against the session
  limit and is admitted under the active configuration.

## Admission

How a learned note becomes active is yours to choose, with `memory.admission` (#1403):

- `ask` (the default): never on its own. Every note consolidation learns waits for you to accept or
  reject it.
- `auto`: the admission policy (`admission-v1`) makes active the narrowest notes, those you said as
  worded at least twice, right after the consolidation that learned them. You can undo each from
  the digest. Every rule must hold:
  - it is a proposal that Orrery learned (trust `inferred`), at L1;
  - it is one person's own note, private, kept at the narrowest place it was learned at (the
    repository when memory knows one, else the workspace);
  - it changes no other note: it names none it would replace, copies none, supersedes none;
  - it is not about a person (`kind: person`);
  - it rests on at least two different actions of its owner in the request's record, each in the
    record exactly once, with the verified actor of the run that works for them (another person's
    answer is never taken as the owner's), and what they typed in each is the note's text itself:
    only case, spacing and a final full stop may differ. Nothing is stripped to make it match, so
    a question ("Use pnpm, not npm?"), a negation ("No. Use pnpm, not npm."), wording they quoted
    rather than said, a qualifier ("…, except on Windows") or a note Orrery worded itself waits. A
    choice among a gate's options with no words of your own holds none.

  A note that cites an agent's mark, a failure Orrery recorded or a request taken from an issue
  always waits, so text planted in a repository file or a web page can never become active without
  a person.

`auto` applies only while both the configuration a consolidation run was admitted under and the
live one choose it, checked again before each activation: switching back to `ask` stops admissions
already under way. Notes made active before the stop stay active and undoable; the consolidation
run's output lists exactly those, the rest as waiting, and any whose write could not be read back
as uncertain. Each choice is one method in `MEMORY_ADMISSION_METHODS`
(`packages/core/src/memory/admission.ts`), so another way to decide, such as asking the judge, is
a new method and a new value of `memory.admission`.

The `auto` policy is code, not a model: the rules above are the rules applied, and the first that
fails is the reason the note waits. Everything else waits for a person, and some things are never the
policy's: pinning, sharing and changing a note's owner. An admission is recorded with the policy's
name and the consolidation run that made it.

- **The digest.** `orrery memory digest` lists what the policy made active in the period, and the
  proposals waiting for you. You see shared notes and your own only. Orrery has no schedule of its
  own for it yet: the digest is made when you ask for it.
- **In the app.** Memory (below) shows the digest over the last 7, 30 or 90 days. Attention has a
  Memory section, below the waits and out of the count (a note
  blocks no run). Each waiting note has Accept, Edit (accept in your own words) and Reject; each
  note the policy made active in the last seven days has Undo while it still applies. Every learned
  note is private, so while `memory.privateEntries` is off a waiting note says that no agent is told
  it, and can put that change in the Settings draft for you to save. Reject and
  undo ask you to confirm first, with Keep focused and `Esc` keeping the note. The app reads the
  digest when Attention opens and again when memory changes, and says so. A daemon that serves
  the digest but not the answers shows it with the controls disabled. Notes suggested for the
  pinned core (see Promotion) are listed below with their counts, each with Pin and Not now;
  both can be taken back, so neither asks to confirm.
- **Undo.** `orrery memory undo <id>` forgets a note the policy admitted, while it is still active
  as the policy admitted it (not since replaced or forgotten). Once undone, the digest still
  lists it, without its text, to whoever it was shown to before. A note a person made active
  cannot be undone this way; forget it instead.
- **Accept and reject.** Only a person answers a proposal, and only one they may change (a shared
  note, or their own). Accepting makes it active with trust `confirmed`, recording who accepted
  it; a proposal that names a note it would replace replaces it then, and is refused if that note
  is gone. Accepting in your own words keeps yours instead (trust `stated`): one write that replaces the
  proposal and the note it named, so an interrupted accept changes neither. Rejecting forgets it.
- **Pausing learning.** `memory.learningPaused: true` stops consolidation, and so admission, from
  starting or writing, checked again at the write like `memory.consolidate.enabled`. Nothing
  already in memory changes; the digest, accept, reject and undo still work. In the app, Memory's
  Digest says whether learning is paused and puts the change in the Settings draft for you to save.

## Promotion

Entries sit on a ladder (ADR 0012): L1 notes, and L3, the pinned core that goes into every brief
first, within its budget of 500 tokens. After each consolidation, rules move notes along it.
They are rules, not judgment, so each move can be checked: each is a journal event under the
policy's name (`promotion-v1`) and the consolidation run that made it, with the reason and the
counts behind it.

Two counters per note:

- **Reads:** how many briefs and search results carried it. Kept beside the journal, never in it:
  `<store>/memory/usage/<journal>.json` (and the same under the user-memory home), one line per
  note with its count and when it was last read. No text. The file is replaced whole on each
  write and keeps only notes memory still holds, so it never grows past one line per note, and a
  forgotten note's count goes with it. A missing file is no reads yet. A file that is there but
  cannot be read (damaged, the wrong shape) is unknown, never zero: a brief or a search ranks
  without counts and goes on, and promotion moves nothing that run and says why. Deleting the
  file starts the counts again from zero.
- **Confirmations:** how often later work confirmed it. Counted from the journal, which already
  records each confirmation and each consolidation that confirmed a note.

The rules, in order:

1. **The core keeps its budget.** For each session a reader can be in (each repository, and
   none), the pinned notes it would be given must fit. While they do not, the least-read one goes
   back to L1 (fewest reads, then fewest confirmations, then least recently read). So after a
   consolidation the core is within its budget, whoever pinned what.
2. **Unread guesses fade.** An inferred note that nothing has confirmed, and that no brief or
   search has carried for `fadeDays` (90 by default), is marked stale and leaves the brief. A
   person's confirmation brings it back.
3. **The core by policy only for named kinds.** A note read at least `pinReads` times (5) and
   confirmed at least `pinConfirmations` times (2) is pinned by the policy only when its kind is in
   `pinKinds` (none by default), a person stated or confirmed it, and it fits every core that
   would hold it. An inferred note is never pinned by the policy, and neither is a note about a
   person. Any other note that qualifies is a suggestion, for a person to pin. Pinning never
   unpins another note.

**Suggestions.** The digest (`orrery memory digest`, and Attention's Memory section in the app)
lists the notes suggested for the pinned core, each with why and its counts, worked out when the
digest is read with the live rules: the same two passes, planned and not applied. Only a person
is offered any, since only a person pins. Answer one with **Pin** (`orrery memory pin <id>`) or
**Not now** (`orrery memory decline-pin <id>`). A declined note is neither suggested nor pinned by
the policy again until later work confirms it once more. The decline is kept beside the journal
with the read counters (when, and the note's confirmations then), never in the journal, so no
entry changes; forgetting the note drops it. When the counters cannot be read the digest says
so, in one fixed sentence that names no file, instead of suggesting anything. An older daemon that rewrites the counters file drops the
declines it does not know, and the suggestions come back.

Each move stays within its note's audience. The rules run twice: first over the shared notes
alone, with only shared counts, so a person's private notes never decide a change to a shared
note or what its reason says; then over one person's own notes, with the shared ones held fixed
(they count against the budget, but only the person's own notes move).

The counters also rank notes in a brief: among notes of equal place, kind and trust, the more
confirmed come first, then the more read. A search breaks its ties the same way.

The rules apply the narrower of the configuration a consolidation run was admitted under and the
live one: the kinds both name, the higher thresholds and the longer fade. The thresholds are
starting values from the design, to be tuned against the benchmark.

## In the app

**Memory** (`❡`) is in the app's rail while the daemon it is connected to has project memory
on. **Notes** lists every note you may see, waiting ones first, then pinned, active, stale and
superseded, with a filter on their text and status. Opening one shows what it says and why, whose
it is, where it applies, its trust, level and status, what it was learned from and the notes it
replaced or was replaced by. From there you can:

| In the app | Command |
| --- | --- |
| **Remember something** | `orrery memory add` |
| **Edit**, which writes a new note in the old one's place | `orrery memory supersede` |
| **Pin**, **Unpin** | `orrery memory pin`, `orrery memory unpin` |
| **Forget**, which asks you to confirm first | `orrery memory forget` |
| **Accept**, **Edit**, **Reject** on a waiting note | `orrery memory accept`, `orrery memory reject` |
| **Digest**, with **Undo**, **Pin** and **Not now** | `orrery memory digest`, `undo`, `pin`, `decline-pin` |

Editing a pinned note leaves the new one unpinned. Each note shows the moves it has made. The
design is in [design/110-memory.md](design/110-memory.md).

## Configuration

These are also in the app, under **Project memory** in Settings.

```yaml
memory:
  repo: https://github.com/acme/widgets   # the repository repo entries here belong to
  privateEntries: false                   # whether private entries reach agent sessions
  briefTokens: 1500                       # a step's brief, pinned core included
  learningPaused: false                   # stop learning: no consolidation, so no admission
  admission: ask                          # ask (a person accepts every learned note) or auto
  promotion:
    pinKinds: []                          # kinds the policy may pin by itself (never person)
    pinConfirmations: 2                   # confirmations before a note may be pinned
    pinReads: 5                           # briefs or searches that carried it, before that
    fadeDays: 90                          # an unconfirmed, unread inferred note fades after
  search: false                           # whether steps may call memory_search mid-turn
  marks: false                            # whether steps may leave marks and propose notes
  consolidate:
    enabled: false                        # consolidate each request after it ends
    workflow: memory-consolidate          # the workflow that does it
    agent: claude                         # optional: the agent for its reviewer role
    model: sonnet                         # optional: that agent's model
    evidenceChars: 24000                  # evidence-size limit (100,000 at most); not a spend cap
    maxBudgetUsd: 0.25                    # optional: spend cap per request, all attempts (Claude SDK route)
```

## Protocol

Protocol 2.15 adds `memory.list`, `memory.get`, `memory.add`, `memory.supersede`,
`memory.pin`, `memory.unpin`, `memory.forget` and the `memory.changed` notification
(`packages/protocol/src/memory.ts`). A daemon lists them in `hello.methods` only with the flag
on, and a `--read-only` daemon lists the two reads only.

Protocol 2.17 adds `memory.digest` (a read) and `memory.accept`, `memory.reject` and
`memory.undo` (writes, a person only), listed and refused the same way.

Protocol 2.20 adds `suggestions` and `suggestionsUnknown` to the digest (optional fields an
older client strips) and `memory.declinePin` (a write, a person only), listed and refused the
same way. The app offers Pin and Not now only to a daemon that lists `memory.pin` and
`memory.declinePin`.

Protocol 2.190 adds `memory.history` (a read): the moves one note has made, oldest first, read
from the journal: written, held by a gate, admitted, confirmed, marked stale, moved on the ladder,
replaced. Each has when, who and any reason given. It answers for exactly the notes `memory.get`
answers for, and at most the newest 200, with a count of the older ones left out. A forgotten note
has no history to read. `orrery memory history <id>` prints it.

`memory.changed` carries only `subscriptionId` and a time. A subscriber hears of a change only
when it touched an entry they can see: a shared entry, or one of their own person's. A change to
another person's own entry (an add, a pin, a replacement, a forget or its purge) is not sent to
them at all, so they do not learn that it happened or when. The daemon decides this from the
entries' owners, which never go on the wire.

### Older clients and daemons

Within protocol 2, both directions keep working (docs/UPDATING.md, "Protocol compatibility
window"):

- An older client (a desktop or CLI from before 2.15) talking to a daemon with project memory on
  never calls the memory methods. A store-wide subscription it opens is still sent
  `memory.changed`; such a client does not know the method and drops it, and its run
  notifications carry on. Checked with the shipped 0.8.2 desktop client against a 2.76 daemon.
- A newer client talking to a daemon from before 2.15, or one with the flag off, finds no
  `memory.*` in `hello.methods`. `orrery memory` then says the daemon keeps no project memory and
  sends nothing after `hello`; the app shows no memory section and never asks for a digest.
- A daemon from before #1941 cannot read a journal that holds a `memory.held` record (a
  `memory.admitting` hook's hold, experimental flag `hooks`; docs/hooks.md): it refuses that
  workspace's memory and writes nothing to it, rather than admit a note a hook held for you.
  Upgrading again restores it as it was.

`packages/cli/test/memory-serve-e2e-1397.test.ts` runs the whole path through a real
`orrery serve`: an entry stated with `orrery memory add` reaches the next session's prompt in
scope (a grandchild run included), a bounded client's run gets shared entries only, and after
`orrery memory forget` the entry is gone from the next prompt.
