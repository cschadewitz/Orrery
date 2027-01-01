# Codex through its app-server (experimental)

`driver: codex-app-server` is a second way for Orrery to talk to Codex (#1154, tracking #1189).
Instead of starting the `codex-acp` adapter, Orrery starts your installed Codex CLI as
`codex app-server` and speaks its protocol directly. This page says what it needs and what it
does not fix. The full description is in
[WORKFLOWS.md](../WORKFLOWS.md#codex-through-its-app-server-driver-codex-app-server-experimental),
and the evidence is in the [hook coverage page](../agent-hook-coverage.md#evidence-for-the-codex-app-server-drivers-asks-1165).

**It is experimental, and off by default.** Turn it on in `orrery.config.yaml`:

```yaml
experimental:
  codex-app-server: true
```

(or with `ORRERY_EXPERIMENTAL=codex-app-server` in the daemon's environment). Until then an agent
with `driver: codex-app-server` is refused when its session opens, before anything runs (#1168).
With it on, the experiment is **local only**: Orrery opens the route on its own machine and logs
for every session that it is experimental and not qualified (#1165). An agent on any other host,
an SSH host included, is still refused with the flag on. It claims no support tier and
is not a guard. The ACP adapter (`codex-acp`) with no `driver` stays the default way to run Codex.

**Turning it on or off takes a daemon restart.** `experimental` is not one of the settings a
running daemon reloads: Apply in the desktop app reports that a restart is needed, and the daemon
keeps the setting it started with until it restarts. So a daemon that started with the feature
on keeps opening `driver: codex-app-server` sessions after you set it to `false` or remove it, until
you restart it. `ORRERY_EXPERIMENTAL=codex-app-server` in the daemon's environment turns the feature on
whatever the config says. To turn the route off, set it to `false` or remove it in the config,
remove `codex-app-server` from `ORRERY_EXPERIMENTAL` if it is there, then restart the daemon.

## What it needs

- **Codex 0.180.0, the native binary, on Linux x64.** Orrery compares the executable's SHA-256
  with the build it pinned before every start, and starts nothing else. An npm install's
  `codex` command is a Node script that starts the native binary, so point `command` at the
  binary itself, for example
  `node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex`.
- **Codex's whole package, as installed.** Codex runs other files from its package: its
  bundled bubblewrap (`codex-resources/bwrap`, the sandbox), `bin/codex-code-mode-host` and
  `codex-path/rg`. Orrery pins these too, and before every start checks that each one is a plain
  file in the package with its pinned SHA-256 (#1286). Leave the package as npm installed it;
  a file that was changed, moved or replaced by a link is refused.
- **No bubblewrap on Codex's `PATH` that you could replace.** Codex runs a `bwrap` it finds on
  its `PATH` before its bundled one, and checks only the bundled one. Orrery therefore accepts a
  `bwrap` on that `PATH` only when it, and every directory above it, is owned by root and
  writable by no one else, as an installed `bubblewrap` system package is. A `bwrap` in your
  home directory or under `/tmp` is refused. Orrery fixes Codex's `PATH` when the session opens,
  checks that one and starts every Codex process of the session with it, so `PATH` must be a
  plain value: an agent whose `PATH` comes from a secret is refused. Every `PATH` entry must be
  an absolute directory with no `.` or `..` part, so that Orrery checks exactly what Codex looks up;
  an empty or relative entry is refused. The whole check has one
  30-second limit; one that does not finish in time starts nothing.
- **Your own `codex login`.** Orrery never signs in, never refreshes a token and never reads
  Codex's credential files. Run `codex login` yourself. A Codex that reports no login is
  refused with "run `codex login`".
- **Orrery's own machine.** The experiment runs only there. The SSH form of the driver (#1166)
  is developer evidence, not a setup path: see [On an SSH host](#on-an-ssh-host).

```yaml
agents:
  - id: codex
    command: /home/you/.local/share/orrery-agents/codex/0.180.0/node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex
    driver: codex-app-server
    hostId: local
```

## What the first-run review shows

For an agent with this driver, the app's first-run review finds the executable as it does for
any agent. It never runs it. It also reads the file's bytes and says whether they match a Codex
build Orrery pinned for this machine, and which version. A missing executable, or one that is not
a pinned build, is reported before anything is started. The review shows the driver as
experimental, with the caveats below. A match is not a check that Codex runs, or that you are
signed in.

## What it adds

- **Typed step results** (#1172). A step with `output` asks Codex for a final answer that
  matches a JSON Schema (`turn/start` `outputSchema`), and Orrery records it as a JSON artifact.
  See [WORKFLOWS.md](../WORKFLOWS.md#typed-step-results-output).
- **A person's reason for a decline reaches the model** (#1174). The note written beside a
  declined ask is sent into the running turn with `turn/steer`, or with the next prompt.
- **Guidance into a running turn** (#1174). A person's words reach the turn that is running
  with `turn/steer`, or go ahead of the next prompt when no turn can take them. In the app, a
  running step's Live session section has a Guidance box for this (the `steer` live control).
- **Fork or rewind a thread** (#1175). A session can open as a fork of another thread
  (`thread/fork`), in its own workspace, and can take its own thread back to an earlier turn
  (`thread/revert`). A rewind changes only the conversation: files stay as the dropped turns
  left them.
- **Codex subagents under the step** (#1183). When your own Codex config lets Codex start
  subagents (`[features] multi_agent_v2 = true` with `[agents] enabled = true`), each subagent
  shows under the step as `Codex subagent /root/<name>`, with its calls named after it. Its asks
  go through the same rules as the step's own, and the ask a person sees names the subagent.
  An ask from a thread Codex did not report starting for this session is declined. A subagent
  stops with the step: cancelling the step, or the step's turn ending while a subagent still
  works, interrupts the subagent's turn. As with the step's own commands (#1299), Codex can let
  a command the subagent was already running finish. If it reports that, or never reports the
  subagent ended, Orrery takes no further prompt on that session.
- **A code review step** (#1176). A step with `review` runs Codex's own code review
  (`review/start`, inline) of the uncommitted changes, the changes against a branch, or one
  commit, in a session of its own whose sandbox is read-only for the workspace, with none of the
  agent's MCP servers started. No prompt is sent, and Orrery records the findings as a `review`
  artifact the next step reads. Codex 0.180.0 runs its review without approvals, so an
  escalation is rejected before any ask. An ask that does reach Orrery during a review is declined
  without asking anyone, whatever the agent's policy says. The sandbox does not limit what the
  review reads.
  See [WORKFLOWS.md](../WORKFLOWS.md#code-review-steps-review).
- **Command steps** (#1180). A step with `command` runs one command with Codex's `command/exec`,
  in the sandbox Orrery checked when the thread started, without a model turn. It is sent only on
  an explicit allow (a rule you wrote, or a person's one-time allow); a deny wins, and a default
  or a judge alone sends nothing. Its exit code and output are recorded as an artifact. A
  command the step stops is terminated; unless Codex answers with the command's final result
  within the cancel grace, Orrery runs nothing further on that session. On the exec gate route a
  command step is refused, since `command/exec` runs on Codex's own executor, not the gate.
  See [WORKFLOWS.md](../WORKFLOWS.md#command-steps-command).
- **Codex's questions and MCP servers' forms reach a person** (#1170). Codex's
  `request_user_input` and a form one of the agent's MCP servers asks for during a call are shown
  as a question card, as on the ACP route ([agent questions](../agent-questions.md)). Where
  somebody can be asked, Orrery turns Codex's question tool on outside Plan mode
  (`features.default_mode_request_user_input`). A question that asks for a secret is never
  shown, and a non-blocking question that is not answered in time (Codex's `autoResolutionMs`,
  or two minutes) is answered with nothing. Orrery's rules and the judge never answer either.
- **Orrery's own tools inside Codex** (#1173). Every step's session (not a review's) gives Codex
  two tools under the name `orrery`, the same ones the Claude Agent SDK route offers (#1142):
  `orrery.update_plan` replaces the plan the step shows, and `orrery.report_deliverable` says on the
  step that one of its deliverables is written, once the file is there. Orrery still checks every
  deliverable when the turn ends.

  A third, `orrery.read_file`, is a file read Orrery performs itself. It runs on Orrery's machine,
  outside Codex's sandbox, so it is **off**, and no step turns it on yet. It is only for a
  session that admits it explicitly, and never without the run's durable record. Admitted, it
  reads inside the workspace only, never Orrery's own files. Links are followed and decided both
  as written and where they lead. The agent's `permissions` decide it as `Read <path>`, and an
  ask goes to a person with one-time options only. It is bound to the very file decided,
  recorded on the step before and after, and at most 4 MiB. A refused read does no I/O, and
  Codex gets an error with the reason (a person's note beside a decline included).

  With project memory on and the owner's opt-in (`memory.search`, `memory.marks`), `memory_search`,
  `memory_mark` and `memory_propose` join them (#1815), each call decided as `orrery-memory: <tool>`; see
  [Project memory](../PROJECT-MEMORY.md#searching-mid-turn).

  These are app-server dynamic tools, which Codex 0.180.0 offers only through its experimental
  API, so Orrery asks for that API in the handshake of such a session. Codex keeps a thread's
  tools with the thread: a resumed thread has the ones its first session declared, and Orrery
  refuses a call its own session did not admit. Codex's own shell reads still run in its
  sandbox, unasked.
- **Live controls and diagnostics** (#1181). The daemon serves them with `runs.liveSession`
  and `runs.controlSession` (protocol 2.70, the same methods as #1144), and
  each control is written to the run's log as `agent.session.controlled` with who asked. A
  running session reports its model and reasoning effort, the models
  Codex lists and the efforts the current model takes, the status of Orrery's own MCP servers,
  and the hooks Codex runs. A person can switch the model or the effort, which applies from the
  next turn (Codex's stable protocol has no mid-turn switch). A switch is the step's own: if
  the session is pooled, Orrery puts the model and effort back before the next step is handed it,
  and writes that to the run's log. A switch still reading when its step ends changes nothing. A switch to a model that does not
  take the current effort puts the effort back to that model's default. No control changes the
  approval policy, the approvals reviewer or the sandbox. Reloading MCP servers is not offered:
  Codex's reload reads its config at that moment and starts any server added there, which Orrery
  cannot hold to what it admitted.
- **Background terminals in the Live session section** (#1652, protocol 2.181). A command Codex
  left running in a terminal is listed under Background tasks, with its command line (cut short,
  the session's secrets taken out) and never its output. A command the running turn still waits
  for is listed too. **Stop task** ends one, and a second click confirms it. Only terminals of the
  session's own thread are listed, not a subagent's. If Codex does not answer, the section says so
  instead of showing an empty list. This uses Codex's experimental API, so it is offered only in a
  session that already asks for it: a step session with Orrery's own tools, or one behind the exec
  gate. Orrery does not ask for it for this alone, so a code review step has no such list.

## On an SSH host

> **Not a supported setup.** Orrery's session factory refuses an agent with this driver on an SSH
> host, with the experimental flag on or off, until the route is qualified (#1165). What follows
> describes the driver's SSH form as its tests drive it directly, as developer evidence; it is not
> a way to run the 0.9.0 experiment.

The driver can be pointed at a `type: ssh` host (#1166). Orrery's driver stays in the
daemon. Only `codex app-server` runs on that machine, started over the host's own SSH settings
(identity file, port, login shell) the way the ACP route starts an agent there. Its protocol
travels on the connection's stdin and stdout. It runs as your own login on that machine, with
the Codex, `CODEX_HOME` and `codex login` found there. A Codex that is not signed in there is
refused with "run `codex login`", as on Orrery's own machine.

What the host needs: Linux, bash as the remote shell (the default `bash -lc`), `flock`
(util-linux) and coreutils. A host without them is refused before Codex starts. `namei`
(util-linux) is needed when a `bwrap` is on Codex's `PATH` there.

**The same pins, checked there.** Before anything starts, the remote shell finds `command` on
its login `PATH` and resolves it to the file itself. It then reports to Orrery:

- that file's SHA-256 and inode;
- the digest of each package file Orrery pins;
- whether each `bwrap` on Codex's `PATH` there is root's alone;
- the machine (`uname`).

Orrery compares the report with the pins for that machine. On a mismatch nothing starts, and the
refusal names the host. Otherwise the shell starts exactly the file it checked. Once that
process runs, the shell checks `/proc/<pid>/exe` for the same inode and digest, and kills the
process otherwise, before Orrery sends it anything. These are that host's own reports. They bind
what runs to what was checked there. They are no defence against your account on that machine.

**Nothing left running there.** Every process of a launch carries a marker in its environment,
and a supervisor on the host keeps the launch's state under a lock in
`~/.cache/orrery/codex-app-server/`. Orrery sends a heartbeat. When it stops arriving, or Orrery's input
ends, the host stops the launch by itself. Whenever the connection ends, Orrery also stops the
launch over a new SSH connection, and counts Codex gone only once the host confirms that no
marked process runs. A stop that cannot be confirmed (the host unreachable, say) ends the
session, and is reported as `remote-cleanup-unconfirmed`.

**Values stay out of argument lists.** Orrery writes the agent's `env` to the connection's stdin,
and the remote shell sets it with shell builtins before Codex starts. No value appears in a
process's arguments on either machine.

Refused on an SSH host, before ssh runs:

- **Orrery's pre-tool hook** (`nativeToolHook: experimental`). Orrery admits it against a process on
  its own machine.
- **Secret references** in `env` or in an MCP server's `env`. Set those values in the Codex
  login's own environment there instead.

**Orrery's protected files stay out of reach.** A session that can write (`workspace-write`) must
show that its writable roots there (the working directory, that machine's `/tmp` and `$TMPDIR`)
are apart from Orrery's own protected files, or it is refused:

- When the host runs on Orrery's own kernel in Orrery's own mount namespace (an SSH login to the same
  machine), paths mean the same files on both ends. The roots are then checked against the
  protected paths exactly as on Orrery's own machine.
- **Not supported yet: a session that can write on another machine.** When the host runs another
  kernel, Orrery has no trusted evidence of where that machine's storage lives. A file system type
  the host reports, or its mount table, does not show that a disk is not also mounted on Orrery's
  machine (an iSCSI or shared block device, a VM's disk image on Orrery's own file system, a bind
  of a network share). So Orrery refuses it rather than guess.
- Anything else is refused too: the same kernel in another mount namespace (a container), or a
  daemon that cannot read its own kernel and mount namespace (on Windows or macOS today).

A `read-only` session writes nothing, so it runs on any qualified SSH host.

```yaml
hosts:
  - id: build-box
    type: ssh
    host: build-box.example
    user: you
agents:
  - id: codex
    command: /home/you/.local/share/orrery-agents/codex/0.180.0/node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex
    driver: codex-app-server
    hostId: build-box
```

- **Your plan's usage limits on the agent's card, and a usage hold** (#1179). For a ChatGPT
  login, the usage windows Codex reports (`account/rateLimits/read` at open, then
  `account/rateLimits/updated`) become the agent's: the Agents surface shows each window's used
  share and reset time, and a workflow with `usageLimits.holdBelowPercentLeft` holds a step while
  a window is below it, until the person says to start
  ([WORKFLOWS.md](../WORKFLOWS.md#usage-holds-usagelimits)).

## What it does not fix

- **Calls Codex runs in its sandbox.** Codex decides which commands run inside its own sandbox
  without asking, so Orrery's rules are never consulted for those. The sandbox, not Orrery, bounds
  them.
- **The IPC caveat.** A command Orrery allows can still connect to programs on the same machine,
  through a unix socket, a local port or a named pipe, and make something happen that no rule
  decided. Orrery has not verified that Codex's sandbox prevents this
  ([the IPC caveat](../agent-hook-coverage.md#the-ipc-caveat)).
- **The hook stays fail-open.** Orrery's pre-tool hook (`nativeToolHook: experimental`), which is
  developer and test only on this driver, keeps Codex's own hook runner, which lets a call through when the hook fails
  to run ([on the Codex app-server driver](../agent-hook-coverage.md#on-the-codex-app-server-driver-1161-developer-and-test-only)).
- **A cancel is not proof that a command stopped.** Codex can end a cancelled turn while a
  command it started runs on (#1299). Orrery reports such a cancel as `unconfirmed` or
  `not-carried-out`, and then takes no further prompt on that session.
- **Folders a killed command leaves, until the session closes.** Codex's Linux sandbox makes empty
  `.agents`, `.aws`, `.codex` and `.git` directories in the workspace while a command runs, and
  leaves them when it kills the command, as on a cancel (#1068). Orrery removes them when the
  session closes, on this route and on the ACP one. It removes only an empty
  directory that Codex's own records show Codex made, that was not replaced since, and that no
  running sandbox uses. In doubt it stays. It needs `bash`, `flock` and GNU `stat` on the machine
  Codex runs on, and a file system that says when a directory was made. In a container, a
  directory that a second cancelled command of the session used stays too, because Orrery cannot
  see there whether another sandbox uses it. Codex makes the same directories in `/tmp`
  and in other folders it may write; Orrery clears only the workspace.
- **A process of your own user.** The pins are checked by path, before Codex starts. On their
  own they catch a package that drifted, an update Orrery has not verified, or a file swapped
  before the start, but a process running as you could still replace a file between Orrery's
  check and Codex's start. Orrery therefore also checks whether the start is **sealed** (#1286):
  Codex's executable and its pinned package files, and every directory and link on the way to
  them, are owned by root and writable by no one else, as with an `npm install -g` run as root
  into `/usr/lib/node_modules`. Then no process of yours can change what Orrery checked before it
  starts. Orrery checks this before it reads any digest and again after, and the executable's digest must come from the same file the protected lookup reaches. Then Orrery logs `Codex start is sealed`. Otherwise it logs `Codex start is not sealed`
  with the first path that is yours to change, and the start holds only while you trust your own
  processes not to change the install. A session opened with `launchSeal: "require"` is refused
  instead, before anything starts or any secret is read for it.

  Starting Codex from sealed bytes in memory does not work instead: Codex runs its own
  executable again by its path for every sandboxed command, and from memory it has no path, so
  every command fails. Nor does a private namespace help, since a process of yours has full
  rights inside a namespace your user made.

  What a sealed start does not cover: once started, Codex can still be reached by a process
  running as you. It can read the running Codex's environment, and so the secrets Orrery gave
  it, through `/proc/<pid>/environ`, and attach to it (`ptrace`, `/proc/<pid>/mem`) unless
  `kernel.yama.ptrace_scope` is 1 or more. And Codex starts its sandbox helper through a link it
  makes under `$CODEX_HOME/tmp`, which a process of yours can replace. Holding Codex apart from
  your own user takes running it as another user, not a launch check.
- **The judge advises on commands and on network access, and may allow a read through Orrery's own read tool once** on this driver ([plain-language rules](../plain-language-rules.md#codex)). With `networkHosts` on, a rule with `network` is shown to the judge for the network access a command ask carries, and its verdict goes to you with the ask as advice: you decide, even when the judge says the rule covers the access. Codex's `accept` answers the whole ask, and nothing yet shows that what it grants at execution is limited to the host and protocol the judge saw, so the verdict never answers Codex by itself. Orrery never accepts the host amendment Codex proposes. The judge is asked only when the command itself is already allowed by a typed rule. When a session admits Orrery's own read tool (`orrery.read_file`, off by default), a plain-language read rule can allow one read through it, once, of an existing file Orrery resolved with no link and bound by identity, exactly as on the ACP route: Orrery performs that read itself, so the allow covers only what Orrery reads. Codex's own shell reads stay outside the judge.
- **The judge also advises on an MCP server's form and on a delegated task** (experimental, each off by default). With `elicitations` on, a rule with `advice: elicitations` is shown an MCP server's form before it is put to you, and its verdict appears on the form: you still fill it in or not, and with nobody to ask the form is cancelled without the judge. Only the server's name is Orrery's own fact (a server Orrery configured); the form's message and fields are what the server wrote, and the judge is shown them labelled as the server's claims. A form that comes during a turn holding or listing a protected value, or a turn whose workflow step is unknown, is not shown to the judge at all, since what the server wrote may repeat that value: you get the same form without advice. With `incomingPrompts` on, in a run another daemon delegated here, a rule with `advice: incomingPrompts` is shown the step's task (as its template rendered it, never the assembled prompt, and never a task holding a protected value) when the step's first turn starts. The verdict is recorded beside the turn, and the turn goes ahead whatever it says. Codex's asks for extra permissions for the rest of a turn are declined without asking anyone on this driver, so there is no card for advice on them, and outside-path and plan advice is refused for a session here.
