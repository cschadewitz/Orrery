# The TypeScript suites against the Rust daemon

Everything that starts a daemon is a test of the Rust one too. [`ledger.toml`](ledger.toml) names every
such suite and whether it passes; `run.mjs` runs them and writes the results down.

```sh
pnpm run build && (cd rust && cargo build -p orrery-daemon --features faults)
node rust/conformance/run.mjs summary                      # where the port stands
node rust/conformance/run.mjs list --piece SERVER          # one piece's suites
node rust/conformance/run.mjs run --piece SERVER           # run them with the Rust daemon
node rust/conformance/run.mjs run --record packages/cli/test/peers-presence-2254.test.ts
node rust/conformance/run.mjs run --impl node <file>       # the same suite on the TypeScript daemon
```

The `faults` feature lets a test stop the daemon where it holds a file lock. No released program has it, and
one test, R04 of mcp-operator-production-recovery, fails without it.

A suite whose tests need something no machine here has (`needs`, such as a paid key) is named and left out
unless you name it. On Windows and macOS add `--beside`: the ledger's numbers are Linux's, so each suite runs with
both daemons there ([`systems.md`](systems.md)). So are the suites with separate machines (`needs = "docker"`) where no Docker answers; they
also need `pnpm run build`, for the server bundle the machines get. The suites of the app's Linux package
(`needs = "the installed app"`) need that package, built with `--rust-daemon`
(`node packages/app/scripts/build-daemon.js --rust-daemon <program>` for its `build:daemon`), and an account that is
not root: `packages/app/test/native-linux/README.md` has the rest, and `ORRERY_NATIVE_EXECUTABLE` names a package that is
unpacked and not installed. If that account did not install `node_modules`, set
`pnpm_config_verify_deps_before_run=false`, or pnpm wants to install them again, and let it write to `test-results`.
`visual-sweep.spec.ts`, every screen of that app, also wants the demo's data (`node tools/demo-seed/build.mjs`) and a
folder for its pictures (`SWEEP_OUT`). The suite of the app for macOS (`needs = "the installed Mac app"`) wants it in
Applications, built the same way: `packages/app/test/native-mac/README.md`. `--share 2/4` runs the second quarter, for several machines, and `--lane 1/2` half of that, for two runs beside each other on one: `.github/workflows/rust-daemon.yml`
runs everything that way.

A suite passes when every test that passes on the TypeScript daemon passes on the Rust one. `node` in the
ledger is that number, so a test that is skipped or lost counts as a failure. A suite whose daemon reached a
`todo!` is `stopped`, even if its tests passed, and `waits_for` names each one with its piece. `summary` ends
with those, the ones that stop most suites first.

## What a daemon keeps

`node rust/conformance/soak.mjs` does the same work over and over (connections, requests cut off half way, reads,
runs, questions, cancels, pages, watches, phones) and prints the daemon's memory, open files, threads and child
processes after each batch; `--impl node` does it to the TypeScript daemon. A figure that keeps growing by the same amount is a leak.

`node rust/conformance/storm.mjs` lets 24 clients at once ask every method what `--seed` makes up, some of them gone
before their answer, while runs start, ask and end. The daemon must answer each request, must not panic and must stop when
told to; then both daemons must read the same from the store that is left. It lists what was answered INTERNAL.

## How a suite reaches its daemon

| `how` | Meaning |
| --- | --- |
| `process` | The suite starts `orrery serve` as a program, or calls the `serve` command. |
| `browser` | A Playwright project whose fixture does. |
| `script` | A Python or Node script that does; `command` runs it. |
| `inside` | The suite calls `startDaemon` with objects no other program can hold. Its Rust tests stand for it, and its state here is the port map's. |

## A pair of both

People update one machine at a time, so a TypeScript daemon delegates to a Rust one and the other way round.
`--lead rust` makes the daemon that leads in a suite with several the Rust one, and the others TypeScript;
`--lead node` turns that round. `LEADS` in `program.mjs` names the ones that lead.

```sh
node rust/conformance/run.mjs run --lead node packages/cli/test/delegation-883.test.ts
```

They may also update a machine while work that one gave the other still runs. `delegation-takeover.mjs` does that:
two machines over SSH, and at a question or in the middle of the agent's turn one of them, or both, stops or is
killed and starts again as the other language's daemon. A person then does what the recovery panel offers. What
the panel says, the events of both runs and the end must be those of TypeScript daemons that only restart.

