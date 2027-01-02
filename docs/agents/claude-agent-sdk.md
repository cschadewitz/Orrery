# Claude through the Claude Agent SDK

> **Experimental, off by default.** The Claude Agent SDK integration is not officially approved
> by Anthropic. Use it at your own risk. ACP (`claude-agent-acp`) stays Claude's default route.
> Tracking: #1153; release gate and default-driver decision: #1132.

## 0. Turn it on

An agent with `driver: claude-agent-sdk` is refused when its session opens, before anything about
it runs, until you turn the experimental `claude-agent-sdk` feature on in `orrery.config.yaml`:

```yaml
experimental:
  claude-agent-sdk: true
```

The desktop app's Settings review shows the warning above and asks you to accept it before it
saves a change that turns the feature on; choosing "Claude through the Claude Agent SDK" in first
run shows it too and writes this opt-in for you. The daemon names the warning in its log when it
starts with the feature on.

**Turning it on or off takes a daemon restart.** `experimental` is not one of the settings a
running daemon reloads: Apply in the desktop app reports that a restart is needed, and the daemon
keeps the setting it started with until it restarts. So a daemon that started with the feature
on keeps opening `driver: claude-agent-sdk` sessions after you set it to `false` or remove it, until
you restart it. `ORRERY_EXPERIMENTAL=claude-agent-sdk` in the daemon's environment turns the feature on
whatever the config says. To turn the route off, set it to `false` or remove it in the config,
remove `claude-agent-sdk` from `ORRERY_EXPERIMENTAL` if it is there, then restart the daemon.

