# ADR 0012 — Project memory: scoped entries on a journal, read through one filter

**Status:** accepted (experimental behind the `project-memory` flag, #1387; incubating until #1814)

## Context
Orrery keeps what happened (the run event log, ADR 0001), what is being done and why (the plan,
ADR 0006/0007), hand‑off artifacts (ADR 0002) and procedure (workflows, rules). It has no place
for what was learned across unrelated requests: a preference, a convention, a lesson, how a
person likes to work. Coding agents keep their own memory, outside Orrery, per agent and per
machine. Orrery's orchestrator is a deterministic engine, so "the coordinator remembers" means a
store the engine owns and a brief it composes when it opens an agent session.

Memory also carries risk the plan does not: a user's preferences must not reach another user's
runs, and what was learned in one repository must not leak into another.

## Decision
- **Entries** (`model/memory.ts`) are typed: `kind` (preference, convention, lesson, person,
  rationale, context), `text`, `why`, `sources`, `trust` (stated, confirmed, inferred), `level`,
  `status` (proposed, active, stale, superseded), `validFrom` / `lastConfirmed`, `supersedes`,
  `visibility` (private, shareable) and links to copies. **No source, no entry**: the schema
  refuses an entry without one. An optional `topic` names what an entry is about, so entries on
  one topic can be ranked and their conflicts shown.
- **A journal is the source of truth** (`model/memory-events.ts`). Every change is an event:
  added, activated, confirmed, marked stale, superseded, level moved (with a reason; a pin is a
  move to L3), forgotten. `reduceMemory` folds a journal into the current entries, copy‑on‑write,
  so replaying any valid journal gives the same entries however it is batched. An entry's text
  never changes; a correction supersedes it. Forgetting leaves a tombstone with the id, time and
  actor only. The store's purge (#1394) then removes the text from the stored log: each event
  carrying the forgotten entry's content becomes a `memory.redacted` event at the same `seq`,
  holding only what replaying the journal checks (ids, owner, visibility, level, status), and
  the purged journal replays to the same entries.
- **Promotion ladder.** L0 the record and marks (searched, never loaded), L1 notes, L2 topic
  pages, L3 pinned core under a hard budget, L4 out of memory into a rule, workflow step or
  `AGENTS.md` through a reviewed pull request. Entries hold L1 to L3. Level is separate from
  trust; a move to L3 needs a person or a named policy, and the reducer refuses it otherwise.
- **Scope has two axes**, checked when memory is read, never trusted from where it is stored:
  - **Owner**: `shared`, or one `user` (a principal). User memory is the daemon owner's only for
    now; the owner is stored on every entry from the first version, so per‑person memory is
    additive later.
    A user's entries placed everywhere live outside every workspace store, in that OS account's
    **user‑memory home** (`orrery-user-memory` in its state directory: `$XDG_STATE_HOME` or
    `~/.local/state`, `~/Library/Application Support`, `%LOCALAPPDATA%`). The home has its own
    identity and owner‑only permissions, laid out like a store's workspace identity, is bound to
    the principal it was first opened for, and keeps only that principal's entries placed
    everywhere; every other entry lives in its workspace's store. Owner, identity and journal are
    created in one locked initialization; a home with any of them lost or damaged is refused,
    never rebound, and repaired only explicitly and offline. On Windows the profile's inherited
    ACLs are not enough (they admit Administrators), so the home opens only through the packaged
    first‑run boundary: it creates the home's folders with a protected DACL naming only the user
    and SYSTEM, which every file inside inherits, and every open checks the home, its marker and
    identity through it (owner is the user, no other ACE, no other account can change the
    ancestry). Without the boundary a Windows home is refused, and nothing ever repairs an ACL.
    `windows-user-memory-home.yml` verifies this natively as two standard users: what Windows
    assigns, that a folder with the profile's ACL or an extra ACE is refused, and that the second
    user can read none of the first's home. An elevated administrator, who can take ownership, is
    out of scope, as for the store. Ordinary store backups do not include the
    home; it has its own account‑scoped backup and restore, one owner‑only file holding owner,
    identity and journal together, restored only into an empty place and never merged, and only
    when every entry in it is one the home keeps. A backup is not authenticated: restore only one
    you trust, kept where only its owner can read it. A restore returns to the time of the
    backup, so one taken before a forget brings that entry back; a purge of the journal does not
    reach a backup made before it.
  - **Place**: `everywhere`, a `project` (an Orrery workspace, by its workspace identity) or a
    `repo` (the remote the workspace's checkout fetches from).
    Two remotes are one repo only where a rule establishes it. A host with a documented
    repository identity merges the spellings it documents: on github.com a repo is
    `owner/name`, case‑insensitive, the same over HTTPS and SSH (URL, or SCP‑style with a relative
    path) with or without `.git`, so all give `github.com/owner/name`. Every other host keeps
    transport and path as written (`https://host:8443/Team/App.git`, `scp:host:/srv/app`,
    `scp:host:~alice/app`), merging only what URL syntax makes equal: credentials are dropped,
    the host is lower case, a scheme's default port is dropped. A remote that is ambiguous or
    malformed (a local path, `file://`, an unknown scheme, a query or fragment, an empty, `.` or
    `..` segment, an encoded separator, broken percent‑encoding) names no repo, and so does a
    path relative to the login's home off a documented host (`git@host:team/app`,
    `ssh://host/~/app`): the login is not kept, so one such path is a different repository for
    each account. A missing remote names none either: such a session is in no
    repo, and repo entries never reach it.
  - `memoryInScope` admits an entry when its owner is shared or the person the run works for,
    and its place contains the session's place. A run that works for nobody reads shared entries
    only. `selectMemory` applies it, keeps active entries, and ranks one topic within one owner
    narrowest first (repo, then project, then everywhere). A personal entry never overrides a
    shared one: both are kept, shared first, and the pair is returned as a labelled conflict.
- **Copy and link, never move.** Changing an entry's scope adds a linked copy. A copy is never
  less private than its original, a user's entry is never copied to another user, and a copy
  that makes a user's entry shared carries that user's OK.
- **Learn narrow, widen by policy.** New inferred entries take the narrowest scope on both axes.
- **One writer, which decides whose run this is** (#1395). The engine's memory service is the
  only writer, as the plan service is of the plan. A run works for the person its root run's
  verified actor maps to: the actor sealed in the root's execution record (principal and the
  credential that authenticated it), found by following `parentRunId`, never the public log,
  vars, params or any field a caller writes. The mapping from actors to people is configuration
  and is decided from that exact credential: under daemon‑owner‑only user memory, an actor whose
  credential is current, belongs to its principal and is an owner credential (unrestricted, with
  the grants only the owner preset gives) is the daemon owner, and so is the loopback
  compatibility principal in loopback mode; every other actor is nobody, including a bounded
  credential on a principal that also holds an owner credential. A run whose root credential is
  revoked or rotated (the local bootstrap credential is, at every daemon start) reads shared
  entries only from then on. A run that works for nobody (a bounded client's, one the CLI started
  in process, a run delegated from another daemon) reads shared entries only. Orrery has no trigger
  that starts runs by itself yet; such a run would be a root with no actor, and read shared
  entries only. A person's explicit entry is active at once with trust `stated`; any other actor
  may only propose a shared entry. A repo entry is placed only in the repository the workspace's
  configuration names (`memory.repo`), never a caller's string or the checkout's remote. Stored
  metadata the journal does not scan (topic, place, owner, actor) is refused when it holds one of
  the write's secrets, and a pin's reason is redacted like text. Forget is a tombstone then a
  purge; a forget whose purge failed is finished by asking again, without a second tombstone.
  Reading and writing memory over the daemon need `memory.read` and `memory.write`,
  workspace‑wide grants that a credential gets with the owner preset only while the flag is on.
  A credential record keeps them apart from its `permissions`, in `memoryPermissions`, as it keeps
  plan grants: a release from before them drops that key, reads the rest of the file, and grants
  no memory access.
- **The brief: what a step is told** (#1396). Each agent step gets one brief, composed from what
  the scope filter let through for that step's run and nothing else: the pinned core (L3) first,
  most recently confirmed first, within 500 tokens, then active notes ranked by how closely their
  place matches the session (repo, project, everywhere), then kind, trust and recency, within the
  step's budget (`memory.briefTokens`, 1,500 by default). The budget is checked on the rendered
  text, footer included; a token is estimated as four characters, an estimate rather than a bound
  for every tokenizer. A core over its budget keeps what fits and says how many pinned notes it
  left out. Each line shows kind, trust, age and source. Private entries are left out unless the
  workspace sets `memory.privateEntries`: Orrery does not know whether a repository is public. A
  step's scope is never wider than both the settings its run was admitted under and the live
  ones: a repo only when both name the same one, private entries only when both allow them, the
  smaller budget. The brief never passes through the template engine: a template that places
  `{{ memory }}` places a one-off mark that the brief replaces once, and one that does not gets
  the brief after its task; routing conditions never see it. A prompt rendered with a brief is
  withheld from the public preview whole, and a turn records the entries given (id and revision)
  and the brief's hash only when its prompt held the brief (not a follow-up), never the text, so
  a forgotten entry leaves no text in a past run. A retried or resumed step composes a fresh
  brief. A delegated worker (`orrery-daemon`) is told nothing (#1410). The judge's request never
  carries the brief.
- **Search: what a step can ask** (#1398). Orrery's own `memory_search` tool, served as a local
  MCP server through the relay a hooked session's servers use, or in Orrery's process on the Claude
  Agent SDK and Codex app-server routes (#1815), with the same server and the same decision on each.
  It is a separate disclosure path from the brief (it can find notes the brief
  left out for budget, and be called repeatedly), so it is off until the owner sets
  `memory.search`, admitted and live like the other settings. It searches what the step's brief
  could draw on, nothing wider, with lexical ranking, a result limit, a size cap and a deadline.
  The opt-in allows it by default; an explicit deny rule for `orrery-memory: memory_search` still
  refuses it, and no other local tool shares the exception. A call needs the live turn and is
  recorded on the step; a failure or timeout answers a tool error and never ends the turn. Event-log
  search waits for per-event read checks, payload redaction, an index and a benchmark result
  (`docs/PROJECT-MEMORY.md`).
- **Marks and proposals: what a step can leave** (#1401). Behind a separate opt-in
  (`memory.marks`), the same server offers `memory_mark`, a bounded one-line mark recorded as an
  `agent.memory.marked` event on the step (L0: never an entry, never in a brief or a search; for
  consolidation), and `memory_propose`, a note that always lands as a private, inferred proposal
  owned by the person the run works for (a run working for nobody cannot propose), so it never
  reaches a broader audience before a person accepts it. Both are bounded per turn, redacted,
  refused by an explicit deny, and fenced at the write: they land only while the call, its turn
  and the opt-in hold, and an agent is never told a write failed that landed.
- **Consolidation's answers are checked, not trusted** (#1402). The consolidator reads tool
  output and repository text, so it can be steered. Every candidate it answers must cite events
  of the request that it was shown, of the kinds it claims, with quotes that appear verbatim in
  those events' own words (a person's typed text only, with verified provenance, never a
  workflow's option, an unattended default or an agent's transcript), or it is dropped and logged.
  A repeat of a note the person has confirms it or adds nothing. Survivors are proposals private
  to the request's person; a proposed replacement names the note it would replace and changes
  nothing until admitted. The whole write is one journal event under a request-and-evidence key
  the journal takes once: all or nothing, and a replay changes nothing.
- **Admission** (#1403). The owner chooses how a learned note becomes active
  (`memory.admission`), from pluggable methods: `ask` (the default) leaves every note for a person;
  `auto` is a deterministic policy, not a model, that admits only an inferred L1 note, one person's
  own, private, at the narrowest place it was learned, changing no other note, not about a person,
  that its owner typed as worded in two distinct verified actions (nothing stripped: a question, a
  negation or a quotation never matches). A judge-based method can be added beside them. `auto`
  applies only while the admitted and live configurations both choose it. Every admission names
  its policy; a digest lists what was admitted, with undo, and the proposals waiting for a person
  to accept (trust `confirmed`) or reject. Learning can be paused without forgetting anything.
- **Promotion by rules, with two counters** (#1404). How often a note was read (put into a brief
  or a search result) is kept beside the journal, one bounded file per journal holding ids and
  counts only, so reads never append events or rewrite entries; how often later work confirmed it
  is counted from the journal. After each consolidation a deterministic policy (`promotion-v1`)
  moves notes and journals each move with its reason and counts: the least-read pinned note drops
  to L1 while any session's core is over its budget; an inferred note never confirmed and unread
  for a period (90 days) is marked stale; and a note read and confirmed often enough is pinned
  only when the owner named its kind, a person stated or confirmed it and it fits, else it is
  suggested to a person. Shared notes are planned in their own pass, on shared counts only, and a
  person's own notes in a second pass with the shared ones held fixed, so private state never
  decides a shared change. A counter file that cannot be read is unknown, not zero: promotion
  moves nothing on it. A suggestion is answered in the digest: pinned, or declined, which is
  kept beside the journal with the counters and holds until later work confirms the note again.
  The counters also rank notes in a brief. The thresholds are
  configuration, to be tuned against the benchmark.
- **Orrery is the source of truth in Orrery sessions.** Agent auto memory is turned off where the
  driver allows; repository instruction files are still read.
- **The judge does not read memory.** The plain‑language rule judge sees the written rule and
  the call only.
- **Experimental until a benchmark says otherwise.** Everything ships dark behind
  `project-memory`. A benchmark built first (#1388–#1392) compares no memory, agent memory,
  Orrery memory and both; the flag becomes `stable` only when its written gate (#1391) passes.

## Consequences
+ The two‑axis guarantee is one pure function, tested over every combination of owner, place,
  person and session; the brief composer (#1396) reads through it and nothing else.
+ Every entry has a source and every change a journal event, so "why does the agent think
  this?" has an answer.
+ Per‑person memory, replicas and scope moves need no format change: owner and links are there
  from the first entry.
− A third persistence shape beside run events and plan documents: memory's read model is
  derived from its journal.
− Forgetting needs a purge the append‑only JSONL log did not have: the log is rewritten whole,
  by rename, for each purge (#1394).
− A repo identity errs towards two identities, never one: off a documented host, HTTPS and SSH
  remotes of one repository, `app` and `app.git`, or an SSH host alias and its host name are
  separate repos until a rule for that host is added, and a checkout without a usable remote
  has no repo.