```sh
node rust/conformance/delegation-takeover.mjs                      # every case, under four minutes
node rust/conformance/delegation-takeover.mjs question-parent      # some
```

## Which daemon really ran

A suite whose daemon was the TypeScript one after all would pass and prove nothing. So:

- `starts.mjs` runs in each test process and gives every `orrery serve` it starts the switch
  (`ORRERY_DAEMON_IMPL`, `ORRERY_DAEMON_BIN` and the `rust-daemon` flag), whatever environment the
  fixture chose.
- `ORRERY_DAEMON_BIN` is a small script that notes the suite's name and becomes the real program. A suite
  that never got there fails. (Windows has no such scripts: [`systems.md`](systems.md) says what stands for it.)
- While suites run, `program.mjs` looks for `orrery serve` processes that stay TypeScript, over SSH too,
  and fails the suite they belong to. On other systems the command line itself says so (`serve-witness.mjs`).
- `compare.mjs` stops with an error, not a result, when one `serve` of its right side did not go through
  that script. A command line built before the switch existed would ignore it and be compared with itself.
- Both ask `tsc -b --dry` first, and stop when `dist` is older than the sources.

## Suites that no program can serve

A suite that calls `startDaemon` or `serve` as a function hands it objects of its own: fakes, clocks,
stores. Nothing can bridge that to another program, so the ledger calls it `inside` and it is never counted
as passing with the Rust daemon. Its Rust port stands for it, and the scenarios below ask the same methods
over the wire. `node rust/conformance/run.mjs inside` prints the list, with what stands for each suite, from
`rust/port-map/` or from `stands` in the ledger.

## Adding a suite

`node rust/conformance/run.mjs check` finds test files that start a daemon and are missing from the
ledger. Add a table by hand with `file`, `how` and `rust = "untried"`, then record both daemons.

# Both daemons side by side

`compare.mjs` sends the same requests to the TypeScript and the Rust daemon, each on its own copy of one
store, and shows every difference: status, headers, answers, pushed messages, output, exit, and each file
they leave behind, encrypted records included.

```sh
node rust/conformance/compare.mjs --dir /tmp/compare first-light     # does it serve at all?
node rust/conformance/compare.mjs --dir /tmp/compare reads refusals  # what you are working on
node rust/conformance/compare.mjs --dir /tmp/compare                 # everything
node rust/conformance/compare.mjs --against node                     # TypeScript against itself
node rust/conformance/compare.mjs --orders reads                     # which objects have their keys in another order
node rust/conformance/compare.mjs --sqlite work                      # on a store in SQLite
```

With `--dir` the demo store is made once and kept (it takes half a minute), and the transcripts of both
daemons stay there as JSON. A `todo!` the Rust daemon reached is named, with its piece.

With `--sqlite` both get a store that `orrery store sqlite convert` has made, and what is in its database at the
end is compared as the files it stands for: each run's log, each plan's journal, and the other tables row by row.
A scenario that needs a store in files says why (`export const inFiles`) and is left out.

A real agent tells about its session (its commands, options, title and usage) when it gets to it, so whether a run's
log has that, and where, is up to the agent's speed. A scenario with one says so (`export const asides`). Where two
plays differ in nothing else (`compare/asides.mjs`), one daemon after the other plays again, up to four times, and all
is compared again. An update that says something else, a wrong number, or anything else that differs as well, is a
difference at once.

One of them no repeat can settle: the list of commands that OpenCode sends right after it has answered `session/new`, while
a step begins to listen. So two plays of `opencode` alone (`export const openings`) that still differ after the repeats,
and in nothing but such lists, are neither the same nor a failure. The comparison says
`matched with documented opening-command variance`, how many lists more each has, how many each play has heard and all
that differs, and keeps a receipt. Such a list must be the first that was heard of the very session that was opened new, the
two plays may have three at most between them, and all else must be the same, each number and each other update at its
place included.
Whether a daemon hears such a list at all, two such plays do not tell. So the comparison says that only where
`acp-openings` is the same, and plays it first if it has not yet: there a scripted agent sends the list too early and in
time, and both daemons must have the one that came in time.

