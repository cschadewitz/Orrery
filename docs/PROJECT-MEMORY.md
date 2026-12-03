# Project memory (incubating)

Project memory is what ORCA remembers for agent sessions in a workspace: conventions,
preferences, lessons. It is **incubating**: everything here is off unless both the CLI and the
daemon run with `ORCA_INCUBATING=project-memory`, and it may change before it is stable. The
design is [ADR 0012](adr/0012-project-memory.md); the entry model is in
[DATA-MODEL.md](DATA-MODEL.md#memory-entry-and-journal-modelmemoryts-modelmemory-eventsts).

## Who you are to memory

The running daemon (`orca serve`) is the only writer. It decides who a caller is from the exact
credential the call presents: the daemon owner (an owner credential, or the local bootstrap
token the CLI reads beside the workspace) has their own entries and states entries that are
active at once. Anyone else (an operator, a viewer, a bot's bounded credential) sees shared
entries only and may only propose a shared entry. Reading needs `memory.read` and writing
`memory.write`, which only the owner preset gives, and only while the flag is on
([daemon-security.md](daemon-security.md)).

## Commands

Every `orca memory` command goes through the daemon at `--host`/`--port` (or
`ORCA_DAEMON_URL`; default `127.0.0.1:6722`). Without a daemon that keeps project memory they
say so and change nothing.

| Command | What it does |
| --- | --- |
| `orca memory list [--status proposed,active,stale,superseded] [--json]` | The entries you may see: shared ones and your own. |
| `orca memory show <id> [--json]` | One entry with its sources, owner, place, trust, level and status. |
| `orca memory add <text> --kind <kind> [--why text] [--topic t] [--mine] [--place everywhere\|project\|repo] [--shareable]` | Remember something. `--mine` makes it your own (owner only); the place defaults to this workspace; `repo` needs `memory.repo` in the workspace config. |
| `orca memory supersede <id> <text> --kind <kind> [...]` | Replace an entry with a new one in the same owner and place kind. |
| `orca memory pin <id> [--reason text]` / `unpin` | Move an entry into or out of the pinned core every brief starts with. |
| `orca memory forget <id> [--yes]` | Forget an entry and purge its text from ORCA's store. Asks first; says where copies may remain (agent transcripts, backups). |

Kinds: `preference`, `convention`, `lesson`, `person`, `rationale`, `context`.

Entries are `private` unless `--shareable`. ORCA does not know whether a repository is public,
so a private entry is told to agent sessions only where the workspace sets
`memory.privateEntries: true`.

## What a session is told

Each agent step gets a short brief composed from what its run may read: the pinned core first,
then notes ranked by how closely their place matches the session, within `memory.briefTokens`
(1,500 by default). The run log records which entries were given and the brief's hash, never
its text.

## Configuration

```yaml
memory:
  repo: https://github.com/acme/widgets   # the repository repo entries here belong to
  privateEntries: false                   # whether private entries reach agent sessions
  briefTokens: 1500                       # a step's brief, pinned core included
```

## Protocol

Protocol 2.15 adds `memory.list`, `memory.get`, `memory.add`, `memory.supersede`,
`memory.pin`, `memory.unpin`, `memory.forget` and the `memory.changed` notification
(`packages/protocol/src/memory.ts`). A daemon lists them in `hello.methods` only with the flag
on, and a `--read-only` daemon lists the two reads only.

`memory.changed` carries only `subscriptionId` and a time. A subscriber hears of a change only
when it touched an entry they can see: a shared entry, or one of their own person's. A change to
another person's own entry (an add, a pin, a replacement, a forget or its purge) is not sent to
them at all, so they do not learn that it happened or when. The daemon decides this from the
entries' owners, which never go on the wire.
