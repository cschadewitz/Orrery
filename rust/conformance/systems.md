# What runs on which system

The Rust daemon ships for Linux, Windows and macOS, and the TypeScript one was tested mostly on Linux. This
says what of the port's checks can run where, how each check knows which daemon ran, and what is left out.
Which of it runs on a pull request is in `.github/workflows/rust-daemon.yml`.

| | Linux | Windows | macOS |
| --- | --- | --- | --- |
| Clippy and tests of the crates, with `ORRERY_ORACLE=1` | all | all | all |
| Formatting, layers, port map, vectors, types | yes | the same files | the same files |
| `compare.mjs` | every scenario | without those that need a shell | every scenario |
| Suites with `how = "process"` | against the ledger | beside the TypeScript daemon | beside the TypeScript daemon |
| Suites with `how = "browser"` | against the ledger | `admission-intents`, `revision-workflow`, `layout` | `admission-intents`, `revision-workflow`, `packaged-app` |
| `mixed.mjs` | yes | no | by hand |
| The real Claude Code and Codex | their tests, their suites and `compare.mjs` | Claude Code, as npm installs it: `--test claude` | no |
| arm64 | type checking only | type checking only | yes, GitHub's `macos-15` is arm64 |

## The ledger's numbers are Linux's

`node` in `ledger.toml` counts the tests that pass with the TypeScript daemon on Linux. Elsewhere some skip
themselves and some were never run by any workflow, so nobody knows that number. `run.mjs run --beside`
measures it on the spot: each suite runs with the TypeScript daemon first, and every test that passed must
pass with the Rust one. A test that fails with both says nothing about the port. A suite of which the
TypeScript daemon passes nothing is named as `left`.

Once the numbers for Windows and macOS are known they belong in the ledger, and `--beside` can go: it takes
twice the time, and a test that the TypeScript daemon fails by chance is then not asked of the Rust one.

## How a check knows which daemon ran

- **Linux and macOS**: `orrery serve` replaces its process by the Rust daemon. `ORRERY_DAEMON_BIN` is a shell
  script that notes its process id and becomes the real program.
- **Windows** cannot replace a process and starts no script as a program. The command line stays as the
  daemon's parent there. `serve-witness.mjs` is loaded into it (`NODE_OPTIONS`) and notes that it started
  the Rust daemon, once that program really runs.
- **A TypeScript daemon where the Rust one was asked for** is found in `/proc` on Linux, over SSH too. The
  others have no `/proc`: `serve-witness.mjs` notes a command line that listens on a port itself. It sees
  only what the test processes start, so not a daemon behind SSH, nor that of the packaged Mac app, which gets
  nothing else of the job's environment. `packaged-app.spec.ts` looks at that daemon's command line itself.

## Stopping a daemon on Windows

Windows has no signals. `child.kill()` ends a process at once, and so says nothing about how a daemon closes.
What asks a daemon to close there is the end of its launcher (`ORRERY_STOP_WITH_LAUNCHER`,
`packages/cli/src/launcher-watch.ts`). So `compare.mjs` starts each `serve` through `cmd.exe` and ends that
for SIGTERM, SIGINT and SIGHUP. For SIGKILL it ends the command line itself.

The Rust daemon is a child of that command line, and Windows ends what Node started together with it. So the
daemon looks itself whether the launcher still runs (`endsWith` in `ORRERY_DAEMON_HOST`,
`packages/cli/src/rust-daemon.ts`), and the command line stays until the daemon has closed.

## Starting, quitting and opening again

What shows on real Windows and macOS machines, not only on Linux, that a person can turn the Rust daemon on,
stop it and find everything again:

- **Turning it on**: every `serve` of these jobs is the ordinary command line with `ORRERY_INCUBATING=rust-daemon`
  and `ORRERY_DAEMON_IMPL=rust`, and leaves proof of the program that it became. Without the flag it refuses
  (`packages/cli/test/rust-daemon-2519.test.ts`).