With `--receipts <path>` what each two plays that did not agree have done stays there, also where the next ones do. A play
may hold credentials anywhere, so a receipt has only known words and numbers (`compare/receipts.mjs`): the events of each
run, where the plays differ, and which texts are the same. GitHub keeps those of the real agents for 30 days.

Values that are new on each run (ids, times, ports, tokens, hashes made of them) are not ignored: a new
value is paired with its twin from the other daemon, and each must then appear exactly where the other does.

A scenario is a file in `compare/scenarios/`. Add one for whatever you port. It exports one of these:

- `run(daemon)`: the daemon serves, and you ask it with `daemon.call`, `http`, `socket` and `until`.
  Use `must` for a call that the rest needs: a scenario that is refused early compares nothing.
  `args` and `env` are for `orrery serve`.
- `session(session)`: you start daemons yourself. `session.start({ args, env, through })` gives a daemon as
  above, `through` being a program that starts it and becomes it, such as a shell with another umask;
  `session.attempt(step, args, { env, before })` records a `serve` that should refuse to start (`before`:
  the command line refuses the arguments itself, before it starts either daemon), and
  `session.cli(args, env)` runs another `orrery` command, always the TypeScript one, on the same workspace.

Each scenario says how long it took. One that takes a minute and a half or more has a line in `MINUTES` of
`compare.mjs`: CI deals the scenarios out to several machines by it.

`damaged-store` damages one file of each kind in the store in one of five ways (empty, cut off, zeros at the end,
gone, something else). `DAMAGE_SEED=1` to `4` turn the ways round, so five runs play every damage of every kind.

`dashboard-lan` and `wire-dashboard-lan` need a private address of this machine. Where there is none, as in a container, a network
namespace gives one (Linux, as root, with `iproute2`):

```sh
unshare -n sh -c 'ip link set lo up && ip link add lan0 type veth peer name lan1 && ip link set lan1 up &&
  ip addr add 192.168.77.2/24 dev lan0 && ip link set lan0 up && exec "$@"' sh \
  node rust/conformance/compare.mjs dashboard-lan
```

`tailnet-ingress` needs `compare/tailscale/tailscale` at `/usr/bin/tailscale`, where the daemon asks Tailscale what it
is. It says what the scenario wants it to say, and with a real Tailscale there the scenario is not played. In a mount
namespace of its own the stand-in is there for this command alone (Linux, as root):

```sh
unshare -m sh -c 'mount -t overlay overlay -o lowerdir="$PWD/rust/conformance/compare/tailscale:/usr/bin" /usr/bin &&
  exec "$@"' sh node rust/conformance/compare.mjs tailnet-ingress
```

The suite `dashboard-member-kinds-2014` wants the same stand-in there: its own is at a place that it can tell only the
TypeScript daemon, and the one at the fixed path leads the Rust daemon to it. Its second test wants the published 0.10.0
server, unpacked, in `ORRERY_OLDER_SERVER_BUNDLE`. The job `suites` of `rust-daemon.yml` has both, and runs it by name.

`ssh-hosts` and `plugin-hosts` sign in to an `sshd` of their own on this machine, so they need `/usr/sbin/sshd`
(`openssh-server`; as root also the directory `/run/sshd`). A scenario lists such files as `programs`, and variables
that name a program as `needs`: it is not played where one is missing. `claude-code` and `codex-code` run the real
Claude Code and the real Codex against a model of their own, with no account, and `claude-handover` and `codex-handover`
let one daemon go on with what such an agent did in the other: the variables are those of the TypeScript suites. The job
`agents` of `rust-daemon.yml` plays these four.

Install `bubblewrap` and `socat` too. The end of a hook's program is verified in a sandbox, and without one no gate
passes and no delivery is tried again: `runs-hooked` is not played then, and the other scenarios with hooks compare
little more than that refusal.

`claude-left-running` (Linux) kills a daemon while the stand-in Claude Code works: the next one, which may be the
other, has to stop it before it serves, and to leave alone what is another's. It also cancels one that starts programs.

`dashboard-random`, `devices-random` and `evals-random` make their requests up (`chance.mjs`): good ones, with some of what the
daemon looks at replaced. They are the same ones each time. `ORRERY_COMPARE_SEED=2` makes up others: play some after
a change to the dashboard's gate, to pairing, to what a phone may do or to evals.

