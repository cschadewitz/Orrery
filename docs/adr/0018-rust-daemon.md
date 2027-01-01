# ADR 0018 — The daemon in Rust: a second program for the same contract

**Status:** accepted, being built behind the incubating flag `rust-daemon` (#2519)

## Context
`orrery serve` is a Node program. It has to be shipped with Node, and much of what it guards (process
trees, file ownership, locks, signals, sealed memory) it can reach only through helpers. The protocol, the
store and the test suites describe its behaviour closely enough to build a second one and to prove it equal.

## Decision
- **Same contract, no new behaviour.** The Rust daemon answers the same methods with the same words,
  writes the same store under the same locks, and takes the same flags. A client, a store or another
  daemon must not be able to tell which one it has. The TypeScript is the specification; a weakness found
  in it is fixed there first.
- **It replaces `orrery serve` and nothing else.** The other commands, the app, the dashboard page and
  the phone apps stay as they are. They are what the port is tested against.
- **The switch is on the outside.** `orrery serve` parses its command line, then hands over its process to
  the Rust program if `ORRERY_DAEMON_IMPL=rust` and the flag is on. Asking for it without a program is an
  error, never a quiet fall back.
- **One file, one module.** A port map records which Rust stands for which TypeScript file, at which
  revision, so a later change on one side shows as drift on the other.
- **One thread, as in Node.** The TypeScript relies on nothing running between two `await`s. The Rust
  daemon keeps that: one current-thread runtime, blocking work handed out only where the TypeScript waited.
- **Schemas stay in one place.** Types and validators are generated from the Zod schemas. The Rust
  validator gives Zod's messages.
- **Two parts stay in Node**, each in a child process: the Claude Agent SDK, which Anthropic publishes for
  TypeScript and Python only, and plugins, which are JavaScript modules their owners wrote.
- **The order of a type's fields is not part of the contract.** JSON readers do not see it. Keys that are
  data, and everything hashed, signed or compared as text, keep the TypeScript's order.

## How equality is shown
- Every TypeScript test of daemon code has a Rust test, or an entry that says what stands for it.
- The TypeScript records its own answers to generated inputs, and the Rust has to give the same.
- Every suite that starts a daemon as a program runs with the Rust one, and fails if it was the TypeScript one after all.
- Scenarios play the same requests on both daemons and compare every answer, message and file.

## Consequences
- Until one of the two is retired, a change to daemon code is made twice. The nightly run fails on drift,
  so the cost is seen, not hidden.
- A plugin runs in another process than the daemon. A few calls that reach into the daemon's memory answer
  `NOT_SUPPORTED` (docs/EXTENSIBILITY.md).
- TLS, SQLite, YAML and HTTP come from other libraries than Node's. Refusals are the same; the text of a
  few rare low-level errors is not.

## Alternatives considered
- **Rust only at the edges**, for sandboxes and hook runners. Smaller, but the daemon stays a Node program
  and every helper adds a protocol of its own.
- **A new daemon with a new store or protocol.** Cleaner inside, but every client, store and paired machine
  would have to move at once, and nothing could be compared.
- **A thread for each connection or run.** Faster on paper, but each check followed by a write would need a
  lock the TypeScript never had, and equality could no longer be read off the code.
