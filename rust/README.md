# The Orrery daemon in Rust

`orrery-daemon` is the program behind `orrery serve`, ported from the TypeScript in `packages/`. It
speaks the same protocol, uses the same store and takes the same flags, so the command line, the app,
the dashboard page, the phone apps and other machines' daemons work with either one. It is off by
default, behind the incubating flag `rust-daemon` (#2519). [ADR 0018](../docs/adr/0018-rust-daemon.md)
says why it exists and what was decided.

## Try it

From a checkout that is installed and built (`pnpm install && pnpm run build`):

```sh
cd rust && cargo build --release -p orrery-daemon && cd ..
export ORRERY_INCUBATING=rust-daemon ORRERY_DAEMON_IMPL=rust
export ORRERY_DAEMON_BIN=$PWD/rust/target/release/orrery-daemon
orrery serve
```

`orrery serve` starts as always and then becomes the Rust program, with the same process id. Unset
`ORRERY_DAEMON_IMPL` to go back: both daemons read each other's stores. `rustup` installs the right Rust
from `rust-toolchain.toml` by itself.

Node is still needed for two things that exist only in JavaScript: the Claude Agent SDK and plugins.

## Find your way

- One TypeScript file is one Rust module of the same name: `packages/store/src/jsonl-log.ts` is
  `crates/orrery-store/src/jsonl_log.rs`. `port-map/*.toml` has the pair for every file and test.
- `port-map/layers.txt` lists the crates from the bottom up. `orrery-js` and `orrery-base` have what
  JavaScript gives for free: its numbers, dates, JSON and order of work.
- `crates/*/src/generated/` is written from the Zod schemas by [`schema-export`](schema-export/README.md).
- [`PORTING.md`](PORTING.md) has the rules the code follows. Read it before you change anything here.
- [`DIFFERENCES.md`](DIFFERENCES.md) lists what this daemon does otherwise than the TypeScript one on purpose.

## Check it

| Command | What it shows |
| --- | --- |
| `cargo test --workspace` | Each crate does what the TypeScript's tests say. Needs Node 24 and `pnpm install`. |
| `node rust/conformance/compare.mjs` | Both daemons give the same answers, messages and files to the same requests. |
| `node rust/conformance/run.mjs run` | The suites that start a daemon pass with this one ([guide](conformance/README.md)). |
| `node --import tsx rust/tools/vectors.mjs check` | The recorded answers in `vectors/` are still the TypeScript's. |
| `node rust/schema-export/main.mjs --check` | The generated types are still the schemas'. |

`.github/workflows/rust-daemon.yml` runs them. On a pull request it runs all but the comparison, on Linux, and
the crates' tests on every system. The comparison, and the suites on Windows and macOS, run in a **full round**:

- every Sunday on `main`. If one fails or is not complete, the issue labelled `rust-round` says which jobs did
  not pass and which pull requests came since the last good round. A complete good round closes it, if it tested
  the commit that failed or a later one. The nightly run adds to the issue when there was no round for eight days.
- when you start the workflow by hand, on any branch.
- on a pull request that changes `rust/` and whose newest commit has the line `Systems: all`.

Ask for one when you change what a daemon answers or writes, in either language: otherwise nobody sees a
difference before Sunday. `rust-round-reminder.yml` warns when a pull request changes the source of either daemon.

To find the pull request that made a difference, play the one scenario on both sides of it:
`node rust/conformance/compare.mjs <scenario>`.

This is for as long as `rust-daemon` is incubating and no release carries the program. Before either changes,
every pull request must have the full round again: `tools/test/rust-round.test.js` fails otherwise.

## When the TypeScript daemon changes

The TypeScript is the default and the specification, so a change starts there. Then, here:

1. `cargo xtask map drift` lists each ported file that changed, with the diff to read.
2. `node rust/schema-export/main.mjs` writes the types again if a schema changed.
3. Change the Rust, and its test.
4. `node --import tsx rust/tools/vectors.mjs record <area>` records the TypeScript's new answers.
5. Put the file's new Git blob (`git hash-object <file>`) into its entry in `port-map/`.

A pull request that leaves this out only gets a warning. The nightly run fails until it is done.