`evals-cuts` cuts the journal of an experiment, and the log of a trial's run, after each of their events, and lets a
daemon go on from there: play it after a change to what runs experiments or keeps them.

`dry-runs-random` makes up workflows and what their agents, commands and people would answer, and plays each as a dry
run. `ORRERY_COMPARE_SEED` works there too, and `DRY_RUNS=200` plays that many instead of 40.

`permissions-random` and `judge-random` make up the rules of agents, the file of standing grants, what the agents ask and
what people or a judge answer. `PERMISSIONS_SEED` and `JUDGE_SEED` make up others, `PERMISSIONS=50` and `JUDGE_RUNS=50`
play that many runs. `claude-made-up` has `MADE_UP_SEED` and `MADE_UP_RUNS` for what its Claude Code does, and
`MADE_UP_RULES=2` gives its agents rules that are made up as well. Play some after a change to permissions.

`phone-alerts` has a push relay of its own (`relay.mjs`), and takes about four minutes with each daemon: a gate
waits a minute before a phone hears of it.

`phones-handover` and `dashboard-lan` also let one daemon go on with what the other left: pairings half done,
commands, alerts on their way, the certificate for the local network.

`opencode`, `copilot-cli`, `cline`, `gemini-cli` and `pi` play the real agents over ACP, with a stand-in for their
model. Each is left out where the variable is not set that names its program (`needs`). The first three have to be the
versions that Orrery has verified, the others those it has qualified:

```sh
npm install --prefix /tmp/agents --no-save --ignore-scripts \
  opencode-linux-x64@1.19.4 @github/copilot-linux-x64@1.0.114 @cline/cli-linux-x64@3.0.75 \
  @google/gemini-cli@0.70.0 pi-acp@0.0.35 @earendil-works/pi-coding-agent@1.6.0
at=/tmp/agents/node_modules
export ORRERY_OPENCODE_BIN=$at/opencode-linux-x64/bin/opencode ORRERY_COPILOT_CLI=$at/@github/copilot-linux-x64/copilot
export ORRERY_CLINE_BIN=$at/@cline/cli-linux-x64/bin/cline ORRERY_GEMINI_CLI=$at/@google/gemini-cli/bundle/gemini.js
export ORRERY_PI_ACP=$at/pi-acp/dist/index.js ORRERY_PI=$at/.bin/pi
node rust/conformance/compare.mjs opencode copilot-cli cline gemini-cli pi
```

The same variables have `cargo test -p orrery-acp acceptance` try the port against them.

`prepare(workspace, home)` can change the store and the configuration before either. A scenario must first be the
same with `--against node`; if it is not, it does something that depends on speed. Make the scenario
steady first (one branch at a time, a wait for a state instead of a moment). Where the TypeScript daemon
itself has no fixed order, `workspace.mjs` compares without it, and says why: hook deliveries, and the notes
of what an agent was allowed.

# Both languages on one store at the same time

A command line and a daemon, or two daemons, may write one store without knowing which language the other is
written in. `shared-store.mjs` runs two TypeScript and two Rust processes together: appends to the same logs,
conditional writes to one document, claims and leases that only one may hold, processes killed while they hold
a lock or append, and the announcements of who has the store open. Then both languages must read the same.

```sh
(cd rust && cargo build -p orrery-store --example shared_store)
node --import tsx rust/conformance/shared-store.mjs                # every job, about 25 seconds
node --import tsx rust/conformance/shared-store.mjs claims torn    # some
node --import tsx rust/conformance/shared-store.mjs --only node    # TypeScript alone: must pass too
```

`torn` may clear a lock by hand. A process killed after it made a lock and before it wrote its name leaves one
that neither language takes, on purpose: nothing says that its owner is gone.

# One language goes on where the other died

Feedback triggers write a payload, a journal, a batch, a claim, a run, a push and a comment, and a daemon may
die between any two. `feedback-takeover.mjs` kills a daemon of one language at each of the points of
`packages/cli/test/feedback-failure-matrix-1852.test.ts` and lets one of the other language go on over the
same store, in both directions. The lane, the pushes, the comments and the outbox must then be what that test
expects, both languages must read the same, and every file, record and commit must be what two TypeScript
daemons leave at the same point. `rounds` has no crash: the languages take turns with one pull request.

