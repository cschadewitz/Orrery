# ADR 0018 — Trackers: people own the issue, and Orrery keeps one link to it

**Status:** accepted, being built behind the incubating flag `planning-trackers` (#348)

## Context
Work is often planned in an issue tracker. Orrery should be able to take that plan in, and later
write some of its own progress back, without overwriting what people wrote and without making the
same issue twice. Trackers differ in what they hold and how they can be read, and their numbers,
names and addresses change. GitHub comes first (#349, #350); others follow one at a time
(#351 to #354).

## Decision
- **One contract, one adapter per provider.** `packages/core/src/model/trackers.ts` is the contract,
  at version 1. An adapter covers one source, keeps no state that matters, and states what it can do
  in `capabilities`. It is accepted when it passes the shared suite
  (`@orrery/testing/tracker-conformance`), so each provider can ship on its own.
- **Identity is the provider's own id, with where it lives.** That is provider, installation,
  namespace (a repository, project or workspace, by id) and native id. Numbers, names and URLs are
  for display. Two providers or two installations cannot collide.
- **One item, one mapping, one slug.** The slug is chosen when the item is first seen and never
  changes, because branches and artifacts are named after it.
- **Nothing is dropped quietly.** A field an adapter could not read is listed as `unread`, and an
  earlier value is kept. A value with no counterpart in Orrery, or a link to an item that is not
  imported, is a note on the plan item. Such a dependency becomes an `external:` one.
- **A checkpoint may repeat, and an adapter never knowingly skips.** An adapter whose provider does
  not promise enough to rule a skip out says so (`incremental: best-effort`), and then a full scan
  now and then is required, not optional. GitHub is one. A checkpoint is stored after its page was
  dealt with. Folding the same item twice, or an older state after a newer one, changes nothing.
- **An unclear order is not guessed.** Two different states of an item with one update time are
  marked `unsettled`, and a `lookup` made after both decides. An import is not finished before that.
- **Absence is not deletion.** A full scan that does not come across an item leads to a `lookup`,
  which answers `present`, `moved`, `gone` or `not-visible`. The plan item is kept in every case, and
  a person decides.
- **Links and position are saved together.** One file for each source holds both, so an import that
  stops goes on from its last save. A rate limit is waited for up to a minute, three tries in all.
  After that the import stops and says so.
- **A sync makes its own full scan** when the adapter is `best-effort` and the last one is a week old.
- **A schedule is a command left running.** `orrery trackers watch` syncs every source that is on, each
  15 minutes. It runs in the owner's own process, so the daemon is given no token and does not read
  GitHub. One that fails is reported and tried again at the next turn. After a rate limit, no source
  with the same token is read before the time GitHub names. That is kept in the process only, so a
  restart or a second watch does not know it. Other tokens go on, though GitHub may count them
  against the same account. A damaged tracker file stops every sync until it is repaired. It can move into the daemon later.
- **A person turns a source on, after a preview.** `orrery trackers preview` does a full read and
  shows every addition and change, and keeps none of it. Only a source that was previewed can be
  turned on, and only one that is on can be synced. The preview is there to decide on the source. It
  does not approve exactly what it showed: a sync reads again and takes later edits.
- **A person picks what enters a plan.** `orrery trackers pick` adds the issues it is given and no
  others. The plan item has the text of the last sync, and a later sync does not change it, because
  anyone may edit a public issue and the text is handed to an agent. An open issue it waits for that
  was not picked is an external dependency, which binds when that one is picked, also if it was not imported yet at
  the time. One in another repository never binds: a person marks it done. An issue's
  Request and work item have ids made from the issue's key, so picking it twice adds it once.
- **A picked issue is never seen without what it waits for.** That is stored before the work item is,
  and a schedule reads the items before the dependencies. A pick that stops before the work item is
  written has added nothing, and the next one starts over. Once it is written, later syncs do not
  change what it waits for.
- **Only the issue itself ends a wait for it.** The external dependency is named by the tracker's own
  identity for the issue, in a form no slug can have, so other work with a like name does not count.
- **A parent is held until its sub-issues are linked.** It has one wait for each sub-issue that was in
  the plan when it was picked, which names that one. A pick that stopped is completed from these, not
  from a later sync.
- **A slug the plan uses already is refused, within one process.** Two picks exclude each other, but a
  plan has no lock across processes. A daemon that registers work of the same slug in the moment
  between the check and the write is not noticed, and the plan then has two items of that name (#2748).
- **The token is pinned for this one use.** It is a configured secret with the purpose
  `tracker-source`, read in the owner's own process and sent only to the tracker's API.
- **A lost answer is looked into, not retried.** A write is a stored intent first, in the effect
  outbox's shape. An intent without an outcome is reconciled: a create is searched for by the
  correlation it was made with, an update is read back. What cannot be told is held for a person.
- **A write names the revision it was decided on.** If the item is at another, nothing is written.

### Who owns each field

| Field | GitHub source | Owner in version 1 | If it cannot be mapped |
| --- | --- | --- | --- |
| Title, body | the issue's | people | — |
| State | open or closed, with GitHub's reason | people | An unknown reason counts as not done, with a note |
| Labels | the issue's | people | — |
| Dependencies | "blocked by" links | people | External dependency, with a note |
| Parent | the parent issue | people | No parent, with a note |
| Assignee | the issue's | people | — |
| Priority | a `priority:<level>` label | people | Normal, with a note |
| Release grouping | `ship-group:<name>` labels | people | A milestone is a note, never a group or a date |

People own every field, so version 1 only reads. An owner can also be `orrery` (Orrery's value is
written, and an edit it replaces is shown) or `reconciled` (one side's change is taken, and a person
decides when both changed). Giving Orrery a field is a choice for one source, made in #350. A new
item Orrery creates starts with Orrery's values and is then under the same matrix.

## Consequences
- Reading GitHub by last update finds edits cheaply. GitHub does not document whether a changed
  link moves an issue's update time, and a deleted or transferred issue leaves the list silently, so
  a full scan is needed now and then.
- When more issues share one second than fit a page, that second is read forward and then backward,
  because an issue that leaves it moves the others up. This costs the pages of that second twice. It
  relies on GitHub ordering issues of one second the same way each time, which is not documented.
  Without that, an issue there could be missed until it is edited or the next full scan, even with
  the backward read. So reading GitHub needs a periodic full scan to be complete.
- GitHub documents `since` as "updated after" a time, so the reader asks from a second earlier than
  its checkpoint and does not depend on whether the exact second is included.
- GitHub reports no revision for an issue, and its update time is a whole second. The revision is a
  hash of what was read. A GitHub update can only be guarded by reading just before writing, which
  leaves a short gap. The contract calls this `reread`.
- An issue with "blocked by" links costs one more request, and so does a parent not read yet.
- A dependency in another repository is shown by its address only, because GitHub names that
  repository and does not give its id.
- A sync only keeps links. Putting an imported item in a plan is a separate step, because work in a
  plan can be handed to an agent, which costs money.
- What happens to a picked issue on GitHub later, a close included, does not reach the plan. A person
  who wants that changes the plan. Taking in every issue, on hold, could be added beside picking.
- Syncs stop when `orrery trackers watch` does. Nothing is lost: the next one goes on from the saved
  position.
- Not decided here: which fields Orrery may write (#350).

## Alternatives considered
- **Two-way sync of every field.** It needs a rule for every conflict and makes a mistake visible to
  everyone in the tracker. Most of the value is in reading.
- **Identity by URL or number.** Simpler to read, but a rename or a transfer would break the link or
  import the issue again.
- **GitHub Projects as the source.** Richer fields, but not every repository uses it, and it needs
  GraphQL and wider access. Issues are enough to plan from.
