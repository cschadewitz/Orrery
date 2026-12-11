# Admission retry journal retention (#399)

The retry journal ([Retry-safe admission](admission-retry.md)) keeps every claim for the
workspace's lifetime and never reuses a key. This page measures what that costs, then sets
out how retention will work. The measurement and part 2 (reclaiming superseded snapshots,
`orrery store retries reclaim`) and part 3 (tombstones, `orrery store retries compact`) ship.

## Measuring: `orrery store retries`

`orrery store retries` prints a JSON report of the journal (`FileRetryClaimStore.retention()`).
It reads and changes nothing: it takes no lock, does not finish a pending publication, does not
create the lookup salt and does not move the discovery cursor. Writers can change the journal
while it is being measured, so the numbers are an estimate for a person and are never used as
input to a cleanup.

| Field | What it counts |
| --- | --- |
| `catalog` | claims the catalog has allocated (`total`), and whether a publication is pending |
| `claims` | claims found through their pointers, by `phase`, operation `kind` and, for accepted claims, receipt `state`; a claim that cannot be read counts as `unreadable` |
| `snapshots.current` | sealed record snapshots that pointers name |
| `snapshots.superseded` | sealed snapshots nothing reads again: each earlier phase of a claim (claimed, bound) and any snapshot whose publication failed |
| `keyMappings` | protected idempotency-key mappings, one per keyed claim |
| `journal` | the public files: pointers, entries, catalog, cursor |
| `quota` | the configured quotas, and the fullest workspace and principal |

Every file group reports `count`, `bytes` and `allocatedBytes` (`stat.blocks`, 0 where the
platform reports none).

### What a claim costs

Measured on Linux (ext4, 4 KiB blocks), with 1,000 keyed `run.admit` claims driven through
claimed, bound and accepted the way the engine does:

| | files per claim | logical bytes per claim | on disk per claim |
| --- | --- | --- | --- |
| current snapshot | 1 | ≈ 720 | 4 KiB |
| superseded snapshots | 2 | ≈ 1,170 | 8 KiB |
| key mapping | 1 | ≈ 200 | 4 KiB |
| pointer and entry | 2 | ≈ 165 | 8 KiB |
| **total** | **6** | **≈ 2.3 KB** | **≈ 24 KiB** |

On disk the count of files matters, not their bytes. At the default quotas a single principal
(10,000 claims) holds about 240 MiB, and a full workspace (100,000 claims) about 2.4 GiB in
about 600,000 files. Two of every six files are superseded snapshots. Measuring the 1,000
claims took about one second.

## Plan

The rules from #399 hold throughout:

- No cleanup runs on its own. Nothing is enabled by an upgrade. Each part is an explicit
  operator command, with a preview that changes nothing.
- A key is never released. A replayed key never creates a second admission.
- Scope, a changed payload, current authorization and ownership are checked after cleanup
  exactly as before.

### Readers outside the writer locks (parts 2 and 3)

Some readers do not hold the operation mutex: `read()` (behind `admissions.get`, `operationKind`,
recovery and continuation discovery), `find()`, the lookup that `claim` falls back to when the
catalog mutex times out, and `orrery store retries`. Each reads the pointer and then the snapshot
it names. A collection pass could remove that snapshot between the two reads. These rules make
that safe:

- **A snapshot goes only after the pointer that replaces it is durable.** In part 2 this holds by
  definition, because only snapshots no pointer names are removed. In part 3, the pointer swap to
  the tombstone (step 3 below) is published and synced before any snapshot is removed (step 5).
  So a missing snapshot always means a newer pointer exists.
- **Readers refresh once the snapshot is gone.** If the snapshot a pointer named is missing, the
  reader reads the pointer again. A different snapshot, or a tombstone, resolves normally, and a
  tombstone gives the expired result. The same snapshot still missing is `RUN_STATE`
  unavailable. A reader repeats this only while the pointer keeps moving. Each move needs a
  completed write, and a claim has at most four (bound, accepted, compacted, plus one repair), so
  after four refreshes the reader also refuses. A refresh never reads a missing pointer or key
  as "absent", so it never becomes new work.
- **Key mappings are never removed**, so a lookup always reaches the claim's pointer.
- **The decisive read is under the lock.** The engine already reloads the claim under its
  operation mutex before it acts (`owned()` inside `run`). An unlocked read only routes a
  request. It never decides an admission.