```sh
node --import tsx rust/conformance/feedback-takeover.mjs                         # everything, about 6 minutes
node --import tsx rust/conformance/feedback-takeover.mjs after-push rounds       # some
node --import tsx rust/conformance/feedback-takeover.mjs --first node            # only a TypeScript daemon dies
node --import tsx rust/conformance/feedback-takeover.mjs --first node --second node  # TypeScript alone: must pass
```

It needs Linux with bubblewrap, because a push needs bound verify inputs. The Rust daemon is the test program
of `orrery-daemon`'s `feedback` suite, which cargo builds first; `--bin` takes a built one. A world that failed
is kept, and its place is printed.

The fields of a type may be in another order in a file that Rust wrote; `--orders` lists them. The entries of
a map may not, and every document must be written as `JSON.stringify` writes it.

# Runs go on when the flag changes

A person may turn `rust-daemon` on, or off again, in the middle of work. `runs-takeover.mjs` starts work on
`orrery serve` of one language, waits until the run's events say that it is at the point of the case, ends the
daemon with SIGKILL and, in a second pass, with SIGTERM, and serves the same store with the other language. A
client then reads the runs, answers, resumes and cancels as a person would. The answers, both daemons' output
and every file (after the first daemon and at the end) must be what two TypeScript daemons make of the same case.

| Case                                     | What is in the middle                                                                |
| ---------------------------------------- | ------------------------------------------------------------------------------------ |
| `agent turn`, `follow-up`                | an agent's turn; a second turn for a deliverable that was not written                |
| `question`, `sealed inputs`              | a run that waits for a person; launch inputs that are kept encrypted                 |
| `loop`, `parallel items`, `child run`    | items that are done, begun and not begun; a child run in an agent's turn             |
| `queue`, `cancel`                        | a run that waits for a session of its agent; a cancel that the agent does not obey   |
| `program`, `worktree`                    | a request in three pieces, the first done; the same with git worktrees               |
| `hook retry`, `hook under way`, `hook repaired` | a hook, a process of its own: waits for its next attempt; runs; is replaced and sent again |
| `retry keys`, `answered as it dies`      | runs, requests and answers with a retry key, sent again; a continuation under way    |
| `checkpoint`                             | a failed run that starts again from a good step                                      |
| `client's cursor`                        | a client that watched the run over a socket                                          |
| `an agent that listens`, `messages half read` | an agent that waits for another's message; messages that were read, not read, taken back |
| `notes in memory`, `a request to learn from` | notes that three daemons write, pin and forget; an agent that reads a request's record   |
| `saved views`                            | views that three daemons save, revise, show and delete, with their comments          |
| `changed over and over`                  | one run through five daemons, of alternating languages                               |
| `two at once`                            | the first daemon goes on while the second serves, and ends later                     |

```sh
node rust/conformance/runs-takeover.mjs                              # everything, both ways, about 18 minutes
node rust/conformance/runs-takeover.mjs queue "agent turn"           # some
node rust/conformance/runs-takeover.mjs --first node                 # only from TypeScript to Rust
node rust/conformance/runs-takeover.mjs --first node --second node   # TypeScript alone: must pass
node rust/conformance/runs-takeover.mjs --signal SIGTERM --dir /tmp/runs  # one signal; keeps the stores and transcripts
```

It needs `npx tsc -b tsconfig.build.json` and `cargo build -p orrery-daemon`, no network and no real agent.
`hook retry` and `hook repaired` also need bubblewrap: without it no hook's end is verified, and none is tried again.
The cases are in `runs-takeover/cases.mjs` and, for what is kept beside the runs, `runs-takeover/kept.mjs`.
`runs-takeover/order.mjs` lists what is left to speed or to random ids, and so has another order in each play.
What outlives a killed daemon (an agent in its turn) is counted, compared and stopped, so that no agent of the
first daemon writes while the second one goes on.

`workflows-handover.mjs` does the same with workflows made up at random (rust/vectors/engine/workflows.mjs), without
a daemon: each call of a run (start, run, answer, review, resume, recovery) is made by a process of its own, of
the TypeScript engine or of the Rust one, over a store in files or in SQLite. Two of three stories have a process
that dies at one of its events. The runs must be those that TypeScript processes alone make, and so must all that the
agents were asked. Where two branches race for the disk, one of a few plays must be the same.

