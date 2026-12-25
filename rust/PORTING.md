# Porting the daemon to Rust

This page is for anyone porting a piece of the Orrery daemon from TypeScript to Rust. It gives the
goal, the rules every crate follows, and how to prove a piece is done. The TypeScript sources are
the specification. Where this page and the TypeScript disagree about behaviour, the TypeScript wins.

## Goal

`orrery-daemon serve` takes the place of `orrery serve`. A client, a store and a second daemon must
not be able to tell which one they are talking to.

- **Same wire.** Every method, notification, refusal, error message and version, on `/rpc`,
  `/socket`, `/session-rpc`, `/health` and `/dashboard/`.
- **Same store.** Same bytes on disk, same locks and leases, but for the order of fields below. The
  TypeScript command line and the Rust daemon work on one store at the same time.
- **Same command line.** The same flags, output lines, files, exit codes and signals as
  `orrery serve`.
- **Same platforms.** Linux and Windows on x64 and arm64, and macOS on arm64.

The command line's other commands, the app, the dashboard page and the phone apps stay as they are.
They are what the port is tested against.

### What stays in Node

Two things exist only in JavaScript, so the Rust daemon runs each in a child process and talks to it
over stdio:

| Child | Why |
| --- | --- |
| Claude Agent SDK adapter | Anthropic publishes the SDK for TypeScript and Python only |
| Plugin host | Orrery plugins are JavaScript modules their owners wrote |

Nothing else may need Node. If you think something must, ask the lead first.

## Layout

One TypeScript file becomes one Rust module with the same name in snake case, so anyone can find
the other side: `packages/store/src/jsonl-log.ts` is `crates/orrery-store/src/jsonl_log.rs`. Types
keep their names. Functions, methods and fields become snake case. Split a module that would pass
about 1,500 lines into a directory, and keep the top module's name.

`crates/*/src/lib.rs` says which piece owns the crate. `port-map/owners.txt` says who ports each
TypeScript file. Edit only what your piece owns, plus the `lib.rs` line and `Cargo.toml` entries
your module needs in a crate that belongs to another piece. For a change in another crate, ask its owner.

`port-map/crates.txt` says which crate each TypeScript file goes into, and which names live in a
lower crate than the rest of their file. `port-map/layers.txt` lists the crates in the order they
may depend on each other: a crate may use any crate above its own line. `cargo xtask layers` checks
that. If a file of yours seems to need a crate below it on the list, look at the end of `crates.txt`
first, then ask the lead.

A dependency inside a test may point anywhere, as long as Cargo accepts it.

`orrery-base` has what everything needs: `OrreryError`, `AbortSignal`, `Promise`, `finish`,
`Listeners`, `Clock` and `Logger`. Read it before you start.

Third-party crates are declared once, in `Cargo.toml`'s `[workspace.dependencies]`. Prefer one that
is already there. Add a new one only if it is maintained and permissively licensed.

## Rules

### One thread, like Node

The TypeScript relies on running alone between two `await`s. Keep that. The daemon runs on one
current-thread Tokio runtime inside a `LocalSet`:

- Share state with `Rc` and `RefCell`/`Cell`. Futures need not be `Send`. Traits use
  `#[async_trait(?Send)]`.
- Never hold a `RefCell` borrow or a lock guard across `.await`. Clippy denies it.
- A stretch of TypeScript with no `await` in it must have no `.await` in Rust. That stretch is
  often a check followed by a write, and its atomicity is the point.
- Send blocking work (fsync, hashing a large file, SQLite) to `spawn_blocking` with owned data, but
  only where the TypeScript awaited. Where it used a synchronous call, call synchronously.

### A dropped future stops; a promise does not

- Work that the TypeScript lets finish after its caller has gone must be its own `spawn_local` task,
  awaited through the handle: `orrery_base::finish(work).await`, or `Promise::spawn` to share the
  result. Every request handler, store write and cleanup is such work.