- **An older binary** that reads a pointer during a pass does not refresh. It sees a missing
  snapshot and refuses with `RUN_STATE`, which fails closed. Collection is an explicit operator
  action on one Orrery version, and mixed versions writing one store stay unsupported.

### Part 2: reclaim superseded snapshots (no change to what any caller sees)

`orrery store retries reclaim [limit] [next]` (`FileRetryClaimStore.reclaim`) removes snapshots
that a claim's pointer has durably moved past. Removing one changes no
answer the journal gives. It is safe to run while a daemon runs.

- `ExecutionStore.removeRetrySnapshot(ref)` is the only removal the protected store offers. It
  accepts only a UUID and removes only `admission-retry-<uuid>`. Key mappings, the salt and
  every other generation stay write-once. The removal is synced before it is reported.
- Each candidate is judged under the catalog mutex, so no claim can be between sealing a
  snapshot and publishing its pending entry. The pending snapshot is always kept. The candidate
  is then judged under its claim's operation mutex (`write` seals and publishes under it), by
  rereading the pointer. Only a snapshot the pointer has durably moved past is removed, and only
  when the snapshot the pointer names now passes the normal material check (present, readable,
  of this claim). Otherwise the journal is damaged, a reader gets `RUN_STATE`, and the earlier
  snapshot may be the last readable material, so it is kept. The check only reads: it never
  repairs or rolls back the pointer. The
  mutexes are taken per candidate, not for the whole pass, so a claim waits at most for one
  candidate. The order is catalog, then operation, as `claim` and `write` already take them.
- **Only snapshots a valid, newer pointer has replaced are removed**, which covers every
  earlier phase of a normal claim. A snapshot whose claim has no pointer is never removed by
  this pass. A claim that crashed before publishing and a published claim whose pointer was
  damaged look alike, and the snapshots of the second may be its last recovery evidence.
  Cleaning up crashed claims' snapshots is left for a separate change with a positive
  publication proof and a bounded scan.
- A snapshot that cannot be read, has no pointer, or whose claim's mutex is busy, is skipped
  and counted. It is
  never removed on a guess.
- Each call looks at up to `limit` snapshots (1,000 by default), in ref order. When some remain,
  it prints `next`, and `orrery store retries reclaim [limit] <next>` continues after every
  snapshot the call looked at. A page of kept or busy snapshots therefore cannot starve the
  ones after it.
- **Not on Windows yet.** The pointer publisher syncs its directory everywhere except Windows,
  so a replaced pointer is not proven durable there before a power loss. Removing the snapshot
  it replaced could then leave a pointer that rolls back to nothing. Reclaim refuses on Windows
  (`NOT_SUPPORTED`) until #947's power-cut harness can show the replacement is durable.
- The output counts `examined`, `removed`, `kept`, `skipped`, and whether snapshots `remaining`.
  `orrery store retries` beforehand is the preview (`snapshots.superseded`).

This saves about a third of the files and half of the logical bytes. The quotas stay as they are.

### Part 3: tombstones for old, finished claims (`RETRY_EXPIRED`)

`orrery store retries compact <days> [limit] [next]` replaces eligible claims with tombstones
that keep their identity and drop their payload (`FileRetryClaimStore.compactOld`). There is no
default age: the operator names one. Like `reclaim` it judges one claim at a time under the
journal's own locks, so it is safe while a daemon runs, and it pages with `limit` and the
printed `next`. It prints `{ examined, compacted, kept, skipped, remaining, next? }`. Nothing
runs it automatically. Windows refuses it with `NOT_SUPPORTED`, for the same reason as
`reclaim`: a replaced pointer is not proven durable there until #947.

