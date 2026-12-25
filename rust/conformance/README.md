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
unless you name it. So are the suites with separate machines (`needs = "docker"`) where no Docker answers; they
also need `pnpm run build`, for the server bundle the machines get. The suites of the app's Linux package
(`needs = "the installed app"`) need that package, built with `--rust-daemon`, and an account that is not root:
`packages/app/test/native-linux/README.md` has both, and `ORRERY_NATIVE_EXECUTABLE` names a package that is
unpacked and not installed. If that account did not install `node_modules`, set
`pnpm_config_verify_deps_before_run=false`, or pnpm wants to install them again. `--share 2/4` runs the second quarter, for several machines: `.github/workflows/rust-daemon.yml`
runs everything that way.

A suite passes when every test that passes on the TypeScript daemon passes on the Rust one. `node` in the
ledger is that number, so a test that is skipped or lost counts as a failure. A suite whose daemon reached a
`todo!` is `stopped`, even if its tests passed, and `waits_for` names each one with its piece. `summary` ends
with those, the ones that stop most suites first.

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
  that never got there fails.
- While suites run, `program.mjs` looks for `orrery serve` processes that stay TypeScript, over SSH too,
  and fails the suite they belong to. (Linux only.)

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
```

With `--dir` the demo store is made once and kept (it takes half a minute), and the transcripts of both
daemons stay there as JSON. A `todo!` the Rust daemon reached is named, with its piece.

Values that are new on each run (ids, times, ports, tokens, hashes made of them) are not ignored: a new
value is paired with its twin from the other daemon, and each must then appear exactly where the other does.

A scenario is a file in `compare/scenarios/`. Add one for whatever you port. It exports one of these:

- `run(daemon)`: the daemon serves, and you ask it with `daemon.call`, `http`, `socket` and `until`.
  Use `must` for a call that the rest needs: a scenario that is refused early compares nothing.
  `args` and `env` are for `orrery serve`.
- `session(session)`: you start daemons yourself. `session.start({ args, env })` gives a daemon as above,
  `session.attempt(step, args, env)` records a `serve` that should refuse to start, and
  `session.cli(args, env)` runs another `orrery` command, always the TypeScript one, on the same workspace.

`dashboard-lan` needs a private address of this machine. Where there is none, as in a container, a network
namespace gives one (Linux, as root, with `iproute2`):

```sh
unshare -n sh -c 'ip link set lo up && ip link add lan0 type veth peer name lan1 && ip link set lan1 up &&
  ip addr add 192.168.77.2/24 dev lan0 && ip link set lan0 up && exec "$@"' sh \
  node rust/conformance/compare.mjs dashboard-lan
```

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