- Do not wrap a write in `select!` or `timeout`. Race the handle instead.
- `finally` is an explicit step on every path. `Drop` cannot await, so it is only a last resort.
- `AbortSignal` is `orrery_base::AbortSignal`. It carries its reason.

- `AsyncLocalStorage` is `orrery_base::AsyncLocal`. Start tasks with `orrery_base::spawn`, `finish`
  or `Promise::spawn`, never with Tokio's own `spawn_local`, so the values follow.

### Interfaces become traits

- A TypeScript interface that has more than one implementation, or that tests fake, is an
  object-safe trait used as `Rc<dyn X>`. One with a single implementation is a plain struct.
- An optional method that callers test for (`store.unitOfWork?`) becomes a method that returns
  `Option<&dyn SubTrait>` or `Option<Rc<dyn SubTrait>>`, and defaults to `None`.
- A method that takes a generic callback, `withOwnership<T>(lease, write: () => Promise<T>)`, takes
  `Work<'_>` (`orrery_base::Work`: a boxed closure that returns a boxed future of `Result<()>`). A
  free generic function beside the trait carries the value out: see `orrery_base::carry`.
- An options object of callbacks is a struct of `Option<Rc<dyn Fn(..) -> ..>>` with `Default`.
- A union type is an enum. Match it without a wildcard arm where the TypeScript was exhaustive.

### JSON is JavaScript's JSON

- Parse and write JSON with `orrery_js::json` only. It keeps JavaScript's key order, number text and
  duplicate-key behaviour. Clippy denies `serde_json`'s own readers and writers.
- **Order.** The fields of a typed object may be written in another order than the TypeScript writes
  them, on the wire and in files: its order depends on which code spread what, and every reader goes by
  name. The entries of a map keyed by data keep the TypeScript's order, because clients list them, and
  so does everything that is hashed, signed or compared as text.
- `undefined` and `null` differ. A TypeScript `field?:` is an `Option` that is left out when
  `None`. A `T | null` field is an `Option` written as `null`. Both together are
  `Option<Option<T>>`.
- A JSON value is `serde_json::Value`. An integer is `i64`, never unsigned, because ported
  arithmetic goes below zero. Any other number is `f64`. A record is an `IndexMap`.
- `string.length` and `slice` count UTF-16 units. Use `orrery_js::string`. Zod's string `min` and
  `max` count code points (Zod 4.6.7).
- Sorting uses UTF-16 order (`<`) or `localeCompare`, whichever the source used. Both are in
  `orrery_js`. Its `locale_compare` is always English, where Node takes the language that the
  daemon was started in.
- YAML nested more than 800 deep is refused with Node's text for it, "Maximum call stack size
  exceeded". Node gives up at a depth that depends on the text, between 800 and 1,000.
- A date on the wire is `toISOString()`: milliseconds and `Z`.

### Validation comes from the schemas

Zod schemas are not ported by hand. SCHEMA's program writes the types, constants and schemas of
every file into `generated/`: core's are at `orrery_model::<Name>`, the protocol's at
`orrery_protocol::<Name>`. `schema-export/README.md` has the names and shapes. If something you
need is missing from the generated set, tell SCHEMA.

The rest of such a file belongs to the piece that `owners.txt` names: its functions, and the bodies
of `refine`, `superRefine` and `transform` as `fn(&Value) -> bool` or `fn(&Value, &mut RefineCtx)`.
They go into a module with the file's name beside `generated/`, and SCHEMA registers the
refinements. So does an interface that is not a schema. Set the file to `ported` once these are in
and tested.

### Errors

TypeScript throws anything. Rust returns `orrery_base::OrreryError` for all of it:
`OrreryError::new(code, message)` for an Orrery error, `foreign(error)` for another error class
(`downcast_ref` is `instanceof`), `plain(message)` for `new Error(message)`. `is(code)` is
`isOrreryError(error, code)`. Messages are part of the contract: people read them and tests match
them. Copy them exactly. Never `unwrap`, `expect` or index in a way
that can panic on input, on store content or on anything from another process.