- **Eligible** only for an accepted `run.admit` or `request.submit` whose receipt is `accepted`
  and names a run (the store's rule), and whose run is `completed`, `failed` or `cancelled` and
  ended more than `<days>` days ago (the command's rule, from the run's summary; a run the store
  cannot show is kept). Claims that are claimed, bound, prepared, a recoverable failure or a
  fence (#883) are never eligible. Revision, continuation and recovery kinds are not eligible
  either, because their discovery reads the full record. Nor are keyed answers and cancels
  (`input.answer`, `run.cancel`, #474): they stay retained, measured and reclaimed like any claim. The claim is judged outside the locks,
  then read again under the catalog mutex and its operation mutex, and compacted only if it is
  unchanged (otherwise it counts as `skipped`).
- **Tombstone** (`admission-retry-tomb-<operationId>`, a protected generation): operation id,
  workspace, principal, kind, the receipt's ids (`admissionId`, `runId`, `requestId`), the
  command fields its authority checks (`workflowId`, `requestId`, `workItemId`), the binding's
  ids (its string fields, such as a Request's `admissionId`), and a keyed
  digest of the canonical command (salted with the journal's lookup salt, so nothing is
  readable from it). The key mapping stays, so the key is still taken.
- **Replay of a compacted key** (Casey chose a new code, protocol 2.77): the caller's current
  command is authorized first, as now. The same command then gets `RETRY_EXPIRED` with
  `details: { operationId, admissionId?, runId?, requestId? }`, so nothing new is admitted and
  the caller can find the work. A different command gets `RETRY_CONFLICT` as before. Another
  principal's or workspace's guess misses the lookup, as now. `admissions.get`,
  `admissions.reconcile` and the #883 fence's lookup on a compacted claim give the same
  `RETRY_EXPIRED`.
- **Authorization before any answer.** The store only signals that a lookup reached a
  tombstone (and whether the command matches); it never answers. The engine first runs the
  checks a retained claim gets: scope, the caller's authority on the tombstone's command
  fields, then the operation's own authorizer on those fields and the binding's ids. Only then
  does it answer `RETRY_EXPIRED` (receipt ids) or `RETRY_CONFLICT` (a different command). For a
  Request the authorizer reads the bound admission and rechecks the workflow it resolved to,
  which a default-workflow submission's command does not name; on a tombstone it refuses
  (`RUN_STATE`) when that admission cannot be read, rather than authorizing on the command
  alone. A revoked grant gets its own refusal, for a matching or a different replay alike. The ACP facade
  passes the code with a fixed reason and no ids. The lookup `claim` falls back to when the
  catalog mutex times out keeps its original refusal.
- **Order per claim**, under the catalog mutex and the claim's operation mutex:
  1. a write-ahead `compacting` entry in the catalog, naming the operation id and the snapshot
     its pointer names;
  2. the sealed tombstone, write-once, so a repeat finds and checks the same one rather than
     adding another;
  3. the pointer swap to the tombstone (`{ operationId, tombstone: 1 }`), synced before
     anything is removed;
  4. one `catalog.json` publish that moves the claim's counts from active to tombstoned and
     clears the `compacting` entry in the same atomic replace;
  5. removal of the compacted snapshot. The claim's earlier phases are removed by `reclaim`,
     which treats every snapshot of a claim whose tombstone is readable as superseded. A crash
     here leaves only snapshots for `reclaim`.

  Directory fsyncs follow the existing `publish` rules.
- **Discovery** (`batch`, continuation discovery) skips tombstones. `read()` answers a
  compacted claim as absent; `tombstone()` says what it left, and every engine path that would
  have read the claim asks it.
- **Quotas**: tombstones no longer count against the claim quotas, which is the operational
  point of this part. The catalog keeps them in separate counters (`tombstones.total`, and per
  workspace and principal digest). Those counters are reported (`orrery store retries` shows
  `catalog.tombstones`, `claims.compacted` and a `tombstones` file group) but never compared
  with a quota limit, and they never feed back into the active counts. `catalog.total` stays the
  number of claims ever allocated, because it numbers the discovery entries.
- **Quota relief is crash-idempotent.** The active counts drop, and the tombstone counts rise,
  only in step 4, the same atomic catalog replace that clears the `compacting` entry. Whoever
  next holds the catalog mutex (a claim, discovery, another compaction) finishes an entry it
  finds, from durable state:
  - pointer still names the entry's snapshot: redo from step 2;
  - pointer already the tombstone: do step 4;
  - pointer moved to another snapshot: clear the entry and relieve nothing.

  A count that would go below zero is `RUN_STATE` unavailable, and nothing is written.
- **Downgrade**: an older Orrery's catalog schema is strict, so once a store has a tombstone
  counter, an older Orrery refuses the whole retry journal (`RUN_STATE`) rather than one claim.
  It never treats a compacted key as absent, so a downgrade fails closed. Compaction is an
  explicit operator step on one Orrery version, and mixed versions writing one store stay
  unsupported.
- **Backup and restore**: tombstones live in the same journal directory and protected store as
  claims, and a whole-store backup carries both. Partial restores stay unsupported.

A tombstone is never purged here, so a compacted key is never released. #399 says only a
separate, explicit, irreversible operator action may do that, and it is not part of this work.