- **Quitting the app and opening it again**: `admission-intents.spec.ts` (the intent is sealed with the system's
  own key store, and the request is admitted once) and `revision-workflow.spec.ts`, both with the built app.
  On macOS also `packaged-app.spec.ts`, with the app installed from its DMG and the Rust daemon in it: it is opened
  six times, once as Finder does it, and nothing of it may still run after each quit.
- **Stopping the daemon and starting it again** on the same store, with the same credentials: `layout.spec.ts`
  while it fills its workspace, the scenario `runs-stopped`, and `phones-handover` and `plugins-handover`,
  where every second daemon is the Rust one and the others are TypeScript.

## What a scenario needs

A scenario that cannot be played on a system says so (`compare/systems.mjs`), and `compare.mjs` prints
`left <name>: <why>` and goes on. One that fails with the TypeScript daemon is a `FAILED` line, and the others
still play. A new scenario that needs something of the lists below says it too: `needsPosix`, `needsLinux` or
`needsOtherThanMac`.

## Left out on macOS

- `proxy-socket`, `tailnet-ingress` and `triggers` play on Linux alone (`needsLinux`): elsewhere no daemon opens those
  two listeners, and a run has no checkout of its own (`isolateRoots`), which a feedback trigger asks for.
- `claude-left-running` too: a launch of Claude Code is marked and written down there alone.
- `two-windows` (`needsOtherThanMac`): the update window is provisioned with `diskutil info`, which answers for a
  volume's own folder and no other. The TypeScript does the same and is refused.
- `workspace-files-random` and `workspace-files-history` play on Linux alone (`needsLinux`): only there can a host
  show that what it opened is in the workspace. `file-list` too, whose runs each have a checkout of their own.
- `wire-dashboard-browser`, `wire-dashboard-sessions`, `wire-dashboard-signin`, `wire-deployment` and `wire-session`
  have clients at other addresses of this machine, and macOS has only 127.0.0.1 until somebody adds more
  (`needsAddresses`). They are played after
  `for last in 0.{2..6} 1.1 1.{20..30}; do sudo ifconfig lo0 alias 127.0.$last; done`.

Played there, and not as on Linux:

- `runs-worktrees` only sees two starts refused, and the runs of `worktrees` share one checkout: see `triggers` above.
  Windows too.
- `two-starts`: macOS has no identity of its start, so nothing proves that the holder of a lock is of an earlier
  one, and that lock is left for a person.
- `config-handover`, on Windows too: outside Linux nothing proves that the owner of the configuration's lock is
  dead, so a daemon does not take over what a killed one left, and the scenario clears it as a person would
  (docs/storage/file-locks.md).
- `wire-deployment`: only that both daemons refuse a sidecar's socket, which Orrery has on Linux alone.
- `surroundings`: the longest path has 1,024 bytes there, not 4,096.
- The system's `openssl` is LibreSSL, there is no `/proc`, and the names of temporary folders are long.

## Left out on Windows

What plays on Linux alone, and what needs one of these:

- **Shell scripts**: `hooks`, `hook-answers`, `hook-deliveries`, `hook-gates`, `hook-tools`, `hooks-handover`,
  `plugin-steps`, `runs-hooked`, `two-records`, `wire-hooks`. They are the programs of hooks, and
  Orrery runs none on Windows yet (#2073).
- **An answer of a judge**: `judge-agent`, `judge-agent-claude`, `judge-claude`. Orrery keeps no judge's budget on
  Windows yet (#947), so it asks none there. That every question goes to a person instead is what `judge` and
  `judge-setup` play on Windows.
- **An sshd**: `wire-remotes`, `wire-fleet`, `wire-coordinator-linked` and `delegations`, `delegations-bridged`,
  `delegations-files`, `delegations-pooled`, `delegations-taken`.
- **Named pipes**: `two-holders`, `two-keys`, `two-leases`, `two-locks`, `two-starts`, `two-takeover` stop a
  daemon in the middle of its work at a pipe that it reads as a file.
- **File modes**: `wire-deployment`, for the socket that only its user may open.
- **What Orrery does not have there**: `two-windows` (only the app for macOS provisions that update window),
  `older-store` (Windows has to be restarted between the backup of a store and the change of its format).
- **Names with quotation marks**: `surroundings`, whose hook is a shell script as well.
- **A store on SQLite**: `two-sqlite`, `two-visits-sqlite`, and any other scenario with `compare.mjs --sqlite`. Orrery converts no store on Windows yet (#947).

A script that has to start as a program is no reason: `writeScript` (`compare/stand-in-program.mjs`) writes one for
Node, and on Windows puts beside it the small program that starts it there (`compare/shebang.rs`, which that
function has `rustc` build). The stand-ins for Claude, for a judge's agent and for ssh are written so.

`mixed.mjs` plays only on Linux and macOS, because most of its stories need those pipes.

Suites leave themselves out, whole or in part, and `--beside` follows them:

- without `/usr/sbin/sshd`, which Windows lacks and macOS has: `delegation-883`, `coordinator-topology-1902`,
  `dashboard-enrollment-2011`, `dashboard-two-daemons-2014`, `pool-enrollment-1233`,
  `remote-enroll-app-workspace-1206`, `peers-ssh-host-2254`, `peers-bridge-two-daemons-376`, `two-daemons`,
  `server-update-ssh`;
- without `/proc`: `demo-seed`, `first-run-recovery` and `peers-stdio-shim-e2e-1855` in part;
- on Windows: `coordinator-relay-topology-1902`, `server-bundle-smoke` and most of `hooks-serve-1950`.

## Differences between systems that are not differences between daemons

- The TypeScript daemon creates files with a native addon on Windows and macOS (`owned_fs.node`), which the
  desktop app and the Windows server bundle carry and a checkout does not. The Rust daemon has the same
  built in. Build the addon (`packages/app/native/diagnostics`) and name it with `ORRERY_OWNED_FS_ADDON`;
  without it the two record a different way of writing.
- `search` stops after 1.5 seconds (`SEARCH_DEADLINE_MS`) and says `truncated`. On a slow disk one daemon
  gets there and the other does not, and `reads` shows that. Run it again on its own before you look for a
  mistake.
- Temporary directories: `RUNNER~1` on Windows and `/var` on macOS are other names of the real path. Point
  `TEMP` and `TMPDIR` at a real one, because tests compare real paths.
- Check the files out without `core.autocrlf`, because vectors and the port map compare bytes.
- File modes mean nothing on Windows: `startup`'s step with open private records serves there, with both.

## The crates' tests on Windows

Workflows run only a few of the TypeScript packages' unit tests on Windows, so a Rust test that was ported
from one of the others may fail there for the same reason as its original. What such tests mostly trip over:

- `std::fs::canonicalize` puts `\\?\` before a path. Node does not, and nothing that then joins with `/` opens
  it. `orrery_core::util::fs::real_path` and `orrery_sys::fs::sync::realpath_native` leave it out.
- An expected path made with `format!("{dir}/x")`. `orrery_base::node_path::join` gives what the code gives.
- A shell script or a program without `.exe` as a stand-in for an agent: Windows starts neither.
- `true`, `sleep` and `cp` are there only in Git's own shell, which the workflow uses.
- What a feature for POSIX alone does (modes, `/proc`, paths of an SSH host) belongs under `cfg(unix)`.

## Before a pull request, from Linux

`rust/tools/check-target.sh` checks types, and with `CARGO_CHECK=clippy` runs Clippy, for another system. It needs no C
compiler for it. Both commands take `--workspace --all-targets`, so tests that do not compile elsewhere, and
ones that lost their only user there, show up:

```sh
CARGO_CHECK=clippy rust/tools/check-target.sh x86_64-pc-windows-gnu --workspace --all-targets -- -D warnings
CARGO_CHECK=clippy rust/tools/check-target.sh aarch64-apple-darwin --workspace --all-targets -- -D warnings
```
