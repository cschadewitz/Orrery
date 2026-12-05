# Tool-call telemetry from native pre-tool hooks

Issue #1000. An agent whose native pre-tool hook Orrery installs (`nativeToolHook: experimental`, #704
for Claude Code and #705 for the rest) runs that hook on every tool call the hook covers,
including calls the agent never asks Orrery about. With telemetry on, the hook also leaves a
record of each call it decided, and Orrery keeps those records in the store with the run.

Telemetry is diagnostic. It is never an audit record, it never decides anything, and a hook's
answer never waits for it.

## Turning it on

Off by default, per agent:

```yaml
agents:
  - id: claude
    command: claude-agent-acp
    nativeToolHook: experimental
    diagnostics:
      toolCalls: keep   # default off: nothing is recorded
      retainDays: 30    # 1 to 365, default 30
```

`toolCalls: keep` without an installed hook records no tool calls (an agent on the Codex
app-server driver still has its own reports kept, below). An `orrery-daemon` agent cannot
keep tool calls: its remote daemon's own agents do the work, so keep them there.

## What a record holds

One record per tool call the hook decided:

| Field | Where it comes from |
| --- | --- |
| `runId`, `sessionId`, `stepRunId`, `agentId` | Orrery: whose spool the line came from |
| `seq`, `receivedAt`, `expiresAt` | Orrery: ingestion order, Orrery's clock, `retainDays` after receipt |
| `source` | always `hook-reported` |
| `reportedAt`, `tool`, `toolUseId`, `kind`, `title`, `input`, `decision`, `rule`, `latencyMs`, `hookError` | the hook, as reported |

`decision` is `allow`, `ask`, `deny`, or `block` (the hook's own failure, which blocks the
call). Every text field is cut to a fixed bound (`TOOL_TELEMETRY_LIMITS`) with the length it
had before; `input` is JSON-encoded and cut to 2,000 characters, the same bound as a tool
call's args in the run log. Every field from the hook is redacted of the secret values the
run's sessions resolved and of its sensitive inputs (#336), the same redaction the run log
gets.

Coverage is the hook's coverage. A call the hook does not see (see
`docs/agent-hook-coverage.md`: for example Codex `write_stdin`, or a provider's hosted
search) has no record, and no record implies one.

## What an agent reports itself (Codex app-server driver)

