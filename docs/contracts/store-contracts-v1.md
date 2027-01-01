# Store contracts v1 (#338)

Implementation baseline: main `4fb74e47`. The types and gates live in
`packages/store/src/store-contracts.ts`; the reusable conformance suite is
`packages/store/test/conformance/` and runs against the memory, file and SQLite
(#339) backends. A backend is accepted when it passes the same suite with the
capability matrix it declares.

This contract changes **nothing on disk**. Every file the store writes keeps its
name, layout and content; the store format epoch (`store-format.ts`, #566) is not
touched. A later format change goes through store format carryover
(`orrery store carry-forward`, and automatic carryover after a desktop update since #897; see
[Store format carryover](../UPDATING.md#store-format-carryover)).

## Versioning

There are two independent version numbers, and neither implies the other:

| What | Where | Changes when |
|---|---|---|
| **Contract version**, one per seam | `STORE_CONTRACT_VERSIONS` | A documented guarantee below is weakened or changed. Adding an optional capability does not bump it. |
| **Store format epoch** | `store-format.json`, `STORE_FORMAT_EPOCH` | The bytes on disk change shape. Governed by #566 and #897. |

All eleven seams are at contract version **1**. The hook journal (#1937) was added at
version 1: a new seam, which changes no guarantee of the others. A backend's
`StoreCapabilityMatrix` states the contract versions it meets and every optional
capability as `true` or `false`; `Stores.capabilities` carries it.

## Authoritative and derived data

| Seam | Authoritative | Derived (rebuildable, never the source of truth) |
|---|---|---|
| Event | The run's append-only log (`runs/<runId>.jsonl`, private payloads in the execution store). | Run state, step state, work-item status, summaries and every read model: projections of the log. The tail cache (`lastSeq`, size, inode) in `JsonlLogDir`. |
| Artifact | The index record (`artifacts/index.jsonl`) **and** the blob it names. A blob with no index record is not an artifact. | The in-memory index map. `size`/`mediaType` are the producer's claims, checked only by hash. |
| Document | The collection file (`<name>.json`). | The per-process cache (trusted only while `{ino,size,mtimeMs}` holds) and the document version, which is computed from content. |
| Claim | One file per claim (`claims/<id>.json`). | Nothing. |
| Lease | One file per lease (`leases/`). | `lapsed()` is computed from `renewedAt`, `ttlMs`, host and pid on every read. |
| Journal | The plan's append-only log (`plans/<planId>.jsonl`). | Plan read models. The plan/dependency/risk/decision collections are documents of their own, authoritative for current state. |
| Workflow version | The first snapshot written for `(id, version)`. | `versions()` is a directory listing. |
| Memory journal | Each journal's append-only log (`memory/<journalId>.jsonl`, on every durable backend). | The current entries (`state()`): the journal folded by `reduceMemory`. |
| Intake journal | Each source's append-only log (`intake/github-<repositoryId>.jsonl`, on every durable backend), checkpoints included. | An event's current observation (`history().at(-1)`), counts, lanes and every read model built from observations. |
| Hook journal | Each journal's append-only log (`hook-journal/<journalId>.jsonl`, on every durable backend). | Each delivery's state (`deliveries()`): the journal folded. |
| Mailbox journal | Each scope's append-only log (`peers/<scopeId>.jsonl`, on every durable backend). | Participants, messages, deliveries and held idempotency keys (`state()`): the journal folded by `applyPeerEvent`. Presence and queue figures are computed on read. |

## The eleven seams

Each seam lists identity, ordering, durability, retention and errors. "Durable"
means the file backend has synced the bytes before the call resolves; the memory
backend makes no durability promise (`durable: false`).

### 1. Event (`EventStore`)

- **Identity:** `(runId, seq)`; `id` is a unique `evt_` id assigned by the store; `at` is the store's clock.
- **Ordering:** `seq` is per run, gap-free, starting at 0, decided under the run's lock so concurrent appenders across processes never share or skip one (#97). `read`, `readTypes` and `readRange` are oldest first. `readRange` applies `types` and `match` *before* `limit`, and `after`/`before` are exclusive cursors, so walking pages reconstructs the log exactly.
- **Durability:** an append resolves after the line is durable; subscribers are notified only after that, so a subscriber can always read what it was told about.
- **Retention:** the log is never truncated or compacted by the store. A torn last line from a crash is skipped on read and truncated by the next append under the lock.
- **Errors:** an unknown run reads as empty (`[]`, `lastSeq` `undefined`). A failed append is `STORE_WRITE`; lock starvation is `STORE_LOCK_TIMEOUT`. Observation and admission boundaries fail closed with `RUN_STATE`.
- **Optional:** `appendDurableUnique` (`event.durableUnique`) and `readObservation` (`event.observation`). Production journal services refuse a store without them.

### 2. Artifact (`ArtifactStore`)

- **Identity:** artifact `id` for the record; the blob is content-addressed by `contentHash` (SHA-256 of the bytes). Identical bodies share one blob.
- **Ordering:** none promised for `list`. A re-put of the same `id` replaces the record (last write wins), so a retried put is idempotent.
- **Durability:** the blob is written, synced and linked into place (never replaced) *before* the index record is appended.
- **Retention:** blobs and records are kept; nothing deletes them.
- **Errors:** `ARTIFACT_MISSING` for an unknown id or a missing blob; `ARTIFACT_INVALID` when a body does not match its hash, on put (`artifact.verifiedContent`, file backend only: the memory backend accepts whatever hash it is given, which test fixtures rely on) and on read by the file backend.
- **Blob and metadata are not one transaction.** If the blob write succeeds and the index append fails, the put rejects, the blob is invisible to every reader, and a retried put adopts it. `FileArtifactStore.unreferencedBlobs()` (`artifact.orphanInventory`, also on `SqliteArtifactStore`) lists such blobs. It is a projection of the index *as it is now*, not permission to reclaim: it reports and never deletes, because a concurrent put may sit between its blob and its record, so a reclaimer must re-check under its own fence (or after a grace period) before deleting anything it lists.

### 3. Document (`DocumentStore<T>`)

- **Identity:** `doc.id` within one collection.
- **Ordering:** `list` has no promised order. `query` (and the `queryDocuments` adapter) returns ascending **code-unit** id order, which is the same on every host and locale; `after` is an exclusive id cursor and `next` is present only when more remain.
- **Durability:** a write resolves after the whole collection has been synced and renamed into place under the collection lock. Concurrent writers in several processes never lose an update (#196, #197); writes from one process are coalesced, and each call still resolves only once its own change is on disk.
- **Atomicity (`document.batchAtomic`):** `putMany` is all-or-nothing to every reader, within one collection. Atomicity *across* collections is `metadata.unitOfWork`: `false` for memory and file, where `runUnitOfWork` refuses with `NOT_SUPPORTED` rather than running the work non-atomically, and `true` for SQLite (see below).
- **Versions and compare-and-swap (`document.versioned`):** `getVersioned` returns an opaque version (an ETag). `putIfVersion(doc, expected)` and `deleteIfVersion(id, expected)` write only while the stored version is `expected` (`null` means "absent"); the check runs inside the collection lock against the freshly read file, so of two **state-changing** writers holding one version exactly one wins, across processes. A lost race is an outcome, `{ ok: false, current }`, not an error, and `current` is what to rebase on. A replayed state-changing request loses to its own earlier write, which the caller can recognise by the returned version.
  - **No-op writes.** The one-winner guarantee is for writes that change the document. Because the shipped backends' version is a content hash, a conditional write whose document equals the stored one (or a conditional delete-then-recreate of identical content) leaves the version unchanged, so a second writer holding that version can also succeed. That is safe for lost-update protection (nothing a writer read has changed), but a caller that needs to *count* writers, rather than protect content, must not rely on CAS of identical content; a backend with a revision counter (#339) may be stricter and still conform.
  - **Outcome of a failed write.** On the file backend the rename is the commit point. A failure before it rejects with the underlying error and nothing was committed, so a retry is safe. A failure of the rename itself rejects with `STORE_WRITE` and `details.outcome: "uncertain"`: the write may have landed, so re-read (`getVersioned`) before retrying. A failure after the rename (refreshing the cache fingerprint, releasing the lock) does not reject, because the write is committed and its results stand; a lock that could not be released shows up on the next write as `STORE_LOCK_TIMEOUT`.
  - **Snapshot ownership.** A collection owns its documents. `put`, `putMany` and `putIfVersion` store a copy of the caller's object (taken at the call, before the write lands), and `get`, `list`, `query`, `getVersioned` and a conflict's `current` each return a fresh copy. Mutating an input or a returned document therefore never changes the stored document or its version without a write.
  - **Commit boundary.** `getVersioned` reads committed state only (unlike `get`/`list`/`query`, which also show the calling process's own queued unconditional writes). A conditional write is decided against, and resolves with, exactly the state its own write commits: on the file backend it always ends its write batch, so a later queued mutation can never overwrite it inside the same write, and its caller resumes before any later write commits. A success's `version` and a conflict's `current` therefore always describe a committed state. If the write fails, every mutation it carried (conditional or not) rejects and none is retried or resurrected by a later write.
  - The shipped backends derive the version from content (SHA-256 of the canonical JSON as it parses back), so it changes exactly when the stored document changes and costs no on-disk field. Content versions do not detect A→B→A; a backend with a stored revision counter may, and callers must only compare versions for equality.
- **Typed queries (`document.query`):** `query({ where, limit, after })` matches top-level scalar fields by equality. Memory and file serve it by filtering the collection (`document.query: false` marks that it is not natively indexed); SQLite serves it in SQL (`document.query: true`), matching JSON types exactly (`true` is not `1`, `null` is a present null). `queryDocuments` gives every `DocumentStore`, versioned or not, the same answers.
- **Retention:** documents stay until deleted. **Errors:** a missing id is `undefined`; an invalid `limit` is a `RangeError`; asking a store without versioning for `asVersionedDocumentStore` is `NOT_SUPPORTED`. There is deliberately no adapter that emulates CAS over `get`/`put`.

### 4. Claim (`ClaimStore`)

- **Identity:** `workItemId`, held by `(runId, branch)`.
- **Ordering:** `list` has no promised order.
- **Atomicity:** `claim` is a compare-and-set (link into place): exactly one claimant wins, across processes, and every claimant is returned the incumbent. A retried claim by the same owner returns its own claim.
- **Fencing:** `release(workItemId, runId)` only removes a claim `runId` holds; `beforeRelease` runs under the same lock, so a successor cannot claim mid-release.
- **Retention:** claims are not released when the child run finishes; release is an explicit operator act.
- **Errors:** a lost claim is an outcome (compare owners), not an error. `CLAIM_NOT_FOUND` is raised by the engine's operator paths, not the store.

### 5. Lease (`LeaseStore`)

- **Identity:** `resource` (the engine uses `run:<runId>`), held by `holder` (one per attachment).
- **Atomicity:** `acquire` is a compare-and-set; exactly one holder wins (#101). The same holder re-acquiring refreshes in place and keeps `acquiredAt`.
- **Liveness:** a lease lapses when `renewedAt + ttlMs` has passed, or its holder was a process on this host that is gone. A lapsed lease may be taken over.
- **Fencing (#267):** `withOwnership(lease, write)` runs `write` under the same exclusion as takeover and release, and throws `RUN_LEASED` once the caller no longer holds that exact lease; `renew` returns `undefined`; `release` by a stale holder does nothing.
- **Retention:** a lease stays on file until released, force-released or taken over. Legacy and unreadable records fail closed.

### 6. Journal (`PlanJournal`)

- **Identity:** `(planId, seq)`; `id` is a unique `pev_` id.
- **Ordering, durability, retention:** as the event seam: per-plan gap-free `seq` decided on disk under the plan's lock, subscribers notified after the append, never truncated except a torn tail.
- **Errors:** an unknown plan reads as empty.

### 7. Workflow version (`WorkflowVersionStore`)

- **Identity:** `(id, version)`.
- **Atomicity:** write-once. The first definition written for a pair is the one every later reader sees; `put` returns `true` only for the write that won, across processes. A duplicate put returns `false` and changes nothing.
- **Ordering:** `versions(id)` is sorted (string order).
- **Retention:** snapshots are never removed; a run resumes on the definition it started with.
- **Errors:** a missing pair is `undefined`; an unreadable snapshot is `WORKFLOW_INVALID`.

### 8. Memory journal (`MemoryJournal`, experimental flag `project-memory`)

- **Identity:** `(journalId, seq)`; `id` is a unique `mev_` id. A journal id is a workspace
  identity or another opaque id with one portable spelling: lower‑case letters, digits, `_` and
  `-`, never a path or a Windows device name, so it names the same file on every volume.
  Other spellings are refused, not folded.
- **Isolation:** events handed to a caller are copies; changing one never changes the history.
- **Validity:** every append is checked against the entries it follows (`applyMemoryEvent`,
  ADR 0012) and written at exactly the `seq` the check saw; an append that loses its `seq` to
  another writer checks again. A change that does not apply is `MEMORY_INVALID` and writes
  nothing, so a stored journal always replays.
- **Ordering, durability, retention:** as the plan journal. The log is JSONL files on the file
  and the SQLite backend alike (`memory/`), so it adds no table, migration or format epoch.
- **Holds (#1941, experimental flag `hooks`):** a `memory.held` record holds a proposal for a
  person: the gate's id, whether it failed and its fixed code, never a reason. From it on the
  journal refuses any `memory.activated` of that note whose origin is not a person
  (`MEMORY_INVALID`), whoever writes it; it holds only a proposal, once, and ends when the note is
  admitted or forgotten. It carries no content, so a purge leaves it as it is. **Fence:** the record
  is a new event type in the same log, not a new field or a file beside it. A reader from before it
  fails to parse that line and refuses the whole journal, writing nothing (a complete line that
  does not parse is never skipped), so an older daemon can neither admit a held note nor drop the
  hold. A journal without one is exactly as before; no format epoch or marker changes.
- **Purge:** `purge(journalId, entryId)` removes a forgotten entry's content from the stored
  log, the one change that is not an append. Its add, and the reasons of its stale marks and
  level moves, become `memory.redacted` events with the same `id`, `seq`, `at` and `origin`;
  what is left is the ids, levels, owner and visibility that replaying the events after them
  checks. The purged journal replays to exactly the state it had, which the purge checks before
  it writes. On disk the log is rewritten under its lock to `<journalId>.jsonl.rewrite`, synced,
  and renamed over the log, so an interrupted purge leaves the old log or the new one, never a
  torn one; a leftover `.rewrite` file is never read and is replaced by the next purge. The new
  file has a new inode, so another process's tail cache is not trusted. A complete line that
  does not parse fails the purge instead of being dropped. Purging an entry that is not forgotten
  is `MEMORY_INVALID`; purging one with nothing left to remove returns `0` and writes nothing.
- **Where a purged entry can still exist.** A purge removes the text from the live journal only.
  Each other copy, and what is done about it:

  | Where | What is done |
  |---|---|
  | Store backups that copy the whole store: `format-backups/` (made by a format change) and the Windows backup slot archive | Not reached; they hold the `memory/` journal as it was. Delete a backup made before the purge to remove the text from it. |
  | `orrery store sqlite backup` files | They never hold the memory journal itself, which is JSONL outside the database. They do hold run and plan records, which can carry copies of memory text (below): treat a backup made before the purge as holding those copies. |
  | Backups of the user-memory home | Not reached, for the same reason. Store backups never include the home. |
  | Run event logs and artifacts of runs that were given the entry in a brief (#1396) | Not reached: they record what a run saw. Delete those runs to remove it. |
  | An agent's own transcripts or memory outside Orrery | Not reached. Orrery turns agent auto memory off where the driver allows (#1399). |
  | Scratch files `<journalId>.jsonl.rewrite` | One holds the output of the purge that wrote it, and an interrupted purge can leave one behind. The next purge of that journal replaces it; an old one may hold text the journal had then, so delete a leftover one after purging again. |
  | Disk blocks freed by the rename, file-system snapshots, OS or cloud file backups | Outside Orrery's control. |
  | Replicas (#1410) and export bundles (#1409) | Do not exist yet; each must carry purges when it is added. |

- **Redaction.** `append(journalId, input, { secrets })` takes the secret values in the shape run
  redaction does (`ExecutionSensitivity.secrets`: nested values and their keys, numbers and booleans)
  and redacts them from the event's text (an entry's text, why and source quotes, a reason) with
  the redaction run records get, `[REDACTED]` for each occurrence, before the event is checked
  or written. The caller (#1395) passes the resolved secrets of the run or session the memory
  came from. Ids, topics, refs, owners and places are trusted metadata and are not scanned: the
  caller must keep secrets out of them, and must enforce that before it enables writes.
- **Errors:** an unknown journal reads as empty.

### 9. Intake journal (`IntakeJournal`, experimental flag `feedback-triggers`)

What a feedback source observed at a provider (#450, #1852), on the durable inbox base below.
Types in `packages/store/src/intake-journal.ts`; conformance in
`packages/store/test/conformance/intake-journal-conformance.ts` on memory, file and SQLite.
Nothing writes it while the flag is off.

- **Identity:** one log per source repository (`github-<repositoryId>`). An observation is
  unique on `(repositoryId, bindingId, kind, nativeId, contentDigest)`. Its `eventId` is derived
  from that identity (`intakeEventId`), so it is the same on every backend and never reused. The
  binding is part of it because an observation's state and baseline membership are that
  binding's: two bindings of one repository in one store (two workspaces) each keep their own
  observations, tombstones and baseline, and share only the log, its checkpoint generations and
  the content-addressed payloads. `history(…, bindingId)` reads one binding's. The record is
  the feedback event envelope (`packages/core/src/model/feedback-triggers.ts`) less `eventId`,
  `observationSeq` and `observedAt`, which the journal assigns.
- **Append-unique:** the same identity again is a no-op that returns the stored observation
  (`fresh: false`), whatever else changed (`headSha` is evidence). The same identity with another
  subject, actor or review is `RETRY_CONFLICT` (`key-conflict`). Another `contentDigest` for the
  same `(kind, nativeId)` is a new observation of the same event: an edit. `history()` lists an
  event's observations; the last is its current one.
- **States written:** `baseline`, `accepted` (needs `payloadRef`) and `suppressed` (needs a
  reason), checked against the envelope schema before any I/O (`INBOX_INVALID`). `tombstone()`
  records that an event is gone at the provider as a tombstone of the binding's last observation, without
  its payload reference. That observation is chosen from the same read of the log that the
  append's compare-and-swap is made against, on every attempt, so an edit that lands first is the
  one tombstoned. Nothing is observed of a tombstoned event afterwards (`RETRY_CONFLICT`,
  `tombstoned`); its identity is kept.
- **Revisions:** without `expectedSeq`, a write re-reads the log and decides again when another
  writer moved it (a bounded number of times, then `RETRY_CONFLICT`, `contended`). With the
  caller's `expectedSeq` (a `nextSeq` it read), the write happens at exactly that `seq` or is
  `REVISION_STALE` (`moved`), and is not retried: the caller's revision is never replaced.
- **Ordering:** `observationSeq` numbers a source's observations gap-free from 0, decided under
  the log's lock; `observedAt` is the store's clock. Neither decides whether an observation is new.
- **Checkpoint:** a record of the same log (stream `checkpoint`), so it comes after every
  observation it covers by construction. It carries the generation (gap-free from 1), the
  binding, when the scan completed, and the pull requests it read in full with the head seen on
  each. A writer names the generation it read; another checkpoint written since is
  `RETRY_CONFLICT` (`checkpoint-moved`, or `key-conflict` for a race on the same generation), and
  a replay of the stored one returns it. The writer writes one only after a complete scan. When
  the last checkpoint is the same binding's with the same pull requests at the same heads, nothing
  is appended (the fence and the guard are still checked) and the last one is returned, its
  `completedAt` unchanged: a quiet source polled every minute does not grow its log. So
  `completedAt` is when that state was first read in full, not when the source was last scanned.
- **Baseline:** one write-once record per binding (stream `baseline`, `writeBaseline`): the open
  pull requests whose feedback was journaled as `baseline` in full, and the highest pull request
  number of any state at enrollment. The writer writes it after those observations. The same
  baseline again, whenever it completed, returns the stored one; another is `RETRY_CONFLICT`.
  `adopt` records, idempotently and after its observations, a pull request at or below that
  number and not in the baseline whose feedback was baselined on its first full read. It is
  refused without a baseline (`no-baseline`) and for any other pull request (`not-adoptable`).
  `baseline(repositoryId, bindingId)` returns the record with what was adopted; none means the
  binding is enrolling.
- **Consumers and fencing:** the base's. `pending(repositoryId, consumer)` and `advance` see
  observations only. After `acquireFence`, every write needs the current fence.
- **Another writer's unsettled tail:** a write the base refuses as `tail-unsettled` settles that
  record with the caller's own fence and guard (`settleTail`) and is made once more, so it is
  decided against the log that includes it; with the caller's `expectedSeq` that is then
  `REVISION_STALE` (`moved`). `acquireFence` settles it only as a takeover, with a guard that
  passes; without one a fenced log refuses (`fence-required`) and nothing changes.
- **Readers never write:** every read is a read of the log, with nothing cached or repaired.
- **Durability, storage, bounds, retention:** the base's. No table, migration or format epoch.
  Records hold no reviewer text, only ids, digests, states and reason codes.
- **Payloads:** reviewer text is kept apart, in `intake-payloads.ts`: one authenticated,
  encrypted, owner-only, write-once record per content digest
  (`intake-payloads/github-<repositoryId>/<hex>.json`, the protected-file format of execution
  records), at most 64 KiB as canonical JSON. `payloadRef` names it. A payload is read for its
  journal event, never for a bare reference: `get(event)` refuses (`INBOX_INVALID`,
  `payload-ref`) a reference that does not name the event's own repository and content digest,
  before opening anything, and refuses (`payload-mismatch`) a decrypted payload that does not
  have that digest or is not that event's feedback (kind, id, review state, parent review).
  `observeWithPayload` refuses a payload that is not the observation's own feedback by the same
  rule, then writes the payload, synced, before the record that names it. A crash between the two leaves an
  orphan payload that nothing names; a crash after the record leaves a record that the next scan
  finds already present. The checkpoint is written last. A kill-point test in a child process
  covers each boundary (`packages/store/test/intake-payloads.test.ts`). Payloads are not
  removed yet.
- **Errors:** an unknown source reads as empty.

### 10. Hook journal (`HookJournal`, experimental flag `hooks`, #1937)

The record of every observe hook delivery (`packages/store/src/hook-journal.ts`;
[Hooks](../hooks.md)). The dispatcher writes it before it acts.

- **Identity:** `(journalId, seq)` for a record; `deliveryId` (`hd_` and 26 Crockford base32
  digits, chosen by the caller and stable across redeliveries) for a delivery. A journal id
  follows the memory journal's spelling rule; `hookJournalId(source, key)` gives `daemon` for the
  daemon's own records and `<source>-<40 hex digits of SHA-256 of the key>` for a run, plan or
  memory log, so a key of any spelling names one portable file.
- **Changes and keys:** a delivery is opened (`pending`, or already `skipped`), started
  (`running`, attempt `n`), retried (`running` -> `pending`) and settled (`succeeded`, `failed`
  or `skipped`). A `failed` delivery with an attempt left may be reopened (`failed` -> `pending`,
  #1944, `hooks.deliveries.retry`): round `r` of the same delivery id, going on from the attempt
  it failed on; a settle then ends that round. Each change has a key (`opened:<id>`,
  `started:<id>:<n>`, `retried:<id>:<n>`, `settled:<id>`, and after a reopen
  `reopened:<id>:<r>` and `settled:<id>:<r>`) that is unique in the journal. Proposing a key the journal holds returns that
  record, synced again, with `fresh: false`; an open is the same change whatever state the
  delivery has reached since, any other change only when it says the same. Different content
  under one key is `RETRY_CONFLICT`.
- **Validity:** every change is checked against the journal's fold before it is written: one
  open per delivery, attempts numbered from 1 with none skipped and at most
  `HOOK_DELIVERY_ATTEMPTS` (5), `succeeded` only from `running`, a reason with every failure and
  skip and only with those, a reopen only from `failed` in the round before with an attempt left.
  A change the fold does not allow is `REVISION_STALE`. So each round of a delivery has exactly one
  final state, and nothing follows it but an explicit reopen. A malformed change (an unknown reason, a
  gate event, a bad id) is `INTERNAL`, refused before any I/O.
- **What a record holds:** ids, the hook's reference and id, the event's name and cursor, the run
  and step ids, attempt numbers, fixed reason codes, and an attempt's completion, its
  assurance (`job`, from a Windows Job Object, #2073), exit code and duration. A reader from before
  `assurance` refuses a record that has one as `STORE_FORMAT`. Never an envelope, a hook's output, a reason it wrote or an error's message. Only a
  daemon-level delivery keeps its lifecycle event (`daemon.started`, `daemon.stopping`,
  `config.applied`, `remote.changed`), whose payload is Orrery's own ids and codes, because the
  daemon's records have no log to read it back from.
- **Committed and refused writes:** committed means newline-terminated, for readers and writers.
  A write takes the journal's lock (`<journalId>.jsonl.lock`), awaits its caller's `guard`, folds
  the committed records and decides; only then may it change bytes. **A refused write changes no
  byte on any path**: a throwing guard, a conflict, a change the fold refuses or a damaged journal
  leaves the file exactly as it was, including a last line without its newline. Such a line was
  never acknowledged, so nothing acted on it; it is not a record whether or not it parses, and the
  next write that goes ahead cuts it off before appending. This deliberately differs from
  `JsonlLogDir.appendDurableUnique`, which completes a complete unterminated record before its
  caller's checks (the shared tail-repair defect found on the durable inbox).
- **Durability:** the line is written and the file flushed before a write resolves; a new file's
  directory (and the store directory, when the journal's was created) is flushed too. A replayed
  change is flushed again before it is acknowledged.
- **Ordering:** `seq` is per journal, gap-free from 0. `deliveries()` lists deliveries in the
  order they were opened.
- **Reads:** take no lock and never write; a complete line that is not a record, invalid UTF-8 or
  a gap in the sequence is `STORE_FORMAT`, and every write to that journal is refused the same way.
- **Backends:** memory (`InMemoryHookJournal`, one process), and files on the file and the SQLite
  backend alike (`JsonlHookJournal`, `openHookJournal(storeDir)`), beside `metadata.sqlite` and never
  in it: no table, migration or format epoch. The conformance suite
  (`packages/store/test/conformance/hook-journal-conformance.ts`) runs against all three. It is not
  part of `Stores`: only the hooks dispatcher opens it, and only with the flag on. There is no
  fence; one daemon owns a store. It keeps `DurableInbox`'s shape (keyed append-unique, guard under
  the lock, newline commit) so it can move onto that base when it lands.
- **Retention:** records stay. `hooks.limits.retainDays` is not applied yet.
- **Errors:** an unknown journal reads as empty.

## Shared base: durable inbox (`DurableInbox`, experimental)

Not a seam of its own and not in `STORE_CONTRACT_VERSIONS`: a base that seams build on, and
experimental, not a certified guard of anything by itself. The intake journal (#450) is built on
it, and peer mailboxes (#375) are meant to adopt it rather than add a second one. Types and
backends are in `packages/store/src/durable-inbox.ts`;
`packages/store/test/conformance/durable-inbox-conformance.ts` runs on memory, file and SQLite.

- **Identity:** `(inboxId, seq)`, and for an item also its caller-supplied `key`. An inbox id has
  the memory journal's portable spelling. Every record carries an envelope version, `v: 1`.
- **One log per inbox:** items, cursor moves and fence acquisitions are records of one log, so
  one lock and one gap-free `seq` order all of them. A stored log always replays (a read of one
  that does not is `INBOX_INVALID`, never skipped). A refused write can leave an empty log file,
  which reads as an empty inbox and is not listed.
- **Committed** means newline-terminated, for readers and writers alike.
- **How a write is decided,** under the lock, against the committed log:
  1. *Authorize:* the fence check (below), then the caller's `guard`, awaited.
  2. *Decide:* the record the write replays, the record to append, or a refusal.
  3. *Append* only when the log ends at a committed record. A complete record another writer
     left without its newline (it wrote the bytes and lost its acknowledgement) is not committed,
     and no write publishes it: a write that would append is `REVISION_STALE`
     (`reason: "tail-unsettled"`, `seq` the record's position). A replay of a committed record
     is still answered. A torn (incomplete) tail is not a record: the next append cuts it off.

  A refused write changes no byte of the log and nothing a reader sees, whatever path it was on.
- **Settling a tail (`settleTail`):** the only operation that makes such a record committed. It
  is authorized under the lock before any byte changes: a presented fence must be the current
  committed one, and the `guard` is awaited. On a fenced inbox a caller presenting no fence must
  present a `guard`, and only its success authorizes the settle (a takeover, as for
  `acquireFence`), so a caller taking the inbox over is not wedged; the record was authorized
  against this same committed log by the writer that wrote it, and settling adds nothing of the
  settler's. Neither a fence nor a guard on a fenced inbox is `REVISION_STALE`
  (`reason: "fence-required"`), changing nothing; an unfenced inbox needs neither. A record there that could not follow the log is
  `INBOX_INVALID`. Its outcome is `{ settled }`: the record it made committed (newline written and
  synced), or `undefined` when there was none and nothing changed. A refused settle changes
  nothing. A writer refused with `tail-unsettled` settles and retries: a replay of its own lost
  write then returns the stored item, and a positional key (`seq:<n>`) moves on to the next
  position, so no writer is wedged behind another's tail.
- **Append-unique:** the same key with the same content digest and the same `stream` returns the
  stored item with `fresh: false`, synced again, and appends nothing. The digest is by default
  SHA-256 of the canonical JSON of the body as given; the caller may supply its own. The same key
  with another digest or another stream is `RETRY_CONFLICT` (`reason: "key-conflict"`) and
  replaces nothing.
- **Bodies:** stored as the caller gave them (plain JSON, checked against the seam's schema) and
  parsed by that schema on every read, on every backend; a write returns exactly what a read of
  it returns, also for a schema that transforms.
- **Ordering:** `seq` is per inbox, gap-free from 0. An item may name a `stream` (a recipient);
  `streamSeq` numbers the items of one stream gap-free from 0.
- **Cursors:** a named consumer's cursor is the `seq` of the last record it handled. It moves only
  forward (`REVISION_STALE`, `cursor-behind`), never to or past the end (`INBOX_INVALID`,
  `cursor-past-end`); moving it to where it is appends nothing. Consumers do not take items from
  each other. `state().cursors` has no prototype: a consumer named `constructor` has no cursor
  until it moves one.
- **Fencing:** `acquireFence(holder)` appends a fence with the next token. While an inbox has a
  fence every write must present it, holder and token both (`REVISION_STALE`: `fence-required`,
  `fence-stale`, or `fence-unknown` for a fence on an inbox that has none). A replay by a stale
  holder is refused too. `acquireFence` is not idempotent: a retry after a lost acknowledgement
  appends another fence with a new token. The token does not decide who may acquire it; the
  caller does, and may re-check its own lease in `guard` (sync or async), which runs on every
  write, replays included. A guard is a check, not a fence: a lease lost just after it passes is
  what the token is for. `expectedSeq` ties a caller's own check to the write (`REVISION_STALE`,
  `moved`; not applied to a replay).
- **Durability:** a write resolves after the file is synced, and its directories too except on
  Windows, where only the file is (as `JsonlLogDir` does everywhere). A complete record whose
  acknowledgement was lost is returned on replay once settled, not written twice. Reads take no
  lock and never write: they see newline-terminated records only.
- **Storage:** `<dir>/<inboxId>.jsonl`, the directory chosen by the seam, on the file and the
  SQLite backend alike: no table, migration or format epoch. The memory backend keeps the same
  lines in the process and makes no durability promise.
- **Bounds:** a record is at most 64 KiB as one JSON line (`INBOX_MAX_RECORD_BYTES`), checked
  before any I/O. A log is at most 16 MiB (`INBOX_MAX_LOG_BYTES`; past it a write is
  `INBOX_INVALID`, `too-large-log`), because every write reads and folds the whole log under its
  lock. Seams set their own, smaller bounds, keep large bodies in protected storage, and start a
  new inbox (per run, per day) well before the log bound.
- **Retention:** nothing is removed. A seam that needs compaction or purge adds it with its own
  contract.

## Built on the inbox: effect outbox (`EffectOutbox`, experimental flag `feedback-triggers`)

The outbox of external writes for feedback-triggered workflows (#1852), shaped so the tracker
outbox (#350) can reuse it instead of a second ledger. It is a wrapper over a `DurableInbox`, in
`packages/store/src/effect-outbox.ts`; `packages/store/test/conformance/effect-outbox-conformance.test.ts`
runs on memory, file and SQLite. Nothing is wired to it yet, and it is not yet in
`STORE_CONTRACT_VERSIONS`: it gets an entry when the publisher starts writing to it.

- **Identity:** `(outboxId, effectId)`. A feedback outbox id is `github-<repositoryId>`, the
  repository's provider id, never its name.
- **Intent before effect:** `recordIntent` resolves only once the intent is synced. The caller makes
  the external write after that, never before. An intent is immutable: the same intent again
  (whatever its `createdAt`) returns the stored one with `fresh: false`; another intent under the
  id is `RETRY_CONFLICT`.
- **One settled outcome:** `success`, `failed` or `held`, at most once per effect, and only for a
  stored intent of the same kind (`INBOX_INVALID`: `effect-unknown`, `effect-kind`). The same
  outcome again (whatever its `at`) replays; another is `RETRY_CONFLICT`.
- **Uncertain:** the first `uncertain` record is kept; later ones replay it. It does not settle the
  effect, and it is refused once the effect is settled (`REVISION_STALE`, `effect-settled`). An
  intent with no outcome reads as `pending`: after a crash nobody knows whether the write
  happened, so the caller reconciles a pending effect exactly as an uncertain one, by reading the
  provider, before any retry. A caller's `expectedSeq` is honoured on an uncertain record as on
  any write, never replaced by a later revision; a replay of the stored marker checks the
  caller's fence, and its `expectedSeq` unless the marker was written at that revision.
- **Fencing, durability, storage, bounds:** the inbox's. Writes take its fence and guard;
  `<dir>/<outboxId>.jsonl` under `effects/` on every durable backend. Reads never write.
- **Another writer's unsettled tail:** a write the inbox refuses with `tail-unsettled` settles
  that record through `settleTail`, under the same fence and guard (a refused settle changes
  nothing), and is decided once more against the log that now includes it: the same record
  replays, another conflicts, and a caller's `expectedSeq` that the settled record moved past is
  `moved`.
- **Retention:** nothing is removed.
### 11. Mailbox journal (`MailboxJournal`, experimental flag `peer-collaboration`)

Peer mailboxes (#375, ADR 0013). One log per collaboration scope holds its participants and
messages together, so one lock orders registration, admission, quota counts and fencing.

- **Base:** it wraps the shared durable inbox (`durable-inbox.ts`, #450), never a second inbox.
  Each journal event is one inbox item whose body is the event and whose key is `seq:<n>`; the
  inbox's gap-free item order is the journal's `seq`.
- **Identity:** `(scopeId, seq)`. A scope id is `psc_` and 26 Crockford base32 characters, in its
  one canonical spelling; anything else is refused with `PEER_INVALID` before the store is
  touched. The file is named by its lower-case spelling. A journal is bound to the scope it is
  stored under: an append whose `scope.opened` names another scope is refused (no journal is
  left), and a stored journal whose first event names another scope fails every read.
- **Validity:** `append(scopeId, decide, { limits, guard })` folds the journal, calls `decide`
  with the state at the `seq` the write will take, checks the event it returns with
  `applyPeerEvent` (the structural rules always, the admission rules when `limits` is given),
  and writes it only if the log has not moved since (`expectedSeq`). Another writer taking that
  `seq` first makes the append fold and decide again; `decide` must have no side effects. An
  event that does not apply is refused with its peer code and writes nothing, so a stored
  journal always replays. A malformed proposal is `PEER_INVALID` too, with the issues. Appends
  from one handle to one scope run one at a time.
- **State:** `state()`, `decide`'s argument and an append's result are deeply frozen: a caller
  cannot change what a later decision sees. The handle's fold cache is used only while the log
  still begins with the items it folded (the last one's digest is compared), and keeps at most 256
  scopes.
- **Guard:** `guard` is the place to check that the writer still holds the run's lease. It runs
  before the journal is touched at all, and again under the log's lock with the event built and
  nothing written. A throw refuses the write, and a writer whose guard already throws changes no
  byte.
- **Durability:** an acknowledged append is synced (file and directories) before `append`
  resolves, by the inbox's `appendDurableUnique`. Reads take no lock and see committed lines only;
  a log that does not replay, or that holds a record that is not the journal's next event, fails
  every read (`read()` included). A last line with no newline is ignored until the next append
  settles it: one that is not complete JSON is truncated; a complete one (a writer that crashed
  before its newline) is adopted, so that write's outcome is unknown, not refused, and the next
  event follows it.
- **Ordering, retention:** `seq` is gap-free from 0. Nothing is pruned in v1; the scope's
  lifetime message cap bounds the log. A record is at most 64 KiB as JSON (the inbox's bound); a
  larger event is refused as `PEER_LIMIT` with `reason: "record-too-large"` and no limit name. It
  is not a configured limit: JSON escaping can make a body inside `maxBodyBytes` (a body of
  control characters takes six bytes each) too large for one record.
- **Files on every durable backend:** `peers/<scopeId>.jsonl` beside the file store and beside the
  SQLite database alike: no table, migration or format epoch.
- **Capability `mailbox.durable`:** true for file and SQLite, false for memory.
  `requireDurableMailbox(stores)` refuses collaboration with `PEER_UNAVAILABLE` on a store
  without it; only tests pass `allowMemory`.
- **Errors:** an unknown scope reads as empty.

## Capability matrix

| Capability | memory | file | sqlite |
|---|---|---|---|
| `durable` | no | yes | yes |
| `crossProcess` | no | yes | yes |
| `document.versioned` | yes | yes | yes |
| `document.query` (native) | no (adapter) | no (adapter) | yes |
| `document.batchAtomic` | yes | yes | yes |
| `metadata.unitOfWork` | no | no | yes |
| `event.durableUnique` | yes | yes | yes |
| `event.observation` | yes | yes | yes |
| `artifact.verifiedContent` | no | yes | yes |
| `artifact.orphanInventory` | no | yes | yes |
| `mailbox.durable` | no | yes | yes |

### SQLite backend (#339)

`sqliteStores(dir)` keeps the metadata collections, the run event log, the plan
journal and the artifact index in one database, `<dir>/metadata.sqlite`, through
Node's built-in `node:sqlite` (no new dependency). It is not the default backend
and nothing opens it unless asked; switching a workspace to it, and the store
format epoch that goes with that, wait for the format carry-over gates (#897,
#905, #910). The full design, deployment rules and recovery procedures are in
`docs/storage/sqlite-metadata.md`.

- **Commit point:** every write is one `BEGIN IMMEDIATE ... COMMIT` with
  `synchronous = FULL` in WAL mode. A failure before `COMMIT` rolls back and
  rejects with the underlying error; a failure of `COMMIT` is `STORE_WRITE` with
  `details.outcome: "uncertain"`, as for a failed rename on the file backend.
  Contention past the busy deadline (default 10 s) is `STORE_LOCK_TIMEOUT`.
- **Documents:** a write must parse back through the collection's schema, or it
  is refused inside the transaction (the file backend would commit it and fail
  every later read). Versions are the same content hash as the other backends.
- **Unit of work:** optimistic. Writes are staged and read back by the work; at
  the end one transaction checks that every document the work read still has the
  version it saw (and every collection it listed or queried has had no write),
  then applies everything. A change it did not see is `REVISION_STALE` with
  `details.unitOfWork: true`, and nothing is written. Work that throws writes
  nothing.
- **Stays on files:** artifact bytes, private execution records and pinned
  workflow versions (encrypted per record), and claims and leases (their
  ownership callbacks write other stores while the fence is held, which cannot
  run inside a synchronous SQLite transaction).

`requireStoreCapability(matrix, capability)` throws `NOT_SUPPORTED` with
`details: { capability, backend }` for a `false` entry; the suite checks every
`false` entry is refused that way.

## Adding a backend

1. Implement the ten interfaces in `Stores` (the hook journal is files on every
   backend), `VersionedDocumentStore` for collections when
   you can, and `Stores.unitOfWork` only if writes across metadata collections
   really commit together.
2. Declare a `StoreCapabilityMatrix` that states only what you guarantee.
3. Implement `ConformanceBackend` (`packages/store/test/conformance/backend.ts`)
   and call `runStoreConformance(yourBackend)` from a test file. A `true`
   capability enables its tests; a `false` one tests the refusal.