```sh
(cd rust && cargo test -p orrery-engine --test made_up --no-run)                 # says which program it built
node --import tsx rust/conformance/workflows-handover.mjs --bin rust/<that program>  # 100 stories, about a minute
node --import tsx rust/conformance/workflows-handover.mjs --bin rust/<that program> --from 1000 --group binary
```

# How fast both daemons are

`speed.mjs` measures both daemons in turn on copies of one store: the start, the stop, the reads a client
makes most (one at a time and 16 at once), runs of twenty steps, and the memory after each.

```sh
(cd rust && cargo build --release -p orrery-daemon)      # a debug build says nothing about speed
node rust/conformance/speed.mjs --dir /tmp/speed         # three rounds, medians
```

Both daemons take longer for each request and step the more runs a store has (#408). `--history 10,1000` measures
on a store with 10 finished runs and then on one with 1,000. A daemon would need days to make thousands, so it makes
ten and `speed/history.mjs` copies those, each copy with ids, times, encrypted records and proofs of its own. At 100
runs the daemons were as fast on copies as on runs they had made; longer histories were not compared. The copies have
no record in the journal of retried commands, and are all runs of one small workflow.

Each measure ends after two minutes (`--patience`), since on a long history one listing of the runs can take longer.
The table says what was cut short, and has a ratio only where every round of both daemons completed. The file of
`--json` has for each round whether a measure completed, how long it took and how much was done in it.
`node --test rust/conformance/speed/speed.test.mjs` tries this on a daemon that stops answering. The daemons take
turns at being first, and the file says which was. The store is a fresh copy each time, but the machine still has
some of its files in memory: these are not the times of a cold machine.

With `--load 1,8,24` it measures agents that stream side by side instead, here one, then 8 and then 24, each in a run
of its own, while four apps watch all runs and read one every five seconds. The agents (`speed/agent.mjs`) ask no
model. They write at a pace of their own, however slow the daemon is, and say in each tool call when it was sent, so
the table can say how old an update is once an app has it. The apps' figures are of the 30 seconds (`--steady`) after
the last agent has begun to stream. Where not all do so in two minutes, or one app misses an update, there is no ratio.

`long.mjs --minutes 240` has both daemons work steadily at the same time for hours, each on a store of its own, and
reads what they hold at rest every ten minutes. Their stores grow meanwhile, and memory with them, so at the end a new
daemon is started on each store and works until its first reading: only what grew and what the new one does not hold
is called kept. In less than an hour a daemon still warms up, so a shorter run says nothing about leaks. `growth.mjs` does
one thing at a time more often, and finds a smaller leak.

`.github/workflows/daemon-speed.yml` does all this every Thursday, for each release candidate and release, and when
you start it by hand: 10, 100, 1,000 and 5,000 runs and up to 24 agents on Linux, shorter histories and up to 8
agents on Windows and macOS, and four hours of steady work on Linux. Its tables are in the run's summary. The machines
at GitHub differ from week to week, so follow the last column, Rust / TypeScript, and not the times.

It is not a test: it has no limit that a build must keep, because the numbers are the machine's as much as
the daemon's. The start includes the `orrery` command, which is a Node program for both.

# When the machine fails the daemon

A disk fills up, a file system turns read-only, somebody deletes a directory. `faults.mjs` makes such a
trouble under `orrery serve` of one language while a client starts, answers, cancels, configures and publishes,
ends the trouble, and asks for the same once more. Then a daemon of the other language serves what is left,
reads every run and starts a new one. The answers, both daemons' output and every file (after the first daemon
and at the end) must be what two TypeScript daemons make of the same case.

