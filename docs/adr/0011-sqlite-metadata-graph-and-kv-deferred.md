# ADR 0011: SQLite is the durable metadata store; graph and key-value stores deferred

- Status: Accepted (#341, closed as completed). Settles SQLite as the store and defers both alternatives on measured
  SQLite headroom. It does **not** compare equivalent graph and key-value prototypes against
  budgets recorded beforehand; the project owner accepted that narrower criterion for #341 (see
  "What this does not show").
- Date: 2026-11-23
- Inspected baseline: main `9413feac7fdd9abea8f9b76af1344c6ee115fbcc` (workloads, run
  45084792624) and the final reviewed head of #989 (`b046a57d`, run 45139685534) for checkpoints
  under load

## Context

#339 added a SQLite metadata backend beside the file backend (`docs/storage/sqlite-metadata.md`).
Two further ideas were proposed for Orrery's storage: a **graph database** for workflow,
dependency and causal-history traversals, and a **key-value store** for disposable caches,
indexes and ephemeral coordination. #341 asks for each to be decided separately, from measured
Orrery workloads, against budgets written down before any comparison, and forbids a new
production dependency on the strength of a favourable microbenchmark alone.

The measurements come from the store workload benchmark (`tools/benchmarks/store-workloads/`,
`docs/performance/store-workloads/README.md`): six workloads written against the #338 store
contracts only, at three seeded dataset scales, on three backends, with invariant checks on every
run. It runs on every push to `main` that touches the store, and on benchmark pull requests.

### Why these budgets

These budgets were written **after** the SQLite and file baselines below were measured, so they
are not budgets recorded before a comparison in the sense #341 asks for. They are derived from
Orrery's needs, not from what a backend achieved, and are the line future runs are judged against.

Orrery's metadata is read by people through the desktop app and CLI, and written by the daemon
on behalf of agents. The budgets follow from that, not from what any backend happens to achieve:

- **Interactive reads** (a timeline page, "what blocks this item") must feel immediate in the
  app: 100 ms is the usual limit for a response to feel instant, and the page is one part of a
  render, so a single store read gets half of it.
- **Writes** come from agents: a busy shared daemon (the `large` scale) has a few tens of
  concurrent runs, each committing a handful of metadata writes a second and streaming output
  at tens to hundreds of events a second. Budgets carry headroom of roughly ten times that.
- **Rebuilds** happen on daemon start after a lost cache, while someone waits for the app.
- **Durability and recovery** are not traded for speed: the authority is the store, and any
  cache must be rebuildable from it.