### Security code is ported, not improved

Permission checks, fences, fsync order, lock and lease rules, containment and redaction were
reviewed line by line. Keep each check, in the same order, failing in the same direction. If the
Rust can do one better, port it as it is first and write the idea in your status file.

`unsafe` is allowed in `orrery-sys` only. Each block says why it is sound.

### Comments

Carry over a comment that says why. Do not carry over one that says what the next line does. Keep
issue numbers.

## Publish your surface first

Others compile against you. In your first hour, push every public type, trait implementation and
function signature of your crates, with `todo!("PIECE: what")` bodies. Then fill them in, the ones
others wait for first. After that, a changed public signature needs a word to whoever uses it.

## Tests

Three kinds of proof, all needed:

1. **Ported tests.** Every TypeScript test of a file you own has a Rust test that checks the same
   thing, or an entry saying which other test covers it, or why it cannot apply. A test that only
   checks how a mock was called may become a test of the behaviour behind it.
2. **Vectors.** Where bytes or text must match, the TypeScript writes the expected answer. HARNESS
   keeps the tool that runs the TypeScript and records input and output pairs into
   `rust/vectors/<area>/`. Use it for hashes, canonical JSON, store files, rendered templates,
   schedules, error messages and generated YAML.
3. **The TypeScript suites against the Rust daemon.** `ORRERY_DAEMON_IMPL=rust` makes everything
   that starts a daemon start this one. `rust/conformance/ledger.toml` lists every suite and its
   state.

Never weaken a check to make it pass: no `#[ignore]`, no loosened comparison, no longer timeout to
hide a race. If a TypeScript test is wrong, say so to the lead with the evidence.

`orrery-testkit` (a dev-dependency) has what most tests need: `local(async { … })` runs a test on one
thread with `spawn_local`, `local_paused` does it with stopped time, `until(|| …).await` is
`vi.waitFor`, `Lines` is a logger that keeps its lines, and `TempWorkspace` is a directory with
files. Move a fake there once a second crate needs it.

Read the environment with `std::env::var`. Nothing changes it after `main` has started: the values
meant for one launch are taken out before the first thread runs (`orrery_daemon::launch`), so a
child process may inherit the rest.

Start a program with `orrery_base::child_process`, not with Tokio's `Command`: it has Node's order
of events, exit codes, signals and spawn errors.

Run only your own crates' tests while you work:

```sh
cargo test -p orrery-store
cargo clippy -p orrery-store --all-targets -- -D warnings
cargo fmt --all
tools/check-target.sh x86_64-pc-windows-gnu -p orrery-store     # and aarch64-apple-darwin
```

## The port map

`port-map/<piece>.toml` has one entry for each TypeScript file: its state, its Rust files and the
git blob it was ported from. Update it with the command, never by hand:

```sh
cargo xtask map set ported packages/store/src/jsonl-log.ts rust/crates/orrery-store/src/jsonl_log.rs
cargo xtask map set covered packages/store/test/x.test.ts --note "covered by jsonl_log::tests::torn_line"
cargo xtask map check     # progress, and entries that do not hold
cargo xtask map left STORE # what a piece still has to do
cargo xtask map drift     # TypeScript that changed since it was ported
```

`stub` means the surface exists and the body does not. `ported` means finished and tested.

`port-map/unreached.txt` lists the code that `orrery serve` never reaches, because only the command
line, the app or tests use it. Look there before you port a file, and leave out what it lists. A
file that is listed whole counts as settled without an entry of yours.

`main` keeps moving. The lead merges it in regularly. After each merge, run `map drift`, bring your
changed files up to date and set them again.

## Done

A piece is done when all of these hold:

- `map check` shows all of its sources and tests settled, and `map drift` shows none of them.
- Its crates have no `todo!`, and pass tests, clippy and formatting on Linux, and `cargo check` for
  Windows and macOS.
- Every ledger suite that exercises it passes with the Rust daemon.

The port is done when every piece is done and every suite in the ledger passes against
`orrery-daemon`.