| Case                                                 | What goes wrong                                                          |
| ---------------------------------------------------- | ------------------------------------------------------------------------ |
| `full: …`                                            | no room at all when a person starts, answers, cancels, reads, applies or publishes |
| `full: an agent's turn`, `full for a while`          | no room when an agent's turn ends; for longer than a lease lasts         |
| `full: its own log`                                  | no room for the daemon's own log, which is a file on the same disk       |
| `room for <n>: a new run`, `room for <n>: an answer` | room for so many more pages of 4 KB, so that another write fails each time |
| `room for little: other stores`                      | the same for a draft, a note, grants and a phone's pairing               |
| `a torn line`, `a small file limit`                  | room for the first bytes of a run's next event; no file may grow (`RLIMIT_FSIZE`) |
| `read-only`                                          | the store's file system is mounted read-only, and writable again         |
| `a file it may not read`                             | a run's log belongs to another account for a while                       |
| `few descriptors`, `no more processes`               | clients hold every descriptor; the account may start no process          |
| `no agent program`                                   | the agent's program is not there                                         |
| `a deleted directory`, `a deleted key`               | directories of the store are deleted while the daemon serves             |
| `the clock`                                          | the clock goes an hour forward, two back and an hour forward             |

```sh
node rust/conformance/faults.mjs                                   # everything, about 30 minutes
node rust/conformance/faults.mjs "a torn line" "full: an answer"   # some
node rust/conformance/faults.mjs --only node                       # TypeScript alone: must pass
node rust/conformance/faults.mjs --dir /tmp/faults                 # keeps the transcripts
```

It needs Linux and root, `npx tsc -b tsconfig.build.json` and `cargo build -p orrery-daemon`. Each disk is a
file system of 64 MB in memory, in a mount namespace that ends with the program; no limit and no clock but the
daemon's own is changed. `the clock` also needs `faketime` (Debian and Ubuntu have it) and is left out without it.

A lock whose holder found no room to write who it is stays, in both languages, until a person clears it
(`docs/storage/file-locks.md`). The cases say which locks are left and clear them. Beyond the comparison, a
case fails in either language when a run or an answer that a daemon acknowledged is gone, a log keeps a line that
nobody can read, or a lock is still held at the end.

# A daemon that runs for weeks

Where `soak.mjs` shows what one daemon keeps, `growth.mjs` compares the two. It has `orrery serve` do the same
thing again and again, each time from its beginning to its end, and looks after some of the rounds at what the
daemon holds: memory (`RssAnon`), descriptors, threads, TCP connections, child processes and their memory
(`helpers`: the Rust daemon runs plugins in a process of its own), all from `/proc`, and the files and bytes
of the store. After a warm-up of a quarter of the rounds nothing may grow by more than noise that does not
grow in the TypeScript daemon too, and the store may grow no faster than there. An idle daemon is watched for
a minute: its CPU time, how often it wakes, and what it writes.

| Load                                                      | What is done                                                        |
| --------------------------------------------------------- | ------------------------------------------------------------------- |
| `connections of their own`, `kept connections`            | every read, over a connection for each call and over kept ones      |
| `watching clients`, `cut sockets`, `deaf clients`         | sockets that subscribe to all there is and close, break, never read |
| `clients that leave`, `refusals`                          | requests given up at any point; bad tokens, bodies, paths, methods  |
| `agent runs`, `cancelled turns`, `failed runs`            | runs to their end, cancelled in a turn, failed and resumed          |
| `answered questions`, `worktrees`, `composed runs`        | runs that wait for a person, in git worktrees, with child runs      |
| `hooks`, `configuration`, `drafts`, `memory`, `peers`     | deliveries, changes applied, drafts, notes, agents that write to each other |
| `triggers`, `views`, `dashboard`, `coordinator`           | reads, views, browsers with streams, threads with turns             |
| `plugin steps`, `plugin places`                           | a plugin's steps, gates and observers; its machine, places, answers |
| `idle`                                                    | nothing                                                             |

```sh
node rust/conformance/growth.mjs                                       # everything, 10 to 12 minutes
node rust/conformance/growth.mjs "cut sockets" idle                    # some
node rust/conformance/growth.mjs hooks --impl rust --rounds 200        # one language, for a small growth
```

A round of the loads with runs takes seconds, so they do few: a descriptor or a process that is left behind in each
is found, a few kilobytes are not. More rounds find those. Memory then grows until the caches are full, which hold
up to 256 runs, and by some hundred bytes for each run and note in the store after that; both languages do that.
So that the readings mean something, the TypeScript daemon collects its garbage before each, and the Rust daemon's
allocator keeps no freed memory for each thread (`GLIBC_TUNABLES`). It needs Linux, `npx tsc -b tsconfig.build.json`
and `cargo build -p orrery-daemon`, no network and no real agent.