- **Operating complexity** matters as much as speed: Orrery is installed on people's machines and
  on one control-plane host serving remote workers (#339); every extra service is something a
  person must install, upgrade, back up and debug.

### Budgets (p95 on the reference machine, unless stated)

| Area | Budget | Scale |
|---|---|---|
| History tail page, warm | ≤ 50 ms | large |
| History tail page, cold (fresh handle) | ≤ 100 ms | large |
| History paging backward, warm | ≤ 50 ms | large |
| Dependency traversal ("what blocks this"), warm | ≤ 250 ms (≤ 50 ms at medium) | large |
| Metadata writes, 16 concurrent writers | ≥ 500 committed ops/s, p95 ≤ 50 ms | large |
| Streamed appends, sustained | ≥ 1,000 appends/s, no append over 250 ms | all |
| Projection rebuild after cache loss | ≤ 5 s (≤ 1 s at medium) | large |
| Write-ahead log file peak, the daemon's own read patterns (as benchmarked) | ≤ 64 MiB | all |
| Memory growth of a workload (RSS delta) | ≤ 512 MB | large |
| Durability | An acknowledged write survives process kill and power loss on storage that honours flushes | — |
| Recovery | Reopening after a kill needs no manual step; ≤ 5 s | large |
| Operating complexity | No new service, daemon, port or native dependency; one store directory to back up | — |

**Reference machine:** GitHub-hosted `ubuntu-24.04` runner (image 20261116.133.1), 4 vCPU Intel
Xeon 6975P-C, 16 GB RAM, Node 24.21.0. Chosen because every benchmark run lands there unattended,
so a regression shows up on `main` without anyone running anything. A shared hosted runner
varies by tens of percent between runs: budgets are judged with that margin, and ratios between
backends in one run carry more weight than any single figure.

## Measurements

Store workload benchmark, Actions run
[45084792624](https://github.com/cschadewitz/Orrery/actions/runs/45084792624)
(three repeats per sample), and the checkpoint-under-load workload from the final reviewed head
of #989, run [45139685534](https://github.com/cschadewitz/Orrery/actions/runs/45139685534).
The `memory` backend is not a deployment option. It runs Orrery's existing projections and queries
over storage held in RAM: it shows how much of a workload's time is storage I/O and how much is
Orrery's own computation. It is **not** an upper bound for a graph or key-value design, which could
use a different traversal or indexing strategy altogether.

| Workload (large scale) | file | SQLite | memory (RAM storage) | Budget |
|---|---|---|---|---|
| History tail page, warm / cold | 0.9 / 4.5 ms | 0.4 / 6.3 ms | 19.5 ms / — | 50 / 100 ms |
| History backward page | 9.9 ms | 0.3 ms | 15.6 ms | 50 ms |
| Dependency traversal, warm / cold | 146 / 261 ms | 160 / 156 ms | 166 ms / — | 250 ms |
| Metadata writes, 16 writers | 43 ops/s, 1,064 ms | 8,391 ops/s, 3.8 ms | 84,148 ops/s, 0.5 ms | 500 ops/s, 50 ms |
| Streamed appends (burst / sustained, daemon) | 6,068 / — | 9,391 / 5,747 per s, max 7.0 ms | 269,886 / — | 1,000/s, 250 ms |
| Projection rebuild after loss | 21.5 s | 0.52 s | 2.7 s | 5 s |
| Store on disk | 118 MB | 211 MB | — | — |

At medium scale SQLite's dependency traversal is 11.5 ms p95 (budget 50 ms) and its projection
rebuild 0.09 s (budget 1 s).

**Checkpoints under sustained load** (`walUnderLoad`, reference machine, SQLite): one writer
appending without pause for 20 s at large scale, with the daemon paging history throughout:

| Readers on other connections | Log file peak | Appends/s | Max append |
|---|---|---|---|
| none (the daemon alone) | 4.2 MB | 5,747 | 7.0 ms |
| polling every 100 ms | 4.2 MB | 5,824 | 6.6 ms |
| short reads back to back | 6.7 MB | 5,613 | 8.8 ms |
| 100 ms snapshots, 10 ms apart | 16.0 MB | 5,454 | 12.3 ms |
| 100 ms snapshots, no pause | **1,079 MB** | 2,764 | 9.0 ms |

Every append committed and every read succeeded in every phase, at every scale, and after each
phase the store's idle checkpoint reported copying the whole log back. The slowest single append
in any phase at any scale was 201 ms (small scale, short reads back to back), inside the 250 ms
budget but close enough to watch. Only a reader that holds a
snapshot open essentially all the time keeps the log from ever starting over; once it stops, the
idle checkpoint copies everything back and the next write cuts the file back to `walLimitBytes`
(the size SQLite keeps after the log starts over; it does not limit the peak). The daemon's own
reads are synchronous and never overlap a commit. A supported `orrery store sqlite backup` does hold
one snapshot for as long as its `VACUUM INTO` runs, so a long backup during heavy writes grows the
log for that long ([SQLite guide, Engine and settings: Checkpoints](../storage/sqlite-metadata.md#engine-and-settings)); that
case is not benchmarked here.

**Against the budgets:**

- **Timed budgets.** SQLite meets every one. The file backend misses two at large scale
  (metadata writes at 43 ops/s with a 1 s p95, and projection rebuild at 21.5 s), which is why
  SQLite is the durable backend. Its cold traversal (261 ms) is not a miss: the traversal budget
  is for warm reads.
- **Memory.** The largest RSS change across a single SQLite workload at large scale was 199 MB
  (dependency traversal; 9 to 25 MB for the others) in run 45084792624, and 193 MB in run
  45139685534, against 512 MB. RSS is sampled before and after each workload in one long-lived
  process, so garbage collection can move it either way; it is an indication, not a peak.
- **Checkpoints.** In run 45139685534's reports, every `walUnderLoad` phase at every scale has
  `afterLoad.fullyCheckpointed: true` (the store's own idle checkpoint reported, not busy, as many
  pages checkpointed as were in the log) and every check true. The log budget holds for the
  daemon read patterns benchmarked (none, polling, short reads back to back, 100 ms snapshots
  10 ms apart). It is not shown for a backup running during heavy writes.
- **Durability, demonstrated only for process kill.** The #339 kill-at-each-commit-boundary tests
  show no acknowledged write is lost and reopening needs no manual step when the process is
  killed. Surviving power loss rests on `synchronous = FULL` and storage that honours flushes; no
  power-loss test is part of this evidence.
- **Recovery time: not demonstrated.** No benchmark times reopening after a kill, so the 5 s
  budget is not shown here (see Limitations).

## Decision proposed

### SQLite remains the single durable authority

Metadata, run event logs, plan journals and the artifact index stay in SQLite; artifact bytes
and encrypted records stay as files (`docs/storage/sqlite-metadata.md`). No second durable store
is added.

### Graph database: deferred, not adopted

- **Measured rationale.** SQLite meets the traversal budget (160 ms p95 at large against 250 ms,
  11.5 ms at medium against 50 ms). With Orrery's current projection, traversal costs about the same
  whatever the storage (146 ms file, 166 ms RAM), so the time is in the projection, not the store.
  That headroom is the reason to defer; it is not evidence that a graph design would be no
  faster, since a graph engine could traverse differently. Multi-hop questions over plans and
  causal history are answered by that projection, rebuilt from the authoritative store in
  0.5 s at large scale.
- **Cost it would add.** A new engine and dependency to install, upgrade, back up and keep
  consistent with SQLite, with a second recovery path, for no measured gain.
- **Reconsider when** any of these holds on the reference machine: warm dependency traversal
  p95 exceeds 250 ms at large scale (or the dataset grows past the large scale's 25,000 items
  and 100,000-event runs by an order of magnitude) with the time shown to be in the store, not
  the projection; or a product need arises for traversals across runs and plans (for example
  causal history spanning many runs) that the in-memory projection cannot answer within the
  traversal budget.

### Key-value store: not adopted as an authority or a coordination mechanism; deferred as a cache

- **Measured rationale.** Every read and write budget is met by SQLite with at least an order
  of magnitude of headroom on writes (8,391 committed ops/s against 500) and history paging
  (0.3 to 0.4 ms against 50 ms). RAM storage is faster still, but no budget needs that speed.
  Projection rebuild after loss, the main case for a disposable cache, takes 0.52 s
  from SQLite at large scale, against a 5 s budget, and the existing on-disk projection cache is
  already disposable and rebuilt from authoritative data (checked byte-identical after loss on
  every benchmark run).
- **Coordination.** Claims, leases, compare-and-swap and fencing stay on the store's contracts
  (#338). Correctness never depends on an evictable cache, so no key-value store is used for it.
- **Reconsider when** any of these holds on the reference machine: projection rebuild after
  loss exceeds 5 s at large scale; a cold history page exceeds 100 ms; or several daemons must
  share a derived cache (multi-daemon control-plane writes are not supported, #339). Any key-value
  cache adopted then must be rebuildable from SQLite and tested after deletion, as the
  `projectionRebuild` workload already does for the current cache.

### SQLite's write-ahead log while a snapshot is pinned: a recorded limit

Under the daemon read patterns benchmarked, the log file peaks at 4 to 16 MB. While a reader holds
a snapshot open, the log cannot start over and grows for as long as writes continue;
`walLimitBytes` only sets the size kept after it does start over, not a ceiling on the peak. The
synthetic `pinnedSnapshot` phase (a reader on another connection holding 100 ms snapshots with no
pause) shows the scale of it: 1.1 GB in 20 s at the large scale's append rate. That figure is an
illustration of the mechanism, **not a disk budget for backups**: a supported
`orrery store sqlite backup` pins the log for the length of its `VACUUM INTO`, and how far the log
grows then depends on the backup's length and the write rate at the time, which no workload here
measures (see the [SQLite guide, Engine and settings: Checkpoints](../storage/sqlite-metadata.md#engine-and-settings)).
This is SQLite's documented behaviour, not a defect, and is recorded as an operating limit.

**Reconsider when** a backup-during-writes workload is added and shows the log growing past what
a host can spare, or an Orrery component or supported tool starts reading the store from another
process for longer than the idle window at a time. The remedy then is a restart checkpoint once
the log passes `walLimitBytes` (waiting for readers, never on the write path), or bounding a
backup's snapshot, scoped as its own change.

## Consequences

- No new production dependency, service or recovery path. Backup, restore and verify remain
  one SQLite file plus the store's existing file trees.
- The benchmark keeps running on every store change on `main`, so a regression against these
  budgets is visible without anyone running it; the budgets are the comparison line.
- Adopting a graph or key-value store later is new, separately scoped work with its own
  owner and prerequisites, started only by one of the triggers above.

## Limitations

- One hosted reference machine; no fsync-latency attribution, and the OS page cache is not
  dropped for cold reads (`docs/performance/store-workloads/README.md`).
- Concurrent writers are handles in one process; cross-process exclusion is proven by the store
  tests, not timed.
- Recovery time after a kill is not timed, and power loss is not tested here: the durability
  evidence is process-kill tests only. A timed reopen-after-kill workload is a follow-up for the
  benchmark.

## What this does not show

- **No equivalent graph or key-value prototype was compared.** The `memory` backend runs Orrery's
  existing projection over RAM storage; it is not a graph or key-value design and not an upper
  bound on one.
- **The budgets postdate the baseline.** They were written after the SQLite and file numbers were
  seen.

So this ADR supports keeping SQLite and **deferring** the alternatives on measured headroom. It
does not show that equivalent prototypes were compared under budgets recorded beforehand.

**Criterion narrowed (2026-11-23).** The project owner accepted closing #341 on this narrower
basis: SQLite stays, graph and key-value stores are deferred on measured SQLite headroom, with the
triggers above. If a trigger fires, the comparison is done then, with graph and key-value
prototypes that use their own traversal and indexing, measured against these budgets.
