# Windows power-cut test (#947)

Checks that Windows store format carryover (#910) survives a power cut on NTFS: at every flush
point of the carryover's writes, and at sampled states between flushes (random subsets of the
unflushed writes, 4 KiB tears and the fixed `torn@` states). It is not an exhaustive search of
every order Windows may write in. Each run reports the phases it observed separately from those
the harness can generate. `WINDOWS_STORE_CARRYOVER` in
`packages/store/src/store-format.ts` was switched on once this passed on `main`; the probe runs
with it on explicitly, so a run still tests the design if it is ever switched off again.

It runs unattended in `.github/workflows/windows-power-cut.yml` on GitHub-hosted runners (public
repository: no cost):

| Job | What it does |
| --- | --- |
| `probe` (Windows) | Bundles `packages/cli/native-probe/power-cut-probe.ts` and `packages/daemon/native-probe/judge-budget-power-cut-probe.ts` beside the packaged first-run boundary, with `node.exe`. |
| `image` (Ubuntu) | Restores the VM image from the cache, or builds it: Windows Server 2025 Standard Evaluation (Server Core) from Microsoft's evaluation ISO (SHA-256 pinned), installed unattended under QEMU/KVM by `build-image.mjs` with `image/autounattend.xml` and `image/orrery-setup.ps1`. Rebuilt monthly. |
| `power-cut` (Ubuntu) | `run.mjs`: three boots of the VM, below. |
| `judge-budget` (Ubuntu) | `run.mjs --payload judge-budget`: the same three boots with the plain-rule judge's budget ledger (#701), see [The judge budget payload](#the-judge-budget-payload). |

## The three boots

1. **Prepare.** A fresh 1 GiB NTFS data disk on SATA (AHCI). Not NVMe: QEMU's NVMe device
   ignores the FUA bit, so a write Windows made write-through could be replayed as lost; QEMU's
   AHCI disk offers no FUA, so Windows flushes instead and every durability point is in the log. As the standard user `orrery`, the probe
   builds an older-format store and asks for carryover, which must be refused in that boot, with
   the two backup slots stamped with the boot's real `BootId`. The VM powers off.
2. **Workload.** A cold start, so a real new `BootId`. Every write and flush the guest sends to the
   data disk is logged by Linux `dm-log-writes` (QEMU's `blklogwrites` driver when the runner's
   kernel lacks it; it does not record FUA, so FUA becomes a write followed by a flush). The probe
   carries the store forward into slot 1, then makes the new format's first writes.
3. **Verify.** `write-log.mjs` chooses the states a power cut can leave: every flush point (all
   writes before a flush, none after), and random cuts between flushes (any subset of the writes
   since the last flush, FUA writes always kept, and larger plain writes sometimes torn). For each, the data disk is taken offline in the
   running guest, overwritten with that state, and brought online. Windows mounts it and replays
   its NTFS journal as it would after a real power cut. The probe then checks the invariants and
   starts the carryover again, as the next Orrery start would.

## What every state must show

- **S1.** The backup the marker names is a complete archive of the old store, byte for byte. With
  no current marker: such an archive exists as the recovery record, or the old store is exactly
  what it was (the old format intact and in charge).
- **S2.** With the marker lost but the store changed (the new format's writes on disk), a complete
  recovery record exists. The next start finishes the conversion (store unchanged) or refuses with
  `INTERRUPTED`, and never rewrites a complete archive.
- **S3.** A slot is used only after a real restart: checked in prepare (refused) and workload
  (carried).

- **Locks.** A format lock the cut left held by the interrupted start (its owner token, readable
  or torn) is cleared by the next start, which then succeeds and releases it. An **empty** lock
  directory (a cut between `mkdir` and the token's publication) names no boot, so it must be
  refused with `STORE_LOCK_TIMEOUT` and left as it was, with the store untouched; it is never
  reclaimed. Each state records the lock before and after the next start, and the report's lock
  receipt lists them. Because a cut rarely lands between those two steps, the probe also makes an
  empty lock directory on purpose on the last state and checks the refusal.

The run also fails when no state reached one of the carryover's phases (archive partly written;
archive complete but no marker; marker on disk; marker and new writes on disk), since it would
then prove too little, or when no state recovered a lock left by the interrupted start.

## The judge budget payload

`--payload judge-budget` runs `packages/daemon/native-probe/judge-budget-power-cut-probe.ts` instead
(#701: the judge's daily budget must not give back calls after a power cut on Windows). Both of
the ledger's files are on the data disk: the budget under the store and its anchor under a
`%LOCALAPPDATA%` on the same disk, so every cut catches both in one moment.

1. **Prepare** lays out the store as the app does and initializes the budget (the owner step).
2. **Workload**: one budget object, as the daemon keeps one, reserves judge calls and prints
   `{"ack":n}` as each is acknowledged. The host writes a `dm-log-writes` mark (`ack-n`) as each
   line arrives, so every write before the mark was on its way before anyone saw the
   acknowledgement. The payload needs `dm-log-writes` for that.
3. **Verify** gets, per state, how many acknowledgements came before its cut (marks wholly inside
   the state; a mark inside a random cut's window is not counted, which only makes the check
   stricter later). As the next daemon start would, a budget lock left by the cut must refuse
   every reservation (never taken over); the owner's removal lets the budget go on. Then the
   session check and one reservation: it must count on top of every acknowledged one, or refuse
   with a recognized outcome and change nothing. Each state records both ledger files' SHA-256
   (or its absence; any other read error proves nothing) before and after the reservation, and around the refused attempt under a
   held lock, and the receipt compares them; it also holds each state to the exact
   acknowledgement count the host expected.

The run fails on any failed state, or when no state counted a reservation after acknowledgements,
cut between the budget's commit and its anchor's, recovered a lock left by the cut, or followed the
last acknowledgement (`judge-receipt.mjs`).

The report carries two receipts. The **strict** one is the rule above, for every state. The
**scoped** one claims only that in the replayed states no tested next-start reservation succeeded
below the acknowledged count: a state may also pass it when NTFS itself reported damage on volume
D: inside that state's window (a corruption or repair event, captured before any scan; the scan
is recorded only as corroboration), the next start refused, and `budget.json` before and after
the attempt was affirmatively absent or a valid budget at or above the acknowledged count
(unreadable or unknown bytes prove nothing). The strict result is always reported; the job's
result follows the scoped one. Neither says anything about later starts. The report is the `judge-budget-power-cut-report`
artifact.

## Limits

- The virtual disk honours every flush. A drive that acknowledges a flush it has not done can lose
  more; no software test can cover that.
- Random cuts tear plain (non-FUA) writes larger than 4 KiB at 4 KiB granularity, as a drive cache
  may leave them; tearing inside a 4 KiB block is not simulated.
- BitLocker, OneDrive-redirected folders and vendor storage drivers are not covered.
- `Format-Volume` leaves a new volume's root owned by `NETWORK SERVICE`, which the first-run
  boundary refuses as an untrusted ancestor owner. The harness sets the root's owner to
  Administrators after formatting. That is a setup step, not a relaxation of the boundary: a
  freshly formatted data drive in real use is refused the same way until its owner is fixed.

## Running it

Dispatch the workflow (inputs: number of random cuts, seed, payload: both, carryover or judge-budget). The `power-cut-report` artifact holds
`report.json` (every state's result), `summary.md` and screenshots of failures. To repeat a run's
cuts, dispatch with its seed (in the summary).