An agent on the experimental Codex app-server driver (`driver: codex-app-server`, held, #1189)
also announces things beside its tool calls, and with `toolCalls: keep` Orrery keeps them in the
same place (#1182). Each one is a record with `source: agent-reported` and a `report`:

- `hook-run`: every hook run Codex finished (`hook/completed`), whichever hook it was: its
  `event` (`preToolUse`, `permissionRequest`, `postToolUse`, ...), `status` (`completed`,
  `failed`, `blocked`, `stopped`), `statusMessage`, `handler` (the hook's file as Codex names
  it) and `durationMs`. `possibleFailOpen: true` marks a `preToolUse` or `permissionRequest` hook that
  failed or was stopped, as Codex reports it: the hook supplied no decision, a possible fail-open.
  The record says only what Codex reported about the hook; whether the call it was about then ran
  is not shown by it, and is that call's own outcome.
- `file-diff`: one per file of a change Codex applied (a completed `fileChange` item): its
  `itemId`, `path`, `change` (`add`, `delete`, `update`) and `diff`, cut to 8,000 characters.

Orrery stamps where each record belongs, as for tool calls, and its ids are
`<sessionId>:report:<seq>`, so they never collide with the session's tool-call ids. Every text is
redacted and cut to its bound (`AGENT_REPORT_LIMITS`). This needs no installed hook: the records
come from Codex's own notifications. They are what Codex says, never evidence that a guard held.
`orrery diagnostics tool-calls export` lists them with the tool calls.

## The audit trail of a Claude Agent SDK session

An agent on the Claude Agent SDK driver (`driver: claude-agent-sdk`, held, #1153) decides tool
calls with an in-process `PreToolUse` hook (#1123). With `toolCalls: keep` the session also
registers observe-only hooks for the rest of what Claude Code reports, and Orrery keeps each one
as an `agent-reported` record beside the tool calls (#1145):

| `report.kind` | Claude Code event | What it holds |
| --- | --- | --- |
| `tool-result` | `PostToolUse`, `PostToolUseFailure` | `toolUseId`, `tool`, `outcome` (`succeeded`, `failed`, `interrupted`), `durationMs`, `output` |
| `permission-denied` | `PermissionDenied` | `toolUseId`, `tool`, `reason`: a call Claude Code denied itself |
| `config-change` | `ConfigChange` | `source` (`user_settings`, `project_settings`, `local_settings`, `policy_settings`, `skills`), `path` |
| `file-changed` | `FileChanged` | `path`, `change` (`change`, `add`, `unlink`) |
| `subagent` | `SubagentStart`, `SubagentStop` | `phase`, `agentId`, `agentType` |
| `prompt-submitted` | `UserPromptSubmit` | `source`, `prompt` as a fingerprint |
| `compaction` | `PreCompact`, `PostCompact` | `phase`, `trigger` (`manual`, `auto`), `summary` as a fingerprint |

Every record carries `turnId`, Orrery's id of the turn under way. A tool call's `tool-result` has
the same `toolUseId` as its pre-tool record, so the two pair up.

A tool's output, a prompt and a compaction summary are kept as a fingerprint: the SHA-256 of the
text after the run's secret values are taken out, and its length. Only a tool's output can be
kept as text, and only when the agent asks for it:

```yaml
    diagnostics:
      toolCalls: keep
      toolOutputs: keep   # default digest: SHA-256 and length only
```

Kept, an output is redacted and cut to 8,000 characters, with the length it had; a prompt and a
summary stay fingerprints either way. Every text is redacted twice: of the session's own secret
values before it leaves the session, and of the run's in the engine, as for tool calls.

A structured output stays structured until both redactions are done: every string value and
every key is redacted on its own, and only then is it serialized for its fingerprint or kept
text, so serializing (escaping a quote or a backslash, say) cannot change how a secret value is
written before the redactor looks for it. The session also looks for each of its own secret
values as it reads inside JSON text, for a tool that already put one into JSON itself. As
everywhere in Orrery, other encodings, transformations and fragments of a value are not caught.

**In the run's timeline.** Three of these events also reach the run itself, whether or not
the agent keeps tool calls: a call Claude Code denied itself (`PermissionDenied`), a settings
change (`ConfigChange`) and a compaction (`PostCompact`). Each becomes an ACP `notice` in the
session's updates, so the run log keeps it as an `agent.update` of kind `notice`. The run log is
durable and kept with diagnostics off, so a notice holds only fixed text and safe categories,
never text Claude Code supplied: "Claude Code denied a call to Bash" (a built-in tool by name,
otherwise "an MCP tool" or "a tool"), "Claude Code's project settings changed" (the settings
source, no file path), "Claude Code compacted the conversation" (and whether it did so on its
own). The denial's reason and the settings file are in the diagnostics records above, kept only
when the agent keeps tool calls. The desktop app draws a notice as a timeline row of its own
(`agent.notice` in the kind filter) instead of folding it into a run of agent output, from a
page of the log and from a live batch alike. This needs no protocol change: an `agent.update`'s
kind is already free text, and an older app shows a notice as agent output. Without kept tool
calls the session registers only these three observe-only hooks.

**Ingress bounds.** Before any redaction, serialization or hashing, a report is held to
`AGENT_REPORT_INGRESS` (256 KiB of string and key characters per value, 32 levels deep), both
where the session makes it and again where the engine takes it. An output past either bound is
left out whole and stored as `{ "omitted": "too-large" }` or `"too-deep"`; a prompt or summary past
it as `{ "omitted": "too-large" }`; any other text as a note of its length. The walk stops at the
bound, key by key and item by item, and a report arriving while the session's buffer is full is
dropped and counted before any work is done on it.

The hook itself does only work whose size is already known: reading the event's fields and
checking each text's length. A structured tool output, whose size is not known without walking
it, is never touched there: the hook keeps a reference, answers, and the output is prepared
afterwards, off the hook path, in the order the hooks ran. At most 32 outputs wait at once; a
result past that keeps its record, with `{ "omitted": "busy" }` for its output and nothing of it
held, and past 1,000 waiting reports of any kind a report is dropped and counted. The session
hands over whatever is still waiting before it counts as closed.

These hooks never decide anything. Each answers nothing at once, whatever happens, and a report
that cannot be built or kept is dropped; only `PreToolUse` decides (non-goal of #1145: blocking
on these events). What a record says is what Claude Code reported, never evidence a guard held.
With `toolCalls` off no audit hook is registered at all.

## How records reach the store

The hook runs under the agent's runtime and has no access to Orrery's store.

1. Before the agent starts, Orrery creates an empty spool file, exclusively and owner-only, in
   the private directory that already holds the hook's context file, and remembers which file
   it made. That directory must be inside Orrery's agent-denied paths (the store's
   `private-execution`), and be a real, owner-only directory of Orrery's user; otherwise no
   spool is made. The path goes into the hook's context.
2. After the hook has decided a call and written its answer, it appends one JSON line to the
   spool (`recordHookTelemetryAsync` in the hook program, `recordHookTelemetry` where a
   synchronous call is wanted): a single append to a file that must already
   exist, never creating one and never following a link, at most 8 KiB per
   line and 4 MiB per spool. The hook's context carries the spool's path and the device and
   inode Orrery made it with; the hook writes only if the open file is that one, a regular,
   owner-only file of its user with one name. It never throws or prints, and the hook ignores whether it worked.
3. While the session runs, Orrery drains the spool every few seconds, and once more when the
   session ends, after which the spool is removed.

The hook runs in the agent's process tree, so the agent could write the spool as well. Orrery
treats every line as untrusted: a line that is too long, is not JSON, or is not exactly a v1
line (`HookTelemetryLineSchema`, which has no field for a run or session) is dropped and
counted; a spool that is no longer the file Orrery made, is a link, has a second name, is owned
by another user or is open to group or others is not read again; at most 20,000 lines are
taken from one session. A failed store write drops that batch and never fails the step.

After a crash, a spool left behind is discarded, never ingested: only the process that made
it knew which run and session it belonged to. `sweepHookTelemetrySpools` removes the spools
whose process (recorded in the file name) has exited; the session factory runs it where it
sets up the hook directory, before any session opens.

## Where they are kept

`<store>/diagnostics/tool-calls/<run>/<session>.jsonl`, on either metadata backend. It is a
new directory: the store's format epoch does not change, an earlier Orrery ignores it, and a
backup, carryover or SQLite conversion copies it with the rest of the store. The hook's
per-session files (`private-execution/tool-hooks`: each session's context and spool, whose
lines are not redacted yet) are not: every store copy leaves that directory out.

`diagnostics/` is in the store's agent-denied set, beside `private-execution`: no agent tool
may read or write it. Owner-only modes do not stop a process of the same user, so every open
is checked as well: directories must be real, owner-only directories of Orrery's user, and
files are opened without following links and with `O_NONBLOCK`, so that a FIFO or device
put in a file's place cannot hold the open; it then fails the check. (That flag only affects
the open: reading and writing a real file is ordinary file I/O.) Files must be regular,
owner-only files of Orrery's user with one name. Anything else is refused, not read or written through.

**Linux and macOS only.** These checks rest on `O_NOFOLLOW` and POSIX owners and modes, which
Windows does not have. On Windows Orrery keeps no tool-call diagnostics at all: no spool is
made, the store refuses every operation, and `orrery diagnostics tool-calls` says it is not
supported there.

Every change to a run (appending, deleting, expiring) holds that run's lock, which is kept
outside the run's directory so removing the directory never removes a held lock.

## Export, deletion and retention

```sh
orrery diagnostics tool-calls runs                         # runs that have records
orrery diagnostics tool-calls export <runId> [sessionId]   # one JSON record per line
orrery diagnostics tool-calls delete <runId> [sessionId]   # remove a run's or one session's
orrery diagnostics tool-calls prune                        # remove every expired record
```

An expired record is never listed or exported, whether or not a sweep has removed it yet.
Expired records are also removed while Orrery ingests new ones, at most once an hour.

Deleting is final for what was deleted, from the moment its marker is written. A deletion
first writes a small marker (a new file, flushed, renamed into place, its directory flushed)
and only then removes the records. That holds across an Orrery crash. Across a power cut it
holds only as far as the flushes reach: the first write under a newly made directory does
not flush every ancestor made with it, so a power cut just after such a write can lose the
marker. From then on the marker decides: the run's (or session's)
records are never listed, exported or counted, and records that arrive later, from a session
still running, are refused and dropped. Listing runs checks markers before opening anything
they hide, so a leftover file cannot stop other runs being listed. If the deletion stops after the marker, the records
left on disk stay hidden and the next `prune` removes them; if it stops before, nothing was
deleted, and deleting again is the remedy. Markers are kept for good: the store cannot know
that no session of the run will ever run again (a resumed run opens new ones), and a marker
is a few bytes.

## The hook's side

Orrery's pre-tool hook records every call it answers, for Claude Code (#704) and Codex (#705)
alike, once
the hook itself is installed. It is still off in shipped builds (#704), so until it is turned
on nothing is recorded, whatever `diagnostics.toolCalls` says. When it is on:

- When the agent keeps tool calls, the session code opens the spool with
  `openHookTelemetrySpool` beside the hook's context file, in the store's
  `private-execution/tool-hooks`, and puts its path, device and inode in the context as
  `telemetry`. It hands the spool to the session as `hookTelemetry`, and `cleanup` calls its
  `finish()` (one last drain, then the spool is removed) before the context goes.
- The hook builds one line per answered call: the tool, its id, the kind and title it decided
  on, its input, the policy's answer (`allow`, `ask` or `deny`), the reason as `rule`, and how
  long it took. For Codex the answer recorded is the policy's, though the hook blocks an
  `ask` there. A call it could not decide is `block`, with `rule: "hook-error"` and the reason
  in `hookError`; a frame it could not read is recorded as tool `(unreadable)`.
- Recording is kept apart from the decision. The answer and exit code are settled first; a
  line that cannot be built is dropped, never the answer. The hook program does not write the
  line itself: once its answer is out, it hands the line over a pipe to a detached recorder
  (the same program, run as `--record-telemetry`, sharing none of the hook's streams) and
  exits without waiting for it. A slow or stuck spool holds only the recorder, which gives up
  after 2 seconds, never the hook or the agent waiting for it. Whether the line was written
  changes nothing. A context `telemetry` that is not an absolute path, decimal device and inode is an
  unreadable context, which blocks the call as any unreadable context does; a spool anywhere
  but the context's own directory records nothing.
- A line too long for the 8 KiB limit leaves things out whole, never cut, because a cut could
  end inside a secret Orrery would then not recognize to redact: first the input's long values,
  then the title, then the whole input, each replaced by a note of its length. A line whose
  bare fields still do not fit is not written.
- Orrery's own startup probe of the Codex hook records nothing.
- The session factory discards spools a stopped process left behind
  (`sweepHookTelemetrySpools`) once, before the first hooked session opens.
