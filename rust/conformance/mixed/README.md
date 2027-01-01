# One store, two kinds of daemon

A person switches the `rust-daemon` flag on and off, two daemons run in one workspace, and the TypeScript
command line works beside a Rust daemon. `../mixed.mjs` plays all of that on one store.

```sh
node rust/conformance/mixed.mjs --dir /tmp/mixed                          # every story, begun by each of the two
node rust/conformance/mixed.mjs --dir /tmp/mixed two-turns two-takeover   # some of them
node rust/conformance/mixed.mjs --legs node,rust,rust two-visits          # another cast
node rust/conformance/mixed.mjs --against node --times 3                  # TypeScript in every leg: must be equal
```

A **story** is a file `../compare/scenarios/two-*.mjs`. It starts several daemons, one after the other or side
by side, and `../compare.mjs` plays it like any other scenario, with one kind of daemon in every part.

A **leg** is one start of a daemon. The **cast** says which kind plays it: `node,rust` gives the odd legs to
TypeScript and the even ones to Rust, for as many legs as the story has. Without `--legs` each story is
played with `node,rust` and with `rust,node`, so whatever one daemon does to the other is seen from both sides.
The command line is TypeScript always.

Each play is compared with the same legs played by TypeScript alone: every answer, output and exit, and every
file, as `../compare/transcript.mjs` compares them. A difference names the leg and who played it. The program
fails, and never passes, when

- something differs;
- a Rust leg cannot do its part yet, and the story cannot go on;
- the Rust daemon says that it goes without something, or panics;
- a leg cast as Rust did not become the Rust daemon: that is an error, and no result.

## The stories

| Story | What holds between the daemons |
| --- | --- |
| `two-visits`, `two-visits-sqlite` | Runs, artifacts and credentials that one wrote and the other reads, as different principals |
| `two-readers` | One daemon is asked about a run, and watches it, while the other drives it |
| `two-turns` | Runs from daemon to daemon: at a gate, with an agent at work, with a secret; ended by signals and killed |
| `two-records` | Credentials, phones, drafts, memory, hooks and their journal, views, threads |
| `two-daemons` | Two at once: plans, claims, configuration, credentials; nobody writes over the other |
| `two-leases` | Who drives a run: what the other daemon and the command line are told, and both answering one gate |
| `two-broken` | A lease broken with `orrery leases break --force` under a daemon that lives |
| `two-takeover` | A daemon killed in a turn, at a gate and in the middle of an answer |
| `two-keys` | Keyed admissions: one key is one run, also when a daemon dies between the run and the receipt |
| `two-holders` | A daemon stopped, or killed, with a lock in its hands; journals cut off in the middle |
| `two-locks` | Locks of plans, claims and the configuration: waited for, and taken over from the dead |
| `two-starts` | Starting where a lock is held or left, or the store is being switched |
| `two-windows` | The app's update window: who may start, work and end while it closes, and who keeps it from closing |
| `two-sqlite` | Converting to SQLite, two daemons on it, and going back to files |
| `two-cli`, `two-cli-submit`, `two-cli-plan`, `two-cli-store` | The command line beside a daemon |
| `two-demo` | The whole demo beside a daemon that is asked all the while |

## Writing one

`hands.mjs` holds what these stories need and a daemon does not offer:

- `steady(transcript)` first. It spells process ids so that they are paired like other new ids. A lease or a
  refusal that names the wrong process is then a difference. It also puts what a daemon logged in order run by
  run, and leaves out what each daemon logs about its sweep every five seconds.
- `trapLock(path)` holds a lock and tells when a daemon comes for it, which then stands still with all that it
  holds itself. `stallUnder(lock, file, …)` stops a daemon at the moment when it holds a lock. Both work with any
  daemon that keeps the protocol of [docs/storage/file-locks.md](../../../docs/storage/file-locks.md), because
  all they use is a named pipe where it reads a file.
- `holdLock(path)` is the TypeScript's own lock, `leaveLock(path, …)` one that a dead holder left.
- `patient(daemon)` asks for a keyed admission again while the catalog of admissions is locked. It waits only a
  tenth of a second for that lock, and the sweep of any daemon may have it.
- `clearDeadWriters(workspace)` counts and removes what killed daemons left in the registry of writers.

Starting a daemon makes a new token for the local owner and ends the one before. Ask the older of two daemons
with the newer one's token: `first.call(method, params, { as: second.token })`.

A daemon says that it listens a moment before it heeds signals. Have it answer something before you stop it.

Two daemons that wait for one lock, two runs side by side, and whatever has a deadline end in another order on a
busy machine. `orrery runs` and `search` without a run go by id, and the ids of runs made with a key are random.

Let only one of two daemons write to a run or to a plan at a time, unless who comes first is the question:
the order of two writers is a matter of speed.
