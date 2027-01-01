# File locks and shared volumes (#103)

The file store serializes writers with mutex directories (`withFileLock`,
`packages/store/src/file-lock.ts`). This page says which deployments those locks
support and what happens outside them.

## Supported

- **One host, one PID namespace.** Every process that writes a store (the daemon, a CLI
  command, a test harness) runs on the same machine and can see the others' process ids.
- The store directory is on a **local filesystem** of that host.

## Not supported

- **Writers on more than one host sharing a store** over NFS, SMB, a FUSE mount or any
  other shared or synced volume. Two daemons, or a daemon and a CLI command, on
  different machines must not point at the same store directory.
- **Writers in different PID namespaces** on one host (for example a container and the
  host, or two containers) sharing a store through a bind mount or volume. A container
  often has a different hostname, which is refused as below. On Linux a lock also records
  its holder's PID namespace and kernel boot, so since #103 a holder with the *same*
  hostname in another namespace is told apart and refused the same way. On platforms that
  record no namespace (Windows, macOS) it still cannot be told apart, so there this topology
  is not only unsupported but unsafe: do not run it.

Machines that work together do so through the daemon's protocol, not by sharing a store
directory: remote daemons own their own stores ([Running across machines](../MULTI-MACHINE.md)).
The SQLite backend has its own, stricter rule for the same reason: never put
`metadata.sqlite` on a network share ([SQLite metadata](sqlite-metadata.md#deployment-and-topology)).

## What a lock does with a holder it cannot judge

A lock directory holds one owner token, `owner.<pid>.<uuid>.json`, recording the
holder's `pid`, the time it took the lock (`at`) and its `host`. On Linux it also records
its liveness `domain` (kernel boot id and PID namespace) and, since #103, its `machine` (the
tag described below) and `beat`, the holder's heartbeat interval. A contender removes
the token and takes the lock only when **all** of these are true:

- the token is well formed and is the only entry in the directory;
- its `host` is this machine's hostname;
- its liveness domain, when it records one, is this process's own (#103): a holder in
  another PID namespace, or on another machine that shares this hostname, has a pid that
  means nothing here and is never probed;
- its `pid` is not a live process here.

A holder from **an earlier boot of this machine** is dead whatever its pid now names, so
after a power loss (#1197) a contender also takes the lock when the token names this host and
records a different kernel boot than this one, even if its pid has been reused by another
process or by the restarted daemon itself. The boot is the Linux boot id, recorded in the
token's liveness domain. Since #1197 the token's name also records it, with a tag for this
machine (a digest of `/etc/machine-id` and the hostname):
`owner.<pid>.<boot id>-<machine tag>-<uuid>.json`. A readable token from another boot is
cleared only when the machine it records, in its contents or else in its name, is this one;
only a token older than both is judged by its hostname alone (#103: two machines, or two
clones of one, can share a hostname). The name survives a power loss that leaves
the token's contents empty, so a torn token is cleared when its name records **this machine**
in another boot. One whose name names another machine, or no machine, is not: a different boot
id alone says only that the holder was not this boot. On Windows (#947) the boot is Windows'
boot counter `BootId`, which Windows increases on every start, and the machine tag is a digest
of `MachineGuid` and the hostname. Both are read with the registry API by the first-run
boundary's native addon (no child process, no search path). Windows tokens record no
liveness domain, so a readable token is judged by its name the same way as a torn one. When the
addon cannot establish either value, recovery from an earlier start is unavailable and the lock
fails closed as before.

An **empty lock directory** names no holder. Until 0.11 every process made one for a moment while
taking a lock, and one ended there, or while releasing it, left it for good, so a server ended
during its first start never started again (#2491). Now a lock is seen only with its owner token in it:

- A contender first makes a **claim** beside the lock, `.orrery-host-<digest>-<uuid>.lock/`, that
  already holds its token. One rename publishes it as the lock, and one rename takes a released lock
  away. What an ended process leaves of these is removed the next time a process first takes a lock
  in that directory. (A claim whose token was cut off while being written stays until the machine
  has restarted. It holds nothing up.)
- **Windows** refuses to rename a directory over another, so the rename alone is exclusive.
- **Linux and macOS** let a rename replace an empty directory, which may be an older release's that
  is about to write its token. So the lock is taken with `mkdir` first, then replaced by the claim.
  That directory is made with a mode no older release's can have: on Linux the sticky bit (`1500`),
  which a umask never adds; on macOS, which drops that bit, one that an owner who is not root may not
  search (`600`), into which an older release could not write its token. (Not one closed to writing:
  macOS lets no rename replace that.) A contender takes such an empty directory over only when no
  claim beside it belongs to a process that may be alive.

An empty lock directory **without** that mode, and any on Windows, is still never cleared: a live
older release may be about to fill it. A contender times out with `STORE_LOCK_TIMEOUT`, whose
message then says so, and it is left for a person to clear by the steps below. These still leave one:

- a process of an older release ended there;
- a process ended between removing an ended holder's token and removing its directory;
- on Windows, a process ended while releasing a lock whose token something else, such as a virus
  scanner, has kept open for 2 s, so that it is released in the old two steps;
- on Linux and macOS, one ended while taking or releasing a lock on a mounted filesystem that
  refuses to rename directories, or as root on macOS while taking one.

On a mounted filesystem that refuses to rename directories, a lock can also be left with **more than
one owner token**. Two contenders may there write a token into the same directory; each then looks,
and one that sees the other's gives way, so only one goes on. A power loss, or both being ended,
between those steps leaves both tokens. Nothing in them says which one held the lock, so it is never
cleared, even when both name ended processes: a contender times out with `STORE_LOCK_TIMEOUT`, whose
message says how many entries it found, and a person clears it by the steps under
[Recovering a lock by hand](#recovering-a-lock-by-hand).

Taking a lock on Windows never falls back to two steps: while the claim is kept open the contender
waits, and at its deadline it fails with nothing published.

`packages/store/test/interrupted-start-2491.test.ts` ends a first start before each of its file
changes and starts again, and contends one lock among this build, an older one and processes that
are being ended. It also starts with a disk that is full from each of those changes on (#2607), and
then again with space. `.github/workflows/native-interrupted-start.yml` runs it on Windows and macOS. The Windows
power-cut test checks that a token left by the interrupted start is cleared, and that an empty
directory is refused.

Only positive boot identity counts: wall-clock timestamps are never compared with the boot
time, because a clock corrected forward would make a live holder look older than the boot. So
an empty lock directory not marked as above, a torn token whose name does not record this machine and another
boot, and any lock on a platform without boot identity (neither Linux nor Windows) still fail
closed. Locks taken with `recovery: "provable"` (the config file's lock) keep the stricter rule
and are never cleared this way.

Anything else fails closed. That covers a token recording a different hostname, whatever its pid
and however old it is; a token with no `host` (written before hosts were recorded); an
empty directory not marked as above; a malformed token whose name records no earlier boot; and an older lock file. The contender keeps waiting
with backoff and, at its deadline (60 s unless the caller sets `timeoutMs`), fails with
`STORE_LOCK_TIMEOUT`. The holder's token is left exactly as it was. The age of a lock
never breaks it: `staleMs` is still accepted but has no effect.

This is only a statement about what this lock code does with a token it cannot judge:
it does not reclaim it. It is **not** a claim that an unsupported shared store is safe.
Shared-filesystem semantics (caching, rename and create atomicity, delayed visibility)
and duplicate hostnames are outside what the lock can detect, and either can still let
two writers in or damage data. Do not run a store this way.

`packages/store/test/file-lock-cross-host.test.ts` holds this behaviour in place: a
remote token with a pid that is dead here, one with a pid that happens to be alive
here, a token with no host, a lock held through the real protocol by a second
(simulated) host, and recovery only after manual removal.

## The heartbeat and what a timeout reports (#103)

While it holds a lock, a holder touches its own owner token about once a second
(`LOCK_HEARTBEAT_MS`), moving the file's modification time and nothing else. A contender
that cannot get the lock watches that time between attempts, comparing only what it sees
with what it saw before, on its own monotonic clock. It never compares the token's time
with its own wall clock, so clock skew between machines does not matter.

When the contender times out, `STORE_LOCK_TIMEOUT` carries what it saw in
`details.holder`:

| Field | Meaning |
| --- | --- |
| `where` | `here` (this hostname and PID namespace: a live pid), `other-namespace` (this hostname and boot, another PID namespace: a container), `other-machine` (this hostname, but a boot that is not provably an earlier one of this machine), `other-host` (another hostname), `unknown` (no readable token, or none naming a host) |
| `heartbeat` | `beating` (the token's time moved within the last 5 s of watching), `silent` (it stood still for at least 5 s), `not-watched` (the wait was too short to tell: many store locks wait only 100 ms), `none` (the holder does not beat: a version before #103, or no token) |
| `host`, `pid`, `token` | what the token records, when it can be read |
| `watchedMs` | how long this contender watched this token |

**This is evidence for a person, never a reason to take a lock.** No lock is cleared
because its heartbeat stopped: a holder can be paused (a stopped container, a suspended
VM, a stalled network share) and resume writing after a contender decided it was gone.
`silent` means "check this holder", not "this holder is dead". `beating` does show that
some process is still touching the token, so do not remove that lock.

## Recovering a lock by hand

A `STORE_LOCK_TIMEOUT` is **not** proof that a lock was abandoned: a live holder on
another host, in another container, or simply slow looks exactly the same. Its
`details.holder` (above) says where to look first; a `beating` holder is alive. Remove a lock
by hand only when you can do all of the following; if any holder cannot be accounted for,
stop and leave the lock in place.

1. **Account for every writer.** Positively identify every Orrery process (daemon, CLI,
   app, scripts, test harnesses) on every machine and container that can reach the store,
   confirm each one has stopped, and prevent each from restarting (disable services,
   timers and autostart) until you finish.
2. **Check it is the right lock.** Confirm the directory named in the error
   (`details.path`) is inside the store you intend to recover, and that its owner token
   names a holder you have accounted for in step 1. If it holds more than one token, read every
   `owner.*.json` in it (`host` and `pid`) and account for each. If one is empty or cannot be
   read, its holder is unknown: go on only if step 1 covers every machine that can reach the store.
3. **Take a consistent backup** of the whole store while every writer is stopped, and
   keep it until the store has run cleanly again.
4. **Move to one local owner.** Put the store on one host's local disk with a single
   owning Orrery installation, so the shared topology cannot recur.
5. Only then remove that one lock directory (nothing else in the store) and start Orrery
   on the owning host.

## Not done yet

Supporting writers across hosts or PID namespaces would need a lock whose liveness does
not depend on the local process table *and* a way to stop a paused holder from writing after
its lock was taken over. The heartbeat above tells a person which holders are alive; it is
deliberately not an age-based takeover, so shared-volume writers stay unsupported.