Orrery runs Claude over ACP today, through the `claude-agent-acp` adapter. `driver:
claude-agent-sdk` is a second, opt-in way: Orrery drives the Claude Agent SDK itself, which lets it
see and decide more of what Claude does (#1153 lists what each slice adds). Orrery checks the launch,
then runs the session through the SDK (#1120), and decides every tool call Claude makes with the
agent's permission rules (#1122): see [What a session may do](#what-a-session-may-do). It runs
on the daemon's own computer or, with only `claude` on the other machine, an SSH host (see
[On an SSH host](#on-an-ssh-host)). It also runs on Windows, with the limits in
[On Windows](#on-windows).

## 1. Install Claude Code and sign in yourself

Orrery runs **your own installed, unmodified `claude`**, never the CLI the SDK bundles, and uses
**the login you made yourself**:

```sh
claude --version            # Claude Code installed on the machine Orrery runs on
claude auth login           # your own sign-in; Orrery offers none
claude auth status          # Orrery asks the same before every session
```

Orrery never opens Claude's credentials file, keychain entries or token files, and never shows or
forwards a login. It takes no Anthropic or Claude variable (`ANTHROPIC_*`, `CLAUDE_*`, such as
`CLAUDE_CODE_OAUTH_TOKEN` or `CLAUDE_ENV_FILE`) from the daemon's own environment: the only
credential or Claude override Claude gets beyond its own login is one set in the agent's `env`.
`CLAUDE_CONFIG_DIR` is kept, so a daemon started with it uses the login in that directory. Orrery
writes nothing there itself (Claude Code keeps its own session transcripts there).

To use an API key or a cloud provider instead, set its variables in the agent's `env`, as on the
ACP route, written out or as a secret reference (`{ secret: … }`). A secret reference works as it
does over ACP (#1126):

- The session's use check must allow it, or the session is refused before Claude starts.
- The value is read on Orrery's own machine just before Claude starts, and is put only in the
  variable the agent's `env` names.
- Every daemon variable a secret is read from is kept from Claude, whether this agent uses that
  secret or not.
- The value is taken out of the run's events and logs, and out of every error the session
  reports.

A secret reference in one of the agent's MCP servers' `env` is checked and read the same way,
and reaches only that server, in the variable its `env` names (see "MCP servers" below).

## 2. One subscription, one person

A Claude subscription belongs to one person. Run the SDK driver only on your own daemon, for your
own work. **A daemon that runs other people's work must not route it through one person's
login**: give that daemon its own API key in the agent's `env`, or use the ACP route with each
person's own setup.

### How it counts against your limits

Work run through the Claude Agent SDK draws from your Claude plan's usage limits like Claude
Code does ([Anthropic: use the Claude Agent SDK with your Claude plan](https://support.claude.com/en/articles/15036540-use-the-claude-agent-sdk-with-your-claude-plan)).
People have measured SDK and `claude -p` traffic using up the 5-hour limit faster than
interactive Claude Code, so expect a run to use more of it than the same work typed by hand.
Orrery does not try to change that: Claude Code reports the SDK's own entrypoint (`sdk-ts`), and
Orrery never claims to be another product. An entrypoint of Orrery's own waits on Anthropic's
answer. With an API key the work is billed to that key's account instead (#1127).

What Orrery shows, all from what Claude Code itself sends (Orrery calls no usage service and reads
no credentials):

- **Each turn's usage** in the run: the context the turn's last call used against that call's
  model's window, the session's token totals, and Claude Code's estimated cost so far, priced at
  API rates. A turn with no call of its own, or whose model reports no window, shows none. The
  cost is an estimate, not a bill; on a subscription you pay by plan, not by it.
- **A limit that is close** (a claude.ai sign-in only) as a warning in the run, with how much of
  it is used and when it resets.
- **A limit that stopped a turn** (a call in that turn failed on a rate limit, or Claude Code
  reported the limit reached during it) ends the step with what happened and when the limit resets,
  for example "Claude reached the weekly limit of its subscription, so the step ended. It
  resets at 2026-11-28T09:00:00.000Z; run the step again after that." An API key's rate limit
  (HTTP 429), once Claude Code stops retrying, ends the step with its own message. Orrery does not
  retry either itself, and never switches to another account.

### Turn and budget caps

An agent, or one step, can set caps that Claude Code enforces itself, inside the session
(#1138), so a runaway step stops near where you said rather than when the turn timeout comes:

```yaml
agents:
  - id: claude
    driver: claude-agent-sdk
    claudeCode:
      maxTurns: 40        # model turns per prompt
      maxBudgetUsd: 5     # stop once the session's estimated spend passes this (US dollars)
```

```yaml
nodes:
  triage:
    type: agent
    agent: { role: claude }
    limits: { maxTurns: 2, maxBudgetUsd: 0.5 }
```

- **`maxTurns`** is the most model turns (one response from Claude and the tool calls in it)
  one prompt may take: the step's first prompt, and again each follow-up Orrery sends for a
  missing deliverable.
- **`maxBudgetUsd`** ends the turn once Claude Code's own running estimate of its spend
  has passed it. It is a stop, not a ceiling: nothing reserves a call's cost before the call is
  sent, so the call that crosses the setting is spent in full, and the reported spend ends
  above it by up to that call (more when several calls were already running, such as
  subagents). It is an estimate at API list prices, the same as the cost the run shows: not
  an invoice limit, and on a subscription not what you pay. Only a spend limit on your
  Anthropic account is a hard ceiling. It counts the session's spend across all its prompts
  since the session started (a follow-up does not start from zero): one step with
  `sessionMode: per-step`, the steps that share it with `per-run`. A resumed session counts
  from when it was reopened, not from its transcript's total.
- **A step's `limits`** lower the agent's for that step; where both set a cap, the lower one
  holds. A capped step gets a Claude Code session of its own, opened for the step and closed
  with it, even for a `per-run` agent, so its budget counts that step alone.
- **A cap hit ends the step** with `AGENT_CAP_REACHED`, `reason` `turn-cap` or `budget-cap`,
  the cap, and the usage so far (`turns`, `costUsd`), for example "Claude reached the turn cap
  (2 turns), so the step ended; estimated spend so far $0.0312." Orrery does not retry it.
- **Only this driver enforces caps.** The config refuses `claudeCode.maxTurns` or
  `maxBudgetUsd` on any other agent, and a step with `limits` whose agent is not on this driver
  is refused before anything starts, never run uncapped. Budgets across agents and runs (#346)
  are separate work.

## 3. Add the agent

```yaml
agents:
  - id: claude
    name: Claude (Agent SDK)
    driver: claude-agent-sdk
    # command: /home/you/.local/bin/claude   # optional; `claude` on PATH when left out
    hostId: local
```

Leave `driver` out and the agent runs over ACP exactly as before.

**From first-run setup.** The app's setup review asks which Claude agent the new configuration
gets: Claude through ACP (`claude-agent-acp`, selected first), Claude through the Claude Agent
SDK (experimental), or none yet. It offers the SDK driver only when it finds `claude` on `PATH`. Finding it runs nothing: no version, handshake or
sign-in check happens during setup, and setup offers no sign-in. A `claude` that is not signed in
is refused when a session opens, with "run `claude auth login`" (#1131). The pick writes the
agent `claude`, with `command: claude-agent-acp` or with `driver: claude-agent-sdk` and no
command; change it or add others in Settings.

## What Orrery checks before a session

These checks start two short-lived local processes, `claude --version` and `claude auth status
--json`, with the environment described above. Neither starts an SDK session or a model turn.
Orrery keeps none of their output beyond the version number and the auth method and provider
names: no error or log carries text the CLI printed.

1. **The executable**, resolved to the file that would run by its real path. One inside an
   `@anthropic-ai/claude-agent-sdk*` package (the SDK's bundled CLI) is refused.
2. **`claude --version`**, under a deadline.
3. **`claude auth status --json`**, under a deadline. `loggedIn: false` fails the session open
   with "run `claude auth login`". Signed in counts only from a probe that ran to its own exit
   with code 0; a timeout, cancellation, signal, output over the cap, nonzero exit or an answer
   Orrery cannot read fails it.

The agent runs on Orrery's own machine or on an SSH host (see "On an SSH host" below). It takes
no `args` (the SDK builds Claude's arguments) and no `codexExecGate`. Orrery's tool hook always runs on this route,
in process (see "Orrery's tool hook" below). `nativeToolHook: experimental` additionally
requires the Claude Code that runs to be one Orrery verified (see "Which Claude Code runs");
`off` changes nothing, and `on` is refused when the session opens, as on the ACP route, until a
hook is guard-qualified.

### On an SSH host

With `hostId` naming an `ssh` host (#1130), the SDK and Orrery's permission bridge stay on Orrery's
machine, and only `claude` runs on the host. Orrery starts it over the host's own SSH
configuration (identity file, port, `remoteShell`), the way the ACP route starts an agent
there, with the SDK's stream-json on the connection's stdin and stdout. It runs as your own
login on that machine, with the Claude Code found on its login-shell `PATH` (or `command`) and
the sign-in kept there; Orrery reads no credentials there and offers no login. Sign in on the
host itself with `claude auth login`. The two checks above (`claude --version`, then
`claude auth status --json`) are asked on the host, each over its own SSH connection under the
same deadline, and a `claude` that is not signed in is refused with "run `claude auth login` on
<host>".

What `claude` is given there is only what the session sets: the agent's own literal `env`, what
Orrery adds, and the SDK's own variables, on top of the remote login shell's environment. None of
the daemon's environment crosses, and Claude credential variables Orrery would otherwise carry
are left out, as on Orrery's own machine. **No value is put on a command line.** The remote
command holds only variable names, the directory, the command and its arguments. Orrery writes
each value to the connection's stdin first, and the remote shell reads and exports it with
builtins before `claude` starts and is handed the rest of stdin. So a value appears in no
process's argument list on either machine, and in no error or log Orrery writes. A real-sshd
test scans every process's arguments while a session starts and runs.

**The host owns the launch.** The host must be Linux with bash as the remote shell (the
default `bash -lc`) and `flock` (util-linux); anything else is refused before `claude` starts.

- **A marker, not a number.** Every process of a launch carries
  `ORRERY_CLAUDE_SDK_LAUNCH=<token>` in its environment, with a token unique to the launch. A stop
  signals a process only after reading that marker in `/proc/<pid>/environ` right before the
  signal, so another launch's process is not signalled. The read and the signal are two operations:
  a pid given to another process in the moment between them is not ruled out. A
  process that clears its own environment is not followed.
- **One supervisor, explicit states.** Each launch has a state on the host, written only while
  holding the launch's lock (`flock`): `starting`, `admitted` (the one process allowed to become
  `claude`, named by pid and start time), `running`, `stopping` (a stop asked for, not
  confirmed), `stopped` and `done` (both confirmed). The process that becomes `claude` waits
  until the state names it, and the remote shell holds the lock from before it starts until it
  carries the marker. So a stop never runs while a launch is started but not yet visible, and a
  launch a stop overtook never starts. A stop reaches `stopped` only on evidence: before
  admission nothing may start `claude`; after it, the admitted process must be gone or carry
  the marker, and no process may carry the marker any more. Otherwise the launch stays
  `stopping`, the stop reports it unconfirmed, and the host's watchdog keeps trying every
  second. The record is replaced whole (written, then renamed) and checked when read: one that
  cannot be read or written, or that is not a state, keeps any launch from starting and leaves
  the stop unconfirmed, though what carries the marker is still killed. "Confirmed" covers the
  supervised processes, those that carry the marker; a descendant that drops the marker from
  its environment is not one of them, and an empty scan says nothing about it. Tests hold a
  launch inside admission and stop it there, kill the remote shell after admission and stop
  what it admitted, check that a stop it cannot confirm is reported so and signals nothing, and
check records that are cut short, invalid, unreadable or cannot be written.
- **The host stops it by itself.** `claude`'s input comes through a relay in the remote shell,
  which drops a heartbeat line Orrery sends every 5 seconds and records a beat for every line it
  reads. A separate watchdog, which forwards nothing, stops every process of the launch when no
  beat comes for 30 seconds: Orrery frozen or unreachable, the link silently gone, or a `claude`
  that stopped reading so the relay is stuck writing to it. It also stops them 10 seconds after
  the input ended (Orrery closed it, or the connection did), taking the lock as any stop does.
  These deadlines are elapsed time (`/proc/uptime`), not the wall clock. When `claude` exits,
  the remote shell stops what it left. None of this needs a connection back, and only marked
  processes are ever signalled: the relay and the watchdog end by themselves.
- **A normal close leaves what Claude started (#1952).** As on your own machine, a dev server Claude
  started in the background goes on there. Just before Orrery ends the input it sends a line that says so,
  and the host then stops `claude` alone, by its pid and start time (SIGTERM, then SIGKILL 2 seconds
  later). Without that line everything is stopped: after a lost connection, a session that failed, a turn
  that would not end, or a `claude` that ended by itself. Nothing watches what is left, so end it yourself.
- **Orrery confirms it.** Whenever a session ends (closed, cancelled while it opened, or its
  connection lost), Orrery also runs the stop over a new SSH connection and checks that no marked
  process of the launch runs, or after a normal close that `claude` itself does not. A stop that
  cannot be confirmed (the host unreachable, the lock not free in time, or its state record
  unreadable) is not reported as closure: `close()` throws and the session's termination is rejected with reason
  `remote-cleanup-unconfirmed`, so Orrery keeps the agent slot until it knows. The host's own
  stop is what remains.

Not covered: a host that crashes or a process that clears its own environment is not
followed. A stop that cannot show the launch is gone says so rather than claiming closure.

The real-sshd tests check each of these. After a close, `claude` is gone, even one that ignores the end
of its input, and a process it started still runs. Both are gone after a killed connection, a frozen
Orrery (its ssh stopped, no stop sent), a `claude` that stopped reading with no cleanup connection to be
had, and a cancelled open. A close whose cleanup connection cannot be made is reported as unconfirmed,
and the host still ends `claude`.

What does not hold on that machine yet, and so is refused or left out:

- **No rule allows a call there.** The bridge cannot check a directory on another machine, so
  no call is taken to run inside the workspace: each call the policy allows is still a
  person's to allow. Deny rules, asks and protected paths apply as everywhere.
- **No attestation.** The Claude Code that runs there is not Orrery's child, so it is not attested
  (the result is logged as unverified), and `nativeToolHook: experimental` is refused on an SSH
  host, as on the ACP route.
- **No secret references.** Secrets are read only on Orrery's own machine, so an agent whose `env`
  (or one of its MCP servers') refers to one is refused on an SSH host.

The workspace must already be on the host (Orrery does not sync code), as for any SSH agent.

### Which Claude Code runs

Orrery starts `claude` itself, so it checks the program it starts (#1124), twice when the agent
has `nativeToolHook: experimental`:

1. **Before it runs at all**, even for `claude --version`: the file at the resolved real path
   must be a regular file (checked before it is opened, so a FIFO or device never blocks the
   check) whose image is pinned for this SDK. Orrery then does not run that path: it runs its own
   copy of exactly the bytes it hashed, kept read-only under `$XDG_CACHE_HOME/orrery/claude-code`
   (`~/.cache/orrery/claude-code` by default) in a directory only your user can use, written once
   per image and hashed again against the pin before every reuse (a copy that no longer matches
   is replaced). The version probe, the auth probe and the session all run that copy, which must
   report the pair's version. An update or replacement of your install between the check and a
   launch therefore changes nothing that runs, and a file that is not a pinned image never runs
   with the session's environment. The check has its own deadline (120 s, a first copy
   included) and the session open's cancellation, and once either ends it, no probe is started.

   This is a trusted cache, not isolation by the operating system: what it cannot stop is a
   process running as your own user rewriting Orrery's copy between that hash and the launch. Such a
   process can already read the session's environment and the daemon's memory, so no check
   Orrery makes from that user could; the second check measures what runs again.
2. **Once it runs**, after it has answered the SDK's `initialize` and before the session is
   given work or its MCP servers start: Orrery hashes the image the kernel runs for that process
   (`/proc/<pid>/exe`), checks that it is still the same process and still Orrery's own child, and
   compares it with the same pin. This check has the open's own deadline and cancellation.

Nothing Claude Code says about itself (a path, its process title) is read or run. The second
check is a measurement of what runs, not a boundary before execution: the first is that.
Verified pairs, Linux x64 only for now:

| Claude Agent SDK | Claude Code | Image (`@anthropic-ai/claude-code-linux-x64`, `claude`) |
| --- | --- | --- |
| 0.3.358 | 2.1.358 | `sha256:b4867406bbf4053e627d466a46dde08b509962e4f0cd240deefc08ed440617d5` |

- **With `nativeToolHook: experimental`** an unverified Claude Code (another version, another
  build of the same version, a wrapper, another platform) is refused before the session is
  given any work.
- **Otherwise** the session runs your own Claude Code whatever its version, and Orrery only logs
  that it is not one it verified (the second check, not waited for). Such a session carries no
  attestation claim.

A pin moves only by a reviewed change with an acceptance run on the new pair.

## The session

One session is one Claude Code process, started by the SDK from the executable checked above,
with your login and the environment described in section 1. Orrery starts it in its own process
group.

**What survives a close.** When the session closes normally, Orrery ends Claude's input and waits
5 seconds for Claude Code to exit. If it has not, Orrery sends it SIGTERM, and SIGKILL 2 seconds
later if it is still running. Only Claude Code's own process is signalled: a dev server, watcher or
other background command Claude started keeps running after the session, as it does on the ACP
route.

**When what Claude started is stopped too.** In these cases Orrery SIGKILLs Claude Code together with
what it started, at once if Claude has not exited within those 5 seconds (no SIGTERM first), and
again once it has exited:

- a host grant is revoked (below): they are killed straight away, and Orrery checks that nothing
  is left before the session restarts. If it cannot tell, for example because of a process it may not
  read and cannot show to be unrelated, the session ends instead;
- a turn does not end within the agent's `cancelGraceMs` of an interrupt;
- the session fails: its permission answerer fails; the SDK session fails (for example Claude
  Code exits with an error, or its output ends while a turn is running, even with a clean exit); Claude Code refuses to undo part of a model or effort change, does
  not confirm a permission mode Orrery set, or retries a turn on a model nobody approved; or a
  live control cannot be put back when its step ends;
- the session never opens, or a prewarmed Claude Code cannot take it (below). A prewarmed Claude
  Code that no session took also ends with whatever it started.

Claude Code runs each command in a process group of its own, so its own group does not reach them
(#1954). On Linux, Orrery therefore gives each launch a marker in its environment
(`ORRERY_CLAUDE_SDK_LAUNCH`) and stops every process that carries it, one that detached itself with
`setsid` included. A process started with a cleared environment, or by a service that was already running,
is not found. On macOS only the group is stopped, so a command can keep running.

**After a crash.** If Orrery itself is killed or crashes, Claude Code keeps running. On Linux, the next
`orrery serve` on the same store stops it (SIGTERM, then SIGKILL 2 seconds later) before it serves, and logs
`stopped a Claude Code that an Orrery process left running`; so does a run you resume from the command line,
before it starts Claude. Only Claude Code itself is signalled, as at a normal close. Asked this way, it ends the
command it is running. If Orrery cannot tell whether the Orrery process that started it has ended, or whether
this is still that Claude Code, it signals nothing, logs that, and looks again at the next start. If it was frozen and had to be killed, its commands can keep running. On macOS nothing
stops it. [What Orrery stops](what-orrery-stops.md) compares the routes.

On an SSH host (above) the local `ssh` process's group is killed at every close, and the remote machine
stops `claude`, or everything, as described above.

### On Windows

A Windows daemon runs Claude through the SDK on its own computer (#1803). What differs there:

- **Which `claude`.** Orrery starts a program, never a script. With `command` left out it takes
  `claude.exe` from `PATH`, or, for an npm install, the `claude.exe` that `claude.cmd` runs. If it
  finds only a script it says so: set `command` to the full path of your `claude.exe`. The daemon
  must run as the Windows user who ran `claude auth login`.
- **What a stop reaches.** Windows has no process groups and no SIGTERM. Orrery ends Claude's
  input and waits 5 seconds, then ends Claude Code's own process at once. That is also all it
  stops in the cases listed above, so what Claude started can keep running after a failed or stuck
  session too. If the daemon crashes or is killed, Windows normally ends Claude Code with it, but this is
  not guaranteed: a Claude Code process can remain, and so can what Claude started. Look for
  them in Task Manager after a crash.
- **File paths.** A file tool's path must be a plain one: with its drive letter (`C:\repo\a.txt`),
  relative to the workspace, or on a network share the workspace is on. Orrery refuses other
  spellings (`/c/repo/a.txt`, `\\?\C:\…`, a name that ends in a dot, a `:stream`), because its
  rules and protected paths would be compared with a different file. Claude is told to use the
  full path.
- **Not available.** `claudeCode.sandbox`, and with it the hosts a judge or person can allow for a
  sandboxed command; `nativeToolHook: experimental`, because no Windows Claude Code is verified
  yet; and an agent on an SSH host. Each is refused. Tool-call diagnostics
  (`diagnostics.toolCalls: keep`) record nothing, as for every agent on Windows.

Orrery starts Claude with a fixed setup:

- **No settings files** unless you list some: your user settings and a checkout's
  `.claude/settings.json` and `settings.local.json` are not loaded, so their hooks do not run and
  their permission rules and `env` do not apply. Your login is still used. To load some, list
  them in the agent's `claudeCode.settingSources` (`user`, `project`, `local`; `project` also
  brings CLAUDE.md), as on the ACP route. Unlike the ACP route, leaving it out loads none.

  **Opt in only to settings you trust, above all ones with hooks.** Orrery's decision governs the
  tool call Claude asks for, not what a loaded file runs by itself:

  - What Orrery still decides: Orrery's hook sees every tool call first. A call its policy denies
    does not run, and a call its policy asks about does not run without an answer, whatever the
    file's allow rules, hooks or `defaultMode` say. The file's MCP servers stay out, and the
    permission mode stays `default`.
  - What Orrery does not decide: a loaded file's hooks are programs Claude Code runs on its own,
    with your account, for every call, even one Orrery then denies. Orrery does not see, ask about
    or sandbox them. A loaded file's `env`, deny rules and hooks also apply, so they can refuse
    a call Orrery would allow.
  - Managed (administrator) settings are not one of the three sources. They always load and
    take precedence over everything else, Orrery's settings included, on this route as on the ACP
    route.
- **Claude Code's command sandbox** with `claudeCode.sandbox: on` (#1134): Bash runs in Claude
  Code's OS sandbox (bubblewrap and socat on Linux, Seatbelt on macOS) with the same settings as
  on the ACP route, and the session fails to start without it. On this route sandboxed commands
  reach no host unless the agent's sandbox rules list it (below). Sandboxed commands cannot read
  Orrery's credentials or private paths, and cannot write its store or config, even inside the
  workspace. Every command is still decided by Orrery. It needs `settingSources: []`, written
  out. **On an SSH host this is unverified:** the sandbox runs on that machine's Claude Code,
  and Orrery's protected paths are paths on Orrery's own machine, so nothing there is checked beyond
  Claude Code starting its sandbox.

```yaml
  - id: claude
    driver: claude-agent-sdk
    claudeCode:
      settingSources: []
      sandbox: on
```
- **The sandbox's rules per agent** (#1136): `sandbox` may instead be the rules Orrery sets for
  this agent, which turn the sandbox on as `sandbox: on` does. Linux is observed against the
  pinned Claude Code (`claude-sdk-acceptance-1120.test.ts`); macOS is not tested.
  - `writePaths`: absolute directories sandboxed commands may write beside the workspace (and
    `additionalDirectories`). Left out, the workspace is all they may write. A path that is,
    lies inside or holds one of Orrery's protected paths (its config, its store, its credentials,
    links followed) refuses the session, and so does any on an SSH host, where Orrery cannot check
    it.
  - `network.allowedDomains`: the only hosts sandboxed commands may reach (`example.com`, or
    `*.example.com` for every host under it; no scheme, port or path). With no judge and no
    one to ask, every other host is refused unasked (Claude Code's strict allowlist), with
    these rules and with `sandbox: on` alone, on this route (the ACP route's `sandbox: on`
    keeps Claude Code's own network behaviour, unchanged). Claude Code keeps a host it was
    allowed for the rest of its session, past any later change to Orrery's policy, so a yes to a
    host is never "once": it lasts for that Claude Code process, and Orrery takes it back by
    restarting Claude Code (below).
  - **Hosts allowed for the Claude session** (#1150): with Claude Code on Orrery's own machine, no
    role subagents (#1141), and a judge (its `networkHosts` kind on) or a person to ask, Orrery
    leaves the allowlist open to asks. A session with role subagents keeps the strict allowlist:
    a grant is the whole Claude Code process's, so a role held to stricter rules would share it. A host off it that a judged rule with `network.hosts` covers is allowed by the judge;
    any other host is put to a person on a card that says what a yes grants, "Let sandboxed
    commands reach `host` for the rest of this Claude session", with the options "Allow for
    this Claude session" and "Reject" (and the judge's view, if it gave one). A typed `deny`
    for the host refuses it before anyone is asked, a rule's `allow` never grants a host, and
    with nobody to answer the host is refused. The sandbox's proxy then lets commands reach
    that one host; another host, a redirect's included, is a new ask. Every such grant, the
    judge's or a person's, is checked against your rules as they are now at every tool call,
    every ask, before every prompt and every 2 seconds while a turn runs. Once one no longer
    holds (for the judge's: the rule is gone or changed, or a typed `ask` covers the host; for
    either: a typed `deny` now covers the host, or the rules cannot be read), Orrery kills Claude
    Code and every command it started, and the running turn fails saying why. The session goes
    on: its next prompt starts a new Claude Code that resumes the same transcript with no
    grants, and the same model and effort. If that restart fails, the session ends.
  - `network.allowUnixSockets`: Unix sockets sandboxed commands may connect to. macOS only:
    Linux's sandbox cannot tell sockets apart by path and keeps them all closed.
  - Commands are still asked about (`autoAllowBashIfSandboxed` stays off), none may leave the
    sandbox, and only this route takes the rules: the ACP route refuses them.

  Before Claude Code starts, Orrery checks the sandbox can run here: on Linux `bwrap` and `socat`
  on the `PATH` Claude Code gets, on macOS `/usr/bin/sandbox-exec`. Missing, the session is
  refused with `NOT_SUPPORTED` and what is missing. Claude Code refuses it at startup too
  (`failIfUnavailable`), which is the only check on an SSH host.

```yaml
  - id: claude
    driver: claude-agent-sdk
    claudeCode:
      settingSources: []
      sandbox:
        writePaths: [/var/cache/my-build]
        network:
          allowedDomains: [registry.npmjs.org, "*.github.com"]
```
- **Only Orrery's MCP servers** (`--strict-mcp-config`): the agent's own `mcpServers`, run by Orrery
  (see below). A checkout's `.mcp.json` and your own Claude MCP config are not loaded.
- Claude Code's own system prompt, and permission mode `default`.
- **Session transcripts are kept** where Claude Code always keeps them, in its own config
  directory, under a session id Orrery picks (the session's `acpSessionId`), so the session can be
  resumed. This is what Claude Code does over ACP too.

### Resume and context recovery

A session opened with `resumeSessionId` continues that earlier session's transcript (Claude
Code's `resume`), with the same guarantees as `session/load` on the ACP route:

- **Recovery required** (`requireContextRecovery`). With no id the open is refused with
  `CONFIG_INVALID` before anything starts. A resume Claude Code refuses (for example an unknown
  id) is refused with `AGENT_PROTOCOL`, and one that does not answer in time with
  `AGENT_TRANSPORT`. In both cases `details.contextRecoveryReason` gives the reason, the
  process is stopped, and no fresh session is opened.
- **Recovery optional.** A refused resume is followed by a fresh session, once the refused
  process is gone, and continuity is reported as `fresh` / `load-failed`.
- **What gets passed on.** Only a session id in UUID form is given to Claude Code. Claude Code
  would also resume a session by its title, which Orrery never asks for. Any other value counts
  as a failed load, and nothing is started for it.
- **What a resume restores.** The conversation only. A permission ask that was pending when
  the earlier session ended is not restored, and resuming authorizes nothing: every tool call
  is decided again.

### Forks

A session opened with `fork` branches an earlier session (#1140; the workflow step option is incubating, `ORRERY_INCUBATING=session-fork`): Claude Code copies
that session's transcript under a new id Orrery chooses (`forkSession`), up to and including the
transcript entry `fork.at` when one is named (`resumeSessionAt`). The source and each fork share
the history up to that point and diverge after it; the source's own transcript is not changed.

- **Where to branch.** Every session reports `forkPoint`, the last entry of its own transcript
  so far, and each turn's result carries the point that turn ended at. Read before a step's first
  turn, `forkPoint` is the exact context the step began with. A subagent's messages are not
  entries of the session's own transcript and never become a fork point.
- **Its own workspace.** The caller names every directory the source session could write to
  (`sourceCwd` and `sourceAdditionalDirectories`). A fork whose working directory, or any of its
  additional directories, is one of those, inside one, or holds one is refused with
  `CONFIG_INVALID` (`details.forkRefusal: shared-workspace`) before anything starts, so two
  sessions never write the same files. Paths are compared by whole components after resolving
  links on disk. A directory on either side that does not resolve on disk is refused
  (`unverified-workspace`), and so is a fork whose source roots are not given
  (`unknown-source-roots`).
- **Always a required recovery.** A fork Claude Code cannot open (an unknown session, or a point
  that is not in its transcript) is refused like a required resume, with
  `details.contextRecoveryReason`; Orrery never opens a fresh session in its place.
- **Refused before anything starts.** A source that is not a session id in UUID form, a malformed
  point, a fork that also asks to resume, and a fork on an SSH host (not supported yet).

Each Orrery turn is one message to Claude; the turn ends with Claude's result. Cancelling a step,
or a turn timeout, interrupts Claude; a turn that has not ended within the agent's
`cancelGraceMs` after that is failed and the process stopped. Claude's text, thinking, tool calls
and results, and its to-do list (as a plan) show in the run like any other agent's. Errors name
what happened, never text Claude printed.

### Faster starts with prewarmed processes

Each session waits for Claude Code to start, load its config, check the sign-in and register
its tools before the first message. An agent can ask Orrery to do that ahead of time:

```yaml
agents:
  - id: claude
    driver: claude-agent-sdk
    claudeCode:
      prewarm: 1   # spare Claude Code processes kept for this agent, 0 to 4; left out: 0 (off)
```

With `prewarm: N`, Orrery starts up to N spare Claude Code processes for the agent after its
first session opens, and a later session takes one instead of starting its own. Each spare holds
about 250 MB of memory while it waits, so keep N small; one is enough for workflows that run
short Claude steps one after another. Spares of an agent with no session for 10 minutes are
closed, and started again with its next session. A spare that dies is not replaced until a
session asks again, and after three failed starts or refused hand-overs in a row the agent's
sessions just start cold.

A spare is only ever given to a session with exactly the same setup: the same agent, Claude
Code executable and version, environment, settings sources, sandbox and Orrery settings. When the
agent's setup changes, its old spares are closed. A session never takes a spare, and starts its
own Claude Code as before, when it resumes an earlier session, runs on an SSH host, is a
typed step (`output`, whose schema Claude Code takes only at start), is offered project memory's tools
(`memory.search` or `memory.marks`, also start-only), keeps file checkpoints
(`fileCheckpoints: on`, also start-only), has turn or budget caps (`maxTurns`,
`maxBudgetUsd` or a step's `limits`, also start-only), has MCP
servers, was delivered secrets, or loads the `project` or `local` settings sources (the
workspace's own Claude settings).

What a spare can do before a session takes it: nothing. Orrery registers stand-ins for its
permission hook and tool checks that refuse every tool call until a session hands over its own
decisions, and the spare is sent no work until then. With `nativeToolHook: experimental` Orrery
attests the spare's process (see below) before it is handed over, as it attests a cold one. If
Claude Code refuses the hand-over (for example a folder it cannot take), the spare is let go
and the session starts cold; no prompt ran in the spare. The daemon log says how long each
session took to be ready and whether it was prewarmed (`Claude Code session ready`, with
`prewarmed` and `readyMs`).

### Restoring a step's edits

With `claudeCode.fileCheckpoints: on` Claude Code keeps a copy of each file before its edit
tools (Edit, Write, NotebookEdit) change it. Every turn's message goes to Claude Code under an
id Orrery picks and records on `agent.turn.started` before the prompt is sent, so the run log
knows where each step started even if Orrery stops mid-turn. Orrery also reads each file an edit
tool is about to change and has changed, and records its digest (`agent.file.observed`)
before the edit runs and before Claude sees the result.

```yaml
agents:
  - id: claude
    driver: claude-agent-sdk
    claudeCode:
      fileCheckpoints: on
```

Reviewing an interrupted step (`orrery recovery review`, or **Mark to run again** / **Abandon the
run** in the app) never touches a file. Restoring is its own action, for a step that started,
did not finish, and has nothing started after it:

```sh
orrery recovery restore-files <run> <step> --exclusive [--json]
```

or **Restore Claude's edits** in the app's recovery section (`runs.restoreFiles`).

Claude Code puts the files back **in place**, and nothing Orrery holds (the run lease included)
keeps another editor, a person or a tool, out of the workspace. So a restore runs only when you
state that nothing else is editing those files until it ends: `--exclusive` on the command line,
the confirmation in the app, `exclusive: true` on the method. Without it nothing is restored.
Orrery does not protect against an edit made while the restore runs: it narrows the window, but
such an edit may be overwritten without Orrery noticing.

Orrery opens the step's Claude Code session again (resumed, required, with no MCP servers and no
turn) and:

1. asks Claude Code which files winding back to the step's first turn would put back;
2. reads each of them. Claude Code winds back all of them or none, so unless every file still
   holds exactly what Claude's last edit left (by its recorded digest), nothing is restored
   and nothing is recorded. A file you or anything else changed since, or one Orrery never saw
   an edit of, keeps its content, and the answer says which file stopped it;
3. records `step.files.restore.started`, then reads each file once more, at the handoff. A
   file that changed in between withdraws the restore (`withdrawn`, recorded): Claude Code is
   not asked, the change survives, and you may restore again once the files are Claude's;
4. asks Claude Code to wind back, then reads each file again and records `step.files.restored`:
   a file is `restored` only when it holds what it held before the step's first edit of it (or
   is gone again, if the step created it), and `unconfirmed` otherwise, whatever Claude Code
   answered. These readings say which bytes are there afterwards, not what happened on the way:
   `restored` does not prove that nobody edited the file during the restore, since an edit
   Claude Code then overwrote leaves the same bytes. Only an edit whose bytes are still there
   shows, as `unconfirmed`. Links Claude Code left alone are counted (`skippedLinks`).

The outcome is `restored`, `partial` (some files confirmed, some not), `failed` (Claude Code
refused, and every file is still as Claude left them), `uncertain` (Claude Code's answer was
lost, or the files are in neither state) or `withdrawn`. Claude Code is asked at most once per
step attempt: once `started` is recorded, a lost answer or a failed write of the outcome
leaves the step's restore `started`, and Orrery refuses to ask again; check the files yourself.
Restoring into a staging copy for comparison, rather than in place, is not offered yet.

What no checkpoint holds is said, not hidden: files a shell command (Bash) or an MCP tool
changed are never put back, and the restore lists those calls of the step (`notRestored`, with
the command when the log kept it). Git-level rollback is not done. Off by default, since the
copies cost disk and time on every edit; an agent over ACP, or whose Claude Code runs on an SSH
host, refuses the setting, since Orrery could not read the files there.

### Typed step results

A workflow step with `output` ([typed step results](../WORKFLOWS.md#typed-step-results-output),
#1137) asks Claude for its final answer as JSON of the given shape. Orrery passes the schema as
the SDK's `outputFormat`, Claude Code makes Claude end the turn with an answer of that shape,
and Orrery checks it again and records it as the step's JSON artifact.

- Claude Code takes the schema only when it starts, so such a step gets a session of its own,
  opened with its schema and closed with the step, even under `sessionMode: per-run`, where
  the run's idle shared session is closed first (as for a step with `secretEnv`). That session
  refuses a prompt for another schema, or for none.
- Claude Code asks Claude again a few times when the answer does not match. When it gives up,
  the step fails with `ARTIFACT_INVALID`, and so does an answer Orrery's own check refuses.

### Model and effort

The session offers the models your Claude Code lists itself (its own aliases such as
`default`, `sonnet` and `opus`, and full ids) as its `model` option, so a run's model choice
and the agent's `defaultModel` work as they do for any agent; a model Claude Code does not
list is refused with the list. A model that takes effort levels also has an `effort` option
(`default`, `low` … `max`); `default` leaves Claude Code's own choice, and switching to a model
that does not take the chosen level goes back to `default`. A session starts on Claude Code's
`default` model. Resuming one is under [Resume and context recovery](#resume-and-context-recovery).

### Live controls and diagnostics (#1144)

A running SDK session can be steered while it runs. ACP sessions do not offer this; Codex app-server sessions do (#1181). The daemon
offers it as `runs.liveSession` (the step's session, its controls and diagnostics; `runs.read`)
and `runs.controlSession` (one control; `runs.control`, audited), protocol 2.70. Only the daemon
driving the run holds its sessions: for a step that has finished, waits, or runs in another
process, there is no live session. Each control that took effect is written to the run's log as
`agent.session.controlled`, with Orrery's line for it and the principal who asked (never a
credential).

In the desktop app, a running step on such a session shows a **Live session** section in its
detail: the diagnostics above, read again every 10 seconds, with the model and permission mode
selects, a Stop task button per background task (it asks to confirm), and Reconnect and Turn
off or Turn on per MCP server. Each control's result is shown and announced, and each is
offered only when the daemon lists `runs.controlSession` and the app can write.

- **Switch model.** Claude Code runs on the new model from its next model call, in a running
  turn too. Only a model Claude Code lists is taken; an effort level the new model does not
  take goes back to `default`. A switch is refused while Claude Code's offer to retry a flagged
  turn on another model is put to a person, or picked and not yet run, so that the retry stays
  the one the person was shown. A flagged turn still never switches models by itself. A run's
  model choice still applies to its next step: a pooled session is put back on it.
- **Permission mode.** `default` or `plan` only. `acceptEdits`, `bypassPermissions`, `dontAsk`
  and `auto` are never offered, because Claude Code would let some calls through without Orrery.
  A change counts only when Claude Code's answer names the mode it is in. If it names another
  allowed mode, or answers with an error (the change may have happened all the same), Orrery starts
  no new turn until Claude Code confirms the mode the step had, refuses the change, and stops the
  session if that confirmation does not come. If the answer names no mode,
  or one Orrery does not offer, Orrery interrupts a running turn, starts no new one, and asks for
  `default` again. The session goes on only when Claude Code's answer
  names `default`; an answer with no mode or another mode, or none at all, stops the session.
- **Stop a background task.** Only a task Claude Code reported as running in the background
  (not its ambient watchers).
- **MCP servers.** Reconnect, turn off or turn back on one of the servers Orrery gave the
  session. Every call to them is still decided by Orrery's policy.
- **Diagnostics.** The model, effort and permission mode, the models Claude Code lists, its
  commands and skills, its context usage (from its last response, with no extra token counting),
  the status of Orrery's MCP servers and the running background tasks. A part Claude Code does not
  answer within 5 seconds is left out and named as unavailable. Names and descriptions are
  cleaned and cut; error text Claude Code or a server gave is never shown.

**Step-scoped.** A control belongs to the step that asked for it. A pooled session passes from
step to step, so a control whose step lets go of the session while it is applied changes nothing
more, and what a step's controls changed (model, effort, permission mode, an MCP server turned
off or on) is put back before the session reaches the next step. A setting that cannot be put
back, with Claude Code's confirmation of the mode where it gives one, stops the session rather
than hand it on.

**Across a host-grant restart (#1150).** A session whose Claude Code is restarted after a revoked
sandbox host grant keeps its live controls. The new Claude Code takes the step's permission mode
and the MCP servers it turned off back, confirmed by it, or the session ends. Neither a
diagnostics read nor a step letting go starts a Claude Code: a put-back with none running is kept
for the next one, which starts with the settings the step started with. A step's put-back with
another Claude Code already under it sets the step's model, effort, mode and servers on that one.

Each control returns one line in Orrery's own words (for example `model switched to sonnet (was
default)`) for the run log.

## What a session may do

Orrery decides every tool call Claude makes with the agent's permission rules (#1122), the same
rules, people and answerer as for Claude over ACP:

- **Denied by a rule, or touching Orrery's own files:** denied before it runs. Claude is told
  why.
- **Asked by a rule:** the run's answerer is asked, a person in the app or the client that
  started the run, even when Claude would have run the call without asking, such as a read in
  its working directory. With nobody to answer, the call is denied.
- **Allowed by a rule:** Claude's own checks still apply. If Claude asks, Orrery answers yes for
  that one call. Claude is never told to remember a yes, so the next identical call is decided
  again, by the rules as they are then.
- **A person's answer** counts for that one call only. When they decline, Claude is told that
  the person declined, followed by the note they wrote with the decline, if any (at most 2,000
  characters, marked as theirs). A note given with an allow is recorded but not sent to Claude.
- **Glob and Grep are denied:** a search can reach a protected folder below where it starts.
  `TodoWrite` always runs.
- **An ask outside a live turn, or after the turn was cancelled,** is denied, and the tool
  does not run. Cancelling while a person is being asked stops Claude's turn too.

An ask card shows the call as Orrery's rules read it, together with what Claude said about it:
why it asks, the path it was blocked on, and for a subagent's call, the tool call that started
the subagent. A note reaches Claude only from an answer given while the turn is live. The ACP
route has no place for one in its permission response, so there it is only recorded.

### Claude's questions

When Claude asks you something with its `AskUserQuestion` tool (#1135), Orrery shows the same
question card as for Claude over ACP (`docs/agent-questions.md`): each question's options, and
an optional box beside each to type your own answer or a note on the option you picked. Your
answer runs the tool with it filled in, as Claude Code's own question UI would, for that one
call. **Decline** tells Claude you did not answer.

Only a person answers a question: the permission rules and the judge never do, and a run with
nobody to ask (`humanInput.mode: auto`) or a question left unanswered when the turn ends is
denied, so Claude carries on without the answer. A question Orrery cannot show whole is denied
without asking anybody. An option's preview is not shown. MCP servers' own forms go to a person
too (see "MCP servers" below).

When Claude has planned and asks to start (`ExitPlanMode`), the permission card shows its plan as
plain text, line breaks and indentation kept, in a box that scrolls on its own. A plan longer than
the 20,000 characters the card shows is not put to anybody, and no rule approves it: Claude is
told to keep planning and ask again with a shorter plan. **Allow** lets Claude start, in the session's usual
permission mode: approving a plan never loosens what Orrery asks you about afterwards. **Decline**
keeps Claude planning, and the note you write with it is sent to Claude, so say what to change.

When safeguards flag a message, Claude Code by default re-runs it on another model without
asking. Orrery turns that off in the settings layer it passes (`switchModelsOnFlag: false`), so
Claude Code offers the switch instead. Whether Orrery shows that offer is a per-agent setting,
`claudeCode.modelFallbackOffer`, and it is **off by default**:

```yaml
agents:
  - id: claude
    driver: claude-agent-sdk
    claudeCode:
      modelFallbackOffer: on   # or off; left out: off, and you are asked once
```

- `off`: no offer is shown, and a flagged turn ends with the refusal.
- `on`: each eligible offer is put to a person, as below.
- Left out: off, and the first time an eligible offer comes, a person is asked once whether to
  turn retry offers on. **Turn retry offers on** turns them on for that agent and shows that
  offer; **Keep them off** leaves them off, and the turn ends with the refusal. Orrery remembers
  the answer per agent in its store (`claude-sdk-model-fallback-offer.json`), where agents
  cannot write. Nothing is remembered when nobody answers, so the question can come again.
  Setting `modelFallbackOffer` in the config overrides the remembered answer, and deleting the
  agent's entry from that file asks again.

The offer is shown
only when it is from the session's current model to another model the session offers in its
model picker; any other offer (an unrecognized model, the same model, or one from a model the
session is not on) ends the turn with the refusal, and nobody is asked. An offer Orrery shows
becomes a one-question card: **Retry on <model>** retries, and the session then stays on the
fallback model (its model option shows it, and a notice says so). **Don't retry**, a decline,
no answer, or a run with nobody to ask ends the turn with the refusal. A session with no way to
ask a person does not take the offer at all, so Claude Code ends such a turn with the refusal. A
retry of only part of the work, such as a subagent's, is noted and leaves the session's model as
it was. Claude Code's other dialogs are not shown on this route.

Orrery checks the retry Claude Code reports against the one the person picked in that turn: the
same model it was offered from, to the same model they were shown. A retry nobody picked, or one
on any other model, fails the turn and stops the session, so it is never shown as a model switch.
Picking **Retry** only lets the fallback model take the turn. The fallback model's own refusals
still end the turn, and every tool call it makes goes through your permission rules, the judge
and Orrery's tool hook exactly as before: the person's pick is not a permission for anything.

### The judge on this route

With the plain-language rule judge set up and turned on ([plain-language-rules.md](../plain-language-rules.md)),
its experimental kinds reach this route too (#1146, #1147, #1149), as advice only. Each is off
until you turn it on in `review.plainRules.experimental.kinds` and grant it. The judge's view is
shown on the ask card and you answer: on this route it never allows a call, saves a standing
grant, or tells Claude to remember anything, and it is not asked about a call a typed `deny` or
`ask` rule holds.

- **`networkHosts`**: Claude's `WebFetch` of an `http` or `https` URL, which your rules ask about
  only because nothing allows it, is judged against your rules with `network`. The judge is shown
  the host and the protocol, never the path, the query or what Claude asked the page for. A view
  of the host alone says nothing about what the URL sends or where a redirect leads, so you
  decide. `WebSearch` is not judged. This is separate from the hosts sandboxed commands may
  reach: there a judged rule with `network.hosts` can allow a host for the rest of the Claude
  Code process (see "Hosts allowed for the Claude session" above, and below), while a
  `WebFetch` only ever gets advice.
- **`mcpCalls`**: a call to a tool on one of the agent's own `mcpServers` is judged against a
  rule naming that server and tool in `mcp`. Only a server Claude reports as one Orrery registered
  in process (`source: "sdk"`), under a name Orrery registered, is judged; a server from your
  Claude Code settings, a plugin or a project file goes to you with no judge's view. Where a call
  is routed says nothing about what the tool does, so you decide.
- **`edits`** and **`commands`**: the judge's view of a write to an existing file in the
  workspace (by its path alone) or of a command.
- **`outsidePaths`** (#1151): the judge's view of a call that reaches outside the workspace: the
  path Claude was stopped at, or the paths the call names, and any folder Claude suggests adding.
- **`plans`** (#1151): the judge's view of a plan Claude asks you to approve, beside the step's
  task and its required deliverables. A plan too long to show whole is refused before anyone is
  asked, as before. A step whose task holds a protected value (a sensitive input or a secret read
  for the run) gets no plan advice: the judge is shown nothing of it.
- **`elicitations`** (#1152): the judge's view of a form one of the agent's MCP servers asks you
  to fill in, shown on the form. The judge sees the server, its message and the fields' names and
  kinds. A server asking you to visit a URL is still declined before anyone is asked.
- **`incomingPrompts`** (#1152): for a run another daemon delegated here, the judge's view of each
  step's task (as the other daemon's workflow rendered it, once per step) is recorded in the run
  (`prompt:judged:advisory`). The judge never sees the prompt Claude is sent, with Orrery's own
  instructions, deliverable paths or revision material, and sees nothing of a step whose task
  holds a protected value. Nothing waits for it and nothing is stopped by it; your rules still
  decide every tool call that follows. A prompt typed on this daemon is not judged.

A judge's allow on this route waits for Orrery to bound the operation itself (for a fetch, what is
sent and where it may redirect; for an MCP tool, what the tool may do). The one exception is a
sandboxed command's host (#1150, see the sandbox's rules above): what the judge allows there is
exactly what Claude Code's sandbox then enforces, connections to that one host, for that Claude
Code process only, and Orrery restarts Claude Code once the grant stops holding. That grant is
not one-time: every sandboxed command in that Claude Code process may reach the host until Orrery
restarts Claude Code (the rule is gone or changed, or a typed `ask` or `deny` now covers the
host) or the session stops. The restarted Claude Code resumes the transcript with no grants. A host the judge
does not allow goes to a person, with the judge's view.

Reads Claude makes itself are not judged here: Claude, not Orrery, opens the file.
No judge is asked for a session whose Claude runs on an SSH host.

### Orrery's tool hook

On this route Orrery's native tool hook (#1123) is a `PreToolUse` callback inside the daemon,
not a separate program per tool call. It sees every call Claude makes, MCP tools and a
subagent's calls included, ahead of Claude's own rules, and decides it the way the ACP route's
hook does:

- a call touching Orrery's own files is denied; then the permission rules decide;
- a call the rules allow but that runs outside the workspace (and outside
  `additionalDirectories`) is asked about, and only a person can allow it, whatever the rules
  say by the time Claude asks. So is a call that does not say where it runs, and any ask Orrery
  cannot tie, as the first ask for it, to a call the hook saw inside the workspace in the same
  turn, for the same tool, with the same input;
- the hook never answers `allow`, so Claude's own check still runs;
- every failure while deciding is an explicit deny, and the hook is installed with
  `onFailure: "block"`, which Claude Code versions without it refuse before the session opens.

With `diagnostics.toolCalls: keep`, the hook records one line per decided call in the ACP
route's hook format (#1000), which Orrery stores as it does a hook program's lines. Recording
can never change an answer, and never holds a session open: lines not stored within two
seconds of the session closing are dropped.

### MCP servers

The agent's `mcpServers` work as on the ACP route (#1125), with the same checks. Orrery runs each
server itself and gives Claude only its name, as an in-process server: Claude never sees the
server's command, arguments or environment, and its secrets stay on Orrery's side.

- A server starts only when Claude first lists its tools or calls one, once the session is open.
  Nothing starts for a session that failed to open, or once it has begun to close.
- **A tool call** is decided by the agent's permission rules when Claude asks for it, as above
  (titles read `<server>: <tool>`). It reaches the server only inside the live turn, and only as
  the call that was decided, with the same arguments. A rule that denies the call since, or an
  automatic allow the rules no longer give, refuses it. Nobody is asked a second time.
- Every request has the relay's deadline, and Claude is told only a short reason when one fails.
- A server's answers pass the session's secret redaction before they reach Claude, so a value
  Orrery read (the server's own credential too) never reaches Claude's context or its transcript,
  even when the server echoes it.
- A server's name may hold only letters, digits, `-` and single `_`, at most 64 characters, so
  Claude's tool names (`mcp__<server>__<tool>`) stay unambiguous. Another name refuses the
  session before anything starts.
- **A server's form** (`elicitation/create`) is put to a person as a question card, headed
  `<server> asks:`, and the server gets only that person's answer: **accept** with what they
  filled in, **decline**, or **cancel** when nobody answered before the turn ended or the run has
  nobody to ask (`humanInput.mode: auto`). A session with no way to ask a person at all does not
  offer forms, and the server is told so when it starts. A form is shown only while one of Claude's calls to that
  server is running, and is tied to that call: when the call ends first, the card is taken away
  and the server is answered **cancel**, whatever is filled in later. That holds up to the moment
  the answer is handed to the server: an answer still waiting its turn to be sent when the call
  ends goes out as **cancel**, with nothing the person filled in. A form asked outside a tool
  call is cancelled, a form Orrery cannot show whole (a password field, say, or a message that no
  longer fits with the server's name ahead of it) or a page to visit (`mode: url`) is declined,
  and nobody is asked. The permission rules and the judge never answer a form.

### Orrery's step tools

Every session on this route that Orrery starts gets two tools of Orrery's own (#1142), on an
in-process server named `orrery`, unless the agent keeps prewarmed spares (`claudeCode.prewarm`
above 0, #1143): Claude Code is given its tools when it starts, and a spare starts before any
session does. Claude's use of them is not asked about, and they answer only in a live turn:

- **`report_deliverable`** (`mcp__orrery__report_deliverable`): Claude names one of the step's
  deliverables, by its name or exact path as the task's deliverables block lists it, once its file
  is written, with an optional note (at most 500 characters). Orrery checks that the step asked for
  it and that the file is there, and shows `Deliverable reported: <name>` on the step, with the
  note. It changes nothing else: the step still collects and checks every deliverable when the
  turn ends, and a missing or invalid one still gets a follow-up turn.
- **`update_plan`** (`mcp__orrery__update_plan`): replaces the plan shown on the step with the
  entries given (1 to 50, each with `content` of at most 500 characters, a `status` of
  `pending`, `in_progress` or `completed`, and an optional `priority`), as Claude Code's own
  `TodoWrite` does.

With project memory on and the owner's opt-in (`memory.search`, `memory.marks`), the same server also
offers `memory_search`, `memory_mark` and `memory_propose` (#1815). Orrery's policy decides each call as
`orrery-memory: <tool>`. A session with them always starts cold, and one with role subagents goes
without them; see [Project memory](../PROJECT-MEMORY.md#searching-mid-turn).

Because Orrery serves its tools under the name `orrery`, an agent's own MCP server may not be named
`orrery` on this route; such a config is refused before the session starts.

### The coordinator's session: no tools of its own

With the experimental `coordinator` flag on as well as this route's experimental setting, this route
can host the coordinator's session (#1881, #1904): an agent named in `coordinator.agent` with
`driver: claude-agent-sdk`, on Orrery's own machine. It is the only route that can. Such a session
has no tools of its own, which Orrery enforces in three places:

- **At launch.** Claude Code starts with no built-in tools (`--tools=`), every built-in tool name
  denied as well, no settings files (whatever `claudeCode.settingSources` says), no plugins or
  subagents, and only the coordinator's tools as MCP (`--strict-mcp-config`). Its tools are an
  in-process server, `orrery-coordinator`, answered in the daemon: no token or credential is in
  Claude Code's environment or arguments. Orrery's step tools and read, the agent's MCP servers,
  prewarmed spares, file checkpoints and Claude Code's own memory are left out. A session asked for
  a typed result, role subagents or a fork is refused before Claude Code starts.
- **Before any call, and each turn.** Claude Code's `system/init` lists the tools, MCP servers and
  plugins the turn runs with. The coordinator's tools answer nothing until this Claude Code process
  has reported exactly them, the `orrery-coordinator` server and no plugin. If a report lists
  anything else, leaves out one of those lists or the coordinator's server, or a turn runs before
  any report, the turn fails and Claude Code is stopped. A restarted or replaced Claude Code starts
  unverified.
- **Each call.** Any other tool (`Bash`, `Edit`, `Read`, `TodoWrite`, a question) is denied before
  your permission rules are read, in the hook and at Claude's ask.

A person's message that starts with `/` is sent after a short lead-in, so Claude Code never runs it
as a slash command. With either setting off, or on an SSH host, the coordinator refuses the agent
before anything starts.

Claude Code loads some plugins of its own whatever its settings say. Orrery switches off the ones it
knows, so a new Claude Code release that adds one is refused until Orrery knows it too.

The coordinator's session has been checked against a stand-in for Claude Code only. A tool-only
session with no servers at all has also been run on an installed Claude Code
([Asking an agent one question](../ask-agent.md)); that does not cover the coordinator's own tools.
Treat the route as experimental, not as a qualified coordinator host.

### Orrery's read (`claudeCode.read: orrery`)

By default Claude reads files with Claude Code's own `Read`, decided by the rules above but
performed by Claude. With `claudeCode.read: orrery` (#1142) Orrery performs every file read itself,
the way it serves an ACP agent's `fs/read_text_file`:

```yaml
agents:
  - id: claude
    driver: claude-agent-sdk
    claudeCode:
      read: orrery
```

- Claude Code's `Read` is taken away, and its name points at Orrery's `read_file`, a tool on an
  in-process server named `orrery` (`mcp__orrery__read_file`). It takes `Read`'s input
  (`file_path`, `offset`, `limit`) and gives back numbered lines as `Read` does, 2,000 at a time.
- A read is decided when it runs, as a `Read <path>` call of kind `read`: inside the session's
  directories only, never Orrery's own files, links followed and the stricter answer standing for
  the path as written and the file it reaches. An ask goes to the run's answerer with one-time
  options only, and after the answer the rules are read again; a deny since wins.
- Only an ordinary file is read, bound to the file that was decided, and checked again on the
  open file before a byte is read. A file swapped in between is not read.
- Nothing about what a path leads to (a link out of the session's directories, a directory, a
  path that cannot be resolved) is told before the read is allowed: such a path is decided as
  written first, and a refused read hears the same whatever is behind it.
- The contents reach Claude only if, after the read, the turn is still live and the rules still
  allow it. Otherwise the read stays recorded as done and Claude gets nothing.
- **The plain-language judge** (#701), when the run has one, may allow a read that a rule would
  otherwise ask about, once, as it does for an ACP agent's reads (#1148): only a path that is the
  file it reaches (no link), only an existing file, shown to the judge by Orrery's own label and
  bound by identity. After the verdict, and again just before the read, the rules and the file
  must still be the ones the judge relied on, and the opened file must still have one name; a
  file replaced while the judge decided goes to the person, with the judge's reason. A path whose
  description would carry a session secret is never sent to the judge. Not for Claude on an SSH
  host.
- Each read is recorded on the step before it starts and its outcome after
  (`agent.fs.authorized`, `agent.fs.completed`), as on the ACP route. A read whose record cannot
  be written does not start, and a session with no record of its reads at all is refused when it
  opens.
- Claude's use of the tool itself is not asked about (the read is). Outside a live turn it is
  refused.
- A file larger than 4 MiB is not read: Orrery never takes more of a file into memory than that
  (and one byte), so a larger one is refused with a fixed reason once the read is allowed.
- The text is not redacted, as on the ACP route: what Claude edits has to match the file.

Limits:

- **Orrery's own machine only.** For a Claude Code on an SSH host the files are on that host, so
  the session is refused before it starts. Over ACP the setting is refused when the config is
  loaded: Claude's ACP adapter reads files itself and never asks Orrery to.
- **Editing an existing file.** Claude Code's `Edit` and `Write` can refuse to change an
  existing file that its own `Read` has not read in the session, and Orrery's read is not `Read`.
  Where they do, Claude changes existing files by other means (a shell command, which the rules
  decide as usual) until Orrery's own write tools exist. This has not yet been checked against a
  signed-in Claude Code.
- `Grep` and `Glob` stay denied, as without it.

### How your permission rules read these calls

Orrery decides each call with the same permission rules it uses for Claude over ACP (#1119). A rule that matches by title (`titlePattern`) is matched
against the title Claude's ACP adapter would show for that call, so a title rule you wrote for
ACP sessions holds here too. Orrery reproduces that title for Bash and PowerShell, Read, Write,
Edit, WebFetch, WebSearch and MCP tools. For other tools (Glob, Grep, NotebookEdit, subagents and
the like) it cannot, so those calls are kept strict:

- no rule allows them, so they are asked, even under `default: allow`;
- every deny or ask title rule for their kind applies, even one written for a different call;
- an "always" answer is used for that call only, not saved as a standing allow.
