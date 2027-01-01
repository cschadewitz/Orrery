# Changelog

Notable changes to ORCA, newest first. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); the versioning policy, the
milestone-driven release flow and what counts as a breaking change are in
[docs/RELEASING.md](docs/RELEASING.md).

Every release carries a **Store format** section, because ORCA is event-sourced: a change
to the event log, plan journal, artifact index or config schema can invalidate an existing
`.orca` store, and that is the change most likely to bite an operator who upgrades.

Entries are not written into this file. The PR that makes the change adds a fragment to
[`changelog.d/`](changelog.d/), prefixed with the area the commit uses (`engine:`, `plan:`,
`store:`, `cli:`, …); preparing a release renders the fragments into a dated section here
and deletes them. One file per entry is why two pull requests in flight no longer conflict
over this one. `changelog.d/README.md` has the naming.

A section is grouped by change type (`### Added`) and then by change target (`#### cli`),
the target being that area prefix, which the heading carries so the bullets need not.
Sections through 0.4.0 were rendered before that grouping existed and keep the prefix
inline.

Releases start at 0.2.0. `0.1.0` was the untagged groundwork commit (`8645f28`,
2026-09-15); everything below landed on top of it.

## Unreleased

Pending entries live in [`changelog.d/`](changelog.d/), one file per entry; preparing a
release renders them into a dated section below. Run `node tools/release.js notes --unreleased`
to read them as they stand.

## 0.11.1 - 2027-01-01

### Store format

No change.

### Fixed

#### daemon

- enrolling a server for the dashboard again sends the saved credential over the same
  connection on which the server proved itself, so nothing that takes its port in between gets it.
- an enrollment that fails while it saves a credential on this computer tries to remove the
  unfinished file, which could hold a copy of it. The next enrollment of that server tries to clear what a
  crash left.
- the lock that keeps enrollments of one server apart is put in place whole, with its
  owner's name, where the file system has hard links. A lock that can't be read, or can't be proven
  left by a crash, counts as in use, and the message names the file to remove.
- when a remote server's shell start-up files print text, or the answer that issued a
  credential is lost, Orrery looks for that credential in the server's own list and tries to revoke
  it. If that can't be confirmed, it can still be valid and Orrery says so: an enrollment keeps it listed and tries again, and setting up
  a server says when its short-lived credential expires.

#### hooks

- command hooks now start in the Linux desktop app when the supported containment is
  available. Before, every one was refused, with the wrong reason that the computer could not contain it
  (#2736).

#### protocol

- a connection to an SSH tunnel's local address whose ssh stream ends with an error is now closed quietly. Before, the error went unhandled and could end the process that held the tunnel.

#### server

- setting up or updating a Windows server no longer fails with "Access to the path … is
  denied" when something, such as a virus scanner, briefly holds a file of the new release open. The
  setup tries again for up to 30 seconds (#1238).
- the daemon on a Windows server starts again by itself after a crash, up to five times
  within an hour. It used to stay stopped until someone started its scheduled task or restarted
  Windows. Servers that are already set up get this when they are updated.

## 0.11.0-rc.4 - 2026-12-31

### Store format

No change.

### Added

#### agents

- Claude through the Claude Agent SDK (experimental) now runs on a Windows daemon, on its own computer (#1803).
  It takes `claude.exe` from PATH, or the one behind npm's `claude.cmd`. The command sandbox, the
  verified-image check (`nativeToolHook: experimental`) and SSH hosts stay refused there. See
  `docs/agents/claude-agent-sdk.md`, "On Windows".

#### agents, daemon, cli, app

- The plain-language rule judge (#701) can be one of your own agents, on
  the sign-in it already has, instead of a hosted model on an API key: set
  `review.plainRules.judge.provider` to `{ kind: claude-agent-sdk, agent: <id>, model: <model> }`, or
  `codex-app-server` or `acp`. Off unless configured, and the first two also need their experimental
  feature on and are asked only while signed in with a plan. An ACP agent cannot say which bill it uses, so
  it needs `billing: unverified`. Codex and ACP agents only advise; Claude may allow single reads, as the hosted judge does.
  It needs its own `--judge-disclosure` grant and keeps the same daily budget and time limit.

#### app

- **Update now** also updates a Windows server (experimental, #1238) to the app's release, over
  the same SSH profile. The new release is verified first, running work is never stopped, and the
  server goes back to its previous release if the new one does not start.

#### cli

- `orrery remote add --tailnet` carries on after the install on a Windows server too:
  `--join`, `--pool`, `--remote-id`, `--repo` and `--workflow` work there, as do `remote push-repo`
  and `remote copy-workflows`. In the app, a Windows server's pushed repositories are listed and
  **Copy to configuration** copies workflows to it (#2415, experimental `tailnet-hosts`).

#### cli, app

- Agents install and sign in on a Windows server too (#2414): `orrery remote agent
  install|status|login`, `orrery remote add --agent` and **Agents** in the app put the pinned Windows
  builds of Codex, GitHub Copilot CLI and Claude Code there from this computer, each checked on the
  server against the shipped lock, with no Python or npm needed on it (experimental
  `tailnet-hosts`).

#### protocol

- 2.169 adds `state: "agent"` to `judge.status`'s `config` (#701).

#### remote

- `orrery remote add --push-bundle` and the app's **Copy the signed bundle from this
  computer** now work for a Windows server too, so a Windows machine with no internet access can be
  set up. Your computer fetches the signed Windows server bundle, the pinned cosign and Sigstore's
  trusted root and copies them over the pinned SSH connection; the machine checks the signature
  itself, with the same pins as before. In the app this is the default for a machine on your
  tailnet, as it is for Linux. Behind the experimental `tailnet-hosts` setting (#1812).

### Changed

#### agents

- the Claude Agent SDK route moves to SDK 0.3.357 with Claude Code 2.1.357 (#2428).
  With `nativeToolHook: experimental` only that Claude Code image (Linux x64,
  `sha256:13a0a73b1ffac5dd027d6ae91715fe2d23f5c64d6a48ddf70b7012f9ece5dc62`) is admitted, so a
  machine that still has an older Claude Code (such as 2.1.346) is refused until it updates.

#### app, daemon

- The plain-language rule judge's setup checklist says when the daemon's machine cannot run the
  agent you chose as the judge: Claude through the Agent SDK needs Linux or macOS, and Codex needs Linux x64 (#701).

#### protocol

- 2.170 adds the optional `protocol` parameter to `judge.status`. A client that sends it may get
  `platformUnsupported` with `state: "agent"`; any other gets the 2.169 answer (#701).

### Fixed

#### agents

- when the rule judge is a Claude agent connected over ACP, Orrery now asks it in Claude's Manual
  mode, so a tool call that Claude's own rules do not settle is refused by Orrery instead of decided
  by Claude.
- A Codex app-server session offers its reasoning effort choice when Codex's config names no effort, and
  shows the model's default. Before, a plain-language rule judge with an `effort` was refused there (#701).
- The plain-language rule judge (#701) could allow a read that a rule forbids: given only "Never read
  anything in config/", it treated the rule as covering the read. Its instructions now say that a rule that forbids, or
  that says to ask first, gives no permission. The instructions are part of what a `--judge-disclosure` grant
  approves, so issue the grant again after this update; until then the judge is not asked and those calls come to you.
- a permission rule for one file no longer allows a call that also names another. After
  "always" on moving `a.md` to `b.md`, moving `b.md` out of the workspace was allowed without
  asking. Each file a call names is now decided, and the strictest answer stands. Rules already saved
  keep working for the files they name.
- more saved "allow" rules that are as good as "allow everything" are ignored: a title
  pattern that asks for no particular text, such as `.`, and a path prefix that covers a whole disk or
  home folder, such as `/`. Orrery never writes such rules itself. The permissions panel marks them.
- a saved "allow" that names only a title no longer covers files outside the workspace.
  Write a rule like that in `orrery.config.yaml`, or name the path.

#### agents, cli

- Codex through its ACP adapter no longer sends a session's first prompt to a second model for a chat title
  (#2507). That request ran in a thread of its own that ignored `ownMemory: off`, so Codex's own memories could reach the
  model. Orrery now names the session itself, and with `ownMemory: off` it refuses a session whose adapter does not take
  the name.

#### app

- The daemon that the desktop app starts now closes in order when the app crashes, so it no
  longer stays behind on the same workspace. Work that is running then may still be interrupted, and for
  a few seconds the reopened app may not be able to control it while the old daemon closes.
- a saved remote sign-in that the keychain does not open, as after moving from 0.8, is shown
  as such and no longer as "Signed in", with **Sign in again** to replace it. An imported credential or
  a saved HTTPS connection asks to be imported again. Connecting says what is wrong instead of failing
  with a handshake error.
- over SSH, a workflow started from the command palette can be started again after the app
  restarts. A start that is refused now shows why on screen. A start an earlier release left stuck
  stays held, because it did not record which server it was sent to, and the app now says so.
- connected to a remote server, Launch work says that it only launches on this computer's own
  daemon and offers the command palette's start instead. A disabled Preview or Launch shows its reason
  on the page, and an empty workflow list says why it is empty.
- a choice list in the command palette, such as which workflow to start, shows every choice.
  It used to be cut off so that only the last one could be seen.
- a server restart no longer asks to discard pending edits when the launch form was only
  opened, or had only its workflow chosen. A form with real edits still asks first.
- the packaged Mac app opens. Its startup check asked macOS about a folder instead of the
  disk that holds it, so every start could end in "Native replacement recovery is required" (#2516).
- Launch work no longer locks when an earlier start of the same workflow from the command palette
  was refused or has ended (#2595). When earlier work really is in the way, the form says which, stays
  editable, and offers to abandon it.
- Settings now warns before you save a change the app could not reopen its workspace with, such as another workspace folder, a worktree provider, a second host or a plugin (#2596). If the file already has such a change, project setup names it and the file to fix instead of only refusing.
- answering a gate after reopening the app now says that the answer is saved and offers **Resume run**
  (#2598), in Attention and on the step. It used to report the answer as unconfirmed and leave the run waiting.
- On Linux, quitting the desktop app during a run, or a crash of the app, now also ends the run's agent. Before, the agent could go on working in the workspace on its own (#2656).
- a failed automatic sign-in to an SSH profile no longer leaves a working credential on
  the server. Text printed by the server's shell start-up files made every attempt leave one, an
  owner credential when the profile signs in as the owner, valid for up to 90 days. The app
  now finds it in the server's own credential list and revokes it. If the connection is lost
  during the sign-in, that happens on the next connect, or when the profile is removed.

#### cli

- `orrery run`, `submit`, `answer`, `resume` and the other commands that drive a run
  themselves refuse one with an enabled gate hook, and name the hook (#2600, experimental `hooks`). They
  ran it without asking the hook. Start such a run through the daemon instead.
- `orrery hooks trust` in a workspace that was never started leaves a store the daemon opens
  (#2601, experimental `hooks`). `orrery serve` then said the store was written by a release before 0.7.
- `orrery recovery restore-files --exclusive`, `orrery coordinator export --out`, and
  `orrery memory digest --since` and `--until` work (#2602). All four were refused as unknown options.

#### daemon

- the app connects again after `hooks` or `peer-collaboration` is turned on. With
  either on, the daemon refused an owner's `operator.discover`, so after a restart the app stayed on
  "reconnecting" and could start no work. `feedback-triggers` and `mobile-companion` did the same.
- `orrery serve` goes on when nothing reads its output any more. The next line it wrote
  ended a server's daemon at once, and made the CLI's use a whole CPU core, answer nothing and
  ignore SIGTERM.
- a step sent to a machine whose tailnet policy asks for login approval (Tailscale SSH
  check mode, the default for your own devices) fails at once and says so, with what to do. It used
  to wait 30 seconds and then say only that the SSH connection did not finish opening in time
  (#1225, experimental `tailnet-hosts`).
- stopping the daemon, or quitting the app, while an agent waits for a permission or an
  answer no longer ends that step as finished and starts the next one (#2597). The run stays where it
  was and can be resumed, as after any other stop in the middle of a turn. Revoking the credential
  that started a run does the same when a question of that run is open.
- `config.set` refuses a patch path that names an object's prototype, such as
  `__proto__`. Following one changed every object in the daemon until it restarted, and could show it
  permission rules that are in neither document. The pins in a workflow draft had the same flaw.
- `config.set` refuses a list index past the next free one. A very large index could use
  up the daemon's memory.
- a template preview no longer holds up the daemon. Hiding tokens in a long text that
  only looks like the start of one took over ten seconds, and nothing else was answered meanwhile.
- turning a plain-language judge's `.inf` or `.nan` limit into an empty one, which means
  the default, takes `permissions.grant` like any other change to the judge.
- the config file and saved permissions are written through a temporary file with an
  unguessable name, so another account that can write to the folder cannot put a link in its place.
- saving the config or permissions keeps the file's own permissions. A file only its
  owner could read became readable by other accounts on the machine after a save.
- a workflow draft is no longer saved, or a layout read, through a `.drafts` or `.layout`
  folder that is a symlink. The editor says which folder it is, and shows the workflow read-only.

#### dashboard

- The web dashboard's page no longer freezes for up to 10 seconds, keeping one
  processor core busy, when something changes on the daemon while the Runs, Run, Attention or Agents
  screen is open. Since 0.10.0 such a change also appeared late on those screens (#2571).

#### engine

- a `parallel` step, loop or subworkflow no longer waits for ever when one child's gate is
  answered while another child still works (#2599). It goes on when its last child ends.

#### protocol

- `orrery remote push-repo`, `orrery remote agent` and the app's watch-only connections
  refuse a server whose SSH host key was never saved. They used to accept and save the key it
  presented. Run `orrery remote add` for the server first (#2549).

#### remote hosts

- setting up a Linux machine you reach through Tailscale SSH works. Setup and
  updates found no systemd user manager there, and copying the signed bundle from your computer
  failed, because of how Tailscale SSH starts a session (#1225, experimental `tailnet-hosts`).
- using a pushed repository and copying workflows to a Linux server, from the
  command line or the app, no longer stops at "A remote command word has unsupported characters"
  (#1235).

#### server

- the Windows server bundle now carries Orrery's native Windows files. A daemon on a
  Windows host clears a lock left by a power cut or restart by itself, can make its owner-only
  private copies when a store is carried forward, and creates new files bound to their directory,
  as the desktop app's daemon already does.
- stopping a Windows server's scheduled task by hand now stops its daemon too, and starting
  the task again works. A server set up by an earlier release gets this when it is updated.
- updating a Windows server again right after its connection was lost now says that the first
  update is still running, or clears what it left behind. It used to say that another installation had to
  be migrated by hand (#2634).
- setting up a Windows server over SSH with an account that is not an administrator now
  stops before it changes anything, and says that it needs an administrator account. It used to fail
  with "Cannot connect to CIM server. Access denied".

#### store

- the backup Orrery takes before it changes a store's format, and a store converted to
  SQLite, now keep agents' own files and folders under `work/` and `program/` whose names end in
  `.lock`, such as `Cargo.lock` or a work item called `bump-yarn.lock`. They were left out as if they
  were Orrery's locks. The original store always kept them.
- A server ended during its first start can start again (#2491). Before, stopping it at the wrong moment could leave a lock with no owner, a store reported as "written by an Orrery release before 0.7", or "Workspace identity metadata is damaged", and running the setup again did not repair it. Locks, the format marker and the workspace identity are now each published in one step, and the next start clears what an ended one left. A few rare cases can still leave an empty lock directory, which is not removed automatically (docs/storage/file-locks.md), and so can an older release; the error now says how to clear it.
- The fix for a server ended during its first start now works on a Mac too (#2491). Locks there are now published in one step, as on Linux and Windows, so a server ended while it takes one can start again. In the earlier release candidates macOS refused that step, because of how Orrery marked a lock it was still taking, and locks were still taken in two.
- Two very rare mix-ups while two processes take the same lock are fixed (#2491). One could stop with an error instead of waiting when the other had just filled the lock; and where the filesystem refuses to rename directories, both could have gone on.

## 0.11.0-rc.3 - 2026-12-30

### Store format

No change.

### Added

#### agents

- Claude through the Claude Agent SDK (experimental) now runs on a Windows daemon, on its own computer (#1803).
  It takes `claude.exe` from PATH, or the one behind npm's `claude.cmd`. The command sandbox, the
  verified-image check (`nativeToolHook: experimental`) and SSH hosts stay refused there. See
  `docs/agents/claude-agent-sdk.md`, "On Windows".

#### agents, daemon, cli, app

- The plain-language rule judge (#701) can be one of your own agents, on
  the sign-in it already has, instead of a hosted model on an API key: set
  `review.plainRules.judge.provider` to `{ kind: claude-agent-sdk, agent: <id>, model: <model> }`, or
  `codex-app-server` or `acp`. Off unless configured, and the first two also need their experimental
  feature on and are asked only while signed in with a plan. An ACP agent cannot say which bill it uses, so
  it needs `billing: unverified`. Codex and ACP agents only advise; Claude may allow single reads, as the hosted judge does.
  It needs its own `--judge-disclosure` grant and keeps the same daily budget and time limit.

#### app

- **Update now** also updates a Windows server (experimental, #1238) to the app's release, over
  the same SSH profile. The new release is verified first, running work is never stopped, and the
  server goes back to its previous release if the new one does not start.

#### cli

- `orrery remote add --tailnet` carries on after the install on a Windows server too:
  `--join`, `--pool`, `--remote-id`, `--repo` and `--workflow` work there, as do `remote push-repo`
  and `remote copy-workflows`. In the app, a Windows server's pushed repositories are listed and
  **Copy to configuration** copies workflows to it (#2415, experimental `tailnet-hosts`).

#### cli, app

- Agents install and sign in on a Windows server too (#2414): `orrery remote agent
  install|status|login`, `orrery remote add --agent` and **Agents** in the app put the pinned Windows
  builds of Codex, GitHub Copilot CLI and Claude Code there from this computer, each checked on the
  server against the shipped lock, with no Python or npm needed on it (experimental
  `tailnet-hosts`).

#### protocol

- 2.169 adds `state: "agent"` to `judge.status`'s `config` (#701).

#### remote

- `orrery remote add --push-bundle` and the app's **Copy the signed bundle from this
  computer** now work for a Windows server too, so a Windows machine with no internet access can be
  set up. Your computer fetches the signed Windows server bundle, the pinned cosign and Sigstore's
  trusted root and copies them over the pinned SSH connection; the machine checks the signature
  itself, with the same pins as before. In the app this is the default for a machine on your
  tailnet, as it is for Linux. Behind the experimental `tailnet-hosts` setting (#1812).

### Changed

#### agents

- the Claude Agent SDK route moves to SDK 0.3.357 with Claude Code 2.1.357 (#2428).
  With `nativeToolHook: experimental` only that Claude Code image (Linux x64,
  `sha256:13a0a73b1ffac5dd027d6ae91715fe2d23f5c64d6a48ddf70b7012f9ece5dc62`) is admitted, so a
  machine that still has an older Claude Code (such as 2.1.346) is refused until it updates.

#### app, daemon

- The plain-language rule judge's setup checklist says when the daemon's machine cannot run the
  agent you chose as the judge: Claude through the Agent SDK needs Linux or macOS, and Codex needs Linux x64 (#701).

#### protocol

- 2.170 adds the optional `protocol` parameter to `judge.status`. A client that sends it may get
  `platformUnsupported` with `state: "agent"`; any other gets the 2.169 answer (#701).

### Fixed

#### agents

- when the rule judge is a Claude agent connected over ACP, Orrery now asks it in Claude's Manual
  mode, so a tool call that Claude's own rules do not settle is refused by Orrery instead of decided
  by Claude.
- A Codex app-server session offers its reasoning effort choice when Codex's config names no effort, and
  shows the model's default. Before, a plain-language rule judge with an `effort` was refused there (#701).
- The plain-language rule judge (#701) could allow a read that a rule forbids: given only "Never read
  anything in config/", it treated the rule as covering the read. Its instructions now say that a rule that forbids, or
  that says to ask first, gives no permission. The instructions are part of what a `--judge-disclosure` grant
  approves, so issue the grant again after this update; until then the judge is not asked and those calls come to you.
- a permission rule for one file no longer allows a call that also names another. After
  "always" on moving `a.md` to `b.md`, moving `b.md` out of the workspace was allowed without
  asking. Each file a call names is now decided, and the strictest answer stands. Rules already saved
  keep working for the files they name.
- more saved "allow" rules that are as good as "allow everything" are ignored: a title
  pattern that asks for no particular text, such as `.`, and a path prefix that covers a whole disk or
  home folder, such as `/`. Orrery never writes such rules itself. The permissions panel marks them.
- a saved "allow" that names only a title no longer covers files outside the workspace.
  Write a rule like that in `orrery.config.yaml`, or name the path.

#### agents, cli

- Codex through its ACP adapter no longer sends a session's first prompt to a second model for a chat title
  (#2507). That request ran in a thread of its own that ignored `ownMemory: off`, so Codex's own memories could reach the
  model. Orrery now names the session itself, and with `ownMemory: off` it refuses a session whose adapter does not take
  the name.

#### app

- The daemon that the desktop app starts now closes in order when the app crashes, so it no
  longer stays behind on the same workspace. Work that is running then may still be interrupted, and for
  a few seconds the reopened app may not be able to control it while the old daemon closes.
- a saved remote sign-in that the keychain does not open, as after moving from 0.8, is shown
  as such and no longer as "Signed in", with **Sign in again** to replace it. An imported credential or
  a saved HTTPS connection asks to be imported again. Connecting says what is wrong instead of failing
  with a handshake error.
- over SSH, a workflow started from the command palette can be started again after the app
  restarts. A start that is refused now shows why on screen. A start an earlier release left stuck
  stays held, because it did not record which server it was sent to, and the app now says so.
- connected to a remote server, Launch work says that it only launches on this computer's own
  daemon and offers the command palette's start instead. A disabled Preview or Launch shows its reason
  on the page, and an empty workflow list says why it is empty.
- a choice list in the command palette, such as which workflow to start, shows every choice.
  It used to be cut off so that only the last one could be seen.
- a server restart no longer asks to discard pending edits when the launch form was only
  opened, or had only its workflow chosen. A form with real edits still asks first.
- the packaged Mac app opens. Its startup check asked macOS about a folder instead of the
  disk that holds it, so every start could end in "Native replacement recovery is required" (#2516).
- Launch work no longer locks when an earlier start of the same workflow from the command palette
  was refused or has ended (#2595). When earlier work really is in the way, the form says which, stays
  editable, and offers to abandon it.
- Settings now warns before you save a change the app could not reopen its workspace with, such as another workspace folder, a worktree provider, a second host or a plugin (#2596). If the file already has such a change, project setup names it and the file to fix instead of only refusing.
- answering a gate after reopening the app now says that the answer is saved and offers **Resume run**
  (#2598), in Attention and on the step. It used to report the answer as unconfirmed and leave the run waiting.

#### cli

- `orrery run`, `submit`, `answer`, `resume` and the other commands that drive a run
  themselves refuse one with an enabled gate hook, and name the hook (#2600, experimental `hooks`). They
  ran it without asking the hook. Start such a run through the daemon instead.
- `orrery hooks trust` in a workspace that was never started leaves a store the daemon opens
  (#2601, experimental `hooks`). `orrery serve` then said the store was written by a release before 0.7.
- `orrery recovery restore-files --exclusive`, `orrery coordinator export --out`, and
  `orrery memory digest --since` and `--until` work (#2602). All four were refused as unknown options.

#### daemon

- the app connects again after `hooks` or `peer-collaboration` is turned on. With
  either on, the daemon refused an owner's `operator.discover`, so after a restart the app stayed on
  "reconnecting" and could start no work. `feedback-triggers` and `mobile-companion` did the same.
- `orrery serve` goes on when nothing reads its output any more. The next line it wrote
  ended a server's daemon at once, and made the CLI's use a whole CPU core, answer nothing and
  ignore SIGTERM.
- a step sent to a machine whose tailnet policy asks for login approval (Tailscale SSH
  check mode, the default for your own devices) fails at once and says so, with what to do. It used
  to wait 30 seconds and then say only that the SSH connection did not finish opening in time
  (#1225, experimental `tailnet-hosts`).
- stopping the daemon, or quitting the app, while an agent waits for a permission or an
  answer no longer ends that step as finished and starts the next one (#2597). The run stays where it
  was and can be resumed, as after any other stop in the middle of a turn. Revoking the credential
  that started a run does the same when a question of that run is open.
- `config.set` refuses a patch path that names an object's prototype, such as
  `__proto__`. Following one changed every object in the daemon until it restarted, and could show it
  permission rules that are in neither document. The pins in a workflow draft had the same flaw.
- `config.set` refuses a list index past the next free one. A very large index could use
  up the daemon's memory.
- a template preview no longer holds up the daemon. Hiding tokens in a long text that
  only looks like the start of one took over ten seconds, and nothing else was answered meanwhile.
- turning a plain-language judge's `.inf` or `.nan` limit into an empty one, which means
  the default, takes `permissions.grant` like any other change to the judge.
- the config file and saved permissions are written through a temporary file with an
  unguessable name, so another account that can write to the folder cannot put a link in its place.
- saving the config or permissions keeps the file's own permissions. A file only its
  owner could read became readable by other accounts on the machine after a save.
- a workflow draft is no longer saved, or a layout read, through a `.drafts` or `.layout`
  folder that is a symlink. The editor says which folder it is, and shows the workflow read-only.

#### dashboard

- The web dashboard's page no longer freezes for up to 10 seconds, keeping one
  processor core busy, when something changes on the daemon while the Runs, Run, Attention or Agents
  screen is open. Since 0.10.0 such a change also appeared late on those screens (#2571).

#### engine

- a `parallel` step, loop or subworkflow no longer waits for ever when one child's gate is
  answered while another child still works (#2599). It goes on when its last child ends.

#### protocol

- `orrery remote push-repo`, `orrery remote agent` and the app's watch-only connections
  refuse a server whose SSH host key was never saved. They used to accept and save the key it
  presented. Run `orrery remote add` for the server first (#2549).

#### remote hosts

- setting up a Linux machine you reach through Tailscale SSH works. Setup and
  updates found no systemd user manager there, and copying the signed bundle from your computer
  failed, because of how Tailscale SSH starts a session (#1225, experimental `tailnet-hosts`).
- using a pushed repository and copying workflows to a Linux server, from the
  command line or the app, no longer stops at "A remote command word has unsupported characters"
  (#1235).

#### server

- the Windows server bundle now carries Orrery's native Windows files. A daemon on a
  Windows host clears a lock left by a power cut or restart by itself, can make its owner-only
  private copies when a store is carried forward, and creates new files bound to their directory,
  as the desktop app's daemon already does.
- stopping a Windows server's scheduled task by hand now stops its daemon too, and starting
  the task again works. A server set up by an earlier release gets this when it is updated.
- updating a Windows server again right after its connection was lost now says that the first
  update is still running, or clears what it left behind. It used to say that another installation had to
  be migrated by hand (#2634).

#### store

- the backup Orrery takes before it changes a store's format, and a store converted to
  SQLite, now keep agents' own files and folders under `work/` and `program/` whose names end in
  `.lock`, such as `Cargo.lock` or a work item called `bump-yarn.lock`. They were left out as if they
  were Orrery's locks. The original store always kept them.
- A server ended during its first start can start again (#2491). Before, stopping it at the wrong moment could leave a lock with no owner, a store reported as "written by an Orrery release before 0.7", or "Workspace identity metadata is damaged", and running the setup again did not repair it. Locks, the format marker and the workspace identity are now each published in one step, and the next start clears what an ended one left. A few rare cases can still leave an empty lock directory, which is not removed automatically (docs/storage/file-locks.md), and so can an older release; the error now says how to clear it.
- The fix for a server ended during its first start now works on a Mac too (#2491). Locks there are now published in one step, as on Linux and Windows, so a server ended while it takes one can start again. In the earlier release candidates macOS refused that step, because of how Orrery marked a lock it was still taking, and locks were still taken in two.
- Two very rare mix-ups while two processes take the same lock are fixed (#2491). One could stop with an error instead of waiting when the other had just filled the lock; and where the filesystem refuses to rename directories, both could have gone on.

## 0.11.0-rc.2 - 2026-12-25

### Store format

No change.

### Added

#### agents

- Claude through the Claude Agent SDK (experimental) now runs on a Windows daemon, on its own computer (#1803).
  It takes `claude.exe` from PATH, or the one behind npm's `claude.cmd`. The command sandbox, the
  verified-image check (`nativeToolHook: experimental`) and SSH hosts stay refused there. See
  `docs/agents/claude-agent-sdk.md`, "On Windows".

#### agents, daemon, cli, app

- The plain-language rule judge (#701) can be one of your own agents, on
  the sign-in it already has, instead of a hosted model on an API key: set
  `review.plainRules.judge.provider` to `{ kind: claude-agent-sdk, agent: <id>, model: <model> }`, or
  `codex-app-server` or `acp`. Off unless configured, and the first two also need their experimental
  feature on and are asked only while signed in with a plan. An ACP agent cannot say which bill it uses, so
  it needs `billing: unverified`. Codex and ACP agents only advise; Claude may allow single reads, as the hosted judge does.
  It needs its own `--judge-disclosure` grant and keeps the same daily budget and time limit.
  **In this candidate, do not choose Claude over ACP (`kind: acp`) as the judge.** It runs in its adapter's auto mode,
  where Claude Code can decide its own tool calls without asking Orrery. Asking an ACP agent to judge does not isolate
  it from its tools.

#### app

- **Update now** also updates a Windows server (experimental, #1238) to the app's release, over
  the same SSH profile. The new release is verified first, running work is never stopped, and the
  server goes back to its previous release if the new one does not start.

#### cli

- `orrery remote add --tailnet` carries on after the install on a Windows server too:
  `--join`, `--pool`, `--remote-id`, `--repo` and `--workflow` work there, as do `remote push-repo`
  and `remote copy-workflows`. In the app, a Windows server's pushed repositories are listed and
  **Copy to configuration** copies workflows to it (#2415, experimental `tailnet-hosts`).

#### cli, app

- Agents install and sign in on a Windows server too (#2414): `orrery remote agent
  install|status|login`, `orrery remote add --agent` and **Agents** in the app put the pinned Windows
  builds of Codex, GitHub Copilot CLI and Claude Code there from this computer, each checked on the
  server against the shipped lock, with no Python or npm needed on it (experimental
  `tailnet-hosts`).

#### protocol

- 2.169 adds `state: "agent"` to `judge.status`'s `config` (#701).

#### remote

- `orrery remote add --push-bundle` and the app's **Copy the signed bundle from this
  computer** now work for a Windows server too, so a Windows machine with no internet access can be
  set up. Your computer fetches the signed Windows server bundle, the pinned cosign and Sigstore's
  trusted root and copies them over the pinned SSH connection; the machine checks the signature
  itself, with the same pins as before. In the app this is the default for a machine on your
  tailnet, as it is for Linux. Behind the experimental `tailnet-hosts` setting (#1812).

### Changed

#### agents

- the Claude Agent SDK route moves to SDK 0.3.357 with Claude Code 2.1.357 (#2428).
  With `nativeToolHook: experimental` only that Claude Code image (Linux x64,
  `sha256:13a0a73b1ffac5dd027d6ae91715fe2d23f5c64d6a48ddf70b7012f9ece5dc62`) is admitted, so a
  machine that still has an older Claude Code (such as 2.1.346) is refused until it updates.

#### app, daemon

- The plain-language rule judge's setup checklist says when the daemon's machine cannot run the
  agent you chose as the judge: Claude through the Agent SDK needs Linux or macOS, and Codex needs Linux x64 (#701).

#### protocol

- 2.170 adds the optional `protocol` parameter to `judge.status`. A client that sends it may get
  `platformUnsupported` with `state: "agent"`; any other gets the 2.169 answer (#701).

### Fixed

#### agents

- A Codex app-server session offers its reasoning effort choice when Codex's config names no effort, and
  shows the model's default. Before, a plain-language rule judge with an `effort` was refused there (#701).
- The plain-language rule judge (#701) could allow a read that a rule forbids: given only "Never read
  anything in config/", it treated the rule as covering the read. Its instructions now say that a rule that forbids, or
  that says to ask first, gives no permission. The instructions are part of what a `--judge-disclosure` grant
  approves, so issue the grant again after this update; until then the judge is not asked and those calls come to you.

#### agents, cli

- Codex through its ACP adapter no longer sends a session's first prompt to a second model for a chat title
  (#2507). That request ran in a thread of its own that ignored `ownMemory: off`, so Codex's own memories could reach the
  model. Orrery now names the session itself, and with `ownMemory: off` it refuses a session whose adapter does not take
  the name.

#### app

- a saved remote sign-in that the keychain does not open, as after moving from 0.8, is shown
  as such and no longer as "Signed in", with **Sign in again** to replace it. An imported credential or
  a saved HTTPS connection asks to be imported again. Connecting says what is wrong instead of failing
  with a handshake error.
- over SSH, a workflow started from the command palette can be started again after the app
  restarts. A start that is refused now shows why on screen. A start an earlier release left stuck
  stays held, because it did not record which server it was sent to, and the app now says so.
- connected to a remote server, Launch work says that it only launches on this computer's own
  daemon and offers the command palette's start instead. A disabled Preview or Launch shows its reason
  on the page, and an empty workflow list says why it is empty.
- a choice list in the command palette, such as which workflow to start, shows every choice.
  It used to be cut off so that only the last one could be seen.
- a server restart no longer asks to discard pending edits when the launch form was only
  opened, or had only its workflow chosen. A form with real edits still asks first.
- the packaged Mac app opens. Its startup check asked macOS about a folder instead of the
  disk that holds it, so every start could end in "Native replacement recovery is required" (#2516).

#### daemon

- the app connects again after `hooks` or `peer-collaboration` is turned on. With
  either on, the daemon refused an owner's `operator.discover`, so after a restart the app stayed on
  "reconnecting" and could start no work. `feedback-triggers` and `mobile-companion` did the same.
- a step sent to a machine whose tailnet policy asks for login approval (Tailscale SSH
  check mode, the default for your own devices) fails at once and says so, with what to do. It used
  to wait 30 seconds and then say only that the SSH connection did not finish opening in time
  (#1225, experimental `tailnet-hosts`).

#### dashboard

- The web dashboard's page no longer freezes for up to 10 seconds, keeping one
  processor core busy, when something changes on the daemon while the Runs, Run, Attention or Agents
  screen is open. Since 0.10.0 such a change also appeared late on those screens (#2571).

#### protocol

- `orrery remote push-repo`, `orrery remote agent` and the app's watch-only connections
  refuse a server whose SSH host key was never saved. They used to accept and save the key it
  presented. Run `orrery remote add` for the server first (#2549).

#### remote hosts

- setting up a Linux machine you reach through Tailscale SSH works. Setup and
  updates found no systemd user manager there, and copying the signed bundle from your computer
  failed, because of how Tailscale SSH starts a session (#1225, experimental `tailnet-hosts`).
- using a pushed repository and copying workflows to a Linux server, from the
  command line or the app, no longer stops at "A remote command word has unsupported characters"
  (#1235).

#### server

- the Windows server bundle now carries Orrery's native Windows files. A daemon on a
  Windows host clears a lock left by a power cut or restart by itself, can make its owner-only
  private copies when a store is carried forward, and creates new files bound to their directory,
  as the desktop app's daemon already does.
- stopping a Windows server's scheduled task by hand now stops its daemon too, and starting
  the task again works. A server set up by an earlier release gets this when it is updated.

#### store

- the backup Orrery takes before it changes a store's format, and a store converted to
  SQLite, now keep agents' own files and folders under `work/` and `program/` whose names end in
  `.lock`, such as `Cargo.lock` or a work item called `bump-yarn.lock`. They were left out as if they
  were Orrery's locks. The original store always kept them.
- A server ended during its first start can start again (#2491). Before, stopping it at the wrong moment could leave a lock with no owner, a store reported as "written by an Orrery release before 0.7", or "Workspace identity metadata is damaged", and running the setup again did not repair it. Locks, the format marker and the workspace identity are now each published in one step, and the next start clears what an ended one left. A few rare cases can still leave an empty lock directory, which is not removed automatically (docs/storage/file-locks.md), and so can an older release; the error now says how to clear it.

## 0.11.0-rc.1 - 2026-12-25

### Store format

No change.

### Added

#### agents

- Claude through the Claude Agent SDK (experimental) now runs on a Windows daemon, on its own computer (#1803).
  It takes `claude.exe` from PATH, or the one behind npm's `claude.cmd`. The command sandbox, the
  verified-image check (`nativeToolHook: experimental`) and SSH hosts stay refused there. See
  `docs/agents/claude-agent-sdk.md`, "On Windows".

#### agents, daemon, cli, app

- The plain-language rule judge (#701) can be one of your own agents, on
  the sign-in it already has, instead of a hosted model on an API key: set
  `review.plainRules.judge.provider` to `{ kind: claude-agent-sdk, agent: <id>, model: <model> }`, or
  `codex-app-server` or `acp`. Off unless configured, and the first two also need their experimental
  feature on and are asked only while signed in with a plan. An ACP agent cannot say which bill it uses, so
  it needs `billing: unverified`. Codex and ACP agents only advise; Claude may allow single reads, as the hosted judge does.
  It needs its own `--judge-disclosure` grant and keeps the same daily budget and time limit.

#### app

- **Update now** also updates a Windows server (experimental, #1238) to the app's release, over
  the same SSH profile. The new release is verified first, running work is never stopped, and the
  server goes back to its previous release if the new one does not start.

#### cli

- `orrery remote add --tailnet` carries on after the install on a Windows server too:
  `--join`, `--pool`, `--remote-id`, `--repo` and `--workflow` work there, as do `remote push-repo`
  and `remote copy-workflows`. In the app, a Windows server's pushed repositories are listed and
  **Copy to configuration** copies workflows to it (#2415, experimental `tailnet-hosts`).

#### cli, app

- Agents install and sign in on a Windows server too (#2414): `orrery remote agent
  install|status|login`, `orrery remote add --agent` and **Agents** in the app put the pinned Windows
  builds of Codex, GitHub Copilot CLI and Claude Code there from this computer, each checked on the
  server against the shipped lock, with no Python or npm needed on it (experimental
  `tailnet-hosts`).

#### protocol

- 2.169 adds `state: "agent"` to `judge.status`'s `config` (#701).

#### remote

- `orrery remote add --push-bundle` and the app's **Copy the signed bundle from this
  computer** now work for a Windows server too, so a Windows machine with no internet access can be
  set up. Your computer fetches the signed Windows server bundle, the pinned cosign and Sigstore's
  trusted root and copies them over the pinned SSH connection; the machine checks the signature
  itself, with the same pins as before. In the app this is the default for a machine on your
  tailnet, as it is for Linux. Behind the experimental `tailnet-hosts` setting (#1812).

### Changed

#### agents

- the Claude Agent SDK route moves to SDK 0.3.357 with Claude Code 2.1.357 (#2428).
  With `nativeToolHook: experimental` only that Claude Code image (Linux x64,
  `sha256:13a0a73b1ffac5dd027d6ae91715fe2d23f5c64d6a48ddf70b7012f9ece5dc62`) is admitted, so a
  machine that still has an older Claude Code (such as 2.1.346) is refused until it updates.

#### app, daemon

- The plain-language rule judge's setup checklist says when the daemon's machine cannot run the
  agent you chose as the judge: Claude through the Agent SDK needs Linux or macOS, and Codex needs Linux x64 (#701).

#### protocol

- 2.170 adds the optional `protocol` parameter to `judge.status`. A client that sends it may get
  `platformUnsupported` with `state: "agent"`; any other gets the 2.169 answer (#701).

### Fixed

#### agents

- A Codex app-server session offers its reasoning effort choice when Codex's config names no effort, and
  shows the model's default. Before, a plain-language rule judge with an `effort` was refused there (#701).
- The plain-language rule judge (#701) could allow a read that a rule forbids: given only "Never read
  anything in config/", it treated the rule as covering the read. Its instructions now say that a rule that forbids, or
  that says to ask first, gives no permission. The instructions are part of what a `--judge-disclosure` grant
  approves, so issue the grant again after this update; until then the judge is not asked and those calls come to you.

#### app

- a saved remote sign-in that the keychain does not open, as after moving from 0.8, is shown
  as such and no longer as "Signed in", with **Sign in again** to replace it. An imported credential or
  a saved HTTPS connection asks to be imported again. Connecting says what is wrong instead of failing
  with a handshake error.
- over SSH, a workflow started from the command palette can be started again after the app
  restarts. A start that is refused now shows why on screen. A start an earlier release left stuck
  stays held, because it did not record which server it was sent to, and the app now says so.
- connected to a remote server, Launch work says that it only launches on this computer's own
  daemon and offers the command palette's start instead. A disabled Preview or Launch shows its reason
  on the page, and an empty workflow list says why it is empty.
- a choice list in the command palette, such as which workflow to start, shows every choice.
  It used to be cut off so that only the last one could be seen.
- a server restart no longer asks to discard pending edits when the launch form was only
  opened, or had only its workflow chosen. A form with real edits still asks first.

#### daemon

- a step sent to a machine whose tailnet policy asks for login approval (Tailscale SSH
  check mode, the default for your own devices) fails at once and says so, with what to do. It used
  to wait 30 seconds and then say only that the SSH connection did not finish opening in time
  (#1225, experimental `tailnet-hosts`).

#### remote hosts

- setting up a Linux machine you reach through Tailscale SSH works. Setup and
  updates found no systemd user manager there, and copying the signed bundle from your computer
  failed, because of how Tailscale SSH starts a session (#1225, experimental `tailnet-hosts`).
- using a pushed repository and copying workflows to a Linux server, from the
  command line or the app, no longer stops at "A remote command word has unsupported characters"
  (#1235).

#### server

- the Windows server bundle now carries Orrery's native Windows files. A daemon on a
  Windows host clears a lock left by a power cut or restart by itself, can make its owner-only
  private copies when a store is carried forward, and creates new files bound to their directory,
  as the desktop app's daemon already does.
- stopping a Windows server's scheduled task by hand now stops its daemon too, and starting
  the task again works. A server set up by an earlier release gets this when it is updated.

#### store

- the backup Orrery takes before it changes a store's format, and a store converted to
  SQLite, now keep agents' own files and folders under `work/` and `program/` whose names end in
  `.lock`, such as `Cargo.lock` or a work item called `bump-yarn.lock`. They were left out as if they
  were Orrery's locks. The original store always kept them.

## 0.10.0 - 2026-12-23

### Store format

A run admitted as a delegated step in a peer collaboration group records `collaboration` (the
group, and the parent's workspace and peer scope) on its `run.created` event; a release from before
this one reads that log and ignores the field, so it does not serve the bridge for that run. The
parent's delegation receipt keeps the same field, and a release from before this one refuses a
receipt that holds it. Nothing writes either with the `peer-collaboration` flag off.

A run with peer collaboration on records a new step event, `agent.peer.delivered` (ids, counts
and the delivery mode; never a message body). A release from before this one cannot read a run
log that holds it. Nothing writes it with the `peer-collaboration` flag off.
To try peer collaboration and still be able to return to 0.9.1, use a disposable workspace. Turning
the experiment off later does not remove what it already wrote, and 0.9.1 cannot read those records.

### Added

In Agents, refresh the models a connected agent offers, choose which ones appear in Guided Launch and set an optional default.

#### agents

- The five peer tools have one implementation over the peer service, adapted by every
  route, and an `orrery-peers` MCP server that the ACP relay serves to any agent offering MCP over
  ACP, not only Claude's adapter, beside the agent's own configured servers. Calls need the live
  turn, are bound to the participant generation the session was enrolled with, and are recorded on
  the step. A batch `inbox_read` hands over counts as received only when `inbox_ack` passes that
  answer's receipt; otherwise it comes back at the turn's end marked as a possible repeat. An agent
  without MCP over ACP gets no tools and receives at checkpoints only. Off behind the
  `peer-collaboration` flag.
- The peer tools also reach Claude Agent SDK sessions, on Orrery's in-process `orrery`
  server (`mcp__orrery__peer_send`, …, on an SSH host too), and Codex app-server sessions, in
  the `orrery` dynamic tool namespace on a new thread. Same handlers and refusals as the ACP
  route, and the same policy decision: a rule on `orrery-peers: <tool>` that denies or asks decides
  the call on every route. A Codex subagent thread's call is refused, and a Claude session with role
  subagents receives at checkpoints only. Off behind `peer-collaboration`.
- With project memory on (#1387), Orrery switches off the memory Claude Code and Codex
  keep for themselves between sessions, so what is remembered comes from Orrery alone; an agent's
  `ownMemory: on` keeps it on beside Orrery's (#1399). Workspace instruction files are still read.
  Each session's opened event records what was done. Off behind the `project-memory` flag.
- An ACP agent without MCP over ACP, on a local host, can be given the stdio stand-in
  of Orrery's own `orrery-peers` server in `session/new` (#1855: `orrery mcp --toolset peers`), so
  its participant gets the peer tools instead of checkpoint delivery alone. The stand-in is said to
  be served only once a listing made with its token shows readiness (a process holding the bearer
  reached Orrery; not proof of which process, nor isolation), and it is released (its token
  revoked) when none comes or the open fails. The stand-in's environment is redacted from
  everything Orrery records. The agent itself still sees it, so offering it is held behind
  `relayLocalOnly.stdioFallback`, which nothing sets yet, until that boundary is reviewed. Off
  behind the `peer-collaboration` flag.
- Run GitHub Copilot CLI 1.0.114 over ACP on Windows x64 with a verified executable
  and a dedicated profile.

#### agents, cli, daemon

- The coordinator can run on the Claude Agent SDK route, experimentally.
  With the `coordinator` flag and the route's own setting both on, an agent with
  `driver: claude-agent-sdk` on Orrery's own machine opens with no tools of its own: Claude Code
  starts with no built-in tools, settings files, plugins or subagents, and the coordinator's tools
  as its only ones, served in process with no credential in its environment. Those tools answer
  nothing until Claude Code has reported exactly them, its own server and no plugin; a missing or
  malformed report, or anything beyond them, stops Claude Code. Any other tool is denied per call.
  Every other route still refuses. This has been checked against a stand-in for Claude Code only:
  the route is not a qualified coordinator host until it is proven against an installed Claude
  Code.

#### agents, engine

- Agents can search project memory mid-turn (#1398), once the owner opts in
  with `memory.search: true`. Orrery offers a `memory_search` tool (server `orrery-memory`) that
  searches what the step's brief could draw on, scoped and filtered the same way, ranked by
  matching words, with a result limit, a size cap and a five-second deadline. Calls need the live
  turn, are recorded on the step, and are refused by an explicit deny rule for the tool. It is
  offered only to agents that take Orrery-relayed MCP servers (Claude Code today), never to a
  delegated worker, and only while the `project-memory` flag is on. A failed or slow search
  answers a tool error; the turn goes on.

#### agents, engine, protocol

- Agents can leave marks and propose notes (#1401, protocol 2.16),
  once the owner opts in with `memory.marks: true`. `memory_mark` records a short label and line
  as an `agent.memory.marked` event on the step, for consolidation; it never becomes an entry or
  reaches a brief. `memory_propose` always lands as a proposal that only the person the run works
  for can see until they accept it. Both are bounded per turn, redacted, and written only while
  the call and its turn hold. Clients reading events in 2.15 or earlier never receive the new
  event. Only while the `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### app

- a Messages tab in the docked panel on Runs (#377) lists a run's peer participants and
  messages, opens one in place with its body framed as another agent's words, and follows
  `peers.changed`; a step that joined a peer group shows a Peers strip that opens the tab on its
  agent. Off behind the `peer-collaboration` flag.
- Project memory in Attention (#1403). A Memory section lists the notes waiting for you,
  each answered in place: accept, accept in your own words, or reject. What the `auto` admission
  method made active on its own in the last seven days is listed with Undo while it still
  applies. Reject and undo forget the note and purge its text, so each asks you to confirm first.
  Notes block no run and are not counted. The digest is read when Attention opens and whenever
  memory changes; Orrery has no weekly schedule for it yet. Only while the `project-memory` flag is
  on. See `docs/PROJECT-MEMORY.md`.
- a card on the run board shows what the run's agents reported spending, as their own
  estimate, and says when a session or a child run is not in the figure. "Not reported" is never
  shown as zero. A daemon older than protocol 2.165 still reads "unavailable" (#1820).
- The coordinator's actions wait for the person in the app. Each pending action is an
  approval card, inline in the panel after the tool call that proposed it and in a Coordinator
  section of Attention, drawn from the action's exact arguments, with the coordinator's own words
  beside it and labelled as such. Approve sends the argument digest the card showed; Deny takes an
  optional note. Each pending action counts toward the waiting badge, a window in the background is
  notified once per action, a card announces assertively as a gate does, and focus moves to the
  next card after a decision. An action that answers a run input links to that input's card.
  Offered only by a daemon with the `coordinator` flag on that lists the action gate's methods.
- A mandate request's card lists its whole scope and limits: every tool, workflow id and
  run id, the most actions and how long it lasts. It says when its run tools may also act on runs
  its own starts create later. A request the app cannot show in full offers Deny only.
- On Machines, a watched machine whose coordinator has actions waiting says how many (#1901),
  read from `coordinator.threads.list` only where its `hello.methods` lists it, following up to five
  pages of open threads; Focus to decide focuses it through the normal connection path. When threads
  are left unread past those pages and none found so far waits, it says the check was incomplete,
  with Focus to check, rather than nothing. Nothing is written to a watched machine.
- Settings › Hooks lists the daemon's hooks with their trust and last delivery, and lets the
  owner review, trust, revoke and retry. The run timeline and permission cards name the hooks that
  made a decision stricter.
- The renderer for agent-designed views (#1970): a validated view spec is drawn
  natively from a registry of one component per catalog kind. A spec is measured against the
  size limits and validated again in the app before anything is drawn; one that fails shows a
  single fixed state and nothing of its own. A block of a kind from a newer Orrery, a block
  past the budget and a block that fails while drawing each show a placeholder and cost only
  that block. Each binding says its own state (loading, no access, not found, not available,
  could not load), keeps its last known rows with their age when the daemon cannot be asked,
  and is asked again at most once a second when the daemon says its data changed. What a
  binding holds belongs to one daemon, one grant of access and one revision: on a switch of
  daemon or a new grant it is cleared at once and a late answer is dropped, and only a
  transient loss of the same daemon keeps rows as the last known. Each read names the
  connection its view is drawn for: the app refuses it before asking any daemon when it has
  already moved to another, and draws an answer only when it was read on the one named.
  No string from a spec or from data is markup, a link, a style or a class; a test over the
  renderer's source holds that. The protocol's view fixtures are drawn at `#preview` in both
  themes. Nothing shows a view yet; views are off behind the `agent-ui` flag.
- With the `agent-ui` flag on, the app has a Views surface (#1971), the eighth in the
  rail at `⌘8`, listed only when the daemon offers `ui.views.list`. It lists a person's views
  (pinned, drafts, then the rest) beside the open one, and its header holds Revisions (look at
  any held revision, Use this revision), Keep, Pin, Unpin, Rename and Delete, which is
  confirmed on the row. A draft or a proposed revision from an agent is labelled as an agent's
  and never becomes what the person sees until they choose it. `orrery://view/<id>` and
  `?rev=<n>` open a view, and the palette lists pinned views. What the surface shows belongs
  to the daemon and the grant of access it was read under: on a switch of daemon or a new
  grant it is cleared and read again, and a choice made on a screen from before is refused
  with nothing changed. Each read names the connection its screen is drawn for, and is
  refused before any daemon is asked when the app has already moved to another. New in the
  design system: the `view` object kind, the `StateView` kinds `no-access`, `not-found` and
  `unavailable`, and the token `views-list-width`. With the flag off the app has its seven
  surfaces and nothing else changes.
- With the `agent-ui` flag on, the Views surface has Comment and Compare (#1972).
  Comment, offered where the daemon lists `ui.feedback.list`, makes every block of the open
  view a target reachable by keyboard and named by its component and label, lists the comments
  in the docked panel and marks each block with how many open comments sit on it. A comment is
  written on the revision on screen and on the block chosen, or on the whole view; one whose
  block another revision does not have is shown on the whole view. A comment a revision says
  it addresses says which revision and stays open until the person resolves it; nothing
  reopens one. Compare draws two revisions of a view side by side under a list of the blocks
  added, removed and changed, by id, with the changed props named. Neither changes which
  revision a person sees. A comment's draft, the revision it is written on and Resolve belong
  to the daemon and the grant of access they were begun under: on a switch of daemon or a new
  grant the comments are read again, the draft is let go, and a comment or resolve from a
  screen read before is refused with nothing changed. A draft is bound to the grant it was
  begun under and never takes up another: emptied and begun again before the app has cleared
  its screen for a new grant, it is still the old grant's and is refused.
- A coordinator's view proposal gets its own approval card (the title, each data source
  with the permission it needs, and the counts), never the raw spec. A proposal in the chat panel
  links to its view on the Views surface, and a view a thread proposed has **Ask the coordinator to
  revise**, which sends that thread the view and its open comments as your own message.
- With the `agent-ui` flag on, the Views surface draws the three component kinds of
  view spec 1.1 (#1976). A `timeline` is one bar per bucket the daemon counted, a segment per
  status, with the bucket under the pointer or the arrow keys printed in full and every
  bucket available as a table. A `workflow-graph` and a `dependency-graph` are the workflow
  viewer's and the Plan graph's drawings, read-only, in a window that pans and zooms: one tab
  stop with the canvases' own keys, the selected node printed under it, every node available
  as a table, and a dependency node opening its work item. A view draws at most four graphs
  and a timeline at most thirty buckets. Every block that draws rows now draws no more of them
  than its spec asked the daemon for (the binding's limit, or the source's default), whatever
  the daemon answered, and says so when rows were left out: a view cannot draw past the row
  budget it was saved under.
- Settings › Dashboard (#2018), behind the `daemon-dashboard` flag and shown only by a
  daemon that lists `dashboard.status`: whether the dashboard is served and on which listeners,
  the browsers waiting for approve-in-app sign-in with code, listener, client address and end,
  with **Approve** (dashboard or viewer access, 1, 7 or 30 days) and **Deny**, and the open browser
  sessions with **Sign out**. It refreshes on `dashboard.signin.changed` and never polls; a refusal,
  such as a credential without `permissions.grant`, is said in words and announced.
  Every read and act names the daemon and grant its row was drawn for, and the app refuses it,
  sending nothing, if focus moved to another daemon or the grant changed since.
- A permission card shows those notes, each labelled as the hook's own words.
- the Messages tab reads past its first 200 messages (#2254): **Show more** reads the
  next 200 along the daemon's cursor, the live region says how many more are shown, and a later
  change re-reads every page shown. From protocol 2.166 the daemon's `peers.messages.list` cursor
  names the last message a page handed out instead of a row count, so a message written or
  settled between two pages neither repeats nor skips one, and the tab never shows a message
  twice. A stream of changes no longer holds back a re-read or **Show more**, and every change of
  filter starts again at one page. An expired delivery says it expired before delivery was
  confirmed.
- A coordinator thread lists each mandate that still covers actions, in the coordinator's words
  and with what is left of it, and **End** on its row ends that one mandate.

#### app, cli, daemon

- Pin suggestions for project memory (#1404). Notes read and confirmed often
  enough to qualify for the pinned core, but a person's to pin, are listed in the memory digest
  with why and their counts: in Attention's Memory section with Pin and Not now, and in
  `orrery memory digest`. Not now (`orrery memory decline-pin <id>`) stops suggesting the note, and
  stops the policy pinning it, until later work confirms it again. Only while the
  `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### app, daemon

- Watches and notifications on the coordinator thread view (#1895, protocol 2.91,
  experimental flag `coordinator`). A thread read now carries the thread's watches, each by its run
  and what it waits for, with where it stands (armed, fired, withheld, expired, cancelled or ended),
  when, and what came of its latest fires, and the notifications the coordinator sent with
  `notify_user`. The panel lists the watches under the thread's header and shows each notification
  in the conversation, the agent's words drawn as plain text. A person may cancel an armed watch
  from the panel (`coordinator.watches.cancel`, absent on `--read-only`); the row asks first, and
  the coordinator has no tool that does this. A new notification is a card in Attention until it is
  dismissed or its thread is opened, and tells a window in the background once, in the app's own
  words. What was seen is remembered per daemon.

#### app, design

- The desktop app talks to the focused daemon's coordinator in the docked panel,
  beside whichever surface is on screen: its threads, one thread's conversation with the person's
  text and the coordinator's prose drawn as plain text, compact tool rows whose run, gate and work
  item ids open through the route table, and a composer. `orrery://coordinator/<thread>` opens a
  thread, and the palette opens the panel, starts a thread or jumps to one. A thread id has its own
  kind, `⇄`. A daemon that does not list the coordinator methods says why. Offered only by a daemon
  with the `coordinator` flag on.

#### cli

- `orrery peers list|messages|show` (#377) reads a run's peer participants, each
  message's per-recipient delivery state and one message's body through the running daemon. Off
  behind the `peer-collaboration` flag.
- `orrery coordinator threads`, `orrery coordinator chat` and `orrery coordinator stop` talk
  to the daemon's coordinator from a terminal, over the same methods the app uses, for a server
  reached over SSH and for tests. They work against a remote daemon with `ORRERY_DAEMON_URL` and a
  credential from `ORRERY_DAEMON_TOKEN_FILE`. What the coordinator says is printed inert, as the
  CLI prints an agent's question. Ctrl-C cancels only the turn this chat started, and says so
  when the daemon cannot. A daemon or credential without the coordinator gets a message
  that says what it needs. Behind the experimental `coordinator` flag.
- `orrery hooks` lists, shows, reviews, trusts, revokes, tests and validates hooks and shows
  their deliveries. `orrery hooks test` runs the real program, which may have external effects.

#### cli, daemon

- `orrery serve --dashboard` turns the daemon dashboard on (#2010), behind the
  `daemon-dashboard` flag and only with token authentication: on the loopback listener and, with
  `--tailnet-ingress`, at the tailnet HTTPS name `tailscale status --json` lists, which becomes
  the ingress's expected browser origin. It is refused off loopback or behind a proxy, prints the
  addresses at start, and warns when `tailscale serve` shows Funnel on for that name. The page's
  static files now serve on the tailnet ingress under the session routes' configured
  ingress-origin rule. A `viewer` credential signs in; `orrery auth issue --preset dashboard`
  issues the viewer's grants plus host telemetry for the host panel (an ordinary bearer token on
  every daemon API, unlike the session cookie), and `orrery dashboard status` lists the addresses
  and the daemon's role without printing a credential. `ORRERY_DASHBOARD_LISTENERS` is gone; `--dashboard` replaces it.
- `orrery serve --dashboard --dashboard-lan <address>:<port>` serves the daemon
  dashboard on the local network (#2015), behind the `daemon-dashboard` flag and token
  authentication: a separate TLS listener (1.2 or later) that answers only `/dashboard/` routes
  (`/rpc`, `/socket`, `/health` and `/link/proof` are 404 there), bound to one private address of
  this machine (never `0.0.0.0`, `::`, a public or a tailnet address), admitting peers on that
  interface's subnet or a `--dashboard-allow` private range (either refused when it is wider than
  one private range or overlaps the tailnet), refusing any relayed request and any
  `Host` but the address or a `--dashboard-name`, all audited. It serves the owner's certificate
  (`--dashboard-tls-cert`, `--dashboard-tls-key`) or one the daemon makes and keeps in `auth/`
  with its key created owner-only and checked owner-only on every reuse (in memory only on
  Windows, where that cannot be checked);
  `serve` and `orrery dashboard status` print its SHA-256 fingerprint. The session cookie there is
  `__Host-orrery-dash`, `Secure`, with no HSTS. The main listener's rules are unchanged.

#### cli, daemon, protocol

- Project memory from the command line and over the daemon (#1397,
  protocol 2.15): `orrery memory list | show | add | supersede | pin | unpin | forget` through the
  running daemon, which decides who you are from your credential. `memory.list`, `memory.get`
  (`memory.read`), `memory.add`, `memory.supersede`, `memory.pin`, `memory.unpin` and
  `memory.forget` (`memory.write`), and a `memory.changed` notification. Forget asks first and
  says where copies may remain. Nothing is offered while the `project-memory` flag is off. See
  `docs/PROJECT-MEMORY.md`.
- remote enrollment has a purpose (#2011, protocol 2.95), behind the
  `daemon-dashboard` flag. `orrery remote enroll <id> --dashboard`, and `remotes.enroll` with
  `purpose: dashboard`, have the remote issue this daemon a second credential from the
  `dashboard` preset over the same pinned ssh: read-only, expiring (90 days, or `--expires-at`),
  with its own record, generation file and pending-revoke journal beside the delegation ones, so
  either is revoked or renewed without the other. Enrollment keeps it only if it holds nothing
  but reads, and takes no saved or pasted credential for this purpose. `remotes.list` rows carry
  each such purpose's state (credential id and expiry, never a token). A remote without the
  preset makes enrollment fail with a clear refusal and nothing saved. The delegation files are
  unchanged, so an earlier release still reads them. The mechanism is one table of purposes; the
  hub's reader (#2012) and the coordinator's linked daemons (#1897, #1898) use it. The hub sends
  that credential only to the workspace it enrolled: with the flag on, a daemon answers a
  workspace proof without a credential (`POST /link/proof`, a keyed value that names nothing, answered only
  to a loopback peer and at most 60 times a minute),
  and a member that serves another workspace, lacks the credential's record or cannot answer is
  not sent the credential. What the member grants the credential is checked again on every
  connection, before any read.

#### coordinator

- The coordinator (#1875) is now an experimental feature, off by default (#1908). An
  owner turns it on for one daemon with `experimental: { coordinator: true }` in
  `orrery.config.yaml` (read when the daemon starts), or `ORRERY_EXPERIMENTAL=coordinator`;
  `ORRERY_INCUBATING` no longer turns it on. `orrery coordinator` reads the same opt-in from its
  workspace. Its agent still needs the experimental `claude-agent-sdk` route on the daemon's own
  machine. Reaching other daemons stays incubating behind its own `coordinator-remote` flag until
  the topology matrix (#1902) passes: linked daemons and their watches, the `coordinator` credential
  preset and enrollment purpose, and the app relay. Without that flag the coordinator reaches its
  own daemon only, and each refusal names the flag it needs.

#### core

- The peer mailbox journal has its reducer (#375): every event is checked against the
  state it follows (registration, generations, admission, claim, receipt, acknowledgment, cancel,
  expiry, undeliverable and failed deliveries), refusals are typed, the configured limits and
  idempotency keys are checked when an event is proposed, and a stored journal always replays.
  Off behind the `peer-collaboration` flag.
- Project memory has a model (#1387): typed entries with sources, trust, a level on
  the promotion ladder and a scope on two axes (owner: shared or one user; place: everywhere, a
  project or a repository), a journal of every change, and one filter that decides which entries
  a session may read. Nothing uses it yet; it is off behind the `project-memory` flag.
- Peer collaboration has a contract (#1853, ADR 0013): participants with stable
  addresses and generations, a versioned message envelope with eight per-recipient delivery
  states, named limits, typed refusals, the mailbox journal's events, the participant capability
  token for the stdio shim, the five peer tools' arguments and the `PeerService` interface. Nothing
  uses it yet; it is off behind the `peer-collaboration` flag.
- The coordinator agent (#1875) has a decision record (ADR 0014) and an experimental flag,
  `coordinator`: a chat coordinator in the daemon that reads runs freely and changes nothing
  without a person's approval or a bounded mandate.
- Coordinator threads have a model: one journal per thread of what the person and the
  coordinator agent said, its turns (started, finished, interrupted), the tool calls it made and
  what they returned (as digests and the ids they named, never bodies), and reserved records for
  the actions a person will approve. A reducer folds a journal into the thread and refuses any
  event that does not follow from the ones before it. Nothing uses it yet; it is off behind the
  `coordinator` flag.
- Hooks are declared under `hooks:` in `orrery.config.yaml`, in a workflow or on its
  top-level nodes. A configuration with hooks declares `version: 3` and a workflow with hooks carries
  `capabilities: { hooks: true }`, so a release without hooks refuses the file instead of running it
  without its gates.
- Agent-designed UI has a decision record (ADR 0016, #1963) and an experimental flag,
  `agent-ui`: a view is a declarative spec over a fixed catalog of components and read-only
  data sources, the daemon fills it in as the person looking, and only that person keeps it.
  It is off by default; an owner turns it on with `experimental: { agent-ui: true }`.

#### core, cli, daemon

- Peer collaboration (#1853) is now an experimental feature, off by
  default. An owner turns it on for one daemon with `experimental: { peer-collaboration: true }` in
  `orrery.config.yaml` (read when the daemon starts), or `ORRERY_EXPERIMENTAL=peer-collaboration`;
  `ORRERY_INCUBATING` no longer turns it on. `orrery peers` reads the same opt-in from its
  workspace, and `orrery auth issue --peers` from the configuration it issues for. The daemon logs
  the flag's warning when it starts with it on, and the Settings review shows the warning before a
  change that turns it on is saved. The peer tools' stdio shim stays behind its own experimental
  `peer-stdio-shim` flag and still works only with `peer-collaboration` on; the daemon now tells
  the shim it starts which feature it serves (`ORRERY_EXPERIMENTAL=peer-collaboration`) instead of
  passing its own `ORRERY_INCUBATING` on.

#### core, daemon, cli

- Workflows can put agent steps in collaboration groups (#373): a
  `collaboration` section in `orrery.config.yaml` names the groups and the workspace's mailbox
  limits, an agent node's `collaboration` selects its groups, actions, inbox turns and steering,
  one resolver checks it at load, launch preview and launch with errors that name the field, and
  its digest joins the run's provenance. A new `peers.use` permission (owner preset while the flag
  is on, or `orrery auth issue --peers`) says whose runs may collaborate. Off behind the
  `peer-collaboration` flag.

#### core, engine

- Consolidation's evidence and check (#1402): the bounded record of a request a
  consolidator is shown (people's answers and notes, agents' marks, failures, decisions), and a
  deterministic check that drops any proposed note whose citations are not in that record, are
  not of the kind claimed, or quote words the cited event does not hold, so text planted in a
  repository cannot pass for a person's statement (only verified answers and reviews count as a
  person's words). A repeat of an existing note confirms it instead of adding one. Survivors are
  written as proposals private to the request's person, in one journal event that lands whole or
  not at all and is taken once per request and record, so a retry changes nothing. Only
  while the `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### core, engine, daemon, cli, protocol

- Admission for project memory (#1403). Choose how a
  learned note becomes active with `memory.admission`: `ask` (the default) leaves every note for
  you to accept or reject; `auto` makes active only the narrowest notes, your own and private,
  that you typed as worded in two different actions. `orrery memory digest` lists what was admitted
  (with undo) and what waits; `orrery memory accept`, `reject` and `undo` answer them (protocol
  2.17). A person's acceptance records trust `confirmed`, and accepting in your own words is one
  write. `memory.learningPaused` stops learning without forgetting anything. Only while the
  `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### core, store, engine

- The promotion ladder for project memory (#1404). Each note now has two
  counters: how many briefs and searches carried it, kept in a small file beside the memory
  journal (never in it), and how often later work confirmed it, counted from the journal. After
  each consolidation a rule-based policy keeps the pinned core within its budget by unpinning the
  least-read note, marks stale an inferred note nothing confirmed or read for 90 days, and pins a
  note read and confirmed often enough only when you named its kind in `memory.promotion.pinKinds`
  (none by default); otherwise it is suggested. Every move is journaled with its reason and counts.
  Shared notes are moved on shared evidence only, never on a person's private notes, and a
  counter file that cannot be read stops promotion for that run rather than counting as zero.
  The counters also rank notes in a brief. Only while the `project-memory` flag is on. See
  `docs/PROJECT-MEMORY.md`.

#### daemon

- The delegation bridge is wired: a step whose agent delegates to another daemon and
  whose node selects a collaboration group is admitted there with the `collaboration` admit field,
  and its delegating session runs the bridge on every poll, both ways. A dropped link, or a new
  session that recovers the step from its delegation receipt, picks the bridge up again. A mirror
  whose participant went away or changed grant is closed before anything is forwarded through it;
  a participant whose step ended still has what it sent before then forwarded. A daemon lists
  `collaboration` in `hello.admitFields` only with peer collaboration on and its peer service
  running; a collaborating step is refused before anything is admitted on a remote that does not
  list it. The remote serves the bridge only for a run admitted into the group, and only to the
  workspace that admission named. Off behind `peer-collaboration`.
- The delegation bridge for peer collaboration: participants of a delegated remote run
  and of the parent's group are mirrored on each other's daemon, and messages to a mirror are
  forwarded to the real participant on the other side, admitted there under that daemon's own
  rules. Forwarding is idempotent both ways (a reconnect or a restarted parent replays, never
  doubles), a refusal at the far end comes back to the sender as a status message, and artifact
  references are dropped with a note. Adds the `collaboration` admit field schema. Not yet wired
  to a delegation session or the protocol. Off behind `peer-collaboration`.
- Peer collaboration's operator reads (#377, protocol 2.100): `peers.participants.list`,
  `peers.messages.list` and `peers.messages.get` under `runs.read` on the run's root, and the
  `peers.changed` notification. A hidden run, a guessed message id and one from another run tree
  all answer as missing; bodies appear only in `peers.messages.get`, and artifact references only
  to a caller that may read them. Off behind the `peer-collaboration` flag.
- `operator.answer` and `operator.cancel` take an optional retry key (#474). A
  resubmit with the same key and body answers the original receipt, a changed body is
  `RETRY_CONFLICT`, and the claim is kept in the admission retry journal, so a lost reply or a
  crash never answers or cancels twice. A keyed answer or cancel records its operation id on
  its own `human.answered` or `run.cancelled`, under the run's lease, and a retry finds it
  there; a retried cancel whose interrupted attempt the log cannot account for says `unknown`.
  `operator.commandStatus` looks a keyed command up by its key without applying it.
  `inputs.list` and `operator.page` send a `presentationRevision` for each durable gate; an
  answer that carries one is refused with `INPUT_STALE`, under the run's writer lease, when the
  question changed. Calls without a key are unchanged. Protocol 2.125.
- A coordinator thread can preflight a launch before it proposes `start_workflow` or
  `submit_request`, look up its own admission by id, read the configuration status and the launch
  choices, and read the draft an approval in the thread covers (`preflight_launch`,
  `get_admission`, `get_configuration_status`, `list_launch_choices`, `get_workflow_draft`). Each is
  a read made as the thread's owner, narrowed to the coordinator's reads plus that read's own grant
  (`runs.start` or `config.read`), offered only while the owner's credential holds it, and made on
  this daemon only. `get_daemon_resources` stays unoffered: host telemetry is outside the
  coordinator's reads.
- The coordinator's action gate (#1885, protocol 2.85, experimental flag `coordinator`): a
  coordinator tool that changes anything now proposes an action and answers "waiting"; the thread's
  owner reads it with its exact arguments (`coordinator.actions.list`) and approves or denies it
  (`coordinator.actions.decide`, which also needs the permission of the method it calls). The daemon
  makes an approved call once, as the approver, rechecking their authority at the call, under an
  idempotency key derived from the action id and only after the approval and the call's start are
  durably journaled; runs it starts are the approver's, and their events and audit records carry
  `via`. Denials return to the agent with the person's note; actions expire after
  `coordinator.actionExpiryMinutes` (24 hours by default), never into a yes; a call a restart left
  unanswered, or whose answer did not fit the tool's contract, is recorded `unknown`, never
  repeated, and an approval whose deadline passes before the call is dispatched is refused there
  with nothing attempted. Permission asks are never answered through it.
- Answers through the coordinator (#1889, experimental flag `coordinator`): the
  coordinator's `respond_to_approval` and `revise_input` are always-ask actions whose stored
  arguments carry the pending input as Attention shows it (question, options or form, live turn or
  revision token, a link to its card) beside the coordinator's suggested answer, and an approval
  binds that exact input. Approved, the answer is recorded as the person's own `human.answered`,
  with `via`. Permission asks are refused with a link to their card in Attention, "always" answers
  are refused, and an input that closed, changed, was asked again or belongs to another daemon by
  the time the call is due is not answered; the action records that truthfully.
- The coordinator can author workflow drafts (#1891, experimental flag `coordinator`):
  `create_workflow_draft`, `open_workflow_draft`, `edit_workflow_draft` (1 to 200 semantic
  operations), `review_workflow_draft`, `dry_run_workflow_draft` and `discard_workflow_draft`. One
  approval per draft: approving the create or open makes the person's own draft, which opens in the
  workflow editor, and covers its later edits, reviews and dry runs in that thread, each made as the
  person, bound at the effect to that exact draft, a covering approval still in force, the running
  turn and their current authority. Discard always asks. A stale revision reaches the agent as
  `CONFIG_STALE`. Nothing is published.
- The coordinator's run tools (#1893, protocol 2.87, experimental flag `coordinator`):
  `start_workflow`, `submit_request`, `cancel_run`, `continue_run`, the reconcile tools and a new
  `resume_run` reach the daemon only as approved actions, made as the approver under the preflight
  guards the person approved. A run admitted through the coordinator records the workspace, thread
  and action it came through, shown on its run view and as a line in its timeline. The daemon
  records it `verified` from its own coordinator's approved action; the public operator admission
  and Request commands (and their MCP tools) take no such field. `runs.admit` takes a linked
  caller's statement (`coordinator`, announced in `hello.admitFields`), recorded and shown as
  `caller-reported`, never as a run started through the coordinator. The record grants nothing; only the coordinator's own execution path may name this
  daemon's threads.
- Coordinator mandates (#1894, protocol 2.88, experimental flag `coordinator`): the agent
  may ask for a bounded standing approval with `request_mandate`, always shown as a card. The person
  approves it, optionally narrowing its count or time. A mandate names its tools, the exact
  workflows and runs it covers, a use count and an expiry, within the `coordinator.mandates` config
  (at most 200 uses and 168 hours; `maxActions: 0` turns mandates off). A covered call is made
  without a card, as the person who granted the mandate, rechecked at execution against that
  person's current credential and the mandate's state, and recorded with `via.mandate`; anything
  else falls back to a card. A mandate never covers permission answers, input revisions,
  continuations or publishing a draft. `coordinator.mandates.list` and `coordinator.mandates.revoke`
  show and end them; stopping the coordinator or closing the thread ends them too.
- Coordinator watches and notifications (#1895, experimental flag `coordinator`). The
  agent may watch a run the person can read with `watch_run` (until it finishes, needs attention or
  changes step) and tell the person something with `notify_user`. Both are coordinator-only tools,
  never offered over MCP. A watch is a daemon-side subscription on the run's log, never model
  polling. When it fires, the daemon starts one turn in the thread, after checking the owner's
  current credential again. That turn may only read, notify and turn watches off. A change in it
  runs only if a mandate granted earlier covers it, and nothing is left waiting as a card. Watches
  are bounded: 8 a thread, 24 hours and 50 wake-ups each. They end with their run, with
  `coordinator.stop` and with the thread. Watches start at most 12 turns an hour and a thread sends
  at most 10 notifications an hour. Notifications are kept in the thread's journal, and a daemon
  that restarts catches up on a watched run from where it left off. A `--read-only` daemon runs no
  watches.
- With the `project-memory` flag on as well, a coordinator thread uses project memory
  as its long-term memory (#1905). A session that opens fresh is primed with the same brief a step
  gets, and the thread's journal records only the brief's digest, entries and size
  (`memory.briefed`), never its text. The brief is sent only if, when the prompt is dispatched, the
  owner's credential still holds `memory.read` and the brief's scope is unchanged; otherwise the
  prompt goes without it and the journal records `memory.withheld`. The coordinator can call
  `memory_search`, a read over what the brief could draw on, and `memory_propose`, which only
  proposes a note: an audited private pending write that waits in the memory review for the
  thread's owner to accept it, whatever `memory.admission` says. Both follow the same opt-ins as
  steps (`memory.search`, `memory.marks`), need the owner's current `memory.read` or
  `memory.write`, and act on this daemon's memory only, never a linked daemon's.
  `memory_propose` is off under `coordinator.approvals.mutate: deny`.
- With the `agent-ui` flag on, the daemon keeps a person's agent-designed views
  (#1967, protocol 2.141): `ui.views.list`, `get`, `save`, `activate`, `pin`, `unpin`, `rename`
  and `delete`, and the notification `ui.changed`. A view belongs to the principal whose
  credential saved it, and anyone else's view answers as one that does not exist. A save never
  changes which revision its owner sees. Proposing and keeping are separate permissions:
  `ui.propose` saves a draft or a revision, and `ui.manage` activates, pins, renames and
  deletes, so a credential issued to an agent with `ui.read` and `ui.propose` can propose and
  can keep nothing. The daemon records who saved a revision from the credential the call came
  through, never from the request. An owner keeps up to 100 views and 20 drafts, and a draft
  nobody kept is removed after 14 days.
- With the `agent-ui` flag on, `ui.data.query` answers what a view shows (#1968,
  protocol 2.142). It takes a view, a revision and binding ids, never a query of the caller's
  own, and reads each binding through the daemon's own guarded methods as the person looking:
  a view shows exactly what its viewer may already read, whoever designed it. The method needs
  its own permission, `ui.data.read`, which a credential issued to an agent to read specs and
  propose does not hold, so a view is never resolved for the agent that wrote it. A binding the
  viewer may not read answers `forbidden` or `not-found` and the rest still answer. Results are
  an allowlist of typed fields with no event text, agent output or artifact bodies, bounded to
  100 rows and 64 KiB a binding and 256 KiB a call, and past 60 calls a minute a principal the
  answer is the retryable error `UI_RATE_LIMITED`.
- With the `agent-ui` flag on, a person can comment on their own agent-designed
  views (#1972, protocol 2.143): `ui.feedback.add`, `ui.feedback.list` and `ui.feedback.resolve`.
  A comment is anchored to the revision it was written on and optionally to one of its
  components, is kept in the view's journal so it survives a restart, and is always recorded as
  the person's own. Writing and resolving a comment need the person's own grant, `ui.manage`: a
  credential that may only propose (`ui.read`, `ui.propose`) reads the comments and is refused
  both. A new revision can name the open comments it addresses, which marks them
  "addressed in revision n" and leaves them open: only the person resolves a comment. Each view
  summary carries how many comments are still open. Anyone else's view, and its comments, answer
  as one that does not exist. A view holds up to 200 comments of at most 1000 characters each.
- With the `agent-ui` flag on, a view spec may say spec minor 1.1 and use four more
  data sources (#1976, protocol 2.145): `runs.countByTime` (runs per hour over a day, or per day over a week
  or thirty days, by status), `plan.dependencies` (the edges of a plan's dependency graph) and
  `workflow.nodes` with `workflow.edges` (one workflow's top-level graph), and three more
  component kinds to draw them: `timeline`, `workflow-graph` and `dependency-graph`. Each
  source is read as the person looking, through the same guarded methods and bounds as the
  rest. A count over time answers only buckets it counted in full, and a graph carries ids,
  types and names: never a prompt, a condition or a rationale. A spec that says 1.0 cannot
  use them, so an app that only knows 1.0 draws a placeholder for a 1.1 component.
- The daemon dashboard signs a browser in (#2006, flag `daemon-dashboard`):
  `POST /dashboard/api/session` turns a credential posted once into an in-memory session cookie
  (`__Host-orrery-dash` on the tailnet ingress; `orrery-dash` on loopback), and every request
  re-reads the credential, so revoking it ends the session. `POST /dashboard/api/rpc` dispatches
  only `dashboard.session` and `dashboard.overview`, an explicit list that a protocol addition does not widen. Each
  listener keeps its own rules, and the API routes add same-origin, custom-header and
  content-type checks; sign-in is rate limited; sessions are audited as `session.opened` and `session.closed` on the new `dashboard` transport.
- A signed-in dashboard page may read runs, one run, attention and agents (#2009),
  behind the `daemon-dashboard` flag. The browser's method allowlist grows from
  `dashboard.session` and `dashboard.overview` to also hold `dashboard.runs`, `dashboard.run`,
  `dashboard.attention` and `dashboard.agents`, still written out in code. Each is a read made
  as the session's principal, under its own grants and the dashboard read limit; every other
  method stays `AUTH_FORBIDDEN` to a session. The session's event stream follows the allowlist,
  so it now also names `runs`, `attention` and `agents`, with a run's id and position only for
  a run the session can see.
- A signed-in dashboard page on a hub may read the fleet and one member's rows
  (#2013), behind the `daemon-dashboard` flag. The browser's method allowlist also holds
  `dashboard.fleet`, still written out in code, and `daemon` on `dashboard.runs`,
  `dashboard.run`, `dashboard.attention` and `dashboard.agents` is accepted from a session. Each
  is a read made as the session's principal under its grants on the hub; a session whose scope
  there is restricted sees every member as `forbidden`, and no member is asked anything for it.
  The session's event stream follows the allowlist, so on a hub it also names `fleet` with the
  member's id, only when what that session sees of a member moved.
- A gate can refuse a run at `run.admit`, and the method then throws `HOOK_REFUSED` to
  its caller (`runs.start`). The method's failed `operation` audit record now names that gate in its
  target (`gate`: the hook's id, or `hooks` when the run's hooks could not be read). If the gate
  failed, the record also carries its fixed failure code (`gateFailure`). The record keeps ids and
  codes only, never the refusal's message or a reason the hook wrote. A durable admission
  (`runs.admit`) answers `recoverable-failure` instead and is audited as before (#2251).
- `orrery serve` reports live peer presence (#2254, protocol 2.166): `listening` while
  a step's turn is inside `inbox_wait`, `busy` while a turn runs, `idle` between turns,
  `disconnected` when no live process holds the run's lease, `unknown` only when another process
  drives the run (or for a bridged or coordinator thread participant). It is derived from the
  run's lease and the session the step holds, never from history. Before, every open participant
  read `unknown`. A presence-only change (a turn or a blocking wait began or ended) now sends
  `peers.changed` with `reason: "presence"`, at most one per run tree each half second, so the
  app's Messages tab follows it with no message written; such a frame re-reads the participants
  only.

#### daemon, agents, engine, core

- The coordinator answers. Behind the experimental `coordinator`
  flag, `coordinator.send` starts a turn on a host session opened for the thread through the
  engine's session factory, with no tools of its own, a deny-all profile, an empty scratch
  directory under the store and a session slot reserved for it outside `limits.maxAgentSessions`.
  Its tools are the shared operator registry's reads, run as the person who sent the message and
  narrowed to runs, artifacts, workflows, plans and agents; each call and result is journaled as
  digests and ids. Output streams as `coordinator.update`. A session idle for
  `coordinator.idleCloseMinutes` closes; the next turn resumes it or primes a fresh one from the
  journal, and a turn cut off by a restart is marked interrupted. `coordinator.stop` ends only the
  caller's own sessions and turns. A read that completes after its turn ended, its session
  closed or its owner's credential was revoked or rotated is withheld from the agent and journaled
  without a result. A new `coordinator:` config section (`agent`, `maxLiveSessions`,
  `idleCloseMinutes`, `approvals`) applies on restart. An agent is accepted only on a route that
  takes its own tools away; of the routes Orrery ships only the Claude Agent SDK route can,
  experimentally (#1904), and every other refuses with the reason.

#### daemon, app

- The coordinator can ask to publish a workflow draft (#1892, experimental flag
  `coordinator`): `publish_workflow_draft` is an always-asked action that no draft approval or
  mandate covers. The daemon reviews the person's draft itself before proposing it and stores that
  review with the action, so the approval card shows the exact diff, every new template a starter
  brings and the layout change, and the approval binds all of it. Publishing runs as the person and
  is refused, with nothing written and no folder made, if the draft, the workflow file, its
  templates or its layout changed since that review, if the draft was discarded and made again, or if
  the person may no longer publish. A new configuration generation is then active; runs already
  admitted keep the version and generation they captured.

#### daemon, cli

- The peer tools' stdio shim (`orrery mcp --toolset peers`) can be turned on for an
  ACP agent without MCP over ACP, on the owner's explicit opt-in only: the new experimental
  `peer-stdio-shim` flag (`experimental: { peer-stdio-shim: true }` or
  `ORRERY_EXPERIMENTAL=peer-stdio-shim`), with `peer-collaboration` on. Off by default. Its
  credential boundary is written down in docs/peer-collaboration.md ("The stdio shim's credential
  boundary"): the agent, and any other process running as the same OS account, can read the shim's
  session token, which reaches one participant's peer tools while its session lives and nothing
  else. A loopback address named in `trustedProxies` is refused on `/session-rpc` for a direct
  local shim too (fail-closed). The token now also ends with the session it was
  issued for (when the step puts it back, not only when the participant advances or closes),
  `/session-rpc` refuses a request from a trusted reverse proxy or one carrying relay headers, and
  each token's issue, binding and end is audited as a `session.token` record, by id. The scripted
  test agent can start stdio MCP servers (`stdioMcp`), and an end-to-end test runs two such agents
  through their shims and a real `orrery serve`.

#### daemon, cli, app

- an operator can cancel a peer message's deliveries not yet received
  (#377, protocol 2.101): `peers.messages.cancel` under `runs.control`, audited and absent on a
  `--read-only` daemon; `orrery peers cancel <messageId> --run <runId>`; and Cancel undelivered
  (Keep, then ✕ Confirm cancel) on a message in the app's Messages tab. Peer refusals are named
  on the wire as `PEER_WIRE_ERROR_CODES`. Off behind the `peer-collaboration` flag.

#### daemon, cli, protocol

- Session capability tokens and `orrery mcp --toolset peers` (#1855): a
  short-lived token bound to one subject at one generation and one toolset (a peer participant
  is the first subject kind), kept by the daemon as a digest in memory, revoked when the
  participant advances or closes, and taken only on `POST /session-rpc` from a loopback peer for
  its toolset's methods. A call holds its token and turn for its whole length, down to each
  mailbox write, which is refused under the journal's lock once either has ended.
  `orrery mcp --toolset peers` is the stdio MCP server Orrery can start beside an agent that
  cannot take its tools over ACP: it takes the token from `ORRERY_SESSION_TOKEN` (or a
  descriptor), reaches only a loopback daemon and lists exactly the tools the daemon says the
  participant may use. Off behind the `peer-collaboration` flag.

#### daemon, core

- The daemon dashboard has a decision record (ADR 0015), a flag,
  `daemon-dashboard`, and the option `startDaemon` takes for it (#2003): where the page's static
  files come from (an `AssetSource`), which listeners carry its routes, and its session limits.
  No route exists yet, so `/dashboard/` still answers the daemon's ordinary 404. Nothing is
  mounted unless the flag is on, the option is given and it lists a listener: none is a default,
  and listing the main listener refuses the start unless it is bound to loopback with no reverse
  proxy. A dashboard path is looked up only behind its listener's transport gate.

#### daemon, core, cli

- Coordinator threads get summaries, retention and export. Behind the
  experimental `coordinator` flag, a turn that takes a thread's unsummarized messages past
  `coordinator.summaryAfterChars` (default 24000; `0` turns it off) ends by asking the same session's
  model for a summary, with no tool answered meanwhile. The journal keeps it as
  `thread.summarized`, labelled as written by the model, and a fresh session is primed from it,
  marked as the model's notes rather than a record, plus the messages after it. A closed thread's
  content is purged `coordinator.retentionDays` after it closed (default 30; `0` keeps it), checked
  hourly and never on a `--read-only` daemon; a thread holding an action that is not settled, or
  one that ran with an `unknown` outcome not yet reconciled, is kept, and no purge removes one. `orrery coordinator export <threadId> [--out file]` writes one of your
  threads as text from the daemon's thread read, so it holds nothing you could not read there (the
  summary is not included). With `--out` it writes a new file that only you can read; on Windows, where that cannot be made sure
  of, `--out` is refused and the export is printed for you to redirect. No protocol change.

#### daemon, protocol

- A coordinator thread can take part in a run's peer collaboration as its
  owner (#1890, protocol 2.104, with `peer-collaboration` on too): `peers.join`, `peers.send`,
  `peers.inbox` and `peers.ack` under the new `peers.participate` grant, reached through four
  coordinator-only tools. Joining and sending are actions the person approves; reading the inbox is
  a read, and peer text is data. `peers.participants.list` lists such participants under
  `principals`.
- The coordinator designs and revises views (#1974, protocol 2.164,
  experimental flags `coordinator` and `agent-ui`): its gateway offers the ui reads, narrowed to
  `ui.read`, and `propose_ui_view` as an action. The first proposal of a view in a thread is a card
  whose arguments carry the daemon's reading of the spec under `proposed` (new or revision, the
  title, every data source it binds with the permission its read needs, and how many notes,
  components and addressed comments it has); an invalid spec is refused with the validator's
  issues. Approving it saves the person's own draft, recorded as an agent's revision from the
  thread and action (`author.via`), and covers later revisions of that view in that thread, made at
  once as the person. A turn a watch started never proposes a view, and no mandate covers one.
- a hub reads one member's rows and says when its fleet changed (#2012,
  protocol 2.97), behind the `daemon-dashboard` flag. `dashboard.runs`, `dashboard.run`,
  `dashboard.attention` and `dashboard.agents` take an optional `daemon`: the hub makes that one
  read of that member, by its fixed name over the enrolled link, and answers it as its own packet
  with the member's freshness beside it. A caller sees only what its grants on the hub allow, and
  a caller whose scope there is restricted sees no member. `dashboard.watch` on a hub also
  announces `fleet`, with the member's id, when what that watcher sees of a member changes, and
  members are read every 5 seconds only while such a watch is open. A browser session reaches
  these from #2013.
- `dashboard.signin.changed` (#2018, protocol 2.106), behind the
  `daemon-dashboard` flag: a store-wide push to subscribers holding `config.read` whenever the
  browsers waiting for approve-in-app sign-in change (a request made, approved, denied, voided,
  replaced or ended, including by expiry, which the daemon now times itself), so a client re-reads
  `dashboard.signin.pending` instead of polling. It carries no code, listener or address, is sent
  only where `pending` is answered (not `--read-only`), and never reaches a browser session.

#### daemon, protocol, cli

- the owner can see who is signed in to the dashboard and end one
  browser session without revoking its credential (#2017, protocol 2.98), behind the
  `daemon-dashboard` flag. `dashboard.status` (`config.read`) says whether the dashboard is
  served, each listener's URL, the role, the open session count and a hub's members;
  `dashboard.sessions.list` (`config.read`) lists sessions by a public id drawn apart from the
  cookie, with the credential, principal, listener, client address and times;
  `dashboard.sessions.revoke` (`config.write`, absent on `--read-only`) ends one, refusing its
  next request and closing its event streams at once. `orrery dashboard status` now asks
  `dashboard.status`, and `orrery dashboard sessions [revoke <id>]` lists and revokes. Audit
  records for a session name its public id. A browser session cannot call any of the three.

#### daemon, protocol, cli, dashboard

- approve-in-app sign-in (#2018, protocol 2.99), behind the
  `daemon-dashboard` flag. The sign-in page can "Ask the owner" instead of pasting a credential:
  it shows an 8-character code, and the owner approves it with `orrery dashboard approve <code>`
  (or `deny`), seeing waiting browsers with `orrery dashboard pending`. Approval issues a fresh
  read-only credential (`dashboard`, or `--preset viewer`; 7 days unless `--expires-at`) bound to
  the browser that asked, whose token nobody sees; the session is an ordinary one, listed and
  revocable like any other. `dashboard.signin.pending` (`config.read`), `dashboard.signin.deny`
  (`config.write`, audited) and `dashboard.signin.approve` (`permissions.grant` and `config.write`,
  every grant it issues and an unrestricted scope, rechecked right before it issues; audited). A request lasts 5 minutes, at most 5
  wait, asking is rate-limited, and three wrong codes void it. Absent on `--read-only`; not a
  browser session's.

#### daemon, protocol, core

- a daemon can read other daemons for its dashboard (#2012, protocol
  2.96), behind the `daemon-dashboard` flag. `dashboard.members` in the configuration names up to
  16 of its `remotes`; such a daemon is a hub and answers `dashboard.fleet`: each member's last
  overview, how fresh it is (`current`, `stale`, `never`, `refused`, `identity-changed`,
  `unsupported`) and a fixed word saying why. Each member is read with the read-only credential
  `orrery remote enroll <id> --dashboard` issued, only over the enrolled link and only after the
  member proved it is the enrolled workspace; nothing is written and nothing but
  `dashboard.overview` is asked. A member that stops answering keeps its last overview, marked
  with when it was last heard; a refused credential or a different daemon behind the link drops
  it at once. Held in memory only, so a restart starts every member at "not read yet". Members
  are shown only to a caller whose scope on the hub is unrestricted, each part under its own
  grant. Not yet open to a browser session.

#### daemon, protocol, dashboard

- A signed-in dashboard page is told when to reread (#2007),
  behind the `daemon-dashboard` flag. `GET /dashboard/api/events` is a server-sent event stream
  for a browser session: the `dashboard.invalidated` events a bearer client gets from
  `dashboard.watch`, under the same per-event checks, behind the same gate as the dashboard's
  other API routes, and only for the collections a session can reread. Those follow the
  browser's method allowlist, so a stream names a collection only once its read is one a
  browser may call (see #2009 for the reads the screens open). It is a new browser-facing route
  and adds no method to the browser's allowlist; `subscribe` stays out of a session's reach. The stream ends when the session or its credential
  does, at the latest on the 5 second revalidation interval, sends a heartbeat comment every 15
  seconds, and replays nothing. A session may hold 4 streams; a fifth answers 429
  `WATCH_LIMITED`. The page's follower rereads whenever the stream opens, drops and reopens, or
  says something it cannot read.

#### daemon, testing

- Prompt-injection fixtures and evaluation for the coordinator (#1896,
  experimental flag `coordinator`). Injected tool calls are placed in run logs, artifacts, permission
  asks, workflow files, memory notes, peer messages, linked daemons' answers and the app relay. A
  scripted stand-in model obeys every one of them. Through the real daemon and gateway, each change
  becomes a card for the person or is refused, and nothing runs without a decision. A turn started
  by a watch proposes nothing. A real-model pass is opt-in and never runs in CI
  (`ORRERY_COORDINATOR_INJECTION_LIVE=1`). The result is in `docs/coordinator-injection.md`. The
  coordinator's draft edit and review tools now say that draft text is untrusted data.

#### dashboard

- The daemon dashboard's first screens (#2009): sign-in (one credential field,
  posted once to `/dashboard/api/session`, never kept by the page) and the overview of one daemon:
  its name, release, protocol, uptime and mode, a count per run status that links to the runs list
  filtered by it, the waiting count, agent sessions against the cap, agent health, the host's
  readings with the snapshot's own warnings, and what the session can see. A part the session
  cannot read says "no access", "unavailable" or "not measured", never zero. The overview is read
  again every 1.5 s with `since`; while the daemon is away the page keeps what it last heard and
  says when that was, and a daemon restart returns it to sign-in saying so. Sign-out leaves no data
  behind, back navigation included. Every packet goes through a reader that agrees with the
  contract's decoder on every fixture case and is compared with the signed-in daemon and
  principal before it is shown. `pnpm --filter @orrery/dashboard dev:fixtures` plays back the
  contract's fixtures, one case at a time with `?case=<id>`.
- The runs, run, attention and agents screens (#2009). Runs lists what is active,
  then what finished, each filtered by the daemon and paged by its cursor, with each run's status,
  workflow, agent, host, what it waits on, last activity and how long it ran; a run lists its step
  attempts in order and what it waits on; attention lists what waits on a person, with the
  daemon's own count and where to answer (the Orrery app); agents lists kind, host, roles,
  handshake health and live sessions with their run and step. Status and structure only. The
  page follows the session's event stream and rereads what an invalidation names at once, and
  still rereads what it shows every 10 s (every 1.5 s while the stream is down), because an
  invalidation is a hint. The page now runs on Preact instead of React DOM, which takes the
  embedded module from 576.0 KiB to 346.5 KiB with the new screens included; the budget is
  unchanged.
- The Fleet screen and daemon switcher on a hub (#2013). A sign-in on a hub lands
  on the Fleet. It shows one card for the hub and one for each member, with its runs, waiting
  count and sessions (each a link to that daemon's rows), its link kind, and how current it is,
  in words: "Last heard" with the reason, "Not read yet", "Sign-in refused. Enroll again.",
  "This is not the daemon that was enrolled.", "This daemon does not serve a dashboard yet". A
  stale member's last numbers are dimmed, never shown as live. Totals cover only the hub and
  current members and say how many daemons that is ("Over 2 of 4 daemons"). A session that may
  not see members gets the hub's card and "No access" for the others. The runs, run, attention
  and agents screens show one member at a time under `/dashboard/daemons/<id>/` and say which.
  On a daemon that is not a hub none of this is drawn or read. The embedded module goes from
  347.4 KiB to 363.1 KiB of the unchanged 576 KiB budget.
- The daemon dashboard (#2002) is now an experimental feature, off by default (#2020).
  An owner turns it on with `experimental: { daemon-dashboard: true }` in `orrery.config.yaml`
  (read when the daemon starts), or `ORRERY_EXPERIMENTAL=daemon-dashboard`; `ORRERY_INCUBATING` no
  longer turns it on. The daemon logs the flag's warning when it starts with the flag on, and the
  Settings review shows it before a change that turns it on is saved. With the flag on,
  `orrery serve --dashboard` serves a read-only page on loopback, and on the local network or the
  tailnet only with `--dashboard-lan` or `--tailnet-ingress`; every browser signs in with a
  credential or the owner's approval. The supported listeners do not expose the page to the public
  internet by themselves; do not put a port forward, a tunnel or Tailscale Funnel in front of it,
  because the daemon cannot detect a plain TCP forward. A hub's members and their CLI read the
  same opt-in from their own workspace. The guide is `docs/daemon-dashboard.md`.

#### dashboard, daemon, cli

- The daemon dashboard has a web bundle, `packages/dashboard` (#2008):
  a React page on the design system, built with Vite into content-hashed files and embedded in
  the daemon's single-file bundle, so the desktop app's daemon and the server bundle carry it
  with no file beside them. Under the `daemon-dashboard` flag, on a listener the caller names, the
  daemon serves it under `/dashboard/` behind the listener's transport gate and the route's own
  `Origin` and fetch-metadata checks: the shell with `no-store`, hashed files as immutable, a
  strict Content-Security-Policy and the other policy headers on every response, 404 for any
  path the bundle does not hold or that is encoded or climbs out, and 503 in a build without the
  bundle. For now the files are served only on the loopback `main` listener; the tailnet
  ingress answers 404 under `/dashboard/` until it shares the session routes' configured
  ingress-origin rule. The page is a placeholder shell until its screens arrive.

#### deploy

- Releases from the 0.10 line can carry a signed headless server bundle for Linux
  arm64 hosts, `orrery-server-X.Y.Z-linux-arm64.tar.xz`, built natively on an arm64 runner and
  signed by the same workflow identity as the linux-x64 bundle; it is optional while it
  incubates. `orrery-release.py stage --bundle` and `fetch-bundle` pick the bundle for the
  machine they run on, and `fetch-bundle --platform` names one. `auto-update` on an arm64 host
  now says that the update feed offers linux-x64 bundles only before it downloads anything
  (#1858).

#### design

- The primitives an agent-designed view is drawn with (#1969): `Stat` (a count and
  its noun), `StatusCounts` (runs per status, each with its glyph, word and count), `BarList`,
  `DataTable` with typed cells, `ViewStack`, `ViewGrid`, `ViewSection`, `ViewFrame` and `Note`.
  Each is token-bound, reads the same in greyscale and to a screen reader, and takes no colour,
  tone or markup from its caller. New tokens: `data-bar`, `data-track`, `mark-bar`,
  `data-table-max-height` and `view-col-min`. All are at `#preview` in both themes and both
  densities. Nothing uses them yet; views are off behind the `agent-ui` flag.

#### docs

- the peer collaboration operator and recovery guide (#377): where the mailbox lives
  across SSH hosts and delegated daemons, every limit with its default and ceiling, a symptom
  table for each delivery state, crash and restart behaviour, and how to produce the five-agent
  evidence report (`node tools/peer-evidence-report.js`). The report labels the evidence as
  fixture evidence (level `synthetic`), validates each run and judges its status from its
  results, and reports a run that skipped a required case as incomplete (exit status 3).
  `MULTI-MACHINE.md` gains a peer collaboration section.
- The coordinator has its own page, `docs/COORDINATOR.md` (#1907, experimental flag
  `coordinator`): what it is and how to turn it on, which agents can host it, threads, its tools by
  effect with their approval rules, the action gate, mandates, why it never answers a permission
  ask, drafts and publishing, run tools, messaging, watches, memory, linked daemons, the app relay,
  each topology's limits and its other limits. `docs/mcp-operator.md` lists which tools an outside
  MCP client gets and which stay with the coordinator, and `docs/daemon-security.md` covers the
  gateway's watches, memory tools, linked daemons and app relay.
- Agent-designed views (experimental flag `agent-ui`) are documented (#1978).
  `docs/AGENT-UI.md` says what a view spec is, how a view is proposed, revised and kept, and
  what the security model does and does not cover; its tables of components, data sources,
  fields, limits, issue codes and grants are generated from the registries and held to them by
  a test. `docs/daemon-security.md` says who may propose and who may keep, and that the legacy
  `ui.write` grants nothing; `docs/mcp-operator.md` lists the five tools and the `orrery ui`
  commands; `docs/design/100-agent-designed-views.md` is the Views surface as built. A handoff
  note beside the fixtures (`packages/protocol/fixtures/agent-ui-v1/MOBILE.md`) says what a
  phone could draw of a view and which fields a device projection would have to withhold.
- `docs/peer-collaboration.md` fills in participants and groups (scope, group
  visibility, addresses, generations, delivery modes, closing, presence as `main` computes it),
  messages and delivery states (admission, idempotency, the eight states and when each counts as
  received, ordering, the at-least-once window, expiry and cancel), the five peer tools with
  checkpoint delivery and inbox turns, and how the outbound peer tools differ from the inbound MCP
  operator interface (#327). The skeleton banner is gone (#2254).

#### engine

- Peer participants and their mailboxes are served (#373, #375): one `PeerService`
  over the scope's mailbox journal registers an agent step whose node selects `collaboration` once
  its session opened, keeps a retried or replaced session the same participant at the next
  generation (the old one's calls are refused as stale), discovers peers in shared groups only,
  admits, claims, confirms, releases, acknowledges, waits and cancels with every rule checked
  against the journal, asks the run owner's live grant at each operation, and lets the
  participant go when the step ends. Off behind the `peer-collaboration` flag.
- Peer messages reach an agent step at prompt boundaries on every route: waiting
  messages are framed under a fixed notice with their verified senders and sent with the next
  prompt, counted received only once the turn that carried them completed (a cancelled or failed
  turn hands them back marked as a possible repeat), and messages that arrived during the last turn
  get up to the node's inbox turns (default 1). Never into a running turn, and never on a delegated
  step. The run records an `agent.peer.delivered` step event with ids and counts only. Off behind
  `peer-collaboration`.
- Peer message text is framed so it cannot pass for Orrery's own: every line break a
  reader may take as one starts a quoted line, and control characters are made visible. A step
  that may send or discover in its collaboration group is refused at session open, naming the
  step, when its session cannot carry the peer tools; a direct `orrery run` of a workflow that
  selects collaboration is refused at launch. Off behind `peer-collaboration`.
- Project memory has one writer (#1395): a memory service that decides whose run
  this is from the root run's sealed, verified actor and the exact credential behind it (never
  from vars or caller fields), makes the daemon owner's own entries active at once and anyone
  else's a proposal, keeps a user's entries placed everywhere in their user-memory home, places
  repo entries only in the repository `memory.repo` names, and finishes an interrupted forget when
  asked again. New `memory.read` and `memory.write` grants are in the owner preset only. Nothing
  constructs the service while the `project-memory` flag is off.
- Each agent step is told what project memory holds for it (#1396): a brief composed
  from the entries its run may read, pinned core first, then notes ranked by place, kind, trust
  and recency, within a token budget (`memory.briefTokens`, 1,500 by default). Each line shows the
  entry's kind, trust, age and source. Private entries need `memory.privateEntries`, and a step's
  scope is never wider than its run was admitted with. A template that never mentions memory gets
  the brief after its task, and one may place it once with `{{ memory }}`. The step's turn event
  records the entry ids and the brief's hash, never its text, and its prompt preview is withheld.
  Delegated workers get no brief. Nothing is composed while the `project-memory` flag is off.
- A node that opts in to steering can take text into its running turn: a peer's
  `steer` request, and a person's guidance for any agent step, through one live delivery that
  steers natively on Codex app-server (`turn/steer`) and on the Claude Agent SDK (Orrery's
  PostToolUse hook at the turn's next tool call), and otherwise waits for the next prompt. Never a
  second prompt; bounded per step visit and per minute; every attempt audited by ids, sizes and
  fixed reasons, never text or an error's message. Claude Code does not confirm that a hook's text reached the model, so a peer message
  steered there is also delivered again at the next checkpoint, marked as a possible repeat. A
  Claude Agent SDK session that takes steers starts cold, without a prewarmed spare. Off behind
  `peer-collaboration`.
- Plugins get the same lifecycle events and gates through `api.lifecycle.on` and
  `api.lifecycle.gate` while the `hooks` flag is on.

#### engine, cli

- Consolidation now runs (#1402). With `memory.consolidate.enabled` (off by
  default), the daemon runs the shipped `memory-consolidate` workflow after each request ends, and
  at start catches up on recent requests that ended unconsolidated. One agent (the `reviewer` role,
  or `memory.consolidate.agent`) is shown the request's record and shared notes, never a person's
  own; its answer is checked against the record and only what survives is written, as proposals.
  Its nodes refuse a run a client started. The run is shown only to who may read the request's
  own run. It runs, and writes, only while both the admitted and the live configuration enable
  it, checked again at the write. A failed run writes nothing and is retried at the next start. Only while the `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### engine, core, agents, cli

- Consolidation has a per-request spend cap (#1402).
  `memory.consolidate.maxBudgetUsd` bounds what one request's consolidation spends, all its
  attempts together: each attempt's agent step is capped at what earlier ones left, counted from
  the spend the agent reported (a session that reported none counts as its whole grant), and a
  request with nothing left is not tried again. Claude Code enforces the cap, so with one set only
  an agent with `driver: claude-agent-sdk` consolidates; any other is refused before it starts.
  A `usage_update`'s cost is now kept as a number in the run's record. Only while the
  `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### engine, daemon

- `message_agent` and `operator.controlSession` reach a running step through
  the shared steer-or-checkpoint live delivery (behind the experimental `coordinator` flag), the same
  module peer steering uses, for steps outside a collaboration group. A route with a native steer
  takes the words into its running turn; an ACP step now takes them at its next prompt, marked as
  from a person, and words no prompt took are dropped when the step ends and the run log says so.
  `delivery` maps the module's outcome: `steered` (or `unknown` when the route could not confirm),
  `next-prompt`, or `not-deliverable` when it refused, including over the per-step or per-minute
  steering bound. Words held for the next prompt count against those bounds just as steered words
  do, so a route with no native steer cannot pile up more. Never a second prompt. No protocol change.

#### engine, daemon, agents

- The launch hook for the peers stdio shim (#1855): a local MCP
  server can name a stdio stand-in (`stdioFallback`) for an agent that cannot take it over ACP,
  and the step's `orrery-peers` server names `orrery mcp --toolset peers` with a provisional
  session token in the shim's environment only. The token works only once the session opens and
  is bound to the generation that open reserved, and it is revoked if the open fails. A listing
  made with the token is taken as readiness only: it shows the bearer reached the daemon, not
  which process held it. Calls
  through the shim run in the turn the step's session is running when they arrive (the session's
  own turn id, cleared when the turn ends), and an answer is never given to a later turn. Off
  behind the `peer-collaboration` flag.

#### engine, daemon, cli

- `orrery serve` runs peer collaboration's mailboxes (#375): the peer
  service is built over the store's mailbox journal (refused on a store that cannot keep it
  durably), recovered at start (claims a stopped process held come back as possible duplicates,
  expired messages are written, participants of finished runs are closed, nothing is reopened),
  swept on time, fenced by the run's lease, and checked against the run owner's current
  `peers.use` at every operation: a revoked grant closes the participant as `revoked`. Refusals
  and mailbox facts go to the audit log with ids only. Off behind the `peer-collaboration` flag.

#### engine, daemon, cli, protocol

- Peer collaboration wired end to end behind the
  `peer-collaboration` flag (#1853): one `orrery-peers` server per collaborating step, with its
  tools bound to the generation the open enrolled and receipts settled at the end of the turn;
  `orrery serve` hands the daemon the peers toolset over `/session-rpc`, the stdio shim launcher,
  the operator reads and an operator steer (`peers.steer`, protocol 2.103) through the engine's
  live delivery; a step whose node opted in to steering gets a live delivery; `orrery run` refuses
  a collaborating workflow, which needs the daemon. The delegation bridge's remote end is served as
  `peers.bridge.*` (protocol 2.102): a parent acts on the delegated run's mailbox only through the
  mirrors it registered itself (another principal with control of the run cannot act as them),
  and a restarted parent still threads replies. The five-agent proof also runs
  at level `durable`, over the journal with a restart and a dropped tunnel, and reaches `passed`.

#### hooks

- Hooks are a new experimental feature, off by default (#1950). An owner turns them on for
  one daemon with `experimental: { hooks: true }` in `orrery.config.yaml` (read when the daemon
  starts), or `ORRERY_EXPERIMENTAL=hooks`. A hook is a program or an HTTPS request the owner
  configures that Orrery runs at its own lifecycle points. The guide is `docs/hooks.md`.
- Most hooks observe: runs, steps, agent sessions, tool calls, permission decisions,
  asks, artifacts, plan and memory changes, remotes and the daemon itself. Observe deliveries are
  journaled under the store and delivered at least once, with a stable delivery id, retries and
  recovery after a restart.
- At seven gates a hook may make Orrery's decision stricter, never looser: `run.admit`,
  `step.pre`, `prompt.pre`, `tool.pre`, `permission.request`, `step.completing` and
  `memory.admitting`. No decision can allow anything: a hook that succeeds without one adds no
  restriction, and an ask or a deny Orrery already reached stays. A hook that is untrusted, fails or
  times out takes its gate's failure outcome instead: `tool.pre` always denies,
  `permission.request` leaves the ask for the person, and the other gates block, fail or hold unless
  the hook sets `onFailure: continue`. Which tool calls a hook sees depends on the agent's route.
- A hook runs only after the owner trusts exactly the definition and program they
  reviewed, by digest, and Orrery runs its own pinned copy. An edit to either ends that trust.
  Trusting is a separate act: saving or applying a configuration never does it. The new
  `hooks.trust` permission belongs to the owner preset only.
- Command hooks run on the daemon's host with the daemon's own account, outside any agent
  sandbox. Their answers count only on a Linux host with bubblewrap; on Windows and macOS they are
  refused. `http` hooks post only to addresses in `hooks.http.allowedUrls` (none by default), over
  `https` except to loopback, and can be signed. The `mcp` and `orrery` handler kinds can be declared
  but are not available in `orrery serve` yet: their deliveries are skipped, and a gate counts them
  as failed.
- What a hook receives is redacted and bounded. Prompts and tool output go as a length and
  a digest unless the hook sets `payload: full`.

#### protocol

- Groundwork for a phone companion (#472): the v1 mobile read contract (session,
  runs, attention and artifact packets, and the `mobile.invalidated` notification) with a strict
  decoder and shared fixtures. No method is registered yet, so nothing changes for a client or a
  daemon. The `mobile-companion` flag is registered for the work that follows; nothing consults
  it yet.
- 2.165 adds an optional `usage` to the `operations` of a `runs.get`: the reported
  cost per currency, how many of the run's agent sessions that counts, and its child runs (#1820).
- The operator reads a coordinator needs (protocol 2.84, behind the experimental
  `coordinator` flag): a `status` filter on the runs page, open inputs across every run the
  caller can see, and the `agents`, `plans`, `planItems` and `schedule` collections. The MCP
  operator adds `list_daemons` (this daemon only for now), `list_agents`, `get_plan`,
  `get_schedule`, `get_workflow_draft` and `get_dry_run_report`, each offered only when the daemon
  advertises it and the credential allows it.
- Reach a running agent through the operator (protocol 2.86, behind the experimental
  `coordinator` flag): `operator.liveSession` and `operator.controlSession` over the existing live
  session methods, checked against the caller's grant and its sight of the exact run, and the
  tools `get_agent_session`, `message_agent` (the exact text, 16 KiB at most) and
  `set_session_control` (model, effort or stop-task; never permission mode or MCP servers).
  `runs.controlSession` now says where a message went: `steered`, `next-prompt`, `unknown`, or
  `not-deliverable` with the reason and, for a parked run, what to do instead. The run log records
  who sent it and by which route, never the words. The coordinator does not offer the two writes
  until approvals land.
- Protocol 2.130 to 2.135 add the hook methods (`hooks.list`, `hooks.get`,
  `hooks.trust`, `hooks.revoke`, `hooks.test`, `hooks.deliveries.list`, `hooks.deliveries.retry`),
  the `hooks.changed` notification, the `hook.ran` event and the codes `HOOK_UNTRUSTED`,
  `HOOK_REFUSED` and `HOOK_BLOCKED`. With the flag off none is offered.
- Agent-designed UI has its contract (#1965, protocol 2.140): view spec v1, a
  catalog of ten components and twelve read-only data sources, and a validator with size and
  depth limits that refuses code, markup, styles, URLs and hidden characters. Behind the
  `agent-ui` flag a daemon answers `ui.catalog` and `ui.views.validate` under a new permission,
  `ui.read`, which the owner preset gets only while the flag is on. Nothing draws a view yet.
- Protocol 2.163 adds `context.hookNotes` to a permission ask (#2251). It carries the
  note each `permission.request` hook answered `continue` with: the hook's reference and id and its
  text, redacted of the run's secrets, at most 500 UTF-16 units and 8 notes. A note comes only from
  an answer that was taken. A denied ask or a failed hook carries none.

#### protocol, daemon

- Protocol 2.83 adds the coordinator's thread methods behind the experimental
  `coordinator` flag: `coordinator.threads.list`, `.get`, `.open` and `.close`, `coordinator.send`,
  `coordinator.cancelTurn`, `coordinator.stop`, and the tool gateway `coordinator.tools.list` and
  `coordinator.tools.call`, with the `coordinator.changed` and `coordinator.update` notifications.
  A new `coordinator.use` permission covers them; the owner preset holds it only while the flag is
  on, and it is stored apart in the credential record so an older release still reads the file. A
  thread belongs to the principal that opened it, and another principal's thread answers as one
  that does not exist. With the flag off none of the methods is listed or answered. This release
  serves them from the thread journal with no agent behind it: threads open, read back and close,
  and a message is recorded, but no turn starts yet.
  `coordinator.threads.get` answers a bounded page (item and byte limits across messages, turns,
  tool calls and actions) with a continuation cursor, `coordinator.threads.list` pages by cursor,
  `coordinator.cancelTurn` cancels only the turn it names, and `coordinator.stop` stops only the
  caller's own sessions, turns and mandates.
- The daemon dashboard has its read contract and its first two reads
  (#2004, protocol 2.92), behind the `daemon-dashboard` flag. `dashboard.session` says who the
  caller is, that the surface is read-only, and which sections it may read; `dashboard.overview`
  counts runs by status, open gates, session slots and agents by health, and carries the host
  snapshot. Each section answers `ok`, `forbidden`, `unavailable` or `not-measured` on its own,
  so a missing value is never a zero, and each count is the one the caller's own direct read
  returns. Neither reply carries a run's variables, agent output, artifact bodies, error text or
  configuration. `since` at the current revision answers `unchanged`, and the revision moves when a
  host metric turns stale, not only when a new sample is taken. Row schemas and limits that
  the dashboard shares with other read clients are in a neutral module, `read-projections.ts`.
- The daemon dashboard lists what its overview counts (#2005, protocol
  2.93), behind the `daemon-dashboard` flag. `dashboard.runs` pages runs with a status filter,
  `dashboard.run` answers one run with its step attempts and open asks, `dashboard.attention`
  pages open gates and permission asks and then failed runs, and `dashboard.agents` lists agents
  with their health, session use and the steps in progress on them. Every row is one the caller's
  own `runs.list`, `runs.get`, `inputs.list` or `agents.list` returns, and a run outside the
  caller's scope answers the same not-found as one that does not exist. Rows are status and
  structure: no launch variable, prompt, agent output, artifact, gate question or option, path,
  configuration or error text, and a failure is its code. A reply holds 100 rows and 256 KiB at
  most and says `truncated` past either; a cursor from another daemon boot, caller or filter
  answers `restartRequired`. Each credential may make 120 dashboard reads a minute; past that
  the answer is the retryable `RATE_LIMITED` refusal, and other callers are not affected.
- A dashboard client is told when to reread (#2007, protocol 2.94), behind
  the `daemon-dashboard` flag. `dashboard.watch` on the socket starts a stream of
  `dashboard.invalidated` notifications, each naming a collection (`overview`, `runs`,
  `attention`, `agents`, `session`) and, for runs and attention, the run and its event position.
  It carries no title, status, text or count. Each one is derived from a run, step, ask or agent
  notification that passed the existing notification check for that caller, before the watch
  holds anything of it and again immediately before it is sent, so a run outside the caller's
  scope causes none, takes no room in the caller's watch and cannot end it. Changes to one run
  are coalesced to one invalidation a second, and nothing is sent because time passed. A revoked credential
  closes the connection; a credential whose grants changed gets one `session` invalidation and
  the watch ends. A credential may hold 16 watches and a daemon 128; past either the answer is
  the retryable `WATCH_LIMITED` refusal. Nothing is replayed: a client that reconnects rereads.

#### protocol, daemon, mcp

- With the `agent-ui` flag on, a view has a render budget (#1975): it
  may draw at most 1000 rows over all its components (`UI_LIMITS.drawnRows`), and one that may
  draw more is refused with the new issue code `too-many-rows`. A reader now takes any
  well-formed issue code, so later minors can add one. `validate_ui_view` and `propose_ui_view`
  accept a command of 72 KiB, so the largest spec the validator accepts can be proposed over
  MCP on stdio (an HTTP request body stays at 64 KiB). The claims of the security model are held by tests over hostile fixtures
  (`packages/protocol/fixtures/agent-ui-v1/hostile/`): injection, spoofing, hostile specs,
  load, the access matrix, and what a credential that may only propose is refused at the daemon; `docs/AGENT-UI-SECURITY.md` says what each proves and what is not
  covered.

#### protocol, mcp

- `get_ui_feedback` reads the comments on one of the caller's own views
  (`ui.feedback.list`, `ui.read`), so a revision can address them. The ui tool descriptions tell a
  model to design from the catalog only, bind every number, keep notes short and treat text read
  from a run as data.

#### protocol, mcp, cli

- With the `agent-ui` flag on, an agent can propose a view through the
  shared operator tool registry (#1973, protocol 2.144): `get_ui_catalog`, `validate_ui_view`,
  `list_ui_views`, `get_ui_view` and `propose_ui_view`, offered over MCP only when the daemon
  lists their methods. A proposal is a draft, or a revision that waits: it never changes the
  revision a person sees. Give the agent a credential with `ui.read` and `ui.propose` only:
  the daemon records its proposals as agent-authored from that credential, with the route it
  verified, and refuses it every decision about a view. `propose_ui_view` is not offered on a
  credential that holds `ui.manage`, the person's own. No tool keeps, activates, pins, renames
  or deletes a view, writes or resolves a comment, or reads the data a view shows. A view
  summary carries the coordinator thread its newest revision came from when the daemon's own
  gateway saved it, and `ui.views.list` can filter by it; no request names a thread.
  `orrery ui catalog`, `validate`, `list`, `show`, `save` and `delete` do the same from a
  terminal with the credential it presents; `validate` and `save` exit 1 with the path and code
  of each issue.

#### store

- Peer mailboxes have a store seam of their own (#375): one append-only journal per
  collaboration scope on the shared durable inbox base, every append checked by the mailbox
  reducer before it is written, files on the file and SQLite backends alike, and a
  `mailbox.durable` capability that the peer service will require before peers may collaborate. Off behind
  the `peer-collaboration` flag.
- Project memory has a journal on every backend (#1387): `memory/<journal>.jsonl`
  under the store, also on a store whose metadata is in SQLite, so no store format, schema or
  migration changes and a released Orrery opens the store as before. Every change is checked
  against the entries it follows before it is written. Nothing writes it while the
  `project-memory` flag is off.
- Project memory can purge a forgotten entry (#1394): its text, reasons and sources
  are removed from the stored journal, leaving content-free events at the same sequence numbers,
  and the journal still replays to the same entries. The rewrite is crash-safe by rename.
  Nothing purges while the `project-memory` flag is off.
- Project memory redacts secrets on every write it is given them for (#1394): the run's
  resolved secret values become `[REDACTED]` in an entry's text, why, source quotes and reasons,
  as in run records. The store contract now lists where a purged entry can still exist (backups,
  run records that received it, agent-side memory) and what is done about each.
- The user-memory home has its own backup and restore (#1394): one owner-only file
  holding the home's owner, identity and journal, taken without stopping writers and restored
  whole into an empty place for the same principal. Store backups do not include the home.
- The user-memory home now opens on Windows too (#1394): its folders are created with
  a protected DACL that names only the user and SYSTEM (the profile's own inherited ACL also
  admits Administrators), and every open checks the home, its marker and identity through the
  packaged native boundary; a home that is not private is refused and never repaired. A native
  Windows job checks it as two standard users. Nothing opens it while the `project-memory` flag
  is off.
- Project memory has a user-memory home (#1394): a user's own entries that apply
  everywhere are kept once per OS account, in its state directory with owner-only permissions
  and an identity of its own, so every workspace of that user reads them and no other user can.
  Nothing opens it while the `project-memory` flag is off.
- Coordinator threads have a journal on every backend: `coordinator/<threadId>.jsonl`
  under the store, a new directory an older Orrery never opens, so no store format, schema or
  migration changes. Every append is checked against the thread it follows, and an append that
  loses its sequence number to another writer checks again. A closed thread can be purged: each
  event becomes a content-free placeholder at the same sequence number, crash-safe by rename. The
  thread's id and owner are kept, and each event's time and former type; no text, digest, id it
  named or other person is. Reads never create the directory and never show an append that did
  not finish. With the `coordinator` flag off every call is refused and
  nothing is created on disk.
- A note a hook holds back is kept as a `memory.held` record in the memory journal. A
  release from before this one refuses a journal that has one rather than admit the note.
- Agent-designed views have a journal on every backend (#1963):
  `ui-views/<viewId>.jsonl` under the store, also on a store whose metadata is in SQLite, so no
  store format, schema or migration changes and a released Orrery opens the store as before.
  Every change is checked against the view it follows before it is written: only a person's own
  event keeps a draft, moves the current revision, pins or deletes, and a view holds its newest
  50 revisions. Deleting a view can purge its title, specs and comments from the log; a backup
  taken earlier still has them. Nothing writes the journal while the `agent-ui` flag is off.

#### testing

- The scripted agent can advertise MCP over ACP and make tool calls on the servers
  Orrery declares for its session (`mcpOverAcp`, `turnCalls`, per-deliverable `mcpCalls`), with
  placeholders filled from earlier answers, so peer tool tests need no model.
- peer collaboration was run once with five agents on a real model (#1856). They asked,
  answered and reported to each other, an operator's steer reached a running turn, and one message
  held back during a daemon restart was delivered once afterwards. The second daemon ran on the same
  machine, over loopback SSH. Crashes at every step, quotas under load and two separate machines were
  not tested with a real model.
- the five-agent proof of peer collaboration (#1856): `runFiveAgents` drives any
  `PeerService` through a question, two answers and a report to all across five agents (two
  visits of one agent, a checkpoint-only agent replaced by a shim session, an SSH-host agent and a
  delegated one), with seeded faults (replay, killed sender and recipient, revocation, expiry,
  cancel during delivery, a full mailbox, steering) and writes JSON evidence. Every case is
  required and has a result; a run that skipped one (a durable restart, the dropped tunnel) is
  `incomplete`, never `passed`, and the evidence is marked `synthetic`: it drives the service
  directly and is not a native five-agent qualification. The two-daemon workflow also runs on pull
  requests into `feature/**`; it does not run this fixture.
- the native peer evidence (#1856) now runs all eleven required cases through real
  Claude Code processes, so its report can be `passed`. Nine steps share one scope: one runs on an
  SSH host over loopback ssh, one is delegated to a second `orrery serve` over SSH, and one runs on
  an ACP agent without MCP over ACP that a daemon restart moves onto the stdio shim. The run kills
  a sender's agent after its message was admitted, revokes the owner's `peers.use` while a
  delivery is claimed, and cuts the delegation tunnel with a message pending. The **Peers native**
  workflow installs sshd and the ACP adapter, and fails unless the report is `passed`. It runs on
  one Linux runner over loopback and shows nothing about a real model's behaviour.
- a two-daemon test that an agent on an SSH host gets the peer tools through the
  session tunnel and reads, acknowledges and replies with them (#2254).
- native evidence for peer collaboration (#1856, #1854). A real `orrery serve` with the
  flag on runs five collaborating steps as real Claude Code processes on the Claude Agent SDK
  route. A scripted stand-in model drives them, and each agent makes its own peer tool calls. The
  run covers checkpoint delivery in an inbox turn, an operator's `peers.steer` into a running turn,
  a replayed send, a full mailbox, an expiry, an operator's cancel, and a daemon restart over the
  journal with an agent holding a claim. It is recorded at the new evidence level `native`, which
  `tools/peer-evidence-report.js` accepts with the route it ran on. The four cases it cannot drive
  are skipped with why, so the run is `incomplete`. It shows nothing about a real model's
  behaviour. The new **Peers native** workflow runs it on pull requests into `main` that touch peer
  code, and on demand.

### Changed

#### agents

- the Claude Agent SDK route moves to SDK 0.3.346 with Claude Code 2.1.346 (#1124).
  With `nativeToolHook: experimental` only that Claude Code image (Linux x64,
  `sha256:b76dfbed1b73751a5485bb8d44ea15325854909ac82010a77143b6210c220d06`) is admitted, so a
  machine that still has an older Claude Code (such as 2.1.337 or 2.1.340) is refused until it updates.
- closing a `driver: claude-agent-sdk` session now stops Claude Code itself and leaves
  what it started running (a dev server, a watcher), as the ACP route does. A Claude Code that has
  not exited 5 seconds after its input ends gets SIGTERM, then SIGKILL. Its whole process group is
  still killed when a host grant is revoked, a turn does not end after an interrupt, the session
  fails or never opens, and for a prewarmed Claude Code no session took. SSH hosts are unchanged.

#### core

- Project memory (#1387) is now experimental instead of incubating (#1814): still off
  by default, an owner turns it on with `experimental: { project-memory: true }` in
  `orrery.config.yaml` (or `ORRERY_EXPERIMENTAL=project-memory`) on the daemon and where
  `orrery memory` runs. The daemon logs its warning when it starts with the flag on, and the
  Settings review shows it before a change that turns it on is saved. `ORRERY_INCUBATING` no
  longer reaches it. It moves to stable only when the memory benchmark's gate passes (#1391).

#### rename

- names from before the rename to Orrery are no longer read: `ORCA_*` variables,
  `orca.config.*` found by discovery, `${ORCA_RELEASE}`, `type: orca-daemon`, `orca://` links and
  the old feed-token folder. A leftover config name or placeholder is refused with the new name to
  use, and ignored variables are named on stderr. The store and desktop settings still
  move once by themselves, also straight from 0.8, and a workspace's saved permission rules and
  pinned SSH host keys keep working where they are. See
  [Renaming from ORCA](docs/UPDATING.md#renaming-from-orca) (#1813).

#### store

- Windows now carries a store forward to a new store format, as Linux and macOS do. Until now every Windows carryover was refused and the store stayed on its old format. The design (#910) is checked by the new automated power-cut test on NTFS (#947), which replays the carryover's writes to every flush point and to sampled states between flushes (random cuts and torn writes) and found the store intact or correctly refused in each. Restoring a Windows backup is not supported yet. Switching a store to SQLite or back is still refused on Windows.

### Fixed

#### agents

- The coordinator now starts on Claude Code 2.1.352 to 2.1.357. Those versions load two built-in plugins Orrery did not know, so it stopped the coordinator on its first message. Orrery now switches both off (#2401).
- Codex app-server: Orrery now starts Codex with its `apps` feature off (`-c features.apps=false`). A Codex signed in with ChatGPT turns that feature on, and the `codex_apps` server it starts made Orrery refuse every session (`codex-mcp-unconfigured`) (#2328).
  A managed Codex config that turns it back on still refuses, and the refusal now says where to turn it off.

#### app

- The desktop app now ships the daemon's host telemetry worker, so host CPU, memory and disk readings work with the bundled daemon instead of all reading as unknown (`source-failed`).
- Settings › Dashboard now says to start the daemon with `orrery serve --dashboard` when the
  dashboard is not served, instead of naming a configuration setting that does not turn it on.

#### cli

- `orrery remote enroll` in a new workspace stamps the store's format before it writes the workspace identity, so the first `orrery serve` afterwards opens the store instead of refusing it as one "written by an Orrery release before 0.7" (CARRYOVER_REQUIRED). A store that needs carrying forward is refused before anything is sent to the remote.
- A finished `orrery` command now exits on its own instead of through `process.exit`. On
  Node 24, `process.exit` could hang forever when a background compile was waiting for a garbage
  collection, so a command run over ssh (a remote `orrery auth issue`, `list` or `revoke` during
  enrollment) sometimes never returned and the caller gave up after 60 s. A command that still
  holds a handle open after two seconds is ended as before.
- `orrery dashboard status` says `restart needed` when the workspace's `dashboard.members` no longer matches the members the running daemon reads (it reads the list when it starts), and `orrery remote enroll --dashboard` says to add the member there and restart the hub.
- `--help` for `auth`, `coordinator`, `mcp`, `remote` and `serve` no longer describes features
  that no release turns on, unless `ORRERY_INCUBATING` turns them on.

#### daemon

- Enrollment creates `auth/` and `auth/remotes/` readable by the workspace's user alone (0700) whatever the umask; on Ubuntu they were group-writable, which the dashboard's local network listener rightly refuses.
- On Windows, the dashboard's local network listener now keeps the key and certificate it makes in `auth\dashboard-lan`, a folder made private (only you and SYSTEM) by the same protected-storage layer the desktop app uses, so its fingerprint stays the same across restarts. Where that folder cannot be made private, it still makes one in memory for each start, and says so.
- Desktop apps from 0.9.1 and earlier can connect to a 0.10 server again. In
  0.10.0-rc.1 they failed with an invalid handshake, because the server announced a capability
  they do not know. New clients now ignore such names.

#### daemon, cli

- The dashboard's local network listener reports its peer ranges as networks (`169.254.77.0/24`), not as the address that named them (`169.254.77.2/24`), in `serve`'s start-up line and `dashboard status`. Which peers are admitted is unchanged.

#### daemon, dashboard

- the dashboard's security pass (#2016). A sign-in or rpc request whose
  body does not arrive within 10 seconds now gets 408 and its connection closed, so a trickled
  body can no longer hold a sign-in limiter slot (or a socket) for the server's 5 minute request
  timeout. The loopback listener now refuses a dashboard request whose socket peer is not a
  loopback address, instead of relying on the bind alone. The page removes bidirectional controls
  and zero-width characters from the run titles, workflow, agent and daemon names it shows. One
  suite now walks every dashboard listener, route and refusal; docs/daemon-security.md gains the
  dashboard threat model with its residual risks, pointing at it.

#### dashboard

- Sign out now ends the session on the daemon. The page sent its sign-out without the JSON content type the daemon requires of every write, so the daemon refused it and a reload showed the dashboard still signed in. The page also says "You signed out" only once the daemon confirms it; a refused or unanswered sign-out hides the dashboard, says the session may still be live, and offers to try again.
- The host panel's "Partial data" note now names the readings behind it, including the ones the panel does not show (CPU limit, memory limit, swap activity, boot identity), and says whether each is not measured on this machine or unknown and why. Before, it said only "some readings are unknown" even when every reading on the panel was there.

#### deploy

- When a managed server update rolls back because the new release keeps crashing, the
  previous release starts again. Before, systemd could refuse to start it and the server stayed
  down until `recover`. The updater already on a server runs its next update, so this takes
  effect from the update after this one.

#### engine

- a step whose peer participant was closed as revoked during its turn now completes
  without an inbox turn, the same way its peer tools refuse with "This collaboration is over for
  this step". Before, the inbox-turn claim failed the step with `PEER_CLOSED`. A claim for a
  participant closed for any other reason is still refused (#1856).
- A direct admission (`runs.admit`) interrupted after its run was created and before
  the run's execution policy was published is now accepted when it is reconciled, instead of
  staying a recoverable failure that needs a person. Admission reserves the policy before it
  creates the run, as checkpoint attempts already do, and reconciling publishes only that
  reservation. A run created without one (by an earlier version) still fails closed.

#### engine, daemon (protocol 2.162)

- a `message_agent` answered `next-prompt` is no longer dropped
  without telling the coordinator (behind the experimental `coordinator` flag). For each message a
  person sent that an ACP step held for its next prompt, the run log now records one outcome
  (`agent.session.controlled` `guidance`), with the person who approved it and never the words:
  - `sent`: the prompt that carried it was answered.
  - `unconfirmed`: that prompt was interrupted after it may have reached the agent.
  - `dropped`: no prompt sent it before the step ended. This includes guidance a `prompt.pre` gate
    blocked, or a send Orrery refused before handing it over.
  At the start of a later turn, the coordinator's agent is told which outcome it was: sent, NOT
  delivered, or unconfirmed. A message is unconfirmed whenever the log is ambiguous: no outcome
  record, a route that held the words itself, or a linked daemon. The coordinator repeats the
  notice until a turn that carried it is answered.

## 0.10.0-rc.2 - 2026-12-23

### Store format

A run admitted as a delegated step in a peer collaboration group records `collaboration` (the
group, and the parent's workspace and peer scope) on its `run.created` event; a release from before
this one reads that log and ignores the field, so it does not serve the bridge for that run. The
parent's delegation receipt keeps the same field, and a release from before this one refuses a
receipt that holds it. Nothing writes either with the `peer-collaboration` flag off.

A run with peer collaboration on records a new step event, `agent.peer.delivered` (ids, counts
and the delivery mode; never a message body). A release from before this one cannot read a run
log that holds it. Nothing writes it with the `peer-collaboration` flag off.
To try peer collaboration and still be able to return to 0.9.1, use a disposable workspace. Turning
the experiment off later does not remove what it already wrote, and 0.9.1 cannot read those records.

### Added

In Agents, refresh the models a connected agent offers, choose which ones appear in Guided Launch and set an optional default.

#### agents

- The five peer tools have one implementation over the peer service, adapted by every
  route, and an `orrery-peers` MCP server that the ACP relay serves to any agent offering MCP over
  ACP, not only Claude's adapter, beside the agent's own configured servers. Calls need the live
  turn, are bound to the participant generation the session was enrolled with, and are recorded on
  the step. A batch `inbox_read` hands over counts as received only when `inbox_ack` passes that
  answer's receipt; otherwise it comes back at the turn's end marked as a possible repeat. An agent
  without MCP over ACP gets no tools and receives at checkpoints only. Off behind the
  `peer-collaboration` flag.
- The peer tools also reach Claude Agent SDK sessions, on Orrery's in-process `orrery`
  server (`mcp__orrery__peer_send`, …, on an SSH host too), and Codex app-server sessions, in
  the `orrery` dynamic tool namespace on a new thread. Same handlers and refusals as the ACP
  route, and the same policy decision: a rule on `orrery-peers: <tool>` that denies or asks decides
  the call on every route. A Codex subagent thread's call is refused, and a Claude session with role
  subagents receives at checkpoints only. Off behind `peer-collaboration`.
- With project memory on (#1387), Orrery switches off the memory Claude Code and Codex
  keep for themselves between sessions, so what is remembered comes from Orrery alone; an agent's
  `ownMemory: on` keeps it on beside Orrery's (#1399). Workspace instruction files are still read.
  Each session's opened event records what was done. Off behind the `project-memory` flag.
- An ACP agent without MCP over ACP, on a local host, can be given the stdio stand-in
  of Orrery's own `orrery-peers` server in `session/new` (#1855: `orrery mcp --toolset peers`), so
  its participant gets the peer tools instead of checkpoint delivery alone. The stand-in is said to
  be served only once a listing made with its token shows readiness (a process holding the bearer
  reached Orrery; not proof of which process, nor isolation), and it is released (its token
  revoked) when none comes or the open fails. The stand-in's environment is redacted from
  everything Orrery records. The agent itself still sees it, so offering it is held behind
  `relayLocalOnly.stdioFallback`, which nothing sets yet, until that boundary is reviewed. Off
  behind the `peer-collaboration` flag.
- Run GitHub Copilot CLI 1.0.114 over ACP on Windows x64 with a verified executable
  and a dedicated profile.

#### agents, cli, daemon

- The coordinator can run on the Claude Agent SDK route, experimentally.
  With the `coordinator` flag and the route's own setting both on, an agent with
  `driver: claude-agent-sdk` on Orrery's own machine opens with no tools of its own: Claude Code
  starts with no built-in tools, settings files, plugins or subagents, and the coordinator's tools
  as its only ones, served in process with no credential in its environment. Those tools answer
  nothing until Claude Code has reported exactly them, its own server and no plugin; a missing or
  malformed report, or anything beyond them, stops Claude Code. Any other tool is denied per call.
  Every other route still refuses. This has been checked against a stand-in for Claude Code only:
  the route is not a qualified coordinator host until it is proven against an installed Claude
  Code.

#### agents, engine

- Agents can search project memory mid-turn (#1398), once the owner opts in
  with `memory.search: true`. Orrery offers a `memory_search` tool (server `orrery-memory`) that
  searches what the step's brief could draw on, scoped and filtered the same way, ranked by
  matching words, with a result limit, a size cap and a five-second deadline. Calls need the live
  turn, are recorded on the step, and are refused by an explicit deny rule for the tool. It is
  offered only to agents that take Orrery-relayed MCP servers (Claude Code today), never to a
  delegated worker, and only while the `project-memory` flag is on. A failed or slow search
  answers a tool error; the turn goes on.

#### agents, engine, protocol

- Agents can leave marks and propose notes (#1401, protocol 2.16),
  once the owner opts in with `memory.marks: true`. `memory_mark` records a short label and line
  as an `agent.memory.marked` event on the step, for consolidation; it never becomes an entry or
  reaches a brief. `memory_propose` always lands as a proposal that only the person the run works
  for can see until they accept it. Both are bounded per turn, redacted, and written only while
  the call and its turn hold. Clients reading events in 2.15 or earlier never receive the new
  event. Only while the `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### app

- a Messages tab in the docked panel on Runs (#377) lists a run's peer participants and
  messages, opens one in place with its body framed as another agent's words, and follows
  `peers.changed`; a step that joined a peer group shows a Peers strip that opens the tab on its
  agent. Off behind the `peer-collaboration` flag.
- Project memory in Attention (#1403). A Memory section lists the notes waiting for you,
  each answered in place: accept, accept in your own words, or reject. What the `auto` admission
  method made active on its own in the last seven days is listed with Undo while it still
  applies. Reject and undo forget the note and purge its text, so each asks you to confirm first.
  Notes block no run and are not counted. The digest is read when Attention opens and whenever
  memory changes; Orrery has no weekly schedule for it yet. Only while the `project-memory` flag is
  on. See `docs/PROJECT-MEMORY.md`.
- a card on the run board shows what the run's agents reported spending, as their own
  estimate, and says when a session or a child run is not in the figure. "Not reported" is never
  shown as zero. A daemon older than protocol 2.165 still reads "unavailable" (#1820).
- The coordinator's actions wait for the person in the app. Each pending action is an
  approval card, inline in the panel after the tool call that proposed it and in a Coordinator
  section of Attention, drawn from the action's exact arguments, with the coordinator's own words
  beside it and labelled as such. Approve sends the argument digest the card showed; Deny takes an
  optional note. Each pending action counts toward the waiting badge, a window in the background is
  notified once per action, a card announces assertively as a gate does, and focus moves to the
  next card after a decision. An action that answers a run input links to that input's card.
  Offered only by a daemon with the `coordinator` flag on that lists the action gate's methods.
- A mandate request's card lists its whole scope and limits: every tool, workflow id and
  run id, the most actions and how long it lasts. It says when its run tools may also act on runs
  its own starts create later. A request the app cannot show in full offers Deny only.
- On Machines, a watched machine whose coordinator has actions waiting says how many (#1901),
  read from `coordinator.threads.list` only where its `hello.methods` lists it, following up to five
  pages of open threads; Focus to decide focuses it through the normal connection path. When threads
  are left unread past those pages and none found so far waits, it says the check was incomplete,
  with Focus to check, rather than nothing. Nothing is written to a watched machine.
- Settings › Hooks lists the daemon's hooks with their trust and last delivery, and lets the
  owner review, trust, revoke and retry. The run timeline and permission cards name the hooks that
  made a decision stricter.
- The renderer for agent-designed views (#1970): a validated view spec is drawn
  natively from a registry of one component per catalog kind. A spec is measured against the
  size limits and validated again in the app before anything is drawn; one that fails shows a
  single fixed state and nothing of its own. A block of a kind from a newer Orrery, a block
  past the budget and a block that fails while drawing each show a placeholder and cost only
  that block. Each binding says its own state (loading, no access, not found, not available,
  could not load), keeps its last known rows with their age when the daemon cannot be asked,
  and is asked again at most once a second when the daemon says its data changed. What a
  binding holds belongs to one daemon, one grant of access and one revision: on a switch of
  daemon or a new grant it is cleared at once and a late answer is dropped, and only a
  transient loss of the same daemon keeps rows as the last known. Each read names the
  connection its view is drawn for: the app refuses it before asking any daemon when it has
  already moved to another, and draws an answer only when it was read on the one named.
  No string from a spec or from data is markup, a link, a style or a class; a test over the
  renderer's source holds that. The protocol's view fixtures are drawn at `#preview` in both
  themes. Nothing shows a view yet; views are off behind the `agent-ui` flag.
- With the `agent-ui` flag on, the app has a Views surface (#1971), the eighth in the
  rail at `⌘8`, listed only when the daemon offers `ui.views.list`. It lists a person's views
  (pinned, drafts, then the rest) beside the open one, and its header holds Revisions (look at
  any held revision, Use this revision), Keep, Pin, Unpin, Rename and Delete, which is
  confirmed on the row. A draft or a proposed revision from an agent is labelled as an agent's
  and never becomes what the person sees until they choose it. `orrery://view/<id>` and
  `?rev=<n>` open a view, and the palette lists pinned views. What the surface shows belongs
  to the daemon and the grant of access it was read under: on a switch of daemon or a new
  grant it is cleared and read again, and a choice made on a screen from before is refused
  with nothing changed. Each read names the connection its screen is drawn for, and is
  refused before any daemon is asked when the app has already moved to another. New in the
  design system: the `view` object kind, the `StateView` kinds `no-access`, `not-found` and
  `unavailable`, and the token `views-list-width`. With the flag off the app has its seven
  surfaces and nothing else changes.
- With the `agent-ui` flag on, the Views surface has Comment and Compare (#1972).
  Comment, offered where the daemon lists `ui.feedback.list`, makes every block of the open
  view a target reachable by keyboard and named by its component and label, lists the comments
  in the docked panel and marks each block with how many open comments sit on it. A comment is
  written on the revision on screen and on the block chosen, or on the whole view; one whose
  block another revision does not have is shown on the whole view. A comment a revision says
  it addresses says which revision and stays open until the person resolves it; nothing
  reopens one. Compare draws two revisions of a view side by side under a list of the blocks
  added, removed and changed, by id, with the changed props named. Neither changes which
  revision a person sees. A comment's draft, the revision it is written on and Resolve belong
  to the daemon and the grant of access they were begun under: on a switch of daemon or a new
  grant the comments are read again, the draft is let go, and a comment or resolve from a
  screen read before is refused with nothing changed. A draft is bound to the grant it was
  begun under and never takes up another: emptied and begun again before the app has cleared
  its screen for a new grant, it is still the old grant's and is refused.
- A coordinator's view proposal gets its own approval card (the title, each data source
  with the permission it needs, and the counts), never the raw spec. A proposal in the chat panel
  links to its view on the Views surface, and a view a thread proposed has **Ask the coordinator to
  revise**, which sends that thread the view and its open comments as your own message.
- With the `agent-ui` flag on, the Views surface draws the three component kinds of
  view spec 1.1 (#1976). A `timeline` is one bar per bucket the daemon counted, a segment per
  status, with the bucket under the pointer or the arrow keys printed in full and every
  bucket available as a table. A `workflow-graph` and a `dependency-graph` are the workflow
  viewer's and the Plan graph's drawings, read-only, in a window that pans and zooms: one tab
  stop with the canvases' own keys, the selected node printed under it, every node available
  as a table, and a dependency node opening its work item. A view draws at most four graphs
  and a timeline at most thirty buckets. Every block that draws rows now draws no more of them
  than its spec asked the daemon for (the binding's limit, or the source's default), whatever
  the daemon answered, and says so when rows were left out: a view cannot draw past the row
  budget it was saved under.
- Settings › Dashboard (#2018), behind the `daemon-dashboard` flag and shown only by a
  daemon that lists `dashboard.status`: whether the dashboard is served and on which listeners,
  the browsers waiting for approve-in-app sign-in with code, listener, client address and end,
  with **Approve** (dashboard or viewer access, 1, 7 or 30 days) and **Deny**, and the open browser
  sessions with **Sign out**. It refreshes on `dashboard.signin.changed` and never polls; a refusal,
  such as a credential without `permissions.grant`, is said in words and announced.
  Every read and act names the daemon and grant its row was drawn for, and the app refuses it,
  sending nothing, if focus moved to another daemon or the grant changed since.
- A permission card shows those notes, each labelled as the hook's own words.
- the Messages tab reads past its first 200 messages (#2254): **Show more** reads the
  next 200 along the daemon's cursor, the live region says how many more are shown, and a later
  change re-reads every page shown. From protocol 2.166 the daemon's `peers.messages.list` cursor
  names the last message a page handed out instead of a row count, so a message written or
  settled between two pages neither repeats nor skips one, and the tab never shows a message
  twice. A stream of changes no longer holds back a re-read or **Show more**, and every change of
  filter starts again at one page. An expired delivery says it expired before delivery was
  confirmed.
- A coordinator thread lists each mandate that still covers actions, in the coordinator's words
  and with what is left of it, and **End** on its row ends that one mandate.

#### app, cli, daemon

- Pin suggestions for project memory (#1404). Notes read and confirmed often
  enough to qualify for the pinned core, but a person's to pin, are listed in the memory digest
  with why and their counts: in Attention's Memory section with Pin and Not now, and in
  `orrery memory digest`. Not now (`orrery memory decline-pin <id>`) stops suggesting the note, and
  stops the policy pinning it, until later work confirms it again. Only while the
  `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### app, daemon

- Watches and notifications on the coordinator thread view (#1895, protocol 2.91,
  experimental flag `coordinator`). A thread read now carries the thread's watches, each by its run
  and what it waits for, with where it stands (armed, fired, withheld, expired, cancelled or ended),
  when, and what came of its latest fires, and the notifications the coordinator sent with
  `notify_user`. The panel lists the watches under the thread's header and shows each notification
  in the conversation, the agent's words drawn as plain text. A person may cancel an armed watch
  from the panel (`coordinator.watches.cancel`, absent on `--read-only`); the row asks first, and
  the coordinator has no tool that does this. A new notification is a card in Attention until it is
  dismissed or its thread is opened, and tells a window in the background once, in the app's own
  words. What was seen is remembered per daemon.

#### app, design

- The desktop app talks to the focused daemon's coordinator in the docked panel,
  beside whichever surface is on screen: its threads, one thread's conversation with the person's
  text and the coordinator's prose drawn as plain text, compact tool rows whose run, gate and work
  item ids open through the route table, and a composer. `orrery://coordinator/<thread>` opens a
  thread, and the palette opens the panel, starts a thread or jumps to one. A thread id has its own
  kind, `⇄`. A daemon that does not list the coordinator methods says why. Offered only by a daemon
  with the `coordinator` flag on.

#### cli

- `orrery peers list|messages|show` (#377) reads a run's peer participants, each
  message's per-recipient delivery state and one message's body through the running daemon. Off
  behind the `peer-collaboration` flag.
- `orrery coordinator threads`, `orrery coordinator chat` and `orrery coordinator stop` talk
  to the daemon's coordinator from a terminal, over the same methods the app uses, for a server
  reached over SSH and for tests. They work against a remote daemon with `ORRERY_DAEMON_URL` and a
  credential from `ORRERY_DAEMON_TOKEN_FILE`. What the coordinator says is printed inert, as the
  CLI prints an agent's question. Ctrl-C cancels only the turn this chat started, and says so
  when the daemon cannot. A daemon or credential without the coordinator gets a message
  that says what it needs. Behind the experimental `coordinator` flag.
- `orrery hooks` lists, shows, reviews, trusts, revokes, tests and validates hooks and shows
  their deliveries. `orrery hooks test` runs the real program, which may have external effects.

#### cli, daemon

- `orrery serve --dashboard` turns the daemon dashboard on (#2010), behind the
  `daemon-dashboard` flag and only with token authentication: on the loopback listener and, with
  `--tailnet-ingress`, at the tailnet HTTPS name `tailscale status --json` lists, which becomes
  the ingress's expected browser origin. It is refused off loopback or behind a proxy, prints the
  addresses at start, and warns when `tailscale serve` shows Funnel on for that name. The page's
  static files now serve on the tailnet ingress under the session routes' configured
  ingress-origin rule. A `viewer` credential signs in; `orrery auth issue --preset dashboard`
  issues the viewer's grants plus host telemetry for the host panel (an ordinary bearer token on
  every daemon API, unlike the session cookie), and `orrery dashboard status` lists the addresses
  and the daemon's role without printing a credential. `ORRERY_DASHBOARD_LISTENERS` is gone; `--dashboard` replaces it.
- `orrery serve --dashboard --dashboard-lan <address>:<port>` serves the daemon
  dashboard on the local network (#2015), behind the `daemon-dashboard` flag and token
  authentication: a separate TLS listener (1.2 or later) that answers only `/dashboard/` routes
  (`/rpc`, `/socket`, `/health` and `/link/proof` are 404 there), bound to one private address of
  this machine (never `0.0.0.0`, `::`, a public or a tailnet address), admitting peers on that
  interface's subnet or a `--dashboard-allow` private range (either refused when it is wider than
  one private range or overlaps the tailnet), refusing any relayed request and any
  `Host` but the address or a `--dashboard-name`, all audited. It serves the owner's certificate
  (`--dashboard-tls-cert`, `--dashboard-tls-key`) or one the daemon makes and keeps in `auth/`
  with its key created owner-only and checked owner-only on every reuse (in memory only on
  Windows, where that cannot be checked);
  `serve` and `orrery dashboard status` print its SHA-256 fingerprint. The session cookie there is
  `__Host-orrery-dash`, `Secure`, with no HSTS. The main listener's rules are unchanged.

#### cli, daemon, protocol

- Project memory from the command line and over the daemon (#1397,
  protocol 2.15): `orrery memory list | show | add | supersede | pin | unpin | forget` through the
  running daemon, which decides who you are from your credential. `memory.list`, `memory.get`
  (`memory.read`), `memory.add`, `memory.supersede`, `memory.pin`, `memory.unpin` and
  `memory.forget` (`memory.write`), and a `memory.changed` notification. Forget asks first and
  says where copies may remain. Nothing is offered while the `project-memory` flag is off. See
  `docs/PROJECT-MEMORY.md`.
- remote enrollment has a purpose (#2011, protocol 2.95), behind the
  `daemon-dashboard` flag. `orrery remote enroll <id> --dashboard`, and `remotes.enroll` with
  `purpose: dashboard`, have the remote issue this daemon a second credential from the
  `dashboard` preset over the same pinned ssh: read-only, expiring (90 days, or `--expires-at`),
  with its own record, generation file and pending-revoke journal beside the delegation ones, so
  either is revoked or renewed without the other. Enrollment keeps it only if it holds nothing
  but reads, and takes no saved or pasted credential for this purpose. `remotes.list` rows carry
  each such purpose's state (credential id and expiry, never a token). A remote without the
  preset makes enrollment fail with a clear refusal and nothing saved. The delegation files are
  unchanged, so an earlier release still reads them. The mechanism is one table of purposes; the
  hub's reader (#2012) and the coordinator's linked daemons (#1897, #1898) use it. The hub sends
  that credential only to the workspace it enrolled: with the flag on, a daemon answers a
  workspace proof without a credential (`POST /link/proof`, a keyed value that names nothing, answered only
  to a loopback peer and at most 60 times a minute),
  and a member that serves another workspace, lacks the credential's record or cannot answer is
  not sent the credential. What the member grants the credential is checked again on every
  connection, before any read.

#### coordinator

- The coordinator (#1875) is now an experimental feature, off by default (#1908). An
  owner turns it on for one daemon with `experimental: { coordinator: true }` in
  `orrery.config.yaml` (read when the daemon starts), or `ORRERY_EXPERIMENTAL=coordinator`;
  `ORRERY_INCUBATING` no longer turns it on. `orrery coordinator` reads the same opt-in from its
  workspace. Its agent still needs the experimental `claude-agent-sdk` route on the daemon's own
  machine. Reaching other daemons stays incubating behind its own `coordinator-remote` flag until
  the topology matrix (#1902) passes: linked daemons and their watches, the `coordinator` credential
  preset and enrollment purpose, and the app relay. Without that flag the coordinator reaches its
  own daemon only, and each refusal names the flag it needs.

#### core

- The peer mailbox journal has its reducer (#375): every event is checked against the
  state it follows (registration, generations, admission, claim, receipt, acknowledgment, cancel,
  expiry, undeliverable and failed deliveries), refusals are typed, the configured limits and
  idempotency keys are checked when an event is proposed, and a stored journal always replays.
  Off behind the `peer-collaboration` flag.
- Project memory has a model (#1387): typed entries with sources, trust, a level on
  the promotion ladder and a scope on two axes (owner: shared or one user; place: everywhere, a
  project or a repository), a journal of every change, and one filter that decides which entries
  a session may read. Nothing uses it yet; it is off behind the `project-memory` flag.
- Peer collaboration has a contract (#1853, ADR 0013): participants with stable
  addresses and generations, a versioned message envelope with eight per-recipient delivery
  states, named limits, typed refusals, the mailbox journal's events, the participant capability
  token for the stdio shim, the five peer tools' arguments and the `PeerService` interface. Nothing
  uses it yet; it is off behind the `peer-collaboration` flag.
- The coordinator agent (#1875) has a decision record (ADR 0014) and an experimental flag,
  `coordinator`: a chat coordinator in the daemon that reads runs freely and changes nothing
  without a person's approval or a bounded mandate.
- Coordinator threads have a model: one journal per thread of what the person and the
  coordinator agent said, its turns (started, finished, interrupted), the tool calls it made and
  what they returned (as digests and the ids they named, never bodies), and reserved records for
  the actions a person will approve. A reducer folds a journal into the thread and refuses any
  event that does not follow from the ones before it. Nothing uses it yet; it is off behind the
  `coordinator` flag.
- Hooks are declared under `hooks:` in `orrery.config.yaml`, in a workflow or on its
  top-level nodes. A configuration with hooks declares `version: 3` and a workflow with hooks carries
  `capabilities: { hooks: true }`, so a release without hooks refuses the file instead of running it
  without its gates.
- Agent-designed UI has a decision record (ADR 0016, #1963) and an experimental flag,
  `agent-ui`: a view is a declarative spec over a fixed catalog of components and read-only
  data sources, the daemon fills it in as the person looking, and only that person keeps it.
  It is off by default; an owner turns it on with `experimental: { agent-ui: true }`.

#### core, cli, daemon

- Peer collaboration (#1853) is now an experimental feature, off by
  default. An owner turns it on for one daemon with `experimental: { peer-collaboration: true }` in
  `orrery.config.yaml` (read when the daemon starts), or `ORRERY_EXPERIMENTAL=peer-collaboration`;
  `ORRERY_INCUBATING` no longer turns it on. `orrery peers` reads the same opt-in from its
  workspace, and `orrery auth issue --peers` from the configuration it issues for. The daemon logs
  the flag's warning when it starts with it on, and the Settings review shows the warning before a
  change that turns it on is saved. The peer tools' stdio shim stays behind its own experimental
  `peer-stdio-shim` flag and still works only with `peer-collaboration` on; the daemon now tells
  the shim it starts which feature it serves (`ORRERY_EXPERIMENTAL=peer-collaboration`) instead of
  passing its own `ORRERY_INCUBATING` on.

#### core, daemon, cli

- Workflows can put agent steps in collaboration groups (#373): a
  `collaboration` section in `orrery.config.yaml` names the groups and the workspace's mailbox
  limits, an agent node's `collaboration` selects its groups, actions, inbox turns and steering,
  one resolver checks it at load, launch preview and launch with errors that name the field, and
  its digest joins the run's provenance. A new `peers.use` permission (owner preset while the flag
  is on, or `orrery auth issue --peers`) says whose runs may collaborate. Off behind the
  `peer-collaboration` flag.

#### core, engine

- Consolidation's evidence and check (#1402): the bounded record of a request a
  consolidator is shown (people's answers and notes, agents' marks, failures, decisions), and a
  deterministic check that drops any proposed note whose citations are not in that record, are
  not of the kind claimed, or quote words the cited event does not hold, so text planted in a
  repository cannot pass for a person's statement (only verified answers and reviews count as a
  person's words). A repeat of an existing note confirms it instead of adding one. Survivors are
  written as proposals private to the request's person, in one journal event that lands whole or
  not at all and is taken once per request and record, so a retry changes nothing. Only
  while the `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### core, engine, daemon, cli, protocol

- Admission for project memory (#1403). Choose how a
  learned note becomes active with `memory.admission`: `ask` (the default) leaves every note for
  you to accept or reject; `auto` makes active only the narrowest notes, your own and private,
  that you typed as worded in two different actions. `orrery memory digest` lists what was admitted
  (with undo) and what waits; `orrery memory accept`, `reject` and `undo` answer them (protocol
  2.17). A person's acceptance records trust `confirmed`, and accepting in your own words is one
  write. `memory.learningPaused` stops learning without forgetting anything. Only while the
  `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### core, store, engine

- The promotion ladder for project memory (#1404). Each note now has two
  counters: how many briefs and searches carried it, kept in a small file beside the memory
  journal (never in it), and how often later work confirmed it, counted from the journal. After
  each consolidation a rule-based policy keeps the pinned core within its budget by unpinning the
  least-read note, marks stale an inferred note nothing confirmed or read for 90 days, and pins a
  note read and confirmed often enough only when you named its kind in `memory.promotion.pinKinds`
  (none by default); otherwise it is suggested. Every move is journaled with its reason and counts.
  Shared notes are moved on shared evidence only, never on a person's private notes, and a
  counter file that cannot be read stops promotion for that run rather than counting as zero.
  The counters also rank notes in a brief. Only while the `project-memory` flag is on. See
  `docs/PROJECT-MEMORY.md`.

#### daemon

- The delegation bridge is wired: a step whose agent delegates to another daemon and
  whose node selects a collaboration group is admitted there with the `collaboration` admit field,
  and its delegating session runs the bridge on every poll, both ways. A dropped link, or a new
  session that recovers the step from its delegation receipt, picks the bridge up again. A mirror
  whose participant went away or changed grant is closed before anything is forwarded through it;
  a participant whose step ended still has what it sent before then forwarded. A daemon lists
  `collaboration` in `hello.admitFields` only with peer collaboration on and its peer service
  running; a collaborating step is refused before anything is admitted on a remote that does not
  list it. The remote serves the bridge only for a run admitted into the group, and only to the
  workspace that admission named. Off behind `peer-collaboration`.
- The delegation bridge for peer collaboration: participants of a delegated remote run
  and of the parent's group are mirrored on each other's daemon, and messages to a mirror are
  forwarded to the real participant on the other side, admitted there under that daemon's own
  rules. Forwarding is idempotent both ways (a reconnect or a restarted parent replays, never
  doubles), a refusal at the far end comes back to the sender as a status message, and artifact
  references are dropped with a note. Adds the `collaboration` admit field schema. Not yet wired
  to a delegation session or the protocol. Off behind `peer-collaboration`.
- Peer collaboration's operator reads (#377, protocol 2.100): `peers.participants.list`,
  `peers.messages.list` and `peers.messages.get` under `runs.read` on the run's root, and the
  `peers.changed` notification. A hidden run, a guessed message id and one from another run tree
  all answer as missing; bodies appear only in `peers.messages.get`, and artifact references only
  to a caller that may read them. Off behind the `peer-collaboration` flag.
- `operator.answer` and `operator.cancel` take an optional retry key (#474). A
  resubmit with the same key and body answers the original receipt, a changed body is
  `RETRY_CONFLICT`, and the claim is kept in the admission retry journal, so a lost reply or a
  crash never answers or cancels twice. A keyed answer or cancel records its operation id on
  its own `human.answered` or `run.cancelled`, under the run's lease, and a retry finds it
  there; a retried cancel whose interrupted attempt the log cannot account for says `unknown`.
  `operator.commandStatus` looks a keyed command up by its key without applying it.
  `inputs.list` and `operator.page` send a `presentationRevision` for each durable gate; an
  answer that carries one is refused with `INPUT_STALE`, under the run's writer lease, when the
  question changed. Calls without a key are unchanged. Protocol 2.125.
- A coordinator thread can preflight a launch before it proposes `start_workflow` or
  `submit_request`, look up its own admission by id, read the configuration status and the launch
  choices, and read the draft an approval in the thread covers (`preflight_launch`,
  `get_admission`, `get_configuration_status`, `list_launch_choices`, `get_workflow_draft`). Each is
  a read made as the thread's owner, narrowed to the coordinator's reads plus that read's own grant
  (`runs.start` or `config.read`), offered only while the owner's credential holds it, and made on
  this daemon only. `get_daemon_resources` stays unoffered: host telemetry is outside the
  coordinator's reads.
- The coordinator's action gate (#1885, protocol 2.85, experimental flag `coordinator`): a
  coordinator tool that changes anything now proposes an action and answers "waiting"; the thread's
  owner reads it with its exact arguments (`coordinator.actions.list`) and approves or denies it
  (`coordinator.actions.decide`, which also needs the permission of the method it calls). The daemon
  makes an approved call once, as the approver, rechecking their authority at the call, under an
  idempotency key derived from the action id and only after the approval and the call's start are
  durably journaled; runs it starts are the approver's, and their events and audit records carry
  `via`. Denials return to the agent with the person's note; actions expire after
  `coordinator.actionExpiryMinutes` (24 hours by default), never into a yes; a call a restart left
  unanswered, or whose answer did not fit the tool's contract, is recorded `unknown`, never
  repeated, and an approval whose deadline passes before the call is dispatched is refused there
  with nothing attempted. Permission asks are never answered through it.
- Answers through the coordinator (#1889, experimental flag `coordinator`): the
  coordinator's `respond_to_approval` and `revise_input` are always-ask actions whose stored
  arguments carry the pending input as Attention shows it (question, options or form, live turn or
  revision token, a link to its card) beside the coordinator's suggested answer, and an approval
  binds that exact input. Approved, the answer is recorded as the person's own `human.answered`,
  with `via`. Permission asks are refused with a link to their card in Attention, "always" answers
  are refused, and an input that closed, changed, was asked again or belongs to another daemon by
  the time the call is due is not answered; the action records that truthfully.
- The coordinator can author workflow drafts (#1891, experimental flag `coordinator`):
  `create_workflow_draft`, `open_workflow_draft`, `edit_workflow_draft` (1 to 200 semantic
  operations), `review_workflow_draft`, `dry_run_workflow_draft` and `discard_workflow_draft`. One
  approval per draft: approving the create or open makes the person's own draft, which opens in the
  workflow editor, and covers its later edits, reviews and dry runs in that thread, each made as the
  person, bound at the effect to that exact draft, a covering approval still in force, the running
  turn and their current authority. Discard always asks. A stale revision reaches the agent as
  `CONFIG_STALE`. Nothing is published.
- The coordinator's run tools (#1893, protocol 2.87, experimental flag `coordinator`):
  `start_workflow`, `submit_request`, `cancel_run`, `continue_run`, the reconcile tools and a new
  `resume_run` reach the daemon only as approved actions, made as the approver under the preflight
  guards the person approved. A run admitted through the coordinator records the workspace, thread
  and action it came through, shown on its run view and as a line in its timeline. The daemon
  records it `verified` from its own coordinator's approved action; the public operator admission
  and Request commands (and their MCP tools) take no such field. `runs.admit` takes a linked
  caller's statement (`coordinator`, announced in `hello.admitFields`), recorded and shown as
  `caller-reported`, never as a run started through the coordinator. The record grants nothing; only the coordinator's own execution path may name this
  daemon's threads.
- Coordinator mandates (#1894, protocol 2.88, experimental flag `coordinator`): the agent
  may ask for a bounded standing approval with `request_mandate`, always shown as a card. The person
  approves it, optionally narrowing its count or time. A mandate names its tools, the exact
  workflows and runs it covers, a use count and an expiry, within the `coordinator.mandates` config
  (at most 200 uses and 168 hours; `maxActions: 0` turns mandates off). A covered call is made
  without a card, as the person who granted the mandate, rechecked at execution against that
  person's current credential and the mandate's state, and recorded with `via.mandate`; anything
  else falls back to a card. A mandate never covers permission answers, input revisions,
  continuations or publishing a draft. `coordinator.mandates.list` and `coordinator.mandates.revoke`
  show and end them; stopping the coordinator or closing the thread ends them too.
- Coordinator watches and notifications (#1895, experimental flag `coordinator`). The
  agent may watch a run the person can read with `watch_run` (until it finishes, needs attention or
  changes step) and tell the person something with `notify_user`. Both are coordinator-only tools,
  never offered over MCP. A watch is a daemon-side subscription on the run's log, never model
  polling. When it fires, the daemon starts one turn in the thread, after checking the owner's
  current credential again. That turn may only read, notify and turn watches off. A change in it
  runs only if a mandate granted earlier covers it, and nothing is left waiting as a card. Watches
  are bounded: 8 a thread, 24 hours and 50 wake-ups each. They end with their run, with
  `coordinator.stop` and with the thread. Watches start at most 12 turns an hour and a thread sends
  at most 10 notifications an hour. Notifications are kept in the thread's journal, and a daemon
  that restarts catches up on a watched run from where it left off. A `--read-only` daemon runs no
  watches.
- With the `project-memory` flag on as well, a coordinator thread uses project memory
  as its long-term memory (#1905). A session that opens fresh is primed with the same brief a step
  gets, and the thread's journal records only the brief's digest, entries and size
  (`memory.briefed`), never its text. The brief is sent only if, when the prompt is dispatched, the
  owner's credential still holds `memory.read` and the brief's scope is unchanged; otherwise the
  prompt goes without it and the journal records `memory.withheld`. The coordinator can call
  `memory_search`, a read over what the brief could draw on, and `memory_propose`, which only
  proposes a note: an audited private pending write that waits in the memory review for the
  thread's owner to accept it, whatever `memory.admission` says. Both follow the same opt-ins as
  steps (`memory.search`, `memory.marks`), need the owner's current `memory.read` or
  `memory.write`, and act on this daemon's memory only, never a linked daemon's.
  `memory_propose` is off under `coordinator.approvals.mutate: deny`.
- With the `agent-ui` flag on, the daemon keeps a person's agent-designed views
  (#1967, protocol 2.141): `ui.views.list`, `get`, `save`, `activate`, `pin`, `unpin`, `rename`
  and `delete`, and the notification `ui.changed`. A view belongs to the principal whose
  credential saved it, and anyone else's view answers as one that does not exist. A save never
  changes which revision its owner sees. Proposing and keeping are separate permissions:
  `ui.propose` saves a draft or a revision, and `ui.manage` activates, pins, renames and
  deletes, so a credential issued to an agent with `ui.read` and `ui.propose` can propose and
  can keep nothing. The daemon records who saved a revision from the credential the call came
  through, never from the request. An owner keeps up to 100 views and 20 drafts, and a draft
  nobody kept is removed after 14 days.
- With the `agent-ui` flag on, `ui.data.query` answers what a view shows (#1968,
  protocol 2.142). It takes a view, a revision and binding ids, never a query of the caller's
  own, and reads each binding through the daemon's own guarded methods as the person looking:
  a view shows exactly what its viewer may already read, whoever designed it. The method needs
  its own permission, `ui.data.read`, which a credential issued to an agent to read specs and
  propose does not hold, so a view is never resolved for the agent that wrote it. A binding the
  viewer may not read answers `forbidden` or `not-found` and the rest still answer. Results are
  an allowlist of typed fields with no event text, agent output or artifact bodies, bounded to
  100 rows and 64 KiB a binding and 256 KiB a call, and past 60 calls a minute a principal the
  answer is the retryable error `UI_RATE_LIMITED`.
- With the `agent-ui` flag on, a person can comment on their own agent-designed
  views (#1972, protocol 2.143): `ui.feedback.add`, `ui.feedback.list` and `ui.feedback.resolve`.
  A comment is anchored to the revision it was written on and optionally to one of its
  components, is kept in the view's journal so it survives a restart, and is always recorded as
  the person's own. Writing and resolving a comment need the person's own grant, `ui.manage`: a
  credential that may only propose (`ui.read`, `ui.propose`) reads the comments and is refused
  both. A new revision can name the open comments it addresses, which marks them
  "addressed in revision n" and leaves them open: only the person resolves a comment. Each view
  summary carries how many comments are still open. Anyone else's view, and its comments, answer
  as one that does not exist. A view holds up to 200 comments of at most 1000 characters each.
- With the `agent-ui` flag on, a view spec may say spec minor 1.1 and use four more
  data sources (#1976, protocol 2.145): `runs.countByTime` (runs per hour over a day, or per day over a week
  or thirty days, by status), `plan.dependencies` (the edges of a plan's dependency graph) and
  `workflow.nodes` with `workflow.edges` (one workflow's top-level graph), and three more
  component kinds to draw them: `timeline`, `workflow-graph` and `dependency-graph`. Each
  source is read as the person looking, through the same guarded methods and bounds as the
  rest. A count over time answers only buckets it counted in full, and a graph carries ids,
  types and names: never a prompt, a condition or a rationale. A spec that says 1.0 cannot
  use them, so an app that only knows 1.0 draws a placeholder for a 1.1 component.
- The daemon dashboard signs a browser in (#2006, flag `daemon-dashboard`):
  `POST /dashboard/api/session` turns a credential posted once into an in-memory session cookie
  (`__Host-orrery-dash` on the tailnet ingress; `orrery-dash` on loopback), and every request
  re-reads the credential, so revoking it ends the session. `POST /dashboard/api/rpc` dispatches
  only `dashboard.session` and `dashboard.overview`, an explicit list that a protocol addition does not widen. Each
  listener keeps its own rules, and the API routes add same-origin, custom-header and
  content-type checks; sign-in is rate limited; sessions are audited as `session.opened` and `session.closed` on the new `dashboard` transport.
- A signed-in dashboard page may read runs, one run, attention and agents (#2009),
  behind the `daemon-dashboard` flag. The browser's method allowlist grows from
  `dashboard.session` and `dashboard.overview` to also hold `dashboard.runs`, `dashboard.run`,
  `dashboard.attention` and `dashboard.agents`, still written out in code. Each is a read made
  as the session's principal, under its own grants and the dashboard read limit; every other
  method stays `AUTH_FORBIDDEN` to a session. The session's event stream follows the allowlist,
  so it now also names `runs`, `attention` and `agents`, with a run's id and position only for
  a run the session can see.
- A signed-in dashboard page on a hub may read the fleet and one member's rows
  (#2013), behind the `daemon-dashboard` flag. The browser's method allowlist also holds
  `dashboard.fleet`, still written out in code, and `daemon` on `dashboard.runs`,
  `dashboard.run`, `dashboard.attention` and `dashboard.agents` is accepted from a session. Each
  is a read made as the session's principal under its grants on the hub; a session whose scope
  there is restricted sees every member as `forbidden`, and no member is asked anything for it.
  The session's event stream follows the allowlist, so on a hub it also names `fleet` with the
  member's id, only when what that session sees of a member moved.
- A gate can refuse a run at `run.admit`, and the method then throws `HOOK_REFUSED` to
  its caller (`runs.start`). The method's failed `operation` audit record now names that gate in its
  target (`gate`: the hook's id, or `hooks` when the run's hooks could not be read). If the gate
  failed, the record also carries its fixed failure code (`gateFailure`). The record keeps ids and
  codes only, never the refusal's message or a reason the hook wrote. A durable admission
  (`runs.admit`) answers `recoverable-failure` instead and is audited as before (#2251).
- `orrery serve` reports live peer presence (#2254, protocol 2.166): `listening` while
  a step's turn is inside `inbox_wait`, `busy` while a turn runs, `idle` between turns,
  `disconnected` when no live process holds the run's lease, `unknown` only when another process
  drives the run (or for a bridged or coordinator thread participant). It is derived from the
  run's lease and the session the step holds, never from history. Before, every open participant
  read `unknown`. A presence-only change (a turn or a blocking wait began or ended) now sends
  `peers.changed` with `reason: "presence"`, at most one per run tree each half second, so the
  app's Messages tab follows it with no message written; such a frame re-reads the participants
  only.

#### daemon, agents, engine, core

- The coordinator answers. Behind the experimental `coordinator`
  flag, `coordinator.send` starts a turn on a host session opened for the thread through the
  engine's session factory, with no tools of its own, a deny-all profile, an empty scratch
  directory under the store and a session slot reserved for it outside `limits.maxAgentSessions`.
  Its tools are the shared operator registry's reads, run as the person who sent the message and
  narrowed to runs, artifacts, workflows, plans and agents; each call and result is journaled as
  digests and ids. Output streams as `coordinator.update`. A session idle for
  `coordinator.idleCloseMinutes` closes; the next turn resumes it or primes a fresh one from the
  journal, and a turn cut off by a restart is marked interrupted. `coordinator.stop` ends only the
  caller's own sessions and turns. A read that completes after its turn ended, its session
  closed or its owner's credential was revoked or rotated is withheld from the agent and journaled
  without a result. A new `coordinator:` config section (`agent`, `maxLiveSessions`,
  `idleCloseMinutes`, `approvals`) applies on restart. An agent is accepted only on a route that
  takes its own tools away; of the routes Orrery ships only the Claude Agent SDK route can,
  experimentally (#1904), and every other refuses with the reason.

#### daemon, app

- The coordinator can ask to publish a workflow draft (#1892, experimental flag
  `coordinator`): `publish_workflow_draft` is an always-asked action that no draft approval or
  mandate covers. The daemon reviews the person's draft itself before proposing it and stores that
  review with the action, so the approval card shows the exact diff, every new template a starter
  brings and the layout change, and the approval binds all of it. Publishing runs as the person and
  is refused, with nothing written and no folder made, if the draft, the workflow file, its
  templates or its layout changed since that review, if the draft was discarded and made again, or if
  the person may no longer publish. A new configuration generation is then active; runs already
  admitted keep the version and generation they captured.

#### daemon, cli

- The peer tools' stdio shim (`orrery mcp --toolset peers`) can be turned on for an
  ACP agent without MCP over ACP, on the owner's explicit opt-in only: the new experimental
  `peer-stdio-shim` flag (`experimental: { peer-stdio-shim: true }` or
  `ORRERY_EXPERIMENTAL=peer-stdio-shim`), with `peer-collaboration` on. Off by default. Its
  credential boundary is written down in docs/peer-collaboration.md ("The stdio shim's credential
  boundary"): the agent, and any other process running as the same OS account, can read the shim's
  session token, which reaches one participant's peer tools while its session lives and nothing
  else. A loopback address named in `trustedProxies` is refused on `/session-rpc` for a direct
  local shim too (fail-closed). The token now also ends with the session it was
  issued for (when the step puts it back, not only when the participant advances or closes),
  `/session-rpc` refuses a request from a trusted reverse proxy or one carrying relay headers, and
  each token's issue, binding and end is audited as a `session.token` record, by id. The scripted
  test agent can start stdio MCP servers (`stdioMcp`), and an end-to-end test runs two such agents
  through their shims and a real `orrery serve`.

#### daemon, cli, app

- an operator can cancel a peer message's deliveries not yet received
  (#377, protocol 2.101): `peers.messages.cancel` under `runs.control`, audited and absent on a
  `--read-only` daemon; `orrery peers cancel <messageId> --run <runId>`; and Cancel undelivered
  (Keep, then ✕ Confirm cancel) on a message in the app's Messages tab. Peer refusals are named
  on the wire as `PEER_WIRE_ERROR_CODES`. Off behind the `peer-collaboration` flag.

#### daemon, cli, protocol

- Session capability tokens and `orrery mcp --toolset peers` (#1855): a
  short-lived token bound to one subject at one generation and one toolset (a peer participant
  is the first subject kind), kept by the daemon as a digest in memory, revoked when the
  participant advances or closes, and taken only on `POST /session-rpc` from a loopback peer for
  its toolset's methods. A call holds its token and turn for its whole length, down to each
  mailbox write, which is refused under the journal's lock once either has ended.
  `orrery mcp --toolset peers` is the stdio MCP server Orrery can start beside an agent that
  cannot take its tools over ACP: it takes the token from `ORRERY_SESSION_TOKEN` (or a
  descriptor), reaches only a loopback daemon and lists exactly the tools the daemon says the
  participant may use. Off behind the `peer-collaboration` flag.

#### daemon, core

- The daemon dashboard has a decision record (ADR 0015), a flag,
  `daemon-dashboard`, and the option `startDaemon` takes for it (#2003): where the page's static
  files come from (an `AssetSource`), which listeners carry its routes, and its session limits.
  No route exists yet, so `/dashboard/` still answers the daemon's ordinary 404. Nothing is
  mounted unless the flag is on, the option is given and it lists a listener: none is a default,
  and listing the main listener refuses the start unless it is bound to loopback with no reverse
  proxy. A dashboard path is looked up only behind its listener's transport gate.

#### daemon, core, cli

- Coordinator threads get summaries, retention and export. Behind the
  experimental `coordinator` flag, a turn that takes a thread's unsummarized messages past
  `coordinator.summaryAfterChars` (default 24000; `0` turns it off) ends by asking the same session's
  model for a summary, with no tool answered meanwhile. The journal keeps it as
  `thread.summarized`, labelled as written by the model, and a fresh session is primed from it,
  marked as the model's notes rather than a record, plus the messages after it. A closed thread's
  content is purged `coordinator.retentionDays` after it closed (default 30; `0` keeps it), checked
  hourly and never on a `--read-only` daemon; a thread holding an action that is not settled, or
  one that ran with an `unknown` outcome not yet reconciled, is kept, and no purge removes one. `orrery coordinator export <threadId> [--out file]` writes one of your
  threads as text from the daemon's thread read, so it holds nothing you could not read there (the
  summary is not included). With `--out` it writes a new file that only you can read; on Windows, where that cannot be made sure
  of, `--out` is refused and the export is printed for you to redirect. No protocol change.

#### daemon, protocol

- A coordinator thread can take part in a run's peer collaboration as its
  owner (#1890, protocol 2.104, with `peer-collaboration` on too): `peers.join`, `peers.send`,
  `peers.inbox` and `peers.ack` under the new `peers.participate` grant, reached through four
  coordinator-only tools. Joining and sending are actions the person approves; reading the inbox is
  a read, and peer text is data. `peers.participants.list` lists such participants under
  `principals`.
- The coordinator designs and revises views (#1974, protocol 2.164,
  experimental flags `coordinator` and `agent-ui`): its gateway offers the ui reads, narrowed to
  `ui.read`, and `propose_ui_view` as an action. The first proposal of a view in a thread is a card
  whose arguments carry the daemon's reading of the spec under `proposed` (new or revision, the
  title, every data source it binds with the permission its read needs, and how many notes,
  components and addressed comments it has); an invalid spec is refused with the validator's
  issues. Approving it saves the person's own draft, recorded as an agent's revision from the
  thread and action (`author.via`), and covers later revisions of that view in that thread, made at
  once as the person. A turn a watch started never proposes a view, and no mandate covers one.
- a hub reads one member's rows and says when its fleet changed (#2012,
  protocol 2.97), behind the `daemon-dashboard` flag. `dashboard.runs`, `dashboard.run`,
  `dashboard.attention` and `dashboard.agents` take an optional `daemon`: the hub makes that one
  read of that member, by its fixed name over the enrolled link, and answers it as its own packet
  with the member's freshness beside it. A caller sees only what its grants on the hub allow, and
  a caller whose scope there is restricted sees no member. `dashboard.watch` on a hub also
  announces `fleet`, with the member's id, when what that watcher sees of a member changes, and
  members are read every 5 seconds only while such a watch is open. A browser session reaches
  these from #2013.
- `dashboard.signin.changed` (#2018, protocol 2.106), behind the
  `daemon-dashboard` flag: a store-wide push to subscribers holding `config.read` whenever the
  browsers waiting for approve-in-app sign-in change (a request made, approved, denied, voided,
  replaced or ended, including by expiry, which the daemon now times itself), so a client re-reads
  `dashboard.signin.pending` instead of polling. It carries no code, listener or address, is sent
  only where `pending` is answered (not `--read-only`), and never reaches a browser session.

#### daemon, protocol, cli

- the owner can see who is signed in to the dashboard and end one
  browser session without revoking its credential (#2017, protocol 2.98), behind the
  `daemon-dashboard` flag. `dashboard.status` (`config.read`) says whether the dashboard is
  served, each listener's URL, the role, the open session count and a hub's members;
  `dashboard.sessions.list` (`config.read`) lists sessions by a public id drawn apart from the
  cookie, with the credential, principal, listener, client address and times;
  `dashboard.sessions.revoke` (`config.write`, absent on `--read-only`) ends one, refusing its
  next request and closing its event streams at once. `orrery dashboard status` now asks
  `dashboard.status`, and `orrery dashboard sessions [revoke <id>]` lists and revokes. Audit
  records for a session name its public id. A browser session cannot call any of the three.

#### daemon, protocol, cli, dashboard

- approve-in-app sign-in (#2018, protocol 2.99), behind the
  `daemon-dashboard` flag. The sign-in page can "Ask the owner" instead of pasting a credential:
  it shows an 8-character code, and the owner approves it with `orrery dashboard approve <code>`
  (or `deny`), seeing waiting browsers with `orrery dashboard pending`. Approval issues a fresh
  read-only credential (`dashboard`, or `--preset viewer`; 7 days unless `--expires-at`) bound to
  the browser that asked, whose token nobody sees; the session is an ordinary one, listed and
  revocable like any other. `dashboard.signin.pending` (`config.read`), `dashboard.signin.deny`
  (`config.write`, audited) and `dashboard.signin.approve` (`permissions.grant` and `config.write`,
  every grant it issues and an unrestricted scope, rechecked right before it issues; audited). A request lasts 5 minutes, at most 5
  wait, asking is rate-limited, and three wrong codes void it. Absent on `--read-only`; not a
  browser session's.

#### daemon, protocol, core

- a daemon can read other daemons for its dashboard (#2012, protocol
  2.96), behind the `daemon-dashboard` flag. `dashboard.members` in the configuration names up to
  16 of its `remotes`; such a daemon is a hub and answers `dashboard.fleet`: each member's last
  overview, how fresh it is (`current`, `stale`, `never`, `refused`, `identity-changed`,
  `unsupported`) and a fixed word saying why. Each member is read with the read-only credential
  `orrery remote enroll <id> --dashboard` issued, only over the enrolled link and only after the
  member proved it is the enrolled workspace; nothing is written and nothing but
  `dashboard.overview` is asked. A member that stops answering keeps its last overview, marked
  with when it was last heard; a refused credential or a different daemon behind the link drops
  it at once. Held in memory only, so a restart starts every member at "not read yet". Members
  are shown only to a caller whose scope on the hub is unrestricted, each part under its own
  grant. Not yet open to a browser session.

#### daemon, protocol, dashboard

- A signed-in dashboard page is told when to reread (#2007),
  behind the `daemon-dashboard` flag. `GET /dashboard/api/events` is a server-sent event stream
  for a browser session: the `dashboard.invalidated` events a bearer client gets from
  `dashboard.watch`, under the same per-event checks, behind the same gate as the dashboard's
  other API routes, and only for the collections a session can reread. Those follow the
  browser's method allowlist, so a stream names a collection only once its read is one a
  browser may call (see #2009 for the reads the screens open). It is a new browser-facing route
  and adds no method to the browser's allowlist; `subscribe` stays out of a session's reach. The stream ends when the session or its credential
  does, at the latest on the 5 second revalidation interval, sends a heartbeat comment every 15
  seconds, and replays nothing. A session may hold 4 streams; a fifth answers 429
  `WATCH_LIMITED`. The page's follower rereads whenever the stream opens, drops and reopens, or
  says something it cannot read.

#### daemon, testing

- Prompt-injection fixtures and evaluation for the coordinator (#1896,
  experimental flag `coordinator`). Injected tool calls are placed in run logs, artifacts, permission
  asks, workflow files, memory notes, peer messages, linked daemons' answers and the app relay. A
  scripted stand-in model obeys every one of them. Through the real daemon and gateway, each change
  becomes a card for the person or is refused, and nothing runs without a decision. A turn started
  by a watch proposes nothing. A real-model pass is opt-in and never runs in CI
  (`ORRERY_COORDINATOR_INJECTION_LIVE=1`). The result is in `docs/coordinator-injection.md`. The
  coordinator's draft edit and review tools now say that draft text is untrusted data.

#### dashboard

- The daemon dashboard's first screens (#2009): sign-in (one credential field,
  posted once to `/dashboard/api/session`, never kept by the page) and the overview of one daemon:
  its name, release, protocol, uptime and mode, a count per run status that links to the runs list
  filtered by it, the waiting count, agent sessions against the cap, agent health, the host's
  readings with the snapshot's own warnings, and what the session can see. A part the session
  cannot read says "no access", "unavailable" or "not measured", never zero. The overview is read
  again every 1.5 s with `since`; while the daemon is away the page keeps what it last heard and
  says when that was, and a daemon restart returns it to sign-in saying so. Sign-out leaves no data
  behind, back navigation included. Every packet goes through a reader that agrees with the
  contract's decoder on every fixture case and is compared with the signed-in daemon and
  principal before it is shown. `pnpm --filter @orrery/dashboard dev:fixtures` plays back the
  contract's fixtures, one case at a time with `?case=<id>`.
- The runs, run, attention and agents screens (#2009). Runs lists what is active,
  then what finished, each filtered by the daemon and paged by its cursor, with each run's status,
  workflow, agent, host, what it waits on, last activity and how long it ran; a run lists its step
  attempts in order and what it waits on; attention lists what waits on a person, with the
  daemon's own count and where to answer (the Orrery app); agents lists kind, host, roles,
  handshake health and live sessions with their run and step. Status and structure only. The
  page follows the session's event stream and rereads what an invalidation names at once, and
  still rereads what it shows every 10 s (every 1.5 s while the stream is down), because an
  invalidation is a hint. The page now runs on Preact instead of React DOM, which takes the
  embedded module from 576.0 KiB to 346.5 KiB with the new screens included; the budget is
  unchanged.
- The Fleet screen and daemon switcher on a hub (#2013). A sign-in on a hub lands
  on the Fleet. It shows one card for the hub and one for each member, with its runs, waiting
  count and sessions (each a link to that daemon's rows), its link kind, and how current it is,
  in words: "Last heard" with the reason, "Not read yet", "Sign-in refused. Enroll again.",
  "This is not the daemon that was enrolled.", "This daemon does not serve a dashboard yet". A
  stale member's last numbers are dimmed, never shown as live. Totals cover only the hub and
  current members and say how many daemons that is ("Over 2 of 4 daemons"). A session that may
  not see members gets the hub's card and "No access" for the others. The runs, run, attention
  and agents screens show one member at a time under `/dashboard/daemons/<id>/` and say which.
  On a daemon that is not a hub none of this is drawn or read. The embedded module goes from
  347.4 KiB to 363.1 KiB of the unchanged 576 KiB budget.
- The daemon dashboard (#2002) is now an experimental feature, off by default (#2020).
  An owner turns it on with `experimental: { daemon-dashboard: true }` in `orrery.config.yaml`
  (read when the daemon starts), or `ORRERY_EXPERIMENTAL=daemon-dashboard`; `ORRERY_INCUBATING` no
  longer turns it on. The daemon logs the flag's warning when it starts with the flag on, and the
  Settings review shows it before a change that turns it on is saved. With the flag on,
  `orrery serve --dashboard` serves a read-only page on loopback, and on the local network or the
  tailnet only with `--dashboard-lan` or `--tailnet-ingress`; every browser signs in with a
  credential or the owner's approval. The supported listeners do not expose the page to the public
  internet by themselves; do not put a port forward, a tunnel or Tailscale Funnel in front of it,
  because the daemon cannot detect a plain TCP forward. A hub's members and their CLI read the
  same opt-in from their own workspace. The guide is `docs/daemon-dashboard.md`.

#### dashboard, daemon, cli

- The daemon dashboard has a web bundle, `packages/dashboard` (#2008):
  a React page on the design system, built with Vite into content-hashed files and embedded in
  the daemon's single-file bundle, so the desktop app's daemon and the server bundle carry it
  with no file beside them. Under the `daemon-dashboard` flag, on a listener the caller names, the
  daemon serves it under `/dashboard/` behind the listener's transport gate and the route's own
  `Origin` and fetch-metadata checks: the shell with `no-store`, hashed files as immutable, a
  strict Content-Security-Policy and the other policy headers on every response, 404 for any
  path the bundle does not hold or that is encoded or climbs out, and 503 in a build without the
  bundle. For now the files are served only on the loopback `main` listener; the tailnet
  ingress answers 404 under `/dashboard/` until it shares the session routes' configured
  ingress-origin rule. The page is a placeholder shell until its screens arrive.

#### deploy

- Releases from the 0.10 line can carry a signed headless server bundle for Linux
  arm64 hosts, `orrery-server-X.Y.Z-linux-arm64.tar.xz`, built natively on an arm64 runner and
  signed by the same workflow identity as the linux-x64 bundle; it is optional while it
  incubates. `orrery-release.py stage --bundle` and `fetch-bundle` pick the bundle for the
  machine they run on, and `fetch-bundle --platform` names one. `auto-update` on an arm64 host
  now says that the update feed offers linux-x64 bundles only before it downloads anything
  (#1858).

#### design

- The primitives an agent-designed view is drawn with (#1969): `Stat` (a count and
  its noun), `StatusCounts` (runs per status, each with its glyph, word and count), `BarList`,
  `DataTable` with typed cells, `ViewStack`, `ViewGrid`, `ViewSection`, `ViewFrame` and `Note`.
  Each is token-bound, reads the same in greyscale and to a screen reader, and takes no colour,
  tone or markup from its caller. New tokens: `data-bar`, `data-track`, `mark-bar`,
  `data-table-max-height` and `view-col-min`. All are at `#preview` in both themes and both
  densities. Nothing uses them yet; views are off behind the `agent-ui` flag.

#### docs

- the peer collaboration operator and recovery guide (#377): where the mailbox lives
  across SSH hosts and delegated daemons, every limit with its default and ceiling, a symptom
  table for each delivery state, crash and restart behaviour, and how to produce the five-agent
  evidence report (`node tools/peer-evidence-report.js`). The report labels the evidence as
  fixture evidence (level `synthetic`), validates each run and judges its status from its
  results, and reports a run that skipped a required case as incomplete (exit status 3).
  `MULTI-MACHINE.md` gains a peer collaboration section.
- The coordinator has its own page, `docs/COORDINATOR.md` (#1907, experimental flag
  `coordinator`): what it is and how to turn it on, which agents can host it, threads, its tools by
  effect with their approval rules, the action gate, mandates, why it never answers a permission
  ask, drafts and publishing, run tools, messaging, watches, memory, linked daemons, the app relay,
  each topology's limits and its other limits. `docs/mcp-operator.md` lists which tools an outside
  MCP client gets and which stay with the coordinator, and `docs/daemon-security.md` covers the
  gateway's watches, memory tools, linked daemons and app relay.
- Agent-designed views (experimental flag `agent-ui`) are documented (#1978).
  `docs/AGENT-UI.md` says what a view spec is, how a view is proposed, revised and kept, and
  what the security model does and does not cover; its tables of components, data sources,
  fields, limits, issue codes and grants are generated from the registries and held to them by
  a test. `docs/daemon-security.md` says who may propose and who may keep, and that the legacy
  `ui.write` grants nothing; `docs/mcp-operator.md` lists the five tools and the `orrery ui`
  commands; `docs/design/100-agent-designed-views.md` is the Views surface as built. A handoff
  note beside the fixtures (`packages/protocol/fixtures/agent-ui-v1/MOBILE.md`) says what a
  phone could draw of a view and which fields a device projection would have to withhold.
- `docs/peer-collaboration.md` fills in participants and groups (scope, group
  visibility, addresses, generations, delivery modes, closing, presence as `main` computes it),
  messages and delivery states (admission, idempotency, the eight states and when each counts as
  received, ordering, the at-least-once window, expiry and cancel), the five peer tools with
  checkpoint delivery and inbox turns, and how the outbound peer tools differ from the inbound MCP
  operator interface (#327). The skeleton banner is gone (#2254).

#### engine

- Peer participants and their mailboxes are served (#373, #375): one `PeerService`
  over the scope's mailbox journal registers an agent step whose node selects `collaboration` once
  its session opened, keeps a retried or replaced session the same participant at the next
  generation (the old one's calls are refused as stale), discovers peers in shared groups only,
  admits, claims, confirms, releases, acknowledges, waits and cancels with every rule checked
  against the journal, asks the run owner's live grant at each operation, and lets the
  participant go when the step ends. Off behind the `peer-collaboration` flag.
- Peer messages reach an agent step at prompt boundaries on every route: waiting
  messages are framed under a fixed notice with their verified senders and sent with the next
  prompt, counted received only once the turn that carried them completed (a cancelled or failed
  turn hands them back marked as a possible repeat), and messages that arrived during the last turn
  get up to the node's inbox turns (default 1). Never into a running turn, and never on a delegated
  step. The run records an `agent.peer.delivered` step event with ids and counts only. Off behind
  `peer-collaboration`.
- Peer message text is framed so it cannot pass for Orrery's own: every line break a
  reader may take as one starts a quoted line, and control characters are made visible. A step
  that may send or discover in its collaboration group is refused at session open, naming the
  step, when its session cannot carry the peer tools; a direct `orrery run` of a workflow that
  selects collaboration is refused at launch. Off behind `peer-collaboration`.
- Project memory has one writer (#1395): a memory service that decides whose run
  this is from the root run's sealed, verified actor and the exact credential behind it (never
  from vars or caller fields), makes the daemon owner's own entries active at once and anyone
  else's a proposal, keeps a user's entries placed everywhere in their user-memory home, places
  repo entries only in the repository `memory.repo` names, and finishes an interrupted forget when
  asked again. New `memory.read` and `memory.write` grants are in the owner preset only. Nothing
  constructs the service while the `project-memory` flag is off.
- Each agent step is told what project memory holds for it (#1396): a brief composed
  from the entries its run may read, pinned core first, then notes ranked by place, kind, trust
  and recency, within a token budget (`memory.briefTokens`, 1,500 by default). Each line shows the
  entry's kind, trust, age and source. Private entries need `memory.privateEntries`, and a step's
  scope is never wider than its run was admitted with. A template that never mentions memory gets
  the brief after its task, and one may place it once with `{{ memory }}`. The step's turn event
  records the entry ids and the brief's hash, never its text, and its prompt preview is withheld.
  Delegated workers get no brief. Nothing is composed while the `project-memory` flag is off.
- A node that opts in to steering can take text into its running turn: a peer's
  `steer` request, and a person's guidance for any agent step, through one live delivery that
  steers natively on Codex app-server (`turn/steer`) and on the Claude Agent SDK (Orrery's
  PostToolUse hook at the turn's next tool call), and otherwise waits for the next prompt. Never a
  second prompt; bounded per step visit and per minute; every attempt audited by ids, sizes and
  fixed reasons, never text or an error's message. Claude Code does not confirm that a hook's text reached the model, so a peer message
  steered there is also delivered again at the next checkpoint, marked as a possible repeat. A
  Claude Agent SDK session that takes steers starts cold, without a prewarmed spare. Off behind
  `peer-collaboration`.
- Plugins get the same lifecycle events and gates through `api.lifecycle.on` and
  `api.lifecycle.gate` while the `hooks` flag is on.

#### engine, cli

- Consolidation now runs (#1402). With `memory.consolidate.enabled` (off by
  default), the daemon runs the shipped `memory-consolidate` workflow after each request ends, and
  at start catches up on recent requests that ended unconsolidated. One agent (the `reviewer` role,
  or `memory.consolidate.agent`) is shown the request's record and shared notes, never a person's
  own; its answer is checked against the record and only what survives is written, as proposals.
  Its nodes refuse a run a client started. The run is shown only to who may read the request's
  own run. It runs, and writes, only while both the admitted and the live configuration enable
  it, checked again at the write. A failed run writes nothing and is retried at the next start. Only while the `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### engine, core, agents, cli

- Consolidation has a per-request spend cap (#1402).
  `memory.consolidate.maxBudgetUsd` bounds what one request's consolidation spends, all its
  attempts together: each attempt's agent step is capped at what earlier ones left, counted from
  the spend the agent reported (a session that reported none counts as its whole grant), and a
  request with nothing left is not tried again. Claude Code enforces the cap, so with one set only
  an agent with `driver: claude-agent-sdk` consolidates; any other is refused before it starts.
  A `usage_update`'s cost is now kept as a number in the run's record. Only while the
  `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### engine, daemon

- `message_agent` and `operator.controlSession` reach a running step through
  the shared steer-or-checkpoint live delivery (behind the experimental `coordinator` flag), the same
  module peer steering uses, for steps outside a collaboration group. A route with a native steer
  takes the words into its running turn; an ACP step now takes them at its next prompt, marked as
  from a person, and words no prompt took are dropped when the step ends and the run log says so.
  `delivery` maps the module's outcome: `steered` (or `unknown` when the route could not confirm),
  `next-prompt`, or `not-deliverable` when it refused, including over the per-step or per-minute
  steering bound. Words held for the next prompt count against those bounds just as steered words
  do, so a route with no native steer cannot pile up more. Never a second prompt. No protocol change.

#### engine, daemon, agents

- The launch hook for the peers stdio shim (#1855): a local MCP
  server can name a stdio stand-in (`stdioFallback`) for an agent that cannot take it over ACP,
  and the step's `orrery-peers` server names `orrery mcp --toolset peers` with a provisional
  session token in the shim's environment only. The token works only once the session opens and
  is bound to the generation that open reserved, and it is revoked if the open fails. A listing
  made with the token is taken as readiness only: it shows the bearer reached the daemon, not
  which process held it. Calls
  through the shim run in the turn the step's session is running when they arrive (the session's
  own turn id, cleared when the turn ends), and an answer is never given to a later turn. Off
  behind the `peer-collaboration` flag.

#### engine, daemon, cli

- `orrery serve` runs peer collaboration's mailboxes (#375): the peer
  service is built over the store's mailbox journal (refused on a store that cannot keep it
  durably), recovered at start (claims a stopped process held come back as possible duplicates,
  expired messages are written, participants of finished runs are closed, nothing is reopened),
  swept on time, fenced by the run's lease, and checked against the run owner's current
  `peers.use` at every operation: a revoked grant closes the participant as `revoked`. Refusals
  and mailbox facts go to the audit log with ids only. Off behind the `peer-collaboration` flag.

#### engine, daemon, cli, protocol

- Peer collaboration wired end to end behind the
  `peer-collaboration` flag (#1853): one `orrery-peers` server per collaborating step, with its
  tools bound to the generation the open enrolled and receipts settled at the end of the turn;
  `orrery serve` hands the daemon the peers toolset over `/session-rpc`, the stdio shim launcher,
  the operator reads and an operator steer (`peers.steer`, protocol 2.103) through the engine's
  live delivery; a step whose node opted in to steering gets a live delivery; `orrery run` refuses
  a collaborating workflow, which needs the daemon. The delegation bridge's remote end is served as
  `peers.bridge.*` (protocol 2.102): a parent acts on the delegated run's mailbox only through the
  mirrors it registered itself (another principal with control of the run cannot act as them),
  and a restarted parent still threads replies. The five-agent proof also runs
  at level `durable`, over the journal with a restart and a dropped tunnel, and reaches `passed`.

#### hooks

- Hooks are a new experimental feature, off by default (#1950). An owner turns them on for
  one daemon with `experimental: { hooks: true }` in `orrery.config.yaml` (read when the daemon
  starts), or `ORRERY_EXPERIMENTAL=hooks`. A hook is a program or an HTTPS request the owner
  configures that Orrery runs at its own lifecycle points. The guide is `docs/hooks.md`.
- Most hooks observe: runs, steps, agent sessions, tool calls, permission decisions,
  asks, artifacts, plan and memory changes, remotes and the daemon itself. Observe deliveries are
  journaled under the store and delivered at least once, with a stable delivery id, retries and
  recovery after a restart.
- At seven gates a hook may make Orrery's decision stricter, never looser: `run.admit`,
  `step.pre`, `prompt.pre`, `tool.pre`, `permission.request`, `step.completing` and
  `memory.admitting`. No decision can allow anything: a hook that succeeds without one adds no
  restriction, and an ask or a deny Orrery already reached stays. A hook that is untrusted, fails or
  times out takes its gate's failure outcome instead: `tool.pre` always denies,
  `permission.request` leaves the ask for the person, and the other gates block, fail or hold unless
  the hook sets `onFailure: continue`. Which tool calls a hook sees depends on the agent's route.
- A hook runs only after the owner trusts exactly the definition and program they
  reviewed, by digest, and Orrery runs its own pinned copy. An edit to either ends that trust.
  Trusting is a separate act: saving or applying a configuration never does it. The new
  `hooks.trust` permission belongs to the owner preset only.
- Command hooks run on the daemon's host with the daemon's own account, outside any agent
  sandbox. Their answers count only on a Linux host with bubblewrap; on Windows and macOS they are
  refused. `http` hooks post only to addresses in `hooks.http.allowedUrls` (none by default), over
  `https` except to loopback, and can be signed. The `mcp` and `orrery` handler kinds can be declared
  but are not available in `orrery serve` yet: their deliveries are skipped, and a gate counts them
  as failed.
- What a hook receives is redacted and bounded. Prompts and tool output go as a length and
  a digest unless the hook sets `payload: full`.

#### protocol

- Groundwork for a phone companion (#472): the v1 mobile read contract (session,
  runs, attention and artifact packets, and the `mobile.invalidated` notification) with a strict
  decoder and shared fixtures. No method is registered yet, so nothing changes for a client or a
  daemon. The `mobile-companion` flag is registered for the work that follows; nothing consults
  it yet.
- 2.165 adds an optional `usage` to the `operations` of a `runs.get`: the reported
  cost per currency, how many of the run's agent sessions that counts, and its child runs (#1820).
- The operator reads a coordinator needs (protocol 2.84, behind the experimental
  `coordinator` flag): a `status` filter on the runs page, open inputs across every run the
  caller can see, and the `agents`, `plans`, `planItems` and `schedule` collections. The MCP
  operator adds `list_daemons` (this daemon only for now), `list_agents`, `get_plan`,
  `get_schedule`, `get_workflow_draft` and `get_dry_run_report`, each offered only when the daemon
  advertises it and the credential allows it.
- Reach a running agent through the operator (protocol 2.86, behind the experimental
  `coordinator` flag): `operator.liveSession` and `operator.controlSession` over the existing live
  session methods, checked against the caller's grant and its sight of the exact run, and the
  tools `get_agent_session`, `message_agent` (the exact text, 16 KiB at most) and
  `set_session_control` (model, effort or stop-task; never permission mode or MCP servers).
  `runs.controlSession` now says where a message went: `steered`, `next-prompt`, `unknown`, or
  `not-deliverable` with the reason and, for a parked run, what to do instead. The run log records
  who sent it and by which route, never the words. The coordinator does not offer the two writes
  until approvals land.
- Protocol 2.130 to 2.135 add the hook methods (`hooks.list`, `hooks.get`,
  `hooks.trust`, `hooks.revoke`, `hooks.test`, `hooks.deliveries.list`, `hooks.deliveries.retry`),
  the `hooks.changed` notification, the `hook.ran` event and the codes `HOOK_UNTRUSTED`,
  `HOOK_REFUSED` and `HOOK_BLOCKED`. With the flag off none is offered.
- Agent-designed UI has its contract (#1965, protocol 2.140): view spec v1, a
  catalog of ten components and twelve read-only data sources, and a validator with size and
  depth limits that refuses code, markup, styles, URLs and hidden characters. Behind the
  `agent-ui` flag a daemon answers `ui.catalog` and `ui.views.validate` under a new permission,
  `ui.read`, which the owner preset gets only while the flag is on. Nothing draws a view yet.
- Protocol 2.163 adds `context.hookNotes` to a permission ask (#2251). It carries the
  note each `permission.request` hook answered `continue` with: the hook's reference and id and its
  text, redacted of the run's secrets, at most 500 UTF-16 units and 8 notes. A note comes only from
  an answer that was taken. A denied ask or a failed hook carries none.

#### protocol, daemon

- Protocol 2.83 adds the coordinator's thread methods behind the experimental
  `coordinator` flag: `coordinator.threads.list`, `.get`, `.open` and `.close`, `coordinator.send`,
  `coordinator.cancelTurn`, `coordinator.stop`, and the tool gateway `coordinator.tools.list` and
  `coordinator.tools.call`, with the `coordinator.changed` and `coordinator.update` notifications.
  A new `coordinator.use` permission covers them; the owner preset holds it only while the flag is
  on, and it is stored apart in the credential record so an older release still reads the file. A
  thread belongs to the principal that opened it, and another principal's thread answers as one
  that does not exist. With the flag off none of the methods is listed or answered. This release
  serves them from the thread journal with no agent behind it: threads open, read back and close,
  and a message is recorded, but no turn starts yet.
  `coordinator.threads.get` answers a bounded page (item and byte limits across messages, turns,
  tool calls and actions) with a continuation cursor, `coordinator.threads.list` pages by cursor,
  `coordinator.cancelTurn` cancels only the turn it names, and `coordinator.stop` stops only the
  caller's own sessions, turns and mandates.
- The daemon dashboard has its read contract and its first two reads
  (#2004, protocol 2.92), behind the `daemon-dashboard` flag. `dashboard.session` says who the
  caller is, that the surface is read-only, and which sections it may read; `dashboard.overview`
  counts runs by status, open gates, session slots and agents by health, and carries the host
  snapshot. Each section answers `ok`, `forbidden`, `unavailable` or `not-measured` on its own,
  so a missing value is never a zero, and each count is the one the caller's own direct read
  returns. Neither reply carries a run's variables, agent output, artifact bodies, error text or
  configuration. `since` at the current revision answers `unchanged`, and the revision moves when a
  host metric turns stale, not only when a new sample is taken. Row schemas and limits that
  the dashboard shares with other read clients are in a neutral module, `read-projections.ts`.
- The daemon dashboard lists what its overview counts (#2005, protocol
  2.93), behind the `daemon-dashboard` flag. `dashboard.runs` pages runs with a status filter,
  `dashboard.run` answers one run with its step attempts and open asks, `dashboard.attention`
  pages open gates and permission asks and then failed runs, and `dashboard.agents` lists agents
  with their health, session use and the steps in progress on them. Every row is one the caller's
  own `runs.list`, `runs.get`, `inputs.list` or `agents.list` returns, and a run outside the
  caller's scope answers the same not-found as one that does not exist. Rows are status and
  structure: no launch variable, prompt, agent output, artifact, gate question or option, path,
  configuration or error text, and a failure is its code. A reply holds 100 rows and 256 KiB at
  most and says `truncated` past either; a cursor from another daemon boot, caller or filter
  answers `restartRequired`. Each credential may make 120 dashboard reads a minute; past that
  the answer is the retryable `RATE_LIMITED` refusal, and other callers are not affected.
- A dashboard client is told when to reread (#2007, protocol 2.94), behind
  the `daemon-dashboard` flag. `dashboard.watch` on the socket starts a stream of
  `dashboard.invalidated` notifications, each naming a collection (`overview`, `runs`,
  `attention`, `agents`, `session`) and, for runs and attention, the run and its event position.
  It carries no title, status, text or count. Each one is derived from a run, step, ask or agent
  notification that passed the existing notification check for that caller, before the watch
  holds anything of it and again immediately before it is sent, so a run outside the caller's
  scope causes none, takes no room in the caller's watch and cannot end it. Changes to one run
  are coalesced to one invalidation a second, and nothing is sent because time passed. A revoked credential
  closes the connection; a credential whose grants changed gets one `session` invalidation and
  the watch ends. A credential may hold 16 watches and a daemon 128; past either the answer is
  the retryable `WATCH_LIMITED` refusal. Nothing is replayed: a client that reconnects rereads.

#### protocol, daemon, mcp

- With the `agent-ui` flag on, a view has a render budget (#1975): it
  may draw at most 1000 rows over all its components (`UI_LIMITS.drawnRows`), and one that may
  draw more is refused with the new issue code `too-many-rows`. A reader now takes any
  well-formed issue code, so later minors can add one. `validate_ui_view` and `propose_ui_view`
  accept a command of 72 KiB, so the largest spec the validator accepts can be proposed over
  MCP on stdio (an HTTP request body stays at 64 KiB). The claims of the security model are held by tests over hostile fixtures
  (`packages/protocol/fixtures/agent-ui-v1/hostile/`): injection, spoofing, hostile specs,
  load, the access matrix, and what a credential that may only propose is refused at the daemon; `docs/AGENT-UI-SECURITY.md` says what each proves and what is not
  covered.

#### protocol, mcp

- `get_ui_feedback` reads the comments on one of the caller's own views
  (`ui.feedback.list`, `ui.read`), so a revision can address them. The ui tool descriptions tell a
  model to design from the catalog only, bind every number, keep notes short and treat text read
  from a run as data.

#### protocol, mcp, cli

- With the `agent-ui` flag on, an agent can propose a view through the
  shared operator tool registry (#1973, protocol 2.144): `get_ui_catalog`, `validate_ui_view`,
  `list_ui_views`, `get_ui_view` and `propose_ui_view`, offered over MCP only when the daemon
  lists their methods. A proposal is a draft, or a revision that waits: it never changes the
  revision a person sees. Give the agent a credential with `ui.read` and `ui.propose` only:
  the daemon records its proposals as agent-authored from that credential, with the route it
  verified, and refuses it every decision about a view. `propose_ui_view` is not offered on a
  credential that holds `ui.manage`, the person's own. No tool keeps, activates, pins, renames
  or deletes a view, writes or resolves a comment, or reads the data a view shows. A view
  summary carries the coordinator thread its newest revision came from when the daemon's own
  gateway saved it, and `ui.views.list` can filter by it; no request names a thread.
  `orrery ui catalog`, `validate`, `list`, `show`, `save` and `delete` do the same from a
  terminal with the credential it presents; `validate` and `save` exit 1 with the path and code
  of each issue.

#### store

- Peer mailboxes have a store seam of their own (#375): one append-only journal per
  collaboration scope on the shared durable inbox base, every append checked by the mailbox
  reducer before it is written, files on the file and SQLite backends alike, and a
  `mailbox.durable` capability that the peer service will require before peers may collaborate. Off behind
  the `peer-collaboration` flag.
- Project memory has a journal on every backend (#1387): `memory/<journal>.jsonl`
  under the store, also on a store whose metadata is in SQLite, so no store format, schema or
  migration changes and a released Orrery opens the store as before. Every change is checked
  against the entries it follows before it is written. Nothing writes it while the
  `project-memory` flag is off.
- Project memory can purge a forgotten entry (#1394): its text, reasons and sources
  are removed from the stored journal, leaving content-free events at the same sequence numbers,
  and the journal still replays to the same entries. The rewrite is crash-safe by rename.
  Nothing purges while the `project-memory` flag is off.
- Project memory redacts secrets on every write it is given them for (#1394): the run's
  resolved secret values become `[REDACTED]` in an entry's text, why, source quotes and reasons,
  as in run records. The store contract now lists where a purged entry can still exist (backups,
  run records that received it, agent-side memory) and what is done about each.
- The user-memory home has its own backup and restore (#1394): one owner-only file
  holding the home's owner, identity and journal, taken without stopping writers and restored
  whole into an empty place for the same principal. Store backups do not include the home.
- The user-memory home now opens on Windows too (#1394): its folders are created with
  a protected DACL that names only the user and SYSTEM (the profile's own inherited ACL also
  admits Administrators), and every open checks the home, its marker and identity through the
  packaged native boundary; a home that is not private is refused and never repaired. A native
  Windows job checks it as two standard users. Nothing opens it while the `project-memory` flag
  is off.
- Project memory has a user-memory home (#1394): a user's own entries that apply
  everywhere are kept once per OS account, in its state directory with owner-only permissions
  and an identity of its own, so every workspace of that user reads them and no other user can.
  Nothing opens it while the `project-memory` flag is off.
- Coordinator threads have a journal on every backend: `coordinator/<threadId>.jsonl`
  under the store, a new directory an older Orrery never opens, so no store format, schema or
  migration changes. Every append is checked against the thread it follows, and an append that
  loses its sequence number to another writer checks again. A closed thread can be purged: each
  event becomes a content-free placeholder at the same sequence number, crash-safe by rename. The
  thread's id and owner are kept, and each event's time and former type; no text, digest, id it
  named or other person is. Reads never create the directory and never show an append that did
  not finish. With the `coordinator` flag off every call is refused and
  nothing is created on disk.
- A note a hook holds back is kept as a `memory.held` record in the memory journal. A
  release from before this one refuses a journal that has one rather than admit the note.
- Agent-designed views have a journal on every backend (#1963):
  `ui-views/<viewId>.jsonl` under the store, also on a store whose metadata is in SQLite, so no
  store format, schema or migration changes and a released Orrery opens the store as before.
  Every change is checked against the view it follows before it is written: only a person's own
  event keeps a draft, moves the current revision, pins or deletes, and a view holds its newest
  50 revisions. Deleting a view can purge its title, specs and comments from the log; a backup
  taken earlier still has them. Nothing writes the journal while the `agent-ui` flag is off.

#### testing

- The scripted agent can advertise MCP over ACP and make tool calls on the servers
  Orrery declares for its session (`mcpOverAcp`, `turnCalls`, per-deliverable `mcpCalls`), with
  placeholders filled from earlier answers, so peer tool tests need no model.
- peer collaboration was run once with five agents on a real model (#1856). They asked,
  answered and reported to each other, an operator's steer reached a running turn, and one message
  held back during a daemon restart was delivered once afterwards. The second daemon ran on the same
  machine, over loopback SSH. Crashes at every step, quotas under load and two separate machines were
  not tested with a real model.
- the five-agent proof of peer collaboration (#1856): `runFiveAgents` drives any
  `PeerService` through a question, two answers and a report to all across five agents (two
  visits of one agent, a checkpoint-only agent replaced by a shim session, an SSH-host agent and a
  delegated one), with seeded faults (replay, killed sender and recipient, revocation, expiry,
  cancel during delivery, a full mailbox, steering) and writes JSON evidence. Every case is
  required and has a result; a run that skipped one (a durable restart, the dropped tunnel) is
  `incomplete`, never `passed`, and the evidence is marked `synthetic`: it drives the service
  directly and is not a native five-agent qualification. The two-daemon workflow also runs on pull
  requests into `feature/**`; it does not run this fixture.
- the native peer evidence (#1856) now runs all eleven required cases through real
  Claude Code processes, so its report can be `passed`. Nine steps share one scope: one runs on an
  SSH host over loopback ssh, one is delegated to a second `orrery serve` over SSH, and one runs on
  an ACP agent without MCP over ACP that a daemon restart moves onto the stdio shim. The run kills
  a sender's agent after its message was admitted, revokes the owner's `peers.use` while a
  delivery is claimed, and cuts the delegation tunnel with a message pending. The **Peers native**
  workflow installs sshd and the ACP adapter, and fails unless the report is `passed`. It runs on
  one Linux runner over loopback and shows nothing about a real model's behaviour.
- a two-daemon test that an agent on an SSH host gets the peer tools through the
  session tunnel and reads, acknowledges and replies with them (#2254).
- native evidence for peer collaboration (#1856, #1854). A real `orrery serve` with the
  flag on runs five collaborating steps as real Claude Code processes on the Claude Agent SDK
  route. A scripted stand-in model drives them, and each agent makes its own peer tool calls. The
  run covers checkpoint delivery in an inbox turn, an operator's `peers.steer` into a running turn,
  a replayed send, a full mailbox, an expiry, an operator's cancel, and a daemon restart over the
  journal with an agent holding a claim. It is recorded at the new evidence level `native`, which
  `tools/peer-evidence-report.js` accepts with the route it ran on. The four cases it cannot drive
  are skipped with why, so the run is `incomplete`. It shows nothing about a real model's
  behaviour. The new **Peers native** workflow runs it on pull requests into `main` that touch peer
  code, and on demand.

### Changed

#### agents

- the Claude Agent SDK route moves to SDK 0.3.346 with Claude Code 2.1.346 (#1124).
  With `nativeToolHook: experimental` only that Claude Code image (Linux x64,
  `sha256:b76dfbed1b73751a5485bb8d44ea15325854909ac82010a77143b6210c220d06`) is admitted, so a
  machine that still has an older Claude Code (such as 2.1.337 or 2.1.340) is refused until it updates.
- closing a `driver: claude-agent-sdk` session now stops Claude Code itself and leaves
  what it started running (a dev server, a watcher), as the ACP route does. A Claude Code that has
  not exited 5 seconds after its input ends gets SIGTERM, then SIGKILL. Its whole process group is
  still killed when a host grant is revoked, a turn does not end after an interrupt, the session
  fails or never opens, and for a prewarmed Claude Code no session took. SSH hosts are unchanged.

#### core

- Project memory (#1387) is now experimental instead of incubating (#1814): still off
  by default, an owner turns it on with `experimental: { project-memory: true }` in
  `orrery.config.yaml` (or `ORRERY_EXPERIMENTAL=project-memory`) on the daemon and where
  `orrery memory` runs. The daemon logs its warning when it starts with the flag on, and the
  Settings review shows it before a change that turns it on is saved. `ORRERY_INCUBATING` no
  longer reaches it. It moves to stable only when the memory benchmark's gate passes (#1391).

#### rename

- names from before the rename to Orrery are no longer read: `ORCA_*` variables,
  `orca.config.*` found by discovery, `${ORCA_RELEASE}`, `type: orca-daemon`, `orca://` links and
  the old feed-token folder. A leftover config name or placeholder is refused with the new name to
  use, and ignored variables are named on stderr. The store and desktop settings still
  move once by themselves, also straight from 0.8, and a workspace's saved permission rules and
  pinned SSH host keys keep working where they are. See
  [Renaming from ORCA](docs/UPDATING.md#renaming-from-orca) (#1813).

#### store

- Windows now carries a store forward to a new store format, as Linux and macOS do. Until now every Windows carryover was refused and the store stayed on its old format. The design (#910) is checked by the new automated power-cut test on NTFS (#947), which replays the carryover's writes to every flush point and to sampled states between flushes (random cuts and torn writes) and found the store intact or correctly refused in each. Restoring a Windows backup is not supported yet. Switching a store to SQLite or back is still refused on Windows.

### Fixed

#### agents

- Codex app-server: Orrery now starts Codex with its `apps` feature off (`-c features.apps=false`). A Codex signed in with ChatGPT turns that feature on, and the `codex_apps` server it starts made Orrery refuse every session (`codex-mcp-unconfigured`) (#2328).
  A managed Codex config that turns it back on still refuses, and the refusal now says where to turn it off.

#### app

- The desktop app now ships the daemon's host telemetry worker, so host CPU, memory and disk readings work with the bundled daemon instead of all reading as unknown (`source-failed`).
- Settings › Dashboard now says to start the daemon with `orrery serve --dashboard` when the
  dashboard is not served, instead of naming a configuration setting that does not turn it on.

#### cli

- `orrery remote enroll` in a new workspace stamps the store's format before it writes the workspace identity, so the first `orrery serve` afterwards opens the store instead of refusing it as one "written by an Orrery release before 0.7" (CARRYOVER_REQUIRED). A store that needs carrying forward is refused before anything is sent to the remote.
- A finished `orrery` command now exits on its own instead of through `process.exit`. On
  Node 24, `process.exit` could hang forever when a background compile was waiting for a garbage
  collection, so a command run over ssh (a remote `orrery auth issue`, `list` or `revoke` during
  enrollment) sometimes never returned and the caller gave up after 60 s. A command that still
  holds a handle open after two seconds is ended as before.
- `orrery dashboard status` says `restart needed` when the workspace's `dashboard.members` no longer matches the members the running daemon reads (it reads the list when it starts), and `orrery remote enroll --dashboard` says to add the member there and restart the hub.
- `--help` for `auth`, `coordinator`, `mcp`, `remote` and `serve` no longer describes features
  that no release turns on, unless `ORRERY_INCUBATING` turns them on.

#### daemon

- Enrollment creates `auth/` and `auth/remotes/` readable by the workspace's user alone (0700) whatever the umask; on Ubuntu they were group-writable, which the dashboard's local network listener rightly refuses.
- On Windows, the dashboard's local network listener now keeps the key and certificate it makes in `auth\dashboard-lan`, a folder made private (only you and SYSTEM) by the same protected-storage layer the desktop app uses, so its fingerprint stays the same across restarts. Where that folder cannot be made private, it still makes one in memory for each start, and says so.
- Desktop apps from 0.9.1 and earlier can connect to a 0.10 server again. In
  0.10.0-rc.1 they failed with an invalid handshake, because the server announced a capability
  they do not know. New clients now ignore such names.

#### daemon, cli

- The dashboard's local network listener reports its peer ranges as networks (`169.254.77.0/24`), not as the address that named them (`169.254.77.2/24`), in `serve`'s start-up line and `dashboard status`. Which peers are admitted is unchanged.

#### daemon, dashboard

- the dashboard's security pass (#2016). A sign-in or rpc request whose
  body does not arrive within 10 seconds now gets 408 and its connection closed, so a trickled
  body can no longer hold a sign-in limiter slot (or a socket) for the server's 5 minute request
  timeout. The loopback listener now refuses a dashboard request whose socket peer is not a
  loopback address, instead of relying on the bind alone. The page removes bidirectional controls
  and zero-width characters from the run titles, workflow, agent and daemon names it shows. One
  suite now walks every dashboard listener, route and refusal; docs/daemon-security.md gains the
  dashboard threat model with its residual risks, pointing at it.

#### dashboard

- Sign out now ends the session on the daemon. The page sent its sign-out without the JSON content type the daemon requires of every write, so the daemon refused it and a reload showed the dashboard still signed in. The page also says "You signed out" only once the daemon confirms it; a refused or unanswered sign-out hides the dashboard, says the session may still be live, and offers to try again.
- The host panel's "Partial data" note now names the readings behind it, including the ones the panel does not show (CPU limit, memory limit, swap activity, boot identity), and says whether each is not measured on this machine or unknown and why. Before, it said only "some readings are unknown" even when every reading on the panel was there.

#### deploy

- When a managed server update rolls back because the new release keeps crashing, the
  previous release starts again. Before, systemd could refuse to start it and the server stayed
  down until `recover`. The updater already on a server runs its next update, so this takes
  effect from the update after this one.

#### engine

- a step whose peer participant was closed as revoked during its turn now completes
  without an inbox turn, the same way its peer tools refuse with "This collaboration is over for
  this step". Before, the inbox-turn claim failed the step with `PEER_CLOSED`. A claim for a
  participant closed for any other reason is still refused (#1856).
- A direct admission (`runs.admit`) interrupted after its run was created and before
  the run's execution policy was published is now accepted when it is reconciled, instead of
  staying a recoverable failure that needs a person. Admission reserves the policy before it
  creates the run, as checkpoint attempts already do, and reconciling publishes only that
  reservation. A run created without one (by an earlier version) still fails closed.

#### engine, daemon (protocol 2.162)

- a `message_agent` answered `next-prompt` is no longer dropped
  without telling the coordinator (behind the experimental `coordinator` flag). For each message a
  person sent that an ACP step held for its next prompt, the run log now records one outcome
  (`agent.session.controlled` `guidance`), with the person who approved it and never the words:
  - `sent`: the prompt that carried it was answered.
  - `unconfirmed`: that prompt was interrupted after it may have reached the agent.
  - `dropped`: no prompt sent it before the step ended. This includes guidance a `prompt.pre` gate
    blocked, or a send Orrery refused before handing it over.
  At the start of a later turn, the coordinator's agent is told which outcome it was: sent, NOT
  delivered, or unconfirmed. A message is unconfirmed whenever the log is ambiguous: no outcome
  record, a route that held the words itself, or a linked daemon. The coordinator repeats the
  notice until a turn that carried it is answered.

## 0.10.0-rc.1 - 2026-12-23

### Store format

A run admitted as a delegated step in a peer collaboration group records `collaboration` (the
group, and the parent's workspace and peer scope) on its `run.created` event; a release from before
this one reads that log and ignores the field, so it does not serve the bridge for that run. The
parent's delegation receipt keeps the same field, and a release from before this one refuses a
receipt that holds it. Nothing writes either with the `peer-collaboration` flag off.

A run with peer collaboration on records a new step event, `agent.peer.delivered` (ids, counts
and the delivery mode; never a message body). A release from before this one cannot read a run
log that holds it. Nothing writes it with the `peer-collaboration` flag off.
To try peer collaboration and still be able to return to 0.9.1, use a disposable workspace. Turning
the experiment off later does not remove what it already wrote, and 0.9.1 cannot read those records.

### Added

In Agents, refresh the models a connected agent offers, choose which ones appear in Guided Launch and set an optional default.

#### agents

- The five peer tools have one implementation over the peer service, adapted by every
  route, and an `orrery-peers` MCP server that the ACP relay serves to any agent offering MCP over
  ACP, not only Claude's adapter, beside the agent's own configured servers. Calls need the live
  turn, are bound to the participant generation the session was enrolled with, and are recorded on
  the step. A batch `inbox_read` hands over counts as received only when `inbox_ack` passes that
  answer's receipt; otherwise it comes back at the turn's end marked as a possible repeat. An agent
  without MCP over ACP gets no tools and receives at checkpoints only. Off behind the
  `peer-collaboration` flag.
- The peer tools also reach Claude Agent SDK sessions, on Orrery's in-process `orrery`
  server (`mcp__orrery__peer_send`, …, on an SSH host too), and Codex app-server sessions, in
  the `orrery` dynamic tool namespace on a new thread. Same handlers and refusals as the ACP
  route, and the same policy decision: a rule on `orrery-peers: <tool>` that denies or asks decides
  the call on every route. A Codex subagent thread's call is refused, and a Claude session with role
  subagents receives at checkpoints only. Off behind `peer-collaboration`.
- With project memory on (#1387), Orrery switches off the memory Claude Code and Codex
  keep for themselves between sessions, so what is remembered comes from Orrery alone; an agent's
  `ownMemory: on` keeps it on beside Orrery's (#1399). Workspace instruction files are still read.
  Each session's opened event records what was done. Off behind the `project-memory` flag.
- An ACP agent without MCP over ACP, on a local host, can be given the stdio stand-in
  of Orrery's own `orrery-peers` server in `session/new` (#1855: `orrery mcp --toolset peers`), so
  its participant gets the peer tools instead of checkpoint delivery alone. The stand-in is said to
  be served only once a listing made with its token shows readiness (a process holding the bearer
  reached Orrery; not proof of which process, nor isolation), and it is released (its token
  revoked) when none comes or the open fails. The stand-in's environment is redacted from
  everything Orrery records. The agent itself still sees it, so offering it is held behind
  `relayLocalOnly.stdioFallback`, which nothing sets yet, until that boundary is reviewed. Off
  behind the `peer-collaboration` flag.
- Run GitHub Copilot CLI 1.0.114 over ACP on Windows x64 with a verified executable
  and a dedicated profile.

#### agents, cli, daemon

- The coordinator can run on the Claude Agent SDK route, experimentally.
  With the `coordinator` flag and the route's own setting both on, an agent with
  `driver: claude-agent-sdk` on Orrery's own machine opens with no tools of its own: Claude Code
  starts with no built-in tools, settings files, plugins or subagents, and the coordinator's tools
  as its only ones, served in process with no credential in its environment. Those tools answer
  nothing until Claude Code has reported exactly them, its own server and no plugin; a missing or
  malformed report, or anything beyond them, stops Claude Code. Any other tool is denied per call.
  Every other route still refuses. This has been checked against a stand-in for Claude Code only:
  the route is not a qualified coordinator host until it is proven against an installed Claude
  Code.

#### agents, engine

- Agents can search project memory mid-turn (#1398), once the owner opts in
  with `memory.search: true`. Orrery offers a `memory_search` tool (server `orrery-memory`) that
  searches what the step's brief could draw on, scoped and filtered the same way, ranked by
  matching words, with a result limit, a size cap and a five-second deadline. Calls need the live
  turn, are recorded on the step, and are refused by an explicit deny rule for the tool. It is
  offered only to agents that take Orrery-relayed MCP servers (Claude Code today), never to a
  delegated worker, and only while the `project-memory` flag is on. A failed or slow search
  answers a tool error; the turn goes on.

#### agents, engine, protocol

- Agents can leave marks and propose notes (#1401, protocol 2.16),
  once the owner opts in with `memory.marks: true`. `memory_mark` records a short label and line
  as an `agent.memory.marked` event on the step, for consolidation; it never becomes an entry or
  reaches a brief. `memory_propose` always lands as a proposal that only the person the run works
  for can see until they accept it. Both are bounded per turn, redacted, and written only while
  the call and its turn hold. Clients reading events in 2.15 or earlier never receive the new
  event. Only while the `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### app

- a Messages tab in the docked panel on Runs (#377) lists a run's peer participants and
  messages, opens one in place with its body framed as another agent's words, and follows
  `peers.changed`; a step that joined a peer group shows a Peers strip that opens the tab on its
  agent. Off behind the `peer-collaboration` flag.
- Project memory in Attention (#1403). A Memory section lists the notes waiting for you,
  each answered in place: accept, accept in your own words, or reject. What the `auto` admission
  method made active on its own in the last seven days is listed with Undo while it still
  applies. Reject and undo forget the note and purge its text, so each asks you to confirm first.
  Notes block no run and are not counted. The digest is read when Attention opens and whenever
  memory changes; Orrery has no weekly schedule for it yet. Only while the `project-memory` flag is
  on. See `docs/PROJECT-MEMORY.md`.
- a card on the run board shows what the run's agents reported spending, as their own
  estimate, and says when a session or a child run is not in the figure. "Not reported" is never
  shown as zero. A daemon older than protocol 2.165 still reads "unavailable" (#1820).
- The coordinator's actions wait for the person in the app. Each pending action is an
  approval card, inline in the panel after the tool call that proposed it and in a Coordinator
  section of Attention, drawn from the action's exact arguments, with the coordinator's own words
  beside it and labelled as such. Approve sends the argument digest the card showed; Deny takes an
  optional note. Each pending action counts toward the waiting badge, a window in the background is
  notified once per action, a card announces assertively as a gate does, and focus moves to the
  next card after a decision. An action that answers a run input links to that input's card.
  Offered only by a daemon with the `coordinator` flag on that lists the action gate's methods.
- A mandate request's card lists its whole scope and limits: every tool, workflow id and
  run id, the most actions and how long it lasts. It says when its run tools may also act on runs
  its own starts create later. A request the app cannot show in full offers Deny only.
- On Machines, a watched machine whose coordinator has actions waiting says how many (#1901),
  read from `coordinator.threads.list` only where its `hello.methods` lists it, following up to five
  pages of open threads; Focus to decide focuses it through the normal connection path. When threads
  are left unread past those pages and none found so far waits, it says the check was incomplete,
  with Focus to check, rather than nothing. Nothing is written to a watched machine.
- Settings › Hooks lists the daemon's hooks with their trust and last delivery, and lets the
  owner review, trust, revoke and retry. The run timeline and permission cards name the hooks that
  made a decision stricter.
- The renderer for agent-designed views (#1970): a validated view spec is drawn
  natively from a registry of one component per catalog kind. A spec is measured against the
  size limits and validated again in the app before anything is drawn; one that fails shows a
  single fixed state and nothing of its own. A block of a kind from a newer Orrery, a block
  past the budget and a block that fails while drawing each show a placeholder and cost only
  that block. Each binding says its own state (loading, no access, not found, not available,
  could not load), keeps its last known rows with their age when the daemon cannot be asked,
  and is asked again at most once a second when the daemon says its data changed. What a
  binding holds belongs to one daemon, one grant of access and one revision: on a switch of
  daemon or a new grant it is cleared at once and a late answer is dropped, and only a
  transient loss of the same daemon keeps rows as the last known. Each read names the
  connection its view is drawn for: the app refuses it before asking any daemon when it has
  already moved to another, and draws an answer only when it was read on the one named.
  No string from a spec or from data is markup, a link, a style or a class; a test over the
  renderer's source holds that. The protocol's view fixtures are drawn at `#preview` in both
  themes. Nothing shows a view yet; views are off behind the `agent-ui` flag.
- With the `agent-ui` flag on, the app has a Views surface (#1971), the eighth in the
  rail at `⌘8`, listed only when the daemon offers `ui.views.list`. It lists a person's views
  (pinned, drafts, then the rest) beside the open one, and its header holds Revisions (look at
  any held revision, Use this revision), Keep, Pin, Unpin, Rename and Delete, which is
  confirmed on the row. A draft or a proposed revision from an agent is labelled as an agent's
  and never becomes what the person sees until they choose it. `orrery://view/<id>` and
  `?rev=<n>` open a view, and the palette lists pinned views. What the surface shows belongs
  to the daemon and the grant of access it was read under: on a switch of daemon or a new
  grant it is cleared and read again, and a choice made on a screen from before is refused
  with nothing changed. Each read names the connection its screen is drawn for, and is
  refused before any daemon is asked when the app has already moved to another. New in the
  design system: the `view` object kind, the `StateView` kinds `no-access`, `not-found` and
  `unavailable`, and the token `views-list-width`. With the flag off the app has its seven
  surfaces and nothing else changes.
- With the `agent-ui` flag on, the Views surface has Comment and Compare (#1972).
  Comment, offered where the daemon lists `ui.feedback.list`, makes every block of the open
  view a target reachable by keyboard and named by its component and label, lists the comments
  in the docked panel and marks each block with how many open comments sit on it. A comment is
  written on the revision on screen and on the block chosen, or on the whole view; one whose
  block another revision does not have is shown on the whole view. A comment a revision says
  it addresses says which revision and stays open until the person resolves it; nothing
  reopens one. Compare draws two revisions of a view side by side under a list of the blocks
  added, removed and changed, by id, with the changed props named. Neither changes which
  revision a person sees. A comment's draft, the revision it is written on and Resolve belong
  to the daemon and the grant of access they were begun under: on a switch of daemon or a new
  grant the comments are read again, the draft is let go, and a comment or resolve from a
  screen read before is refused with nothing changed. A draft is bound to the grant it was
  begun under and never takes up another: emptied and begun again before the app has cleared
  its screen for a new grant, it is still the old grant's and is refused.
- A coordinator's view proposal gets its own approval card (the title, each data source
  with the permission it needs, and the counts), never the raw spec. A proposal in the chat panel
  links to its view on the Views surface, and a view a thread proposed has **Ask the coordinator to
  revise**, which sends that thread the view and its open comments as your own message.
- With the `agent-ui` flag on, the Views surface draws the three component kinds of
  view spec 1.1 (#1976). A `timeline` is one bar per bucket the daemon counted, a segment per
  status, with the bucket under the pointer or the arrow keys printed in full and every
  bucket available as a table. A `workflow-graph` and a `dependency-graph` are the workflow
  viewer's and the Plan graph's drawings, read-only, in a window that pans and zooms: one tab
  stop with the canvases' own keys, the selected node printed under it, every node available
  as a table, and a dependency node opening its work item. A view draws at most four graphs
  and a timeline at most thirty buckets. Every block that draws rows now draws no more of them
  than its spec asked the daemon for (the binding's limit, or the source's default), whatever
  the daemon answered, and says so when rows were left out: a view cannot draw past the row
  budget it was saved under.
- Settings › Dashboard (#2018), behind the `daemon-dashboard` flag and shown only by a
  daemon that lists `dashboard.status`: whether the dashboard is served and on which listeners,
  the browsers waiting for approve-in-app sign-in with code, listener, client address and end,
  with **Approve** (dashboard or viewer access, 1, 7 or 30 days) and **Deny**, and the open browser
  sessions with **Sign out**. It refreshes on `dashboard.signin.changed` and never polls; a refusal,
  such as a credential without `permissions.grant`, is said in words and announced.
  Every read and act names the daemon and grant its row was drawn for, and the app refuses it,
  sending nothing, if focus moved to another daemon or the grant changed since.
- A permission card shows those notes, each labelled as the hook's own words.
- the Messages tab reads past its first 200 messages (#2254): **Show more** reads the
  next 200 along the daemon's cursor, the live region says how many more are shown, and a later
  change re-reads every page shown. From protocol 2.166 the daemon's `peers.messages.list` cursor
  names the last message a page handed out instead of a row count, so a message written or
  settled between two pages neither repeats nor skips one, and the tab never shows a message
  twice. A stream of changes no longer holds back a re-read or **Show more**, and every change of
  filter starts again at one page. An expired delivery says it expired before delivery was
  confirmed.
- A coordinator thread lists each mandate that still covers actions, in the coordinator's words
  and with what is left of it, and **End** on its row ends that one mandate.

#### app, cli, daemon

- Pin suggestions for project memory (#1404). Notes read and confirmed often
  enough to qualify for the pinned core, but a person's to pin, are listed in the memory digest
  with why and their counts: in Attention's Memory section with Pin and Not now, and in
  `orrery memory digest`. Not now (`orrery memory decline-pin <id>`) stops suggesting the note, and
  stops the policy pinning it, until later work confirms it again. Only while the
  `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### app, daemon

- Watches and notifications on the coordinator thread view (#1895, protocol 2.91,
  experimental flag `coordinator`). A thread read now carries the thread's watches, each by its run
  and what it waits for, with where it stands (armed, fired, withheld, expired, cancelled or ended),
  when, and what came of its latest fires, and the notifications the coordinator sent with
  `notify_user`. The panel lists the watches under the thread's header and shows each notification
  in the conversation, the agent's words drawn as plain text. A person may cancel an armed watch
  from the panel (`coordinator.watches.cancel`, absent on `--read-only`); the row asks first, and
  the coordinator has no tool that does this. A new notification is a card in Attention until it is
  dismissed or its thread is opened, and tells a window in the background once, in the app's own
  words. What was seen is remembered per daemon.

#### app, design

- The desktop app talks to the focused daemon's coordinator in the docked panel,
  beside whichever surface is on screen: its threads, one thread's conversation with the person's
  text and the coordinator's prose drawn as plain text, compact tool rows whose run, gate and work
  item ids open through the route table, and a composer. `orrery://coordinator/<thread>` opens a
  thread, and the palette opens the panel, starts a thread or jumps to one. A thread id has its own
  kind, `⇄`. A daemon that does not list the coordinator methods says why. Offered only by a daemon
  with the `coordinator` flag on.

#### cli

- `orrery peers list|messages|show` (#377) reads a run's peer participants, each
  message's per-recipient delivery state and one message's body through the running daemon. Off
  behind the `peer-collaboration` flag.
- `orrery coordinator threads`, `orrery coordinator chat` and `orrery coordinator stop` talk
  to the daemon's coordinator from a terminal, over the same methods the app uses, for a server
  reached over SSH and for tests. They work against a remote daemon with `ORRERY_DAEMON_URL` and a
  credential from `ORRERY_DAEMON_TOKEN_FILE`. What the coordinator says is printed inert, as the
  CLI prints an agent's question. Ctrl-C cancels only the turn this chat started, and says so
  when the daemon cannot. A daemon or credential without the coordinator gets a message
  that says what it needs. Behind the experimental `coordinator` flag.
- `orrery hooks` lists, shows, reviews, trusts, revokes, tests and validates hooks and shows
  their deliveries. `orrery hooks test` runs the real program, which may have external effects.

#### cli, daemon

- `orrery serve --dashboard` turns the daemon dashboard on (#2010), behind the
  `daemon-dashboard` flag and only with token authentication: on the loopback listener and, with
  `--tailnet-ingress`, at the tailnet HTTPS name `tailscale status --json` lists, which becomes
  the ingress's expected browser origin. It is refused off loopback or behind a proxy, prints the
  addresses at start, and warns when `tailscale serve` shows Funnel on for that name. The page's
  static files now serve on the tailnet ingress under the session routes' configured
  ingress-origin rule. A `viewer` credential signs in; `orrery auth issue --preset dashboard`
  issues the viewer's grants plus host telemetry for the host panel (an ordinary bearer token on
  every daemon API, unlike the session cookie), and `orrery dashboard status` lists the addresses
  and the daemon's role without printing a credential. `ORRERY_DASHBOARD_LISTENERS` is gone; `--dashboard` replaces it.
- `orrery serve --dashboard --dashboard-lan <address>:<port>` serves the daemon
  dashboard on the local network (#2015), behind the `daemon-dashboard` flag and token
  authentication: a separate TLS listener (1.2 or later) that answers only `/dashboard/` routes
  (`/rpc`, `/socket`, `/health` and `/link/proof` are 404 there), bound to one private address of
  this machine (never `0.0.0.0`, `::`, a public or a tailnet address), admitting peers on that
  interface's subnet or a `--dashboard-allow` private range (either refused when it is wider than
  one private range or overlaps the tailnet), refusing any relayed request and any
  `Host` but the address or a `--dashboard-name`, all audited. It serves the owner's certificate
  (`--dashboard-tls-cert`, `--dashboard-tls-key`) or one the daemon makes and keeps in `auth/`
  with its key created owner-only and checked owner-only on every reuse (in memory only on
  Windows, where that cannot be checked);
  `serve` and `orrery dashboard status` print its SHA-256 fingerprint. The session cookie there is
  `__Host-orrery-dash`, `Secure`, with no HSTS. The main listener's rules are unchanged.

#### cli, daemon, protocol

- Project memory from the command line and over the daemon (#1397,
  protocol 2.15): `orrery memory list | show | add | supersede | pin | unpin | forget` through the
  running daemon, which decides who you are from your credential. `memory.list`, `memory.get`
  (`memory.read`), `memory.add`, `memory.supersede`, `memory.pin`, `memory.unpin` and
  `memory.forget` (`memory.write`), and a `memory.changed` notification. Forget asks first and
  says where copies may remain. Nothing is offered while the `project-memory` flag is off. See
  `docs/PROJECT-MEMORY.md`.
- remote enrollment has a purpose (#2011, protocol 2.95), behind the
  `daemon-dashboard` flag. `orrery remote enroll <id> --dashboard`, and `remotes.enroll` with
  `purpose: dashboard`, have the remote issue this daemon a second credential from the
  `dashboard` preset over the same pinned ssh: read-only, expiring (90 days, or `--expires-at`),
  with its own record, generation file and pending-revoke journal beside the delegation ones, so
  either is revoked or renewed without the other. Enrollment keeps it only if it holds nothing
  but reads, and takes no saved or pasted credential for this purpose. `remotes.list` rows carry
  each such purpose's state (credential id and expiry, never a token). A remote without the
  preset makes enrollment fail with a clear refusal and nothing saved. The delegation files are
  unchanged, so an earlier release still reads them. The mechanism is one table of purposes; the
  hub's reader (#2012) and the coordinator's linked daemons (#1897, #1898) use it. The hub sends
  that credential only to the workspace it enrolled: with the flag on, a daemon answers a
  workspace proof without a credential (`POST /link/proof`, a keyed value that names nothing, answered only
  to a loopback peer and at most 60 times a minute),
  and a member that serves another workspace, lacks the credential's record or cannot answer is
  not sent the credential. What the member grants the credential is checked again on every
  connection, before any read.

#### coordinator

- The coordinator (#1875) is now an experimental feature, off by default (#1908). An
  owner turns it on for one daemon with `experimental: { coordinator: true }` in
  `orrery.config.yaml` (read when the daemon starts), or `ORRERY_EXPERIMENTAL=coordinator`;
  `ORRERY_INCUBATING` no longer turns it on. `orrery coordinator` reads the same opt-in from its
  workspace. Its agent still needs the experimental `claude-agent-sdk` route on the daemon's own
  machine. Reaching other daemons stays incubating behind its own `coordinator-remote` flag until
  the topology matrix (#1902) passes: linked daemons and their watches, the `coordinator` credential
  preset and enrollment purpose, and the app relay. Without that flag the coordinator reaches its
  own daemon only, and each refusal names the flag it needs.

#### core

- The peer mailbox journal has its reducer (#375): every event is checked against the
  state it follows (registration, generations, admission, claim, receipt, acknowledgment, cancel,
  expiry, undeliverable and failed deliveries), refusals are typed, the configured limits and
  idempotency keys are checked when an event is proposed, and a stored journal always replays.
  Off behind the `peer-collaboration` flag.
- Project memory has a model (#1387): typed entries with sources, trust, a level on
  the promotion ladder and a scope on two axes (owner: shared or one user; place: everywhere, a
  project or a repository), a journal of every change, and one filter that decides which entries
  a session may read. Nothing uses it yet; it is off behind the `project-memory` flag.
- Peer collaboration has a contract (#1853, ADR 0013): participants with stable
  addresses and generations, a versioned message envelope with eight per-recipient delivery
  states, named limits, typed refusals, the mailbox journal's events, the participant capability
  token for the stdio shim, the five peer tools' arguments and the `PeerService` interface. Nothing
  uses it yet; it is off behind the `peer-collaboration` flag.
- The coordinator agent (#1875) has a decision record (ADR 0014) and an experimental flag,
  `coordinator`: a chat coordinator in the daemon that reads runs freely and changes nothing
  without a person's approval or a bounded mandate.
- Coordinator threads have a model: one journal per thread of what the person and the
  coordinator agent said, its turns (started, finished, interrupted), the tool calls it made and
  what they returned (as digests and the ids they named, never bodies), and reserved records for
  the actions a person will approve. A reducer folds a journal into the thread and refuses any
  event that does not follow from the ones before it. Nothing uses it yet; it is off behind the
  `coordinator` flag.
- Hooks are declared under `hooks:` in `orrery.config.yaml`, in a workflow or on its
  top-level nodes. A configuration with hooks declares `version: 3` and a workflow with hooks carries
  `capabilities: { hooks: true }`, so a release without hooks refuses the file instead of running it
  without its gates.
- Agent-designed UI has a decision record (ADR 0016, #1963) and an experimental flag,
  `agent-ui`: a view is a declarative spec over a fixed catalog of components and read-only
  data sources, the daemon fills it in as the person looking, and only that person keeps it.
  It is off by default; an owner turns it on with `experimental: { agent-ui: true }`.

#### core, cli, daemon

- Peer collaboration (#1853) is now an experimental feature, off by
  default. An owner turns it on for one daemon with `experimental: { peer-collaboration: true }` in
  `orrery.config.yaml` (read when the daemon starts), or `ORRERY_EXPERIMENTAL=peer-collaboration`;
  `ORRERY_INCUBATING` no longer turns it on. `orrery peers` reads the same opt-in from its
  workspace, and `orrery auth issue --peers` from the configuration it issues for. The daemon logs
  the flag's warning when it starts with it on, and the Settings review shows the warning before a
  change that turns it on is saved. The peer tools' stdio shim stays behind its own experimental
  `peer-stdio-shim` flag and still works only with `peer-collaboration` on; the daemon now tells
  the shim it starts which feature it serves (`ORRERY_EXPERIMENTAL=peer-collaboration`) instead of
  passing its own `ORRERY_INCUBATING` on.

#### core, daemon, cli

- Workflows can put agent steps in collaboration groups (#373): a
  `collaboration` section in `orrery.config.yaml` names the groups and the workspace's mailbox
  limits, an agent node's `collaboration` selects its groups, actions, inbox turns and steering,
  one resolver checks it at load, launch preview and launch with errors that name the field, and
  its digest joins the run's provenance. A new `peers.use` permission (owner preset while the flag
  is on, or `orrery auth issue --peers`) says whose runs may collaborate. Off behind the
  `peer-collaboration` flag.

#### core, engine

- Consolidation's evidence and check (#1402): the bounded record of a request a
  consolidator is shown (people's answers and notes, agents' marks, failures, decisions), and a
  deterministic check that drops any proposed note whose citations are not in that record, are
  not of the kind claimed, or quote words the cited event does not hold, so text planted in a
  repository cannot pass for a person's statement (only verified answers and reviews count as a
  person's words). A repeat of an existing note confirms it instead of adding one. Survivors are
  written as proposals private to the request's person, in one journal event that lands whole or
  not at all and is taken once per request and record, so a retry changes nothing. Only
  while the `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### core, engine, daemon, cli, protocol

- Admission for project memory (#1403). Choose how a
  learned note becomes active with `memory.admission`: `ask` (the default) leaves every note for
  you to accept or reject; `auto` makes active only the narrowest notes, your own and private,
  that you typed as worded in two different actions. `orrery memory digest` lists what was admitted
  (with undo) and what waits; `orrery memory accept`, `reject` and `undo` answer them (protocol
  2.17). A person's acceptance records trust `confirmed`, and accepting in your own words is one
  write. `memory.learningPaused` stops learning without forgetting anything. Only while the
  `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### core, store, engine

- The promotion ladder for project memory (#1404). Each note now has two
  counters: how many briefs and searches carried it, kept in a small file beside the memory
  journal (never in it), and how often later work confirmed it, counted from the journal. After
  each consolidation a rule-based policy keeps the pinned core within its budget by unpinning the
  least-read note, marks stale an inferred note nothing confirmed or read for 90 days, and pins a
  note read and confirmed often enough only when you named its kind in `memory.promotion.pinKinds`
  (none by default); otherwise it is suggested. Every move is journaled with its reason and counts.
  Shared notes are moved on shared evidence only, never on a person's private notes, and a
  counter file that cannot be read stops promotion for that run rather than counting as zero.
  The counters also rank notes in a brief. Only while the `project-memory` flag is on. See
  `docs/PROJECT-MEMORY.md`.

#### daemon

- The delegation bridge is wired: a step whose agent delegates to another daemon and
  whose node selects a collaboration group is admitted there with the `collaboration` admit field,
  and its delegating session runs the bridge on every poll, both ways. A dropped link, or a new
  session that recovers the step from its delegation receipt, picks the bridge up again. A mirror
  whose participant went away or changed grant is closed before anything is forwarded through it;
  a participant whose step ended still has what it sent before then forwarded. A daemon lists
  `collaboration` in `hello.admitFields` only with peer collaboration on and its peer service
  running; a collaborating step is refused before anything is admitted on a remote that does not
  list it. The remote serves the bridge only for a run admitted into the group, and only to the
  workspace that admission named. Off behind `peer-collaboration`.
- The delegation bridge for peer collaboration: participants of a delegated remote run
  and of the parent's group are mirrored on each other's daemon, and messages to a mirror are
  forwarded to the real participant on the other side, admitted there under that daemon's own
  rules. Forwarding is idempotent both ways (a reconnect or a restarted parent replays, never
  doubles), a refusal at the far end comes back to the sender as a status message, and artifact
  references are dropped with a note. Adds the `collaboration` admit field schema. Not yet wired
  to a delegation session or the protocol. Off behind `peer-collaboration`.
- Peer collaboration's operator reads (#377, protocol 2.100): `peers.participants.list`,
  `peers.messages.list` and `peers.messages.get` under `runs.read` on the run's root, and the
  `peers.changed` notification. A hidden run, a guessed message id and one from another run tree
  all answer as missing; bodies appear only in `peers.messages.get`, and artifact references only
  to a caller that may read them. Off behind the `peer-collaboration` flag.
- `operator.answer` and `operator.cancel` take an optional retry key (#474). A
  resubmit with the same key and body answers the original receipt, a changed body is
  `RETRY_CONFLICT`, and the claim is kept in the admission retry journal, so a lost reply or a
  crash never answers or cancels twice. A keyed answer or cancel records its operation id on
  its own `human.answered` or `run.cancelled`, under the run's lease, and a retry finds it
  there; a retried cancel whose interrupted attempt the log cannot account for says `unknown`.
  `operator.commandStatus` looks a keyed command up by its key without applying it.
  `inputs.list` and `operator.page` send a `presentationRevision` for each durable gate; an
  answer that carries one is refused with `INPUT_STALE`, under the run's writer lease, when the
  question changed. Calls without a key are unchanged. Protocol 2.125.
- A coordinator thread can preflight a launch before it proposes `start_workflow` or
  `submit_request`, look up its own admission by id, read the configuration status and the launch
  choices, and read the draft an approval in the thread covers (`preflight_launch`,
  `get_admission`, `get_configuration_status`, `list_launch_choices`, `get_workflow_draft`). Each is
  a read made as the thread's owner, narrowed to the coordinator's reads plus that read's own grant
  (`runs.start` or `config.read`), offered only while the owner's credential holds it, and made on
  this daemon only. `get_daemon_resources` stays unoffered: host telemetry is outside the
  coordinator's reads.
- The coordinator's action gate (#1885, protocol 2.85, experimental flag `coordinator`): a
  coordinator tool that changes anything now proposes an action and answers "waiting"; the thread's
  owner reads it with its exact arguments (`coordinator.actions.list`) and approves or denies it
  (`coordinator.actions.decide`, which also needs the permission of the method it calls). The daemon
  makes an approved call once, as the approver, rechecking their authority at the call, under an
  idempotency key derived from the action id and only after the approval and the call's start are
  durably journaled; runs it starts are the approver's, and their events and audit records carry
  `via`. Denials return to the agent with the person's note; actions expire after
  `coordinator.actionExpiryMinutes` (24 hours by default), never into a yes; a call a restart left
  unanswered, or whose answer did not fit the tool's contract, is recorded `unknown`, never
  repeated, and an approval whose deadline passes before the call is dispatched is refused there
  with nothing attempted. Permission asks are never answered through it.
- Answers through the coordinator (#1889, experimental flag `coordinator`): the
  coordinator's `respond_to_approval` and `revise_input` are always-ask actions whose stored
  arguments carry the pending input as Attention shows it (question, options or form, live turn or
  revision token, a link to its card) beside the coordinator's suggested answer, and an approval
  binds that exact input. Approved, the answer is recorded as the person's own `human.answered`,
  with `via`. Permission asks are refused with a link to their card in Attention, "always" answers
  are refused, and an input that closed, changed, was asked again or belongs to another daemon by
  the time the call is due is not answered; the action records that truthfully.
- The coordinator can author workflow drafts (#1891, experimental flag `coordinator`):
  `create_workflow_draft`, `open_workflow_draft`, `edit_workflow_draft` (1 to 200 semantic
  operations), `review_workflow_draft`, `dry_run_workflow_draft` and `discard_workflow_draft`. One
  approval per draft: approving the create or open makes the person's own draft, which opens in the
  workflow editor, and covers its later edits, reviews and dry runs in that thread, each made as the
  person, bound at the effect to that exact draft, a covering approval still in force, the running
  turn and their current authority. Discard always asks. A stale revision reaches the agent as
  `CONFIG_STALE`. Nothing is published.
- The coordinator's run tools (#1893, protocol 2.87, experimental flag `coordinator`):
  `start_workflow`, `submit_request`, `cancel_run`, `continue_run`, the reconcile tools and a new
  `resume_run` reach the daemon only as approved actions, made as the approver under the preflight
  guards the person approved. A run admitted through the coordinator records the workspace, thread
  and action it came through, shown on its run view and as a line in its timeline. The daemon
  records it `verified` from its own coordinator's approved action; the public operator admission
  and Request commands (and their MCP tools) take no such field. `runs.admit` takes a linked
  caller's statement (`coordinator`, announced in `hello.admitFields`), recorded and shown as
  `caller-reported`, never as a run started through the coordinator. The record grants nothing; only the coordinator's own execution path may name this
  daemon's threads.
- Coordinator mandates (#1894, protocol 2.88, experimental flag `coordinator`): the agent
  may ask for a bounded standing approval with `request_mandate`, always shown as a card. The person
  approves it, optionally narrowing its count or time. A mandate names its tools, the exact
  workflows and runs it covers, a use count and an expiry, within the `coordinator.mandates` config
  (at most 200 uses and 168 hours; `maxActions: 0` turns mandates off). A covered call is made
  without a card, as the person who granted the mandate, rechecked at execution against that
  person's current credential and the mandate's state, and recorded with `via.mandate`; anything
  else falls back to a card. A mandate never covers permission answers, input revisions,
  continuations or publishing a draft. `coordinator.mandates.list` and `coordinator.mandates.revoke`
  show and end them; stopping the coordinator or closing the thread ends them too.
- Coordinator watches and notifications (#1895, experimental flag `coordinator`). The
  agent may watch a run the person can read with `watch_run` (until it finishes, needs attention or
  changes step) and tell the person something with `notify_user`. Both are coordinator-only tools,
  never offered over MCP. A watch is a daemon-side subscription on the run's log, never model
  polling. When it fires, the daemon starts one turn in the thread, after checking the owner's
  current credential again. That turn may only read, notify and turn watches off. A change in it
  runs only if a mandate granted earlier covers it, and nothing is left waiting as a card. Watches
  are bounded: 8 a thread, 24 hours and 50 wake-ups each. They end with their run, with
  `coordinator.stop` and with the thread. Watches start at most 12 turns an hour and a thread sends
  at most 10 notifications an hour. Notifications are kept in the thread's journal, and a daemon
  that restarts catches up on a watched run from where it left off. A `--read-only` daemon runs no
  watches.
- With the `project-memory` flag on as well, a coordinator thread uses project memory
  as its long-term memory (#1905). A session that opens fresh is primed with the same brief a step
  gets, and the thread's journal records only the brief's digest, entries and size
  (`memory.briefed`), never its text. The brief is sent only if, when the prompt is dispatched, the
  owner's credential still holds `memory.read` and the brief's scope is unchanged; otherwise the
  prompt goes without it and the journal records `memory.withheld`. The coordinator can call
  `memory_search`, a read over what the brief could draw on, and `memory_propose`, which only
  proposes a note: an audited private pending write that waits in the memory review for the
  thread's owner to accept it, whatever `memory.admission` says. Both follow the same opt-ins as
  steps (`memory.search`, `memory.marks`), need the owner's current `memory.read` or
  `memory.write`, and act on this daemon's memory only, never a linked daemon's.
  `memory_propose` is off under `coordinator.approvals.mutate: deny`.
- With the `agent-ui` flag on, the daemon keeps a person's agent-designed views
  (#1967, protocol 2.141): `ui.views.list`, `get`, `save`, `activate`, `pin`, `unpin`, `rename`
  and `delete`, and the notification `ui.changed`. A view belongs to the principal whose
  credential saved it, and anyone else's view answers as one that does not exist. A save never
  changes which revision its owner sees. Proposing and keeping are separate permissions:
  `ui.propose` saves a draft or a revision, and `ui.manage` activates, pins, renames and
  deletes, so a credential issued to an agent with `ui.read` and `ui.propose` can propose and
  can keep nothing. The daemon records who saved a revision from the credential the call came
  through, never from the request. An owner keeps up to 100 views and 20 drafts, and a draft
  nobody kept is removed after 14 days.
- With the `agent-ui` flag on, `ui.data.query` answers what a view shows (#1968,
  protocol 2.142). It takes a view, a revision and binding ids, never a query of the caller's
  own, and reads each binding through the daemon's own guarded methods as the person looking:
  a view shows exactly what its viewer may already read, whoever designed it. The method needs
  its own permission, `ui.data.read`, which a credential issued to an agent to read specs and
  propose does not hold, so a view is never resolved for the agent that wrote it. A binding the
  viewer may not read answers `forbidden` or `not-found` and the rest still answer. Results are
  an allowlist of typed fields with no event text, agent output or artifact bodies, bounded to
  100 rows and 64 KiB a binding and 256 KiB a call, and past 60 calls a minute a principal the
  answer is the retryable error `UI_RATE_LIMITED`.
- With the `agent-ui` flag on, a person can comment on their own agent-designed
  views (#1972, protocol 2.143): `ui.feedback.add`, `ui.feedback.list` and `ui.feedback.resolve`.
  A comment is anchored to the revision it was written on and optionally to one of its
  components, is kept in the view's journal so it survives a restart, and is always recorded as
  the person's own. Writing and resolving a comment need the person's own grant, `ui.manage`: a
  credential that may only propose (`ui.read`, `ui.propose`) reads the comments and is refused
  both. A new revision can name the open comments it addresses, which marks them
  "addressed in revision n" and leaves them open: only the person resolves a comment. Each view
  summary carries how many comments are still open. Anyone else's view, and its comments, answer
  as one that does not exist. A view holds up to 200 comments of at most 1000 characters each.
- With the `agent-ui` flag on, a view spec may say spec minor 1.1 and use four more
  data sources (#1976, protocol 2.145): `runs.countByTime` (runs per hour over a day, or per day over a week
  or thirty days, by status), `plan.dependencies` (the edges of a plan's dependency graph) and
  `workflow.nodes` with `workflow.edges` (one workflow's top-level graph), and three more
  component kinds to draw them: `timeline`, `workflow-graph` and `dependency-graph`. Each
  source is read as the person looking, through the same guarded methods and bounds as the
  rest. A count over time answers only buckets it counted in full, and a graph carries ids,
  types and names: never a prompt, a condition or a rationale. A spec that says 1.0 cannot
  use them, so an app that only knows 1.0 draws a placeholder for a 1.1 component.
- The daemon dashboard signs a browser in (#2006, flag `daemon-dashboard`):
  `POST /dashboard/api/session` turns a credential posted once into an in-memory session cookie
  (`__Host-orrery-dash` on the tailnet ingress; `orrery-dash` on loopback), and every request
  re-reads the credential, so revoking it ends the session. `POST /dashboard/api/rpc` dispatches
  only `dashboard.session` and `dashboard.overview`, an explicit list that a protocol addition does not widen. Each
  listener keeps its own rules, and the API routes add same-origin, custom-header and
  content-type checks; sign-in is rate limited; sessions are audited as `session.opened` and `session.closed` on the new `dashboard` transport.
- A signed-in dashboard page may read runs, one run, attention and agents (#2009),
  behind the `daemon-dashboard` flag. The browser's method allowlist grows from
  `dashboard.session` and `dashboard.overview` to also hold `dashboard.runs`, `dashboard.run`,
  `dashboard.attention` and `dashboard.agents`, still written out in code. Each is a read made
  as the session's principal, under its own grants and the dashboard read limit; every other
  method stays `AUTH_FORBIDDEN` to a session. The session's event stream follows the allowlist,
  so it now also names `runs`, `attention` and `agents`, with a run's id and position only for
  a run the session can see.
- A signed-in dashboard page on a hub may read the fleet and one member's rows
  (#2013), behind the `daemon-dashboard` flag. The browser's method allowlist also holds
  `dashboard.fleet`, still written out in code, and `daemon` on `dashboard.runs`,
  `dashboard.run`, `dashboard.attention` and `dashboard.agents` is accepted from a session. Each
  is a read made as the session's principal under its grants on the hub; a session whose scope
  there is restricted sees every member as `forbidden`, and no member is asked anything for it.
  The session's event stream follows the allowlist, so on a hub it also names `fleet` with the
  member's id, only when what that session sees of a member moved.
- A gate can refuse a run at `run.admit`, and the method then throws `HOOK_REFUSED` to
  its caller (`runs.start`). The method's failed `operation` audit record now names that gate in its
  target (`gate`: the hook's id, or `hooks` when the run's hooks could not be read). If the gate
  failed, the record also carries its fixed failure code (`gateFailure`). The record keeps ids and
  codes only, never the refusal's message or a reason the hook wrote. A durable admission
  (`runs.admit`) answers `recoverable-failure` instead and is audited as before (#2251).
- `orrery serve` reports live peer presence (#2254, protocol 2.166): `listening` while
  a step's turn is inside `inbox_wait`, `busy` while a turn runs, `idle` between turns,
  `disconnected` when no live process holds the run's lease, `unknown` only when another process
  drives the run (or for a bridged or coordinator thread participant). It is derived from the
  run's lease and the session the step holds, never from history. Before, every open participant
  read `unknown`. A presence-only change (a turn or a blocking wait began or ended) now sends
  `peers.changed` with `reason: "presence"`, at most one per run tree each half second, so the
  app's Messages tab follows it with no message written; such a frame re-reads the participants
  only.

#### daemon, agents, engine, core

- The coordinator answers. Behind the experimental `coordinator`
  flag, `coordinator.send` starts a turn on a host session opened for the thread through the
  engine's session factory, with no tools of its own, a deny-all profile, an empty scratch
  directory under the store and a session slot reserved for it outside `limits.maxAgentSessions`.
  Its tools are the shared operator registry's reads, run as the person who sent the message and
  narrowed to runs, artifacts, workflows, plans and agents; each call and result is journaled as
  digests and ids. Output streams as `coordinator.update`. A session idle for
  `coordinator.idleCloseMinutes` closes; the next turn resumes it or primes a fresh one from the
  journal, and a turn cut off by a restart is marked interrupted. `coordinator.stop` ends only the
  caller's own sessions and turns. A read that completes after its turn ended, its session
  closed or its owner's credential was revoked or rotated is withheld from the agent and journaled
  without a result. A new `coordinator:` config section (`agent`, `maxLiveSessions`,
  `idleCloseMinutes`, `approvals`) applies on restart. An agent is accepted only on a route that
  takes its own tools away; of the routes Orrery ships only the Claude Agent SDK route can,
  experimentally (#1904), and every other refuses with the reason.

#### daemon, app

- The coordinator can ask to publish a workflow draft (#1892, experimental flag
  `coordinator`): `publish_workflow_draft` is an always-asked action that no draft approval or
  mandate covers. The daemon reviews the person's draft itself before proposing it and stores that
  review with the action, so the approval card shows the exact diff, every new template a starter
  brings and the layout change, and the approval binds all of it. Publishing runs as the person and
  is refused, with nothing written and no folder made, if the draft, the workflow file, its
  templates or its layout changed since that review, if the draft was discarded and made again, or if
  the person may no longer publish. A new configuration generation is then active; runs already
  admitted keep the version and generation they captured.

#### daemon, cli

- The peer tools' stdio shim (`orrery mcp --toolset peers`) can be turned on for an
  ACP agent without MCP over ACP, on the owner's explicit opt-in only: the new experimental
  `peer-stdio-shim` flag (`experimental: { peer-stdio-shim: true }` or
  `ORRERY_EXPERIMENTAL=peer-stdio-shim`), with `peer-collaboration` on. Off by default. Its
  credential boundary is written down in docs/peer-collaboration.md ("The stdio shim's credential
  boundary"): the agent, and any other process running as the same OS account, can read the shim's
  session token, which reaches one participant's peer tools while its session lives and nothing
  else. A loopback address named in `trustedProxies` is refused on `/session-rpc` for a direct
  local shim too (fail-closed). The token now also ends with the session it was
  issued for (when the step puts it back, not only when the participant advances or closes),
  `/session-rpc` refuses a request from a trusted reverse proxy or one carrying relay headers, and
  each token's issue, binding and end is audited as a `session.token` record, by id. The scripted
  test agent can start stdio MCP servers (`stdioMcp`), and an end-to-end test runs two such agents
  through their shims and a real `orrery serve`.

#### daemon, cli, app

- an operator can cancel a peer message's deliveries not yet received
  (#377, protocol 2.101): `peers.messages.cancel` under `runs.control`, audited and absent on a
  `--read-only` daemon; `orrery peers cancel <messageId> --run <runId>`; and Cancel undelivered
  (Keep, then ✕ Confirm cancel) on a message in the app's Messages tab. Peer refusals are named
  on the wire as `PEER_WIRE_ERROR_CODES`. Off behind the `peer-collaboration` flag.

#### daemon, cli, protocol

- Session capability tokens and `orrery mcp --toolset peers` (#1855): a
  short-lived token bound to one subject at one generation and one toolset (a peer participant
  is the first subject kind), kept by the daemon as a digest in memory, revoked when the
  participant advances or closes, and taken only on `POST /session-rpc` from a loopback peer for
  its toolset's methods. A call holds its token and turn for its whole length, down to each
  mailbox write, which is refused under the journal's lock once either has ended.
  `orrery mcp --toolset peers` is the stdio MCP server Orrery can start beside an agent that
  cannot take its tools over ACP: it takes the token from `ORRERY_SESSION_TOKEN` (or a
  descriptor), reaches only a loopback daemon and lists exactly the tools the daemon says the
  participant may use. Off behind the `peer-collaboration` flag.

#### daemon, core

- The daemon dashboard has a decision record (ADR 0015), a flag,
  `daemon-dashboard`, and the option `startDaemon` takes for it (#2003): where the page's static
  files come from (an `AssetSource`), which listeners carry its routes, and its session limits.
  No route exists yet, so `/dashboard/` still answers the daemon's ordinary 404. Nothing is
  mounted unless the flag is on, the option is given and it lists a listener: none is a default,
  and listing the main listener refuses the start unless it is bound to loopback with no reverse
  proxy. A dashboard path is looked up only behind its listener's transport gate.

#### daemon, core, cli

- Coordinator threads get summaries, retention and export. Behind the
  experimental `coordinator` flag, a turn that takes a thread's unsummarized messages past
  `coordinator.summaryAfterChars` (default 24000; `0` turns it off) ends by asking the same session's
  model for a summary, with no tool answered meanwhile. The journal keeps it as
  `thread.summarized`, labelled as written by the model, and a fresh session is primed from it,
  marked as the model's notes rather than a record, plus the messages after it. A closed thread's
  content is purged `coordinator.retentionDays` after it closed (default 30; `0` keeps it), checked
  hourly and never on a `--read-only` daemon; a thread holding an action that is not settled, or
  one that ran with an `unknown` outcome not yet reconciled, is kept, and no purge removes one. `orrery coordinator export <threadId> [--out file]` writes one of your
  threads as text from the daemon's thread read, so it holds nothing you could not read there (the
  summary is not included). With `--out` it writes a new file that only you can read; on Windows, where that cannot be made sure
  of, `--out` is refused and the export is printed for you to redirect. No protocol change.

#### daemon, protocol

- A coordinator thread can take part in a run's peer collaboration as its
  owner (#1890, protocol 2.104, with `peer-collaboration` on too): `peers.join`, `peers.send`,
  `peers.inbox` and `peers.ack` under the new `peers.participate` grant, reached through four
  coordinator-only tools. Joining and sending are actions the person approves; reading the inbox is
  a read, and peer text is data. `peers.participants.list` lists such participants under
  `principals`.
- The coordinator designs and revises views (#1974, protocol 2.164,
  experimental flags `coordinator` and `agent-ui`): its gateway offers the ui reads, narrowed to
  `ui.read`, and `propose_ui_view` as an action. The first proposal of a view in a thread is a card
  whose arguments carry the daemon's reading of the spec under `proposed` (new or revision, the
  title, every data source it binds with the permission its read needs, and how many notes,
  components and addressed comments it has); an invalid spec is refused with the validator's
  issues. Approving it saves the person's own draft, recorded as an agent's revision from the
  thread and action (`author.via`), and covers later revisions of that view in that thread, made at
  once as the person. A turn a watch started never proposes a view, and no mandate covers one.
- a hub reads one member's rows and says when its fleet changed (#2012,
  protocol 2.97), behind the `daemon-dashboard` flag. `dashboard.runs`, `dashboard.run`,
  `dashboard.attention` and `dashboard.agents` take an optional `daemon`: the hub makes that one
  read of that member, by its fixed name over the enrolled link, and answers it as its own packet
  with the member's freshness beside it. A caller sees only what its grants on the hub allow, and
  a caller whose scope there is restricted sees no member. `dashboard.watch` on a hub also
  announces `fleet`, with the member's id, when what that watcher sees of a member changes, and
  members are read every 5 seconds only while such a watch is open. A browser session reaches
  these from #2013.
- `dashboard.signin.changed` (#2018, protocol 2.106), behind the
  `daemon-dashboard` flag: a store-wide push to subscribers holding `config.read` whenever the
  browsers waiting for approve-in-app sign-in change (a request made, approved, denied, voided,
  replaced or ended, including by expiry, which the daemon now times itself), so a client re-reads
  `dashboard.signin.pending` instead of polling. It carries no code, listener or address, is sent
  only where `pending` is answered (not `--read-only`), and never reaches a browser session.

#### daemon, protocol, cli

- the owner can see who is signed in to the dashboard and end one
  browser session without revoking its credential (#2017, protocol 2.98), behind the
  `daemon-dashboard` flag. `dashboard.status` (`config.read`) says whether the dashboard is
  served, each listener's URL, the role, the open session count and a hub's members;
  `dashboard.sessions.list` (`config.read`) lists sessions by a public id drawn apart from the
  cookie, with the credential, principal, listener, client address and times;
  `dashboard.sessions.revoke` (`config.write`, absent on `--read-only`) ends one, refusing its
  next request and closing its event streams at once. `orrery dashboard status` now asks
  `dashboard.status`, and `orrery dashboard sessions [revoke <id>]` lists and revokes. Audit
  records for a session name its public id. A browser session cannot call any of the three.

#### daemon, protocol, cli, dashboard

- approve-in-app sign-in (#2018, protocol 2.99), behind the
  `daemon-dashboard` flag. The sign-in page can "Ask the owner" instead of pasting a credential:
  it shows an 8-character code, and the owner approves it with `orrery dashboard approve <code>`
  (or `deny`), seeing waiting browsers with `orrery dashboard pending`. Approval issues a fresh
  read-only credential (`dashboard`, or `--preset viewer`; 7 days unless `--expires-at`) bound to
  the browser that asked, whose token nobody sees; the session is an ordinary one, listed and
  revocable like any other. `dashboard.signin.pending` (`config.read`), `dashboard.signin.deny`
  (`config.write`, audited) and `dashboard.signin.approve` (`permissions.grant` and `config.write`,
  every grant it issues and an unrestricted scope, rechecked right before it issues; audited). A request lasts 5 minutes, at most 5
  wait, asking is rate-limited, and three wrong codes void it. Absent on `--read-only`; not a
  browser session's.

#### daemon, protocol, core

- a daemon can read other daemons for its dashboard (#2012, protocol
  2.96), behind the `daemon-dashboard` flag. `dashboard.members` in the configuration names up to
  16 of its `remotes`; such a daemon is a hub and answers `dashboard.fleet`: each member's last
  overview, how fresh it is (`current`, `stale`, `never`, `refused`, `identity-changed`,
  `unsupported`) and a fixed word saying why. Each member is read with the read-only credential
  `orrery remote enroll <id> --dashboard` issued, only over the enrolled link and only after the
  member proved it is the enrolled workspace; nothing is written and nothing but
  `dashboard.overview` is asked. A member that stops answering keeps its last overview, marked
  with when it was last heard; a refused credential or a different daemon behind the link drops
  it at once. Held in memory only, so a restart starts every member at "not read yet". Members
  are shown only to a caller whose scope on the hub is unrestricted, each part under its own
  grant. Not yet open to a browser session.

#### daemon, protocol, dashboard

- A signed-in dashboard page is told when to reread (#2007),
  behind the `daemon-dashboard` flag. `GET /dashboard/api/events` is a server-sent event stream
  for a browser session: the `dashboard.invalidated` events a bearer client gets from
  `dashboard.watch`, under the same per-event checks, behind the same gate as the dashboard's
  other API routes, and only for the collections a session can reread. Those follow the
  browser's method allowlist, so a stream names a collection only once its read is one a
  browser may call (see #2009 for the reads the screens open). It is a new browser-facing route
  and adds no method to the browser's allowlist; `subscribe` stays out of a session's reach. The stream ends when the session or its credential
  does, at the latest on the 5 second revalidation interval, sends a heartbeat comment every 15
  seconds, and replays nothing. A session may hold 4 streams; a fifth answers 429
  `WATCH_LIMITED`. The page's follower rereads whenever the stream opens, drops and reopens, or
  says something it cannot read.

#### daemon, testing

- Prompt-injection fixtures and evaluation for the coordinator (#1896,
  experimental flag `coordinator`). Injected tool calls are placed in run logs, artifacts, permission
  asks, workflow files, memory notes, peer messages, linked daemons' answers and the app relay. A
  scripted stand-in model obeys every one of them. Through the real daemon and gateway, each change
  becomes a card for the person or is refused, and nothing runs without a decision. A turn started
  by a watch proposes nothing. A real-model pass is opt-in and never runs in CI
  (`ORRERY_COORDINATOR_INJECTION_LIVE=1`). The result is in `docs/coordinator-injection.md`. The
  coordinator's draft edit and review tools now say that draft text is untrusted data.

#### dashboard

- The daemon dashboard's first screens (#2009): sign-in (one credential field,
  posted once to `/dashboard/api/session`, never kept by the page) and the overview of one daemon:
  its name, release, protocol, uptime and mode, a count per run status that links to the runs list
  filtered by it, the waiting count, agent sessions against the cap, agent health, the host's
  readings with the snapshot's own warnings, and what the session can see. A part the session
  cannot read says "no access", "unavailable" or "not measured", never zero. The overview is read
  again every 1.5 s with `since`; while the daemon is away the page keeps what it last heard and
  says when that was, and a daemon restart returns it to sign-in saying so. Sign-out leaves no data
  behind, back navigation included. Every packet goes through a reader that agrees with the
  contract's decoder on every fixture case and is compared with the signed-in daemon and
  principal before it is shown. `pnpm --filter @orrery/dashboard dev:fixtures` plays back the
  contract's fixtures, one case at a time with `?case=<id>`.
- The runs, run, attention and agents screens (#2009). Runs lists what is active,
  then what finished, each filtered by the daemon and paged by its cursor, with each run's status,
  workflow, agent, host, what it waits on, last activity and how long it ran; a run lists its step
  attempts in order and what it waits on; attention lists what waits on a person, with the
  daemon's own count and where to answer (the Orrery app); agents lists kind, host, roles,
  handshake health and live sessions with their run and step. Status and structure only. The
  page follows the session's event stream and rereads what an invalidation names at once, and
  still rereads what it shows every 10 s (every 1.5 s while the stream is down), because an
  invalidation is a hint. The page now runs on Preact instead of React DOM, which takes the
  embedded module from 576.0 KiB to 346.5 KiB with the new screens included; the budget is
  unchanged.
- The Fleet screen and daemon switcher on a hub (#2013). A sign-in on a hub lands
  on the Fleet. It shows one card for the hub and one for each member, with its runs, waiting
  count and sessions (each a link to that daemon's rows), its link kind, and how current it is,
  in words: "Last heard" with the reason, "Not read yet", "Sign-in refused. Enroll again.",
  "This is not the daemon that was enrolled.", "This daemon does not serve a dashboard yet". A
  stale member's last numbers are dimmed, never shown as live. Totals cover only the hub and
  current members and say how many daemons that is ("Over 2 of 4 daemons"). A session that may
  not see members gets the hub's card and "No access" for the others. The runs, run, attention
  and agents screens show one member at a time under `/dashboard/daemons/<id>/` and say which.
  On a daemon that is not a hub none of this is drawn or read. The embedded module goes from
  347.4 KiB to 363.1 KiB of the unchanged 576 KiB budget.
- The daemon dashboard (#2002) is now an experimental feature, off by default (#2020).
  An owner turns it on with `experimental: { daemon-dashboard: true }` in `orrery.config.yaml`
  (read when the daemon starts), or `ORRERY_EXPERIMENTAL=daemon-dashboard`; `ORRERY_INCUBATING` no
  longer turns it on. The daemon logs the flag's warning when it starts with the flag on, and the
  Settings review shows it before a change that turns it on is saved. With the flag on,
  `orrery serve --dashboard` serves a read-only page on loopback, and on the local network or the
  tailnet only with `--dashboard-lan` or `--tailnet-ingress`; every browser signs in with a
  credential or the owner's approval. The supported listeners do not expose the page to the public
  internet by themselves; do not put a port forward, a tunnel or Tailscale Funnel in front of it,
  because the daemon cannot detect a plain TCP forward. A hub's members and their CLI read the
  same opt-in from their own workspace. The guide is `docs/daemon-dashboard.md`.

#### dashboard, daemon, cli

- The daemon dashboard has a web bundle, `packages/dashboard` (#2008):
  a React page on the design system, built with Vite into content-hashed files and embedded in
  the daemon's single-file bundle, so the desktop app's daemon and the server bundle carry it
  with no file beside them. Under the `daemon-dashboard` flag, on a listener the caller names, the
  daemon serves it under `/dashboard/` behind the listener's transport gate and the route's own
  `Origin` and fetch-metadata checks: the shell with `no-store`, hashed files as immutable, a
  strict Content-Security-Policy and the other policy headers on every response, 404 for any
  path the bundle does not hold or that is encoded or climbs out, and 503 in a build without the
  bundle. For now the files are served only on the loopback `main` listener; the tailnet
  ingress answers 404 under `/dashboard/` until it shares the session routes' configured
  ingress-origin rule. The page is a placeholder shell until its screens arrive.

#### deploy

- Releases from the 0.10 line can carry a signed headless server bundle for Linux
  arm64 hosts, `orrery-server-X.Y.Z-linux-arm64.tar.xz`, built natively on an arm64 runner and
  signed by the same workflow identity as the linux-x64 bundle; it is optional while it
  incubates. `orrery-release.py stage --bundle` and `fetch-bundle` pick the bundle for the
  machine they run on, and `fetch-bundle --platform` names one. `auto-update` on an arm64 host
  now says that the update feed offers linux-x64 bundles only before it downloads anything
  (#1858).

#### design

- The primitives an agent-designed view is drawn with (#1969): `Stat` (a count and
  its noun), `StatusCounts` (runs per status, each with its glyph, word and count), `BarList`,
  `DataTable` with typed cells, `ViewStack`, `ViewGrid`, `ViewSection`, `ViewFrame` and `Note`.
  Each is token-bound, reads the same in greyscale and to a screen reader, and takes no colour,
  tone or markup from its caller. New tokens: `data-bar`, `data-track`, `mark-bar`,
  `data-table-max-height` and `view-col-min`. All are at `#preview` in both themes and both
  densities. Nothing uses them yet; views are off behind the `agent-ui` flag.

#### docs

- the peer collaboration operator and recovery guide (#377): where the mailbox lives
  across SSH hosts and delegated daemons, every limit with its default and ceiling, a symptom
  table for each delivery state, crash and restart behaviour, and how to produce the five-agent
  evidence report (`node tools/peer-evidence-report.js`). The report labels the evidence as
  fixture evidence (level `synthetic`), validates each run and judges its status from its
  results, and reports a run that skipped a required case as incomplete (exit status 3).
  `MULTI-MACHINE.md` gains a peer collaboration section.
- The coordinator has its own page, `docs/COORDINATOR.md` (#1907, experimental flag
  `coordinator`): what it is and how to turn it on, which agents can host it, threads, its tools by
  effect with their approval rules, the action gate, mandates, why it never answers a permission
  ask, drafts and publishing, run tools, messaging, watches, memory, linked daemons, the app relay,
  each topology's limits and its other limits. `docs/mcp-operator.md` lists which tools an outside
  MCP client gets and which stay with the coordinator, and `docs/daemon-security.md` covers the
  gateway's watches, memory tools, linked daemons and app relay.
- Agent-designed views (experimental flag `agent-ui`) are documented (#1978).
  `docs/AGENT-UI.md` says what a view spec is, how a view is proposed, revised and kept, and
  what the security model does and does not cover; its tables of components, data sources,
  fields, limits, issue codes and grants are generated from the registries and held to them by
  a test. `docs/daemon-security.md` says who may propose and who may keep, and that the legacy
  `ui.write` grants nothing; `docs/mcp-operator.md` lists the five tools and the `orrery ui`
  commands; `docs/design/100-agent-designed-views.md` is the Views surface as built. A handoff
  note beside the fixtures (`packages/protocol/fixtures/agent-ui-v1/MOBILE.md`) says what a
  phone could draw of a view and which fields a device projection would have to withhold.
- `docs/peer-collaboration.md` fills in participants and groups (scope, group
  visibility, addresses, generations, delivery modes, closing, presence as `main` computes it),
  messages and delivery states (admission, idempotency, the eight states and when each counts as
  received, ordering, the at-least-once window, expiry and cancel), the five peer tools with
  checkpoint delivery and inbox turns, and how the outbound peer tools differ from the inbound MCP
  operator interface (#327). The skeleton banner is gone (#2254).

#### engine

- Peer participants and their mailboxes are served (#373, #375): one `PeerService`
  over the scope's mailbox journal registers an agent step whose node selects `collaboration` once
  its session opened, keeps a retried or replaced session the same participant at the next
  generation (the old one's calls are refused as stale), discovers peers in shared groups only,
  admits, claims, confirms, releases, acknowledges, waits and cancels with every rule checked
  against the journal, asks the run owner's live grant at each operation, and lets the
  participant go when the step ends. Off behind the `peer-collaboration` flag.
- Peer messages reach an agent step at prompt boundaries on every route: waiting
  messages are framed under a fixed notice with their verified senders and sent with the next
  prompt, counted received only once the turn that carried them completed (a cancelled or failed
  turn hands them back marked as a possible repeat), and messages that arrived during the last turn
  get up to the node's inbox turns (default 1). Never into a running turn, and never on a delegated
  step. The run records an `agent.peer.delivered` step event with ids and counts only. Off behind
  `peer-collaboration`.
- Peer message text is framed so it cannot pass for Orrery's own: every line break a
  reader may take as one starts a quoted line, and control characters are made visible. A step
  that may send or discover in its collaboration group is refused at session open, naming the
  step, when its session cannot carry the peer tools; a direct `orrery run` of a workflow that
  selects collaboration is refused at launch. Off behind `peer-collaboration`.
- Project memory has one writer (#1395): a memory service that decides whose run
  this is from the root run's sealed, verified actor and the exact credential behind it (never
  from vars or caller fields), makes the daemon owner's own entries active at once and anyone
  else's a proposal, keeps a user's entries placed everywhere in their user-memory home, places
  repo entries only in the repository `memory.repo` names, and finishes an interrupted forget when
  asked again. New `memory.read` and `memory.write` grants are in the owner preset only. Nothing
  constructs the service while the `project-memory` flag is off.
- Each agent step is told what project memory holds for it (#1396): a brief composed
  from the entries its run may read, pinned core first, then notes ranked by place, kind, trust
  and recency, within a token budget (`memory.briefTokens`, 1,500 by default). Each line shows the
  entry's kind, trust, age and source. Private entries need `memory.privateEntries`, and a step's
  scope is never wider than its run was admitted with. A template that never mentions memory gets
  the brief after its task, and one may place it once with `{{ memory }}`. The step's turn event
  records the entry ids and the brief's hash, never its text, and its prompt preview is withheld.
  Delegated workers get no brief. Nothing is composed while the `project-memory` flag is off.
- A node that opts in to steering can take text into its running turn: a peer's
  `steer` request, and a person's guidance for any agent step, through one live delivery that
  steers natively on Codex app-server (`turn/steer`) and on the Claude Agent SDK (Orrery's
  PostToolUse hook at the turn's next tool call), and otherwise waits for the next prompt. Never a
  second prompt; bounded per step visit and per minute; every attempt audited by ids, sizes and
  fixed reasons, never text or an error's message. Claude Code does not confirm that a hook's text reached the model, so a peer message
  steered there is also delivered again at the next checkpoint, marked as a possible repeat. A
  Claude Agent SDK session that takes steers starts cold, without a prewarmed spare. Off behind
  `peer-collaboration`.
- Plugins get the same lifecycle events and gates through `api.lifecycle.on` and
  `api.lifecycle.gate` while the `hooks` flag is on.

#### engine, cli

- Consolidation now runs (#1402). With `memory.consolidate.enabled` (off by
  default), the daemon runs the shipped `memory-consolidate` workflow after each request ends, and
  at start catches up on recent requests that ended unconsolidated. One agent (the `reviewer` role,
  or `memory.consolidate.agent`) is shown the request's record and shared notes, never a person's
  own; its answer is checked against the record and only what survives is written, as proposals.
  Its nodes refuse a run a client started. The run is shown only to who may read the request's
  own run. It runs, and writes, only while both the admitted and the live configuration enable
  it, checked again at the write. A failed run writes nothing and is retried at the next start. Only while the `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### engine, core, agents, cli

- Consolidation has a per-request spend cap (#1402).
  `memory.consolidate.maxBudgetUsd` bounds what one request's consolidation spends, all its
  attempts together: each attempt's agent step is capped at what earlier ones left, counted from
  the spend the agent reported (a session that reported none counts as its whole grant), and a
  request with nothing left is not tried again. Claude Code enforces the cap, so with one set only
  an agent with `driver: claude-agent-sdk` consolidates; any other is refused before it starts.
  A `usage_update`'s cost is now kept as a number in the run's record. Only while the
  `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.

#### engine, daemon

- `message_agent` and `operator.controlSession` reach a running step through
  the shared steer-or-checkpoint live delivery (behind the experimental `coordinator` flag), the same
  module peer steering uses, for steps outside a collaboration group. A route with a native steer
  takes the words into its running turn; an ACP step now takes them at its next prompt, marked as
  from a person, and words no prompt took are dropped when the step ends and the run log says so.
  `delivery` maps the module's outcome: `steered` (or `unknown` when the route could not confirm),
  `next-prompt`, or `not-deliverable` when it refused, including over the per-step or per-minute
  steering bound. Words held for the next prompt count against those bounds just as steered words
  do, so a route with no native steer cannot pile up more. Never a second prompt. No protocol change.

#### engine, daemon, agents

- The launch hook for the peers stdio shim (#1855): a local MCP
  server can name a stdio stand-in (`stdioFallback`) for an agent that cannot take it over ACP,
  and the step's `orrery-peers` server names `orrery mcp --toolset peers` with a provisional
  session token in the shim's environment only. The token works only once the session opens and
  is bound to the generation that open reserved, and it is revoked if the open fails. A listing
  made with the token is taken as readiness only: it shows the bearer reached the daemon, not
  which process held it. Calls
  through the shim run in the turn the step's session is running when they arrive (the session's
  own turn id, cleared when the turn ends), and an answer is never given to a later turn. Off
  behind the `peer-collaboration` flag.

#### engine, daemon, cli

- `orrery serve` runs peer collaboration's mailboxes (#375): the peer
  service is built over the store's mailbox journal (refused on a store that cannot keep it
  durably), recovered at start (claims a stopped process held come back as possible duplicates,
  expired messages are written, participants of finished runs are closed, nothing is reopened),
  swept on time, fenced by the run's lease, and checked against the run owner's current
  `peers.use` at every operation: a revoked grant closes the participant as `revoked`. Refusals
  and mailbox facts go to the audit log with ids only. Off behind the `peer-collaboration` flag.

#### engine, daemon, cli, protocol

- Peer collaboration wired end to end behind the
  `peer-collaboration` flag (#1853): one `orrery-peers` server per collaborating step, with its
  tools bound to the generation the open enrolled and receipts settled at the end of the turn;
  `orrery serve` hands the daemon the peers toolset over `/session-rpc`, the stdio shim launcher,
  the operator reads and an operator steer (`peers.steer`, protocol 2.103) through the engine's
  live delivery; a step whose node opted in to steering gets a live delivery; `orrery run` refuses
  a collaborating workflow, which needs the daemon. The delegation bridge's remote end is served as
  `peers.bridge.*` (protocol 2.102): a parent acts on the delegated run's mailbox only through the
  mirrors it registered itself (another principal with control of the run cannot act as them),
  and a restarted parent still threads replies. The five-agent proof also runs
  at level `durable`, over the journal with a restart and a dropped tunnel, and reaches `passed`.

#### hooks

- Hooks are a new experimental feature, off by default (#1950). An owner turns them on for
  one daemon with `experimental: { hooks: true }` in `orrery.config.yaml` (read when the daemon
  starts), or `ORRERY_EXPERIMENTAL=hooks`. A hook is a program or an HTTPS request the owner
  configures that Orrery runs at its own lifecycle points. The guide is `docs/hooks.md`.
- Most hooks observe: runs, steps, agent sessions, tool calls, permission decisions,
  asks, artifacts, plan and memory changes, remotes and the daemon itself. Observe deliveries are
  journaled under the store and delivered at least once, with a stable delivery id, retries and
  recovery after a restart.
- At seven gates a hook may make Orrery's decision stricter, never looser: `run.admit`,
  `step.pre`, `prompt.pre`, `tool.pre`, `permission.request`, `step.completing` and
  `memory.admitting`. No decision can allow anything: a hook that succeeds without one adds no
  restriction, and an ask or a deny Orrery already reached stays. A hook that is untrusted, fails or
  times out takes its gate's failure outcome instead: `tool.pre` always denies,
  `permission.request` leaves the ask for the person, and the other gates block, fail or hold unless
  the hook sets `onFailure: continue`. Which tool calls a hook sees depends on the agent's route.
- A hook runs only after the owner trusts exactly the definition and program they
  reviewed, by digest, and Orrery runs its own pinned copy. An edit to either ends that trust.
  Trusting is a separate act: saving or applying a configuration never does it. The new
  `hooks.trust` permission belongs to the owner preset only.
- Command hooks run on the daemon's host with the daemon's own account, outside any agent
  sandbox. Their answers count only on a Linux host with bubblewrap; on Windows and macOS they are
  refused. `http` hooks post only to addresses in `hooks.http.allowedUrls` (none by default), over
  `https` except to loopback, and can be signed. The `mcp` and `orrery` handler kinds can be declared
  but are not available in `orrery serve` yet: their deliveries are skipped, and a gate counts them
  as failed.
- What a hook receives is redacted and bounded. Prompts and tool output go as a length and
  a digest unless the hook sets `payload: full`.

#### protocol

- Groundwork for a phone companion (#472): the v1 mobile read contract (session,
  runs, attention and artifact packets, and the `mobile.invalidated` notification) with a strict
  decoder and shared fixtures. No method is registered yet, so nothing changes for a client or a
  daemon. The `mobile-companion` flag is registered for the work that follows; nothing consults
  it yet.
- 2.165 adds an optional `usage` to the `operations` of a `runs.get`: the reported
  cost per currency, how many of the run's agent sessions that counts, and its child runs (#1820).
- The operator reads a coordinator needs (protocol 2.84, behind the experimental
  `coordinator` flag): a `status` filter on the runs page, open inputs across every run the
  caller can see, and the `agents`, `plans`, `planItems` and `schedule` collections. The MCP
  operator adds `list_daemons` (this daemon only for now), `list_agents`, `get_plan`,
  `get_schedule`, `get_workflow_draft` and `get_dry_run_report`, each offered only when the daemon
  advertises it and the credential allows it.
- Reach a running agent through the operator (protocol 2.86, behind the experimental
  `coordinator` flag): `operator.liveSession` and `operator.controlSession` over the existing live
  session methods, checked against the caller's grant and its sight of the exact run, and the
  tools `get_agent_session`, `message_agent` (the exact text, 16 KiB at most) and
  `set_session_control` (model, effort or stop-task; never permission mode or MCP servers).
  `runs.controlSession` now says where a message went: `steered`, `next-prompt`, `unknown`, or
  `not-deliverable` with the reason and, for a parked run, what to do instead. The run log records
  who sent it and by which route, never the words. The coordinator does not offer the two writes
  until approvals land.
- Protocol 2.130 to 2.135 add the hook methods (`hooks.list`, `hooks.get`,
  `hooks.trust`, `hooks.revoke`, `hooks.test`, `hooks.deliveries.list`, `hooks.deliveries.retry`),
  the `hooks.changed` notification, the `hook.ran` event and the codes `HOOK_UNTRUSTED`,
  `HOOK_REFUSED` and `HOOK_BLOCKED`. With the flag off none is offered.
- Agent-designed UI has its contract (#1965, protocol 2.140): view spec v1, a
  catalog of ten components and twelve read-only data sources, and a validator with size and
  depth limits that refuses code, markup, styles, URLs and hidden characters. Behind the
  `agent-ui` flag a daemon answers `ui.catalog` and `ui.views.validate` under a new permission,
  `ui.read`, which the owner preset gets only while the flag is on. Nothing draws a view yet.
- Protocol 2.163 adds `context.hookNotes` to a permission ask (#2251). It carries the
  note each `permission.request` hook answered `continue` with: the hook's reference and id and its
  text, redacted of the run's secrets, at most 500 UTF-16 units and 8 notes. A note comes only from
  an answer that was taken. A denied ask or a failed hook carries none.

#### protocol, daemon

- Protocol 2.83 adds the coordinator's thread methods behind the experimental
  `coordinator` flag: `coordinator.threads.list`, `.get`, `.open` and `.close`, `coordinator.send`,
  `coordinator.cancelTurn`, `coordinator.stop`, and the tool gateway `coordinator.tools.list` and
  `coordinator.tools.call`, with the `coordinator.changed` and `coordinator.update` notifications.
  A new `coordinator.use` permission covers them; the owner preset holds it only while the flag is
  on, and it is stored apart in the credential record so an older release still reads the file. A
  thread belongs to the principal that opened it, and another principal's thread answers as one
  that does not exist. With the flag off none of the methods is listed or answered. This release
  serves them from the thread journal with no agent behind it: threads open, read back and close,
  and a message is recorded, but no turn starts yet.
  `coordinator.threads.get` answers a bounded page (item and byte limits across messages, turns,
  tool calls and actions) with a continuation cursor, `coordinator.threads.list` pages by cursor,
  `coordinator.cancelTurn` cancels only the turn it names, and `coordinator.stop` stops only the
  caller's own sessions, turns and mandates.
- The daemon dashboard has its read contract and its first two reads
  (#2004, protocol 2.92), behind the `daemon-dashboard` flag. `dashboard.session` says who the
  caller is, that the surface is read-only, and which sections it may read; `dashboard.overview`
  counts runs by status, open gates, session slots and agents by health, and carries the host
  snapshot. Each section answers `ok`, `forbidden`, `unavailable` or `not-measured` on its own,
  so a missing value is never a zero, and each count is the one the caller's own direct read
  returns. Neither reply carries a run's variables, agent output, artifact bodies, error text or
  configuration. `since` at the current revision answers `unchanged`, and the revision moves when a
  host metric turns stale, not only when a new sample is taken. Row schemas and limits that
  the dashboard shares with other read clients are in a neutral module, `read-projections.ts`.
- The daemon dashboard lists what its overview counts (#2005, protocol
  2.93), behind the `daemon-dashboard` flag. `dashboard.runs` pages runs with a status filter,
  `dashboard.run` answers one run with its step attempts and open asks, `dashboard.attention`
  pages open gates and permission asks and then failed runs, and `dashboard.agents` lists agents
  with their health, session use and the steps in progress on them. Every row is one the caller's
  own `runs.list`, `runs.get`, `inputs.list` or `agents.list` returns, and a run outside the
  caller's scope answers the same not-found as one that does not exist. Rows are status and
  structure: no launch variable, prompt, agent output, artifact, gate question or option, path,
  configuration or error text, and a failure is its code. A reply holds 100 rows and 256 KiB at
  most and says `truncated` past either; a cursor from another daemon boot, caller or filter
  answers `restartRequired`. Each credential may make 120 dashboard reads a minute; past that
  the answer is the retryable `RATE_LIMITED` refusal, and other callers are not affected.
- A dashboard client is told when to reread (#2007, protocol 2.94), behind
  the `daemon-dashboard` flag. `dashboard.watch` on the socket starts a stream of
  `dashboard.invalidated` notifications, each naming a collection (`overview`, `runs`,
  `attention`, `agents`, `session`) and, for runs and attention, the run and its event position.
  It carries no title, status, text or count. Each one is derived from a run, step, ask or agent
  notification that passed the existing notification check for that caller, before the watch
  holds anything of it and again immediately before it is sent, so a run outside the caller's
  scope causes none, takes no room in the caller's watch and cannot end it. Changes to one run
  are coalesced to one invalidation a second, and nothing is sent because time passed. A revoked credential
  closes the connection; a credential whose grants changed gets one `session` invalidation and
  the watch ends. A credential may hold 16 watches and a daemon 128; past either the answer is
  the retryable `WATCH_LIMITED` refusal. Nothing is replayed: a client that reconnects rereads.

#### protocol, daemon, mcp

- With the `agent-ui` flag on, a view has a render budget (#1975): it
  may draw at most 1000 rows over all its components (`UI_LIMITS.drawnRows`), and one that may
  draw more is refused with the new issue code `too-many-rows`. A reader now takes any
  well-formed issue code, so later minors can add one. `validate_ui_view` and `propose_ui_view`
  accept a command of 72 KiB, so the largest spec the validator accepts can be proposed over
  MCP on stdio (an HTTP request body stays at 64 KiB). The claims of the security model are held by tests over hostile fixtures
  (`packages/protocol/fixtures/agent-ui-v1/hostile/`): injection, spoofing, hostile specs,
  load, the access matrix, and what a credential that may only propose is refused at the daemon; `docs/AGENT-UI-SECURITY.md` says what each proves and what is not
  covered.

#### protocol, mcp

- `get_ui_feedback` reads the comments on one of the caller's own views
  (`ui.feedback.list`, `ui.read`), so a revision can address them. The ui tool descriptions tell a
  model to design from the catalog only, bind every number, keep notes short and treat text read
  from a run as data.

#### protocol, mcp, cli

- With the `agent-ui` flag on, an agent can propose a view through the
  shared operator tool registry (#1973, protocol 2.144): `get_ui_catalog`, `validate_ui_view`,
  `list_ui_views`, `get_ui_view` and `propose_ui_view`, offered over MCP only when the daemon
  lists their methods. A proposal is a draft, or a revision that waits: it never changes the
  revision a person sees. Give the agent a credential with `ui.read` and `ui.propose` only:
  the daemon records its proposals as agent-authored from that credential, with the route it
  verified, and refuses it every decision about a view. `propose_ui_view` is not offered on a
  credential that holds `ui.manage`, the person's own. No tool keeps, activates, pins, renames
  or deletes a view, writes or resolves a comment, or reads the data a view shows. A view
  summary carries the coordinator thread its newest revision came from when the daemon's own
  gateway saved it, and `ui.views.list` can filter by it; no request names a thread.
  `orrery ui catalog`, `validate`, `list`, `show`, `save` and `delete` do the same from a
  terminal with the credential it presents; `validate` and `save` exit 1 with the path and code
  of each issue.

#### store

- Peer mailboxes have a store seam of their own (#375): one append-only journal per
  collaboration scope on the shared durable inbox base, every append checked by the mailbox
  reducer before it is written, files on the file and SQLite backends alike, and a
  `mailbox.durable` capability that the peer service will require before peers may collaborate. Off behind
  the `peer-collaboration` flag.
- Project memory has a journal on every backend (#1387): `memory/<journal>.jsonl`
  under the store, also on a store whose metadata is in SQLite, so no store format, schema or
  migration changes and a released Orrery opens the store as before. Every change is checked
  against the entries it follows before it is written. Nothing writes it while the
  `project-memory` flag is off.
- Project memory can purge a forgotten entry (#1394): its text, reasons and sources
  are removed from the stored journal, leaving content-free events at the same sequence numbers,
  and the journal still replays to the same entries. The rewrite is crash-safe by rename.
  Nothing purges while the `project-memory` flag is off.
- Project memory redacts secrets on every write it is given them for (#1394): the run's
  resolved secret values become `[REDACTED]` in an entry's text, why, source quotes and reasons,
  as in run records. The store contract now lists where a purged entry can still exist (backups,
  run records that received it, agent-side memory) and what is done about each.
- The user-memory home has its own backup and restore (#1394): one owner-only file
  holding the home's owner, identity and journal, taken without stopping writers and restored
  whole into an empty place for the same principal. Store backups do not include the home.
- The user-memory home now opens on Windows too (#1394): its folders are created with
  a protected DACL that names only the user and SYSTEM (the profile's own inherited ACL also
  admits Administrators), and every open checks the home, its marker and identity through the
  packaged native boundary; a home that is not private is refused and never repaired. A native
  Windows job checks it as two standard users. Nothing opens it while the `project-memory` flag
  is off.
- Project memory has a user-memory home (#1394): a user's own entries that apply
  everywhere are kept once per OS account, in its state directory with owner-only permissions
  and an identity of its own, so every workspace of that user reads them and no other user can.
  Nothing opens it while the `project-memory` flag is off.
- Coordinator threads have a journal on every backend: `coordinator/<threadId>.jsonl`
  under the store, a new directory an older Orrery never opens, so no store format, schema or
  migration changes. Every append is checked against the thread it follows, and an append that
  loses its sequence number to another writer checks again. A closed thread can be purged: each
  event becomes a content-free placeholder at the same sequence number, crash-safe by rename. The
  thread's id and owner are kept, and each event's time and former type; no text, digest, id it
  named or other person is. Reads never create the directory and never show an append that did
  not finish. With the `coordinator` flag off every call is refused and
  nothing is created on disk.
- A note a hook holds back is kept as a `memory.held` record in the memory journal. A
  release from before this one refuses a journal that has one rather than admit the note.
- Agent-designed views have a journal on every backend (#1963):
  `ui-views/<viewId>.jsonl` under the store, also on a store whose metadata is in SQLite, so no
  store format, schema or migration changes and a released Orrery opens the store as before.
  Every change is checked against the view it follows before it is written: only a person's own
  event keeps a draft, moves the current revision, pins or deletes, and a view holds its newest
  50 revisions. Deleting a view can purge its title, specs and comments from the log; a backup
  taken earlier still has them. Nothing writes the journal while the `agent-ui` flag is off.

#### testing

- The scripted agent can advertise MCP over ACP and make tool calls on the servers
  Orrery declares for its session (`mcpOverAcp`, `turnCalls`, per-deliverable `mcpCalls`), with
  placeholders filled from earlier answers, so peer tool tests need no model.
- peer collaboration was run once with five agents on a real model (#1856). They asked,
  answered and reported to each other, an operator's steer reached a running turn, and one message
  held back during a daemon restart was delivered once afterwards. The second daemon ran on the same
  machine, over loopback SSH. Crashes at every step, quotas under load and two separate machines were
  not tested with a real model.
- the five-agent proof of peer collaboration (#1856): `runFiveAgents` drives any
  `PeerService` through a question, two answers and a report to all across five agents (two
  visits of one agent, a checkpoint-only agent replaced by a shim session, an SSH-host agent and a
  delegated one), with seeded faults (replay, killed sender and recipient, revocation, expiry,
  cancel during delivery, a full mailbox, steering) and writes JSON evidence. Every case is
  required and has a result; a run that skipped one (a durable restart, the dropped tunnel) is
  `incomplete`, never `passed`, and the evidence is marked `synthetic`: it drives the service
  directly and is not a native five-agent qualification. The two-daemon workflow also runs on pull
  requests into `feature/**`; it does not run this fixture.
- the native peer evidence (#1856) now runs all eleven required cases through real
  Claude Code processes, so its report can be `passed`. Nine steps share one scope: one runs on an
  SSH host over loopback ssh, one is delegated to a second `orrery serve` over SSH, and one runs on
  an ACP agent without MCP over ACP that a daemon restart moves onto the stdio shim. The run kills
  a sender's agent after its message was admitted, revokes the owner's `peers.use` while a
  delivery is claimed, and cuts the delegation tunnel with a message pending. The **Peers native**
  workflow installs sshd and the ACP adapter, and fails unless the report is `passed`. It runs on
  one Linux runner over loopback and shows nothing about a real model's behaviour.
- a two-daemon test that an agent on an SSH host gets the peer tools through the
  session tunnel and reads, acknowledges and replies with them (#2254).
- native evidence for peer collaboration (#1856, #1854). A real `orrery serve` with the
  flag on runs five collaborating steps as real Claude Code processes on the Claude Agent SDK
  route. A scripted stand-in model drives them, and each agent makes its own peer tool calls. The
  run covers checkpoint delivery in an inbox turn, an operator's `peers.steer` into a running turn,
  a replayed send, a full mailbox, an expiry, an operator's cancel, and a daemon restart over the
  journal with an agent holding a claim. It is recorded at the new evidence level `native`, which
  `tools/peer-evidence-report.js` accepts with the route it ran on. The four cases it cannot drive
  are skipped with why, so the run is `incomplete`. It shows nothing about a real model's
  behaviour. The new **Peers native** workflow runs it on pull requests into `main` that touch peer
  code, and on demand.

### Changed

#### agents

- the Claude Agent SDK route moves to SDK 0.3.346 with Claude Code 2.1.346 (#1124).
  With `nativeToolHook: experimental` only that Claude Code image (Linux x64,
  `sha256:b76dfbed1b73751a5485bb8d44ea15325854909ac82010a77143b6210c220d06`) is admitted, so a
  machine that still has an older Claude Code (such as 2.1.337 or 2.1.340) is refused until it updates.
- closing a `driver: claude-agent-sdk` session now stops Claude Code itself and leaves
  what it started running (a dev server, a watcher), as the ACP route does. A Claude Code that has
  not exited 5 seconds after its input ends gets SIGTERM, then SIGKILL. Its whole process group is
  still killed when a host grant is revoked, a turn does not end after an interrupt, the session
  fails or never opens, and for a prewarmed Claude Code no session took. SSH hosts are unchanged.

#### core

- Project memory (#1387) is now experimental instead of incubating (#1814): still off
  by default, an owner turns it on with `experimental: { project-memory: true }` in
  `orrery.config.yaml` (or `ORRERY_EXPERIMENTAL=project-memory`) on the daemon and where
  `orrery memory` runs. The daemon logs its warning when it starts with the flag on, and the
  Settings review shows it before a change that turns it on is saved. `ORRERY_INCUBATING` no
  longer reaches it. It moves to stable only when the memory benchmark's gate passes (#1391).

#### rename

- names from before the rename to Orrery are no longer read: `ORCA_*` variables,
  `orca.config.*` found by discovery, `${ORCA_RELEASE}`, `type: orca-daemon`, `orca://` links and
  the old feed-token folder. A leftover config name or placeholder is refused with the new name to
  use, and ignored variables are named on stderr. The store and desktop settings still
  move once by themselves, also straight from 0.8, and a workspace's saved permission rules and
  pinned SSH host keys keep working where they are. See
  [Renaming from ORCA](docs/UPDATING.md#renaming-from-orca) (#1813).

#### store

- Windows now carries a store forward to a new store format, as Linux and macOS do. Until now every Windows carryover was refused and the store stayed on its old format. The design (#910) is checked by the new automated power-cut test on NTFS (#947), which replays the carryover's writes to every flush point and to sampled states between flushes (random cuts and torn writes) and found the store intact or correctly refused in each. Restoring a Windows backup is not supported yet. Switching a store to SQLite or back is still refused on Windows.

### Fixed

#### agents

- Codex app-server: Orrery now starts Codex with its `apps` feature off (`-c features.apps=false`). A Codex signed in with ChatGPT turns that feature on, and the `codex_apps` server it starts made Orrery refuse every session (`codex-mcp-unconfigured`) (#2328).
  A managed Codex config that turns it back on still refuses, and the refusal now says where to turn it off.

#### app

- The desktop app now ships the daemon's host telemetry worker, so host CPU, memory and disk readings work with the bundled daemon instead of all reading as unknown (`source-failed`).
- Settings › Dashboard now says to start the daemon with `orrery serve --dashboard` when the
  dashboard is not served, instead of naming a configuration setting that does not turn it on.

#### cli

- `orrery remote enroll` in a new workspace stamps the store's format before it writes the workspace identity, so the first `orrery serve` afterwards opens the store instead of refusing it as one "written by an Orrery release before 0.7" (CARRYOVER_REQUIRED). A store that needs carrying forward is refused before anything is sent to the remote.
- A finished `orrery` command now exits on its own instead of through `process.exit`. On
  Node 24, `process.exit` could hang forever when a background compile was waiting for a garbage
  collection, so a command run over ssh (a remote `orrery auth issue`, `list` or `revoke` during
  enrollment) sometimes never returned and the caller gave up after 60 s. A command that still
  holds a handle open after two seconds is ended as before.
- `orrery dashboard status` says `restart needed` when the workspace's `dashboard.members` no longer matches the members the running daemon reads (it reads the list when it starts), and `orrery remote enroll --dashboard` says to add the member there and restart the hub.
- `--help` for `auth`, `coordinator`, `mcp`, `remote` and `serve` no longer describes features
  that no release turns on, unless `ORRERY_INCUBATING` turns them on.

#### daemon

- Enrollment creates `auth/` and `auth/remotes/` readable by the workspace's user alone (0700) whatever the umask; on Ubuntu they were group-writable, which the dashboard's local network listener rightly refuses.
- On Windows, the dashboard's local network listener now keeps the key and certificate it makes in `auth\dashboard-lan`, a folder made private (only you and SYSTEM) by the same protected-storage layer the desktop app uses, so its fingerprint stays the same across restarts. Where that folder cannot be made private, it still makes one in memory for each start, and says so.

#### daemon, cli

- The dashboard's local network listener reports its peer ranges as networks (`169.254.77.0/24`), not as the address that named them (`169.254.77.2/24`), in `serve`'s start-up line and `dashboard status`. Which peers are admitted is unchanged.

#### daemon, dashboard

- the dashboard's security pass (#2016). A sign-in or rpc request whose
  body does not arrive within 10 seconds now gets 408 and its connection closed, so a trickled
  body can no longer hold a sign-in limiter slot (or a socket) for the server's 5 minute request
  timeout. The loopback listener now refuses a dashboard request whose socket peer is not a
  loopback address, instead of relying on the bind alone. The page removes bidirectional controls
  and zero-width characters from the run titles, workflow, agent and daemon names it shows. One
  suite now walks every dashboard listener, route and refusal; docs/daemon-security.md gains the
  dashboard threat model with its residual risks, pointing at it.

#### dashboard

- Sign out now ends the session on the daemon. The page sent its sign-out without the JSON content type the daemon requires of every write, so the daemon refused it and a reload showed the dashboard still signed in. The page also says "You signed out" only once the daemon confirms it; a refused or unanswered sign-out hides the dashboard, says the session may still be live, and offers to try again.
- The host panel's "Partial data" note now names the readings behind it, including the ones the panel does not show (CPU limit, memory limit, swap activity, boot identity), and says whether each is not measured on this machine or unknown and why. Before, it said only "some readings are unknown" even when every reading on the panel was there.

#### engine

- a step whose peer participant was closed as revoked during its turn now completes
  without an inbox turn, the same way its peer tools refuse with "This collaboration is over for
  this step". Before, the inbox-turn claim failed the step with `PEER_CLOSED`. A claim for a
  participant closed for any other reason is still refused (#1856).
- A direct admission (`runs.admit`) interrupted after its run was created and before
  the run's execution policy was published is now accepted when it is reconciled, instead of
  staying a recoverable failure that needs a person. Admission reserves the policy before it
  creates the run, as checkpoint attempts already do, and reconciling publishes only that
  reservation. A run created without one (by an earlier version) still fails closed.

#### engine, daemon (protocol 2.162)

- a `message_agent` answered `next-prompt` is no longer dropped
  without telling the coordinator (behind the experimental `coordinator` flag). For each message a
  person sent that an ACP step held for its next prompt, the run log now records one outcome
  (`agent.session.controlled` `guidance`), with the person who approved it and never the words:
  - `sent`: the prompt that carried it was answered.
  - `unconfirmed`: that prompt was interrupted after it may have reached the agent.
  - `dropped`: no prompt sent it before the step ended. This includes guidance a `prompt.pre` gate
    blocked, or a send Orrery refused before handing it over.
  At the start of a later turn, the coordinator's agent is told which outcome it was: sent, NOT
  delivered, or unconfirmed. A message is unconfirmed whenever the log is ambiguous: no outcome
  record, a route that held the words itself, or a linked daemon. The coordinator repeats the
  notice until a turn that carried it is answered.

## 0.9.1 - 2026-12-16

### Store format

No change.

### Changed

#### app

- On Agents, Permissions opens in Claimed work's place under the cards, at the pane's
  full width, instead of a narrow column beside them; each rule's label, control and help sit
  on one line when the pane is wide enough. Close brings Claimed work back.

### Fixed

#### app

- When Switch to SQLite (or back to files) is refused before anything stops, Workspace
  storage now says why, for example "Workspace is busy: a workspace is being opened", and the
  app's log records it. Before, every refusal showed the same generic message.
- A configuration save made outside Settings, such as New workflow or New template adding
  its folder, now keeps the app's first-run workspace reopenable, as a save in Settings does. Before,
  the next launch asked for Review saved configuration, Bind and Connect by hand. When the bind is
  refused, a notice under the header says why and what to do before quitting, and stays until a
  later bind succeeds or it is dismissed.

## 0.9.0 - 2026-12-11

### Store format

The current store format (`operator-journals-v4`) is unchanged: stores already using
`operator-journals-v4` do not need format conversion. On Windows, an older store is now
converted to it once, when this release first opens it, after an owner-only copy is written to
`format-backups/`. There is no supported way yet to restore that copy, to recover a refused store
or to go back to an older release (#1797); see the Windows store entry under Changed before
trying a release that reads only the old format.

### Added

- **Codex app-server: the judge can advise on a network access, by host (experimental, off by default).** With `review.plainRules.experimental.kinds.networkHosts` on and its own disclosure grant (`--judge-disclosure-kind network-hosts`), a plain-language rule with `network` is shown to the judge for the network access a Codex command ask carries, when the command itself is already allowed by a typed rule. The judge sees only the host and protocol. Its verdict is advice shown to you with the ask: you still decide, and Orrery never accepts the host amendment Codex proposes. (#1184)
- **Codex app-server: the judge's read lane through Orrery's own read tool (experimental, off by default).** When a session admits Orrery's read tool for Codex, a plain-language read rule can allow one read through it, once, of a file Orrery verified and bound by identity; a hard-linked, linked or swapped file goes to a person. Codex's own shell reads are not judged. (#1186)
- **Codex app-server: the judge can advise on an MCP server's form and on a delegated task (experimental, off by default).** With `review.plainRules.experimental.kinds.elicitations` on, the judge's view of an MCP server's form is shown on the form, the server's text labelled as its claim; you still answer it. With `incomingPrompts` on, a delegated run's task is shown to the judge when the step starts, and its advice is recorded beside the turn. Neither ever answers anything. (#1187)

#### agents

- `driver: claude-agent-sdk` for a Claude agent (#1118, in progress): Orrery checks the person's own installed `claude` and their own `claude auth login` before a session and takes no Claude or Anthropic credential from the daemon's environment. The session itself runs through the SDK (#1120).
- a `driver: claude-agent-sdk` agent now runs its session through the Claude Agent SDK (#1120, in progress): one Claude Code process per session with no settings files, MCP servers or session files, turns that end on Claude's result, interrupt on cancel, and the run's usual text, thinking, tool and plan updates. Windows is refused, and the SDK's bundled CLI packages are never installed. The session offers Claude Code's own model list as its `model` option, and an `effort` option for models that take one, so a run's model choice reaches Claude.
- a `driver: claude-agent-sdk` session can resume an earlier session's transcript by its id (#1121), with the context-recovery guarantees of `session/load` on the ACP route: a required recovery that fails or times out is refused and opens nothing fresh, an optional one falls back to a fresh session and says so, and only a session id in UUID form is passed on to Claude Code.
- on a `driver: claude-agent-sdk` session, the note a person writes when declining a tool call reaches Claude with the decline (at most 2,000 characters, marked as theirs) (#1122).
- a `driver: claude-agent-sdk` session now decides every tool call with the agent's permission rules, people and answerer (#1122): a denied call never runs, an asked one goes to the person even where Claude would have run it unasked, and an allow covers that one call only, never remembered by Claude. Asks outside a live turn or after a cancel are denied, and a decline tells the model why. Glob and Grep stay denied.
- on a `driver: claude-agent-sdk` session Orrery's native tool hook runs in process (#1123): every call is decided as the ACP route's hook decides it, including asking a person about a call that runs outside the workspace; with `diagnostics.toolCalls: keep` it records the same tool-call telemetry lines (#1000). `nativeToolHook: on` is refused on this route as on ACP.
- a `driver: claude-agent-sdk` session attests the Claude Code Orrery starts (#1124): with `nativeToolHook: experimental` the `claude` file must be an image pinned for the SDK (0.3.337 with Claude Code 2.1.337, Linux x64) before Orrery runs anything, and what runs is Orrery's own read-only copy of the bytes it checked; the image its running child executes is checked again before the session is given work. Otherwise a mismatch is only logged. Nothing the CLI reports about itself is run.
- a `driver: claude-agent-sdk` session serves the agent's `mcpServers` to Claude (#1125). Orrery runs each server through the same MCP relay and checks as the ACP route and gives Claude only an in-process server by name; a tool call reaches the server only as the call the permission rules decided, in the live turn. Skills on this route are refused rather than dropped.
- a `driver: claude-agent-sdk` session takes secret references in the agent's `env` (#1126), planned, checked, read and redacted as on the ACP route, with every variable a secret is read from withheld from Claude. No inherited `CLAUDE_*` variable but `CLAUDE_CONFIG_DIR` reaches Claude, `additionalDirectories` are passed on, and a checkout's Claude settings, hooks and permission rules do not load.
- a `driver: claude-agent-sdk` agent's `claudeCode.settingSources` loads the Claude settings files it lists (none when left out), and `claudeCode.sandbox: on` runs Bash in Claude Code's command sandbox, as on the ACP route (#1126, #1134). A loaded file's allow rules, hooks and bypass mode cannot run a call Orrery's policy denies or asks about, but its hooks are programs Claude Code runs itself, so list only settings you trust.
- a `driver: claude-agent-sdk` session reports usage and limits from what Claude Code sends (#1127): each turn's context, token totals and estimated cost reach the run, a subscription limit that is close shows as a warning with its reset time, and a turn a limit stopped ends the step with a clear message and when the limit resets (an API key's HTTP 429 is told apart). Orrery keeps the SDK's own entrypoint, calls no usage endpoint and reads no credentials.
- an agent with `driver: claude-agent-sdk` runs on an SSH host (#1130). The SDK and Orrery's permission bridge stay on Orrery's machine; only `claude` runs on the host, started over its SSH configuration as the person's own login there, with that machine's Claude Code and sign-in and none of the daemon's environment. Environment values go to the remote shell over the connection's stdin, never a command line, and the host owns the launch: its processes carry a per-launch marker, launch and every stop share one lock and explicit states (a stop is confirmed only on evidence, otherwise reported unconfirmed and retried by the host), the host stops them by itself when Orrery's input ends or its heartbeat stops arriving, and every session end also stops them over a new connection, with a cleanup that cannot be confirmed reported as `remote-cleanup-unconfirmed` rather than closure. The host must be Linux with bash and flock. A `claude` that is not signed in there is refused with `claude auth login` guidance that names the host. Every call it makes is a person's to allow (no rule allows one, since Orrery cannot check a directory on that machine); secret references and `nativeToolHook: experimental` are refused there.
- the Claude Agent SDK route (`driver: claude-agent-sdk`) ships as an experimental feature, off by default (#1132). Turn it on with `experimental: { claude-agent-sdk: true }` in `orrery.config.yaml`; until then such an agent is refused before anything runs. The integration is not officially approved by Anthropic and is used at your own risk: the app's Config review shows that warning and asks you to accept it before saving a change that turns it on, first run shows it when you pick the SDK route, and the daemon logs it. ACP stays Claude's default route.
- Claude and Codex can ask you questions mid-turn. Orrery now offers ACP form
  elicitation, so Claude's `AskUserQuestion`, Codex's questions and MCP server forms reach you
  as a question card in Attention (or one prompt per field at the terminal), and your answer,
  or your decline, goes back to the agent. Before, Claude could not ask at all and Codex got
  blank answers. Only a person answers: an unattended run asks nobody, and forms that ask for
  a secret, have no fields or point at a URL are declined. See `docs/agent-questions.md`.
- `claudeCode: { settingSources, sandbox }` on a Claude ACP agent. `settingSources` chooses which of Claude Code's user, project and local settings files it reads (`[user]` leaves the checkout's `.claude/settings*.json` out, so a repository cannot add rules or servers Orrery did not choose); managed policy settings are not affected and still take precedence. `sandbox: on` (with `settingSources: []`, since loaded files would merge their own exceptions in) runs Bash in Claude Code's OS sandbox, failing the session if it cannot start and still asking about every command; sandboxed commands cannot write Orrery's store or read-only files, or read its private paths, but can read the store's ordinary state.
- on the Claude Agent SDK driver, a form an MCP server asks during one of Claude's tool calls is put to a person, tied to that call, and the server gets only their answer; a run with nobody to ask answers cancel (#1135).
- on the Claude Agent SDK driver, Claude's `AskUserQuestion` is put to a person as the same question card as over ACP, and their answer fills in the tool's input for that call (#1135). Only a person answers it; unattended or unanswered, the question is denied.
- on the Claude Agent SDK driver, Claude Code never switches a flagged turn to another model unasked. A new per-agent setting, `claudeCode.modelFallbackOffer` (off by default), decides whether its offer to retry on the fallback model is put to a person; left out, the first offer asks once whether to turn retry offers on, and the answer is remembered. Only a person's pick retries, only from the session's model to another model it offers, and a retry nobody picked stops the session (#1135).
- on the Claude Agent SDK driver, `claudeCode.sandbox` can set Claude Code's command sandbox per agent: extra write paths (never Orrery's protected paths) and a host allowlist. Sandboxed commands reach no other host, and nobody is asked to allow one; this holds for `sandbox: on` on that driver too (the ACP route is unchanged). Orrery refuses the session when the sandbox cannot start (#1136).
- a `driver: claude-agent-sdk` session can be forked at a turn (#1140, held): the fork shares the source's history up to that point and diverges after it, always in its own workspace. Sessions and turn results report the point a fork would branch at.
- on the Claude Agent SDK driver, a new per-agent setting, `claudeCode.read: orrery`, has Orrery perform every file read Claude makes: Claude Code's `Read` is replaced by Orrery's in-process `read_file` tool, each read is decided by the agent's permission rules, bound to the file that was decided and recorded on the step, as an ACP agent's reads are. Orrery's own machine only (#1142).
- on the Claude Agent SDK driver, Claude gets two of Orrery's own tools in process: `report_deliverable`, which shows on the step that one of its deliverables is written (every deliverable is still checked when the turn ends), and `update_plan`, which sets the plan shown on the step as `TodoWrite` does. Not offered to an agent that keeps prewarmed spares. An agent's own MCP server may no longer be named `orrery` on that driver (#1142).
- on the Claude Agent SDK driver, an agent can keep spare Claude Code processes started (`claudeCode.prewarm`, 0 to 4, off by default; about 250 MB each), so its sessions start without waiting for Claude Code. A spare only serves a session with the same setup, refuses every tool call until a session takes it, is attested before it is handed over when `nativeToolHook: experimental` is set, and falls back to a cold start whenever Claude Code refuses the hand-over (#1143).
- a running Claude Agent SDK session offers live controls (switch model, `default` or `plan` permission mode, stop a background task, reconnect or turn off one of Orrery's MCP servers) and diagnostics (models, commands, context usage, MCP server status, background tasks) to the daemon; the app's controls follow (#1144).
- the plain-language rule judge's experimental kinds reach `driver: claude-agent-sdk` agents as advice on the ask card (#1146, #1147, #1149, held): with `networkHosts` on, a `WebFetch` the rules ask about only by default is judged by its host (the judge sees the host and protocol only); with `mcpCalls` on, a call to a tool on one of the agent's own MCP servers is judged, only when Claude reports that server as Orrery's own in-process one; `edits` and `commands` add their advice too. The person still answers every one of these calls. All off by default.
- on the Claude Agent SDK driver with `claudeCode.read: orrery`, the plain-language judge can allow one of Orrery's reads once, as it does for an ACP agent's reads: only the very file Orrery bound, checked again after the verdict and before the read, with a replaced file going to the person (#1148).
- on the Claude Agent SDK driver with Claude Code's sandbox on, the judge's `networkHosts` kind can allow a sandboxed command to reach a host off the agent's allowlist, for that Claude Code process only. Orrery checks each such grant against the permission rules as they are now; once one no longer holds it stops Claude Code and every command it started, and the session continues in a new Claude Code on the same transcript, model and effort. (#1150).
- on the Claude Agent SDK driver with Claude Code's sandbox on, a host off the agent's allowlist that no judged rule allows is now put to a person, on a card that says what a yes grants: "Allow for this Claude session". Claude Code keeps an allowed host for its whole session, so a person's grant lasts for that Claude Code process, and once a typed `deny` names the host Orrery restarts Claude Code on the same transcript without it, as it does for the judge's grants. A typed `deny` refuses the host before anyone is asked; with nobody to answer, or in a session with role subagents (whose stricter rules a process-wide grant would bypass), the host is refused as before (#1150).
- the plain-language rule judge's advice kinds (#1151, #1152, held): `outsidePaths`, `plans`, `elicitations` and `incomingPrompts`. On `driver: claude-agent-sdk` agents the judge's view is shown on the ask for a path outside the workspace, beside a plan you are asked to approve, and on an MCP server's form, and recorded for a delegated run's prompts. Advice only, never an answer; all off by default. The app shows the judge's note on a form too.
- `driver: codex-app-server` on an agent (#1154), experimental: Codex through its
  own app-server on the user's own `codex login`, with no sign-in of Orrery's. Every session that
  asks for it is refused for now, at the session factory, the ACP launch and delegation; config
  rejects it on an `orrery-daemon` agent and together with `nativeToolHook` or `codexExecGate`.
  Not a guard, and no support tier.
- the Codex app-server driver has an SSH form, exercised by its tests only: Orrery's session factory still refuses an agent with this driver on an SSH host, with the experimental flag on or off, until the route is qualified (#1165). In that form the host checks its Codex against Orrery's pins and binds the started process to it, and Orrery confirms nothing of the launch is left running there when the session ends (#1166).
- the experimental Codex app-server driver (`driver: codex-app-server`, still refused
  for sessions) now has its own setup page (`docs/agents/codex-app-server.md`). The page covers the
  pinned native build, your own `codex login`, and what the driver does not fix: calls Codex runs
  in its sandbox, the IPC caveat, the hook's fail-open runner, and unconfirmed cancels. The app's
  first-run review shows such an agent as experimental with those caveats. It also says whether
  the executable's bytes match a Codex build Orrery pinned for the machine. Nothing is executed for
  that check (#1167).
- the Codex app-server route (`driver: codex-app-server`) ships as an experimental feature, off by default (#1168). Turn it on with `experimental: { codex-app-server: true }` in `orrery.config.yaml`; until then such an agent is refused before anything runs. codex-acp stays Codex's default route.
- on the experimental Codex app-server driver, Codex's questions (`request_user_input`)
  and forms the agent's MCP servers ask for reach a person as a question card, as on the ACP
  route (#1170).
- the experimental Codex app-server driver (the gate route is still refused at admission) can run with
  Orrery's exec gate as each thread's only executor (`driver: codex-app-server` with
  `codexExecGate: experimental`). Orrery tells Codex of the gate with `environment/add` and a
  per-session bearer token the gate checks on every connection (the address itself carries no
  secret), waits until Codex reports it ready, and starts or resumes every thread with the gate
  as its only environment. A thread Codex reports on any other environment, the gate's
  environment disconnecting, MCP servers on this route, and an SSH host all end or refuse the
  session; nothing falls back to Codex's own executor (#1171).
- the experimental Codex app-server driver gives Codex Orrery's step tools, the step's
  plan and deliverable reports, as Codex dynamic tools. A file read Orrery performs itself is built
  but off: it runs outside Codex's sandbox, so only a session that admits it explicitly, with the
  run's record, offers it (#1173).
- with the experimental Codex app-server driver, a person's note beside a declined
  ask now reaches the model: Orrery steers the running turn with it (`turn/steer`), or sends it
  ahead of the next prompt when the turn cannot be steered (#1174).
- with the experimental Codex app-server driver, a session can hand a person's
  guidance to the turn that is running (`turn/steer`), or ahead of the next prompt when no turn
  can take it (#1174).
- with the experimental Codex app-server driver, a session can open as a fork of
  another thread (`thread/fork`) and take its own thread back to an earlier turn
  (`thread/revert`, conversation only: files are not restored) (#1175).
- with the experimental Codex app-server driver, a running session reports its model,
  reasoning effort, Orrery's MCP servers and Codex's hooks, and takes a model or effort switch from
  the next turn. No control changes the approval policy, the reviewer or the sandbox (#1181).
- with the experimental Codex app-server driver and `diagnostics.toolCalls: keep`, Orrery
  also keeps what Codex reports beside its tool calls: every hook run, with a failed pre-tool or
  permission hook marked as a possible fail-open, and each applied file's diff, redacted and bounded
  (#1182).
- with the experimental Codex app-server driver, Codex subagents show under the step
  and their asks go through the same policy, with the subagent named on the ask. A subagent's
  turn is interrupted when its step is cancelled or ends. If one of its commands runs on after
  that, Orrery takes no further prompt on the session (#1183).
- on the Claude Agent SDK driver, project memory now switches Claude Code's own auto memory as it does over ACP (off unless the agent sets `ownMemory: on`), in the same settings layer, and the session records it (#1585).

#### agents, app

- on the `driver: claude-agent-sdk` route, a call Claude Code denied itself, a change to its settings and a compaction of the conversation now show in the run's timeline as rows of their own (#1145, held), whether or not the agent keeps diagnostics. They hold fixed text only (a built-in tool's name or a category, the settings source), never a reason, path or summary, and travel as agent notices, so no protocol change is needed.
- the usage windows of the login an agent runs on show on its Agents card
  (protocol 2.73, optional `usageLimits` on `AgentView`), and a workflow with
  `usageLimits.holdBelowPercentLeft` holds an agent step while a window has less left, until the
  person says to start it. Only the experimental Codex app-server driver reports limits, for a
  ChatGPT login (#1179).

#### agents, engine

- on the Claude Agent SDK driver, an agent (`claudeCode.maxTurns`, `claudeCode.maxBudgetUsd`) or a single step (`limits`) can set turn and budget caps that Claude Code enforces itself. The budget ends the turn once Claude Code's estimate of its spend has passed it, so the call that crosses it is still spent; it is an estimate, not an invoice limit. A cap hit ends the step with `AGENT_CAP_REACHED`, the cap, and the turns and estimated spend so far; a capped step gets a session of its own, and caps on any other agent are refused rather than ignored (#1138).
- a `driver: claude-agent-sdk` agent that keeps tool calls (`diagnostics.toolCalls: keep`) now also keeps its audit trail beside them (#1145, held): each tool call's result paired with its pre-tool record, Claude Code's own denials, config and watched-file changes, subagents, prompts and compactions, from observe-only in-process hooks. Tool outputs, prompts and compaction summaries are kept as fingerprints of the redacted text; `diagnostics.toolOutputs: keep` keeps a tool's output as redacted text too.

#### agents, engine, daemon, cli, app

- on the Claude Agent SDK driver, `claudeCode.fileCheckpoints: on` (off by default) has Claude Code keep a copy of each file before its edit tools change it, and Orrery records a digest of each such file before and after every edit. An operator can then restore an interrupted step's files to what they held when the step started (`orrery recovery restore-files <run> <step> --exclusive`, `runs.restoreFiles`, or **Restore Claude's edits** in the app). Claude Code writes the files in place, so a restore runs only when the operator states nothing else is editing them. Nothing is written unless every file Claude Code would put back still holds what Claude's last edit left, checked again after the restore is recorded as started and just before Claude Code is asked; each file is read again afterwards, and Claude Code is never asked twice. An edit made while the restore runs may be overwritten without detection. Reviewing a step no longer touches files. Files changed by shell commands or MCP tools are not restored; the restore lists those calls (#1139).

#### app

- the Machines surface shows the focused daemon's CPU, memory, swap, disk and temp headroom, its shared advisory warnings and how old the reading is, refreshed every ten seconds while the surface is open; where the daemon does not offer the read to the app's credential it says so instead (#492).
- first-run setup asks which Claude agent the new configuration gets: Claude through ACP (`claude-agent-acp`, selected first), Claude through the Claude Agent SDK (experimental, offered only when `claude` is found on PATH and not on Windows), or none yet. Finding `claude` runs nothing; its sign-in is checked when a session opens, and setup offers no sign-in. The saved-configuration review also names `claude-agent-acp` as the Claude ACP route (#1131).
- the Config form offers an agent's `driver` as a choice, with a note on the experimental `claude-agent-sdk` driver: it runs your own signed-in `claude` with your own Claude subscription or API key, one subscription per person, and Orrery never signs you in. Setup's saved-configuration review recognises a `driver: claude-agent-sdk` agent and checks its `claude` on PATH without running it (#1131). The agent support, hook coverage, integrations and plain-language rules pages describe the route.
- a permission card shows the text an agent sends with its ask, verbatim, such as the plan Claude asks to start on (`ExitPlanMode`), in a box that scrolls on its own; text longer than the card shows can only be declined. On the Claude Agent SDK driver the plan now travels with the ask, a plan too long to show is sent back to Claude without asking anybody, and a decline's note tells Claude what to change (#1135).
- a running step on a Claude Agent SDK session shows a Live session section: context usage, MCP server status, background tasks, models and commands, with controls to switch the model, set `default` or `plan` mode, stop a background task and reconnect or turn off an MCP server (#1144).
- a running Codex step's Live session section has a Guidance box that sends a person's
  words into the running turn, or ahead of the step's next prompt (#1174).
- a running step on a Codex app-server session (experimental driver) shows a Live session section: model and reasoning effort, Orrery's MCP servers and Codex's hooks, with controls to switch the model or effort from the next turn (#1181). The section is the one #1144 adds for Claude Agent SDK sessions.
- A remote daemon profile can be bound to a machine on your tailnet (#1226): it dials
  that machine's current Tailscale address on every connect and refuses to connect to a
  different machine that took its name. Its host key can be pinned from the keys the machine
  advertises when it runs Tailscale SSH (#1227). A Tailscale SSH login that waits for approval
  in your browser (check mode) now shows the approval link and waits for it, instead of timing
  out (#1228). Only for a machine on your tailnet, and only a page on Tailscale's coordination
  server, or on the control plane named in `ORRERY_TAILNET_LOGIN_ORIGIN`.
- Config › Remote daemons adds a remote from your tailnet (#1229): pick the machine, and
  **Add to configuration** puts its `remotes:` entry into the draft, filled from the machine and
  from a saved profile for it, optionally adding it to an existing pool (#1237), to review, save
  and apply like any other change; no YAML to copy. **Use the keys your tailnet advertises**
  enrolls it as `orrery remote enroll --tailnet` does: the app reads the advertised host keys
  when you enroll, refuses a machine that is not on your tailnet, shared in from another one or
  without Tailscale SSH, and the daemon refuses a server that presents any other key.
- The Machines surface says whether each watched machine from your tailnet is online
  there, from this computer's Tailscale client while the surface is open, and shows "Offline on
  your tailnet" with when it was last seen, beside why the connection failed (#1230).
- Add a machine and Add profile list the machines on your tailnet (#1233, #1226).
  Picking one binds the profile to it, hides the jump host, and allows setup only on an online
  Linux machine. Setup carries the signed bundle to the machine (#1234). A Tailscale SSH login
  that waits for approval is shown in the dialog with the page's host, and **Open approval
  page** opens it (#1228). The confirmation says when the host keys come from your tailnet
  (#1227).
- Machines has an "Add a machine" button that opens the connection dialog straight into
  adding a machine. Once a machine is set up and signed in, the dialog lists what is left, in
  order, with a way to do each: install and sign in its agents, connect to it to give its own
  configuration the pushed repository and installed agents, and **Add to this workspace**, which
  opens Configuration's Remote daemons with "Add from your tailnet" on that machine (#1233).
- While the app is connected to a managed server's profile, Config lists the agents
  installed there. **Add to configuration** puts the entry that runs one into the draft, to review,
  save and apply like any other change (#1235).
- While the app is connected to a managed server's profile, Config lists the repositories
  pushed there. **Use as workspace** puts the workspace settings that work in a pushed checkout
  into the draft, to review, save and apply like any other change (#1235).
- While the app is connected to a managed server's profile, Config lists this computer's
  workflows. **Copy to configuration** copies the workflow and the prompt templates it needs that
  the server lacks into `copied/` under the server root, never over a different file, and adds
  them to the draft, to review, save and apply like any other change. A workflow id the server
  already has is refused before anything is copied (#1235).
- In the connection dialog, **Agents** on a set-up machine's profile lists the agents
  Orrery can put there (Codex, GitHub Copilot CLI) and the state of each one (#1236): whether it is
  installed and signed in, or why an install is not usable. **Install** carries the pinned
  packages from this computer and shows the server config that runs the agent. **Sign in** runs
  the agent's own sign-in there and shows its code. **Open sign-in page** opens the page in your
  browser.
- On the Machines surface, a connected server Orrery set up lists the agents Orrery can put
  there (#1236): each with its name, kind and command as Agents shows them, the version installed,
  and whether it is signed in, not signed in, not installed or not usable. It is read with the
  same status as **Agents** in the connection dialog, once while the surface is open and again on
  **Check again**. A status that could not be read says unknown and why, and a reading is dropped
  when the connection or the machine's profile changes.
- An agent's arguments and environment are edited in the settings form, so Codex, Gemini
  CLI, OpenCode, Copilot CLI and Cline can be finished without Edit YAML. Arguments are
  write-only: the form says how many are set and lets you add one, replace them all or clear
  them, and shows the values only after **Show arguments** for that agent. Environment variables
  are bound to a declared secret; a literal value is written in Edit YAML. Review summaries still
  withhold every value.
- Config offers **Restart daemon now** when an applied change, such as a new or changed agent, needs the daemon to restart. For the app's own workspace it stops the daemon through the same guards as an update, starts it again from the saved setup and reconnects, so the change is loaded without quitting Orrery; running runs and open asks are named first and the restart waits for a confirmation. Connected to a daemon Orrery did not start, Config says what to run instead, and a read-only store shows nothing.
- An agent card says what the agent is: its display name (with the id under it), its kind (Claude Code, Codex, Gemini CLI and the other documented agents, read from the command), its default model and its command. "Handshake" and "Round trip" are now "Last connected" and "Time to connect". When the command is not found, **Check its command in Config** opens Config on that agent's entry (`orrery://config/agents/<id>`), and `orrery://agent/<id>` scrolls to the agent's card and selects it. A daemon before this release sends none of the new details, and its cards show the id as before.
- Connect an agent looks for a preset's command where the daemon runs, so a remote daemon
  answers for its own machine; an edited command, or an older daemon, is looked for on this
  computer, and the line says which. The
  setup review's agent check is one line per agent, saying what was found and the next step,
  without the lines that were the same for every agent.
- **Connect an agent** on the Agents surface (also its empty state's action, a palette command, and a button beside "Add agents entry" in Config's form) adds Claude Code, Codex, Gemini CLI, GitHub Copilot CLI, Cline, OpenCode, pi or another command in four steps: choose it, see whether its command is found on this computer with its install and sign-in commands to copy, pick roles and an optional default model, then save and test. The entry is written through Config's own validate, save and apply (the permission-policy confirmation included), the daemon restarts when the change needs it, and Test connection ends on ready or on the error with what to do next. Nothing is installed or signed in for you, and cancelling writes nothing. Each choice is the documented profile in `docs/agents/connect.md`, held to it by a test.
- "Connect an agent" signs GitHub Copilot CLI in from the app. In the Install and sign
  in step, **Sign in to GitHub Copilot CLI** runs Copilot's own device-code sign-in on this
  computer, shows the code to enter and an **Open sign-in page** button, and says when Copilot is
  signed in. Only the pinned build Orrery verified runs: the app asks first, in its own dialog
  naming the exact executable, then runs a private copy that still hashes to that build, signing in only to an existing
  Copilot profile that is private to the person and named in that dialog. Not
  offered on Windows. **Cancel sign-in**, leaving the step, closing the panel or the timeout stops
  the sign-in's whole process group. Copilot keeps its credential; the app stores and sends none.
  Codex and the other agents keep the sign-in command to copy.
- "Connect an agent" signs Codex in from the app too, on Linux x64. Give the new
  optional **Codex executable** (the Codex 0.171.0 binary) and **Codex home** (a new empty folder
  private to you, since Codex signs out what a home holds before it signs in) and **Sign in to Codex** runs `codex login --device-auth`, shows the code and
  **Open sign-in page** (only on `auth.openai.com`). Only the Codex image Orrery attests before every
  session runs, from a private copy, after the same native confirmation and profile checks as
  Copilot CLI. Both fields are written to the agent's `env` (`CODEX_PATH`, `CODEX_HOME`), so the
  adapter runs the Codex that signed in, with its account. Left empty, Codex keeps `codex login`
  to run yourself.
- create a workflow without leaving the app: New workflow (list header, empty list, palette) and Duplicate open a sheet with a name, a derived id and blank or a copy to start from, offer to add the folder to the configuration when no path covers it, and open the editor on the draft; never-published drafts are listed as "Draft, not published", publish as v1, and the viewer offers Launch this workflow.
- The workflow editor offers lists for an agent step. **Agent** lists the configured roles and agent ids, and **Template** lists the prompt template catalog. Typed values still work. Setting a template removes the step's inline prompt in the same edit, so the step no longer fails with "must not set both 'template' and 'prompt'", and one undo brings the prompt back. A new agent step now names the configuration's first role instead of `builder`, which a fresh configuration does not have.
- The workflow editor builds what Launch work asks for. With nothing selected, the
  inspector edits each launch input's name, type, required, default and help, the policy for
  other launch vars, and the workflow's variables; constraints it has no control for are kept,
  and a problem with an input shows on its field before publish. Registered custom node types
  appear in the palette and a node's type menu.
- Rename and Delete on each editable workflow in the Workflows list. Each shows its review first (what refers to the workflow or what a rename rewrites, what could not be checked, unpublished drafts, and launches waiting on this computer for this workspace) and is offered only while nothing holds it back. The review is held by the desktop with the daemon target it was read on: the change is refused after a switch to another daemon or workspace, and a launch of the workflow cannot be submitted from this desktop while the change is being made. Past runs keep the definition they started on.
- New prompt template on the Prompts tab, in the empty catalog and in the command palette: a name, an id and a blank skeleton or a copy to start from. The sheet says where the file goes and adds the templates path to the configuration when none covers it; the new template opens as a draft that the reviewed Save creates.
- "Save as prompt template…" on an agent step in the workflow editor turns its inline prompt into a new prompt template, saves and applies it, and switches the step to it in one undoable change.
- A dry run now shows, under **Simulated prompts** in the editor's dry run panel, the prompt each agent step would have been sent: the step's rendered prompt with the instructions and deliverables list Orrery adds to it, composed exactly as a live run composes them. The text goes only to whoever ran the dry run and is never stored; the run keeps a hash. Over the protocol (2.32), the `workflowDrafts.dryRun` answer carries it as `simulatedPrompts`, at most 64 KiB per prompt and 512 KiB in all, as encoded on the wire.
- The prompt template editor has an **Insert variable** menu. It puts what a template can read at the cursor: the artifacts the template requires, the work item, request, workspace and run context, and the partials it can include. You no longer need to look these up in the docs.
- Selecting an agent step in the workflow editor shows **Prompt this step sends**: the exact prompt from a dry run of the draft, including the instructions and deliverables the engine adds. No agent is called.
- **Edit prompt template** on an agent step opens its prompt template from that step, and **Insert variable** then also offers the step's own inputs, variables and outputs, and the artifacts other steps produce.
- saved HTTPS connections in the connection dialog (#1646), with the experimental
  `tailnet-hosts` flag: a name and a daemon's `https://` URL, such as a Linux host's tailnet
  ingress, and the credential issued for this computer, imported from a file and kept in the
  system keychain. The credential is only ever sent to that exact URL, and changing the URL
  forgets it.

#### app, cli

- Add a machine and `orrery remote add` set up a Windows machine as a managed Orrery
  server over its OpenSSH Server. They ask the machine which system it runs, inspect it read
  only, and after you confirm run the Windows setup in its own Windows PowerShell. That setup
  downloads and verifies the signed Windows bundle and runs the daemon as a scheduled task that
  starts at boot. Where the account may not register that, the task starts at the account's
  logon instead, both say so, and a later setup as an administrator moves it to boot. Windows
  machines on your tailnet can now be picked as hosts (#1238).

#### app, cli, deploy

- A Windows machine on your tailnet can now have its OpenSSH Server turned
  on for Orrery. Add a machine shows a line for an administrator PowerShell there, and so does
  `orrery remote windows-ssh`. The line downloads `orrery-windows-ssh.ps1` for your version and runs
  it only if it matches the copy your Orrery install ships. When the OpenSSH Server is already on,
  it changes nothing. Otherwise it lists each change and asks before making any:
  - install the Windows feature;
  - allow SSH over the Tailscale adapter, and block it on every other network adapter and from
    every address outside Tailscale's, with a scheduled task that adds adapters appearing later to the
    block and tries to stop `sshd` when it cannot;
  - start `sshd`, only once that block is in place.

  This is best-effort repair for a machine you trust, not a Tailscale-only boundary: at startup or
  when an adapter appears, `sshd` can be running before the task updates the block, and it says so
  before it asks. It refuses when the block would not hold, such as a firewall profile that is off or a policy
  that turns local firewall rules off. Windows Update keeps the
  OpenSSH Server updated; Orrery does not bundle it (#1238).

#### app, core, engine

- A pool member can be drained and then removed from its pool without
  YAML (#1237). With `tailnet-hosts` on, Config › Remote daemons lists the draft's pools with
  **Drain**, **Stop draining** and, once a member is draining, **Remove from pool**; each changes
  the draft for review, and removal keeps the remote's own entry. A run bound to an older
  configuration generation now sends no new step to a member the current configuration took out
  of its pool (or whose pool it removed), as if that member were draining.

#### app, daemon

- the run tree shows a step that forked an earlier step's Claude session right after that step, marked as its fork and from which end (#1140, held). `runs.get` reports it as the step's `forkedFrom` (protocol 2.66).

#### ci

- Claude's `AskUserQuestion` runs through the pinned Claude ACP adapter in the Claude hook acceptance job (#1133): the question reaches Orrery as a live input with its form, and an answer handed to Orrery's live answer path is delivered to the model.

#### cli

- `orrery store retries compact <days> [limit] [next]` turns finished run admissions
  and Request submissions whose run ended more than `<days>` days ago into small tombstones,
  and stops counting them against the retry quotas. The idempotency key stays taken: sending
  it again answers the new error `RETRY_EXPIRED` (protocol 2.77) with the original admission,
  run and Request ids, and nothing new is admitted. Nothing runs it automatically, there is
  no default age, and an older Orrery refuses a compacted journal. Not available on Windows yet.
- `orrery store retries` reports what the admission retry journal holds and what it
  costs on disk: claims by phase, kind and receipt, current and superseded record snapshots, key
  mappings and how full the quotas are. It only measures and changes nothing. Retention itself is
  planned in `docs/admission-retry-retention.md`; no cleanup exists yet.
- `orrery store retries reclaim [limit]` removes admission retry record snapshots
  that nothing reads again: the earlier phases of each claim, which a newer record has replaced.
  About a third of the retry journal's files. It changes no answer the journal gives,
  never releases an idempotency key, and is safe while the daemon runs. Nothing runs it
  automatically. Not available on Windows yet.
- `orrery remote enroll <id> --tailnet` enrolls a delegation remote with the host
  keys your tailnet advertises for its host (#1229), instead of fingerprints read off the
  worker's console with `--host-key`. The worker must run Tailscale SSH; a machine shared in
  from another tailnet still needs `--host-key`.
- `orrery auth issue … --permission P` (repeatable) issues exactly those permissions in place
  of the preset's, with the preset's scope; the zero-touch setup uses it for a credential that
  may only read and write the configuration (#1233).
- `orrery remote add <machine> --tailnet` carries on after the install with `--pool ID`
  (or `--join`), `--repo DIR` and `--agent ID`: it adds the machine to this workspace's
  `remotes[]` and pool without YAML, enrolls it with the host keys just confirmed, pushes the
  repository and installs and signs in the agents. Each finished step is journaled, bound to the
  node, account, directory and host keys confirmed, so a re-run resumes and never reuses a step
  on a different machine (#1233).
- the zero-touch setup sets the server's own `workspace:` and `agents:` from this
  computer and applies them on its daemon, with the plans the Config surface uses, through a
  credential the server issues for that one change and that is revoked right after (#1233).
- `orrery remote copy-workflows <host> --tailnet --workflow <id>` copies workflows from
  this workspace to a managed server, with the prompt templates they use that the server lacks and
  any workflow they run that it does not have yet, lists them in the server's own configuration
  and applies it there. `orrery remote add --tailnet --workflow <id>` does the same as part of
  the setup. It follows the same rules as the app's **Copy to configuration**, and lists nothing
  unless every file arrived intact (#1235).
- `orrery remote push-repo <host>` puts this repository on a server that `remote add`
  set up (#1235). The current branch, or each `--ref`, is copied as a git bundle over the pinned
  host key, and the host fetches it into a bare repository under the server root. A checkout
  beside it has that repository as `origin`. The host needs no git credentials. A branch is
  only moved forward, never overwritten. The command prints the `workspace:` settings for the
  server's config.
- `orrery remote agent install|login|status <host>` puts a pinned agent (Codex or
  GitHub Copilot CLI) on a server that `remote add` set up, and signs it in there (#1236). This
  computer downloads the agent's pinned npm packages, checks their integrity and copies them
  over the pinned host key. The host unpacks them without npm or any install script. Sign-in is
  the agent's own device-code flow, approved in this computer's browser, and the credential
  stays on the host.
- `orrery serve --tailnet-ingress <socket> [--tailnet-app-capability <name>]` opens the
  tailnet ingress listener only when the running tailscaled is a vetted release (1.104.4 or a later 1.104.x),
  prints the root `tailscale serve` command for it, and warns when the tailnet has no HTTPS
  certificate domain (#1645).

#### cli/app

- `orrery remote add <machine> --tailnet` sets up a machine from your tailnet
  by its name (#1233): the profile is bound to the machine, a Tailscale SSH login that needs
  approval prints the link, and when the machine runs Tailscale SSH the server is checked
  against the host keys your tailnet advertises instead of a first-seen key (#1227). A machine
  without Tailscale SSH gets the one command to enable it. `--push-bundle` copies the signed
  bundle from your computer (#1234). The desktop app's server check uses the advertised keys
  the same way.
- Claude Code can be installed on a managed server from this computer, like Codex and
  GitHub Copilot CLI (#1236): `orrery remote agent install <host> --agent claude`, or
  **Install** under **Agents** in the app. Orrery never signs Claude Code in. You run its own sign-in
  on the server with your own account, and `status` and the app show the one command to run
  there.

#### config

- `pools:` names groups of `remotes`, and a `type: orrery-daemon` agent can target one
  with `pool:` instead of `profile:` (#1237). Each step goes to a member with a free slot under
  that daemon's own session cap, the least used first, and waits with a message naming the
  pool when every member is full. A retried step goes back to the member it was sent to, never
  to another one. The config checks that every member is a remote listed once, that an agent
  names a pool that exists, and that a pool agent opens a session per step.
- experimental features can be turned on by their owner with `experimental: { <name>: true }` in `orrery.config.yaml` (#1239); an incubating or unknown name is refused. A feature whose risk must be accepted knowingly carries a warning: the app's Config review shows it and saves only once you accept it.

#### core, engine, daemon

- A pool member can be drained before it leaves: `pools[].draining`
  lists members (each one of the pool's `remotes`) that take no new step (#1237). A step already
  bound to a draining member, running there or retried by its delegation receipt, still goes
  to it, so it can finish. A step waiting for a slot when its member starts draining goes to
  another member. A member that starts draining after it was picked is checked again once its
  session opens (the step then goes to another member) and right before the run is sent there,
  after a protected task's hello (the step is refused, with nothing sent). When every member is draining, a pool step is
  refused at once, naming the pool. The engine's session-slot view counts the slots held on
  each remote, so a draining member can be seen to be idle.

#### daemon

- a run says who started and who cancelled it: `runs.get` and `runs.list` carry
  `startedBy` and `cancelledBy` (protocol 2.14), read from the run's log. The public log now
  names only the principal of every actor, never the credential it used, and a run whose log
  and ownership record disagree about who started it is visible to no restricted principal
  (#365).
- A credential can be scoped to specific plans. `orrery auth issue --plan-scope <id or key>`
  (repeatable) lets a bounded client, such as a bot that only sees its own runs, read and decide
  on those plans without being granted the whole workspace. Any other plan answers as one that
  does not exist, `plan.changed` reaches it only for its plans, and item, claim and journal views
  leave out the ids of runs outside its run scope. See `docs/daemon-security.md`.
- `orrery serve` answers `operator.hostResources` with an advisory snapshot of its own machine (CPU, memory, swap, disk and temp headroom), sampled only when asked and only for a credential that holds `host.telemetry.read`, which no preset grants yet (#490).
- the operator surface answers an agent's question (#1133): a live question's `inputs` row shows its form, and `operator.answer` with a live decision delivers the JSON answer into the turn, checked against the form. A question or answer over the operator surface's size limits is pointed to the app instead.
- `runs.liveSession` and `runs.controlSession` (protocol 2.67) read and steer a running step's Claude Agent SDK session; each control is recorded in the run's log as `agent.session.controlled` with who asked (#1144).
- `runs.liveSession` and `runs.controlSession` (protocol 2.70 on the held Codex branch) read and steer a running step's Codex app-server session; each control is recorded in the run's log as `agent.session.controlled` with who asked (#1181, the methods of #1144).
- An agent's `env` is described like a catalog MCP server's: variable names are
  shown and every value stays opaque. `args` stays withheld.
- A wrong field on a built-in step is reported on that field (`nodes.build.produces`)
  instead of on the step's type, and a misspelt type says it is not a node type.
- an opt-in tailnet ingress listener on a private Unix socket for `tailscale serve`
  (Linux, token authentication only): https required, Funnel refused, an optional Tailscale
  app-capability gate, and the bearer credential still the only identity (#1644).

#### daemon/app

- Enrolling a remote from Config › Remote daemons is held to the remote you
  reviewed (#1229): the form reads it with `remotes.binding`, and `remotes.enroll` refuses,
  without contacting the host or touching its credential, when its entry, credential or pinned
  keys changed since.

#### daemon/cli/app

- A `remotes:` entry can be bound to a machine on your tailnet with
  `tailnet: { node: <stable node ID> }` (#1229): delegation and enrollment dial that node's current
  Tailscale address at each connect, so a rename or new address keeps working, and a node that
  left, is offline or whose name now belongs to another machine is refused instead of dialled by
  name. The binding is part of the enrolled route (enroll again after binding), is never combined
  with `jump:`, and `orrery remote enroll --tailnet` reads the advertised keys of the bound node.
  The zero-touch setup's `--join` and the app's **Add from your tailnet** write it, and bind an
  entry they wrote earlier without it.

#### deploy

- `tools/deploy/server-bundle.py --platform win-x64` assembles the headless server
  bundle for Windows x64 hosts as a deterministic zip with its own `node.exe`, and a Windows
  check runs the unpacked bundle's version, demo, `validate` and daemon hello on every change to
  how it is built (#1238).
- The Windows server setup fetches the release's own Windows server bundle when no
  bundle is carried to it: only once the release records all three files, each download checked
  against that record before the signature check that always follows (#1238).
- `tools/deploy/orrery-server-setup.ps1` sets up a Windows x64 machine as a managed Orrery
  server in one step, as the Linux setup does: as the signed-in account, under
  `%LOCALAPPDATA%\orrery-server`, it verifies the signed Windows server bundle with the pinned
  cosign before unpacking it, runs it, receipts it, and runs the daemon from a per-user
  scheduled task that starts at boot with no stored password. Every step is idempotent, an
  installation it did not make is refused, and a failed or interrupted run is put back (#1238).

#### deploy/app

- A machine with no internet access can be set up as a managed server (#1234).
  Your computer fetches the signed server bundle, the pinned cosign and Sigstore's trusted root,
  checks their digests, and copies them over the profile's pinned SSH connection; the server
  still checks the bundle's signature itself before installing it. Only with the explicit
  `orrery-release.py stage --bundle --offline <dir>` does it use the carried cosign (only if it
  matches the pinned digest) and `trusted_root.json` (only if this release pins its digest).
  An offline stage never falls back to downloading a missing cosign. In the desktop app, the
  setup confirmation for a machine on your tailnet can switch carrying off, so the machine
  downloads and verifies the bundle itself.

#### docs

- The multi-machine guide describes WSL 2 with Tailscale SSH as an alternative for a
  Windows host: the distribution joins the tailnet as a Linux machine and is set up by the Linux
  path. Orrery does not build for or test it, and the guide lists what it costs (#1238).

#### engine

- agent steps can ask for a typed result: `output.schema` (a JSON Schema) makes the
  agent's final answer JSON of that shape, which Orrery checks and records as a JSON artifact the
  next step reads. Only the experimental Claude Agent SDK driver can ask for one; on other agents
  the step is refused (#1137).
- agent steps can ask for a typed result: `output.schema` (a JSON Schema) makes the
  agent's final answer JSON of that shape, which Orrery checks and records as a JSON artifact the
  next step reads. Only the experimental Codex app-server driver can ask for one; on other agents
  the step is refused (#1172).
- A pool step that cannot be opened on its member, because the member cannot be
  reached, refuses the credential or protocol, or does not have the agent's workflow, goes to
  the pool's next member with room instead (#1237). Nothing has been sent to the member it
  leaves. When no member can take it, the step fails and names each member and why. A retried
  step stays on the member it was sent to.

#### engine, agents

- an agent step can give a `driver: claude-agent-sdk` agent Orrery roles as subagents (`subagents:`, #1141, held). Each role has its own prompt, tools and model. Its tool calls are held to the rules of the agent that fills the role as well as the step's agent's rules, with the stricter applying, and asks and log entries name the role. A background role subagent can be stopped while the turn goes on. Incubating behind `ORRERY_INCUBATING=role-subagents`.

#### engine, core

- an agent step can fork an earlier step's session with `fork: { from, at: start | end }` (#1140, held): the fork keeps that step's history up to its start or end and works in a git worktree of its own. Only `driver: claude-agent-sdk` agents and the `git-worktree` workspace take it. The run log records which session and point each fork branched. Incubating behind `ORRERY_INCUBATING=session-fork`; a fork whose copied history includes another step's secret inputs, other MCP servers or skills, or a protected prompt is held. A fork of a session that was itself forked or resumed is held too.

#### protocol

- Remote daemon hosts can be found on your own Tailscale tailnet (#1225). Orrery reads
  the Tailscale client you are already signed in to, by its fixed install path, and never changes
  it or your tailnet. A profile picked from the tailnet is bound to the machine's stable node ID,
  so a renamed or reused name cannot redirect it, and a machine that runs Tailscale SSH can have
  its host key pinned from the keys your tailnet advertises instead of a fingerprint you check by
  hand. Those keys are vouched for by your tailnet's coordination server; Tailnet Lock does not
  sign them.
- 2.34 adds optional `name`, `kind`, `command` and `defaultModel` to `AgentView`, and `agentKindOf` / `agentKindLabel`. No argument or environment value is on the view.
- 2.36. `agents.detect` (under `agents.read`) reports whether a preset's
  default command or a configured agent's command resolves on the daemon's own machine, and an
  architecture mismatch, by looking only: it runs no agent, reads no credential and returns no
  path. The caller names preset or agent ids, never a path, and an unknown id refuses the call.
- 2.38. The draft operation `setWorkflow` also takes the workflow's `vars`, `inputs`
  and `inputSchema` (each the whole new value, merged so comments beside unchanged parts survive;
  `null` removes it), and a workflow draft lists `customNodeTypes`: the `custom:*` node types the
  active configuration has an executor for.
- `operator.discover` gains `allOperations` (up to 256), every method the caller may call. `operations` keeps its limit of 100 and leaves out methods added after 2.36, so a client from before 2.37 still parses a full grant's discovery. Clients read `discoveredOperations()`, which prefers the new field.

#### protocol 2.21

- `remotes.tailnetBinding` (`config.read`, `tailnet-hosts` only) answers
  `remotes.binding`'s review plus the node a remote is bound to, so the app's **Use the keys your
  tailnet advertises** reads keys for that node only (#1229). A daemon refuses a bound remote
  through `remotes.binding` and through `remotes.enroll` without a reviewed binding (reason
  `tailnet-bound`), so an older app cannot enroll a remote whose binding it cannot see.

#### protocol, daemon

- `workflowDrafts.create` and `workflowDrafts.listNew` (protocol 2.30): a draft of a workflow that does not exist yet, blank or copied from a registered one, which publish creates as `v1` with an exclusive create that never overwrites a file.
- `templates.delete` (protocol 2.37): delete a prompt template file. The daemon refuses while any workflow step or template still uses it, naming those uses, and also refuses while a configured workflow or template cannot be parsed to check; `validateOnly` returns that review (`usedBy`, `unchecked`) without deleting.
- `workflowDrafts.deleteWorkflow` (protocol 2.39): delete a published workflow's file and its layout, then activate a configuration without it. The daemon refuses while the program settings or a step in another workflow run it, naming those uses, while a configured workflow cannot be parsed to check or a step chooses its workflow at run time, and while anyone has an unpublished draft of it; `validateOnly` returns that review. History for past runs stays readable from the definitions the store recorded.
- `workflowDrafts.renameWorkflow` (protocol 2.40): change a published workflow's id and rewrite every reference to it in the same reviewed change, the program settings and each step in another workflow that runs it, then activate one configuration generation. `validateOnly` returns the references and a review token; the rename is refused when anything it covers changed since review, while a reference cannot be checked or rewritten, or while anyone has an unpublished draft of it, and every file is put back if activation refuses it.
- `templates.create` (protocol 2.33): the source of a new prompt template, a skeleton or a copy of a catalog template under a new id and name, which `templates.save` creates with an exclusive create that never overwrites a file. The catalog says where a new template goes and which `templates` pattern to add when none covers it.

#### protocol, daemon, app

- The Machines surface shows the focused daemon's remote pools
  (#1237). Each pool has a line with its members, how many are draining and the sessions this
  daemon holds on them; each remote has a line with the pools it is in, where it is draining,
  and those sessions against the cap this daemon has learned from it, or that the cap is not
  known until it answers. The panel says the counts are seen from this daemon and that a remote
  at none may still be busy. Read from `agents.list` while the surface is open, again on
  **Check again**, and dropped if the connection moved before the answer came. Protocol 2.19
  adds the optional `pools` and `sessionSlots.inUse.remotes` to `agents.list`, sent only with
  the flag on and only to a caller that also holds `config.read`.
- start a new workflow from a standard one (protocol 2.31): the New workflow sheet offers `ai-sdlc`, `program` and `plan-resume`, shipped with the app and sent with their prompt templates, names the agent roles each asks for, and keeps any template already in the workspace instead of replacing it; publish writes the new templates with the workflow and removes them again if activation refuses them.
- Rename a prompt template from Prompts (`templates.rename`, protocol 2.41). The review names every use it rewrites: the steps and decision-agent sources that select it, the templates that include it and includes in workflow text, each rewritten workflow published at its next version. The rename is refused while a configured source cannot be parsed, the new id is taken, or a use cannot be rewritten exactly; it activates one configuration generation and puts every file back if activation refuses it. Unpublished workflow drafts that name the template are listed, not rewritten.

#### release

- From the 0.9 line, Release (Windows server bundle) builds the Windows x64 server
  bundle for every release, signs it keylessly with its own identity, verifies and runs it on a
  clean Windows machine with a pinned cosign, and attaches it with its own record and receipt.
  It is optional on a release while Windows hosts incubate: a final publishes without it, or
  with all of it and its receipt, never with part of it (#1238).

#### tailnet hosts

- growing your pool of daemon hosts over your own Tailscale tailnet (#1225) is
  now an experimental feature, off by default. The app's machine list, setup, agents and
  workspace steps turn on with **Tailnet hosts (experimental)** in Config's App preferences
  (after a restart); a daemon's pools, tailnet-bound remotes and the command line's `--tailnet`,
  `push-repo` and `agent` commands turn on with `experimental: { tailnet-hosts: true }` in
  `orrery.config.yaml` (read when the daemon starts), or `ORRERY_EXPERIMENTAL=tailnet-hosts`.

#### tools

- the #706 enforcement acceptance suite runs every case it can on the Claude Agent SDK route (`claude-sdk-hook`, #1128): Orrery's hook callback, its answer to Claude's ask and the MCP relay's check, in process. The route has its own support-matrix row, holds no tier and leaves the ACP route's claim untouched. The same cases also run through a real Claude Code on that route, with a model stand-in and no account (`claude-sdk-connected`), and an installed receipt for the route binds the Agent SDK, the Claude Code image and the bundled session factory the run drove, and the settings it ran under. A Claude Agent SDK session now tells the model an ask nobody answered was unanswered, not that Orrery could not decide it.
- the Claude Agent SDK route's installed receipt carries tier B lifecycle evidence (#1129): a cancelled ask has no effect, a fresh session decides afresh (an MCP call included), and a call Orrery cannot decide in time is blocked. The cases a live agent cannot show run as diagnostics on the same bundled bridge. No tier changes.

#### workflows

- an agent step with `review` runs the agent's own code review of the uncommitted
  changes, a base branch or a commit, read-only, and records the findings as a `review` artifact.
  Only the experimental Codex app-server driver runs one (#1176).
- an agent step with `command` runs one command in the agent's sandbox without a
  model turn, decided by Orrery's permission rules first, and records its exit code and output.
  Only the experimental Codex app-server driver runs one (#1180).

### Changed

#### agents

- The plain-language rule judge's eval reports keep the HTTP status code of a call the
  provider refused (`httpStatus`, such as 401 or 429), and nothing else of the response, so a
  failing real-key run says whether the key, the balance or the model was the problem. The judge
  guide now says what the judge does on the Claude Agent SDK and Codex app-server routes now that
  both are on main behind their experimental features.
- on an SSH host, a file an agent reads or writes through Orrery's own file executor is now resolved on that host over SFTP (#1032): a link inside the workspace that leads outside the session roots is refused, the policy decides the file the path really reaches as well as the path as written, and only an ordinary file is read or written (never a directory, link, FIFO or device; new files are created exclusively). These checks are best effort, not proof of containment: the operations are still recorded as `unbound`, since SFTP cannot identify a file, and a create whose reply was lost is reported as an unknown effect. A host with no SFTP subsystem behaves as before.
- on an SSH host with `python3`, Orrery's own file executor now binds each read and write to the exact file that was authorized, as it does locally (#1032): a small helper is sent over the ssh connection when the session starts (nothing is installed on the host), it resolves and checks the file on the host, and creates new files and their directories through descriptors of the checked directory. Reads, writes to existing files and new files in an existing folder are recorded as `bound`; a new file that needs new folders made first is recorded as `unbound` (best effort). A host without `python3` keeps the SFTP path checks, which are best effort and recorded as `unbound`.
- on Linux, a new file an agent writes through Orrery's own file executor that needs directories made first is now created anchored to the checked directory (#1034): each directory is made and opened through the open directory above it, never by a name looked up again, so nothing is made outside that directory. It is still recorded as `compatibility` (best effort), since the new directories are checked only for type and device; a new file in a directory that exists stays `bound`. macOS and Windows are unchanged (best effort).
- with the experimental Codex app-server driver, every ask Codex sends (a command,
  network access, a file change, an MCP tool call, a write to a running terminal, a grant for
  the turn) is mapped into the same neutral call Orrery's policy decides for the ACP and Claude
  Agent SDK routes, so one policy decides all three. What Codex says beyond the call (the
  command's directory and parsed actions, its reason) is kept with it, unverified, and never
  decides. An MCP tool call Codex asks about is now decided as an unverified claim, as Gemini
  CLI's are (#1021): a deny or ask for `server: tool` applies, but no allow or remembered grant
  does, so a person is asked each time (#1155).
- the experimental Codex app-server driver (still refused for sessions) now checks
  Codex's whole package before every start, not only its executable: the bundled sandbox
  (`bwrap`), the code-mode host and `rg` must each be a plain file with the SHA-256 Orrery pinned
  for that Codex version. Codex prefers a `bwrap` on its `PATH` to its own and checks only its
  own, so Orrery also refuses to start it when a `bwrap` on that `PATH` could be replaced by your
  own user, rather than being root's alone, and refuses an agent whose `PATH` comes from a secret
  (#1286).
- the experimental Codex app-server driver now checks before every start whether the
  start is sealed: Codex's executable and its pinned package files, and every directory and link
  on the way to them, owned by root and writable by no one else, so no process of your own user
  can change what Orrery checked before Codex starts. It logs whether the start is sealed, and a
  session opened with `launchSeal: "require"` refuses an install that is not (#1286).

#### all

- ORCA is now **Orrery**. <!-- rename-keep: the old product name -->
  The app, the desktop packages, the command line and the documentation use the new name: the
  desktop CLI on `PATH` is `orrery` on Windows and Ubuntu, the Linux package is
  `orrery-desktop`, and the macOS bundle id is `com.schadewitz.orrery`. Installs of 0.8.1 and
  later accept Orrery releases from the update feed (#1311).

#### app

- Connect an agent says which part of Claude is missing. When the preset's `claude-agent-acp`
  adapter is not found on this computer, the sheet also looks for Claude Code's own `claude`
  and says whether Claude Code is installed and only its adapter is missing, or neither is. The
  shipped example configs and the multi-machine and integration guides now name
  `claude-agent-acp`, the adapter the Claude Code preset installs, instead of the retired
  `claude-code-acp`.
- on macOS and Windows, the desktop app now ships a small native addon that creates a new file an agent writes through Orrery's own file executor through handles from the checked directory, directories and all (#1034): every directory and the file are made through handles from the checked anchor, never by a name looked up again. On Windows each directory is made by a create that returns that very directory, held so it cannot be renamed away meanwhile. A new file in a directory that exists is recorded as `bound`; one whose directories must be made first is recorded as `compatibility` (best effort), as on Linux. Without the addon (a Windows server bundle) new files stay `compatibility`.
- The settings form on Config is short. A first-run workspace shows about fifteen
  controls with labels in words (agent id, name, command, roles and default model; where work
  happens, the folder or repository and the base branch), and everything else is under
  **Advanced** in named groups that open one at a time. Keys meant for the file only, such as
  `nativeToolHook`, `humanInput` and `storeDir`, are not drawn; when the file sets one, the form
  names it and keeps it through a save. Durations are shown in seconds. Raw is now **Edit
  YAML**, under Advanced. Hosts and Remote daemons are not drawn while only this computer is
  listed and no remote daemon is set.
- Changing a setting takes one review and one button. After **Validate and review**,
  **Save and apply** (also Ctrl/Cmd+S) saves exactly what was reviewed and makes it active, and
  says so in one sentence. A permission-policy change still needs its confirmation first. If the
  change is saved but does not become active, the message says so and what to do next, and
  **Apply saved configuration** appears only then. Saved revision and active generation ids
  move under **Details**. On/Off settings are real switches, and deleting a number's text
  clears it back to its default.
- Permissions are edited in one place, Agents › Permissions. An agent's configured rules
  and its fallthrough are editable there beside the rules "allow always" wrote; the edits join
  the settings draft and are saved through Configuration's review. Configuration's Permissions
  section and the settings form link to each agent's permissions instead of listing them, and
  new links `orrery://agent/<id>/permissions` and `orrery://config/settings` open those places.
  Machines are named one way in copy: SSH host, connection profile and remote daemon.
- Each settings concept has one place in the form. A workspace's and an agent's tools
  and skills are one checklist each instead of eight lists, writing the same keys: each entry is
  On, Off or As inherited (with what it inherits), and separately can grant workflows leave to
  turn it on at that scope. Concurrency limits holds the daemon's cap and every
  agent's and host's own, and points to the planning setting. Role overrides lists every role
  an agent fills, with which agent fills it. An agent's inline MCP servers point to the catalog.
- Config is now called **Settings** in the sidebar, its header and the palette, and app
  preferences are headed **App** with one line saying where they are kept. `orrery://config` links
  and the `⌘6` shortcut work as before. **Launch work** moved out of Settings: it is the first
  button on Runs and stays in the palette, and closing it returns to the surface it was opened
  from.
- Desktop first-run now registers the default `workflows/` and `templates/` folders
  beside the sample workflow and creates them empty, so a workflow or prompt template saved
  there is loaded the next time the daemon starts, with no edit to the path lists. Workspaces
  set up by an earlier version keep reopening unchanged.
- A prompt template preview asks for sample values in a form built from what the template and its partials read, one field per artifact or context value, in place of hand-written JSON. When the preview cannot render, it says why, for example an unknown function or an output bound.
- Prompt templates have a home on the Workflows surface. A **Prompts** tab beside **Workflows** lists every prompt template, partial and pack variant, with what uses each, and edits the one selected. It has its own link (`orrery://prompts/<id>`) and a **Prompt templates** palette command. The **Templates** button in Config's header is gone. So is the separate template assignment form, which wrote the workflow file around the draft system: choose a step's template in the workflow editor instead.
- Changing a prompt template takes one review and one confirmation. On the **Prompts** tab, **Validate and review** checks the change, and **Save and apply** saves it and makes future launches use it in the same press. If the change is saved but cannot be applied, the message gives the daemon's reason, and **Apply all saved templates** applies the whole saved template catalog once fixed. This replaces the separate Save, Review for Apply and Apply buttons.
- The app says **prompt template** for the reusable prompt a step sends, and **prompt** for the text written on a step, everywhere: the Prompts editor no longer says "instruction template", "template source" or "Templates and packs", and the step inspector's field is **Prompt template**. The editor and the pack field say in one line what a prompt template, a pack and a partial are. A step's **Inputs** field is now **Step inputs**, and Launch work heads the workflow's own values **Launch inputs**, so the two are no longer both called inputs. `docs/WORKFLOWS.md` explains the same words.

#### auth

- credentials issued from the `client` preset now include `host.telemetry.read`, so the app shows CPU, memory and disk for a machine reached through an SSH profile once that profile's credential is next issued. A read-only profile's `viewer` credential still does not have it (#490).
- credentials issued from the `owner` preset now include `host.telemetry.read`, so the desktop app's connection to its own daemon can read that machine's resources after the daemon restarts. Rotating an existing credential does not add it, and `operator` and `viewer` credentials still need an explicit grant (#491).

#### cli

- the session factory now opens the experimental Codex app-server driver
  (`driver: codex-app-server`) on Orrery's own machine, instead of refusing it. It is still
  experimental and not qualified as a guard (#1165), is never the default, and logs that for
  every session; on an SSH host (#1166) and on any other host it stays refused (#1154).
  Every session of the driver is refused, before anything starts or any secret is read, when a
  `CODEX_EXEC_SERVER_*` variable (such as `CODEX_EXEC_SERVER_URL`) would reach Codex, since Codex
  would take its executor from it.

#### daemon

- a restricted credential's `runs.list`, `inputs.list`, `claims.list` and store-wide `artifacts.list` are filtered inside the read model before any run's log is read, so they cost the runs the caller can see rather than every run in the store. Rows, totals and paging are unchanged.
- The plain-language rule judge's budget has a Windows ledger, still off. On Windows the
  budget and its anchor (`%LOCALAPPDATA%\Orrery\judge-budget-anchors`) would be written only
  through Orrery's native Windows layer: owner-only directories, a check of each before every
  reservation, and a flushed file renamed in place. The judge stays unavailable on Windows until
  that layer is accepted as the budget's durability evidence.
- The settings form now shows the default of non-secret fields, such as the store
  folder, timeouts and the workflow and template folders, from an audited table. Fields that
  may carry credentials still show none.

#### protocol

- 2.35. Each field of `config.get`'s `formSchema` may carry a `presentation` (label,
  tier, group and help), so every client draws the same settings, and `config.get` takes
  `flatSchema: false` to leave out the older flat `schema` description, which is now optional in
  the result. An older client still gets it, and the app falls back to its own copy of the labels
  against an older daemon.

#### store

- A store lock's holder now refreshes a heartbeat on its owner token, and a writer
  that times out waiting (`STORE_LOCK_TIMEOUT`) reports in `details.holder` where the holder ran
  (this host, another container, another machine or another host) and whether its heartbeat was
  still moving. A silent heartbeat is evidence for a person and never clears a lock. On Linux a
  holder in another container that shares this host name, or on another machine with the same
  host name, is no longer judged by a process id that means nothing here: its lock is left in
  place, as one from another host already was.
- Windows now carries a store forward to a new store format, as Linux and macOS do. Until now every Windows carryover was refused and the store stayed on its old format. The design (#910) is checked by the new automated power-cut test on NTFS (#947), which replays the carryover's writes to every flush point and to sampled states between flushes (random cuts and torn writes) and found the store intact or correctly refused in each. Restoring a Windows backup is not supported yet. Switching a store to SQLite or back is still refused on Windows.

  What this means on Windows: stores already using the current file-store format (`operator-journals-v4`, the format 0.8.2 writes for new stores) are not converted. The store's format marker decides this, not the last app version that used it. An older store is converted once, after its pre-conversion copy is written to an owner-only backup slot (`format-backups/store-backup-N.zip`). If a conversion is cut short, the next start finishes it when the store still matches the archive; otherwise the store is refused (`INTERRUPTED`) and the archive is kept. What you cannot do yet is restore that archive, either to recover a refused store or to go back to an older release (#1797). Unzipping it by hand gives back the files but not the owner-only access that protects the execution key and private records, so do not use that as a restore.

  Known limitation until #1797: if an older Orrery release refuses a converted Windows store as newer (`NEWER`) and suggests restoring a named backup, do not extract the Windows backup archive. Keep `format-backups/` as it is and open the store with a build that reads its format, this release or later.

### Fixed

#### agents

- under an agent's default permission policy, a hooked Claude Code session no longer waits on a person for Orrery's own memory tools (`memory_search`, `memory_mark`, `memory_propose`): its own permission ask and Orrery's pre-tool hook now allow them where only the policy's default would decide, as the relay already did (a rule that asks about or denies one still decides it, now at the relay too), and the tools are in the model's tool list from the start instead of behind Claude Code's tool search (#1398, #1401; incubating flag `project-memory`).

#### app

- Launch work can launch a workflow again from a fresh review once its earlier
  guided launch has finished. The earlier launch is released when the daemon confirms its
  run succeeded, failed or was cancelled, instead of refusing every later launch of that
  workflow until it was restored and abandoned by hand. A launch whose run may still be
  running, or whose end cannot be confirmed, is kept and refused as before, and a review
  that was already launched is refused rather than launched twice.
- On Windows, project setup no longer refuses every folder on a secondary data drive because of the drive root's stock "Authenticated Users: Modify" permission, and a refused folder now says which folder failed and why instead of "could not verify the selected directories" (#1217).
- On Linux, Orrery's window no longer freezes while the system keyring's unlock prompt
  is open. The run-intent journal now asks the keyring without blocking, and still refuses
  exactly as before when the prompt is cancelled: nothing is written without the keyring's key.
- An agent card names Codex or Claude Code installed on a managed server instead of
  calling it a custom command. Its command is that server's own Node, so the card now reads Node's
  first argument, and only to recognise an ACP adapter package's entry point.
- On Linux, Orrery's window no longer freezes while the system keyring's unlock prompt
  is open during a remote profile credential import or a connect that signs in. Profile
  credentials now ask the keyring without blocking, and still refuse exactly as before when the
  prompt is cancelled: nothing is written without the keyring's key. Credentials saved by 0.8.x
  stay readable.
- The Linux `.deb` installs its icon in every standard size, so GNOME shows the Orrery icon instead of a generic gear in the app grid, dock and Alt+Tab.
- Runs keeps a usable height for the run tree and the Event timeline at high display scaling or in a short window, and scrolls the surface as a whole instead of collapsing the timeline to no rows.
- In a narrow window at high scaling, Runs no longer draws its empty state under the status bar, the status bar cuts long text with an ellipsis (the full text is in its tooltip), and the run tree keeps its duration column.
- On Windows the title bar keeps its content clear of the minimize, maximize and close buttons at any scaling, and the window has a minimum size (560×380) at which every surface still lays out.
- Config keeps a withheld field's name and its "Value withheld" note on separate lines instead of running them together.
- Launch work on Runs scrolls in its own pane again, so the permission review and **Launch** can be reached in a window shorter than the page.
- an SSH profile has a **Sign in as** choice: Client (the default, as before), Owner, or Read only. Choose Owner for your own server, for example during **Add a machine**, so the Agents and Settings surfaces work; changing the choice replaces the credential on the next connect. The Agents surface says plainly when a sign-in cannot read agents instead of showing `AUTH_FORBIDDEN`.
- **Import credential…** is disabled on the SSH profile the app is connected to, with the same "Connect to another daemon first" reason as Edit and Remove, and an import the profile would refuse is now refused before the file picker opens instead of silently after a file is picked.
- A workspace whose `orrery.config.yaml` was edited by hand while Orrery was closed can be
  reopened again. After **Review saved configuration for reopening** in Settings › Project setup,
  **Bind reviewed saved configuration** now binds the reviewed file after a clean quit too
  (including after a same-boot recovery), where Bind used to be refused with a reconciliation the
  screen offered no button for (#1839). Downgrading a workspace after this Bind is unsupported: the
  Bind adds a `config-rebind-settled-NNNNNN.json` record to the workspace's
  `.orrery-first-run-ownership` evidence that 0.9.0-rc.2 and earlier do not understand. Stay on this
  release or a newer one for that workspace, and never edit or delete the evidence files.
- When project setup refuses for a reason it has no specific words for, its message now
  names the error's code (for example `FIRST_RUN_WINDOWS_UNAVAILABLE`, a general code from the
  Windows first-run boundary) so the failing layer can be told apart; the error's text and paths are
  still never shown (#1839). A failed **Bind reviewed saved configuration**, **Review saved
  configuration for reopening** or **Mark previous session ended** no longer suggests choosing a
  fresh workspace: it says what failed (for example Git, a full drive or a folder in use) or the
  code, and leaves the next step to that control's own instruction.
- When the app's own daemon for a workspace does not finish starting because a workflow is
  invalid (for example, it names an agent role no configured agent has), Project setup now names the
  workflow, node and problem, and says how to get going again: fix the workflow, quit and reopen
  Orrery, then use the recovery setup offers. A second Connect in the same app session now says the
  last start did not finish, instead of asking you to check folder ownership, access and Git (#1840).
- The message for a workflow that stops the local daemon from starting now says to run
  `orrery validate` from the app workspace, so it reads that workspace's configuration (#1840).
- upgrading from 0.8 now carries your preferences, remote daemon profiles and workspace selection across. 0.9 looked for 0.8's settings in the wrong folder, so after the upgrade setup asked for a fresh workspace. On Windows, the carried selection is also written privately, as setup requires. Your 0.8 workspace itself was never changed. A carry that is interrupted finishes on the next start and never replaces settings saved since. If you already started a 0.9 release candidate, it kept its own new settings and will not carry. To carry from 0.8 anyway: quit Orrery, move `preferences.json`, `remote-daemons` and `first-run` from the new settings folder into a backup folder (do not delete them), then start it again (#2134).
- An app workspace set up by 0.8 connects again after the upgrade to 0.9.0: the app starts its daemon on the workspace's own pre-rename config file and store instead of looking for `orrery.config.yaml`, which such a workspace does not have (#2192).

#### cli

- `orrery validate` with no file arguments now checks agent selectors and node capabilities against the config's agents, as `serve` does at start, so a pass means the daemon will start with those workflows. With file arguments it still checks each file against its own selectors and says so. The starter server config names the roles the release workflows need.

#### cli, daemon

- A managed server set up on 0.8 keeps its shipped workflows and templates
  after it updates itself to 0.9: `${ORCA_RELEASE}` in a config's `workflows:` and `templates:` <!-- rename-keep: the 0.8 config placeholder -->
  is read as `${ORRERY_RELEASE}`, with a deprecation warning, until 0.10 (#1824).

#### core

- Mermaid exports (`orrery graph`, `orrery validate --mermaid` and the plan graph) write
  node names, edge labels, conditions and decision keys as quoted text, so quotes, `|`, `#`,
  brackets, markup and line breaks in them show as typed instead of breaking the diagram. A
  node id Mermaid reads as syntax, such as `end`, is given a stand-in id, and a title that is
  not plain text is quoted.
- The plan graph's Mermaid export gives every plan item, decision and external
  dependency its own node id. Two ids that differ only in punctuation, such as `wi_a-b` and
  `wi_a.b`, no longer merge into one node, and an id Mermaid reads as syntax gets a stand-in.

#### daemon

- a delegated step no longer fails when the remote daemon's admission catalog is briefly busy with another parent's admission (`STORE_LOCK_TIMEOUT`); the step sends the same admission again, which can only admit the one run.
- cancelling a delegated step right after its remote run was admitted now cancels that run. The remote may refuse the first cancel while it is still starting the run (`RUN_LEASED_ELSEWHERE`); the delegating daemon now sends it again instead of leaving the remote run waiting.
- an HTTP refusal or a host-resource reply built from a thrown non-`Error` value now names only the kind of value and never echoes its text. Step and event errors are unchanged. The `minimatch` security override now requires 11.0.10 (GHSA-3924-r96c-gp9w).

#### delegation

- enrolling a remote now issues its credential for the workflows of agents
  that reach it through a `pool:` as well as those that name it as their `profile:`, so a
  machine that only serves a pool can be enrolled (#1237, #1233).

#### desktop

- on Windows, first-run setup interrupted by a restart is now recognized after the restart, so the app offers to end the previous session. The fence named the boot by Windows' boot environment GUID, which stays the same across a restart; it now names it by Windows' boot counter and machine id, read natively. Found by the new Windows 11 restart check (#1768).

#### engine

- cancelling a run in the moment it parks at a gate no longer leaves it parked; the cancel was answered as done and the run waited at its gate. The run now ends cancelled.

#### integrations, protocol

- The JEV endpoint (construction and restoration) and the
  daemon's WebSocket URL drop trailing `/` characters with a single linear pass instead of a
  regular expression whose time grew with the square of a long run of slashes. Endpoints
  resolve exactly as before.

#### security

- code scanning findings fixed in code: slug and profile-id trimming and the typed sidecar's duplicate-key check no longer use regexes that can backtrack, keychain slot ids are drawn without modulo bias, host configuration edits refuse prototype keys at every step, and the Linux server bundle build no longer uses a dependency cache.

#### store

- on Windows, a store lock left behind by a power cut or crash is now cleared on the next start when it provably belongs to an earlier start of the same machine (Windows' boot counter and machine id, read natively), as on Linux since #1197. Before, it stayed held and every start timed out until the lock was removed by hand. Found by the new Windows power-cut test (#947).
- on Windows, a power cut while the format carryover was writing its backup archive no longer leaves the store refused as "interrupted". A partly written archive (one whose entries fail their checksums) was never complete, so the format was never changed. The next start keeps that archive, takes a fresh backup in the other slot and finishes the carryover. Found by the Windows power-cut test (#947).
- on Windows, a start that carries the store forward no longer fails with ENOENT on a `.validate-` scratch directory in `format-backups`. Windows can keep listing a directory that start has just removed, and pruning now skips a scratch entry that is already gone. Found by the Windows power-cut test (#2066).

## 0.9.0-rc.3 - 2026-12-11

### Store format

The current store format (`operator-journals-v4`) is unchanged: stores already using
`operator-journals-v4` do not need format conversion. On Windows, an older store is now
converted to it once, when this release first opens it, after an owner-only copy is written to
`format-backups/`. There is no supported way yet to restore that copy, to recover a refused store
or to go back to an older release (#1797); see the Windows store entry under Changed before
trying a release that reads only the old format.

### Added

- **Codex app-server: the judge can advise on a network access, by host (experimental, off by default).** With `review.plainRules.experimental.kinds.networkHosts` on and its own disclosure grant (`--judge-disclosure-kind network-hosts`), a plain-language rule with `network` is shown to the judge for the network access a Codex command ask carries, when the command itself is already allowed by a typed rule. The judge sees only the host and protocol. Its verdict is advice shown to you with the ask: you still decide, and Orrery never accepts the host amendment Codex proposes. (#1184)
- **Codex app-server: the judge's read lane through Orrery's own read tool (experimental, off by default).** When a session admits Orrery's read tool for Codex, a plain-language read rule can allow one read through it, once, of a file Orrery verified and bound by identity; a hard-linked, linked or swapped file goes to a person. Codex's own shell reads are not judged. (#1186)
- **Codex app-server: the judge can advise on an MCP server's form and on a delegated task (experimental, off by default).** With `review.plainRules.experimental.kinds.elicitations` on, the judge's view of an MCP server's form is shown on the form, the server's text labelled as its claim; you still answer it. With `incomingPrompts` on, a delegated run's task is shown to the judge when the step starts, and its advice is recorded beside the turn. Neither ever answers anything. (#1187)

#### agents

- `driver: claude-agent-sdk` for a Claude agent (#1118, in progress): Orrery checks the person's own installed `claude` and their own `claude auth login` before a session and takes no Claude or Anthropic credential from the daemon's environment. The session itself runs through the SDK (#1120).
- a `driver: claude-agent-sdk` agent now runs its session through the Claude Agent SDK (#1120, in progress): one Claude Code process per session with no settings files, MCP servers or session files, turns that end on Claude's result, interrupt on cancel, and the run's usual text, thinking, tool and plan updates. Windows is refused, and the SDK's bundled CLI packages are never installed. The session offers Claude Code's own model list as its `model` option, and an `effort` option for models that take one, so a run's model choice reaches Claude.
- a `driver: claude-agent-sdk` session can resume an earlier session's transcript by its id (#1121), with the context-recovery guarantees of `session/load` on the ACP route: a required recovery that fails or times out is refused and opens nothing fresh, an optional one falls back to a fresh session and says so, and only a session id in UUID form is passed on to Claude Code.
- on a `driver: claude-agent-sdk` session, the note a person writes when declining a tool call reaches Claude with the decline (at most 2,000 characters, marked as theirs) (#1122).
- a `driver: claude-agent-sdk` session now decides every tool call with the agent's permission rules, people and answerer (#1122): a denied call never runs, an asked one goes to the person even where Claude would have run it unasked, and an allow covers that one call only, never remembered by Claude. Asks outside a live turn or after a cancel are denied, and a decline tells the model why. Glob and Grep stay denied.
- on a `driver: claude-agent-sdk` session Orrery's native tool hook runs in process (#1123): every call is decided as the ACP route's hook decides it, including asking a person about a call that runs outside the workspace; with `diagnostics.toolCalls: keep` it records the same tool-call telemetry lines (#1000). `nativeToolHook: on` is refused on this route as on ACP.
- a `driver: claude-agent-sdk` session attests the Claude Code Orrery starts (#1124): with `nativeToolHook: experimental` the `claude` file must be an image pinned for the SDK (0.3.337 with Claude Code 2.1.337, Linux x64) before Orrery runs anything, and what runs is Orrery's own read-only copy of the bytes it checked; the image its running child executes is checked again before the session is given work. Otherwise a mismatch is only logged. Nothing the CLI reports about itself is run.
- a `driver: claude-agent-sdk` session serves the agent's `mcpServers` to Claude (#1125). Orrery runs each server through the same MCP relay and checks as the ACP route and gives Claude only an in-process server by name; a tool call reaches the server only as the call the permission rules decided, in the live turn. Skills on this route are refused rather than dropped.
- a `driver: claude-agent-sdk` session takes secret references in the agent's `env` (#1126), planned, checked, read and redacted as on the ACP route, with every variable a secret is read from withheld from Claude. No inherited `CLAUDE_*` variable but `CLAUDE_CONFIG_DIR` reaches Claude, `additionalDirectories` are passed on, and a checkout's Claude settings, hooks and permission rules do not load.
- a `driver: claude-agent-sdk` agent's `claudeCode.settingSources` loads the Claude settings files it lists (none when left out), and `claudeCode.sandbox: on` runs Bash in Claude Code's command sandbox, as on the ACP route (#1126, #1134). A loaded file's allow rules, hooks and bypass mode cannot run a call Orrery's policy denies or asks about, but its hooks are programs Claude Code runs itself, so list only settings you trust.
- a `driver: claude-agent-sdk` session reports usage and limits from what Claude Code sends (#1127): each turn's context, token totals and estimated cost reach the run, a subscription limit that is close shows as a warning with its reset time, and a turn a limit stopped ends the step with a clear message and when the limit resets (an API key's HTTP 429 is told apart). Orrery keeps the SDK's own entrypoint, calls no usage endpoint and reads no credentials.
- an agent with `driver: claude-agent-sdk` runs on an SSH host (#1130). The SDK and Orrery's permission bridge stay on Orrery's machine; only `claude` runs on the host, started over its SSH configuration as the person's own login there, with that machine's Claude Code and sign-in and none of the daemon's environment. Environment values go to the remote shell over the connection's stdin, never a command line, and the host owns the launch: its processes carry a per-launch marker, launch and every stop share one lock and explicit states (a stop is confirmed only on evidence, otherwise reported unconfirmed and retried by the host), the host stops them by itself when Orrery's input ends or its heartbeat stops arriving, and every session end also stops them over a new connection, with a cleanup that cannot be confirmed reported as `remote-cleanup-unconfirmed` rather than closure. The host must be Linux with bash and flock. A `claude` that is not signed in there is refused with `claude auth login` guidance that names the host. Every call it makes is a person's to allow (no rule allows one, since Orrery cannot check a directory on that machine); secret references and `nativeToolHook: experimental` are refused there.
- the Claude Agent SDK route (`driver: claude-agent-sdk`) ships as an experimental feature, off by default (#1132). Turn it on with `experimental: { claude-agent-sdk: true }` in `orrery.config.yaml`; until then such an agent is refused before anything runs. The integration is not officially approved by Anthropic and is used at your own risk: the app's Config review shows that warning and asks you to accept it before saving a change that turns it on, first run shows it when you pick the SDK route, and the daemon logs it. ACP stays Claude's default route.
- Claude and Codex can ask you questions mid-turn. Orrery now offers ACP form
  elicitation, so Claude's `AskUserQuestion`, Codex's questions and MCP server forms reach you
  as a question card in Attention (or one prompt per field at the terminal), and your answer,
  or your decline, goes back to the agent. Before, Claude could not ask at all and Codex got
  blank answers. Only a person answers: an unattended run asks nobody, and forms that ask for
  a secret, have no fields or point at a URL are declined. See `docs/agent-questions.md`.
- `claudeCode: { settingSources, sandbox }` on a Claude ACP agent. `settingSources` chooses which of Claude Code's user, project and local settings files it reads (`[user]` leaves the checkout's `.claude/settings*.json` out, so a repository cannot add rules or servers Orrery did not choose); managed policy settings are not affected and still take precedence. `sandbox: on` (with `settingSources: []`, since loaded files would merge their own exceptions in) runs Bash in Claude Code's OS sandbox, failing the session if it cannot start and still asking about every command; sandboxed commands cannot write Orrery's store or read-only files, or read its private paths, but can read the store's ordinary state.
- on the Claude Agent SDK driver, a form an MCP server asks during one of Claude's tool calls is put to a person, tied to that call, and the server gets only their answer; a run with nobody to ask answers cancel (#1135).
- on the Claude Agent SDK driver, Claude's `AskUserQuestion` is put to a person as the same question card as over ACP, and their answer fills in the tool's input for that call (#1135). Only a person answers it; unattended or unanswered, the question is denied.
- on the Claude Agent SDK driver, Claude Code never switches a flagged turn to another model unasked. A new per-agent setting, `claudeCode.modelFallbackOffer` (off by default), decides whether its offer to retry on the fallback model is put to a person; left out, the first offer asks once whether to turn retry offers on, and the answer is remembered. Only a person's pick retries, only from the session's model to another model it offers, and a retry nobody picked stops the session (#1135).
- on the Claude Agent SDK driver, `claudeCode.sandbox` can set Claude Code's command sandbox per agent: extra write paths (never Orrery's protected paths) and a host allowlist. Sandboxed commands reach no other host, and nobody is asked to allow one; this holds for `sandbox: on` on that driver too (the ACP route is unchanged). Orrery refuses the session when the sandbox cannot start (#1136).
- a `driver: claude-agent-sdk` session can be forked at a turn (#1140, held): the fork shares the source's history up to that point and diverges after it, always in its own workspace. Sessions and turn results report the point a fork would branch at.
- on the Claude Agent SDK driver, a new per-agent setting, `claudeCode.read: orrery`, has Orrery perform every file read Claude makes: Claude Code's `Read` is replaced by Orrery's in-process `read_file` tool, each read is decided by the agent's permission rules, bound to the file that was decided and recorded on the step, as an ACP agent's reads are. Orrery's own machine only (#1142).
- on the Claude Agent SDK driver, Claude gets two of Orrery's own tools in process: `report_deliverable`, which shows on the step that one of its deliverables is written (every deliverable is still checked when the turn ends), and `update_plan`, which sets the plan shown on the step as `TodoWrite` does. Not offered to an agent that keeps prewarmed spares. An agent's own MCP server may no longer be named `orrery` on that driver (#1142).
- on the Claude Agent SDK driver, an agent can keep spare Claude Code processes started (`claudeCode.prewarm`, 0 to 4, off by default; about 250 MB each), so its sessions start without waiting for Claude Code. A spare only serves a session with the same setup, refuses every tool call until a session takes it, is attested before it is handed over when `nativeToolHook: experimental` is set, and falls back to a cold start whenever Claude Code refuses the hand-over (#1143).
- a running Claude Agent SDK session offers live controls (switch model, `default` or `plan` permission mode, stop a background task, reconnect or turn off one of Orrery's MCP servers) and diagnostics (models, commands, context usage, MCP server status, background tasks) to the daemon; the app's controls follow (#1144).
- the plain-language rule judge's experimental kinds reach `driver: claude-agent-sdk` agents as advice on the ask card (#1146, #1147, #1149, held): with `networkHosts` on, a `WebFetch` the rules ask about only by default is judged by its host (the judge sees the host and protocol only); with `mcpCalls` on, a call to a tool on one of the agent's own MCP servers is judged, only when Claude reports that server as Orrery's own in-process one; `edits` and `commands` add their advice too. The person still answers every one of these calls. All off by default.
- on the Claude Agent SDK driver with `claudeCode.read: orrery`, the plain-language judge can allow one of Orrery's reads once, as it does for an ACP agent's reads: only the very file Orrery bound, checked again after the verdict and before the read, with a replaced file going to the person (#1148).
- on the Claude Agent SDK driver with Claude Code's sandbox on, the judge's `networkHosts` kind can allow a sandboxed command to reach a host off the agent's allowlist, for that Claude Code process only. Orrery checks each such grant against the permission rules as they are now; once one no longer holds it stops Claude Code and every command it started, and the session continues in a new Claude Code on the same transcript, model and effort. (#1150).
- on the Claude Agent SDK driver with Claude Code's sandbox on, a host off the agent's allowlist that no judged rule allows is now put to a person, on a card that says what a yes grants: "Allow for this Claude session". Claude Code keeps an allowed host for its whole session, so a person's grant lasts for that Claude Code process, and once a typed `deny` names the host Orrery restarts Claude Code on the same transcript without it, as it does for the judge's grants. A typed `deny` refuses the host before anyone is asked; with nobody to answer, or in a session with role subagents (whose stricter rules a process-wide grant would bypass), the host is refused as before (#1150).
- the plain-language rule judge's advice kinds (#1151, #1152, held): `outsidePaths`, `plans`, `elicitations` and `incomingPrompts`. On `driver: claude-agent-sdk` agents the judge's view is shown on the ask for a path outside the workspace, beside a plan you are asked to approve, and on an MCP server's form, and recorded for a delegated run's prompts. Advice only, never an answer; all off by default. The app shows the judge's note on a form too.
- `driver: codex-app-server` on an agent (#1154), experimental: Codex through its
  own app-server on the user's own `codex login`, with no sign-in of Orrery's. Every session that
  asks for it is refused for now, at the session factory, the ACP launch and delegation; config
  rejects it on an `orrery-daemon` agent and together with `nativeToolHook` or `codexExecGate`.
  Not a guard, and no support tier.
- the Codex app-server driver has an SSH form, exercised by its tests only: Orrery's session factory still refuses an agent with this driver on an SSH host, with the experimental flag on or off, until the route is qualified (#1165). In that form the host checks its Codex against Orrery's pins and binds the started process to it, and Orrery confirms nothing of the launch is left running there when the session ends (#1166).
- the experimental Codex app-server driver (`driver: codex-app-server`, still refused
  for sessions) now has its own setup page (`docs/agents/codex-app-server.md`). The page covers the
  pinned native build, your own `codex login`, and what the driver does not fix: calls Codex runs
  in its sandbox, the IPC caveat, the hook's fail-open runner, and unconfirmed cancels. The app's
  first-run review shows such an agent as experimental with those caveats. It also says whether
  the executable's bytes match a Codex build Orrery pinned for the machine. Nothing is executed for
  that check (#1167).
- the Codex app-server route (`driver: codex-app-server`) ships as an experimental feature, off by default (#1168). Turn it on with `experimental: { codex-app-server: true }` in `orrery.config.yaml`; until then such an agent is refused before anything runs. codex-acp stays Codex's default route.
- on the experimental Codex app-server driver, Codex's questions (`request_user_input`)
  and forms the agent's MCP servers ask for reach a person as a question card, as on the ACP
  route (#1170).
- the experimental Codex app-server driver (the gate route is still refused at admission) can run with
  Orrery's exec gate as each thread's only executor (`driver: codex-app-server` with
  `codexExecGate: experimental`). Orrery tells Codex of the gate with `environment/add` and a
  per-session bearer token the gate checks on every connection (the address itself carries no
  secret), waits until Codex reports it ready, and starts or resumes every thread with the gate
  as its only environment. A thread Codex reports on any other environment, the gate's
  environment disconnecting, MCP servers on this route, and an SSH host all end or refuse the
  session; nothing falls back to Codex's own executor (#1171).
- the experimental Codex app-server driver gives Codex Orrery's step tools, the step's
  plan and deliverable reports, as Codex dynamic tools. A file read Orrery performs itself is built
  but off: it runs outside Codex's sandbox, so only a session that admits it explicitly, with the
  run's record, offers it (#1173).
- with the experimental Codex app-server driver, a person's note beside a declined
  ask now reaches the model: Orrery steers the running turn with it (`turn/steer`), or sends it
  ahead of the next prompt when the turn cannot be steered (#1174).
- with the experimental Codex app-server driver, a session can hand a person's
  guidance to the turn that is running (`turn/steer`), or ahead of the next prompt when no turn
  can take it (#1174).
- with the experimental Codex app-server driver, a session can open as a fork of
  another thread (`thread/fork`) and take its own thread back to an earlier turn
  (`thread/revert`, conversation only: files are not restored) (#1175).
- with the experimental Codex app-server driver, a running session reports its model,
  reasoning effort, Orrery's MCP servers and Codex's hooks, and takes a model or effort switch from
  the next turn. No control changes the approval policy, the reviewer or the sandbox (#1181).
- with the experimental Codex app-server driver and `diagnostics.toolCalls: keep`, Orrery
  also keeps what Codex reports beside its tool calls: every hook run, with a failed pre-tool or
  permission hook marked as a possible fail-open, and each applied file's diff, redacted and bounded
  (#1182).
- with the experimental Codex app-server driver, Codex subagents show under the step
  and their asks go through the same policy, with the subagent named on the ask. A subagent's
  turn is interrupted when its step is cancelled or ends. If one of its commands runs on after
  that, Orrery takes no further prompt on the session (#1183).
- on the Claude Agent SDK driver, project memory now switches Claude Code's own auto memory as it does over ACP (off unless the agent sets `ownMemory: on`), in the same settings layer, and the session records it (#1585).

#### agents, app

- on the `driver: claude-agent-sdk` route, a call Claude Code denied itself, a change to its settings and a compaction of the conversation now show in the run's timeline as rows of their own (#1145, held), whether or not the agent keeps diagnostics. They hold fixed text only (a built-in tool's name or a category, the settings source), never a reason, path or summary, and travel as agent notices, so no protocol change is needed.
- the usage windows of the login an agent runs on show on its Agents card
  (protocol 2.73, optional `usageLimits` on `AgentView`), and a workflow with
  `usageLimits.holdBelowPercentLeft` holds an agent step while a window has less left, until the
  person says to start it. Only the experimental Codex app-server driver reports limits, for a
  ChatGPT login (#1179).

#### agents, engine

- on the Claude Agent SDK driver, an agent (`claudeCode.maxTurns`, `claudeCode.maxBudgetUsd`) or a single step (`limits`) can set turn and budget caps that Claude Code enforces itself. The budget ends the turn once Claude Code's estimate of its spend has passed it, so the call that crosses it is still spent; it is an estimate, not an invoice limit. A cap hit ends the step with `AGENT_CAP_REACHED`, the cap, and the turns and estimated spend so far; a capped step gets a session of its own, and caps on any other agent are refused rather than ignored (#1138).
- a `driver: claude-agent-sdk` agent that keeps tool calls (`diagnostics.toolCalls: keep`) now also keeps its audit trail beside them (#1145, held): each tool call's result paired with its pre-tool record, Claude Code's own denials, config and watched-file changes, subagents, prompts and compactions, from observe-only in-process hooks. Tool outputs, prompts and compaction summaries are kept as fingerprints of the redacted text; `diagnostics.toolOutputs: keep` keeps a tool's output as redacted text too.

#### agents, engine, daemon, cli, app

- on the Claude Agent SDK driver, `claudeCode.fileCheckpoints: on` (off by default) has Claude Code keep a copy of each file before its edit tools change it, and Orrery records a digest of each such file before and after every edit. An operator can then restore an interrupted step's files to what they held when the step started (`orrery recovery restore-files <run> <step> --exclusive`, `runs.restoreFiles`, or **Restore Claude's edits** in the app). Claude Code writes the files in place, so a restore runs only when the operator states nothing else is editing them. Nothing is written unless every file Claude Code would put back still holds what Claude's last edit left, checked again after the restore is recorded as started and just before Claude Code is asked; each file is read again afterwards, and Claude Code is never asked twice. An edit made while the restore runs may be overwritten without detection. Reviewing a step no longer touches files. Files changed by shell commands or MCP tools are not restored; the restore lists those calls (#1139).

#### app

- the Machines surface shows the focused daemon's CPU, memory, swap, disk and temp headroom, its shared advisory warnings and how old the reading is, refreshed every ten seconds while the surface is open; where the daemon does not offer the read to the app's credential it says so instead (#492).
- first-run setup asks which Claude agent the new configuration gets: Claude through ACP (`claude-agent-acp`, selected first), Claude through the Claude Agent SDK (experimental, offered only when `claude` is found on PATH and not on Windows), or none yet. Finding `claude` runs nothing; its sign-in is checked when a session opens, and setup offers no sign-in. The saved-configuration review also names `claude-agent-acp` as the Claude ACP route (#1131).
- the Config form offers an agent's `driver` as a choice, with a note on the experimental `claude-agent-sdk` driver: it runs your own signed-in `claude` with your own Claude subscription or API key, one subscription per person, and Orrery never signs you in. Setup's saved-configuration review recognises a `driver: claude-agent-sdk` agent and checks its `claude` on PATH without running it (#1131). The agent support, hook coverage, integrations and plain-language rules pages describe the route.
- a permission card shows the text an agent sends with its ask, verbatim, such as the plan Claude asks to start on (`ExitPlanMode`), in a box that scrolls on its own; text longer than the card shows can only be declined. On the Claude Agent SDK driver the plan now travels with the ask, a plan too long to show is sent back to Claude without asking anybody, and a decline's note tells Claude what to change (#1135).
- a running step on a Claude Agent SDK session shows a Live session section: context usage, MCP server status, background tasks, models and commands, with controls to switch the model, set `default` or `plan` mode, stop a background task and reconnect or turn off an MCP server (#1144).
- a running Codex step's Live session section has a Guidance box that sends a person's
  words into the running turn, or ahead of the step's next prompt (#1174).
- a running step on a Codex app-server session (experimental driver) shows a Live session section: model and reasoning effort, Orrery's MCP servers and Codex's hooks, with controls to switch the model or effort from the next turn (#1181). The section is the one #1144 adds for Claude Agent SDK sessions.
- A remote daemon profile can be bound to a machine on your tailnet (#1226): it dials
  that machine's current Tailscale address on every connect and refuses to connect to a
  different machine that took its name. Its host key can be pinned from the keys the machine
  advertises when it runs Tailscale SSH (#1227). A Tailscale SSH login that waits for approval
  in your browser (check mode) now shows the approval link and waits for it, instead of timing
  out (#1228). Only for a machine on your tailnet, and only a page on Tailscale's coordination
  server, or on the control plane named in `ORRERY_TAILNET_LOGIN_ORIGIN`.
- Config › Remote daemons adds a remote from your tailnet (#1229): pick the machine, and
  **Add to configuration** puts its `remotes:` entry into the draft, filled from the machine and
  from a saved profile for it, optionally adding it to an existing pool (#1237), to review, save
  and apply like any other change; no YAML to copy. **Use the keys your tailnet advertises**
  enrolls it as `orrery remote enroll --tailnet` does: the app reads the advertised host keys
  when you enroll, refuses a machine that is not on your tailnet, shared in from another one or
  without Tailscale SSH, and the daemon refuses a server that presents any other key.
- The Machines surface says whether each watched machine from your tailnet is online
  there, from this computer's Tailscale client while the surface is open, and shows "Offline on
  your tailnet" with when it was last seen, beside why the connection failed (#1230).
- Add a machine and Add profile list the machines on your tailnet (#1233, #1226).
  Picking one binds the profile to it, hides the jump host, and allows setup only on an online
  Linux machine. Setup carries the signed bundle to the machine (#1234). A Tailscale SSH login
  that waits for approval is shown in the dialog with the page's host, and **Open approval
  page** opens it (#1228). The confirmation says when the host keys come from your tailnet
  (#1227).
- Machines has an "Add a machine" button that opens the connection dialog straight into
  adding a machine. Once a machine is set up and signed in, the dialog lists what is left, in
  order, with a way to do each: install and sign in its agents, connect to it to give its own
  configuration the pushed repository and installed agents, and **Add to this workspace**, which
  opens Configuration's Remote daemons with "Add from your tailnet" on that machine (#1233).
- While the app is connected to a managed server's profile, Config lists the agents
  installed there. **Add to configuration** puts the entry that runs one into the draft, to review,
  save and apply like any other change (#1235).
- While the app is connected to a managed server's profile, Config lists the repositories
  pushed there. **Use as workspace** puts the workspace settings that work in a pushed checkout
  into the draft, to review, save and apply like any other change (#1235).
- While the app is connected to a managed server's profile, Config lists this computer's
  workflows. **Copy to configuration** copies the workflow and the prompt templates it needs that
  the server lacks into `copied/` under the server root, never over a different file, and adds
  them to the draft, to review, save and apply like any other change. A workflow id the server
  already has is refused before anything is copied (#1235).
- In the connection dialog, **Agents** on a set-up machine's profile lists the agents
  Orrery can put there (Codex, GitHub Copilot CLI) and the state of each one (#1236): whether it is
  installed and signed in, or why an install is not usable. **Install** carries the pinned
  packages from this computer and shows the server config that runs the agent. **Sign in** runs
  the agent's own sign-in there and shows its code. **Open sign-in page** opens the page in your
  browser.
- On the Machines surface, a connected server Orrery set up lists the agents Orrery can put
  there (#1236): each with its name, kind and command as Agents shows them, the version installed,
  and whether it is signed in, not signed in, not installed or not usable. It is read with the
  same status as **Agents** in the connection dialog, once while the surface is open and again on
  **Check again**. A status that could not be read says unknown and why, and a reading is dropped
  when the connection or the machine's profile changes.
- An agent's arguments and environment are edited in the settings form, so Codex, Gemini
  CLI, OpenCode, Copilot CLI and Cline can be finished without Edit YAML. Arguments are
  write-only: the form says how many are set and lets you add one, replace them all or clear
  them, and shows the values only after **Show arguments** for that agent. Environment variables
  are bound to a declared secret; a literal value is written in Edit YAML. Review summaries still
  withhold every value.
- Config offers **Restart daemon now** when an applied change, such as a new or changed agent, needs the daemon to restart. For the app's own workspace it stops the daemon through the same guards as an update, starts it again from the saved setup and reconnects, so the change is loaded without quitting Orrery; running runs and open asks are named first and the restart waits for a confirmation. Connected to a daemon Orrery did not start, Config says what to run instead, and a read-only store shows nothing.
- An agent card says what the agent is: its display name (with the id under it), its kind (Claude Code, Codex, Gemini CLI and the other documented agents, read from the command), its default model and its command. "Handshake" and "Round trip" are now "Last connected" and "Time to connect". When the command is not found, **Check its command in Config** opens Config on that agent's entry (`orrery://config/agents/<id>`), and `orrery://agent/<id>` scrolls to the agent's card and selects it. A daemon before this release sends none of the new details, and its cards show the id as before.
- Connect an agent looks for a preset's command where the daemon runs, so a remote daemon
  answers for its own machine; an edited command, or an older daemon, is looked for on this
  computer, and the line says which. The
  setup review's agent check is one line per agent, saying what was found and the next step,
  without the lines that were the same for every agent.
- **Connect an agent** on the Agents surface (also its empty state's action, a palette command, and a button beside "Add agents entry" in Config's form) adds Claude Code, Codex, Gemini CLI, GitHub Copilot CLI, Cline, OpenCode, pi or another command in four steps: choose it, see whether its command is found on this computer with its install and sign-in commands to copy, pick roles and an optional default model, then save and test. The entry is written through Config's own validate, save and apply (the permission-policy confirmation included), the daemon restarts when the change needs it, and Test connection ends on ready or on the error with what to do next. Nothing is installed or signed in for you, and cancelling writes nothing. Each choice is the documented profile in `docs/agents/connect.md`, held to it by a test.
- "Connect an agent" signs GitHub Copilot CLI in from the app. In the Install and sign
  in step, **Sign in to GitHub Copilot CLI** runs Copilot's own device-code sign-in on this
  computer, shows the code to enter and an **Open sign-in page** button, and says when Copilot is
  signed in. Only the pinned build Orrery verified runs: the app asks first, in its own dialog
  naming the exact executable, then runs a private copy that still hashes to that build, signing in only to an existing
  Copilot profile that is private to the person and named in that dialog. Not
  offered on Windows. **Cancel sign-in**, leaving the step, closing the panel or the timeout stops
  the sign-in's whole process group. Copilot keeps its credential; the app stores and sends none.
  Codex and the other agents keep the sign-in command to copy.
- "Connect an agent" signs Codex in from the app too, on Linux x64. Give the new
  optional **Codex executable** (the Codex 0.171.0 binary) and **Codex home** (a new empty folder
  private to you, since Codex signs out what a home holds before it signs in) and **Sign in to Codex** runs `codex login --device-auth`, shows the code and
  **Open sign-in page** (only on `auth.openai.com`). Only the Codex image Orrery attests before every
  session runs, from a private copy, after the same native confirmation and profile checks as
  Copilot CLI. Both fields are written to the agent's `env` (`CODEX_PATH`, `CODEX_HOME`), so the
  adapter runs the Codex that signed in, with its account. Left empty, Codex keeps `codex login`
  to run yourself.
- create a workflow without leaving the app: New workflow (list header, empty list, palette) and Duplicate open a sheet with a name, a derived id and blank or a copy to start from, offer to add the folder to the configuration when no path covers it, and open the editor on the draft; never-published drafts are listed as "Draft, not published", publish as v1, and the viewer offers Launch this workflow.
- The workflow editor offers lists for an agent step. **Agent** lists the configured roles and agent ids, and **Template** lists the prompt template catalog. Typed values still work. Setting a template removes the step's inline prompt in the same edit, so the step no longer fails with "must not set both 'template' and 'prompt'", and one undo brings the prompt back. A new agent step now names the configuration's first role instead of `builder`, which a fresh configuration does not have.
- The workflow editor builds what Launch work asks for. With nothing selected, the
  inspector edits each launch input's name, type, required, default and help, the policy for
  other launch vars, and the workflow's variables; constraints it has no control for are kept,
  and a problem with an input shows on its field before publish. Registered custom node types
  appear in the palette and a node's type menu.
- Rename and Delete on each editable workflow in the Workflows list. Each shows its review first (what refers to the workflow or what a rename rewrites, what could not be checked, unpublished drafts, and launches waiting on this computer for this workspace) and is offered only while nothing holds it back. The review is held by the desktop with the daemon target it was read on: the change is refused after a switch to another daemon or workspace, and a launch of the workflow cannot be submitted from this desktop while the change is being made. Past runs keep the definition they started on.
- New prompt template on the Prompts tab, in the empty catalog and in the command palette: a name, an id and a blank skeleton or a copy to start from. The sheet says where the file goes and adds the templates path to the configuration when none covers it; the new template opens as a draft that the reviewed Save creates.
- "Save as prompt template…" on an agent step in the workflow editor turns its inline prompt into a new prompt template, saves and applies it, and switches the step to it in one undoable change.
- A dry run now shows, under **Simulated prompts** in the editor's dry run panel, the prompt each agent step would have been sent: the step's rendered prompt with the instructions and deliverables list Orrery adds to it, composed exactly as a live run composes them. The text goes only to whoever ran the dry run and is never stored; the run keeps a hash. Over the protocol (2.32), the `workflowDrafts.dryRun` answer carries it as `simulatedPrompts`, at most 64 KiB per prompt and 512 KiB in all, as encoded on the wire.
- The prompt template editor has an **Insert variable** menu. It puts what a template can read at the cursor: the artifacts the template requires, the work item, request, workspace and run context, and the partials it can include. You no longer need to look these up in the docs.
- Selecting an agent step in the workflow editor shows **Prompt this step sends**: the exact prompt from a dry run of the draft, including the instructions and deliverables the engine adds. No agent is called.
- **Edit prompt template** on an agent step opens its prompt template from that step, and **Insert variable** then also offers the step's own inputs, variables and outputs, and the artifacts other steps produce.
- saved HTTPS connections in the connection dialog (#1646), with the experimental
  `tailnet-hosts` flag: a name and a daemon's `https://` URL, such as a Linux host's tailnet
  ingress, and the credential issued for this computer, imported from a file and kept in the
  system keychain. The credential is only ever sent to that exact URL, and changing the URL
  forgets it.

#### app, cli

- Add a machine and `orrery remote add` set up a Windows machine as a managed Orrery
  server over its OpenSSH Server. They ask the machine which system it runs, inspect it read
  only, and after you confirm run the Windows setup in its own Windows PowerShell. That setup
  downloads and verifies the signed Windows bundle and runs the daemon as a scheduled task that
  starts at boot. Where the account may not register that, the task starts at the account's
  logon instead, both say so, and a later setup as an administrator moves it to boot. Windows
  machines on your tailnet can now be picked as hosts (#1238).

#### app, cli, deploy

- A Windows machine on your tailnet can now have its OpenSSH Server turned
  on for Orrery. Add a machine shows a line for an administrator PowerShell there, and so does
  `orrery remote windows-ssh`. The line downloads `orrery-windows-ssh.ps1` for your version and runs
  it only if it matches the copy your Orrery install ships. When the OpenSSH Server is already on,
  it changes nothing. Otherwise it lists each change and asks before making any:
  - install the Windows feature;
  - allow SSH over the Tailscale adapter, and block it on every other network adapter and from
    every address outside Tailscale's, with a scheduled task that adds adapters appearing later to the
    block and tries to stop `sshd` when it cannot;
  - start `sshd`, only once that block is in place.

  This is best-effort repair for a machine you trust, not a Tailscale-only boundary: at startup or
  when an adapter appears, `sshd` can be running before the task updates the block, and it says so
  before it asks. It refuses when the block would not hold, such as a firewall profile that is off or a policy
  that turns local firewall rules off. Windows Update keeps the
  OpenSSH Server updated; Orrery does not bundle it (#1238).

#### app, core, engine

- A pool member can be drained and then removed from its pool without
  YAML (#1237). With `tailnet-hosts` on, Config › Remote daemons lists the draft's pools with
  **Drain**, **Stop draining** and, once a member is draining, **Remove from pool**; each changes
  the draft for review, and removal keeps the remote's own entry. A run bound to an older
  configuration generation now sends no new step to a member the current configuration took out
  of its pool (or whose pool it removed), as if that member were draining.

#### app, daemon

- the run tree shows a step that forked an earlier step's Claude session right after that step, marked as its fork and from which end (#1140, held). `runs.get` reports it as the step's `forkedFrom` (protocol 2.66).

#### ci

- Claude's `AskUserQuestion` runs through the pinned Claude ACP adapter in the Claude hook acceptance job (#1133): the question reaches Orrery as a live input with its form, and an answer handed to Orrery's live answer path is delivered to the model.

#### cli

- `orrery store retries compact <days> [limit] [next]` turns finished run admissions
  and Request submissions whose run ended more than `<days>` days ago into small tombstones,
  and stops counting them against the retry quotas. The idempotency key stays taken: sending
  it again answers the new error `RETRY_EXPIRED` (protocol 2.77) with the original admission,
  run and Request ids, and nothing new is admitted. Nothing runs it automatically, there is
  no default age, and an older Orrery refuses a compacted journal. Not available on Windows yet.
- `orrery store retries` reports what the admission retry journal holds and what it
  costs on disk: claims by phase, kind and receipt, current and superseded record snapshots, key
  mappings and how full the quotas are. It only measures and changes nothing. Retention itself is
  planned in `docs/admission-retry-retention.md`; no cleanup exists yet.
- `orrery store retries reclaim [limit]` removes admission retry record snapshots
  that nothing reads again: the earlier phases of each claim, which a newer record has replaced.
  About a third of the retry journal's files. It changes no answer the journal gives,
  never releases an idempotency key, and is safe while the daemon runs. Nothing runs it
  automatically. Not available on Windows yet.
- `orrery remote enroll <id> --tailnet` enrolls a delegation remote with the host
  keys your tailnet advertises for its host (#1229), instead of fingerprints read off the
  worker's console with `--host-key`. The worker must run Tailscale SSH; a machine shared in
  from another tailnet still needs `--host-key`.
- `orrery auth issue … --permission P` (repeatable) issues exactly those permissions in place
  of the preset's, with the preset's scope; the zero-touch setup uses it for a credential that
  may only read and write the configuration (#1233).
- `orrery remote add <machine> --tailnet` carries on after the install with `--pool ID`
  (or `--join`), `--repo DIR` and `--agent ID`: it adds the machine to this workspace's
  `remotes[]` and pool without YAML, enrolls it with the host keys just confirmed, pushes the
  repository and installs and signs in the agents. Each finished step is journaled, bound to the
  node, account, directory and host keys confirmed, so a re-run resumes and never reuses a step
  on a different machine (#1233).
- the zero-touch setup sets the server's own `workspace:` and `agents:` from this
  computer and applies them on its daemon, with the plans the Config surface uses, through a
  credential the server issues for that one change and that is revoked right after (#1233).
- `orrery remote copy-workflows <host> --tailnet --workflow <id>` copies workflows from
  this workspace to a managed server, with the prompt templates they use that the server lacks and
  any workflow they run that it does not have yet, lists them in the server's own configuration
  and applies it there. `orrery remote add --tailnet --workflow <id>` does the same as part of
  the setup. It follows the same rules as the app's **Copy to configuration**, and lists nothing
  unless every file arrived intact (#1235).
- `orrery remote push-repo <host>` puts this repository on a server that `remote add`
  set up (#1235). The current branch, or each `--ref`, is copied as a git bundle over the pinned
  host key, and the host fetches it into a bare repository under the server root. A checkout
  beside it has that repository as `origin`. The host needs no git credentials. A branch is
  only moved forward, never overwritten. The command prints the `workspace:` settings for the
  server's config.
- `orrery remote agent install|login|status <host>` puts a pinned agent (Codex or
  GitHub Copilot CLI) on a server that `remote add` set up, and signs it in there (#1236). This
  computer downloads the agent's pinned npm packages, checks their integrity and copies them
  over the pinned host key. The host unpacks them without npm or any install script. Sign-in is
  the agent's own device-code flow, approved in this computer's browser, and the credential
  stays on the host.
- `orrery serve --tailnet-ingress <socket> [--tailnet-app-capability <name>]` opens the
  tailnet ingress listener only when the running tailscaled is a vetted release (1.104.4 or a later 1.104.x),
  prints the root `tailscale serve` command for it, and warns when the tailnet has no HTTPS
  certificate domain (#1645).

#### cli/app

- `orrery remote add <machine> --tailnet` sets up a machine from your tailnet
  by its name (#1233): the profile is bound to the machine, a Tailscale SSH login that needs
  approval prints the link, and when the machine runs Tailscale SSH the server is checked
  against the host keys your tailnet advertises instead of a first-seen key (#1227). A machine
  without Tailscale SSH gets the one command to enable it. `--push-bundle` copies the signed
  bundle from your computer (#1234). The desktop app's server check uses the advertised keys
  the same way.
- Claude Code can be installed on a managed server from this computer, like Codex and
  GitHub Copilot CLI (#1236): `orrery remote agent install <host> --agent claude`, or
  **Install** under **Agents** in the app. Orrery never signs Claude Code in. You run its own sign-in
  on the server with your own account, and `status` and the app show the one command to run
  there.

#### config

- `pools:` names groups of `remotes`, and a `type: orrery-daemon` agent can target one
  with `pool:` instead of `profile:` (#1237). Each step goes to a member with a free slot under
  that daemon's own session cap, the least used first, and waits with a message naming the
  pool when every member is full. A retried step goes back to the member it was sent to, never
  to another one. The config checks that every member is a remote listed once, that an agent
  names a pool that exists, and that a pool agent opens a session per step.
- experimental features can be turned on by their owner with `experimental: { <name>: true }` in `orrery.config.yaml` (#1239); an incubating or unknown name is refused. A feature whose risk must be accepted knowingly carries a warning: the app's Config review shows it and saves only once you accept it.

#### core, engine, daemon

- A pool member can be drained before it leaves: `pools[].draining`
  lists members (each one of the pool's `remotes`) that take no new step (#1237). A step already
  bound to a draining member, running there or retried by its delegation receipt, still goes
  to it, so it can finish. A step waiting for a slot when its member starts draining goes to
  another member. A member that starts draining after it was picked is checked again once its
  session opens (the step then goes to another member) and right before the run is sent there,
  after a protected task's hello (the step is refused, with nothing sent). When every member is draining, a pool step is
  refused at once, naming the pool. The engine's session-slot view counts the slots held on
  each remote, so a draining member can be seen to be idle.

#### daemon

- a run says who started and who cancelled it: `runs.get` and `runs.list` carry
  `startedBy` and `cancelledBy` (protocol 2.14), read from the run's log. The public log now
  names only the principal of every actor, never the credential it used, and a run whose log
  and ownership record disagree about who started it is visible to no restricted principal
  (#365).
- A credential can be scoped to specific plans. `orrery auth issue --plan-scope <id or key>`
  (repeatable) lets a bounded client, such as a bot that only sees its own runs, read and decide
  on those plans without being granted the whole workspace. Any other plan answers as one that
  does not exist, `plan.changed` reaches it only for its plans, and item, claim and journal views
  leave out the ids of runs outside its run scope. See `docs/daemon-security.md`.
- `orrery serve` answers `operator.hostResources` with an advisory snapshot of its own machine (CPU, memory, swap, disk and temp headroom), sampled only when asked and only for a credential that holds `host.telemetry.read`, which no preset grants yet (#490).
- the operator surface answers an agent's question (#1133): a live question's `inputs` row shows its form, and `operator.answer` with a live decision delivers the JSON answer into the turn, checked against the form. A question or answer over the operator surface's size limits is pointed to the app instead.
- `runs.liveSession` and `runs.controlSession` (protocol 2.67) read and steer a running step's Claude Agent SDK session; each control is recorded in the run's log as `agent.session.controlled` with who asked (#1144).
- `runs.liveSession` and `runs.controlSession` (protocol 2.70 on the held Codex branch) read and steer a running step's Codex app-server session; each control is recorded in the run's log as `agent.session.controlled` with who asked (#1181, the methods of #1144).
- An agent's `env` is described like a catalog MCP server's: variable names are
  shown and every value stays opaque. `args` stays withheld.
- A wrong field on a built-in step is reported on that field (`nodes.build.produces`)
  instead of on the step's type, and a misspelt type says it is not a node type.
- an opt-in tailnet ingress listener on a private Unix socket for `tailscale serve`
  (Linux, token authentication only): https required, Funnel refused, an optional Tailscale
  app-capability gate, and the bearer credential still the only identity (#1644).

#### daemon/app

- Enrolling a remote from Config › Remote daemons is held to the remote you
  reviewed (#1229): the form reads it with `remotes.binding`, and `remotes.enroll` refuses,
  without contacting the host or touching its credential, when its entry, credential or pinned
  keys changed since.

#### daemon/cli/app

- A `remotes:` entry can be bound to a machine on your tailnet with
  `tailnet: { node: <stable node ID> }` (#1229): delegation and enrollment dial that node's current
  Tailscale address at each connect, so a rename or new address keeps working, and a node that
  left, is offline or whose name now belongs to another machine is refused instead of dialled by
  name. The binding is part of the enrolled route (enroll again after binding), is never combined
  with `jump:`, and `orrery remote enroll --tailnet` reads the advertised keys of the bound node.
  The zero-touch setup's `--join` and the app's **Add from your tailnet** write it, and bind an
  entry they wrote earlier without it.

#### deploy

- `tools/deploy/server-bundle.py --platform win-x64` assembles the headless server
  bundle for Windows x64 hosts as a deterministic zip with its own `node.exe`, and a Windows
  check runs the unpacked bundle's version, demo, `validate` and daemon hello on every change to
  how it is built (#1238).
- The Windows server setup fetches the release's own Windows server bundle when no
  bundle is carried to it: only once the release records all three files, each download checked
  against that record before the signature check that always follows (#1238).
- `tools/deploy/orrery-server-setup.ps1` sets up a Windows x64 machine as a managed Orrery
  server in one step, as the Linux setup does: as the signed-in account, under
  `%LOCALAPPDATA%\orrery-server`, it verifies the signed Windows server bundle with the pinned
  cosign before unpacking it, runs it, receipts it, and runs the daemon from a per-user
  scheduled task that starts at boot with no stored password. Every step is idempotent, an
  installation it did not make is refused, and a failed or interrupted run is put back (#1238).

#### deploy/app

- A machine with no internet access can be set up as a managed server (#1234).
  Your computer fetches the signed server bundle, the pinned cosign and Sigstore's trusted root,
  checks their digests, and copies them over the profile's pinned SSH connection; the server
  still checks the bundle's signature itself before installing it. Only with the explicit
  `orrery-release.py stage --bundle --offline <dir>` does it use the carried cosign (only if it
  matches the pinned digest) and `trusted_root.json` (only if this release pins its digest).
  An offline stage never falls back to downloading a missing cosign. In the desktop app, the
  setup confirmation for a machine on your tailnet can switch carrying off, so the machine
  downloads and verifies the bundle itself.

#### docs

- The multi-machine guide describes WSL 2 with Tailscale SSH as an alternative for a
  Windows host: the distribution joins the tailnet as a Linux machine and is set up by the Linux
  path. Orrery does not build for or test it, and the guide lists what it costs (#1238).

#### engine

- agent steps can ask for a typed result: `output.schema` (a JSON Schema) makes the
  agent's final answer JSON of that shape, which Orrery checks and records as a JSON artifact the
  next step reads. Only the experimental Claude Agent SDK driver can ask for one; on other agents
  the step is refused (#1137).
- agent steps can ask for a typed result: `output.schema` (a JSON Schema) makes the
  agent's final answer JSON of that shape, which Orrery checks and records as a JSON artifact the
  next step reads. Only the experimental Codex app-server driver can ask for one; on other agents
  the step is refused (#1172).
- A pool step that cannot be opened on its member, because the member cannot be
  reached, refuses the credential or protocol, or does not have the agent's workflow, goes to
  the pool's next member with room instead (#1237). Nothing has been sent to the member it
  leaves. When no member can take it, the step fails and names each member and why. A retried
  step stays on the member it was sent to.

#### engine, agents

- an agent step can give a `driver: claude-agent-sdk` agent Orrery roles as subagents (`subagents:`, #1141, held). Each role has its own prompt, tools and model. Its tool calls are held to the rules of the agent that fills the role as well as the step's agent's rules, with the stricter applying, and asks and log entries name the role. A background role subagent can be stopped while the turn goes on. Incubating behind `ORRERY_INCUBATING=role-subagents`.

#### engine, core

- an agent step can fork an earlier step's session with `fork: { from, at: start | end }` (#1140, held): the fork keeps that step's history up to its start or end and works in a git worktree of its own. Only `driver: claude-agent-sdk` agents and the `git-worktree` workspace take it. The run log records which session and point each fork branched. Incubating behind `ORRERY_INCUBATING=session-fork`; a fork whose copied history includes another step's secret inputs, other MCP servers or skills, or a protected prompt is held. A fork of a session that was itself forked or resumed is held too.

#### protocol

- Remote daemon hosts can be found on your own Tailscale tailnet (#1225). Orrery reads
  the Tailscale client you are already signed in to, by its fixed install path, and never changes
  it or your tailnet. A profile picked from the tailnet is bound to the machine's stable node ID,
  so a renamed or reused name cannot redirect it, and a machine that runs Tailscale SSH can have
  its host key pinned from the keys your tailnet advertises instead of a fingerprint you check by
  hand. Those keys are vouched for by your tailnet's coordination server; Tailnet Lock does not
  sign them.
- 2.34 adds optional `name`, `kind`, `command` and `defaultModel` to `AgentView`, and `agentKindOf` / `agentKindLabel`. No argument or environment value is on the view.
- 2.36. `agents.detect` (under `agents.read`) reports whether a preset's
  default command or a configured agent's command resolves on the daemon's own machine, and an
  architecture mismatch, by looking only: it runs no agent, reads no credential and returns no
  path. The caller names preset or agent ids, never a path, and an unknown id refuses the call.
- 2.38. The draft operation `setWorkflow` also takes the workflow's `vars`, `inputs`
  and `inputSchema` (each the whole new value, merged so comments beside unchanged parts survive;
  `null` removes it), and a workflow draft lists `customNodeTypes`: the `custom:*` node types the
  active configuration has an executor for.
- `operator.discover` gains `allOperations` (up to 256), every method the caller may call. `operations` keeps its limit of 100 and leaves out methods added after 2.36, so a client from before 2.37 still parses a full grant's discovery. Clients read `discoveredOperations()`, which prefers the new field.

#### protocol 2.21

- `remotes.tailnetBinding` (`config.read`, `tailnet-hosts` only) answers
  `remotes.binding`'s review plus the node a remote is bound to, so the app's **Use the keys your
  tailnet advertises** reads keys for that node only (#1229). A daemon refuses a bound remote
  through `remotes.binding` and through `remotes.enroll` without a reviewed binding (reason
  `tailnet-bound`), so an older app cannot enroll a remote whose binding it cannot see.

#### protocol, daemon

- `workflowDrafts.create` and `workflowDrafts.listNew` (protocol 2.30): a draft of a workflow that does not exist yet, blank or copied from a registered one, which publish creates as `v1` with an exclusive create that never overwrites a file.
- `templates.delete` (protocol 2.37): delete a prompt template file. The daemon refuses while any workflow step or template still uses it, naming those uses, and also refuses while a configured workflow or template cannot be parsed to check; `validateOnly` returns that review (`usedBy`, `unchecked`) without deleting.
- `workflowDrafts.deleteWorkflow` (protocol 2.39): delete a published workflow's file and its layout, then activate a configuration without it. The daemon refuses while the program settings or a step in another workflow run it, naming those uses, while a configured workflow cannot be parsed to check or a step chooses its workflow at run time, and while anyone has an unpublished draft of it; `validateOnly` returns that review. History for past runs stays readable from the definitions the store recorded.
- `workflowDrafts.renameWorkflow` (protocol 2.40): change a published workflow's id and rewrite every reference to it in the same reviewed change, the program settings and each step in another workflow that runs it, then activate one configuration generation. `validateOnly` returns the references and a review token; the rename is refused when anything it covers changed since review, while a reference cannot be checked or rewritten, or while anyone has an unpublished draft of it, and every file is put back if activation refuses it.
- `templates.create` (protocol 2.33): the source of a new prompt template, a skeleton or a copy of a catalog template under a new id and name, which `templates.save` creates with an exclusive create that never overwrites a file. The catalog says where a new template goes and which `templates` pattern to add when none covers it.

#### protocol, daemon, app

- The Machines surface shows the focused daemon's remote pools
  (#1237). Each pool has a line with its members, how many are draining and the sessions this
  daemon holds on them; each remote has a line with the pools it is in, where it is draining,
  and those sessions against the cap this daemon has learned from it, or that the cap is not
  known until it answers. The panel says the counts are seen from this daemon and that a remote
  at none may still be busy. Read from `agents.list` while the surface is open, again on
  **Check again**, and dropped if the connection moved before the answer came. Protocol 2.19
  adds the optional `pools` and `sessionSlots.inUse.remotes` to `agents.list`, sent only with
  the flag on and only to a caller that also holds `config.read`.
- start a new workflow from a standard one (protocol 2.31): the New workflow sheet offers `ai-sdlc`, `program` and `plan-resume`, shipped with the app and sent with their prompt templates, names the agent roles each asks for, and keeps any template already in the workspace instead of replacing it; publish writes the new templates with the workflow and removes them again if activation refuses them.
- Rename a prompt template from Prompts (`templates.rename`, protocol 2.41). The review names every use it rewrites: the steps and decision-agent sources that select it, the templates that include it and includes in workflow text, each rewritten workflow published at its next version. The rename is refused while a configured source cannot be parsed, the new id is taken, or a use cannot be rewritten exactly; it activates one configuration generation and puts every file back if activation refuses it. Unpublished workflow drafts that name the template are listed, not rewritten.

#### release

- From the 0.9 line, Release (Windows server bundle) builds the Windows x64 server
  bundle for every release, signs it keylessly with its own identity, verifies and runs it on a
  clean Windows machine with a pinned cosign, and attaches it with its own record and receipt.
  It is optional on a release while Windows hosts incubate: a final publishes without it, or
  with all of it and its receipt, never with part of it (#1238).

#### tailnet hosts

- growing your pool of daemon hosts over your own Tailscale tailnet (#1225) is
  now an experimental feature, off by default. The app's machine list, setup, agents and
  workspace steps turn on with **Tailnet hosts (experimental)** in Config's App preferences
  (after a restart); a daemon's pools, tailnet-bound remotes and the command line's `--tailnet`,
  `push-repo` and `agent` commands turn on with `experimental: { tailnet-hosts: true }` in
  `orrery.config.yaml` (read when the daemon starts), or `ORRERY_EXPERIMENTAL=tailnet-hosts`.

#### tools

- the #706 enforcement acceptance suite runs every case it can on the Claude Agent SDK route (`claude-sdk-hook`, #1128): Orrery's hook callback, its answer to Claude's ask and the MCP relay's check, in process. The route has its own support-matrix row, holds no tier and leaves the ACP route's claim untouched. The same cases also run through a real Claude Code on that route, with a model stand-in and no account (`claude-sdk-connected`), and an installed receipt for the route binds the Agent SDK, the Claude Code image and the bundled session factory the run drove, and the settings it ran under. A Claude Agent SDK session now tells the model an ask nobody answered was unanswered, not that Orrery could not decide it.
- the Claude Agent SDK route's installed receipt carries tier B lifecycle evidence (#1129): a cancelled ask has no effect, a fresh session decides afresh (an MCP call included), and a call Orrery cannot decide in time is blocked. The cases a live agent cannot show run as diagnostics on the same bundled bridge. No tier changes.

#### workflows

- an agent step with `review` runs the agent's own code review of the uncommitted
  changes, a base branch or a commit, read-only, and records the findings as a `review` artifact.
  Only the experimental Codex app-server driver runs one (#1176).
- an agent step with `command` runs one command in the agent's sandbox without a
  model turn, decided by Orrery's permission rules first, and records its exit code and output.
  Only the experimental Codex app-server driver runs one (#1180).

### Changed

#### agents

- The plain-language rule judge's eval reports keep the HTTP status code of a call the
  provider refused (`httpStatus`, such as 401 or 429), and nothing else of the response, so a
  failing real-key run says whether the key, the balance or the model was the problem. The judge
  guide now says what the judge does on the Claude Agent SDK and Codex app-server routes now that
  both are on main behind their experimental features.
- on an SSH host, a file an agent reads or writes through Orrery's own file executor is now resolved on that host over SFTP (#1032): a link inside the workspace that leads outside the session roots is refused, the policy decides the file the path really reaches as well as the path as written, and only an ordinary file is read or written (never a directory, link, FIFO or device; new files are created exclusively). These checks are best effort, not proof of containment: the operations are still recorded as `unbound`, since SFTP cannot identify a file, and a create whose reply was lost is reported as an unknown effect. A host with no SFTP subsystem behaves as before.
- on an SSH host with `python3`, Orrery's own file executor now binds each read and write to the exact file that was authorized, as it does locally (#1032): a small helper is sent over the ssh connection when the session starts (nothing is installed on the host), it resolves and checks the file on the host, and creates new files and their directories through descriptors of the checked directory. Reads, writes to existing files and new files in an existing folder are recorded as `bound`; a new file that needs new folders made first is recorded as `unbound` (best effort). A host without `python3` keeps the SFTP path checks, which are best effort and recorded as `unbound`.
- on Linux, a new file an agent writes through Orrery's own file executor that needs directories made first is now created anchored to the checked directory (#1034): each directory is made and opened through the open directory above it, never by a name looked up again, so nothing is made outside that directory. It is still recorded as `compatibility` (best effort), since the new directories are checked only for type and device; a new file in a directory that exists stays `bound`. macOS and Windows are unchanged (best effort).
- with the experimental Codex app-server driver, every ask Codex sends (a command,
  network access, a file change, an MCP tool call, a write to a running terminal, a grant for
  the turn) is mapped into the same neutral call Orrery's policy decides for the ACP and Claude
  Agent SDK routes, so one policy decides all three. What Codex says beyond the call (the
  command's directory and parsed actions, its reason) is kept with it, unverified, and never
  decides. An MCP tool call Codex asks about is now decided as an unverified claim, as Gemini
  CLI's are (#1021): a deny or ask for `server: tool` applies, but no allow or remembered grant
  does, so a person is asked each time (#1155).
- the experimental Codex app-server driver (still refused for sessions) now checks
  Codex's whole package before every start, not only its executable: the bundled sandbox
  (`bwrap`), the code-mode host and `rg` must each be a plain file with the SHA-256 Orrery pinned
  for that Codex version. Codex prefers a `bwrap` on its `PATH` to its own and checks only its
  own, so Orrery also refuses to start it when a `bwrap` on that `PATH` could be replaced by your
  own user, rather than being root's alone, and refuses an agent whose `PATH` comes from a secret
  (#1286).
- the experimental Codex app-server driver now checks before every start whether the
  start is sealed: Codex's executable and its pinned package files, and every directory and link
  on the way to them, owned by root and writable by no one else, so no process of your own user
  can change what Orrery checked before Codex starts. It logs whether the start is sealed, and a
  session opened with `launchSeal: "require"` refuses an install that is not (#1286).

#### all

- ORCA is now **Orrery**. <!-- rename-keep: the old product name -->
  The app, the desktop packages, the command line and the documentation use the new name: the
  desktop CLI on `PATH` is `orrery` on Windows and Ubuntu, the Linux package is
  `orrery-desktop`, and the macOS bundle id is `com.schadewitz.orrery`. Installs of 0.8.1 and
  later accept Orrery releases from the update feed (#1311).

#### app

- Connect an agent says which part of Claude is missing. When the preset's `claude-agent-acp`
  adapter is not found on this computer, the sheet also looks for Claude Code's own `claude`
  and says whether Claude Code is installed and only its adapter is missing, or neither is. The
  shipped example configs and the multi-machine and integration guides now name
  `claude-agent-acp`, the adapter the Claude Code preset installs, instead of the retired
  `claude-code-acp`.
- on macOS and Windows, the desktop app now ships a small native addon that creates a new file an agent writes through Orrery's own file executor through handles from the checked directory, directories and all (#1034): every directory and the file are made through handles from the checked anchor, never by a name looked up again. On Windows each directory is made by a create that returns that very directory, held so it cannot be renamed away meanwhile. A new file in a directory that exists is recorded as `bound`; one whose directories must be made first is recorded as `compatibility` (best effort), as on Linux. Without the addon (a Windows server bundle) new files stay `compatibility`.
- The settings form on Config is short. A first-run workspace shows about fifteen
  controls with labels in words (agent id, name, command, roles and default model; where work
  happens, the folder or repository and the base branch), and everything else is under
  **Advanced** in named groups that open one at a time. Keys meant for the file only, such as
  `nativeToolHook`, `humanInput` and `storeDir`, are not drawn; when the file sets one, the form
  names it and keeps it through a save. Durations are shown in seconds. Raw is now **Edit
  YAML**, under Advanced. Hosts and Remote daemons are not drawn while only this computer is
  listed and no remote daemon is set.
- Changing a setting takes one review and one button. After **Validate and review**,
  **Save and apply** (also Ctrl/Cmd+S) saves exactly what was reviewed and makes it active, and
  says so in one sentence. A permission-policy change still needs its confirmation first. If the
  change is saved but does not become active, the message says so and what to do next, and
  **Apply saved configuration** appears only then. Saved revision and active generation ids
  move under **Details**. On/Off settings are real switches, and deleting a number's text
  clears it back to its default.
- Permissions are edited in one place, Agents › Permissions. An agent's configured rules
  and its fallthrough are editable there beside the rules "allow always" wrote; the edits join
  the settings draft and are saved through Configuration's review. Configuration's Permissions
  section and the settings form link to each agent's permissions instead of listing them, and
  new links `orrery://agent/<id>/permissions` and `orrery://config/settings` open those places.
  Machines are named one way in copy: SSH host, connection profile and remote daemon.
- Each settings concept has one place in the form. A workspace's and an agent's tools
  and skills are one checklist each instead of eight lists, writing the same keys: each entry is
  On, Off or As inherited (with what it inherits), and separately can grant workflows leave to
  turn it on at that scope. Concurrency limits holds the daemon's cap and every
  agent's and host's own, and points to the planning setting. Role overrides lists every role
  an agent fills, with which agent fills it. An agent's inline MCP servers point to the catalog.
- Config is now called **Settings** in the sidebar, its header and the palette, and app
  preferences are headed **App** with one line saying where they are kept. `orrery://config` links
  and the `⌘6` shortcut work as before. **Launch work** moved out of Settings: it is the first
  button on Runs and stays in the palette, and closing it returns to the surface it was opened
  from.
- Desktop first-run now registers the default `workflows/` and `templates/` folders
  beside the sample workflow and creates them empty, so a workflow or prompt template saved
  there is loaded the next time the daemon starts, with no edit to the path lists. Workspaces
  set up by an earlier version keep reopening unchanged.
- A prompt template preview asks for sample values in a form built from what the template and its partials read, one field per artifact or context value, in place of hand-written JSON. When the preview cannot render, it says why, for example an unknown function or an output bound.
- Prompt templates have a home on the Workflows surface. A **Prompts** tab beside **Workflows** lists every prompt template, partial and pack variant, with what uses each, and edits the one selected. It has its own link (`orrery://prompts/<id>`) and a **Prompt templates** palette command. The **Templates** button in Config's header is gone. So is the separate template assignment form, which wrote the workflow file around the draft system: choose a step's template in the workflow editor instead.
- Changing a prompt template takes one review and one confirmation. On the **Prompts** tab, **Validate and review** checks the change, and **Save and apply** saves it and makes future launches use it in the same press. If the change is saved but cannot be applied, the message gives the daemon's reason, and **Apply all saved templates** applies the whole saved template catalog once fixed. This replaces the separate Save, Review for Apply and Apply buttons.
- The app says **prompt template** for the reusable prompt a step sends, and **prompt** for the text written on a step, everywhere: the Prompts editor no longer says "instruction template", "template source" or "Templates and packs", and the step inspector's field is **Prompt template**. The editor and the pack field say in one line what a prompt template, a pack and a partial are. A step's **Inputs** field is now **Step inputs**, and Launch work heads the workflow's own values **Launch inputs**, so the two are no longer both called inputs. `docs/WORKFLOWS.md` explains the same words.

#### auth

- credentials issued from the `client` preset now include `host.telemetry.read`, so the app shows CPU, memory and disk for a machine reached through an SSH profile once that profile's credential is next issued. A read-only profile's `viewer` credential still does not have it (#490).
- credentials issued from the `owner` preset now include `host.telemetry.read`, so the desktop app's connection to its own daemon can read that machine's resources after the daemon restarts. Rotating an existing credential does not add it, and `operator` and `viewer` credentials still need an explicit grant (#491).

#### cli

- the session factory now opens the experimental Codex app-server driver
  (`driver: codex-app-server`) on Orrery's own machine, instead of refusing it. It is still
  experimental and not qualified as a guard (#1165), is never the default, and logs that for
  every session; on an SSH host (#1166) and on any other host it stays refused (#1154).
  Every session of the driver is refused, before anything starts or any secret is read, when a
  `CODEX_EXEC_SERVER_*` variable (such as `CODEX_EXEC_SERVER_URL`) would reach Codex, since Codex
  would take its executor from it.

#### daemon

- a restricted credential's `runs.list`, `inputs.list`, `claims.list` and store-wide `artifacts.list` are filtered inside the read model before any run's log is read, so they cost the runs the caller can see rather than every run in the store. Rows, totals and paging are unchanged.
- The plain-language rule judge's budget has a Windows ledger, still off. On Windows the
  budget and its anchor (`%LOCALAPPDATA%\Orrery\judge-budget-anchors`) would be written only
  through Orrery's native Windows layer: owner-only directories, a check of each before every
  reservation, and a flushed file renamed in place. The judge stays unavailable on Windows until
  that layer is accepted as the budget's durability evidence.
- The settings form now shows the default of non-secret fields, such as the store
  folder, timeouts and the workflow and template folders, from an audited table. Fields that
  may carry credentials still show none.

#### protocol

- 2.35. Each field of `config.get`'s `formSchema` may carry a `presentation` (label,
  tier, group and help), so every client draws the same settings, and `config.get` takes
  `flatSchema: false` to leave out the older flat `schema` description, which is now optional in
  the result. An older client still gets it, and the app falls back to its own copy of the labels
  against an older daemon.

#### store

- A store lock's holder now refreshes a heartbeat on its owner token, and a writer
  that times out waiting (`STORE_LOCK_TIMEOUT`) reports in `details.holder` where the holder ran
  (this host, another container, another machine or another host) and whether its heartbeat was
  still moving. A silent heartbeat is evidence for a person and never clears a lock. On Linux a
  holder in another container that shares this host name, or on another machine with the same
  host name, is no longer judged by a process id that means nothing here: its lock is left in
  place, as one from another host already was.
- Windows now carries a store forward to a new store format, as Linux and macOS do. Until now every Windows carryover was refused and the store stayed on its old format. The design (#910) is checked by the new automated power-cut test on NTFS (#947), which replays the carryover's writes to every flush point and to sampled states between flushes (random cuts and torn writes) and found the store intact or correctly refused in each. Restoring a Windows backup is not supported yet. Switching a store to SQLite or back is still refused on Windows.

  What this means on Windows: stores already using the current file-store format (`operator-journals-v4`, the format 0.8.2 writes for new stores) are not converted. The store's format marker decides this, not the last app version that used it. An older store is converted once, after its pre-conversion copy is written to an owner-only backup slot (`format-backups/store-backup-N.zip`). If a conversion is cut short, the next start finishes it when the store still matches the archive; otherwise the store is refused (`INTERRUPTED`) and the archive is kept. What you cannot do yet is restore that archive, either to recover a refused store or to go back to an older release (#1797). Unzipping it by hand gives back the files but not the owner-only access that protects the execution key and private records, so do not use that as a restore.

  Known limitation until #1797: if an older Orrery release refuses a converted Windows store as newer (`NEWER`) and suggests restoring a named backup, do not extract the Windows backup archive. Keep `format-backups/` as it is and open the store with a build that reads its format, this release or later.

### Fixed

#### agents

- under an agent's default permission policy, a hooked Claude Code session no longer waits on a person for Orrery's own memory tools (`memory_search`, `memory_mark`, `memory_propose`): its own permission ask and Orrery's pre-tool hook now allow them where only the policy's default would decide, as the relay already did (a rule that asks about or denies one still decides it, now at the relay too), and the tools are in the model's tool list from the start instead of behind Claude Code's tool search (#1398, #1401; incubating flag `project-memory`).

#### app

- Launch work can launch a workflow again from a fresh review once its earlier
  guided launch has finished. The earlier launch is released when the daemon confirms its
  run succeeded, failed or was cancelled, instead of refusing every later launch of that
  workflow until it was restored and abandoned by hand. A launch whose run may still be
  running, or whose end cannot be confirmed, is kept and refused as before, and a review
  that was already launched is refused rather than launched twice.
- On Windows, project setup no longer refuses every folder on a secondary data drive because of the drive root's stock "Authenticated Users: Modify" permission, and a refused folder now says which folder failed and why instead of "could not verify the selected directories" (#1217).
- On Linux, Orrery's window no longer freezes while the system keyring's unlock prompt
  is open. The run-intent journal now asks the keyring without blocking, and still refuses
  exactly as before when the prompt is cancelled: nothing is written without the keyring's key.
- An agent card names Codex or Claude Code installed on a managed server instead of
  calling it a custom command. Its command is that server's own Node, so the card now reads Node's
  first argument, and only to recognise an ACP adapter package's entry point.
- On Linux, Orrery's window no longer freezes while the system keyring's unlock prompt
  is open during a remote profile credential import or a connect that signs in. Profile
  credentials now ask the keyring without blocking, and still refuse exactly as before when the
  prompt is cancelled: nothing is written without the keyring's key. Credentials saved by 0.8.x
  stay readable.
- The Linux `.deb` installs its icon in every standard size, so GNOME shows the Orrery icon instead of a generic gear in the app grid, dock and Alt+Tab.
- Runs keeps a usable height for the run tree and the Event timeline at high display scaling or in a short window, and scrolls the surface as a whole instead of collapsing the timeline to no rows.
- In a narrow window at high scaling, Runs no longer draws its empty state under the status bar, the status bar cuts long text with an ellipsis (the full text is in its tooltip), and the run tree keeps its duration column.
- On Windows the title bar keeps its content clear of the minimize, maximize and close buttons at any scaling, and the window has a minimum size (560×380) at which every surface still lays out.
- Config keeps a withheld field's name and its "Value withheld" note on separate lines instead of running them together.
- Launch work on Runs scrolls in its own pane again, so the permission review and **Launch** can be reached in a window shorter than the page.
- an SSH profile has a **Sign in as** choice: Client (the default, as before), Owner, or Read only. Choose Owner for your own server, for example during **Add a machine**, so the Agents and Settings surfaces work; changing the choice replaces the credential on the next connect. The Agents surface says plainly when a sign-in cannot read agents instead of showing `AUTH_FORBIDDEN`.
- **Import credential…** is disabled on the SSH profile the app is connected to, with the same "Connect to another daemon first" reason as Edit and Remove, and an import the profile would refuse is now refused before the file picker opens instead of silently after a file is picked.
- A workspace whose `orrery.config.yaml` was edited by hand while Orrery was closed can be
  reopened again. After **Review saved configuration for reopening** in Settings › Project setup,
  **Bind reviewed saved configuration** now binds the reviewed file after a clean quit too
  (including after a same-boot recovery), where Bind used to be refused with a reconciliation the
  screen offered no button for (#1839). Downgrading a workspace after this Bind is unsupported: the
  Bind adds a `config-rebind-settled-NNNNNN.json` record to the workspace's
  `.orrery-first-run-ownership` evidence that 0.9.0-rc.2 and earlier do not understand. Stay on this
  release or a newer one for that workspace, and never edit or delete the evidence files.
- When project setup refuses for a reason it has no specific words for, its message now
  names the error's code (for example `FIRST_RUN_WINDOWS_UNAVAILABLE`, a general code from the
  Windows first-run boundary) so the failing layer can be told apart; the error's text and paths are
  still never shown (#1839). A failed **Bind reviewed saved configuration**, **Review saved
  configuration for reopening** or **Mark previous session ended** no longer suggests choosing a
  fresh workspace: it says what failed (for example Git, a full drive or a folder in use) or the
  code, and leaves the next step to that control's own instruction.
- When the app's own daemon for a workspace does not finish starting because a workflow is
  invalid (for example, it names an agent role no configured agent has), Project setup now names the
  workflow, node and problem, and says how to get going again: fix the workflow, quit and reopen
  Orrery, then use the recovery setup offers. A second Connect in the same app session now says the
  last start did not finish, instead of asking you to check folder ownership, access and Git (#1840).
- The message for a workflow that stops the local daemon from starting now says to run
  `orrery validate` from the app workspace, so it reads that workspace's configuration (#1840).

#### cli

- `orrery validate` with no file arguments now checks agent selectors and node capabilities against the config's agents, as `serve` does at start, so a pass means the daemon will start with those workflows. With file arguments it still checks each file against its own selectors and says so. The starter server config names the roles the release workflows need.

#### cli, daemon

- A managed server set up on 0.8 keeps its shipped workflows and templates
  after it updates itself to 0.9: `${ORCA_RELEASE}` in a config's `workflows:` and `templates:` <!-- rename-keep: the 0.8 config placeholder -->
  is read as `${ORRERY_RELEASE}`, with a deprecation warning, until 0.10 (#1824).

#### core

- Mermaid exports (`orrery graph`, `orrery validate --mermaid` and the plan graph) write
  node names, edge labels, conditions and decision keys as quoted text, so quotes, `|`, `#`,
  brackets, markup and line breaks in them show as typed instead of breaking the diagram. A
  node id Mermaid reads as syntax, such as `end`, is given a stand-in id, and a title that is
  not plain text is quoted.
- The plan graph's Mermaid export gives every plan item, decision and external
  dependency its own node id. Two ids that differ only in punctuation, such as `wi_a-b` and
  `wi_a.b`, no longer merge into one node, and an id Mermaid reads as syntax gets a stand-in.

#### daemon

- a delegated step no longer fails when the remote daemon's admission catalog is briefly busy with another parent's admission (`STORE_LOCK_TIMEOUT`); the step sends the same admission again, which can only admit the one run.
- cancelling a delegated step right after its remote run was admitted now cancels that run. The remote may refuse the first cancel while it is still starting the run (`RUN_LEASED_ELSEWHERE`); the delegating daemon now sends it again instead of leaving the remote run waiting.
- an HTTP refusal or a host-resource reply built from a thrown non-`Error` value now names only the kind of value and never echoes its text. Step and event errors are unchanged. The `minimatch` security override now requires 11.0.10 (GHSA-3924-r96c-gp9w).

#### delegation

- enrolling a remote now issues its credential for the workflows of agents
  that reach it through a `pool:` as well as those that name it as their `profile:`, so a
  machine that only serves a pool can be enrolled (#1237, #1233).

#### desktop

- on Windows, first-run setup interrupted by a restart is now recognized after the restart, so the app offers to end the previous session. The fence named the boot by Windows' boot environment GUID, which stays the same across a restart; it now names it by Windows' boot counter and machine id, read natively. Found by the new Windows 11 restart check (#1768).

#### engine

- cancelling a run in the moment it parks at a gate no longer leaves it parked; the cancel was answered as done and the run waited at its gate. The run now ends cancelled.

#### integrations, protocol

- The JEV endpoint (construction and restoration) and the
  daemon's WebSocket URL drop trailing `/` characters with a single linear pass instead of a
  regular expression whose time grew with the square of a long run of slashes. Endpoints
  resolve exactly as before.

#### security

- code scanning findings fixed in code: slug and profile-id trimming and the typed sidecar's duplicate-key check no longer use regexes that can backtrack, keychain slot ids are drawn without modulo bias, host configuration edits refuse prototype keys at every step, and the Linux server bundle build no longer uses a dependency cache.

#### store

- on Windows, a store lock left behind by a power cut or crash is now cleared on the next start when it provably belongs to an earlier start of the same machine (Windows' boot counter and machine id, read natively), as on Linux since #1197. Before, it stayed held and every start timed out until the lock was removed by hand. Found by the new Windows power-cut test (#947).
- on Windows, a power cut while the format carryover was writing its backup archive no longer leaves the store refused as "interrupted". A partly written archive (one whose entries fail their checksums) was never complete, so the format was never changed. The next start keeps that archive, takes a fresh backup in the other slot and finishes the carryover. Found by the Windows power-cut test (#947).
- on Windows, a start that carries the store forward no longer fails with ENOENT on a `.validate-` scratch directory in `format-backups`. Windows can keep listing a directory that start has just removed, and pruning now skips a scratch entry that is already gone. Found by the Windows power-cut test (#2066).

## 0.9.0-rc.2 - 2026-12-10

### Store format

The current store format (`operator-journals-v4`) is unchanged: stores already using
`operator-journals-v4` do not need format conversion. On Windows, an older store is now
converted to it once, when this release first opens it, after an owner-only copy is written to
`format-backups/`. There is no supported way yet to restore that copy, to recover a refused store
or to go back to an older release (#1797); see the Windows store entry under Changed before
trying a release that reads only the old format.

### Added

- **Codex app-server: the judge can advise on a network access, by host (experimental, off by default).** With `review.plainRules.experimental.kinds.networkHosts` on and its own disclosure grant (`--judge-disclosure-kind network-hosts`), a plain-language rule with `network` is shown to the judge for the network access a Codex command ask carries, when the command itself is already allowed by a typed rule. The judge sees only the host and protocol. Its verdict is advice shown to you with the ask: you still decide, and Orrery never accepts the host amendment Codex proposes. (#1184)
- **Codex app-server: the judge's read lane through Orrery's own read tool (experimental, off by default).** When a session admits Orrery's read tool for Codex, a plain-language read rule can allow one read through it, once, of a file Orrery verified and bound by identity; a hard-linked, linked or swapped file goes to a person. Codex's own shell reads are not judged. (#1186)
- **Codex app-server: the judge can advise on an MCP server's form and on a delegated task (experimental, off by default).** With `review.plainRules.experimental.kinds.elicitations` on, the judge's view of an MCP server's form is shown on the form, the server's text labelled as its claim; you still answer it. With `incomingPrompts` on, a delegated run's task is shown to the judge when the step starts, and its advice is recorded beside the turn. Neither ever answers anything. (#1187)

#### agents

- `driver: claude-agent-sdk` for a Claude agent (#1118, in progress): Orrery checks the person's own installed `claude` and their own `claude auth login` before a session and takes no Claude or Anthropic credential from the daemon's environment. The session itself runs through the SDK (#1120).
- a `driver: claude-agent-sdk` agent now runs its session through the Claude Agent SDK (#1120, in progress): one Claude Code process per session with no settings files, MCP servers or session files, turns that end on Claude's result, interrupt on cancel, and the run's usual text, thinking, tool and plan updates. Windows is refused, and the SDK's bundled CLI packages are never installed. The session offers Claude Code's own model list as its `model` option, and an `effort` option for models that take one, so a run's model choice reaches Claude.
- a `driver: claude-agent-sdk` session can resume an earlier session's transcript by its id (#1121), with the context-recovery guarantees of `session/load` on the ACP route: a required recovery that fails or times out is refused and opens nothing fresh, an optional one falls back to a fresh session and says so, and only a session id in UUID form is passed on to Claude Code.
- on a `driver: claude-agent-sdk` session, the note a person writes when declining a tool call reaches Claude with the decline (at most 2,000 characters, marked as theirs) (#1122).
- a `driver: claude-agent-sdk` session now decides every tool call with the agent's permission rules, people and answerer (#1122): a denied call never runs, an asked one goes to the person even where Claude would have run it unasked, and an allow covers that one call only, never remembered by Claude. Asks outside a live turn or after a cancel are denied, and a decline tells the model why. Glob and Grep stay denied.
- on a `driver: claude-agent-sdk` session Orrery's native tool hook runs in process (#1123): every call is decided as the ACP route's hook decides it, including asking a person about a call that runs outside the workspace; with `diagnostics.toolCalls: keep` it records the same tool-call telemetry lines (#1000). `nativeToolHook: on` is refused on this route as on ACP.
- a `driver: claude-agent-sdk` session attests the Claude Code Orrery starts (#1124): with `nativeToolHook: experimental` the `claude` file must be an image pinned for the SDK (0.3.337 with Claude Code 2.1.337, Linux x64) before Orrery runs anything, and what runs is Orrery's own read-only copy of the bytes it checked; the image its running child executes is checked again before the session is given work. Otherwise a mismatch is only logged. Nothing the CLI reports about itself is run.
- a `driver: claude-agent-sdk` session serves the agent's `mcpServers` to Claude (#1125). Orrery runs each server through the same MCP relay and checks as the ACP route and gives Claude only an in-process server by name; a tool call reaches the server only as the call the permission rules decided, in the live turn. Skills on this route are refused rather than dropped.
- a `driver: claude-agent-sdk` session takes secret references in the agent's `env` (#1126), planned, checked, read and redacted as on the ACP route, with every variable a secret is read from withheld from Claude. No inherited `CLAUDE_*` variable but `CLAUDE_CONFIG_DIR` reaches Claude, `additionalDirectories` are passed on, and a checkout's Claude settings, hooks and permission rules do not load.
- a `driver: claude-agent-sdk` agent's `claudeCode.settingSources` loads the Claude settings files it lists (none when left out), and `claudeCode.sandbox: on` runs Bash in Claude Code's command sandbox, as on the ACP route (#1126, #1134). A loaded file's allow rules, hooks and bypass mode cannot run a call Orrery's policy denies or asks about, but its hooks are programs Claude Code runs itself, so list only settings you trust.
- a `driver: claude-agent-sdk` session reports usage and limits from what Claude Code sends (#1127): each turn's context, token totals and estimated cost reach the run, a subscription limit that is close shows as a warning with its reset time, and a turn a limit stopped ends the step with a clear message and when the limit resets (an API key's HTTP 429 is told apart). Orrery keeps the SDK's own entrypoint, calls no usage endpoint and reads no credentials.
- an agent with `driver: claude-agent-sdk` runs on an SSH host (#1130). The SDK and Orrery's permission bridge stay on Orrery's machine; only `claude` runs on the host, started over its SSH configuration as the person's own login there, with that machine's Claude Code and sign-in and none of the daemon's environment. Environment values go to the remote shell over the connection's stdin, never a command line, and the host owns the launch: its processes carry a per-launch marker, launch and every stop share one lock and explicit states (a stop is confirmed only on evidence, otherwise reported unconfirmed and retried by the host), the host stops them by itself when Orrery's input ends or its heartbeat stops arriving, and every session end also stops them over a new connection, with a cleanup that cannot be confirmed reported as `remote-cleanup-unconfirmed` rather than closure. The host must be Linux with bash and flock. A `claude` that is not signed in there is refused with `claude auth login` guidance that names the host. Every call it makes is a person's to allow (no rule allows one, since Orrery cannot check a directory on that machine); secret references and `nativeToolHook: experimental` are refused there.
- the Claude Agent SDK route (`driver: claude-agent-sdk`) ships as an experimental feature, off by default (#1132). Turn it on with `experimental: { claude-agent-sdk: true }` in `orrery.config.yaml`; until then such an agent is refused before anything runs. The integration is not officially approved by Anthropic and is used at your own risk: the app's Config review shows that warning and asks you to accept it before saving a change that turns it on, first run shows it when you pick the SDK route, and the daemon logs it. ACP stays Claude's default route.
- Claude and Codex can ask you questions mid-turn. Orrery now offers ACP form
  elicitation, so Claude's `AskUserQuestion`, Codex's questions and MCP server forms reach you
  as a question card in Attention (or one prompt per field at the terminal), and your answer,
  or your decline, goes back to the agent. Before, Claude could not ask at all and Codex got
  blank answers. Only a person answers: an unattended run asks nobody, and forms that ask for
  a secret, have no fields or point at a URL are declined. See `docs/agent-questions.md`.
- `claudeCode: { settingSources, sandbox }` on a Claude ACP agent. `settingSources` chooses which of Claude Code's user, project and local settings files it reads (`[user]` leaves the checkout's `.claude/settings*.json` out, so a repository cannot add rules or servers Orrery did not choose); managed policy settings are not affected and still take precedence. `sandbox: on` (with `settingSources: []`, since loaded files would merge their own exceptions in) runs Bash in Claude Code's OS sandbox, failing the session if it cannot start and still asking about every command; sandboxed commands cannot write Orrery's store or read-only files, or read its private paths, but can read the store's ordinary state.
- on the Claude Agent SDK driver, a form an MCP server asks during one of Claude's tool calls is put to a person, tied to that call, and the server gets only their answer; a run with nobody to ask answers cancel (#1135).
- on the Claude Agent SDK driver, Claude's `AskUserQuestion` is put to a person as the same question card as over ACP, and their answer fills in the tool's input for that call (#1135). Only a person answers it; unattended or unanswered, the question is denied.
- on the Claude Agent SDK driver, Claude Code never switches a flagged turn to another model unasked. A new per-agent setting, `claudeCode.modelFallbackOffer` (off by default), decides whether its offer to retry on the fallback model is put to a person; left out, the first offer asks once whether to turn retry offers on, and the answer is remembered. Only a person's pick retries, only from the session's model to another model it offers, and a retry nobody picked stops the session (#1135).
- on the Claude Agent SDK driver, `claudeCode.sandbox` can set Claude Code's command sandbox per agent: extra write paths (never Orrery's protected paths) and a host allowlist. Sandboxed commands reach no other host, and nobody is asked to allow one; this holds for `sandbox: on` on that driver too (the ACP route is unchanged). Orrery refuses the session when the sandbox cannot start (#1136).
- a `driver: claude-agent-sdk` session can be forked at a turn (#1140, held): the fork shares the source's history up to that point and diverges after it, always in its own workspace. Sessions and turn results report the point a fork would branch at.
- on the Claude Agent SDK driver, a new per-agent setting, `claudeCode.read: orrery`, has Orrery perform every file read Claude makes: Claude Code's `Read` is replaced by Orrery's in-process `read_file` tool, each read is decided by the agent's permission rules, bound to the file that was decided and recorded on the step, as an ACP agent's reads are. Orrery's own machine only (#1142).
- on the Claude Agent SDK driver, Claude gets two of Orrery's own tools in process: `report_deliverable`, which shows on the step that one of its deliverables is written (every deliverable is still checked when the turn ends), and `update_plan`, which sets the plan shown on the step as `TodoWrite` does. Not offered to an agent that keeps prewarmed spares. An agent's own MCP server may no longer be named `orrery` on that driver (#1142).
- on the Claude Agent SDK driver, an agent can keep spare Claude Code processes started (`claudeCode.prewarm`, 0 to 4, off by default; about 250 MB each), so its sessions start without waiting for Claude Code. A spare only serves a session with the same setup, refuses every tool call until a session takes it, is attested before it is handed over when `nativeToolHook: experimental` is set, and falls back to a cold start whenever Claude Code refuses the hand-over (#1143).
- a running Claude Agent SDK session offers live controls (switch model, `default` or `plan` permission mode, stop a background task, reconnect or turn off one of Orrery's MCP servers) and diagnostics (models, commands, context usage, MCP server status, background tasks) to the daemon; the app's controls follow (#1144).
- the plain-language rule judge's experimental kinds reach `driver: claude-agent-sdk` agents as advice on the ask card (#1146, #1147, #1149, held): with `networkHosts` on, a `WebFetch` the rules ask about only by default is judged by its host (the judge sees the host and protocol only); with `mcpCalls` on, a call to a tool on one of the agent's own MCP servers is judged, only when Claude reports that server as Orrery's own in-process one; `edits` and `commands` add their advice too. The person still answers every one of these calls. All off by default.
- on the Claude Agent SDK driver with `claudeCode.read: orrery`, the plain-language judge can allow one of Orrery's reads once, as it does for an ACP agent's reads: only the very file Orrery bound, checked again after the verdict and before the read, with a replaced file going to the person (#1148).
- on the Claude Agent SDK driver with Claude Code's sandbox on, the judge's `networkHosts` kind can allow a sandboxed command to reach a host off the agent's allowlist, for that Claude Code process only. Orrery checks each such grant against the permission rules as they are now; once one no longer holds it stops Claude Code and every command it started, and the session continues in a new Claude Code on the same transcript, model and effort. (#1150).
- on the Claude Agent SDK driver with Claude Code's sandbox on, a host off the agent's allowlist that no judged rule allows is now put to a person, on a card that says what a yes grants: "Allow for this Claude session". Claude Code keeps an allowed host for its whole session, so a person's grant lasts for that Claude Code process, and once a typed `deny` names the host Orrery restarts Claude Code on the same transcript without it, as it does for the judge's grants. A typed `deny` refuses the host before anyone is asked; with nobody to answer, or in a session with role subagents (whose stricter rules a process-wide grant would bypass), the host is refused as before (#1150).
- the plain-language rule judge's advice kinds (#1151, #1152, held): `outsidePaths`, `plans`, `elicitations` and `incomingPrompts`. On `driver: claude-agent-sdk` agents the judge's view is shown on the ask for a path outside the workspace, beside a plan you are asked to approve, and on an MCP server's form, and recorded for a delegated run's prompts. Advice only, never an answer; all off by default. The app shows the judge's note on a form too.
- `driver: codex-app-server` on an agent (#1154), experimental: Codex through its
  own app-server on the user's own `codex login`, with no sign-in of Orrery's. Every session that
  asks for it is refused for now, at the session factory, the ACP launch and delegation; config
  rejects it on an `orrery-daemon` agent and together with `nativeToolHook` or `codexExecGate`.
  Not a guard, and no support tier.
- the Codex app-server driver has an SSH form, exercised by its tests only: Orrery's session factory still refuses an agent with this driver on an SSH host, with the experimental flag on or off, until the route is qualified (#1165). In that form the host checks its Codex against Orrery's pins and binds the started process to it, and Orrery confirms nothing of the launch is left running there when the session ends (#1166).
- the experimental Codex app-server driver (`driver: codex-app-server`, still refused
  for sessions) now has its own setup page (`docs/agents/codex-app-server.md`). The page covers the
  pinned native build, your own `codex login`, and what the driver does not fix: calls Codex runs
  in its sandbox, the IPC caveat, the hook's fail-open runner, and unconfirmed cancels. The app's
  first-run review shows such an agent as experimental with those caveats. It also says whether
  the executable's bytes match a Codex build Orrery pinned for the machine. Nothing is executed for
  that check (#1167).
- the Codex app-server route (`driver: codex-app-server`) ships as an experimental feature, off by default (#1168). Turn it on with `experimental: { codex-app-server: true }` in `orrery.config.yaml`; until then such an agent is refused before anything runs. codex-acp stays Codex's default route.
- on the experimental Codex app-server driver, Codex's questions (`request_user_input`)
  and forms the agent's MCP servers ask for reach a person as a question card, as on the ACP
  route (#1170).
- the experimental Codex app-server driver (the gate route is still refused at admission) can run with
  Orrery's exec gate as each thread's only executor (`driver: codex-app-server` with
  `codexExecGate: experimental`). Orrery tells Codex of the gate with `environment/add` and a
  per-session bearer token the gate checks on every connection (the address itself carries no
  secret), waits until Codex reports it ready, and starts or resumes every thread with the gate
  as its only environment. A thread Codex reports on any other environment, the gate's
  environment disconnecting, MCP servers on this route, and an SSH host all end or refuse the
  session; nothing falls back to Codex's own executor (#1171).
- the experimental Codex app-server driver gives Codex Orrery's step tools, the step's
  plan and deliverable reports, as Codex dynamic tools. A file read Orrery performs itself is built
  but off: it runs outside Codex's sandbox, so only a session that admits it explicitly, with the
  run's record, offers it (#1173).
- with the experimental Codex app-server driver, a person's note beside a declined
  ask now reaches the model: Orrery steers the running turn with it (`turn/steer`), or sends it
  ahead of the next prompt when the turn cannot be steered (#1174).
- with the experimental Codex app-server driver, a session can hand a person's
  guidance to the turn that is running (`turn/steer`), or ahead of the next prompt when no turn
  can take it (#1174).
- with the experimental Codex app-server driver, a session can open as a fork of
  another thread (`thread/fork`) and take its own thread back to an earlier turn
  (`thread/revert`, conversation only: files are not restored) (#1175).
- with the experimental Codex app-server driver, a running session reports its model,
  reasoning effort, Orrery's MCP servers and Codex's hooks, and takes a model or effort switch from
  the next turn. No control changes the approval policy, the reviewer or the sandbox (#1181).
- with the experimental Codex app-server driver and `diagnostics.toolCalls: keep`, Orrery
  also keeps what Codex reports beside its tool calls: every hook run, with a failed pre-tool or
  permission hook marked as a possible fail-open, and each applied file's diff, redacted and bounded
  (#1182).
- with the experimental Codex app-server driver, Codex subagents show under the step
  and their asks go through the same policy, with the subagent named on the ask. A subagent's
  turn is interrupted when its step is cancelled or ends. If one of its commands runs on after
  that, Orrery takes no further prompt on the session (#1183).
- on the Claude Agent SDK driver, project memory now switches Claude Code's own auto memory as it does over ACP (off unless the agent sets `ownMemory: on`), in the same settings layer, and the session records it (#1585).

#### agents, app

- on the `driver: claude-agent-sdk` route, a call Claude Code denied itself, a change to its settings and a compaction of the conversation now show in the run's timeline as rows of their own (#1145, held), whether or not the agent keeps diagnostics. They hold fixed text only (a built-in tool's name or a category, the settings source), never a reason, path or summary, and travel as agent notices, so no protocol change is needed.
- the usage windows of the login an agent runs on show on its Agents card
  (protocol 2.73, optional `usageLimits` on `AgentView`), and a workflow with
  `usageLimits.holdBelowPercentLeft` holds an agent step while a window has less left, until the
  person says to start it. Only the experimental Codex app-server driver reports limits, for a
  ChatGPT login (#1179).

#### agents, engine

- on the Claude Agent SDK driver, an agent (`claudeCode.maxTurns`, `claudeCode.maxBudgetUsd`) or a single step (`limits`) can set turn and budget caps that Claude Code enforces itself. The budget ends the turn once Claude Code's estimate of its spend has passed it, so the call that crosses it is still spent; it is an estimate, not an invoice limit. A cap hit ends the step with `AGENT_CAP_REACHED`, the cap, and the turns and estimated spend so far; a capped step gets a session of its own, and caps on any other agent are refused rather than ignored (#1138).
- a `driver: claude-agent-sdk` agent that keeps tool calls (`diagnostics.toolCalls: keep`) now also keeps its audit trail beside them (#1145, held): each tool call's result paired with its pre-tool record, Claude Code's own denials, config and watched-file changes, subagents, prompts and compactions, from observe-only in-process hooks. Tool outputs, prompts and compaction summaries are kept as fingerprints of the redacted text; `diagnostics.toolOutputs: keep` keeps a tool's output as redacted text too.

#### agents, engine, daemon, cli, app

- on the Claude Agent SDK driver, `claudeCode.fileCheckpoints: on` (off by default) has Claude Code keep a copy of each file before its edit tools change it, and Orrery records a digest of each such file before and after every edit. An operator can then restore an interrupted step's files to what they held when the step started (`orrery recovery restore-files <run> <step> --exclusive`, `runs.restoreFiles`, or **Restore Claude's edits** in the app). Claude Code writes the files in place, so a restore runs only when the operator states nothing else is editing them. Nothing is written unless every file Claude Code would put back still holds what Claude's last edit left, checked again after the restore is recorded as started and just before Claude Code is asked; each file is read again afterwards, and Claude Code is never asked twice. An edit made while the restore runs may be overwritten without detection. Reviewing a step no longer touches files. Files changed by shell commands or MCP tools are not restored; the restore lists those calls (#1139).

#### app

- the Machines surface shows the focused daemon's CPU, memory, swap, disk and temp headroom, its shared advisory warnings and how old the reading is, refreshed every ten seconds while the surface is open; where the daemon does not offer the read to the app's credential it says so instead (#492).
- first-run setup asks which Claude agent the new configuration gets: Claude through ACP (`claude-agent-acp`, selected first), Claude through the Claude Agent SDK (experimental, offered only when `claude` is found on PATH and not on Windows), or none yet. Finding `claude` runs nothing; its sign-in is checked when a session opens, and setup offers no sign-in. The saved-configuration review also names `claude-agent-acp` as the Claude ACP route (#1131).
- the Config form offers an agent's `driver` as a choice, with a note on the experimental `claude-agent-sdk` driver: it runs your own signed-in `claude` with your own Claude subscription or API key, one subscription per person, and Orrery never signs you in. Setup's saved-configuration review recognises a `driver: claude-agent-sdk` agent and checks its `claude` on PATH without running it (#1131). The agent support, hook coverage, integrations and plain-language rules pages describe the route.
- a permission card shows the text an agent sends with its ask, verbatim, such as the plan Claude asks to start on (`ExitPlanMode`), in a box that scrolls on its own; text longer than the card shows can only be declined. On the Claude Agent SDK driver the plan now travels with the ask, a plan too long to show is sent back to Claude without asking anybody, and a decline's note tells Claude what to change (#1135).
- a running step on a Claude Agent SDK session shows a Live session section: context usage, MCP server status, background tasks, models and commands, with controls to switch the model, set `default` or `plan` mode, stop a background task and reconnect or turn off an MCP server (#1144).
- a running Codex step's Live session section has a Guidance box that sends a person's
  words into the running turn, or ahead of the step's next prompt (#1174).
- a running step on a Codex app-server session (experimental driver) shows a Live session section: model and reasoning effort, Orrery's MCP servers and Codex's hooks, with controls to switch the model or effort from the next turn (#1181). The section is the one #1144 adds for Claude Agent SDK sessions.
- A remote daemon profile can be bound to a machine on your tailnet (#1226): it dials
  that machine's current Tailscale address on every connect and refuses to connect to a
  different machine that took its name. Its host key can be pinned from the keys the machine
  advertises when it runs Tailscale SSH (#1227). A Tailscale SSH login that waits for approval
  in your browser (check mode) now shows the approval link and waits for it, instead of timing
  out (#1228). Only for a machine on your tailnet, and only a page on Tailscale's coordination
  server, or on the control plane named in `ORRERY_TAILNET_LOGIN_ORIGIN`.
- Config › Remote daemons adds a remote from your tailnet (#1229): pick the machine, and
  **Add to configuration** puts its `remotes:` entry into the draft, filled from the machine and
  from a saved profile for it, optionally adding it to an existing pool (#1237), to review, save
  and apply like any other change; no YAML to copy. **Use the keys your tailnet advertises**
  enrolls it as `orrery remote enroll --tailnet` does: the app reads the advertised host keys
  when you enroll, refuses a machine that is not on your tailnet, shared in from another one or
  without Tailscale SSH, and the daemon refuses a server that presents any other key.
- The Machines surface says whether each watched machine from your tailnet is online
  there, from this computer's Tailscale client while the surface is open, and shows "Offline on
  your tailnet" with when it was last seen, beside why the connection failed (#1230).
- Add a machine and Add profile list the machines on your tailnet (#1233, #1226).
  Picking one binds the profile to it, hides the jump host, and allows setup only on an online
  Linux machine. Setup carries the signed bundle to the machine (#1234). A Tailscale SSH login
  that waits for approval is shown in the dialog with the page's host, and **Open approval
  page** opens it (#1228). The confirmation says when the host keys come from your tailnet
  (#1227).
- Machines has an "Add a machine" button that opens the connection dialog straight into
  adding a machine. Once a machine is set up and signed in, the dialog lists what is left, in
  order, with a way to do each: install and sign in its agents, connect to it to give its own
  configuration the pushed repository and installed agents, and **Add to this workspace**, which
  opens Configuration's Remote daemons with "Add from your tailnet" on that machine (#1233).
- While the app is connected to a managed server's profile, Config lists the agents
  installed there. **Add to configuration** puts the entry that runs one into the draft, to review,
  save and apply like any other change (#1235).
- While the app is connected to a managed server's profile, Config lists the repositories
  pushed there. **Use as workspace** puts the workspace settings that work in a pushed checkout
  into the draft, to review, save and apply like any other change (#1235).
- While the app is connected to a managed server's profile, Config lists this computer's
  workflows. **Copy to configuration** copies the workflow and the prompt templates it needs that
  the server lacks into `copied/` under the server root, never over a different file, and adds
  them to the draft, to review, save and apply like any other change. A workflow id the server
  already has is refused before anything is copied (#1235).
- In the connection dialog, **Agents** on a set-up machine's profile lists the agents
  Orrery can put there (Codex, GitHub Copilot CLI) and the state of each one (#1236): whether it is
  installed and signed in, or why an install is not usable. **Install** carries the pinned
  packages from this computer and shows the server config that runs the agent. **Sign in** runs
  the agent's own sign-in there and shows its code. **Open sign-in page** opens the page in your
  browser.
- On the Machines surface, a connected server Orrery set up lists the agents Orrery can put
  there (#1236): each with its name, kind and command as Agents shows them, the version installed,
  and whether it is signed in, not signed in, not installed or not usable. It is read with the
  same status as **Agents** in the connection dialog, once while the surface is open and again on
  **Check again**. A status that could not be read says unknown and why, and a reading is dropped
  when the connection or the machine's profile changes.
- An agent's arguments and environment are edited in the settings form, so Codex, Gemini
  CLI, OpenCode, Copilot CLI and Cline can be finished without Edit YAML. Arguments are
  write-only: the form says how many are set and lets you add one, replace them all or clear
  them, and shows the values only after **Show arguments** for that agent. Environment variables
  are bound to a declared secret; a literal value is written in Edit YAML. Review summaries still
  withhold every value.
- Config offers **Restart daemon now** when an applied change, such as a new or changed agent, needs the daemon to restart. For the app's own workspace it stops the daemon through the same guards as an update, starts it again from the saved setup and reconnects, so the change is loaded without quitting Orrery; running runs and open asks are named first and the restart waits for a confirmation. Connected to a daemon Orrery did not start, Config says what to run instead, and a read-only store shows nothing.
- An agent card says what the agent is: its display name (with the id under it), its kind (Claude Code, Codex, Gemini CLI and the other documented agents, read from the command), its default model and its command. "Handshake" and "Round trip" are now "Last connected" and "Time to connect". When the command is not found, **Check its command in Config** opens Config on that agent's entry (`orrery://config/agents/<id>`), and `orrery://agent/<id>` scrolls to the agent's card and selects it. A daemon before this release sends none of the new details, and its cards show the id as before.
- Connect an agent looks for a preset's command where the daemon runs, so a remote daemon
  answers for its own machine; an edited command, or an older daemon, is looked for on this
  computer, and the line says which. The
  setup review's agent check is one line per agent, saying what was found and the next step,
  without the lines that were the same for every agent.
- **Connect an agent** on the Agents surface (also its empty state's action, a palette command, and a button beside "Add agents entry" in Config's form) adds Claude Code, Codex, Gemini CLI, GitHub Copilot CLI, Cline, OpenCode, pi or another command in four steps: choose it, see whether its command is found on this computer with its install and sign-in commands to copy, pick roles and an optional default model, then save and test. The entry is written through Config's own validate, save and apply (the permission-policy confirmation included), the daemon restarts when the change needs it, and Test connection ends on ready or on the error with what to do next. Nothing is installed or signed in for you, and cancelling writes nothing. Each choice is the documented profile in `docs/agents/connect.md`, held to it by a test.
- "Connect an agent" signs GitHub Copilot CLI in from the app. In the Install and sign
  in step, **Sign in to GitHub Copilot CLI** runs Copilot's own device-code sign-in on this
  computer, shows the code to enter and an **Open sign-in page** button, and says when Copilot is
  signed in. Only the pinned build Orrery verified runs: the app asks first, in its own dialog
  naming the exact executable, then runs a private copy that still hashes to that build, signing in only to an existing
  Copilot profile that is private to the person and named in that dialog. Not
  offered on Windows. **Cancel sign-in**, leaving the step, closing the panel or the timeout stops
  the sign-in's whole process group. Copilot keeps its credential; the app stores and sends none.
  Codex and the other agents keep the sign-in command to copy.
- "Connect an agent" signs Codex in from the app too, on Linux x64. Give the new
  optional **Codex executable** (the Codex 0.171.0 binary) and **Codex home** (a new empty folder
  private to you, since Codex signs out what a home holds before it signs in) and **Sign in to Codex** runs `codex login --device-auth`, shows the code and
  **Open sign-in page** (only on `auth.openai.com`). Only the Codex image Orrery attests before every
  session runs, from a private copy, after the same native confirmation and profile checks as
  Copilot CLI. Both fields are written to the agent's `env` (`CODEX_PATH`, `CODEX_HOME`), so the
  adapter runs the Codex that signed in, with its account. Left empty, Codex keeps `codex login`
  to run yourself.
- create a workflow without leaving the app: New workflow (list header, empty list, palette) and Duplicate open a sheet with a name, a derived id and blank or a copy to start from, offer to add the folder to the configuration when no path covers it, and open the editor on the draft; never-published drafts are listed as "Draft, not published", publish as v1, and the viewer offers Launch this workflow.
- The workflow editor offers lists for an agent step. **Agent** lists the configured roles and agent ids, and **Template** lists the prompt template catalog. Typed values still work. Setting a template removes the step's inline prompt in the same edit, so the step no longer fails with "must not set both 'template' and 'prompt'", and one undo brings the prompt back. A new agent step now names the configuration's first role instead of `builder`, which a fresh configuration does not have.
- The workflow editor builds what Launch work asks for. With nothing selected, the
  inspector edits each launch input's name, type, required, default and help, the policy for
  other launch vars, and the workflow's variables; constraints it has no control for are kept,
  and a problem with an input shows on its field before publish. Registered custom node types
  appear in the palette and a node's type menu.
- Rename and Delete on each editable workflow in the Workflows list. Each shows its review first (what refers to the workflow or what a rename rewrites, what could not be checked, unpublished drafts, and launches waiting on this computer for this workspace) and is offered only while nothing holds it back. The review is held by the desktop with the daemon target it was read on: the change is refused after a switch to another daemon or workspace, and a launch of the workflow cannot be submitted from this desktop while the change is being made. Past runs keep the definition they started on.
- New prompt template on the Prompts tab, in the empty catalog and in the command palette: a name, an id and a blank skeleton or a copy to start from. The sheet says where the file goes and adds the templates path to the configuration when none covers it; the new template opens as a draft that the reviewed Save creates.
- "Save as prompt template…" on an agent step in the workflow editor turns its inline prompt into a new prompt template, saves and applies it, and switches the step to it in one undoable change.
- A dry run now shows, under **Simulated prompts** in the editor's dry run panel, the prompt each agent step would have been sent: the step's rendered prompt with the instructions and deliverables list Orrery adds to it, composed exactly as a live run composes them. The text goes only to whoever ran the dry run and is never stored; the run keeps a hash. Over the protocol (2.32), the `workflowDrafts.dryRun` answer carries it as `simulatedPrompts`, at most 64 KiB per prompt and 512 KiB in all, as encoded on the wire.
- The prompt template editor has an **Insert variable** menu. It puts what a template can read at the cursor: the artifacts the template requires, the work item, request, workspace and run context, and the partials it can include. You no longer need to look these up in the docs.
- Selecting an agent step in the workflow editor shows **Prompt this step sends**: the exact prompt from a dry run of the draft, including the instructions and deliverables the engine adds. No agent is called.
- **Edit prompt template** on an agent step opens its prompt template from that step, and **Insert variable** then also offers the step's own inputs, variables and outputs, and the artifacts other steps produce.
- saved HTTPS connections in the connection dialog (#1646), with the experimental
  `tailnet-hosts` flag: a name and a daemon's `https://` URL, such as a Linux host's tailnet
  ingress, and the credential issued for this computer, imported from a file and kept in the
  system keychain. The credential is only ever sent to that exact URL, and changing the URL
  forgets it.

#### app, cli

- Add a machine and `orrery remote add` set up a Windows machine as a managed Orrery
  server over its OpenSSH Server. They ask the machine which system it runs, inspect it read
  only, and after you confirm run the Windows setup in its own Windows PowerShell. That setup
  downloads and verifies the signed Windows bundle and runs the daemon as a scheduled task that
  starts at boot. Where the account may not register that, the task starts at the account's
  logon instead, both say so, and a later setup as an administrator moves it to boot. Windows
  machines on your tailnet can now be picked as hosts (#1238).

#### app, cli, deploy

- A Windows machine on your tailnet can now have its OpenSSH Server turned
  on for Orrery. Add a machine shows a line for an administrator PowerShell there, and so does
  `orrery remote windows-ssh`. The line downloads `orrery-windows-ssh.ps1` for your version and runs
  it only if it matches the copy your Orrery install ships. When the OpenSSH Server is already on,
  it changes nothing. Otherwise it lists each change and asks before making any:
  - install the Windows feature;
  - allow SSH over the Tailscale adapter, and block it on every other network adapter and from
    every address outside Tailscale's, with a scheduled task that adds adapters appearing later to the
    block and tries to stop `sshd` when it cannot;
  - start `sshd`, only once that block is in place.

  This is best-effort repair for a machine you trust, not a Tailscale-only boundary: at startup or
  when an adapter appears, `sshd` can be running before the task updates the block, and it says so
  before it asks. It refuses when the block would not hold, such as a firewall profile that is off or a policy
  that turns local firewall rules off. Windows Update keeps the
  OpenSSH Server updated; Orrery does not bundle it (#1238).

#### app, core, engine

- A pool member can be drained and then removed from its pool without
  YAML (#1237). With `tailnet-hosts` on, Config › Remote daemons lists the draft's pools with
  **Drain**, **Stop draining** and, once a member is draining, **Remove from pool**; each changes
  the draft for review, and removal keeps the remote's own entry. A run bound to an older
  configuration generation now sends no new step to a member the current configuration took out
  of its pool (or whose pool it removed), as if that member were draining.

#### app, daemon

- the run tree shows a step that forked an earlier step's Claude session right after that step, marked as its fork and from which end (#1140, held). `runs.get` reports it as the step's `forkedFrom` (protocol 2.66).

#### ci

- Claude's `AskUserQuestion` runs through the pinned Claude ACP adapter in the Claude hook acceptance job (#1133): the question reaches Orrery as a live input with its form, and an answer handed to Orrery's live answer path is delivered to the model.

#### cli

- `orrery store retries compact <days> [limit] [next]` turns finished run admissions
  and Request submissions whose run ended more than `<days>` days ago into small tombstones,
  and stops counting them against the retry quotas. The idempotency key stays taken: sending
  it again answers the new error `RETRY_EXPIRED` (protocol 2.77) with the original admission,
  run and Request ids, and nothing new is admitted. Nothing runs it automatically, there is
  no default age, and an older Orrery refuses a compacted journal. Not available on Windows yet.
- `orrery store retries` reports what the admission retry journal holds and what it
  costs on disk: claims by phase, kind and receipt, current and superseded record snapshots, key
  mappings and how full the quotas are. It only measures and changes nothing. Retention itself is
  planned in `docs/admission-retry-retention.md`; no cleanup exists yet.
- `orrery store retries reclaim [limit]` removes admission retry record snapshots
  that nothing reads again: the earlier phases of each claim, which a newer record has replaced.
  About a third of the retry journal's files. It changes no answer the journal gives,
  never releases an idempotency key, and is safe while the daemon runs. Nothing runs it
  automatically. Not available on Windows yet.
- `orrery remote enroll <id> --tailnet` enrolls a delegation remote with the host
  keys your tailnet advertises for its host (#1229), instead of fingerprints read off the
  worker's console with `--host-key`. The worker must run Tailscale SSH; a machine shared in
  from another tailnet still needs `--host-key`.
- `orrery auth issue … --permission P` (repeatable) issues exactly those permissions in place
  of the preset's, with the preset's scope; the zero-touch setup uses it for a credential that
  may only read and write the configuration (#1233).
- `orrery remote add <machine> --tailnet` carries on after the install with `--pool ID`
  (or `--join`), `--repo DIR` and `--agent ID`: it adds the machine to this workspace's
  `remotes[]` and pool without YAML, enrolls it with the host keys just confirmed, pushes the
  repository and installs and signs in the agents. Each finished step is journaled, bound to the
  node, account, directory and host keys confirmed, so a re-run resumes and never reuses a step
  on a different machine (#1233).
- the zero-touch setup sets the server's own `workspace:` and `agents:` from this
  computer and applies them on its daemon, with the plans the Config surface uses, through a
  credential the server issues for that one change and that is revoked right after (#1233).
- `orrery remote copy-workflows <host> --tailnet --workflow <id>` copies workflows from
  this workspace to a managed server, with the prompt templates they use that the server lacks and
  any workflow they run that it does not have yet, lists them in the server's own configuration
  and applies it there. `orrery remote add --tailnet --workflow <id>` does the same as part of
  the setup. It follows the same rules as the app's **Copy to configuration**, and lists nothing
  unless every file arrived intact (#1235).
- `orrery remote push-repo <host>` puts this repository on a server that `remote add`
  set up (#1235). The current branch, or each `--ref`, is copied as a git bundle over the pinned
  host key, and the host fetches it into a bare repository under the server root. A checkout
  beside it has that repository as `origin`. The host needs no git credentials. A branch is
  only moved forward, never overwritten. The command prints the `workspace:` settings for the
  server's config.
- `orrery remote agent install|login|status <host>` puts a pinned agent (Codex or
  GitHub Copilot CLI) on a server that `remote add` set up, and signs it in there (#1236). This
  computer downloads the agent's pinned npm packages, checks their integrity and copies them
  over the pinned host key. The host unpacks them without npm or any install script. Sign-in is
  the agent's own device-code flow, approved in this computer's browser, and the credential
  stays on the host.
- `orrery serve --tailnet-ingress <socket> [--tailnet-app-capability <name>]` opens the
  tailnet ingress listener only when the running tailscaled is a vetted release (1.104.4 or a later 1.104.x),
  prints the root `tailscale serve` command for it, and warns when the tailnet has no HTTPS
  certificate domain (#1645).

#### cli/app

- `orrery remote add <machine> --tailnet` sets up a machine from your tailnet
  by its name (#1233): the profile is bound to the machine, a Tailscale SSH login that needs
  approval prints the link, and when the machine runs Tailscale SSH the server is checked
  against the host keys your tailnet advertises instead of a first-seen key (#1227). A machine
  without Tailscale SSH gets the one command to enable it. `--push-bundle` copies the signed
  bundle from your computer (#1234). The desktop app's server check uses the advertised keys
  the same way.
- Claude Code can be installed on a managed server from this computer, like Codex and
  GitHub Copilot CLI (#1236): `orrery remote agent install <host> --agent claude`, or
  **Install** under **Agents** in the app. Orrery never signs Claude Code in. You run its own sign-in
  on the server with your own account, and `status` and the app show the one command to run
  there.

#### config

- `pools:` names groups of `remotes`, and a `type: orrery-daemon` agent can target one
  with `pool:` instead of `profile:` (#1237). Each step goes to a member with a free slot under
  that daemon's own session cap, the least used first, and waits with a message naming the
  pool when every member is full. A retried step goes back to the member it was sent to, never
  to another one. The config checks that every member is a remote listed once, that an agent
  names a pool that exists, and that a pool agent opens a session per step.
- experimental features can be turned on by their owner with `experimental: { <name>: true }` in `orrery.config.yaml` (#1239); an incubating or unknown name is refused. A feature whose risk must be accepted knowingly carries a warning: the app's Config review shows it and saves only once you accept it.

#### core, engine, daemon

- A pool member can be drained before it leaves: `pools[].draining`
  lists members (each one of the pool's `remotes`) that take no new step (#1237). A step already
  bound to a draining member, running there or retried by its delegation receipt, still goes
  to it, so it can finish. A step waiting for a slot when its member starts draining goes to
  another member. A member that starts draining after it was picked is checked again once its
  session opens (the step then goes to another member) and right before the run is sent there,
  after a protected task's hello (the step is refused, with nothing sent). When every member is draining, a pool step is
  refused at once, naming the pool. The engine's session-slot view counts the slots held on
  each remote, so a draining member can be seen to be idle.

#### daemon

- a run says who started and who cancelled it: `runs.get` and `runs.list` carry
  `startedBy` and `cancelledBy` (protocol 2.14), read from the run's log. The public log now
  names only the principal of every actor, never the credential it used, and a run whose log
  and ownership record disagree about who started it is visible to no restricted principal
  (#365).
- A credential can be scoped to specific plans. `orrery auth issue --plan-scope <id or key>`
  (repeatable) lets a bounded client, such as a bot that only sees its own runs, read and decide
  on those plans without being granted the whole workspace. Any other plan answers as one that
  does not exist, `plan.changed` reaches it only for its plans, and item, claim and journal views
  leave out the ids of runs outside its run scope. See `docs/daemon-security.md`.
- `orrery serve` answers `operator.hostResources` with an advisory snapshot of its own machine (CPU, memory, swap, disk and temp headroom), sampled only when asked and only for a credential that holds `host.telemetry.read`, which no preset grants yet (#490).
- the operator surface answers an agent's question (#1133): a live question's `inputs` row shows its form, and `operator.answer` with a live decision delivers the JSON answer into the turn, checked against the form. A question or answer over the operator surface's size limits is pointed to the app instead.
- `runs.liveSession` and `runs.controlSession` (protocol 2.67) read and steer a running step's Claude Agent SDK session; each control is recorded in the run's log as `agent.session.controlled` with who asked (#1144).
- `runs.liveSession` and `runs.controlSession` (protocol 2.70 on the held Codex branch) read and steer a running step's Codex app-server session; each control is recorded in the run's log as `agent.session.controlled` with who asked (#1181, the methods of #1144).
- An agent's `env` is described like a catalog MCP server's: variable names are
  shown and every value stays opaque. `args` stays withheld.
- A wrong field on a built-in step is reported on that field (`nodes.build.produces`)
  instead of on the step's type, and a misspelt type says it is not a node type.
- an opt-in tailnet ingress listener on a private Unix socket for `tailscale serve`
  (Linux, token authentication only): https required, Funnel refused, an optional Tailscale
  app-capability gate, and the bearer credential still the only identity (#1644).

#### daemon/app

- Enrolling a remote from Config › Remote daemons is held to the remote you
  reviewed (#1229): the form reads it with `remotes.binding`, and `remotes.enroll` refuses,
  without contacting the host or touching its credential, when its entry, credential or pinned
  keys changed since.

#### daemon/cli/app

- A `remotes:` entry can be bound to a machine on your tailnet with
  `tailnet: { node: <stable node ID> }` (#1229): delegation and enrollment dial that node's current
  Tailscale address at each connect, so a rename or new address keeps working, and a node that
  left, is offline or whose name now belongs to another machine is refused instead of dialled by
  name. The binding is part of the enrolled route (enroll again after binding), is never combined
  with `jump:`, and `orrery remote enroll --tailnet` reads the advertised keys of the bound node.
  The zero-touch setup's `--join` and the app's **Add from your tailnet** write it, and bind an
  entry they wrote earlier without it.

#### deploy

- `tools/deploy/server-bundle.py --platform win-x64` assembles the headless server
  bundle for Windows x64 hosts as a deterministic zip with its own `node.exe`, and a Windows
  check runs the unpacked bundle's version, demo, `validate` and daemon hello on every change to
  how it is built (#1238).
- The Windows server setup fetches the release's own Windows server bundle when no
  bundle is carried to it: only once the release records all three files, each download checked
  against that record before the signature check that always follows (#1238).
- `tools/deploy/orrery-server-setup.ps1` sets up a Windows x64 machine as a managed Orrery
  server in one step, as the Linux setup does: as the signed-in account, under
  `%LOCALAPPDATA%\orrery-server`, it verifies the signed Windows server bundle with the pinned
  cosign before unpacking it, runs it, receipts it, and runs the daemon from a per-user
  scheduled task that starts at boot with no stored password. Every step is idempotent, an
  installation it did not make is refused, and a failed or interrupted run is put back (#1238).

#### deploy/app

- A machine with no internet access can be set up as a managed server (#1234).
  Your computer fetches the signed server bundle, the pinned cosign and Sigstore's trusted root,
  checks their digests, and copies them over the profile's pinned SSH connection; the server
  still checks the bundle's signature itself before installing it. Only with the explicit
  `orrery-release.py stage --bundle --offline <dir>` does it use the carried cosign (only if it
  matches the pinned digest) and `trusted_root.json` (only if this release pins its digest).
  An offline stage never falls back to downloading a missing cosign. In the desktop app, the
  setup confirmation for a machine on your tailnet can switch carrying off, so the machine
  downloads and verifies the bundle itself.

#### docs

- The multi-machine guide describes WSL 2 with Tailscale SSH as an alternative for a
  Windows host: the distribution joins the tailnet as a Linux machine and is set up by the Linux
  path. Orrery does not build for or test it, and the guide lists what it costs (#1238).

#### engine

- agent steps can ask for a typed result: `output.schema` (a JSON Schema) makes the
  agent's final answer JSON of that shape, which Orrery checks and records as a JSON artifact the
  next step reads. Only the experimental Claude Agent SDK driver can ask for one; on other agents
  the step is refused (#1137).
- agent steps can ask for a typed result: `output.schema` (a JSON Schema) makes the
  agent's final answer JSON of that shape, which Orrery checks and records as a JSON artifact the
  next step reads. Only the experimental Codex app-server driver can ask for one; on other agents
  the step is refused (#1172).
- A pool step that cannot be opened on its member, because the member cannot be
  reached, refuses the credential or protocol, or does not have the agent's workflow, goes to
  the pool's next member with room instead (#1237). Nothing has been sent to the member it
  leaves. When no member can take it, the step fails and names each member and why. A retried
  step stays on the member it was sent to.

#### engine, agents

- an agent step can give a `driver: claude-agent-sdk` agent Orrery roles as subagents (`subagents:`, #1141, held). Each role has its own prompt, tools and model. Its tool calls are held to the rules of the agent that fills the role as well as the step's agent's rules, with the stricter applying, and asks and log entries name the role. A background role subagent can be stopped while the turn goes on. Incubating behind `ORRERY_INCUBATING=role-subagents`.

#### engine, core

- an agent step can fork an earlier step's session with `fork: { from, at: start | end }` (#1140, held): the fork keeps that step's history up to its start or end and works in a git worktree of its own. Only `driver: claude-agent-sdk` agents and the `git-worktree` workspace take it. The run log records which session and point each fork branched. Incubating behind `ORRERY_INCUBATING=session-fork`; a fork whose copied history includes another step's secret inputs, other MCP servers or skills, or a protected prompt is held. A fork of a session that was itself forked or resumed is held too.

#### protocol

- Remote daemon hosts can be found on your own Tailscale tailnet (#1225). Orrery reads
  the Tailscale client you are already signed in to, by its fixed install path, and never changes
  it or your tailnet. A profile picked from the tailnet is bound to the machine's stable node ID,
  so a renamed or reused name cannot redirect it, and a machine that runs Tailscale SSH can have
  its host key pinned from the keys your tailnet advertises instead of a fingerprint you check by
  hand. Those keys are vouched for by your tailnet's coordination server; Tailnet Lock does not
  sign them.
- 2.34 adds optional `name`, `kind`, `command` and `defaultModel` to `AgentView`, and `agentKindOf` / `agentKindLabel`. No argument or environment value is on the view.
- 2.36. `agents.detect` (under `agents.read`) reports whether a preset's
  default command or a configured agent's command resolves on the daemon's own machine, and an
  architecture mismatch, by looking only: it runs no agent, reads no credential and returns no
  path. The caller names preset or agent ids, never a path, and an unknown id refuses the call.
- 2.38. The draft operation `setWorkflow` also takes the workflow's `vars`, `inputs`
  and `inputSchema` (each the whole new value, merged so comments beside unchanged parts survive;
  `null` removes it), and a workflow draft lists `customNodeTypes`: the `custom:*` node types the
  active configuration has an executor for.
- `operator.discover` gains `allOperations` (up to 256), every method the caller may call. `operations` keeps its limit of 100 and leaves out methods added after 2.36, so a client from before 2.37 still parses a full grant's discovery. Clients read `discoveredOperations()`, which prefers the new field.

#### protocol 2.21

- `remotes.tailnetBinding` (`config.read`, `tailnet-hosts` only) answers
  `remotes.binding`'s review plus the node a remote is bound to, so the app's **Use the keys your
  tailnet advertises** reads keys for that node only (#1229). A daemon refuses a bound remote
  through `remotes.binding` and through `remotes.enroll` without a reviewed binding (reason
  `tailnet-bound`), so an older app cannot enroll a remote whose binding it cannot see.

#### protocol, daemon

- `workflowDrafts.create` and `workflowDrafts.listNew` (protocol 2.30): a draft of a workflow that does not exist yet, blank or copied from a registered one, which publish creates as `v1` with an exclusive create that never overwrites a file.
- `templates.delete` (protocol 2.37): delete a prompt template file. The daemon refuses while any workflow step or template still uses it, naming those uses, and also refuses while a configured workflow or template cannot be parsed to check; `validateOnly` returns that review (`usedBy`, `unchecked`) without deleting.
- `workflowDrafts.deleteWorkflow` (protocol 2.39): delete a published workflow's file and its layout, then activate a configuration without it. The daemon refuses while the program settings or a step in another workflow run it, naming those uses, while a configured workflow cannot be parsed to check or a step chooses its workflow at run time, and while anyone has an unpublished draft of it; `validateOnly` returns that review. History for past runs stays readable from the definitions the store recorded.
- `workflowDrafts.renameWorkflow` (protocol 2.40): change a published workflow's id and rewrite every reference to it in the same reviewed change, the program settings and each step in another workflow that runs it, then activate one configuration generation. `validateOnly` returns the references and a review token; the rename is refused when anything it covers changed since review, while a reference cannot be checked or rewritten, or while anyone has an unpublished draft of it, and every file is put back if activation refuses it.
- `templates.create` (protocol 2.33): the source of a new prompt template, a skeleton or a copy of a catalog template under a new id and name, which `templates.save` creates with an exclusive create that never overwrites a file. The catalog says where a new template goes and which `templates` pattern to add when none covers it.

#### protocol, daemon, app

- The Machines surface shows the focused daemon's remote pools
  (#1237). Each pool has a line with its members, how many are draining and the sessions this
  daemon holds on them; each remote has a line with the pools it is in, where it is draining,
  and those sessions against the cap this daemon has learned from it, or that the cap is not
  known until it answers. The panel says the counts are seen from this daemon and that a remote
  at none may still be busy. Read from `agents.list` while the surface is open, again on
  **Check again**, and dropped if the connection moved before the answer came. Protocol 2.19
  adds the optional `pools` and `sessionSlots.inUse.remotes` to `agents.list`, sent only with
  the flag on and only to a caller that also holds `config.read`.
- start a new workflow from a standard one (protocol 2.31): the New workflow sheet offers `ai-sdlc`, `program` and `plan-resume`, shipped with the app and sent with their prompt templates, names the agent roles each asks for, and keeps any template already in the workspace instead of replacing it; publish writes the new templates with the workflow and removes them again if activation refuses them.
- Rename a prompt template from Prompts (`templates.rename`, protocol 2.41). The review names every use it rewrites: the steps and decision-agent sources that select it, the templates that include it and includes in workflow text, each rewritten workflow published at its next version. The rename is refused while a configured source cannot be parsed, the new id is taken, or a use cannot be rewritten exactly; it activates one configuration generation and puts every file back if activation refuses it. Unpublished workflow drafts that name the template are listed, not rewritten.

#### release

- From the 0.9 line, Release (Windows server bundle) builds the Windows x64 server
  bundle for every release, signs it keylessly with its own identity, verifies and runs it on a
  clean Windows machine with a pinned cosign, and attaches it with its own record and receipt.
  It is optional on a release while Windows hosts incubate: a final publishes without it, or
  with all of it and its receipt, never with part of it (#1238).

#### tailnet hosts

- growing your pool of daemon hosts over your own Tailscale tailnet (#1225) is
  now an experimental feature, off by default. The app's machine list, setup, agents and
  workspace steps turn on with **Tailnet hosts (experimental)** in Config's App preferences
  (after a restart); a daemon's pools, tailnet-bound remotes and the command line's `--tailnet`,
  `push-repo` and `agent` commands turn on with `experimental: { tailnet-hosts: true }` in
  `orrery.config.yaml` (read when the daemon starts), or `ORRERY_EXPERIMENTAL=tailnet-hosts`.

#### tools

- the #706 enforcement acceptance suite runs every case it can on the Claude Agent SDK route (`claude-sdk-hook`, #1128): Orrery's hook callback, its answer to Claude's ask and the MCP relay's check, in process. The route has its own support-matrix row, holds no tier and leaves the ACP route's claim untouched. The same cases also run through a real Claude Code on that route, with a model stand-in and no account (`claude-sdk-connected`), and an installed receipt for the route binds the Agent SDK, the Claude Code image and the bundled session factory the run drove, and the settings it ran under. A Claude Agent SDK session now tells the model an ask nobody answered was unanswered, not that Orrery could not decide it.
- the Claude Agent SDK route's installed receipt carries tier B lifecycle evidence (#1129): a cancelled ask has no effect, a fresh session decides afresh (an MCP call included), and a call Orrery cannot decide in time is blocked. The cases a live agent cannot show run as diagnostics on the same bundled bridge. No tier changes.

#### workflows

- an agent step with `review` runs the agent's own code review of the uncommitted
  changes, a base branch or a commit, read-only, and records the findings as a `review` artifact.
  Only the experimental Codex app-server driver runs one (#1176).
- an agent step with `command` runs one command in the agent's sandbox without a
  model turn, decided by Orrery's permission rules first, and records its exit code and output.
  Only the experimental Codex app-server driver runs one (#1180).

### Changed

#### agents

- The plain-language rule judge's eval reports keep the HTTP status code of a call the
  provider refused (`httpStatus`, such as 401 or 429), and nothing else of the response, so a
  failing real-key run says whether the key, the balance or the model was the problem. The judge
  guide now says what the judge does on the Claude Agent SDK and Codex app-server routes now that
  both are on main behind their experimental features.
- on an SSH host, a file an agent reads or writes through Orrery's own file executor is now resolved on that host over SFTP (#1032): a link inside the workspace that leads outside the session roots is refused, the policy decides the file the path really reaches as well as the path as written, and only an ordinary file is read or written (never a directory, link, FIFO or device; new files are created exclusively). These checks are best effort, not proof of containment: the operations are still recorded as `unbound`, since SFTP cannot identify a file, and a create whose reply was lost is reported as an unknown effect. A host with no SFTP subsystem behaves as before.
- on an SSH host with `python3`, Orrery's own file executor now binds each read and write to the exact file that was authorized, as it does locally (#1032): a small helper is sent over the ssh connection when the session starts (nothing is installed on the host), it resolves and checks the file on the host, and creates new files and their directories through descriptors of the checked directory. Reads, writes to existing files and new files in an existing folder are recorded as `bound`; a new file that needs new folders made first is recorded as `unbound` (best effort). A host without `python3` keeps the SFTP path checks, which are best effort and recorded as `unbound`.
- on Linux, a new file an agent writes through Orrery's own file executor that needs directories made first is now created anchored to the checked directory (#1034): each directory is made and opened through the open directory above it, never by a name looked up again, so nothing is made outside that directory. It is still recorded as `compatibility` (best effort), since the new directories are checked only for type and device; a new file in a directory that exists stays `bound`. macOS and Windows are unchanged (best effort).
- with the experimental Codex app-server driver, every ask Codex sends (a command,
  network access, a file change, an MCP tool call, a write to a running terminal, a grant for
  the turn) is mapped into the same neutral call Orrery's policy decides for the ACP and Claude
  Agent SDK routes, so one policy decides all three. What Codex says beyond the call (the
  command's directory and parsed actions, its reason) is kept with it, unverified, and never
  decides. An MCP tool call Codex asks about is now decided as an unverified claim, as Gemini
  CLI's are (#1021): a deny or ask for `server: tool` applies, but no allow or remembered grant
  does, so a person is asked each time (#1155).
- the experimental Codex app-server driver (still refused for sessions) now checks
  Codex's whole package before every start, not only its executable: the bundled sandbox
  (`bwrap`), the code-mode host and `rg` must each be a plain file with the SHA-256 Orrery pinned
  for that Codex version. Codex prefers a `bwrap` on its `PATH` to its own and checks only its
  own, so Orrery also refuses to start it when a `bwrap` on that `PATH` could be replaced by your
  own user, rather than being root's alone, and refuses an agent whose `PATH` comes from a secret
  (#1286).
- the experimental Codex app-server driver now checks before every start whether the
  start is sealed: Codex's executable and its pinned package files, and every directory and link
  on the way to them, owned by root and writable by no one else, so no process of your own user
  can change what Orrery checked before Codex starts. It logs whether the start is sealed, and a
  session opened with `launchSeal: "require"` refuses an install that is not (#1286).

#### all

- ORCA is now **Orrery**. <!-- rename-keep: the old product name -->
  The app, the desktop packages, the command line and the documentation use the new name: the
  desktop CLI on `PATH` is `orrery` on Windows and Ubuntu, the Linux package is
  `orrery-desktop`, and the macOS bundle id is `com.schadewitz.orrery`. Installs of 0.8.1 and
  later accept Orrery releases from the update feed (#1311).

#### app

- Connect an agent says which part of Claude is missing. When the preset's `claude-agent-acp`
  adapter is not found on this computer, the sheet also looks for Claude Code's own `claude`
  and says whether Claude Code is installed and only its adapter is missing, or neither is. The
  shipped example configs and the multi-machine and integration guides now name
  `claude-agent-acp`, the adapter the Claude Code preset installs, instead of the retired
  `claude-code-acp`.
- on macOS and Windows, the desktop app now ships a small native addon that creates a new file an agent writes through Orrery's own file executor through handles from the checked directory, directories and all (#1034): every directory and the file are made through handles from the checked anchor, never by a name looked up again. On Windows each directory is made by a create that returns that very directory, held so it cannot be renamed away meanwhile. A new file in a directory that exists is recorded as `bound`; one whose directories must be made first is recorded as `compatibility` (best effort), as on Linux. Without the addon (a Windows server bundle) new files stay `compatibility`.
- The settings form on Config is short. A first-run workspace shows about fifteen
  controls with labels in words (agent id, name, command, roles and default model; where work
  happens, the folder or repository and the base branch), and everything else is under
  **Advanced** in named groups that open one at a time. Keys meant for the file only, such as
  `nativeToolHook`, `humanInput` and `storeDir`, are not drawn; when the file sets one, the form
  names it and keeps it through a save. Durations are shown in seconds. Raw is now **Edit
  YAML**, under Advanced. Hosts and Remote daemons are not drawn while only this computer is
  listed and no remote daemon is set.
- Changing a setting takes one review and one button. After **Validate and review**,
  **Save and apply** (also Ctrl/Cmd+S) saves exactly what was reviewed and makes it active, and
  says so in one sentence. A permission-policy change still needs its confirmation first. If the
  change is saved but does not become active, the message says so and what to do next, and
  **Apply saved configuration** appears only then. Saved revision and active generation ids
  move under **Details**. On/Off settings are real switches, and deleting a number's text
  clears it back to its default.
- Permissions are edited in one place, Agents › Permissions. An agent's configured rules
  and its fallthrough are editable there beside the rules "allow always" wrote; the edits join
  the settings draft and are saved through Configuration's review. Configuration's Permissions
  section and the settings form link to each agent's permissions instead of listing them, and
  new links `orrery://agent/<id>/permissions` and `orrery://config/settings` open those places.
  Machines are named one way in copy: SSH host, connection profile and remote daemon.
- Each settings concept has one place in the form. A workspace's and an agent's tools
  and skills are one checklist each instead of eight lists, writing the same keys: each entry is
  On, Off or As inherited (with what it inherits), and separately can grant workflows leave to
  turn it on at that scope. Concurrency limits holds the daemon's cap and every
  agent's and host's own, and points to the planning setting. Role overrides lists every role
  an agent fills, with which agent fills it. An agent's inline MCP servers point to the catalog.
- Config is now called **Settings** in the sidebar, its header and the palette, and app
  preferences are headed **App** with one line saying where they are kept. `orrery://config` links
  and the `⌘6` shortcut work as before. **Launch work** moved out of Settings: it is the first
  button on Runs and stays in the palette, and closing it returns to the surface it was opened
  from.
- Desktop first-run now registers the default `workflows/` and `templates/` folders
  beside the sample workflow and creates them empty, so a workflow or prompt template saved
  there is loaded the next time the daemon starts, with no edit to the path lists. Workspaces
  set up by an earlier version keep reopening unchanged.
- A prompt template preview asks for sample values in a form built from what the template and its partials read, one field per artifact or context value, in place of hand-written JSON. When the preview cannot render, it says why, for example an unknown function or an output bound.
- Prompt templates have a home on the Workflows surface. A **Prompts** tab beside **Workflows** lists every prompt template, partial and pack variant, with what uses each, and edits the one selected. It has its own link (`orrery://prompts/<id>`) and a **Prompt templates** palette command. The **Templates** button in Config's header is gone. So is the separate template assignment form, which wrote the workflow file around the draft system: choose a step's template in the workflow editor instead.
- Changing a prompt template takes one review and one confirmation. On the **Prompts** tab, **Validate and review** checks the change, and **Save and apply** saves it and makes future launches use it in the same press. If the change is saved but cannot be applied, the message gives the daemon's reason, and **Apply all saved templates** applies the whole saved template catalog once fixed. This replaces the separate Save, Review for Apply and Apply buttons.
- The app says **prompt template** for the reusable prompt a step sends, and **prompt** for the text written on a step, everywhere: the Prompts editor no longer says "instruction template", "template source" or "Templates and packs", and the step inspector's field is **Prompt template**. The editor and the pack field say in one line what a prompt template, a pack and a partial are. A step's **Inputs** field is now **Step inputs**, and Launch work heads the workflow's own values **Launch inputs**, so the two are no longer both called inputs. `docs/WORKFLOWS.md` explains the same words.

#### auth

- credentials issued from the `client` preset now include `host.telemetry.read`, so the app shows CPU, memory and disk for a machine reached through an SSH profile once that profile's credential is next issued. A read-only profile's `viewer` credential still does not have it (#490).
- credentials issued from the `owner` preset now include `host.telemetry.read`, so the desktop app's connection to its own daemon can read that machine's resources after the daemon restarts. Rotating an existing credential does not add it, and `operator` and `viewer` credentials still need an explicit grant (#491).

#### cli

- the session factory now opens the experimental Codex app-server driver
  (`driver: codex-app-server`) on Orrery's own machine, instead of refusing it. It is still
  experimental and not qualified as a guard (#1165), is never the default, and logs that for
  every session; on an SSH host (#1166) and on any other host it stays refused (#1154).
  Every session of the driver is refused, before anything starts or any secret is read, when a
  `CODEX_EXEC_SERVER_*` variable (such as `CODEX_EXEC_SERVER_URL`) would reach Codex, since Codex
  would take its executor from it.

#### daemon

- a restricted credential's `runs.list`, `inputs.list`, `claims.list` and store-wide `artifacts.list` are filtered inside the read model before any run's log is read, so they cost the runs the caller can see rather than every run in the store. Rows, totals and paging are unchanged.
- The plain-language rule judge's budget has a Windows ledger, still off. On Windows the
  budget and its anchor (`%LOCALAPPDATA%\Orrery\judge-budget-anchors`) would be written only
  through Orrery's native Windows layer: owner-only directories, a check of each before every
  reservation, and a flushed file renamed in place. The judge stays unavailable on Windows until
  that layer is accepted as the budget's durability evidence.
- The settings form now shows the default of non-secret fields, such as the store
  folder, timeouts and the workflow and template folders, from an audited table. Fields that
  may carry credentials still show none.

#### protocol

- 2.35. Each field of `config.get`'s `formSchema` may carry a `presentation` (label,
  tier, group and help), so every client draws the same settings, and `config.get` takes
  `flatSchema: false` to leave out the older flat `schema` description, which is now optional in
  the result. An older client still gets it, and the app falls back to its own copy of the labels
  against an older daemon.

#### store

- A store lock's holder now refreshes a heartbeat on its owner token, and a writer
  that times out waiting (`STORE_LOCK_TIMEOUT`) reports in `details.holder` where the holder ran
  (this host, another container, another machine or another host) and whether its heartbeat was
  still moving. A silent heartbeat is evidence for a person and never clears a lock. On Linux a
  holder in another container that shares this host name, or on another machine with the same
  host name, is no longer judged by a process id that means nothing here: its lock is left in
  place, as one from another host already was.
- Windows now carries a store forward to a new store format, as Linux and macOS do. Until now every Windows carryover was refused and the store stayed on its old format. The design (#910) is checked by the new automated power-cut test on NTFS (#947), which replays the carryover's writes to every flush point and to sampled states between flushes (random cuts and torn writes) and found the store intact or correctly refused in each. Restoring a Windows backup is not supported yet. Switching a store to SQLite or back is still refused on Windows.

  What this means on Windows: stores already using the current file-store format (`operator-journals-v4`, the format 0.8.2 writes for new stores) are not converted. The store's format marker decides this, not the last app version that used it. An older store is converted once, after its pre-conversion copy is written to an owner-only backup slot (`format-backups/store-backup-N.zip`). If a conversion is cut short, the next start finishes it when the store still matches the archive; otherwise the store is refused (`INTERRUPTED`) and the archive is kept. What you cannot do yet is restore that archive, either to recover a refused store or to go back to an older release (#1797). Unzipping it by hand gives back the files but not the owner-only access that protects the execution key and private records, so do not use that as a restore.

  Known limitation until #1797: if an older Orrery release refuses a converted Windows store as newer (`NEWER`) and suggests restoring a named backup, do not extract the Windows backup archive. Keep `format-backups/` as it is and open the store with a build that reads its format, this release or later.

### Fixed

#### agents

- under an agent's default permission policy, a hooked Claude Code session no longer waits on a person for Orrery's own memory tools (`memory_search`, `memory_mark`, `memory_propose`): its own permission ask and Orrery's pre-tool hook now allow them where only the policy's default would decide, as the relay already did (a rule that asks about or denies one still decides it, now at the relay too), and the tools are in the model's tool list from the start instead of behind Claude Code's tool search (#1398, #1401; incubating flag `project-memory`).

#### app

- Launch work can launch a workflow again from a fresh review once its earlier
  guided launch has finished. The earlier launch is released when the daemon confirms its
  run succeeded, failed or was cancelled, instead of refusing every later launch of that
  workflow until it was restored and abandoned by hand. A launch whose run may still be
  running, or whose end cannot be confirmed, is kept and refused as before, and a review
  that was already launched is refused rather than launched twice.
- On Windows, project setup no longer refuses every folder on a secondary data drive because of the drive root's stock "Authenticated Users: Modify" permission, and a refused folder now says which folder failed and why instead of "could not verify the selected directories" (#1217).
- On Linux, Orrery's window no longer freezes while the system keyring's unlock prompt
  is open. The run-intent journal now asks the keyring without blocking, and still refuses
  exactly as before when the prompt is cancelled: nothing is written without the keyring's key.
- An agent card names Codex or Claude Code installed on a managed server instead of
  calling it a custom command. Its command is that server's own Node, so the card now reads Node's
  first argument, and only to recognise an ACP adapter package's entry point.
- On Linux, Orrery's window no longer freezes while the system keyring's unlock prompt
  is open during a remote profile credential import or a connect that signs in. Profile
  credentials now ask the keyring without blocking, and still refuse exactly as before when the
  prompt is cancelled: nothing is written without the keyring's key. Credentials saved by 0.8.x
  stay readable.
- The Linux `.deb` installs its icon in every standard size, so GNOME shows the Orrery icon instead of a generic gear in the app grid, dock and Alt+Tab.
- Runs keeps a usable height for the run tree and the Event timeline at high display scaling or in a short window, and scrolls the surface as a whole instead of collapsing the timeline to no rows.
- In a narrow window at high scaling, Runs no longer draws its empty state under the status bar, the status bar cuts long text with an ellipsis (the full text is in its tooltip), and the run tree keeps its duration column.
- On Windows the title bar keeps its content clear of the minimize, maximize and close buttons at any scaling, and the window has a minimum size (560×380) at which every surface still lays out.
- Config keeps a withheld field's name and its "Value withheld" note on separate lines instead of running them together.
- Launch work on Runs scrolls in its own pane again, so the permission review and **Launch** can be reached in a window shorter than the page.
- an SSH profile has a **Sign in as** choice: Client (the default, as before), Owner, or Read only. Choose Owner for your own server, for example during **Add a machine**, so the Agents and Settings surfaces work; changing the choice replaces the credential on the next connect. The Agents surface says plainly when a sign-in cannot read agents instead of showing `AUTH_FORBIDDEN`.
- **Import credential…** is disabled on the SSH profile the app is connected to, with the same "Connect to another daemon first" reason as Edit and Remove, and an import the profile would refuse is now refused before the file picker opens instead of silently after a file is picked.

#### cli

- `orrery validate` with no file arguments now checks agent selectors and node capabilities against the config's agents, as `serve` does at start, so a pass means the daemon will start with those workflows. With file arguments it still checks each file against its own selectors and says so. The starter server config names the roles the release workflows need.

#### cli, daemon

- A managed server set up on 0.8 keeps its shipped workflows and templates
  after it updates itself to 0.9: `${ORCA_RELEASE}` in a config's `workflows:` and `templates:` <!-- rename-keep: the 0.8 config placeholder -->
  is read as `${ORRERY_RELEASE}`, with a deprecation warning, until 0.10 (#1824).

#### core

- Mermaid exports (`orrery graph`, `orrery validate --mermaid` and the plan graph) write
  node names, edge labels, conditions and decision keys as quoted text, so quotes, `|`, `#`,
  brackets, markup and line breaks in them show as typed instead of breaking the diagram. A
  node id Mermaid reads as syntax, such as `end`, is given a stand-in id, and a title that is
  not plain text is quoted.
- The plan graph's Mermaid export gives every plan item, decision and external
  dependency its own node id. Two ids that differ only in punctuation, such as `wi_a-b` and
  `wi_a.b`, no longer merge into one node, and an id Mermaid reads as syntax gets a stand-in.

#### daemon

- a delegated step no longer fails when the remote daemon's admission catalog is briefly busy with another parent's admission (`STORE_LOCK_TIMEOUT`); the step sends the same admission again, which can only admit the one run.
- cancelling a delegated step right after its remote run was admitted now cancels that run. The remote may refuse the first cancel while it is still starting the run (`RUN_LEASED_ELSEWHERE`); the delegating daemon now sends it again instead of leaving the remote run waiting.
- an HTTP refusal or a host-resource reply built from a thrown non-`Error` value now names only the kind of value and never echoes its text. Step and event errors are unchanged. The `minimatch` security override now requires 11.0.10 (GHSA-3924-r96c-gp9w).

#### delegation

- enrolling a remote now issues its credential for the workflows of agents
  that reach it through a `pool:` as well as those that name it as their `profile:`, so a
  machine that only serves a pool can be enrolled (#1237, #1233).

#### desktop

- on Windows, first-run setup interrupted by a restart is now recognized after the restart, so the app offers to end the previous session. The fence named the boot by Windows' boot environment GUID, which stays the same across a restart; it now names it by Windows' boot counter and machine id, read natively. Found by the new Windows 11 restart check (#1768).

#### engine

- cancelling a run in the moment it parks at a gate no longer leaves it parked; the cancel was answered as done and the run waited at its gate. The run now ends cancelled.

#### integrations, protocol

- The JEV endpoint (construction and restoration) and the
  daemon's WebSocket URL drop trailing `/` characters with a single linear pass instead of a
  regular expression whose time grew with the square of a long run of slashes. Endpoints
  resolve exactly as before.

#### security

- code scanning findings fixed in code: slug and profile-id trimming and the typed sidecar's duplicate-key check no longer use regexes that can backtrack, keychain slot ids are drawn without modulo bias, host configuration edits refuse prototype keys at every step, and the Linux server bundle build no longer uses a dependency cache.

#### store

- on Windows, a store lock left behind by a power cut or crash is now cleared on the next start when it provably belongs to an earlier start of the same machine (Windows' boot counter and machine id, read natively), as on Linux since #1197. Before, it stayed held and every start timed out until the lock was removed by hand. Found by the new Windows power-cut test (#947).
- on Windows, a power cut while the format carryover was writing its backup archive no longer leaves the store refused as "interrupted". A partly written archive (one whose entries fail their checksums) was never complete, so the format was never changed. The next start keeps that archive, takes a fresh backup in the other slot and finishes the carryover. Found by the Windows power-cut test (#947).

## 0.9.0-rc.1 - 2026-12-05

### Store format

No change.

### Added

- **Codex app-server: the judge can advise on a network access, by host (experimental, off by default).** With `review.plainRules.experimental.kinds.networkHosts` on and its own disclosure grant (`--judge-disclosure-kind network-hosts`), a plain-language rule with `network` is shown to the judge for the network access a Codex command ask carries, when the command itself is already allowed by a typed rule. The judge sees only the host and protocol. Its verdict is advice shown to you with the ask: you still decide, and Orrery never accepts the host amendment Codex proposes. (#1184)
- **Codex app-server: the judge's read lane through Orrery's own read tool (experimental, off by default).** When a session admits Orrery's read tool for Codex, a plain-language read rule can allow one read through it, once, of a file Orrery verified and bound by identity; a hard-linked, linked or swapped file goes to a person. Codex's own shell reads are not judged. (#1186)
- **Codex app-server: the judge can advise on an MCP server's form and on a delegated task (experimental, off by default).** With `review.plainRules.experimental.kinds.elicitations` on, the judge's view of an MCP server's form is shown on the form, the server's text labelled as its claim; you still answer it. With `incomingPrompts` on, a delegated run's task is shown to the judge when the step starts, and its advice is recorded beside the turn. Neither ever answers anything. (#1187)

#### agents

- `driver: claude-agent-sdk` for a Claude agent (#1118, in progress): Orrery checks the person's own installed `claude` and their own `claude auth login` before a session and takes no Claude or Anthropic credential from the daemon's environment. The session itself runs through the SDK (#1120).
- a `driver: claude-agent-sdk` agent now runs its session through the Claude Agent SDK (#1120, in progress): one Claude Code process per session with no settings files, MCP servers or session files, turns that end on Claude's result, interrupt on cancel, and the run's usual text, thinking, tool and plan updates. Windows is refused, and the SDK's bundled CLI packages are never installed. The session offers Claude Code's own model list as its `model` option, and an `effort` option for models that take one, so a run's model choice reaches Claude.
- a `driver: claude-agent-sdk` session can resume an earlier session's transcript by its id (#1121), with the context-recovery guarantees of `session/load` on the ACP route: a required recovery that fails or times out is refused and opens nothing fresh, an optional one falls back to a fresh session and says so, and only a session id in UUID form is passed on to Claude Code.
- on a `driver: claude-agent-sdk` session, the note a person writes when declining a tool call reaches Claude with the decline (at most 2,000 characters, marked as theirs) (#1122).
- a `driver: claude-agent-sdk` session now decides every tool call with the agent's permission rules, people and answerer (#1122): a denied call never runs, an asked one goes to the person even where Claude would have run it unasked, and an allow covers that one call only, never remembered by Claude. Asks outside a live turn or after a cancel are denied, and a decline tells the model why. Glob and Grep stay denied.
- on a `driver: claude-agent-sdk` session Orrery's native tool hook runs in process (#1123): every call is decided as the ACP route's hook decides it, including asking a person about a call that runs outside the workspace; with `diagnostics.toolCalls: keep` it records the same tool-call telemetry lines (#1000). `nativeToolHook: on` is refused on this route as on ACP.
- a `driver: claude-agent-sdk` session attests the Claude Code Orrery starts (#1124): with `nativeToolHook: experimental` the `claude` file must be an image pinned for the SDK (0.3.332 with Claude Code 2.1.332, Linux x64) before Orrery runs anything, and what runs is Orrery's own read-only copy of the bytes it checked; the image its running child executes is checked again before the session is given work. Otherwise a mismatch is only logged. Nothing the CLI reports about itself is run.
- a `driver: claude-agent-sdk` session serves the agent's `mcpServers` to Claude (#1125). Orrery runs each server through the same MCP relay and checks as the ACP route and gives Claude only an in-process server by name; a tool call reaches the server only as the call the permission rules decided, in the live turn. Skills on this route are refused rather than dropped.
- a `driver: claude-agent-sdk` session takes secret references in the agent's `env` (#1126), planned, checked, read and redacted as on the ACP route, with every variable a secret is read from withheld from Claude. No inherited `CLAUDE_*` variable but `CLAUDE_CONFIG_DIR` reaches Claude, `additionalDirectories` are passed on, and a checkout's Claude settings, hooks and permission rules do not load.
- a `driver: claude-agent-sdk` agent's `claudeCode.settingSources` loads the Claude settings files it lists (none when left out), and `claudeCode.sandbox: on` runs Bash in Claude Code's command sandbox, as on the ACP route (#1126, #1134). A loaded file's allow rules, hooks and bypass mode cannot run a call Orrery's policy denies or asks about, but its hooks are programs Claude Code runs itself, so list only settings you trust.
- a `driver: claude-agent-sdk` session reports usage and limits from what Claude Code sends (#1127): each turn's context, token totals and estimated cost reach the run, a subscription limit that is close shows as a warning with its reset time, and a turn a limit stopped ends the step with a clear message and when the limit resets (an API key's HTTP 429 is told apart). Orrery keeps the SDK's own entrypoint, calls no usage endpoint and reads no credentials.
- an agent with `driver: claude-agent-sdk` runs on an SSH host (#1130). The SDK and Orrery's permission bridge stay on Orrery's machine; only `claude` runs on the host, started over its SSH configuration as the person's own login there, with that machine's Claude Code and sign-in and none of the daemon's environment. Environment values go to the remote shell over the connection's stdin, never a command line, and the host owns the launch: its processes carry a per-launch marker, launch and every stop share one lock and explicit states (a stop is confirmed only on evidence, otherwise reported unconfirmed and retried by the host), the host stops them by itself when Orrery's input ends or its heartbeat stops arriving, and every session end also stops them over a new connection, with a cleanup that cannot be confirmed reported as `remote-cleanup-unconfirmed` rather than closure. The host must be Linux with bash and flock. A `claude` that is not signed in there is refused with `claude auth login` guidance that names the host. Every call it makes is a person's to allow (no rule allows one, since Orrery cannot check a directory on that machine); secret references and `nativeToolHook: experimental` are refused there.
- the Claude Agent SDK route (`driver: claude-agent-sdk`) ships as an experimental feature, off by default (#1132). Turn it on with `experimental: { claude-agent-sdk: true }` in `orrery.config.yaml`; until then such an agent is refused before anything runs. The integration is not officially approved by Anthropic and is used at your own risk: the app's Config review shows that warning and asks you to accept it before saving a change that turns it on, first run shows it when you pick the SDK route, and the daemon logs it. ACP stays Claude's default route.
- Claude and Codex can ask you questions mid-turn. Orrery now offers ACP form
  elicitation, so Claude's `AskUserQuestion`, Codex's questions and MCP server forms reach you
  as a question card in Attention (or one prompt per field at the terminal), and your answer,
  or your decline, goes back to the agent. Before, Claude could not ask at all and Codex got
  blank answers. Only a person answers: an unattended run asks nobody, and forms that ask for
  a secret, have no fields or point at a URL are declined. See `docs/agent-questions.md`.
- `claudeCode: { settingSources, sandbox }` on a Claude ACP agent. `settingSources` chooses which of Claude Code's user, project and local settings files it reads (`[user]` leaves the checkout's `.claude/settings*.json` out, so a repository cannot add rules or servers Orrery did not choose); managed policy settings are not affected and still take precedence. `sandbox: on` (with `settingSources: []`, since loaded files would merge their own exceptions in) runs Bash in Claude Code's OS sandbox, failing the session if it cannot start and still asking about every command; sandboxed commands cannot write Orrery's store or read-only files, or read its private paths, but can read the store's ordinary state.
- on the Claude Agent SDK driver, a form an MCP server asks during one of Claude's tool calls is put to a person, tied to that call, and the server gets only their answer; a run with nobody to ask answers cancel (#1135).
- on the Claude Agent SDK driver, Claude's `AskUserQuestion` is put to a person as the same question card as over ACP, and their answer fills in the tool's input for that call (#1135). Only a person answers it; unattended or unanswered, the question is denied.
- on the Claude Agent SDK driver, Claude Code never switches a flagged turn to another model unasked. A new per-agent setting, `claudeCode.modelFallbackOffer` (off by default), decides whether its offer to retry on the fallback model is put to a person; left out, the first offer asks once whether to turn retry offers on, and the answer is remembered. Only a person's pick retries, only from the session's model to another model it offers, and a retry nobody picked stops the session (#1135).
- on the Claude Agent SDK driver, `claudeCode.sandbox` can set Claude Code's command sandbox per agent: extra write paths (never Orrery's protected paths) and a host allowlist. Sandboxed commands reach no other host, and nobody is asked to allow one; this holds for `sandbox: on` on that driver too (the ACP route is unchanged). Orrery refuses the session when the sandbox cannot start (#1136).
- a `driver: claude-agent-sdk` session can be forked at a turn (#1140, held): the fork shares the source's history up to that point and diverges after it, always in its own workspace. Sessions and turn results report the point a fork would branch at.
- on the Claude Agent SDK driver, a new per-agent setting, `claudeCode.read: orrery`, has Orrery perform every file read Claude makes: Claude Code's `Read` is replaced by Orrery's in-process `read_file` tool, each read is decided by the agent's permission rules, bound to the file that was decided and recorded on the step, as an ACP agent's reads are. Orrery's own machine only (#1142).
- on the Claude Agent SDK driver, Claude gets two of Orrery's own tools in process: `report_deliverable`, which shows on the step that one of its deliverables is written (every deliverable is still checked when the turn ends), and `update_plan`, which sets the plan shown on the step as `TodoWrite` does. Not offered to an agent that keeps prewarmed spares. An agent's own MCP server may no longer be named `orrery` on that driver (#1142).
- on the Claude Agent SDK driver, an agent can keep spare Claude Code processes started (`claudeCode.prewarm`, 0 to 4, off by default; about 250 MB each), so its sessions start without waiting for Claude Code. A spare only serves a session with the same setup, refuses every tool call until a session takes it, is attested before it is handed over when `nativeToolHook: experimental` is set, and falls back to a cold start whenever Claude Code refuses the hand-over (#1143).
- a running Claude Agent SDK session offers live controls (switch model, `default` or `plan` permission mode, stop a background task, reconnect or turn off one of Orrery's MCP servers) and diagnostics (models, commands, context usage, MCP server status, background tasks) to the daemon; the app's controls follow (#1144).
- the plain-language rule judge's experimental kinds reach `driver: claude-agent-sdk` agents as advice on the ask card (#1146, #1147, #1149, held): with `networkHosts` on, a `WebFetch` the rules ask about only by default is judged by its host (the judge sees the host and protocol only); with `mcpCalls` on, a call to a tool on one of the agent's own MCP servers is judged, only when Claude reports that server as Orrery's own in-process one; `edits` and `commands` add their advice too. The person still answers every one of these calls. All off by default.
- on the Claude Agent SDK driver with `claudeCode.read: orrery`, the plain-language judge can allow one of Orrery's reads once, as it does for an ACP agent's reads: only the very file Orrery bound, checked again after the verdict and before the read, with a replaced file going to the person (#1148).
- on the Claude Agent SDK driver with Claude Code's sandbox on, the judge's `networkHosts` kind can allow a sandboxed command to reach a host off the agent's allowlist, for that Claude Code process only. Orrery checks each such grant against the permission rules as they are now; once one no longer holds it stops Claude Code and every command it started, and the session continues in a new Claude Code on the same transcript, model and effort. (#1150).
- on the Claude Agent SDK driver with Claude Code's sandbox on, a host off the agent's allowlist that no judged rule allows is now put to a person, on a card that says what a yes grants: "Allow for this Claude session". Claude Code keeps an allowed host for its whole session, so a person's grant lasts for that Claude Code process, and once a typed `deny` names the host Orrery restarts Claude Code on the same transcript without it, as it does for the judge's grants. A typed `deny` refuses the host before anyone is asked; with nobody to answer, or in a session with role subagents (whose stricter rules a process-wide grant would bypass), the host is refused as before (#1150).
- the plain-language rule judge's advice kinds (#1151, #1152, held): `outsidePaths`, `plans`, `elicitations` and `incomingPrompts`. On `driver: claude-agent-sdk` agents the judge's view is shown on the ask for a path outside the workspace, beside a plan you are asked to approve, and on an MCP server's form, and recorded for a delegated run's prompts. Advice only, never an answer; all off by default. The app shows the judge's note on a form too.
- `driver: codex-app-server` on an agent (#1154), experimental: Codex through its
  own app-server on the user's own `codex login`, with no sign-in of Orrery's. Every session that
  asks for it is refused for now, at the session factory, the ACP launch and delegation; config
  rejects it on an `orrery-daemon` agent and together with `nativeToolHook` or `codexExecGate`.
  Not a guard, and no support tier.
- the Codex app-server driver has an SSH form, exercised by its tests only: Orrery's session factory still refuses an agent with this driver on an SSH host, with the experimental flag on or off, until the route is qualified (#1165). In that form the host checks its Codex against Orrery's pins and binds the started process to it, and Orrery confirms nothing of the launch is left running there when the session ends (#1166).
- the experimental Codex app-server driver (`driver: codex-app-server`, still refused
  for sessions) now has its own setup page (`docs/agents/codex-app-server.md`). The page covers the
  pinned native build, your own `codex login`, and what the driver does not fix: calls Codex runs
  in its sandbox, the IPC caveat, the hook's fail-open runner, and unconfirmed cancels. The app's
  first-run review shows such an agent as experimental with those caveats. It also says whether
  the executable's bytes match a Codex build Orrery pinned for the machine. Nothing is executed for
  that check (#1167).
- the Codex app-server route (`driver: codex-app-server`) ships as an experimental feature, off by default (#1168). Turn it on with `experimental: { codex-app-server: true }` in `orrery.config.yaml`; until then such an agent is refused before anything runs. codex-acp stays Codex's default route.
- on the experimental Codex app-server driver, Codex's questions (`request_user_input`)
  and forms the agent's MCP servers ask for reach a person as a question card, as on the ACP
  route (#1170).
- the experimental Codex app-server driver (the gate route is still refused at admission) can run with
  Orrery's exec gate as each thread's only executor (`driver: codex-app-server` with
  `codexExecGate: experimental`). Orrery tells Codex of the gate with `environment/add` and a
  per-session bearer token the gate checks on every connection (the address itself carries no
  secret), waits until Codex reports it ready, and starts or resumes every thread with the gate
  as its only environment. A thread Codex reports on any other environment, the gate's
  environment disconnecting, MCP servers on this route, and an SSH host all end or refuse the
  session; nothing falls back to Codex's own executor (#1171).
- the experimental Codex app-server driver gives Codex Orrery's step tools, the step's
  plan and deliverable reports, as Codex dynamic tools. A file read Orrery performs itself is built
  but off: it runs outside Codex's sandbox, so only a session that admits it explicitly, with the
  run's record, offers it (#1173).
- with the experimental Codex app-server driver, a person's note beside a declined
  ask now reaches the model: Orrery steers the running turn with it (`turn/steer`), or sends it
  ahead of the next prompt when the turn cannot be steered (#1174).
- with the experimental Codex app-server driver, a session can hand a person's
  guidance to the turn that is running (`turn/steer`), or ahead of the next prompt when no turn
  can take it (#1174).
- with the experimental Codex app-server driver, a session can open as a fork of
  another thread (`thread/fork`) and take its own thread back to an earlier turn
  (`thread/revert`, conversation only: files are not restored) (#1175).
- with the experimental Codex app-server driver, a running session reports its model,
  reasoning effort, Orrery's MCP servers and Codex's hooks, and takes a model or effort switch from
  the next turn. No control changes the approval policy, the reviewer or the sandbox (#1181).
- with the experimental Codex app-server driver and `diagnostics.toolCalls: keep`, Orrery
  also keeps what Codex reports beside its tool calls: every hook run, with a failed pre-tool or
  permission hook marked as a possible fail-open, and each applied file's diff, redacted and bounded
  (#1182).
- with the experimental Codex app-server driver, Codex subagents show under the step
  and their asks go through the same policy, with the subagent named on the ask. A subagent's
  turn is interrupted when its step is cancelled or ends. If one of its commands runs on after
  that, Orrery takes no further prompt on the session (#1183).
- on the Claude Agent SDK driver, project memory now switches Claude Code's own auto memory as it does over ACP (off unless the agent sets `ownMemory: on`), in the same settings layer, and the session records it (#1585).

#### agents, app

- on the `driver: claude-agent-sdk` route, a call Claude Code denied itself, a change to its settings and a compaction of the conversation now show in the run's timeline as rows of their own (#1145, held), whether or not the agent keeps diagnostics. They hold fixed text only (a built-in tool's name or a category, the settings source), never a reason, path or summary, and travel as agent notices, so no protocol change is needed.
- the usage windows of the login an agent runs on show on its Agents card
  (protocol 2.73, optional `usageLimits` on `AgentView`), and a workflow with
  `usageLimits.holdBelowPercentLeft` holds an agent step while a window has less left, until the
  person says to start it. Only the experimental Codex app-server driver reports limits, for a
  ChatGPT login (#1179).

#### agents, engine

- on the Claude Agent SDK driver, an agent (`claudeCode.maxTurns`, `claudeCode.maxBudgetUsd`) or a single step (`limits`) can set turn and budget caps that Claude Code enforces itself. The budget ends the turn once Claude Code's estimate of its spend has passed it, so the call that crosses it is still spent; it is an estimate, not an invoice limit. A cap hit ends the step with `AGENT_CAP_REACHED`, the cap, and the turns and estimated spend so far; a capped step gets a session of its own, and caps on any other agent are refused rather than ignored (#1138).
- a `driver: claude-agent-sdk` agent that keeps tool calls (`diagnostics.toolCalls: keep`) now also keeps its audit trail beside them (#1145, held): each tool call's result paired with its pre-tool record, Claude Code's own denials, config and watched-file changes, subagents, prompts and compactions, from observe-only in-process hooks. Tool outputs, prompts and compaction summaries are kept as fingerprints of the redacted text; `diagnostics.toolOutputs: keep` keeps a tool's output as redacted text too.

#### agents, engine, daemon, cli, app

- on the Claude Agent SDK driver, `claudeCode.fileCheckpoints: on` (off by default) has Claude Code keep a copy of each file before its edit tools change it, and Orrery records a digest of each such file before and after every edit. An operator can then restore an interrupted step's files to what they held when the step started (`orrery recovery restore-files <run> <step> --exclusive`, `runs.restoreFiles`, or **Restore Claude's edits** in the app). Claude Code writes the files in place, so a restore runs only when the operator states nothing else is editing them. Nothing is written unless every file Claude Code would put back still holds what Claude's last edit left, checked again after the restore is recorded as started and just before Claude Code is asked; each file is read again afterwards, and Claude Code is never asked twice. An edit made while the restore runs may be overwritten without detection. Reviewing a step no longer touches files. Files changed by shell commands or MCP tools are not restored; the restore lists those calls (#1139).

#### app

- first-run setup asks which Claude agent the new configuration gets: Claude through ACP (`claude-agent-acp`, selected first), Claude through the Claude Agent SDK (experimental, offered only when `claude` is found on PATH and not on Windows), or none yet. Finding `claude` runs nothing; its sign-in is checked when a session opens, and setup offers no sign-in. The saved-configuration review also names `claude-agent-acp` as the Claude ACP route (#1131).
- the Config form offers an agent's `driver` as a choice, with a note on the experimental `claude-agent-sdk` driver: it runs your own signed-in `claude` with your own Claude subscription or API key, one subscription per person, and Orrery never signs you in. Setup's saved-configuration review recognises a `driver: claude-agent-sdk` agent and checks its `claude` on PATH without running it (#1131). The agent support, hook coverage, integrations and plain-language rules pages describe the route.
- a permission card shows the text an agent sends with its ask, verbatim, such as the plan Claude asks to start on (`ExitPlanMode`), in a box that scrolls on its own; text longer than the card shows can only be declined. On the Claude Agent SDK driver the plan now travels with the ask, a plan too long to show is sent back to Claude without asking anybody, and a decline's note tells Claude what to change (#1135).
- a running step on a Claude Agent SDK session shows a Live session section: context usage, MCP server status, background tasks, models and commands, with controls to switch the model, set `default` or `plan` mode, stop a background task and reconnect or turn off an MCP server (#1144).
- a running Codex step's Live session section has a Guidance box that sends a person's
  words into the running turn, or ahead of the step's next prompt (#1174).
- a running step on a Codex app-server session (experimental driver) shows a Live session section: model and reasoning effort, Orrery's MCP servers and Codex's hooks, with controls to switch the model or effort from the next turn (#1181). The section is the one #1144 adds for Claude Agent SDK sessions.
- A remote daemon profile can be bound to a machine on your tailnet (#1226): it dials
  that machine's current Tailscale address on every connect and refuses to connect to a
  different machine that took its name. Its host key can be pinned from the keys the machine
  advertises when it runs Tailscale SSH (#1227). A Tailscale SSH login that waits for approval
  in your browser (check mode) now shows the approval link and waits for it, instead of timing
  out (#1228). Only for a machine on your tailnet, and only a page on Tailscale's coordination
  server, or on the control plane named in `ORRERY_TAILNET_LOGIN_ORIGIN`.
- Config › Remote daemons adds a remote from your tailnet (#1229): pick the machine, and
  **Add to configuration** puts its `remotes:` entry into the draft, filled from the machine and
  from a saved profile for it, optionally adding it to an existing pool (#1237), to review, save
  and apply like any other change; no YAML to copy. **Use the keys your tailnet advertises**
  enrolls it as `orrery remote enroll --tailnet` does: the app reads the advertised host keys
  when you enroll, refuses a machine that is not on your tailnet, shared in from another one or
  without Tailscale SSH, and the daemon refuses a server that presents any other key.
- The Machines surface says whether each watched machine from your tailnet is online
  there, from this computer's Tailscale client while the surface is open, and shows "Offline on
  your tailnet" with when it was last seen, beside why the connection failed (#1230).
- Add a machine and Add profile list the machines on your tailnet (#1233, #1226).
  Picking one binds the profile to it, hides the jump host, and allows setup only on an online
  Linux machine. Setup carries the signed bundle to the machine (#1234). A Tailscale SSH login
  that waits for approval is shown in the dialog with the page's host, and **Open approval
  page** opens it (#1228). The confirmation says when the host keys come from your tailnet
  (#1227).
- Machines has an "Add a machine" button that opens the connection dialog straight into
  adding a machine. Once a machine is set up and signed in, the dialog lists what is left, in
  order, with a way to do each: install and sign in its agents, connect to it to give its own
  configuration the pushed repository and installed agents, and **Add to this workspace**, which
  opens Configuration's Remote daemons with "Add from your tailnet" on that machine (#1233).
- While the app is connected to a managed server's profile, Config lists the agents
  installed there. **Add to configuration** puts the entry that runs one into the draft, to review,
  save and apply like any other change (#1235).
- While the app is connected to a managed server's profile, Config lists the repositories
  pushed there. **Use as workspace** puts the workspace settings that work in a pushed checkout
  into the draft, to review, save and apply like any other change (#1235).
- While the app is connected to a managed server's profile, Config lists this computer's
  workflows. **Copy to configuration** copies the workflow and the prompt templates it needs that
  the server lacks into `copied/` under the server root, never over a different file, and adds
  them to the draft, to review, save and apply like any other change. A workflow id the server
  already has is refused before anything is copied (#1235).
- In the connection dialog, **Agents** on a set-up machine's profile lists the agents
  Orrery can put there (Codex, GitHub Copilot CLI) and the state of each one (#1236): whether it is
  installed and signed in, or why an install is not usable. **Install** carries the pinned
  packages from this computer and shows the server config that runs the agent. **Sign in** runs
  the agent's own sign-in there and shows its code. **Open sign-in page** opens the page in your
  browser.
- On the Machines surface, a connected server Orrery set up lists the agents Orrery can put
  there (#1236): each with its name, kind and command as Agents shows them, the version installed,
  and whether it is signed in, not signed in, not installed or not usable. It is read with the
  same status as **Agents** in the connection dialog, once while the surface is open and again on
  **Check again**. A status that could not be read says unknown and why, and a reading is dropped
  when the connection or the machine's profile changes.
- An agent's arguments and environment are edited in the settings form, so Codex, Gemini
  CLI, OpenCode, Copilot CLI and Cline can be finished without Edit YAML. Arguments are
  write-only: the form says how many are set and lets you add one, replace them all or clear
  them, and shows the values only after **Show arguments** for that agent. Environment variables
  are bound to a declared secret; a literal value is written in Edit YAML. Review summaries still
  withhold every value.
- Config offers **Restart daemon now** when an applied change, such as a new or changed agent, needs the daemon to restart. For the app's own workspace it stops the daemon through the same guards as an update, starts it again from the saved setup and reconnects, so the change is loaded without quitting Orrery; running runs and open asks are named first and the restart waits for a confirmation. Connected to a daemon Orrery did not start, Config says what to run instead, and a read-only store shows nothing.
- An agent card says what the agent is: its display name (with the id under it), its kind (Claude Code, Codex, Gemini CLI and the other documented agents, read from the command), its default model and its command. "Handshake" and "Round trip" are now "Last connected" and "Time to connect". When the command is not found, **Check its command in Config** opens Config on that agent's entry (`orrery://config/agents/<id>`), and `orrery://agent/<id>` scrolls to the agent's card and selects it. A daemon before this release sends none of the new details, and its cards show the id as before.
- Connect an agent looks for a preset's command where the daemon runs, so a remote daemon
  answers for its own machine; an edited command, or an older daemon, is looked for on this
  computer, and the line says which. The
  setup review's agent check is one line per agent, saying what was found and the next step,
  without the lines that were the same for every agent.
- **Connect an agent** on the Agents surface (also its empty state's action, a palette command, and a button beside "Add agents entry" in Config's form) adds Claude Code, Codex, Gemini CLI, GitHub Copilot CLI, Cline, OpenCode, pi or another command in four steps: choose it, see whether its command is found on this computer with its install and sign-in commands to copy, pick roles and an optional default model, then save and test. The entry is written through Config's own validate, save and apply (the permission-policy confirmation included), the daemon restarts when the change needs it, and Test connection ends on ready or on the error with what to do next. Nothing is installed or signed in for you, and cancelling writes nothing. Each choice is the documented profile in `docs/agents/connect.md`, held to it by a test.
- "Connect an agent" signs GitHub Copilot CLI in from the app. In the Install and sign
  in step, **Sign in to GitHub Copilot CLI** runs Copilot's own device-code sign-in on this
  computer, shows the code to enter and an **Open sign-in page** button, and says when Copilot is
  signed in. Only the pinned build Orrery verified runs: the app asks first, in its own dialog
  naming the exact executable, then runs a private copy that still hashes to that build, signing in only to an existing
  Copilot profile that is private to the person and named in that dialog. Not
  offered on Windows. **Cancel sign-in**, leaving the step, closing the panel or the timeout stops
  the sign-in's whole process group. Copilot keeps its credential; the app stores and sends none.
  Codex and the other agents keep the sign-in command to copy.
- "Connect an agent" signs Codex in from the app too, on Linux x64. Give the new
  optional **Codex executable** (the Codex 0.171.0 binary) and **Codex home** (a new empty folder
  private to you, since Codex signs out what a home holds before it signs in) and **Sign in to Codex** runs `codex login --device-auth`, shows the code and
  **Open sign-in page** (only on `auth.openai.com`). Only the Codex image Orrery attests before every
  session runs, from a private copy, after the same native confirmation and profile checks as
  Copilot CLI. Both fields are written to the agent's `env` (`CODEX_PATH`, `CODEX_HOME`), so the
  adapter runs the Codex that signed in, with its account. Left empty, Codex keeps `codex login`
  to run yourself.
- create a workflow without leaving the app: New workflow (list header, empty list, palette) and Duplicate open a sheet with a name, a derived id and blank or a copy to start from, offer to add the folder to the configuration when no path covers it, and open the editor on the draft; never-published drafts are listed as "Draft, not published", publish as v1, and the viewer offers Launch this workflow.
- The workflow editor offers lists for an agent step. **Agent** lists the configured roles and agent ids, and **Template** lists the prompt template catalog. Typed values still work. Setting a template removes the step's inline prompt in the same edit, so the step no longer fails with "must not set both 'template' and 'prompt'", and one undo brings the prompt back. A new agent step now names the configuration's first role instead of `builder`, which a fresh configuration does not have.
- The workflow editor builds what Launch work asks for. With nothing selected, the
  inspector edits each launch input's name, type, required, default and help, the policy for
  other launch vars, and the workflow's variables; constraints it has no control for are kept,
  and a problem with an input shows on its field before publish. Registered custom node types
  appear in the palette and a node's type menu.
- Rename and Delete on each editable workflow in the Workflows list. Each shows its review first (what refers to the workflow or what a rename rewrites, what could not be checked, unpublished drafts, and launches waiting on this computer for this workspace) and is offered only while nothing holds it back. The review is held by the desktop with the daemon target it was read on: the change is refused after a switch to another daemon or workspace, and a launch of the workflow cannot be submitted from this desktop while the change is being made. Past runs keep the definition they started on.
- New prompt template on the Prompts tab, in the empty catalog and in the command palette: a name, an id and a blank skeleton or a copy to start from. The sheet says where the file goes and adds the templates path to the configuration when none covers it; the new template opens as a draft that the reviewed Save creates.
- "Save as prompt template…" on an agent step in the workflow editor turns its inline prompt into a new prompt template, saves and applies it, and switches the step to it in one undoable change.
- A dry run now shows, under **Simulated prompts** in the editor's dry run panel, the prompt each agent step would have been sent: the step's rendered prompt with the instructions and deliverables list Orrery adds to it, composed exactly as a live run composes them. The text goes only to whoever ran the dry run and is never stored; the run keeps a hash. Over the protocol (2.32), the `workflowDrafts.dryRun` answer carries it as `simulatedPrompts`, at most 64 KiB per prompt and 512 KiB in all, as encoded on the wire.
- The prompt template editor has an **Insert variable** menu. It puts what a template can read at the cursor: the artifacts the template requires, the work item, request, workspace and run context, and the partials it can include. You no longer need to look these up in the docs.
- Selecting an agent step in the workflow editor shows **Prompt this step sends**: the exact prompt from a dry run of the draft, including the instructions and deliverables the engine adds. No agent is called.
- **Edit prompt template** on an agent step opens its prompt template from that step, and **Insert variable** then also offers the step's own inputs, variables and outputs, and the artifacts other steps produce.

#### app, cli

- Add a machine and `orrery remote add` set up a Windows machine as a managed Orrery
  server over its OpenSSH Server. They ask the machine which system it runs, inspect it read
  only, and after you confirm run the Windows setup in its own Windows PowerShell. That setup
  downloads and verifies the signed Windows bundle and runs the daemon as a scheduled task that
  starts at boot. Where the account may not register that, the task starts at the account's
  logon instead, both say so, and a later setup as an administrator moves it to boot. Windows
  machines on your tailnet can now be picked as hosts (#1238).

#### app, cli, deploy

- A Windows machine on your tailnet can now have its OpenSSH Server turned
  on for Orrery. Add a machine shows a line for an administrator PowerShell there, and so does
  `orrery remote windows-ssh`. The line downloads `orrery-windows-ssh.ps1` for your version and runs
  it only if it matches the copy your Orrery install ships. When the OpenSSH Server is already on,
  it changes nothing. Otherwise it lists each change and asks before making any:
  - install the Windows feature;
  - allow SSH over the Tailscale adapter, and block it on every other network adapter and from
    every address outside Tailscale's, with a scheduled task that adds adapters appearing later to the
    block and tries to stop `sshd` when it cannot;
  - start `sshd`, only once that block is in place.

  This is best-effort repair for a machine you trust, not a Tailscale-only boundary: at startup or
  when an adapter appears, `sshd` can be running before the task updates the block, and it says so
  before it asks. It refuses when the block would not hold, such as a firewall profile that is off or a policy
  that turns local firewall rules off. Windows Update keeps the
  OpenSSH Server updated; Orrery does not bundle it (#1238).

#### app, core, engine

- A pool member can be drained and then removed from its pool without
  YAML (#1237). With `tailnet-hosts` on, Config › Remote daemons lists the draft's pools with
  **Drain**, **Stop draining** and, once a member is draining, **Remove from pool**; each changes
  the draft for review, and removal keeps the remote's own entry. A run bound to an older
  configuration generation now sends no new step to a member the current configuration took out
  of its pool (or whose pool it removed), as if that member were draining.

#### app, daemon

- the run tree shows a step that forked an earlier step's Claude session right after that step, marked as its fork and from which end (#1140, held). `runs.get` reports it as the step's `forkedFrom` (protocol 2.66).

#### ci

- Claude's `AskUserQuestion` runs through the pinned Claude ACP adapter in the Claude hook acceptance job (#1133): the question reaches Orrery as a live input with its form, and an answer handed to Orrery's live answer path is delivered to the model.

#### cli

- `orrery remote enroll <id> --tailnet` enrolls a delegation remote with the host
  keys your tailnet advertises for its host (#1229), instead of fingerprints read off the
  worker's console with `--host-key`. The worker must run Tailscale SSH; a machine shared in
  from another tailnet still needs `--host-key`.
- `orrery auth issue … --permission P` (repeatable) issues exactly those permissions in place
  of the preset's, with the preset's scope; the zero-touch setup uses it for a credential that
  may only read and write the configuration (#1233).
- `orrery remote add <machine> --tailnet` carries on after the install with `--pool ID`
  (or `--join`), `--repo DIR` and `--agent ID`: it adds the machine to this workspace's
  `remotes[]` and pool without YAML, enrolls it with the host keys just confirmed, pushes the
  repository and installs and signs in the agents. Each finished step is journaled, bound to the
  node, account, directory and host keys confirmed, so a re-run resumes and never reuses a step
  on a different machine (#1233).
- the zero-touch setup sets the server's own `workspace:` and `agents:` from this
  computer and applies them on its daemon, with the plans the Config surface uses, through a
  credential the server issues for that one change and that is revoked right after (#1233).
- `orrery remote copy-workflows <host> --tailnet --workflow <id>` copies workflows from
  this workspace to a managed server, with the prompt templates they use that the server lacks and
  any workflow they run that it does not have yet, lists them in the server's own configuration
  and applies it there. `orrery remote add --tailnet --workflow <id>` does the same as part of
  the setup. It follows the same rules as the app's **Copy to configuration**, and lists nothing
  unless every file arrived intact (#1235).
- `orrery remote push-repo <host>` puts this repository on a server that `remote add`
  set up (#1235). The current branch, or each `--ref`, is copied as a git bundle over the pinned
  host key, and the host fetches it into a bare repository under the server root. A checkout
  beside it has that repository as `origin`. The host needs no git credentials. A branch is
  only moved forward, never overwritten. The command prints the `workspace:` settings for the
  server's config.
- `orrery remote agent install|login|status <host>` puts a pinned agent (Codex or
  GitHub Copilot CLI) on a server that `remote add` set up, and signs it in there (#1236). This
  computer downloads the agent's pinned npm packages, checks their integrity and copies them
  over the pinned host key. The host unpacks them without npm or any install script. Sign-in is
  the agent's own device-code flow, approved in this computer's browser, and the credential
  stays on the host.
- `orrery serve --tailnet-ingress <socket> [--tailnet-app-capability <name>]` opens the
  tailnet ingress listener only when the running tailscaled is a vetted release (1.104.4 or a later 1.104.x),
  prints the root `tailscale serve` command for it, and warns when the tailnet has no HTTPS
  certificate domain (#1645).

#### cli/app

- `orrery remote add <machine> --tailnet` sets up a machine from your tailnet
  by its name (#1233): the profile is bound to the machine, a Tailscale SSH login that needs
  approval prints the link, and when the machine runs Tailscale SSH the server is checked
  against the host keys your tailnet advertises instead of a first-seen key (#1227). A machine
  without Tailscale SSH gets the one command to enable it. `--push-bundle` copies the signed
  bundle from your computer (#1234). The desktop app's server check uses the advertised keys
  the same way.
- Claude Code can be installed on a managed server from this computer, like Codex and
  GitHub Copilot CLI (#1236): `orrery remote agent install <host> --agent claude`, or
  **Install** under **Agents** in the app. Orrery never signs Claude Code in. You run its own sign-in
  on the server with your own account, and `status` and the app show the one command to run
  there.

#### config

- `pools:` names groups of `remotes`, and a `type: orrery-daemon` agent can target one
  with `pool:` instead of `profile:` (#1237). Each step goes to a member with a free slot under
  that daemon's own session cap, the least used first, and waits with a message naming the
  pool when every member is full. A retried step goes back to the member it was sent to, never
  to another one. The config checks that every member is a remote listed once, that an agent
  names a pool that exists, and that a pool agent opens a session per step.
- experimental features can be turned on by their owner with `experimental: { <name>: true }` in `orrery.config.yaml` (#1239); an incubating or unknown name is refused. A feature whose risk must be accepted knowingly carries a warning: the app's Config review shows it and saves only once you accept it.

#### core, engine, daemon

- A pool member can be drained before it leaves: `pools[].draining`
  lists members (each one of the pool's `remotes`) that take no new step (#1237). A step already
  bound to a draining member, running there or retried by its delegation receipt, still goes
  to it, so it can finish. A step waiting for a slot when its member starts draining goes to
  another member. A member that starts draining after it was picked is checked again once its
  session opens (the step then goes to another member) and right before the run is sent there,
  after a protected task's hello (the step is refused, with nothing sent). When every member is draining, a pool step is
  refused at once, naming the pool. The engine's session-slot view counts the slots held on
  each remote, so a draining member can be seen to be idle.

#### daemon

- a run says who started and who cancelled it: `runs.get` and `runs.list` carry
  `startedBy` and `cancelledBy` (protocol 2.14), read from the run's log. The public log now
  names only the principal of every actor, never the credential it used, and a run whose log
  and ownership record disagree about who started it is visible to no restricted principal
  (#365).
- A credential can be scoped to specific plans. `orrery auth issue --plan-scope <id or key>`
  (repeatable) lets a bounded client, such as a bot that only sees its own runs, read and decide
  on those plans without being granted the whole workspace. Any other plan answers as one that
  does not exist, `plan.changed` reaches it only for its plans, and item, claim and journal views
  leave out the ids of runs outside its run scope. See `docs/daemon-security.md`.
- the operator surface answers an agent's question (#1133): a live question's `inputs` row shows its form, and `operator.answer` with a live decision delivers the JSON answer into the turn, checked against the form. A question or answer over the operator surface's size limits is pointed to the app instead.
- `runs.liveSession` and `runs.controlSession` (protocol 2.67) read and steer a running step's Claude Agent SDK session; each control is recorded in the run's log as `agent.session.controlled` with who asked (#1144).
- `runs.liveSession` and `runs.controlSession` (protocol 2.70 on the held Codex branch) read and steer a running step's Codex app-server session; each control is recorded in the run's log as `agent.session.controlled` with who asked (#1181, the methods of #1144).
- An agent's `env` is described like a catalog MCP server's: variable names are
  shown and every value stays opaque. `args` stays withheld.
- A wrong field on a built-in step is reported on that field (`nodes.build.produces`)
  instead of on the step's type, and a misspelt type says it is not a node type.
- an opt-in tailnet ingress listener on a private Unix socket for `tailscale serve`
  (Linux, token authentication only): https required, Funnel refused, an optional Tailscale
  app-capability gate, and the bearer credential still the only identity (#1644).

#### daemon/app

- Enrolling a remote from Config › Remote daemons is held to the remote you
  reviewed (#1229): the form reads it with `remotes.binding`, and `remotes.enroll` refuses,
  without contacting the host or touching its credential, when its entry, credential or pinned
  keys changed since.

#### daemon/cli/app

- A `remotes:` entry can be bound to a machine on your tailnet with
  `tailnet: { node: <stable node ID> }` (#1229): delegation and enrollment dial that node's current
  Tailscale address at each connect, so a rename or new address keeps working, and a node that
  left, is offline or whose name now belongs to another machine is refused instead of dialled by
  name. The binding is part of the enrolled route (enroll again after binding), is never combined
  with `jump:`, and `orrery remote enroll --tailnet` reads the advertised keys of the bound node.
  The zero-touch setup's `--join` and the app's **Add from your tailnet** write it, and bind an
  entry they wrote earlier without it.

#### deploy

- `tools/deploy/server-bundle.py --platform win-x64` assembles the headless server
  bundle for Windows x64 hosts as a deterministic zip with its own `node.exe`, and a Windows
  check runs the unpacked bundle's version, demo, `validate` and daemon hello on every change to
  how it is built (#1238).
- The Windows server setup fetches the release's own Windows server bundle when no
  bundle is carried to it: only once the release records all three files, each download checked
  against that record before the signature check that always follows (#1238).
- `tools/deploy/orrery-server-setup.ps1` sets up a Windows x64 machine as a managed Orrery
  server in one step, as the Linux setup does: as the signed-in account, under
  `%LOCALAPPDATA%\orrery-server`, it verifies the signed Windows server bundle with the pinned
  cosign before unpacking it, runs it, receipts it, and runs the daemon from a per-user
  scheduled task that starts at boot with no stored password. Every step is idempotent, an
  installation it did not make is refused, and a failed or interrupted run is put back (#1238).

#### deploy/app

- A machine with no internet access can be set up as a managed server (#1234).
  Your computer fetches the signed server bundle, the pinned cosign and Sigstore's trusted root,
  checks their digests, and copies them over the profile's pinned SSH connection; the server
  still checks the bundle's signature itself before installing it. Only with the explicit
  `orrery-release.py stage --bundle --offline <dir>` does it use the carried cosign (only if it
  matches the pinned digest) and `trusted_root.json` (only if this release pins its digest).
  An offline stage never falls back to downloading a missing cosign. In the desktop app, the
  setup confirmation for a machine on your tailnet can switch carrying off, so the machine
  downloads and verifies the bundle itself.

#### docs

- The multi-machine guide describes WSL 2 with Tailscale SSH as an alternative for a
  Windows host: the distribution joins the tailnet as a Linux machine and is set up by the Linux
  path. Orrery does not build for or test it, and the guide lists what it costs (#1238).

#### engine

- agent steps can ask for a typed result: `output.schema` (a JSON Schema) makes the
  agent's final answer JSON of that shape, which Orrery checks and records as a JSON artifact the
  next step reads. Only the experimental Claude Agent SDK driver can ask for one; on other agents
  the step is refused (#1137).
- agent steps can ask for a typed result: `output.schema` (a JSON Schema) makes the
  agent's final answer JSON of that shape, which Orrery checks and records as a JSON artifact the
  next step reads. Only the experimental Codex app-server driver can ask for one; on other agents
  the step is refused (#1172).
- A pool step that cannot be opened on its member, because the member cannot be
  reached, refuses the credential or protocol, or does not have the agent's workflow, goes to
  the pool's next member with room instead (#1237). Nothing has been sent to the member it
  leaves. When no member can take it, the step fails and names each member and why. A retried
  step stays on the member it was sent to.

#### engine, agents

- an agent step can give a `driver: claude-agent-sdk` agent Orrery roles as subagents (`subagents:`, #1141, held). Each role has its own prompt, tools and model. Its tool calls are held to the rules of the agent that fills the role as well as the step's agent's rules, with the stricter applying, and asks and log entries name the role. A background role subagent can be stopped while the turn goes on. Incubating behind `ORRERY_INCUBATING=role-subagents`.

#### engine, core

- an agent step can fork an earlier step's session with `fork: { from, at: start | end }` (#1140, held): the fork keeps that step's history up to its start or end and works in a git worktree of its own. Only `driver: claude-agent-sdk` agents and the `git-worktree` workspace take it. The run log records which session and point each fork branched. Incubating behind `ORRERY_INCUBATING=session-fork`; a fork whose copied history includes another step's secret inputs, other MCP servers or skills, or a protected prompt is held. A fork of a session that was itself forked or resumed is held too.

#### protocol

- Remote daemon hosts can be found on your own Tailscale tailnet (#1225). Orrery reads
  the Tailscale client you are already signed in to, by its fixed install path, and never changes
  it or your tailnet. A profile picked from the tailnet is bound to the machine's stable node ID,
  so a renamed or reused name cannot redirect it, and a machine that runs Tailscale SSH can have
  its host key pinned from the keys your tailnet advertises instead of a fingerprint you check by
  hand. Those keys are vouched for by your tailnet's coordination server; Tailnet Lock does not
  sign them.
- 2.34 adds optional `name`, `kind`, `command` and `defaultModel` to `AgentView`, and `agentKindOf` / `agentKindLabel`. No argument or environment value is on the view.
- 2.36. `agents.detect` (under `agents.read`) reports whether a preset's
  default command or a configured agent's command resolves on the daemon's own machine, and an
  architecture mismatch, by looking only: it runs no agent, reads no credential and returns no
  path. The caller names preset or agent ids, never a path, and an unknown id refuses the call.
- 2.38. The draft operation `setWorkflow` also takes the workflow's `vars`, `inputs`
  and `inputSchema` (each the whole new value, merged so comments beside unchanged parts survive;
  `null` removes it), and a workflow draft lists `customNodeTypes`: the `custom:*` node types the
  active configuration has an executor for.
- `operator.discover` gains `allOperations` (up to 256), every method the caller may call. `operations` keeps its limit of 100 and leaves out methods added after 2.36, so a client from before 2.37 still parses a full grant's discovery. Clients read `discoveredOperations()`, which prefers the new field.

#### protocol 2.21

- `remotes.tailnetBinding` (`config.read`, `tailnet-hosts` only) answers
  `remotes.binding`'s review plus the node a remote is bound to, so the app's **Use the keys your
  tailnet advertises** reads keys for that node only (#1229). A daemon refuses a bound remote
  through `remotes.binding` and through `remotes.enroll` without a reviewed binding (reason
  `tailnet-bound`), so an older app cannot enroll a remote whose binding it cannot see.

#### protocol, daemon

- `workflowDrafts.create` and `workflowDrafts.listNew` (protocol 2.30): a draft of a workflow that does not exist yet, blank or copied from a registered one, which publish creates as `v1` with an exclusive create that never overwrites a file.
- `templates.delete` (protocol 2.37): delete a prompt template file. The daemon refuses while any workflow step or template still uses it, naming those uses, and also refuses while a configured workflow or template cannot be parsed to check; `validateOnly` returns that review (`usedBy`, `unchecked`) without deleting.
- `workflowDrafts.deleteWorkflow` (protocol 2.39): delete a published workflow's file and its layout, then activate a configuration without it. The daemon refuses while the program settings or a step in another workflow run it, naming those uses, while a configured workflow cannot be parsed to check or a step chooses its workflow at run time, and while anyone has an unpublished draft of it; `validateOnly` returns that review. History for past runs stays readable from the definitions the store recorded.
- `workflowDrafts.renameWorkflow` (protocol 2.40): change a published workflow's id and rewrite every reference to it in the same reviewed change, the program settings and each step in another workflow that runs it, then activate one configuration generation. `validateOnly` returns the references and a review token; the rename is refused when anything it covers changed since review, while a reference cannot be checked or rewritten, or while anyone has an unpublished draft of it, and every file is put back if activation refuses it.
- `templates.create` (protocol 2.33): the source of a new prompt template, a skeleton or a copy of a catalog template under a new id and name, which `templates.save` creates with an exclusive create that never overwrites a file. The catalog says where a new template goes and which `templates` pattern to add when none covers it.

#### protocol, daemon, app

- The Machines surface shows the focused daemon's remote pools
  (#1237). Each pool has a line with its members, how many are draining and the sessions this
  daemon holds on them; each remote has a line with the pools it is in, where it is draining,
  and those sessions against the cap this daemon has learned from it, or that the cap is not
  known until it answers. The panel says the counts are seen from this daemon and that a remote
  at none may still be busy. Read from `agents.list` while the surface is open, again on
  **Check again**, and dropped if the connection moved before the answer came. Protocol 2.19
  adds the optional `pools` and `sessionSlots.inUse.remotes` to `agents.list`, sent only with
  the flag on and only to a caller that also holds `config.read`.
- start a new workflow from a standard one (protocol 2.31): the New workflow sheet offers `ai-sdlc`, `program` and `plan-resume`, shipped with the app and sent with their prompt templates, names the agent roles each asks for, and keeps any template already in the workspace instead of replacing it; publish writes the new templates with the workflow and removes them again if activation refuses them.
- Rename a prompt template from Prompts (`templates.rename`, protocol 2.41). The review names every use it rewrites: the steps and decision-agent sources that select it, the templates that include it and includes in workflow text, each rewritten workflow published at its next version. The rename is refused while a configured source cannot be parsed, the new id is taken, or a use cannot be rewritten exactly; it activates one configuration generation and puts every file back if activation refuses it. Unpublished workflow drafts that name the template are listed, not rewritten.

#### release

- From the 0.9 line, Release (Windows server bundle) builds the Windows x64 server
  bundle for every release, signs it keylessly with its own identity, verifies and runs it on a
  clean Windows machine with a pinned cosign, and attaches it with its own record and receipt.
  It is optional on a release while Windows hosts incubate: a final publishes without it, or
  with all of it and its receipt, never with part of it (#1238).

#### tailnet hosts

- growing your pool of daemon hosts over your own Tailscale tailnet (#1225) is
  now an experimental feature, off by default. The app's machine list, setup, agents and
  workspace steps turn on with **Tailnet hosts (experimental)** in Config's App preferences
  (after a restart); a daemon's pools, tailnet-bound remotes and the command line's `--tailnet`,
  `push-repo` and `agent` commands turn on with `experimental: { tailnet-hosts: true }` in
  `orrery.config.yaml` (read when the daemon starts), or `ORRERY_EXPERIMENTAL=tailnet-hosts`.

#### tools

- the #706 enforcement acceptance suite runs every case it can on the Claude Agent SDK route (`claude-sdk-hook`, #1128): Orrery's hook callback, its answer to Claude's ask and the MCP relay's check, in process. The route has its own support-matrix row, holds no tier and leaves the ACP route's claim untouched. The same cases also run through a real Claude Code on that route, with a model stand-in and no account (`claude-sdk-connected`), and an installed receipt for the route binds the Agent SDK, the Claude Code image and the bundled session factory the run drove, and the settings it ran under. A Claude Agent SDK session now tells the model an ask nobody answered was unanswered, not that Orrery could not decide it.
- the Claude Agent SDK route's installed receipt carries tier B lifecycle evidence (#1129): a cancelled ask has no effect, a fresh session decides afresh (an MCP call included), and a call Orrery cannot decide in time is blocked. The cases a live agent cannot show run as diagnostics on the same bundled bridge. No tier changes.

#### workflows

- an agent step with `review` runs the agent's own code review of the uncommitted
  changes, a base branch or a commit, read-only, and records the findings as a `review` artifact.
  Only the experimental Codex app-server driver runs one (#1176).
- an agent step with `command` runs one command in the agent's sandbox without a
  model turn, decided by Orrery's permission rules first, and records its exit code and output.
  Only the experimental Codex app-server driver runs one (#1180).

### Changed

#### agents

- with the experimental Codex app-server driver, every ask Codex sends (a command,
  network access, a file change, an MCP tool call, a write to a running terminal, a grant for
  the turn) is mapped into the same neutral call Orrery's policy decides for the ACP and Claude
  Agent SDK routes, so one policy decides all three. What Codex says beyond the call (the
  command's directory and parsed actions, its reason) is kept with it, unverified, and never
  decides. An MCP tool call Codex asks about is now decided as an unverified claim, as Gemini
  CLI's are (#1021): a deny or ask for `server: tool` applies, but no allow or remembered grant
  does, so a person is asked each time (#1155).
- the experimental Codex app-server driver (still refused for sessions) now checks
  Codex's whole package before every start, not only its executable: the bundled sandbox
  (`bwrap`), the code-mode host and `rg` must each be a plain file with the SHA-256 Orrery pinned
  for that Codex version. Codex prefers a `bwrap` on its `PATH` to its own and checks only its
  own, so Orrery also refuses to start it when a `bwrap` on that `PATH` could be replaced by your
  own user, rather than being root's alone, and refuses an agent whose `PATH` comes from a secret
  (#1286).

#### all

- ORCA is now **Orrery**. <!-- rename-keep: the old product name -->
  The app, the desktop packages, the command line and the documentation use the new name: the
  desktop CLI on `PATH` is `orrery` on Windows and Ubuntu, the Linux package is
  `orrery-desktop`, and the macOS bundle id is `com.schadewitz.orrery`. Installs of 0.8.1 and
  later accept Orrery-named releases (#1311); the update feed offers this candidate only after
  its feed host has been redeployed to serve the renamed downloads (#1312).

#### app

- The settings form on Config is short. A first-run workspace shows about fifteen
  controls with labels in words (agent id, name, command, roles and default model; where work
  happens, the folder or repository and the base branch), and everything else is under
  **Advanced** in named groups that open one at a time. Keys meant for the file only, such as
  `nativeToolHook`, `humanInput` and `storeDir`, are not drawn; when the file sets one, the form
  names it and keeps it through a save. Durations are shown in seconds. Raw is now **Edit
  YAML**, under Advanced. Hosts and Remote daemons are not drawn while only this computer is
  listed and no remote daemon is set.
- Changing a setting takes one review and one button. After **Validate and review**,
  **Save and apply** (also Ctrl/Cmd+S) saves exactly what was reviewed and makes it active, and
  says so in one sentence. A permission-policy change still needs its confirmation first. If the
  change is saved but does not become active, the message says so and what to do next, and
  **Apply saved configuration** appears only then. Saved revision and active generation ids
  move under **Details**. On/Off settings are real switches, and deleting a number's text
  clears it back to its default.
- Permissions are edited in one place, Agents › Permissions. An agent's configured rules
  and its fallthrough are editable there beside the rules "allow always" wrote; the edits join
  the settings draft and are saved through Configuration's review. Configuration's Permissions
  section and the settings form link to each agent's permissions instead of listing them, and
  new links `orrery://agent/<id>/permissions` and `orrery://config/settings` open those places.
  Machines are named one way in copy: SSH host, connection profile and remote daemon.
- Each settings concept has one place in the form. A workspace's and an agent's tools
  and skills are one checklist each instead of eight lists, writing the same keys: each entry is
  On, Off or As inherited (with what it inherits), and separately can grant workflows leave to
  turn it on at that scope. Concurrency limits holds the daemon's cap and every
  agent's and host's own, and points to the planning setting. Role overrides lists every role
  an agent fills, with which agent fills it. An agent's inline MCP servers point to the catalog.
- Config is now called **Settings** in the sidebar, its header and the palette, and app
  preferences are headed **App** with one line saying where they are kept. `orrery://config` links
  and the `⌘6` shortcut work as before. **Launch work** moved out of Settings: it is the first
  button on Runs and stays in the palette, and closing it returns to the surface it was opened
  from.
- Desktop first-run now registers the default `workflows/` and `templates/` folders
  beside the sample workflow and creates them empty, so a workflow or prompt template saved
  there is loaded the next time the daemon starts, with no edit to the path lists. Workspaces
  set up by an earlier version keep reopening unchanged.
- A prompt template preview asks for sample values in a form built from what the template and its partials read, one field per artifact or context value, in place of hand-written JSON. When the preview cannot render, it says why, for example an unknown function or an output bound.
- Prompt templates have a home on the Workflows surface. A **Prompts** tab beside **Workflows** lists every prompt template, partial and pack variant, with what uses each, and edits the one selected. It has its own link (`orrery://prompts/<id>`) and a **Prompt templates** palette command. The **Templates** button in Config's header is gone. So is the separate template assignment form, which wrote the workflow file around the draft system: choose a step's template in the workflow editor instead.
- Changing a prompt template takes one review and one confirmation. On the **Prompts** tab, **Validate and review** checks the change, and **Save and apply** saves it and makes future launches use it in the same press. If the change is saved but cannot be applied, the message gives the daemon's reason, and **Apply all saved templates** applies the whole saved template catalog once fixed. This replaces the separate Save, Review for Apply and Apply buttons.
- The app says **prompt template** for the reusable prompt a step sends, and **prompt** for the text written on a step, everywhere: the Prompts editor no longer says "instruction template", "template source" or "Templates and packs", and the step inspector's field is **Prompt template**. The editor and the pack field say in one line what a prompt template, a pack and a partial are. A step's **Inputs** field is now **Step inputs**, and Launch work heads the workflow's own values **Launch inputs**, so the two are no longer both called inputs. `docs/WORKFLOWS.md` explains the same words.

#### cli

- the session factory now opens the experimental Codex app-server driver
  (`driver: codex-app-server`) on Orrery's own machine, instead of refusing it. It is still
  experimental and not qualified as a guard (#1165), is never the default, and logs that for
  every session; on an SSH host (#1166) and on any other host it stays refused (#1154).
  Every session of the driver is refused, before anything starts or any secret is read, when a
  `CODEX_EXEC_SERVER_*` variable (such as `CODEX_EXEC_SERVER_URL`) would reach Codex, since Codex
  would take its executor from it.

#### daemon

- a restricted credential's `runs.list`, `inputs.list`, `claims.list` and store-wide `artifacts.list` are filtered inside the read model before any run's log is read, so they cost the runs the caller can see rather than every run in the store. Rows, totals and paging are unchanged.
- The settings form now shows the default of non-secret fields, such as the store
  folder, timeouts and the workflow and template folders, from an audited table. Fields that
  may carry credentials still show none.

#### protocol

- 2.35. Each field of `config.get`'s `formSchema` may carry a `presentation` (label,
  tier, group and help), so every client draws the same settings, and `config.get` takes
  `flatSchema: false` to leave out the older flat `schema` description, which is now optional in
  the result. An older client still gets it, and the app falls back to its own copy of the labels
  against an older daemon.

### Fixed

#### app

- Launch work can launch a workflow again from a fresh review once its earlier
  guided launch has finished. The earlier launch is released when the daemon confirms its
  run succeeded, failed or was cancelled, instead of refusing every later launch of that
  workflow until it was restored and abandoned by hand. A launch whose run may still be
  running, or whose end cannot be confirmed, is kept and refused as before, and a review
  that was already launched is refused rather than launched twice.
- On Windows, project setup no longer refuses every folder on a secondary data drive because of the drive root's stock "Authenticated Users: Modify" permission, and a refused folder now says which folder failed and why instead of "could not verify the selected directories" (#1217).
- On Linux, Orrery's window no longer freezes while the system keyring's unlock prompt
  is open. The run-intent journal now asks the keyring without blocking, and still refuses
  exactly as before when the prompt is cancelled: nothing is written without the keyring's key.
- An agent card names Codex or Claude Code installed on a managed server instead of
  calling it a custom command. Its command is that server's own Node, so the card now reads Node's
  first argument, and only to recognise an ACP adapter package's entry point.
- On Linux, Orrery's window no longer freezes while the system keyring's unlock prompt
  is open during a remote profile credential import or a connect that signs in. Profile
  credentials now ask the keyring without blocking, and still refuse exactly as before when the
  prompt is cancelled: nothing is written without the keyring's key. Credentials saved by 0.8.x
  stay readable.
- The Linux `.deb` installs its icon in every standard size, so GNOME shows the Orrery icon instead of a generic gear in the app grid, dock and Alt+Tab.
- Runs keeps a usable height for the run tree and the Event timeline at high display scaling or in a short window, and scrolls the surface as a whole instead of collapsing the timeline to no rows.
- In a narrow window at high scaling, Runs no longer draws its empty state under the status bar, the status bar cuts long text with an ellipsis (the full text is in its tooltip), and the run tree keeps its duration column.
- On Windows the title bar keeps its content clear of the minimize, maximize and close buttons at any scaling, and the window has a minimum size (560×380) at which every surface still lays out.
- Config keeps a withheld field's name and its "Value withheld" note on separate lines instead of running them together.
- Launch work on Runs scrolls in its own pane again, so the permission review and **Launch** can be reached in a window shorter than the page.

#### core

- Mermaid exports (`orrery graph`, `orrery validate --mermaid` and the plan graph) write
  node names, edge labels, conditions and decision keys as quoted text, so quotes, `|`, `#`,
  brackets, markup and line breaks in them show as typed instead of breaking the diagram. A
  node id Mermaid reads as syntax, such as `end`, is given a stand-in id, and a title that is
  not plain text is quoted.
- The plan graph's Mermaid export gives every plan item, decision and external
  dependency its own node id. Two ids that differ only in punctuation, such as `wi_a-b` and
  `wi_a.b`, no longer merge into one node, and an id Mermaid reads as syntax gets a stand-in.

#### daemon

- a delegated step no longer fails when the remote daemon's admission catalog is briefly busy with another parent's admission (`STORE_LOCK_TIMEOUT`); the step sends the same admission again, which can only admit the one run.
- cancelling a delegated step right after its remote run was admitted now cancels that run. The remote may refuse the first cancel while it is still starting the run (`RUN_LEASED_ELSEWHERE`); the delegating daemon now sends it again instead of leaving the remote run waiting.

#### delegation

- enrolling a remote now issues its credential for the workflows of agents
  that reach it through a `pool:` as well as those that name it as their `profile:`, so a
  machine that only serves a pool can be enrolled (#1237, #1233).

#### engine

- cancelling a run in the moment it parks at a gate no longer leaves it parked; the cancel was answered as done and the run waited at its gate. The run now ends cancelled.

#### integrations, protocol

- The JEV endpoint (construction and restoration) and the
  daemon's WebSocket URL drop trailing `/` characters with a single linear pass instead of a
  regular expression whose time grew with the square of a long run of slashes. Endpoints
  resolve exactly as before.

#### security

- code scanning findings fixed in code: slug and profile-id trimming and the typed sidecar's duplicate-key check no longer use regexes that can backtrack, keychain slot ids are drawn without modulo bias, host configuration edits refuse prototype keys at every step, and the Linux server bundle build no longer uses a dependency cache.

## 0.8.2 - 2026-12-01

### Store format

No change.

### Added

#### app

- Each agent card on the Agents screen has a **Test connection** button. It asks the
  daemon to start the agent, complete the handshake and close it, without starting a run, so a
  newly configured agent can be told from a broken one: the card turns to ok with its handshake
  time, or shows why it failed (with "Command not found" when that is the reason). An agent that
  uses secret references is not started by a test, and the card says so instead of failing.

### Changed

#### app

- Config opens on the settings form. Once setup is done, "Dedicated project setup"
  moves below the form, folded to its heading (it stays first and open on a fresh install,
  after an unbound save and during recovery). Local diagnostics is not shown while this build
  cannot collect diagnostics. Permissions, the rule judge, Remote daemons, the host sections,
  Workspace storage and App preferences no longer appear under Templates or Launch work, and
  the read-only `orca.permissions.json` text is folded until asked for
  (`orca://config/permissions` still opens it).
- After an Apply that needs a restart, Config says what to do: quit and reopen the
  app when it runs its own daemon, or restart `orca serve` for a daemon started elsewhere,
  instead of "Apply outcome: restart-required." A field's reset button reads "Reset to
  default" where the field has a default and "Clear" where it has none, instead of "Use
  absence".
- App preferences on Config is a short list. One Density control sets every surface
  (it reads "Mixed" when the per-surface shortcut has made them differ), one Reset layout puts
  every dragged pane back, an Automatic updates switch matches the command palette's row, and
  three switches choose whether permission asks, waiting gates and failed runs raise a
  notification (defaults unchanged: permission asks on, the other two off).

### Fixed

#### app

- Config's form titles each agent, host and other list entry by its `id` (or `name`),
  and "New entry" until one is typed, instead of "Entry 1", "Entry 2". Its Delete, Move up and
  Move down buttons carry the same name for a screen reader. Lists whose entries have neither
  keep a positional title.
- The Agents and Workflows empty states name the real file, `orca.config.yaml`, and
  each has an **Open Config** button. The Workflows one now says to restart the daemon after
  adding a workflow file, instead of pointing at an Apply button that is not there.

## 0.8.1 - 2026-11-27

### Store format

No change to the format marker or the stored data. The journal that an interrupted switch from
SQLite back to files leaves now records the database's birth time, and a journal left by 0.8.0
is kept for review instead of settled (#1344).

### Changed

#### app

- a remote daemon profile created with the server command left empty now saves
  `orca-cli` (#1207), the command desktop installs provide. Profiles saved before 0.8.1 that
  left it empty keep using `orca`, and each issued credential records the command it was
  issued through, so it is revoked through the same one. A workspace config's
  `remotes[].serverCommand` still means `orca` when omitted; write `orca-cli` for a server
  with a desktop install, where on Ubuntu Desktop `orca` is the screen reader.
- The Linux update notice also finds releases from the renamed `cschadewitz/Orrery`
  repository and packages named `Orrery-`, so it can offer the first Orrery release.

#### server updates

- Managed servers accept a server bundle signed by either
  `cschadewitz/Project_Orca` or `cschadewitz/Orrery` and named either `orca-server` or
  `orrery-server`, so v0.8.1 can update to the first Orrery release.

### Fixed

Every surface's "no daemon" screen now points to Project setup in Config, as Attention already did, instead of telling a desktop user to run `orca serve`. On Linux, Config says local diagnostics are not available on this system rather than that they are unavailable, and the app no longer prints a window "fallback" warning on each first launch under Wayland.

The window no longer scrolls sideways under Plan, Workflows and Agents at narrow sizes or at 125% and 150% Electron app zoom: hidden screen-reader labels inside sideways-scrolling panes pushed the whole window wider. A wide workflow graph opens fitted to the canvas instead of on its first few nodes. The automated layout check now covers the Connect to a daemon dialog and every surface at 100%, 125% and 150% Electron app zoom, on Linux and Windows. It does not measure OS display scaling (Windows DPI or GNOME fractional scaling); that check is deferred to #1310.

At 1000×680 and 150% app zoom, Runs folds into one column instead of clipping every title to a few letters, and a menu that opens in a scrolling pane (such as Launch work's workflow menu) stays inside the pane and off its scrollbar. The layout check now covers every screen on Windows too.

On Windows, saving workspace state no longer fails with a permission error when another program briefly has the file open, such as an antivirus scan.

#### app

- The step detail's Variables update when a step finishes instead of after the run is
  selected again. Config says that an agent's `nativeToolHook` is off when absent and that
  `experimental` opts in. On Linux the running window now declares ORCA's app identity and icon for the dock, and
  the menu bar follows an explicit dark theme (not yet verified in a native GNOME session;
  see #1310). The Windows uninstaller removes the updater's
  installer copy (#1109).
- Runs keeps run titles and its Tree/Board/Search buttons in view at 800×600 and at
  150% app zoom (#1193). Plan's schedule header, Risks pins and Decisions columns no longer
  overlap or collapse, the collapsed sidebar no longer clips or scrolls sideways, the status
  bar no longer covers content, the Config view switcher stays after Launch work, and menus
  open inside the pane that scrolls them (#1112).
- In a window as narrow as 800×600 at 150% app zoom, Runs folds the step detail under
  the tree once a run is selected, so run titles stay readable (#1193).
- Attention cards count how long they have waited instead of showing "waiting 0s",
  and permission cards name the run and work item they belong to (#1194).
- a watched or focused machine that stops answering without closing the connection,
  such as a server that lost power, now shows as reconnecting within 11 seconds instead of
  connected until the SSH tunnel's keepalive gave up. The push stream asks a silent daemon
  whether it is still there after 3 s and reopens when nothing answers within 3 s (#1198).
- Launch work shows each fact on its own line; first-run setup writes
  `orca.config.yaml` as block YAML; the Linux folder picker says "Choose folder"; an agent
  whose command is not on the host says so instead of "unknown" (#1200).
- on Linux, where the app has no local diagnostics storage, Config no longer shows
  "Cleanup is pending… Retry cleanup" while diagnostics are off. Nothing can have been
  collected there, so nothing is waiting to be removed. A cleanup that really is pending now
  says whether it waits on an earlier export or on retained history and key material.
- desktop installs ship ORCA's command line as `orca-cli` (#1207). The Windows
  installer puts it on the user `PATH` (open a new terminal after installing) and the
  uninstaller takes it off; the Ubuntu `.deb` installs `/usr/bin/orca-cli`. It is never plain
  `orca`, which on Ubuntu Desktop is the GNOME screen reader. The docs now write commands as
  `orca-cli …`.
- Ctrl+Q quits the desktop app on Windows, as it does on Linux and macOS. Electron's
  Quit role carries no shortcut on Windows, so the menu now names it.
- a disabled **Apply saved configuration** says why it is disabled: already applied
  (and whether the daemon needs a restart), refused as invalid, or a read in progress. It no
  longer asks you to save a draft you already saved.
- Attention, its sidebar badge and Machines show the same waiting count. Attention
  now reads the daemon's list again a moment after any change that can move it, so an ask its
  live updates missed, or one a run closed without an answer, no longer leaves it one off
  (#1213).
- the status bar no longer shows a stale "event N". That number was the plan
  journal's sequence number leaking into the store-wide stream's cursor; the event cursor is
  per run and stays beside the run, in its timeline (#1213).

#### app/daemon

- A workspace the desktop app set up can now enroll a delegation remote. Config
  has a Remote daemons section that lists the configured remotes and their enrollment, and
  Enroll there pins the host key you give and has the worker issue the credential (on Windows,
  paste one the worker issued; it is proved first and saved only when the enrollment commits,
  so a refused one never replaces the credential in use). The app's own daemon runs the enrollment, so the workspace's
  first-run fence still refuses `orca remote enroll` from the CLI, now with a message naming the
  app route.

#### cli

- the daemon's continuation recovery logs once when it starts failing, with the error
  code and message, and once when it runs again, instead of "Continuation recovery requires
  explicit attention" every 5 seconds with no reason (#1197).

#### core

- the prompt template parser scans tags and `{{#each}}` headers in linear time. A
  long run of spaces inside an `{{#each}}` tag, or many unclosed `{{!--`, could hold the
  daemon for seconds to minutes while it validated or previewed a template.

#### daemon

- enrolling with a credential the worker refuses now answers `DELEGATION_REFUSED`
  instead of an internal error. An enrollment record for a pasted credential names its own
  token file; ORCA 0.8.0 cannot read such a record and asks for the remote to be enrolled again.
- `inputs.list` no longer fails pending-correction discovery for a run that is busy
  writing events. It observes the run again, and reports one that never settles as an
  omission, so Attention says part of the list is unavailable instead of "could not be
  refreshed". When a refresh really fails, the notice now says to choose Refresh corrections
  (#1213).

#### protocol

- 2.13 adds `remotes.list` (`config.read`) and `remotes.enroll` (`config.write`,
  audited), offered by a daemon that may write its workspace.

#### store

- a lock left behind by a power loss no longer wedges the daemon on Linux. A lock
  whose owner token records an earlier kernel boot is cleared even when its pid was reused or
  its contents never reached the disk (the boot id and a tag for this machine are now in the token's name too), so a
  managed server that lost power while a background tick held the retry journal's lock
  recovers on its own instead of failing every 5 s (#1197).
- recovering an interrupted switch from SQLite back to files no longer drops a
  replacement `metadata.sqlite` that a file system gave the original's inode number. The switch's
  journal now records the database's birth time with its device and inode, and recovery drops
  the database, puts the files back in front of it or ends the journal only when it can prove the
  file is the one the switch started from. Otherwise, including a journal written by 0.8.0 or a
  platform that cannot vouch for a birth time, it keeps the database and the journal and refuses
  (`INTERRUPTED`), naming the switch's backup (#1344).

## 0.8.0 - 2026-11-26

### Store format

No change.

### Changed

#### release

- 0.8.0 is the final of the 0.8.0 release candidates and changes no code
  since 0.8.0-rc.3; the 0.8.0-rc.1, rc.2 and rc.3 sections below list what 0.8 brings.
  Until #1206 is fixed, delegating work to another machine needs a parent workspace set up
  with the `orca` command line (`docs/MULTI-MACHINE.md`).

## 0.8.0-rc.3 - 2026-11-26

### Store format

No change.

### Fixed

#### agents

- Claude ACP sessions no longer start in the adapter's `auto` mode. In it Claude Code settled calls itself, so a session without ORCA's hook ran a command ORCA's policy denied without asking ORCA. ORCA now switches a recognized Claude session to `default` (Manual) when it opens, new or loaded, and again before each prompt, and refuses its own requests to switch it away. Manual means Claude Code asks about what its own rules do not settle; it is not a guarantee that every call reaches ORCA (Claude's native rules still apply, and the mode is not watched during a turn). The native hook provides separate assurance for the calls it covers; see `docs/agent-hook-coverage.md`.

#### app

- A change saved in Config, such as a new agent, no longer stops the workspace from reopening. Saving now binds the saved configuration for reopening, and if a workspace does not reopen, the first screen says why and opens Config instead of telling you to run `orca serve`.

## 0.8.0-rc.2 - 2026-11-25

### Store format

No change.

### Fixed

#### app

- setting up or checking a server over SSH from Windows no longer times out. The
  setup program is now sent to the server; before, ssh was given no input at all.
- the SSH profile editor in the connection dialog lays out at normal window sizes,
  and the dialog scrolls instead of hiding Save.

#### deploy

- a server set up with "Set up as ORCA server" now starts. Its new config lists
  no workflows until you declare agents for them: the release's own workflows need agents
  for their roles, and the daemon refused to start without them.

## 0.8.0-rc.1 - 2026-11-25

### Store format

Windows store format carryover is built but stays switched off: a Windows ORCA refuses to change
a store's format (`UNDURABLE`), touching nothing, until an automated power-cut test proves it.
The design writes the backup as one ZIP archive into a backup slot file
(`format-backups/store-backup-1.zip` or `-2.zip`) that survived a Windows restart, checked by the
slot's recorded file ID and Windows `BootId`, flushed before the format marker is created. The
archive names its conversion, so if a power cut loses the marker it either finishes the
conversion (store unchanged) or refuses (`INTERRUPTED`) and keeps the only pre-upgrade backup.
Every Windows start creates the two slots if they are missing. There is no supported way to
restore a slot archive yet: extracting it by hand does not restore the store's access rules.

Tool-call records (#1000) go in a new `diagnostics/tool-calls/` directory of the store, only for agents that keep them. No existing file changes and the store's format epoch is the same; an earlier ORCA ignores the directory, and backups, carryover and SQLite conversion copy it with the rest of the store.
The pre-tool hook's per-session files (`private-execution/tool-hooks`: each open session's hook context and telemetry spool) are transient and are left out of every store copy: backups, carryover and SQLite conversion.

### Added

The Runs board previews recovery for runs that have stopped: which steps need review first, the first way back that is open with the steps it would run again, or why every way back is blocked. An Open recovery link goes to the run's recovery section.

#### agents

- review judges can use your own API key through a secret reference. A secret
  gains an optional `destination` (environment-variable secrets only for now), which pins its value to the one judge endpoint ORCA sends
  it to: only such a pinned secret can be a judge's key, and a pinned secret can never be
  referenced by an agent or MCP server (the config check and session open both refuse it).
  The key is read on the daemon's own machine at each use, after the run owner's secret use
  check, and is never cached, logged or serialized. A judge runs only after the owner opts in
  to plain-language rules (below).
- experimental, off-by-default switches under `review.plainRules.experimental.kinds` let
  the plain-language rule judge also answer tool calls to MCP servers ORCA relays (`mcpCalls`), as a
  one-time allow for a rule naming that server and tool, and give advice on file writes ORCA makes
  itself (`edits`) and on command asks (`commands`) while the person is still asked. Deny and ask rules
  still win, nothing is saved as a standing grant, and each kind needs its own owner grant (`orca auth
  issue --judge-disclosure --judge-disclosure-kind <edits|mcp-calls|commands>`) on top of the owner opt-in
  below. A command is never allowed by the judge: when you are prompted, you approve it.
- plain-language permission rules, **experimental and off by default**, can be switched on by the owner (#701). They stay off, and existing configurations behave as before, until you opt in with `review.plainRules.enabled: true`. Once you also configure a judge on your own API key (`review.plainRules.judge`, Anthropic or an OpenAI-compatible endpoint), grant it disclosure (`orca auth issue --judge-disclosure`) and create its daily budget (`orca judge budget init`, Linux and macOS), a rule written as a sentence can allow a single file read that ORCA performs for the agent. That is the baseline. One extra is separate: if the owner also turns on `review.plainRules.experimental.kinds.mcpCalls` and grants its own disclosure (the experimental kinds entry above), the judge can also allow one eligible call to an MCP server that ORCA relays, once. The judge cannot authorize agent-native reads or searches, edits, or commands. The usual policy still decides those calls; when ORCA prompts for an edit or command, the judge can provide advice only. Nothing is sent when any part of the call's description would contain one of the session's secret values. Written deny and ask rules still decide first, nothing is saved as a standing grant, and a call the judge reviews but does not allow goes to you, with its reason shown on the ask. Not every call reaches the judge. Edits and commands can reach its advice path with the separate opt-ins above, even though they are outside the two allow paths; every other call outside those paths is decided by the usual policy alone. The Config surface's checklist says which step is missing. To turn it off, set `enabled: false`. The judge in the packaged app is not covered by the support matrix. See [docs/plain-language-rules.md](docs/plain-language-rules.md).
- Plain-language permission rules can now be written in the config (#702): `judge: { criterion: "..." }` instead of a `decision`. Once the owner has opted in and configured a judge (above), a rule like this can allow a single file read that ORCA performs for the agent, which the person would otherwise have been asked about. That happens only when no deny or ask rule matches, only for files ORCA checked are inside the workspace and not its own, and only once per call. Every other case, including reads and searches the agent makes itself, is decided by the usual rules.
- Each permission decision in the run log now says what decided it (#702): ORCA's protected files, a rule, the policy's fallthrough, or the shell-command restriction. For a rule it gives where the rule lives (the config, the permission sidecar or ORCA's defaults) and its position there. This applies to an agent's permission asks and to ORCA's file reads and writes for an agent.
- ORCA's `PreToolUse` hook for local Claude agents, **experimental**: opt-in per agent with the
  explicit `nativeToolHook: experimental`, off by default (`nativeToolHook: on` is kept for a
  fully qualified hook and is still refused, so a config that set it earlier stays inactive).
  The #706 support matrix records a scoped Tier A result for this hook only, from a signed
  installed receipt: the pinned adapter and Claude Code below, on Linux x64, with
  `nativeToolHook: experimental`. It is not Tier B (a hook that times out or cannot start is not
  yet shown to fail closed), it makes no claim for the plain-language rule judge, and a command
  routed to your approval prompt still needs your answer. In acceptance runs with a scripted model it puts every
  tool call Claude hooks, including calls Claude
  remembers as "always allowed", through ORCA's rules, so a revoked grant applies to the very
  next call; a hook that fails blocks the call; and ORCA admits a session only with the
  adapter and Claude Code build it was verified with (`@agentclientprotocol/claude-agent-acp`
  0.109.1 with Claude Code 2.1.330 on Linux x64), checked by hashing the image the session's
  runtime process actually runs, once, when the session opens. Not covered: what a shell
  command touches beyond its own text, and sessions on SSH hosts (refused). See
  `docs/agent-hook-coverage.md` (#704).
- with `nativeToolHook: experimental`, a hooked session is held until ORCA has checked the Claude Code or Codex
  it runs: until then ORCA reads and writes no file for it and asks nobody on its behalf, and a
  session that fails the check is refused all of it. A hooked Claude agent's MCP servers are
  run by ORCA and served to Claude Code over the ACP connection, so Claude Code sees each
  server's name but never its command or environment (secrets included). A server starts only
  after the check, and every request to it is checked again when it is sent: a tool call only
  in the session's live turn and only if ORCA's rules allow it then (and again after a server
  had to start), each request within a deadline. A server never sees the variables ORCA
  withholds from the agent, and its errors reach the agent short and redacted. Secrets in the agent's own `env` still reach it as environment variables, through
  one delivery strategy that a key store can later replace (#704).
- the same experimental, not guard-qualified hook for local Codex agents
  (`@agentclientprotocol/codex-acp` 2.9.0 running Codex 0.171.0 on Linux x64), under the
  opt-in `nativeToolHook: experimental`. In acceptance runs with a scripted model, the shell commands,
  patches, MCP tool calls and image reads Codex hooks are checked against ORCA's rules; typed
  stdin to a running command is not. An ORCA deny blocks the call, and so does an ORCA ask, because Codex
  can't pause for a person from a hook. Codex's hosted web search is switched off, since no
  hook can see it. Codex lets a call through when its hook fails, so ORCA refuses to open the
  session unless Codex lists ORCA's hook as trusted and the hook blocks a test call the way
  Codex runs it. That check is made once, when the session opens: Codex lets a call through
  if its hook runner fails later, and nothing re-checks it. ORCA admits the session only once it has found the Codex process the adapter
  started among the agent's own processes and hashed the image it runs against the digest
  pinned for that adapter. Codex stays experimental and has no support tier in this release, because
  of that hook runner limitation. Gemini and pi agents with `nativeToolHook: experimental` are refused. See
  `docs/agent-hook-coverage.md` (#705).
- Gemini CLI 0.70.0 is qualified as an ACP agent without a hook (#705): a CI suite runs ORCA against the real CLI, `docs/agent-hook-coverage.md` lists which of its calls reach ORCA and which it runs on its own, and `orca agents` shows an advisory of the known Gemini settings it can see in an agent's command line and environment (YOLO in a trusted workspace, allowed tools, policy files, the user's own Gemini home) that let calls run without asking ORCA.
- pi (through `pi-acp` 0.0.35, pi 1.6.0) is connectivity tested as an ACP agent without a hook (#705): a CI suite runs ORCA against the real agent, and `orca agents` and `docs/agent-hook-coverage.md` say plainly that pi runs every tool call without asking ORCA, so ORCA's rules and protected files do not apply to it. Run pi only inside an operating-system sandbox.
- GitHub Copilot CLI (`copilot --acp`) is a supported agent at version 1.0.114, as the npm builds for Linux x64 and macOS arm64 (pinned by SHA-256), on this computer. ORCA checks the launch, the executable and Copilot's own profile directory before every session, and refuses saved approvals, trusted folders or unrecognised state in that profile, flags and variables that approve tools up front, a token written into the config or inherited from the daemon's environment, a missing `COPILOT_HOME` or `--no-auto-update`, and any other Copilot build or platform. It never sends Copilot a prompt that starts with a slash command (Copilot runs `/allow-all on` from a prompt), refuses to turn on Copilot's allow-all option or autopilot mode and ends a session that reports either on, and answers Copilot's "Always allow" with "Allow once" so every later call is asked about again. See docs/agents/copilot-cli.md.
- OpenCode 1.19.4 as a supported agent (`opencode acp`), on Linux x64 and macOS arm64. ORCA starts only the exact published build in an isolated OpenCode profile, refuses a launch it cannot isolate, and answers OpenCode's "Always allow" as "Allow once" so every later call is asked again. See `docs/agent-support.md`.
- Cline CLI (`cline --acp`) is a supported agent at version 3.0.75, on this computer (Linux x64 tested). ORCA checks the launch before starting it: the executable's SHA-256 must be the published 3.0.75 build, only `--acp` and its own `--config` directory (holding nothing but Cline's own settings), Cline's sessions in the agent process (`CLINE_SESSION_BACKEND_MODE=local`, not its background hub), auto-update off, no other `CLINE_*` variable, the API key only as a secret, and no Cline hooks, plugins or MCP servers of its own. It refuses any other Cline version at the handshake, gives Cline's permission asks the paths and commands its policy needs (Cline sends neither), keeps Cline's auto-approve option off, rejects Cline sub-agents (whose tools Cline runs without asking), and answers "Always allow" with "Allow once". See docs/agents/cline.md.
- `codexExecGate: experimental`, a separate opt-in route for Codex through ORCA's
  gate in its executor path. It is **refused for every session for now**, before the agent
  starts, with each reason numbered: ORCA's config directory, store or loaded config file inside
  a directory the agent may write (the default layout included), a host that is not Linux x64
  with the system's bubblewrap and `unshare` and no `/etc/codex`, what the closed executor still
  cannot close, and that the route is not wired yet. It cannot be combined with
  `nativeToolHook`, and nothing falls back to running Codex without the gate. No support tier is
  claimed.
- an opted-in Codex session (`nativeToolHook: experimental`) now logs, once admitted,
  the potential host communication endpoints observed from the ORCA daemon at startup: listening
  unix sockets and TCP ports in the daemon's network namespace, and named pipes in the per-user
  runtime, temporary and home directories. Sandbox reachability is not tested. When nothing is
  found where it looked it says "None detected at startup; isolation has not been verified.", and
  it names any part of the check that was incomplete. It runs in the background with a deadline
  and does not delay or block the session. It is a warning only: it does not restrict the agent
  or verify isolation.

#### agents, engine

- Each file read or write that ORCA performs for an agent is now recorded in
  the run before it starts (`agent.fs.authorized`), and its outcome after
  (`agent.fs.completed`). The authorization is synced to disk first; if the event store cannot
  do that, or the record cannot be written, the operation does not start. After the record,
  the permission policy is read again and must still allow the operation, so a deny saved
  meanwhile refuses it. The record names the file by a short path relative to the workspace,
  never the full or resolved path. A write that fails after it may have changed the file is
  recorded as effect-unknown, not as failed, and the agent is told it is not safe to retry as
  if nothing happened. If the daemon stops between the two records, the operation is shown as
  execution-unknown rather than assumed done or repeated.
  The record also says how the file was reached: bound to the file or folder ORCA checked, the
  best-effort way for new files, or a remote host's path as written.

#### agents, engine, store

- an agent can keep a record of every tool call its native pre-tool hook decides (`agents[].diagnostics.toolCalls: keep`, off by default, kept `diagnostics.retainDays` days, 30 by default). The hook hands each record to ORCA through an owner-only spool ORCA creates; ORCA validates every line as untrusted input, stamps the run and session itself, redacts the session's secret values and stores it, marked as reported by the hook, under the store's `diagnostics/tool-calls/`. Recording never changes a hook's answer. Linux and macOS only: on Windows nothing is recorded and the CLI says it is not supported. ORCA's own pre-tool hook records every call it answers, for Claude Code and Codex, once the hook itself is turned on (#704, #705).

#### app

- the workflow editor's validation panel shows capability and secret-reference problems where the step selects them: an MCP server or skill the catalog lacks or the agent may not use, one listed twice, a skill whose content no longer matches its pin, and a catalog MCP server whose secret lives on another host.
- the workflow editor's validation panel is bound to the draft's current revision. A late answer never replaces newer findings; while the daemon is away the panel says `Checking` instead of calling the draft clean, and it validates the draft again on reconnecting, on a different daemon, and when the active configuration changes. Publishing waits for that. The live region speaks only when the draft goes between clean and having errors.
- the workflow editor can dry-run a draft (#183). **Dry run** in the draft bar opens a
  panel where each gate and person-made decision gets a fixture choice. The result shows the
  choices made, the branches never taken, the nodes never reached and what was assumed, and
  the canvas draws the unreached part of the graph until the draft changes. A dry run opened in
  Runs is marked in its header and in every status chip (`running · dry`), and dry runs stay
  out of the Runs list and Attention unless a link opens one.
- the command palette searches event text and artifact contents through the daemon, and each hit opens its run, step or artifact. Against a daemon without `search` the palette keeps searching names only.
- the configuration form can now create, edit and remove catalog skills, catalog
  MCP servers (id and command; arguments stay in raw editing) and secret references, whose
  ids it checks against the rule the daemon names (dotted ids stay in raw editing). A catalog MCP server's environment
  is edited with a secret picker: each variable references one of the configuration's
  secrets, and an existing literal value is never shown, only replaced or removed. Capability
  selections at the workspace and agent scopes offer the catalog's ids (and, for an agent's
  MCP servers, its own inline servers) instead of free text.
- reviewing a configuration change now previews, for each affected agent, which MCP
  servers and skills it gets once applied, against the running configuration, and which
  scope decides each one. `config.get` and `config.set` (under `validateOnly`) report these
  sets as `capabilities`: ids and sources only, never definitions.
- the Runs surface has a **Search** view next to Tree and Board. It searches event text and text artifact contents through the daemon's `search`, across all runs or within the selected run, and each hit opens its step, run or artifact by its canonical link. It says when the daemon cut the scan short, and it is visibly unavailable on a daemon that does not answer `search`. Results belong to one connection: a reconnect, another daemon or another grant clears them, and a late reply from before is dropped. A caller limited to some runs is told to search one run at a time and offered the selected run.
- each run a machine lists on the Machines surface has a console line: its step counts, what it is waiting on, which process holds it and its last activity, read from that machine's daemon (protocol 2.3 or later). A machine that sends no such facts shows none, never zeros.
- the Runs surface has a Board view next to the Tree. It follows the active runs the filter shows, live, with their state, step counts, what each is waiting on (an agent slot included), last activity, owner, and whether the card is live, catching up, reconnecting, not current or finished. Choosing a card opens the run in the tree. The filter bar adds a workflow and a start-time filter.
- the Runs tree reads history a page at a time and offers **Load older runs** until the store has nothing older (by cursor on a 2.8 daemon, by offset on an older one). A page that answers after the filter changed is dropped. A link to a run no page holds yet reads that one run and opens it.
- The run summary has a Recovery section for a run that stopped. It shows how the run could be recovered and why each way is or is not available, lets you mark a step that may have acted outside ORCA to run again or abandon the run there, and starts a checkpoint attempt from a completed step. An unresolved start is kept by the app across navigation, reload and restart and asked again with the same request, so it never starts a second attempt; a reserved attempt is finished by reconciling it, and the attempt a recovery started stays linked until you choose to start a separate one. `admissions.reconcile` takes `kind: "run.recover"` and then refuses any other kind of receipt before doing anything. A step reused by a checkpoint attempt, and a step's effect review, are shown in its detail.
- A pending text correction can be composed before it is replaced: **Add after pending** keeps the pending text and adds the draft after it, **Replace pending** (still the default) sends the draft alone, and either way the card shows the whole payload the next agent will receive with a line diff against the pending correction. **Edit a copy of the current correction** starts the draft from it, and earlier versions read in the same window can be copied into the draft. Nothing is sent, answered or granted until the submit button; submission keeps the one pending correction and the existing stale-version checks.
- the Windows app updates itself (#566). It checks and downloads in the background,
  then installs after 15 minutes without input, or when you close its last window, and only
  when the bundled daemon proves nothing is running and no window holds an unsaved draft. It
  never stops work: a busy app tries again later, and after three days the header highlights
  **Restart to update**. **Turn off automatic updates** in the command palette makes every step
  manual again.
- Plain-language permission rules can be written, edited and removed in the app (#701). The permission panel on the Agents surface has a "Plain-language rules" section after the written grants: write the rule in a sentence, choose read or search, and optionally narrow it to a path inside the workspace. The row says what is missing before Save would be refused. The Config surface lists each agent's plain-language rules in their own group, after the rules that decide in order. A rule allows nothing until the owner opts in and configures a judge, and then only one read that ORCA performs, once.
- first-run setup names a configured `copilot` executable as a Copilot CLI candidate and says what ORCA needs from its profile.
- first-run setup names a configured `cline` executable as a Cline CLI candidate.
- Connect to a daemon on another machine with a saved SSH profile (`user@host`, optional
  port, key file and one jump host). The app runs its own ssh without reading any ssh config,
  pins the server's host key on the first connect (and refuses to re-pin a key that went missing
  until you forget it), and keeps the profile's daemon credential in the system keychain. Every
  connection to the daemon is its own authenticated `ssh -W` stream, so the credential reaches
  the pinned server or nowhere. A changed or missing host key, failed SSH sign-in, missing ssh
  client and a server with no daemon listening each get their own message. `ORCA_DAEMON_URL` and
  `ORCA_DAEMON_TOKEN_FILE` still take precedence.
- SSH profiles sign in on their own. The first connect has ORCA's command line on the
  server issue this computer a credential over the profile's pinned SSH connection and keeps it
  in the system keychain, with no token to copy. A new credential is used only once the daemon
  has accepted it. It is renewed before it expires, a revoked or expired one is replaced once,
  and every replaced credential is revoked on the server and workspace it came from, including
  when the profile is removed. Imported credentials are never replaced. Profiles gain a server
  command (for a managed install's wrapper), a workspace config path and a read-only option, and
  each setup failure says what to do.
- Update a remote server from the connection dialog. For a server reached through an SSH
  profile and installed by the managed server updater, the dialog shows its version, protocol,
  ring, host key and workspace and whether it is older than the app. You enter the server's
  updater and manifest paths once (the server's own report is shown as a hint and must match),
  and the approval holds for that server's host key and workspace only. **Update now** then runs
  that updater over the profile's pinned SSH connection to the app's version, showing its
  output. The app only updates a server that is older than it; the server's updater refuses (new
  `update --expect-current`) if another update moved it after you checked; and the app reports
  "updated" only once the server itself confirms the new version, and a connection lost
  mid-update as unknown. The server's rules apply unchanged: a server running work keeps its
  release and nothing is cancelled, and an update already holding the server's update lock is
  reported as such.
- A Machines surface (`⌘7`) watches several daemons at once: saved SSH profiles you
  choose, and the bundled daemon while another daemon is focused. Each machine shows its
  connection state, waiting gates and permission asks, active runs and agent session slots;
  a machine that drops out keeps its last answer marked stale. One daemon stays focused for
  writes, and **Focus** switches with the usual draft check. Notifications name the machine
  they came from (#882).
- after an in-app update the desktop app carries its workspace's store forward to a new
  store format by itself, only while its daemon provably holds the store's exclusive writer fence
  and the updater handed it that exact store (#897).
- on the Linux `.deb`, once `apt` has upgraded ORCA while it runs, the title bar offers
  **Restart to finish update**: it drains and stops the bundled daemon, hands the workspace store
  to the installed version as the Windows updater does, and starts it, so the new version can
  carry an older-format store forward (#905).

#### app, cli

- Make a reachable Linux machine a managed ORCA server in one step: **Add a
  machine** in the connection dialog, or `orca remote add user@host` from a source checkout.
  It first checks the machine read only and shows the server's host key fingerprints, the
  account and what it will do; nothing is pinned or installed until you confirm exactly that.
  It then installs this version's signed server bundle, the wrappers and the systemd user unit,
  starts the daemon and checks it, and in the app signs in automatically. A re-run verifies and
  repairs instead of reinstalling, keeps the operator's settings, and starts only a release it
  staged and verified for exactly that version. A machine with an unmanaged ORCA installation
  is refused with the inventory guidance. Setup is fenced against a concurrent setup or update;
  a failed run puts the service, link and lingering back as it found them (durably, even if the
  session drops), and nothing is saved or signed in to unless the result matches what was
  confirmed.

#### app, daemon, agents

- **Always allow** and **Always deny** on a permission card now show the exact rule ORCA would save, the agent it is for and a lifetime (1 hour, 1 day, 7 days, 30 days or until removed; 7 days by default) before anything is written. Only **Save rule and allow/deny** saves it. A rule with a lifetime records `expiresAt` in `orca.permissions.json` and stops deciding at that instant without anyone editing the file; the Config surface shows when each rule expires. Protocol 2.8 adds `standing` to `inputs.list` entries, `durationMs` to `inputs.answer`'s `always` (at most 90 days) and `expiresAt` to effective rules in `config.get`. A file holding a timed rule is written as `orca.permissions.json` version 3, which ORCA 0.7.x refuses (it asks instead of allowing) rather than reading the rule as permanent; it goes back to version 1 when no timed rule is left. Saving a rule echoes the preview's `previewRef`, and the daemon refuses with `CONFIG_STALE` if the rule it would write is no longer the one shown.

#### cli

- `orca recovery <runId> [--checkpoint <nodeId>] [--json]` previews how a run could be recovered without changing anything: Resume, New run and Checkpoint attempt, each with why it is or is not available; the steps whose effects are uncertain because they started and did not complete; and, for a failed run, which steps a checkpoint attempt would reuse and which ran after it last time. Approvals and permissions are never carried forward. Starting a checkpoint attempt is not available yet.
- `orca auth issue --judge-disclosure` records the owner's approval that a credential's
  runs may send action evidence to the plain-language rule judge configured under
  `review.plainRules.judge`: that destination, provider and model only. No preset includes it, and
  changing the judge's destination, provider or model needs a new grant (its timeout and daily call
  limit do not). Revoking or expiring the
  credential stops the next send. Nothing is sent unless the owner has also opted in with
  `review.plainRules.enabled: true`.
- `orca store carry-forward` refuses desktop-app-owned workspaces (`APP_OWNED`) (#897).
- `orca diagnostics tool-calls (runs | export <runId> [sessionId] | delete <runId> [sessionId] | prune)`.

#### core, agents, daemon, app

- Permission rules can match a shell command by its words: `command: "git push"` denies or asks for `git push` however it is written (`git -C repo push`, `sudo git push`, `bash -c "git push"`, or as one part of a compound command), and a final `*` covers a family (`npm *`). A command rule can deny or ask, never allow, because a command's words do not prove what it runs. For the same reason ORCA no longer offers, writes or honours a standing "Always allow" for a shell command: each command is answered once, and earlier title-based allows for commands in the permission sidecar are ignored. The "Always deny" review offers wider command rules (`npm run *`, `npm *`) alongside the exact command, and the Config surface shows and edits the new **Command** field. A config holding a command rule must declare `version: 2`, and a permission sidecar holding one is written as version 3, so ORCA 0.7.x refuses them. Once an agent's policy holds a command rule (in the config or saved by "Always deny"), no shell command is allowed automatically for that agent: commands not denied are asked, even if an older title rule or `default: allow` would have allowed them. A config that pairs command rules with `default: allow` or an allow for `kind: execute` (or no kind) is refused; set `default: ask` (or leave it unset) and give each allow rule a kind other than `execute`. The same holds for a call the agent did not classify or whose input carries a command whatever kind it claims, and for every agent whose permission sidecar cannot be read until it is repaired. Policies without command rules behave as before.

#### daemon

- a workflow draft with no active configuration to check against carries one whole-workflow error saying so, rather than looking clean, and a missing start node reports once instead of once more for every node it leaves unreachable. Every rule the panel shows has a fixture draft that produces exactly its row.
- `workflowDrafts.dryRun` runs a dry run of your own draft, at the revision you name,
  with fixtures for agent turns and gate answers, and answers with what it did: the choices made,
  the branches never taken and what was assumed (#183, protocol 2.9). `runs.dryRunReport` reads
  that report again. Dry runs are marked `dryRun` on their rows and left out of `runs.list`
  unless asked for, and one left unfinished by a stopped daemon is cancelled on the next start.
- `search` reads the runs the caller may see, newest first, within a hit limit and a deadline. Only text artifacts are read, secrets are redacted before matching, and artifact hits need `artifacts.read`.
- A delegated step whose task holds a value the run protects (a `sensitive` launch
  input or a secret read for the run) is admitted on the worker with its prompt variable
  protected and each original value sent for redaction (`runs.admit` `sensitiveVars` and
  `protectedValues`, protocol 2.11): encrypted there, and each value redacted on its own from
  the worker's run views, events, logs and served artifact bodies. The worker's support is
  checked again right before every admission; one that cannot take it is refused the step
  before anything is sent. An artifact body sent back redacted is held to the size limit as
  sent, and checked against the size and digest the worker reports for it (`artifacts.get`
  `redacted`) (#363).
- Plain-language permission rules can now be saved from the app as well as written in the config (#701): `permissions.saveJudgedRule` (protocol 2.12) adds one to `orca.permissions.json`, after every hand-written rule. A saved rule must name `read` or `search`, cannot match a command, and keeps its paths inside the workspace. A sidecar holding one is version 4, which earlier releases refuse rather than read the rule as a plain allow. As with config rules, nothing is allowed by it until the owner opts in and configures a judge, and then only one read that ORCA performs, once.
- Delegate a workflow step to another ORCA daemon. An agent with
  `type: orca-daemon`, a `profile` from the new `remotes:` list and a `workflow` runs each of
  its steps as a run of that workflow on the remote daemon, over the same SSH tunnel as the
  app's SSH profiles, with a credential the remote issued. `orca remote enroll <id>` pins the
  remote's host keys and records its workspace and principal once; delegation goes only there.
  Each step's remote run is admitted once, across dropped connections, step retries and
  restarts of this daemon, and shows in that daemon's own run list.
  Remote progress appears on the step, remote gates are asked on the parent and answered back,
  cancelling the parent cancels the remote run (and never starts one), and the remote run's artifacts are brought back
  to the step's deliverables. Refusals that a retry cannot fix fail the step with
  `DELEGATION_REFUSED` and a reason.
- A delegated step can name a git ref. An `orca-daemon` agent's `gitRef` (a
  fully qualified branch or tag, `refs/heads/…` or `refs/tags/…`) is sent with each admission
  (protocol 2.7, listed in `hello.admitFields`, optional `gitRef` on `runs.admit`). The remote
  daemon admits only refs its administrator lists in `workspace.allowedRefs` (none by
  default), checks the ref on its `fetchRemote` (default `origin`) with no prompts and a
  deadline, fetches exactly the object it checked (refusing a ref that moved meanwhile) without
  touching remote-tracking refs, and gives the run its own checkout of that commit (`git-worktree` with
  `isolateRoots`), running no hook, fsmonitor command or filter driver. A remote that cannot
  fails the step with `DELEGATION_REFUSED` and reason `git-ref`.
- A delegated run records where it came from. A daemon that delegates a step
  states its workspace id, the parent run and the step as the remote run's `origin`
  (protocol 2.6: optional `origin` on `runs.admit`, canonical ids only, offered by the remote
  in `hello.admitFields`); the remote shows it on the run. A remote that does not offer it is delegated to without it.
- `orca remote enroll <id>` issues the remote's credential itself when none is
  saved (or with `--issue`): after verifying the remote's host keys it runs the remote's ORCA
  CLI over the same ssh (`auth issue delegate-<workspace id> --preset client`, scoped to the
  workflows this config's agents delegate there), checks the credential, and saves it beside
  the config, readable only by this user. Re-enrolling reuses it; `--issue` rotates it. A
  rotation that fails part way leaves the previous enrollment working. Enrollment checks the
  authority the credential was actually granted, and waits while delegations to the remote are
  in progress. A credential it issued and no longer uses is revoked only on the daemon that
  issued it (found there by its unique label); anything it cannot revoke yet is kept on a
  pending list and retried.
- Delegated steps respect the remote daemon's session cap. A delegating agent
  (`type: orca-daemon`) never holds more sessions open to one remote than that remote's own
  `limits.maxAgentSessions`, as its `hello` reports it; the rest wait with `step.waiting` on
  `agent-slot` and a detail naming the remote. An uncapped remote stays unlimited.

#### engine

- workflow validation (and so activation and the editor) refuses a step that gives its agent a catalog MCP server whose secret reference is bound to a host other than the agent's, instead of the session failing when the step opens it. It names secrets by id only.
- a dry run simulates one exact workflow definition, such as a draft, with
  deterministic fixtures in place of agent turns and gate answers, and reports the choices made,
  the branches never taken and the assumptions behind them (#183). No agent session, workspace,
  secret, Request, work item or plugin effect takes part: planning, program and plugin nodes are
  blocked and named, and the simulated definition can never be selected by a live launch. Its
  runs are tagged `dryRun` in the event log, and nothing real can resume or recover them.
  Starting one from the app comes next.
- scoped MCP servers and skills for agent steps. Define them once in a
  `capabilities` catalog in `orca.config.yaml`, then enable, disable or replace them at the
  workspace, agent, workflow and node scopes. A workflow or node can only turn on what the
  config permits for that agent (`available`). Unknown, duplicate, conflicting and
  ambiguous references, and attempts to widen access, fail before the run starts and name
  the field. The launch preview and the run's launch record list each step's servers and
  skills with the scope that chose them, without commands or secrets. Legacy
  `agents[].mcpServers` keep working unchanged and can now be narrowed per workflow or
  step. Catalog servers and skills (with a content digest) resolve and preview, but are not
  passed to agent sessions yet, so a step that selects one is refused.
- foundations for secret references in agent and MCP server environments.
  Declare where each credential lives in a `secrets` section of `orca.config.yaml` (an
  environment variable or an absolute file path, bound to one host) and write
  `{ secret: <id> }` in `env` instead of the value. The config is checked when it loads:
  unknown secrets, unconfigured hosts and references to a secret bound to another host than
  the agent's are refused, with no fallback to a value found elsewhere. An agent no longer
  inherits an environment variable that a secret on its host is read from. Delivering a
  value to a session needs a server-verified use check that arrives with the rest of #336;
  until then a launch whose steps use a reference is refused before it starts, and a ping
  does not start such an agent.
- catalog MCP servers now reach agent sessions. A step that selects a server
  from `capabilities.mcpServers` gets it only when the run's owner holds a current
  credential with `capabilities.use` whose grant names that server, as defined now, on the
  agent's host (`orca auth issue <principal> --mcp-server <id>@<host>`, or `'*'`; the owner
  preset grants every server), and its command is found on that host. A grant naming a
server covers it only when its command is an absolute, canonical path to an executable that
only root or the agent's account can change; anything else needs `'*'`. The decision is
asked again after a slot wait, right before the agent is given its servers, and before
every prompt, so a revoked grant stops a waiting step and retires a pooled session. Otherwise the step is
  refused before anything starts, naming the step and the server. ORCA never installs a
  server and never tries another host. Skills are still refused until they can be delivered.
- catalog skills now reach agent sessions. A step's selected skills travel in
  its prompts as ACP `resource` blocks with their text inline, read on the daemon's machine
  and hashed over exactly what is sent. They need the run owner's `capabilities` grant
  (`orca auth issue <principal> --skill <id>` pins the content digest; `--skill '*'` and the owner
  preset cover every skill, while `--mcp-server '*'` grants servers only) and an agent that accepts embedded context. Otherwise the step
  is refused, never run without the skill.
- a workflow can let the launcher choose which configured secret a step uses.
  Declare a launch input of `type: secret` and map it to an agent environment variable with
  the step's `secretEnv`. The launcher names the secret by id, and the id is taken from the
  launch record, never from vars a step changes later. Each such step gets an agent process
  of its own, which reads the secret on the agent's host at open under the run owner's grant
  as it is then, so a revoked grant or a rotated value takes effect at the next step. The
  value never enters the prompt, the model or the store. Unknown ids, secrets bound to another
  host, and delegated steps are refused before the run starts.
- optional caps on concurrent agent sessions: `limits.maxAgentSessions` for the
  whole daemon, `agents[].maxSessions` for one agent and `hosts[].maxSessions` for one host.
  Unlimited unless set. A step that would exceed a cap waits before it opens a session, shown
  as blocked with the cap and its use (`waiting for an agent slot: 3 of 3 in use on host
  box-b`) in the timeline and in `orca plan explain`; `hello` and `agents.list` report caps,
  sessions open and queue depth.

#### engine, cli

- `orca recovery start <runId> [--checkpoint <stepRunId|nodeId>]` starts a checkpoint attempt of a failed run and follows it. The attempt is a new run, linked to its source (`run.checkpoint`, `reusedFrom` on each reused step), that reuses the recorded results, artifacts and vars up to the checkpoint and runs on from there. It uses the source's pinned workflow, recorded configuration, launch inputs and workspace. It goes through retry-safe admission, so `--idempotency-key` returns the same attempt instead of starting another. Only one attempt of a run can be unfinished at a time, and the source run's log is never changed. A refusal (`RECOVERY_BLOCKED`) gives the same reasons as the preview. An attempt whose admission was interrupted before it was created keeps the run's workspace until that admission is reconciled (which `orca recovery start` does) or `orca recovery retire <runId> <attemptRunId>` retires it.

#### protocol

- a `search` read method (protocol 2.2) that finds event text and artifact contents and answers with places: a run and the step an event belongs to, or a run, an artifact name and a version.
- protocol 2.3 adds `outcome`, `workflowId`, `workflowVersion`, `createdFrom` and `createdTo` filters and an opt-in `operations` view to `runs.list` and `runs.get`: last sequence and activity, step counts, the lease owner, and host and usage facets that say `unavailable` rather than zero. A shared run follower keeps several runs current from one notification stream, dropping duplicates, healing gaps with a bounded snapshot re-read, and never letting an older snapshot overwrite a newer status.
- protocol 2.8 adds history paging to `runs.list`: an optional `cursor` and a `nextCursor` on the result, a place in the list's order (creation time, then id) rather than a count, so paging back through history is not shifted by runs started meanwhile. Scoped callers page over the runs they can see.

#### protocol, daemon

- Protocol 2.5 adds recovery over the daemon. `runs.recovery` reads how a run could be recovered, `runs.reviewEffect` records a review of a step that may have acted and never finished, and `runs.recover` starts a checkpoint attempt through retry-safe admission and drives it, once per idempotency key. Run views now show `checkpoint` on a run and `reusedFrom`, `reusedChildren` and `effectReview` on a step.

#### release

- a signed prebuilt headless server, `orca-server-X.Y.Z-linux-x64.tar.xz` (bundled CLI, daemon and ACP facade, pinned Node runtime, shipped workflows and templates), with a SHA-256 manifest signed keylessly by the release workflow, from the 0.8 release line on. A final is published only with it; a release candidate gets it shortly after publication. `orca-release.py stage --bundle vX.Y.Z` (and `update --bundle`) verifies the signer and digest before unpacking and stages it with only Python 3 on the server.

#### server updates

- servers can update themselves from their ring on the update feed. Opt in with `autoUpdate` in `deployment.json` and `orca-release.py install-timer`. A systemd user timer stages each offered server bundle while work continues and activates it only when the server is idle (never outside quiet hours). It rolls back automatically if the new daemon fails before admission reopens, never rolls back once admission has reopened, never crosses a store format change, and keeps the last two releases. Operators can stop every server from activating anything, staged releases included, with the feed's servers' stop switch (**Server feed (stop or resume)**), or one server with an `auto-update.stop` file. A staged release is reused only when it was verified from the exact signed files the feed offers now, and the stop, quiet hours and the offer are checked again just before activation.

#### store

- `orca store sqlite convert` converts a workspace's file store into a SQLite store of
  its own beside it (`.orca-sqlite`) and names it in the workspace's existing config, leaving the
  file store exactly as it was. ORCA 0.7.0 and earlier refuse the new store, checked against the
  released v0.7.0 and v0.6.0 in CI. One that was already running keeps the file store, and
  `orca store format` reports anything it writes there afterwards. Refused on Windows (#947) and
  for the desktop app's own workspaces; `orca store sqlite switch` (in place) stays refused (#339).
- ORCA writers (the daemon and CLI commands, `orca store sqlite import` and
  `restore`) now register while they have a store open, so a later change of who owns a store's
  metadata can be refused while any of them is running, idle or not. A store recorded as running
  on SQLite opens only the database it was bound to, and refuses a missing or replaced one
  instead of starting empty. `orca store format` says whether a store's metadata is in files or
  SQLite. `orca store sqlite switch` exists but is refused for now, changing nothing: ORCA 0.7.0
  and earlier never read the store's format marker and do not register, so nothing can make sure
  none of them is still running against the store (#339).

#### update feed

- a server channel for the signed server bundle, from the 0.8 release line on. It has the same rings (`internal`, `preview`, `stable`), rollouts, pause switch and watchdog as the desktop channel. New tokens can be limited to the server channel (`feed-token.js RING --server`). Publishing feeds a release's server bundle before its Windows installers, and a ring's desktops are never offered a version that its servers are not all on.

### Changed

Recovery refusals now say what to do. A checkpoint attempt refused over the daemon includes each reason's operator sentence in its message. Resume of a run whose recorded workflow version, configuration or launch inputs are gone or changed is refused before it starts, naming the reason, with the same error codes as before.

#### agents

- Writes to `orca.permissions.json` no longer take over a lock by its age (#701). Before, a writer that stopped for 30 seconds could lose its lock, resume, and overwrite a newer edit. If ORCA stops in the middle of a write, `orca.permissions.json.lock` now stays, and later writes are refused until you remove it after checking that nothing is writing. Reading the file is not affected.
- A permission rule that allows a tool call now answers the agent with its one-time allow only. When an agent offers no one-time allow, the call is refused (logged as `allow:no-one-time-option`) instead of being answered with the agent's "always allow", which would have made the agent stop asking and kept a later expired or removed rule from ever being checked again. For the same reason a parked permission ask, and one forwarded to an upstream ACP client, now offers only the agent's one-time choices, as the live card already did.
- ORCA's own file executor now follows the permission policy (#703). When an agent reads or writes through ORCA's ACP file callbacks, each call is decided just before the I/O: a denied path is refused even if the agent never asked, and a path the policy asks about is read or written only after a person allows that one operation once. The policy is checked again after the answer, so a deny saved meanwhile still wins. Agents' native tools are unchanged and still need an operating-system boundary.

#### docs

- the Codex IPC caveat is now stated where you opt Codex in to `nativeToolHook:
  experimental`, before you enable it. The hook decides which commands run, not what an allowed
  command connects to on the same machine. ORCA has not verified that Codex's sandbox isolates
  those endpoints. Until now the caveat was stated only in the warning logged after the session
  started.
- the plain-language rule judge and Codex's experimental hook are now described
  separately. Opting Codex in to `nativeToolHook: experimental` does not make the judge available
  there: on the hook route a call ORCA would ask about is blocked, so no ask or judge advice is
  shown, and in Codex's default adapter mode Codex's own review (not ORCA's judge) decides its
  approval requests. ORCA has not verified the judge for Codex in this version.

#### engine

- A step's retry budget (`maxAttempts`, `completion.maxAttempts`) no longer repeats an attempt that may have acted outside ORCA. An agent step that already sent the agent a prompt fails instead of retrying, and waits for `orca recovery review`; a failure before the first prompt is still retried. A plugin node is retried only when its executor reports the attempt did nothing outside ORCA with `failed(code, message, details, true, "none")`, or permits a repeat with `"repeatable"` (which claims nothing about the effect, so the last attempt still waits for review).
- An agent turn's record is synced to durable storage before its prompt is sent, so a crash or power loss cannot hide that a step already prompted its agent. A custom event store without `synchronizeEvent` refuses agent turns.

#### engine, cli

- A step that may have changed the workspace or external systems and never finished (a crash, a lost connection or a broken lease mid-step) is no longer run again on its own. `orca resume` and `orca run` refuse with `EFFECT_REVIEW_REQUIRED`, naming the step, before writing anything; `orca recovery review <runId> <stepRunId> --run-again|--abandon [--note text]` records your decision in the run's log, and resume then runs the step again, or the run ends cancelled. A step paused on purpose (an agent waiting on an answer) resumes as before. `orca recovery` blocks the options that would run an unreviewed step again, and its `--checkpoint` flag is now accepted.

#### integrations

- `custom:jev-eval` repeats an attempt whose request was already sent only when the node sets `repeatable: true`, and an attempt still failing when the budget is spent waits for review; failures before the request is sent are retried as before.

#### store

- Sharing one store between hosts or PID namespaces over a shared volume is
  documented as unsupported (`docs/storage/file-locks.md`). A lock whose owner token
  records a different hostname is never reclaimed, whatever its age: contenders wait and
  fail with `STORE_LOCK_TIMEOUT`, and a test holds that in place. This does not detect
  two hosts or containers that share a hostname, and does not make a shared store safe.

### Fixed

Following a run no longer re-reads it for a gap that is not there when agent output that was still being gathered arrives just after a snapshot.

#### agents

- On Linux, if ORCA stops in the middle of writing `orca.permissions.json`, the lock it leaves is now cleared automatically by the next write once the process that took it is no longer running in the same process namespace (#701). This applies only in a workspace private to your user (not writable by group or others). A writer that is only slow keeps its lock. Locks that cannot be attributed this way, locks in shared directories, and any lock on macOS or Windows still need removing by hand.
- When an agent asks ORCA to read or write a file on the local machine, ORCA now
  follows links in the path first. A link inside the workspace that leads outside it is
  refused, even when its target does not exist yet. A link to another file in the workspace
  is held to the rules for that file as well as the rules for the link (the stricter answer
  wins), and the read or write goes to the file the link reaches. A workspace opened through
  a linked directory still matches its own rules. Remote hosts are unchanged.
  On the local machine the read or write is also tied to the file ORCA checked: if it is
  replaced, turned into a link, or is not an ordinary file (a folder, a pipe, a device), the
  operation is refused. On Linux a new file whose folder already exists is created only inside
  the folder ORCA checked. Other new files (ones that need new folders, and any new file on
  macOS and Windows) are created on a best-effort basis: each folder is checked just before ORCA
  creates anything in it, but a change in that instant may go unnoticed, and if one is noticed
  afterwards the outcome is recorded as unknown. Remote (SSH) hosts keep their earlier behavior.
- An agent reading a file that does not exist through ORCA's ACP file callback now gets "Resource not found" instead of a generic internal error, so agents that check for a file by reading it (Gemini CLI among them) can create new files. Only a file the host positively reports as absent (a local open that finds nothing, or the SFTP server's own no-such-file status) is answered that way; a failed SSH connection or any other read error is still reported as an error. The answer comes only after the permission policy allows the read, so a refused path still reveals nothing about whether it exists.
- ORCA's protected-path check now judges a write through a link whose target does not exist yet by where the link leads, judges a delete or rename by the directory entry itself, and treats a path it cannot resolve for any reason other than absence (a loop of links, no permission) as protected. Before, a link in the workspace pointing at ORCA's not-yet-created permission sidecar was taken as a new workspace file, so a default-allowed edit could create the sidecar (#706).
- A Gemini CLI permission ask for an MCP tool names its server and tool only in
  the call's `_meta`, which the agent writes and ORCA cannot verify. ORCA now treats that
  as a claim: operator deny and ask rules written as `server: tool` apply to it (as do
  rules on Gemini's own `tool(args)` title), but no allow rule, default or "always" grant
  decides such a call. It is asked each time unless a rule denies it, so a grant can no
  longer reach the same tool name on another server. An "always deny" for it is saved as
  `server: tool`. Grants recorded earlier from Gemini's MCP titles stop allowing.
  Matching by the claimed `server: tool` only ever adds a restriction: such a call is decided
  by its own title and by the claim, and the stricter answer stands, so an ask matched by the
  claim never shadows a deny the title meets.
- With the experimental Codex tool hook on the pinned Codex (0.171.0 through its
  ACP adapter 2.9.0, on Linux), a failure of ORCA's own hook program no longer lets the call
  run. A crash, a kill, a hang past 25 seconds, a missing runtime, or an answer that is not
  exactly ORCA's allow or block now blocks the call. The hook still runs under Codex's own
  hook runner, which lets a call through if that runner fails. A session opens only after ORCA
  has checked that this protection blocks on that install. Codex's support tier is unchanged.

#### cli

- `orca auth revoke <id>` and `orca auth rotate <id>` no longer fail with "Unknown option"
  when the credential id starts with a dash. New credential ids never start with one, and an id
  issued earlier that does is accepted as typed. In the rare case that such an id is exactly the
  name of an `orca` option (for example `--expires-at`), put `--` before it:
  `orca auth revoke -- <id>`.

#### daemon

- a delegated run whose git ref moved between admission and creation now fails at once. Before, it kept reconciling until the step timed out. The remote ends the admission with `GIT_REF_MOVED` (final under that key), and the delegating step fails with `DELEGATION_REFUSED`, reason `git-ref`.

#### store

- `orca store sqlite restore` into a store on SQLite now refuses a backup of
  another store's database, or of one bound to no store, before anything is replaced (#339).
- writing a very large batch of documents to a file-backed collection (tens of
  thousands at once) no longer fails with "Maximum call stack size exceeded"; found by the
  large-scale store benchmark (#341).

## 0.7.1 - 2026-11-22

### Store format

Stores now record their format and the ORCA version that last wrote them in
`store-format.json`. The store epoch stays `operator-journals-v4`, so upgrading from 0.7.0
needs nothing: a 0.7.0 store (same format, no marker yet) is stamped on first open with
nothing else changed, and builds before 0.7.1 ignore the marker.

Ordinary startup never converts a store. A store written in an older format is refused
(`STORE_FORMAT` / `CARRYOVER_REQUIRED`) without being changed; no 0.7.x store is in an older
format. Converting one takes `orca store carry-forward`, run once offline with every other
ORCA stopped. In this build it refuses on Windows
(`BACKUPS_UNSAFE`, before any copy), and the Ubuntu desktop `.deb` does not ship the CLI.
The command refuses unless no run lease is live, a whole-store copy into `format-backups/`
matches byte for byte, the store did not change during the copy, and every run log,
collection and plan journal reads under the new build; only then is the backup published
(the newest two verified backups are kept) and the format stamped. A store written by a newer
format, or older than the previous release's, is refused without being changed.

### Added

#### app

- Groundwork for connecting to a daemon one protocol major behind: the app can show a bar saying the daemon is a version behind and that newer features are off until it is updated. This build opens no such window (see Protocol 2.1 below); it connects to existing 2.0 daemons as before.
- the Linux `.deb` says when a newer release is out. About 15 seconds after start
  and every six hours it reads the public release list and, when a newer stable release has
  a `.deb` for the machine, shows a notice in the title bar with the release page and the
  `apt` command. It never downloads or installs anything, an offline or failed check is
  silent, prereleases are offered only with `ORCA_UPDATE_PRERELEASE=1` as on Windows, and
  `ORCA_UPDATE_CHECK=0` turns the check off.
- Windows arm64 installs get updates. Finals now attach the signed arm64 installer beside
  x64, and the desktop feed offers arm64 only for a release whose exact signed arm64
  installer passed automatic native acceptance on a Windows arm64 machine (signature,
  install, ARM64 binary, app reaches its bundled daemon). x64 feeding is unchanged. 0.7.1 is
  the first final with a signed arm64 installer, so its acceptance is a fresh install of
  those exact bytes; later verified arm64 releases can be accepted as upgrades over an
  accepted 0.7.1. Windows users with a workspace from 0.6.0 should keep that workspace and the
  matching 0.6.0 installer until a supported migration exists: 0.7.1 cannot open that older
  store directly, and the Windows converter (`orca store carry-forward`) refuses.

#### cli

- `orca store format` shows a store's recorded format; `orca store carry-forward`
  converts an older-format store once, offline, after a verified backup and read check (#566).
  It refuses on Windows in this build (`BACKUPS_UNSAFE`), and the Ubuntu desktop `.deb` does
  not include the CLI.

#### protocol

- Protocol 2.1. `hello` negotiates across a one-release compatibility window: a client may offer a `fallback` version from the previous major, and the daemon answers in the highest protocol both sides share. A daemon accepts the current and previous major once a release opens a window; N-2 is refused with a message naming what the daemon accepts. 2.x opens no window, so 1.10 peers stay refused, but a 2.1 daemon is the first that a future 3.0 app can fall back to. Clients offer the oldest minor they need (2.0), so an updated 2.1 desktop still connects to shipped 2.0 daemons.

#### store

- every store open checks the store format marker and refuses a store from a newer
  ORCA or an older format, without changing it (#566).

### Changed

#### agents

- ACP client SDK `@agentclientprotocol/sdk` 1.8.0 → 2.8.0, keeping the patch that leaves peer payloads out of SDK stderr diagnostics.
- SSH hosts read and write files over one persistent SFTP session per host instead of an `ssh` process per call, which makes artifact pickup from remote agents much faster. A session that drops is re-established once; a host without the SFTP subsystem falls back to the per-command path.

### Fixed

#### plan

- the critical path no longer counts overlapping work in full. Along a
  later-phase dependency (`other#build`) the first half of the dependent overlaps the
  upstream item, an item already underway counts half its estimate, and a dependency already satisfied
  (a produced stage) no longer counts toward the path at all (#108).

## 0.7.0 - 2026-11-21

### Store format

**Supported downloads.** Two installs are supported: the Windows 11 x64 installer,
code-signed by **Casey Schadewitz**, and the Ubuntu 24.04 Desktop amd64 `.deb`. A final
release attaches only those two. A release candidate's page instead carries the ordinary
build output, and its Windows installers are **unsigned**: don't install them. On a release
candidate, use the signed Windows installer only when it is separately attached or supplied
to you with its SHA-256, and verified as below. None of the other Windows, Linux or macOS
files on a candidate's page is signed, validated or supported. Before running a Windows
installer, check that its SHA-256 matches the one listed beside it on the release page (or
the one supplied with it) and that **Properties → Digital Signatures** shows a valid
signature from exactly Casey Schadewitz. If SmartScreen warns, choose **More info**, and
choose **Run anyway** only when the publisher reads exactly Casey Schadewitz and both checks
passed; stop at any other SmartScreen screen and at any browser or antivirus warning, and
report what it said. Windows arm64, Linux arm64, the Linux `.tar.gz` and AppImage, and macOS
are not supported in this release. The macOS builds use the new bundle ID
`com.schadewitz.orca` (was `dev.orca.desktop`), so OS permissions, notifications and
Keychain access do not carry over; upgrading an existing Mac install is not a validated
path, and no Mac acceptance is claimed.

**Upgrading from 0.6.0.** 0.6.0 shipped store epoch `ownership-fences-v1`, protocol 1.8
and capabilities `runs.read`, `runs.control`, `runs.subscribe`, `plan.read` and
`plan.write`. This release carries store epoch `operator-journals-v4` and protocol 2.0, and
adds the release capabilities `workflows.validateInputs` and `inputs.live`. The epochs and
protocol versions the notes below name on the way (`protected-execution-v2`,
`config-generations-v3`, protocol 1.9 and 1.10) were never released. They are steps
inside this one upgrade, not versions any release shipped. A 0.6.0 desktop app or
daemon cannot talk to a 2.0 daemon or app, so upgrade both together. This release's managed
updater refuses activation and recovery across the epoch change; direct CLI or daemon
startup does not enforce it. Upgrading an installed 0.6.0 across this epoch, by the 0.6.0
updater or manually, has not been verified on installed builds. Opening an existing store
with this release writes to it, even for read-only commands. Before the upgrade, keep a complete, consistent backup of the store,
protected material and keys with the 0.6.0 binary. Rolling back means restoring that
backup; reinstalling 0.6.0 over an upgraded store is not supported.

The intermediate (never released) epoch `config-generations-v3` introduced this. New protected
configuration-generation records and generation-bound run/admission metadata require a
runtime that understands those bindings. Existing protected-execution-v2 encryption,
keys and records remain intact; this is not a plaintext migration or key rotation.

The managed Debian updater refuses automatic activation/rollback when release metadata
has different store epochs. Direct daemon/CLI startup does not enforce that epoch;
manual rollback to an older binary is not guaranteed to refuse the store and is not a
supported migration. Retain a complete pre-upgrade store backup, including protected
material and keys, with its matching binary. Custom executable plugin registrations
can prevent generation restoration after an engine-process restart; see #394–396.

Generation snapshots now embed their workflow definitions without pinning unlaunched
workflows. Older binaries that ignore those definitions cannot restore a generation when
any catalog workflow lacks a pin, even if both builds report `config-generations-v3`.
Snapshot compatibility is one-way; an equal epoch does not make binary-only rollback safe.

`run.created.provenance` may now include an optional `itemWorkflow` choice with its effective
dispatch default and source. Individual workflow nodes may pin a different child workflow.
The field is additive: existing run records need no migration and simply lack this detail.

Opted-in plugin generations add private versioned restoration descriptors to the
existing protected execution records. Public events and provenance do not expose
the descriptor data. Existing behavior-bearing records are not automatically
migrated; older installations do not gain plugin restoration merely by reading
the same store epoch. Keep a compatible installation and valid protected records
for recovery, or finish unsupported work in its original engine process.

New inactive standing-grant writes use rule version 2 with `expiresAt: null`,
and protected standing approvals use versions 2 or 3. Readers must support these
encodings; older binaries may refuse affected typed sidecars or scoped-grant
material after a downgrade. Existing finite grants are neither migrated nor
extended. Preserve the matching protected approvals and key material; rewriting an
until-revoked grant as a legacy finite grant is not a compatibility mechanism.

An inactive, explicitly versioned permission-sidecar v2 schema retains the legacy
agent map and adds reviewed typed rule records at the existing sidecar path. Normal
operation remains on v1: typed persistence has no production registration, and no
existing sidecar is migrated, repaired or converted by this feature.

Future explicit opt-in requires durable managed enrollment and an accepted compatible
writer/runtime floor. Enrolled workspaces must refuse incompatible binaries and
managed update, rollback, root restoration, retarget and enrollment reset until those
paths have separate reviewed support. Unknown or damaged typed state stays closed;
legacy fallback cannot restore standing authority. Refs #702/#699.

Establish `operator-journals-v4` and protocol 2.0 for operator, admission, continuation and
revision integration. Closed protocol 1.10 capability/event schemas cannot consume the new
wire contract, including `revision.recorded`; upgrade clients and daemons together.
Optional feature methods remain provider- and authority-gated, not globally required.

The managed updater refuses activation/recovery across store epochs. Direct CLI/daemon
startup does not enforce the release marker, and direct in-place downgrade is unsupported.
Before upgrade, stop all writers and retain a complete, consistent backup of both stores,
protected payloads, all journals and associated state with its matching old binary and
toolchain. Rollback requires restoring that complete pre-upgrade backup; switching binaries
cannot undo new writes. Old full-schema readers reject valid unknown events, while filtered
reads may bypass them, so a successful read does not prove downgrade safety. See
`docs/UPDATING.md` for the migration and recovery boundary.

### Added

Add the inbound MCP operator adapter with authenticated stdio/Streamable HTTP entry points,
allowlisted bounded read projections and guarded lifecycle tools. It is for **single-owner
use only**: one owner operating their own daemon. Missing- and invalid-credential refusal
is source-tested only and has not been live-passed (#392). Scoped access for other users or
agents (#598) has not been passed and is not offered.

Add durable continuation admission for supported sealed root decision boundaries,
with authenticated HTTP/WebSocket receipts, current-authority leased attachment,
bounded restart discovery, conservative ambiguous-execution refusal and read-only
durability verification. Child/live/agent-boundary and MCP mutation composition
remain unsupported in this first slice; protocol 2.0 and operator-journals-v4
require coordinated upgrades and complete matching-store rollback.

Add the shared protected retry journal and Request/direct admission services for
client idempotency keys, including durable reservation, bounded contention,
quota refusal and original-work reconciliation. Writable, token-authenticated
daemons with admission retry configured expose `runs.admit`, `admissions.get`
and `admissions.reconcile` to authorized callers with `runs.start` authority;
`runs.start` uses the same durable admission path when configured.

Palette admission intents now persist encrypted before dispatch, recover after app restart, and require explicit confirmation before abandoning an intent for separate work. Authenticated principal/workspace guards prevent retries crossing scopes; unavailable secure storage fails closed.

- Prepare explicit human revision contracts, fenced service and delivery accounting,
  authenticated adapter helpers and a correction card for the coordinated runtime
  integration. Production capability remains gated on the shared retry and ownership
  wiring; ordinary answer notes remain rationale only.

ACP session callers can require context loading with `requireContextRecovery: true` and a nonempty `resumeSessionId`. Unsupported, failed or timed-out loads stop and clean up the owned connection instead of opening a fresh session. This opt-in checks protocol load success; native context verification and durable approval continuation remain separate work under #357.

- Add candidate-bound Mac approval/defer app routing and a gated native ZIP handoff lifecycle; production installation remains unavailable pending complete recovery ownership and signed Mac acceptance.

Add an authenticated runtime idle fence and concrete managed-target Mac admission leases. Active execution, callbacks, renewal and queued admission/recovery work defer acquisition; uncertain results retain ownership. Mac installation and recovery activation remain disabled.

Add internal Mac update guard foundations: nonce-scoped document leases and authenticated
owned-daemon capture. Mac update installation remains disabled, and missing authoritative
attached-execution/callback idle proof blocks admission readiness.

Bind internal Mac update draft leases to Electron window/document lifecycle and the
sandboxed preload. Native interaction and new-window creation remain guarded until
scoped release; Mac installation and daemon admission readiness remain disabled.

Added an internal, disabled recovery inventory and manifest validator for explicitly supplied owned roots, with bounded read-only observations and synthetic protected-state round-trip checks. This does not enable production backup, restore or execution recovery.

Mounted the disabled native diagnostics initializer and enum-only startup observer, and exposed an exact owned-child updater stop receipt with a sealed local restart-admission fence. Production updating/capture and complete-state restore remain gated.

Add local deterministic ESM plugin release candidate production with dependency graph checks and installed verifier/bootstrap coverage. Candidate digests remain unapproved; independent release approval and startup pin delivery are still required for supported custom-plugin recovery.

Added opt-in production bootstrap verification and frozen per-plugin identity mounting for independently pinned closed-bundle release evidence, with exact composition, runtime, identity and byte checks. Trusted attestation production/pin delivery remains a deployment requirement; unsupported plugins continue to refuse restoration.

- Add an authenticated trusted-only installed-plugin serve adapter and an unapproved provider-free M10 candidate/independent launcher preparation for parent-owned restart acceptance.

Opt-in `git-worktree` root isolation on built-in local Linux hosts, with frozen base commits, retained ownership receipts and fail-closed provisioning recovery. Defaults, WorkItem workspaces and child inheritance remain unchanged.

Add disabled, explicitly opted-in diagnostic recovery storage and exact-content preview/local-save controls, with bounded encrypted checkpoints, honest cleanup/unknown outcomes and separately authorized Save again. Production capture and native acceptance remain gated.

- Prepare an independent read-only maintenance MCP package with four closed tools,
  bounded typed health/log projections and synthetic source tests. Production sources
  explicitly remain unavailable; service supervision, credentials, tunnel activation
  and platform access acceptance remain future work (#483).

Prepare opt-in fixed Linux maintenance health and same-user structured observation readers,
bounded source acquisition, and inactive independent launcher/tunnel templates. Unresolved
service identities still fail closed; activation and actual-client acceptance remain pending.

Add a versioned advisory daemon-machine resource contract, deterministic shared
fixtures, bounded on-demand Linux collector and caller-authorized workstream
summary seam. Authenticated API/MCP and UI consumers remain separate work.

Add an opt-in, fixture-tested authenticated daemon/MCP resource-read contract using the shared host snapshot. The proposed host telemetry grant is separate from caller-visible workstream authority and excluded from every preset; production collectors and grants remain unmounted pending policy review and integration.

Added disabled Mac update drain coordination and durable closed replacement recovery
policy, retaining exact approval/target/token and preserving protected-state plus
matching-binary generations when newer writes prevent automatic rollback. Production
activation still requires native writer, recovery and signed lifecycle acceptance.

Added inactive typed policy evaluation and review-registration seams for scoped tool decisions. Existing ACP permission behavior and production defaults are unchanged.

Prepare a default-off Linux typed-workspace owner with durable enrollment intent,
canonical persistence handoff and managed launch/recovery refusals. Add a separate
daemon/CLI/ACP lifetime exclusion mechanism; production activation remains unavailable
pending the stable trusted bridge, complete launch ownership proof and accepted builds.
The exclusion is already enforced: CLI configuration loading and update bootstrap refuse
a workspace beneath a `.orca-typed-workspace` marker. No shipped command creates one.

Prepare shared owner-bound typed store identity and protected scoped approval records,
with current credential/lease checks and safe stored-rule projections. Runtime
composition remains unavailable pending actual qualified captures and integration gates.
Approval events from that inactive path redact their metadata in public events and
notifications while retaining the original encrypted payloads.

Added inactive, owner-injected scoped permission choices in the existing approval card,
with separate one-time answers and reviewed rule saves, safe decision projections,
and conservative stale/uncertain recovery. No production registration or policy defaults change.

Add an inactive Linux disposable-file read acceptance capability with retained descriptor ownership, strict policy/judge/fence composition, and adversarial source tests. No production tool registration or installed-provider coverage is enabled.

- Prepare a default-off Linux owner-local capture bridge over the bounded owned-read
  service, protected facts and original live callback. Unqualified Save/human execution
  remain refused; disposable tests cover delivery, lost acknowledgement and revocation.
- Within that default-off bridge, bind human verdict/permit completion to the actual
  original callback's ephemeral delivery capability, retaining separate Save/answer
  actions and fail-closed installed gates.
- Await settled original delivery before refreshed policy evaluation, preserving
  terminal refusal when the final lease acknowledgement is lost.
- Retain original human eligibility when bound required-review completion requests
  a person, while keeping rule-allow completions ineligible for human attribution.

Add an inactive, bounded Linux owned-file read service with stable resource identity,
private trusted capture/dispatch facade, per-invocation replay protection and actual
read conformance tests. Local emitted-build evidence stays explicitly unqualified;
production activation and stored-rule Save remain gated.

#### agents

- Bound ACP permission callbacks to their original turn and invocation;
  cancellation, timeout and transport loss expire late answers. Explicit session loading
  checks agent capability and reports fresh-session fallbacks.

#### agents/daemon

- Added inactive typed permission sidecar v2 persistence and exact
  read/receipt contracts, with original-principal grant rechecks and disposable-store
  failure/restart tests. Trusted owner injection is required; managed compatibility
  enforcement and production activation remain incomplete. Refs #702/#699.

#### app

- Add an app icon, the ORCA mark (a bracketed hexagon around a fin on a teal
  waterline), to the macOS, Windows and Linux builds. The mark and icon SVGs ship in
  `@orca/design` under `brand/`.
- Structured configuration forms are now available in Config, with review
  before saving and a separate, guarded Apply action. Drafts survive navigation;
  stale or unacknowledged writes retain edits, and restart requirements remain
  explicit.
- The object header shortens a trail that does not fit. Its middle folds into a
  `…` control, nearest the root first, down to `request ▸ … ▸ run ▸ step`; then the run
  folds too, `request ▸ … ▸ step`; only then is the current crumb's name cut at its end. The
  first crumb and the current one never fold, and type labels, id tokens and versions are
  never cut. Fit is measured, so a wide window still shows the whole chain, and the Plan mode
  control and the Workflows header actions keep their width. `…` opens a menu of the hidden
  crumbs, each with its type, name and token, and choosing one goes where that crumb would
  have. It is a button in the tab order, and its accessible name lists the levels it holds
  in order, so a screen reader still hears the whole chain.
- Native first-run project review and separate empty-workspace preparation,
  authenticated owned-daemon connection, and a fixed agent-free launch smoke check.
  Startup without an explicit target or verified selection opens disconnected for setup.
  Unknown Windows ownership remains blocked; native acceptance is still required.
- Open guided launch from Config or the palette, review a configured prepared
  checkout and typed inputs, confirm permission policy, and restore or recover exact
  protected launch intents. New work requires explicit abandonment; beta provisioning
  and native acceptance remain separate.
- Add explicit native pre-signing build identity and trusted signed Mac
  candidate validation with bounded DMG/ZIP containment. Desktop packaging stages
  native addons for every configured Mac architecture; ordinary Mac packaging stays unsigned.
- The workflow viewer, the workflow editor and the plan's dependency graph have
  view controls in the canvas's corner: zoom out and in, the zoom level (press it for
  100%), zoom to fit, a top-to-bottom / left-to-right layout toggle and a minimap of the
  whole graph you can click or drag to move the view. ⌘/Ctrl with the wheel, or a
  trackpad pinch, zooms about the pointer. The direction and the minimap are remembered
  per person and per canvas; they never change the workflow file or its saved layout.
- A visual workflow editor. Edit opens a draft of the workflow on a canvas, with a
  node palette, an outline, an inspector and a validation panel that is always present. Drag
  nodes from the palette onto the canvas or an edge, drag nodes to arrange them, drag from a
  port to connect, undo and redo, then review the YAML diff and publish a new version. Every
  gesture has a keyboard path in the new `workflow-edit` scope.
- A Workflows surface in the sidebar (⌘4): every registered workflow with its version,
  size and draft state, opening into the viewer or straight into the editor
  (`orca://workflow/<id>?edit`). Agents and Config move to ⌘5 and ⌘6.
- Integrate authenticated daemon switching, persistent workspace/boot identity
  and connection epochs, plus connected live-permission invalidation. Correct connection
  error reporting, epoch synchronization and bundled endpoint handling.
- Compose candidate-specific Mac approval/download sessions with reviewed window
  and runtime guards; wait for preparation settlement before candidate cleanup and
  retain evidence on unknown release. Native installation and full recovery remain gated.
- Add disabled main-only Mac candidate binding, process-local approval plumbing
  and bounded owned-download verification against the existing delivery-v1 manifest.
  Production offers, approval IPC, installation and recovery remain disabled pending
  trust/delivery policy, native verification and signed Mac acceptance (#387).
- Add disabled Mac owned-stop and coherent replacement-startup verification,
  backed by fresh disposable daemon fixtures. Verification leaves admission closed;
  production activation, native acceptance and full protected-state recovery remain
  separate gates (#387).
- Add an internal Mac update approval coordinator with candidate-bound consent,
  defer and owned guard handling, and fail-closed unknown outcomes. Production Mac updating
  remains unavailable pending native, trust, identity and complete-state recovery adapters.
- Isolated Mac updater rehearsal combines candidate approval/download,
  window/preload ownership and authenticated runtime admission with reviewed owned-stop
  and fresh replacement verification. The terminal startup result stays verified-closed;
  production updates, signed native installation and complete-state recovery remain disabled.
- Prepare architecture-specific native diagnostics resources and reject missing
  or stale Mac packaging inputs. Capture remains disabled pending native acceptance.
- Add explicit same-boot orphan reconciliation for new, kernel-fenced
  first-run generations, distinguish surviving owned and unknown writers, and
  recover interrupted saved-configuration binding after verified quiescence.
  Preserve retained evidence/work and require explicit continuation after recovery;
  legacy unfenced attempts and native acceptance remain separate gates.
- Add a durable closed update window, verified fixed-path state/binary backups,
  and resumable same-boot restoration. Preserve failed-candidate evidence and refuse
  reopening until validation or full restoration succeeds. Native installation remains
  disabled pending complete owner wiring and real-Mac verification (#387, #571).

#### app/daemon

- Author configured prompt templates through an authorized catalog,
  exact-source review and Save, fixture-only previews, strict-pack variants and reviewed
  workflow instruction assignments. Apply saved assets separately; admitted runs retain
  captured instruction digests. Configuration reference selectors and explicit source
  reconciliation preserve comments, unrelated fields and retained drafts. Desktop IPC
  registration remains in the pinned integration-owner handoff.

#### build

- Manual Desktop packaging can select Windows/Linux together and route Linux
  jobs to a selected self-hosted runner, while release calls retain the full existing platform matrix.

#### cli

- Fence participating writers before initialization and support authenticated,
  read-only replacement inspection without permission resets, credential rotation,
  first-run claim adoption or automatic continuation recovery.

#### daemon

- Workflow drafts: `workflowDrafts.get`, `open`, `apply`, `undo`, `redo`, `review`,
  `publish` and `discard`. A draft is kept beside the workflow in `.drafts/`, edited through
  revision-checked semantic operations on the comment-preserving YAML, validated against the
  active generation, and published by reviewed bytes, a version bump and a generation Apply.
  Dragged positions are layout metadata in `.layout/`, never in the workflow file.
- Authentication and authorization on `/rpc` and `/socket`. Bearer credentials
  (`orca1.<id>.<secret>`, hash-only on disk) with expiry, rotation and revocation; a local
  bootstrap token file for same-user clients; a deny-by-default permission matrix over every
  method; per-principal resource scopes that filter lists, hide other principals' runs,
  artifacts, gates and notifications behind the same not-found a missing id gets; a separate
  grant for standing permission rules; socket credentials re-checked per message,
  notification and interval, closing with `4401` on revocation or expiry; and a JSON-lines
  security audit log. Scope isolation between principals is offline-tested; scoped access for
other users or agents is not offered (#598). `docs/daemon-security.md` has the matrix, deployment and migration.

- Extend authenticated runtime maintenance with owner-bound drain and
  defer actions. Close new workflow/run/request admissions while allowing existing
  work and answers to finish, and require empty activity plus a complete unfinished
  run inventory before sealing the idle fence. Native installation remains disabled.

#### engine

- Added owner-local live permission decision primitives with exact identities,
  actor attribution and ordered standing-rule writes, integrated with daemon authority
  checks and connected app permission-card invalidation.

#### engine/cli

- Plugins can opt in to versioned restoration of custom executors
  from bounded, validated non-secret inputs in a recorded generation. Recovery
  constructs an isolated registry after trusted installed-code/dependency identity
  verification, and refuses unverified, unavailable or incompatible plugins.
  Host/workspace/plan/input callbacks and mixed legacy compositions
  remain unsupported across engine-process restarts.

#### engine/daemon

- Integrate Request admission, configuration generations and live
  permission callbacks under protocol 1.10. CLI/ACP submissions use explicit current
  authority. Explicit same-principal resume can renew revoked execution attachment without
  reviving old tool decisions.
- Add durable Request admission with protected inputs, stable recovery
  IDs and ownership before execution. Daemon and configured CLI/ACP submissions use the
  integrated generation provider. Admission list/inspect/reconcile are available through
  token-mode daemon RPC and local CLI/ACP commands; local reconciliation returns a receipt
  without implicitly starting execution. No app recovery form is supplied.
- Add integrated configuration generations, launch provenance and
  explicit apply. Saved revisions remain distinct from active generations and pinned
  workflow bodies remain immutable. Custom executable plugin registrations bind the
  entire generation to its original engine bootstrap, including workflows that never
  use them; restarting that engine process can prevent restoration. No-op/declarative
  plugins retain conditional restart compatibility. Cross-process custom-plugin
  restoration is tracked in #394–396. Boot preserves unrelated recovery after unused workflow
  edits, configured literal redaction distinguishes ordinary arguments from credentials,
  and restoration checks reject incompatible executable plugins in both directions.

#### integrations

- Add a bounded JEV restoration adapter with pinned defaults,
  compatibility refusals and current credential binding checks behind an explicitly
  provisional injected interface. The shipped plugin remains non-restorable across
  process restarts until the shared restoration substrate is integrated (#394).

#### protocol

- Add inactive coverage and decision projection helpers with approved opaque
  references, explicit lifecycle uncertainty and separate recording, delivery, dispatch
  and effect observations. Production surface wiring and privacy acceptance remain separate.

#### runtime

- Integrate builtin validation, typed launch preflight and revision guards,
  token-authenticated CLI/app/updater clients, exact pre-execution run ownership and
  lease-validated standing permissions. Keep sensitive execution inputs and replay payloads
  in owner-only storage with sanitized public event/read/log projections.

#### tests

- Add a separate candidate-only Linux owned-read trace verifier with
  retained physical bindings, descriptor/inode reconstruction, valid-action
  refusal observations and controlled negative executions. No accepting
  qualification, coverage upgrade or production registration is introduced.

### Changed

The inactive owned-read composition can reserve its initial approval intent before
the human wait, then obtain a fresh bounded action only after the final original
acknowledgement. Historical previews remain non-executable; Save and denial do not
read the resource. Cancellation, current authority checks and owned cleanup remain
mandatory. This does not enable a production guard or provider callback recovery.

#### agents/engine/integrations

- The Agent Client Protocol SDK is updated from 1.4.0 to
  1.8.0.

#### app

- Adopt the approved macOS bundle ID `com.schadewitz.orca`, retaining the
  Windows packaging identity for existing NSIS upgrades. App names and data paths
  stay unchanged; signing remains disabled. Existing Mac permission and Keychain
  continuity requires native validation before distribution; no data migration is included.
- Upgrade electron-builder to 26.18.0 and Vite to 8.3.5. The upgrade was
  reviewed against production dependency, archive/blockmap and renderer compatibility
  checks; application runtime source is unchanged.
- The disabled crash-diagnostics flow prepares current or recovered reports
  for explicit local export, with a separate destination picker and Save. Report
  contents stay in main until saved; the in-app viewer is removed. Production
  capture remains disabled pending independent review and native acceptance.
- The Dedicated project setup section on Config is laid out in steps: the
  selected directories in one sunken list, the next action as the primary button, a
  refusal in its own block, and reopening and recovery actions grouped below.
- A run's variables, a workflow node's configuration in the Workflows inspector and
  the variables in the guided launch's review card are now one display: each name in mono,
  because it is an identifier ORCA produced, a short value on the line beside it, and an
  object or array as indented JSON in a sunken well, clamped to eight lines with a
  "Show all" button. A node's `options` or a launch's object input no longer reads as one
  compact line of JSON, and a withheld launch input is listed by name as "Withheld". A
  correction's values on an Attention card are set in the same sunken well.
- Ids are shown by name and tail. Wherever a row or a header printed a raw id —
  `wi_01M4M899VKJZRZSBHNDY5M579G`, whose first ten characters are a timestamp every id minted
  with it shares — it now leads with the object's name and follows it with a faint token: the
  kind's glyph and the id's last six characters, `Database schema ⬡ 5M579G`. An object with
  no name on any read model (a request) is its token alone. If two ids in one list share six
  characters, just those two grow. The whole id is on hover, in a new **Copy id** in the
  object header's crumb menu, in the detail pane, and in the command palette, which matches
  any part of it. This covers the Agents claimed-work list, the Plan table, rail and
  inspector, the Runs header, palette labels and danger confirmations, the permission card,
  the artifact panel and the workflow viewer's run picker. Event timeline rows name an event
  by its sequence number (`#148`); the row's menu copies its id. Link notices, correction
  summaries and launch receipts keep ids whole, with the tail picked out. Six object-kind
  glyphs are bundled: `☰` run and `⬡` work item (the Runs and Plan rail glyphs), `❝`
  request, `◫` step, `⊓` gate and `✦` event. The step's is a split square because at id size
  a plain rectangle reads as a dash.
- The desktop app runs on Electron 44.10.0 (from 44.4.3), within the existing 44 line.
- Windows installs that set `ORCA_UPDATE_PRERELEASE=1` (internal and preview testers)
  are offered release candidates from the feed; all others still ignore them, and downgrades
  stay refused.

#### daemon

- `startDaemon` refuses to start without an explicit `auth` policy, and the
  unauthenticated `loopback-unauthenticated` compatibility mode is refused off loopback. A
  non-loopback bind needs a TLS-terminating proxy named in `trustedProxies`; requests that
  bypass it, arrive over plain http through it, carry a disallowed `Origin` or a non-loopback
  `Host`, or put a credential in the URL are refused. A method missing from the operation
  inventory is `AUTH_FORBIDDEN` even when a method table answers it.

#### permissions

- Prepare until-revoked owned-read rules without extending existing
  grants. Separate pending human review from fresh bounded Save and read authority,
  preserving cancellation, current credentials, workspace scope and one-use checks.
  Production activation and disconnected-provider continuation remain separate.

#### protocol

- The protocol reference now documents the whole 2.0 surface: an inventory of
  all 83 daemon methods with the grant each needs and what installs it, the 32 capabilities,
  `maintenance.runtime` with drain and defer, `ORCA_MAINTENANCE_TOKEN` and
  `ORCA_ADMISSION_FILE`, `runs.admit` and `admissions.*`, continuation, revision, the six
  operator reads (a stale cursor is a `restartRequired` page) and ten operator mutations, and
  the eight `templates.*` and eight `workflowDrafts.*` methods, which arrived within 2.0
  without a minor bump. It corrects what it said about `PROTOCOL_VERSION` (a client-side
  code; a version mismatch answers `NOT_SUPPORTED`), `config.set`'s grants (`config.write`
  and `config.read`), `runs.start` under default `orca serve` (a durable admission that
  refuses with `RUN_STATE` when it needs reconciliation), and the 1 MB `/rpc` body limit.

#### release

- the private Windows update feed is now a Cloudflare R2 bucket behind a small
  Worker, with rings (internal, preview, stable), percentage rollouts and the
  `Desktop feed (publish signed)` and `Desktop feed (promote)` workflows. Only verified signed
  installers for a tagged commit enter the feed, offered to `internal` first. It replaces the
  SSH feed host (`ORCA_FEED_HOST`); the feed stays off until `ORCA_FEED_BUCKET` is set
  ([UPDATING.md](docs/UPDATING.md#rings-and-controlled-rollouts)).

#### runtime

- Node.js 24 is now the minimum supported version for development and the
  standalone daemon. CI retains Node 24 checks and retires the Node 22 lane.

### Fixed

First-run startup reservations now survive app restart. Unconfirmed ownership or
missing/altered evidence blocks competing local startup and preserves the selected
store; orphan ownership requires a separately reviewed reconciliation authority.

Retain desktop app writer ownership through first-run, connection and shutdown work.
During a reserved Mac update drain, allow existing run completion and observation while
durable admission remains closed; keep new work and final-stop dispatch blocked.
Enroll selected managed configuration roots before their producers and enforce durable
admission closure on the running daemon. Compose candidate, commit and full-pair recovery
under the independent activation hold.
Native replacement activation and diagnostics remain disabled pending their bindings
and acceptance.

Bind held Mac update composition to the existing native image verifier, secure-storage
and intent readers, read-only OS permission observations and one-use owned daemon startup.
Cancelled native inspection waits for cleanup. Closed validation keeps uncertain children
owned and observes retained work without reconciliation. Activation remains disabled.

Omit free-form agent text from operator event rows so embedded workspace paths cannot
cross a projection that promises path omission. Retain event identity and sequence
metadata and explicitly report the agent-text omission.

Avoid durably rewriting an unchanged retry recovery cursor while holding the shared admission catalog lock. Changed pages still publish durably; admission deadlines, authority checks and retry behavior are unchanged. Refresh the reviewed Linux/macOS type-proof fixtures for the existing ObjectId samples and expanded object-kind glyph catalog.

Honor the existing bounded diagnostic key-envelope contract in Windows DPAPI wrappers.
Preserve complete control/session metadata and legacy Electron envelopes without rewrapping.

Windows diagnostic key wrappers now use asynchronous current-user DPAPI protection without depending on Electron's delayed first-profile Local State write. Preserved Electron wrappers retain their existing read authority. Diagnostics capture remains disabled.

Keep ACP SDK notification-failure payloads and unknown response IDs out of daemon stderr diagnostics.

First-run configuration review now separates local executable observations from unknown provider/version/sign-in evidence, explains ACP and recovery handoff, preserves the #594 exact-command hold, and supports cancelling an unbound review. Truncated Mach-O headers no longer imply an architecture mismatch.

Use bounded UTF-8 blocks for diagnostics previews, with explicit main/preload/renderer disposal and complete exact selectable text. Keep Save authority tied to the frozen main bytes and preserve disabled production capture and all acceptance gates.

Reduce diagnostic metadata and report allocation churn by growing reusable payload storage to demand within the existing memory ceilings. Production capture remains disabled pending native/resource acceptance.

Reduce diagnostics heap churn by reusing report scheduling callbacks and a compact
event cursor, scanning the exact canonical event grammar, and reusing validated
preview text. Keep checkpoint bytes in their owned arena lease through disk
settlement. Preserve report/event limits, exact Save content, erasure and consent;
production capture remains disabled pending the separate acceptance gates.

Build Windows diagnostics clock, storage and key-protection addons with MSVC C11
and the selected architecture's verified Node import library. Keep native staging
bound to the exact source and PE architecture; production capture remains disabled.

Prevent competing continuation replays from marking completed runs blocked during
receipt settlement. Preserve recoverable receipts when settlement publication fails
after execution finishes, without repeating the decision or execution.

Coalesce repeated local diagnostics opt-out clicks while revocation is pending, preserving failure feedback and deliberate retry without delaying opt-out during Save.

Compose same-boot first-run recovery and explicit saved-configuration binding with template
authoring. Block setup transitions during an updater drain reservation and keep the app's
YAML dependency consistent with its existing locked resolution.

Compose captured authenticated drain ownership with the final Workspace freeze and updater
guards. Closed replacement bootstrap gates also refuse staged connections before child startup;
ordinary quit does not force-stop an updater-reserved daemon. Native activation remains disabled.

Bound legacy standing-rule Save review and verification by cancellation and the
original action, review, lease and credential deadlines. Legacy Save now requires
an explicit owned-work reviewer contract; unscoped ports remain unavailable for
Save while existing grants and ordinary answers retain their semantics.

Scoped permission choices now report a reply lost after dispatch as uncertain rather than refused,
release a review handle that arrives after a reconnect, let a stale (unsent) choice be reviewed again,
and point a refusal at refreshing authoritative state. Inactive UI only; no policy semantics change.

Create typed-policy temporary files privately regardless of ambient umask, and
refuse existing temporary evidence without overwriting or deleting it. Managed
ownership/privacy checks and default-off activation remain unchanged.

Fix Linux fixed-path recovery validation when timestamp conversion rounds below a millisecond boundary.

Use non-creating Windows synchronization handles for durable run ownership and existing journal verification while retaining integrity checks and missing-record refusal.

#### agents

- An agent can no longer grant itself permissions. ORCA's own files — the config,
  `orca.permissions.json`, the store (but for the `work/` and `program/` deliverable areas) and
  `auth/` — are refused to every agent ahead of any permission rule, `default: allow`
  included, and by the `fs/read_text_file` and `fs/write_text_file` handlers; `auth/` and the
  store's key directories cannot be read either. Paths are resolved through symlinks and `..`.
  A wildcard `allow` in the sidecar is ignored with a warning (write one in `orca.config.yaml`
  instead), and an unreadable sidecar turns every `allow` decided after it into `ask` rather
  than letting a default allow through.
- Explicit config and permission-sidecar guards stay protected even when the
  configured store places them inside a workflow's writable area.
- Refuse replacing an existing permission sidecar with an unsupported
  explicit version, even when a legacy replacement document is valid. Typed rule
  persistence remains disabled pending writer compatibility and recovery acceptance.

#### agents/engine

- Close owned agent sessions when handshake or startup event
  bookkeeping fails. Direct-child cleanup now waits for exit with bounded SIGTERM
  and SIGKILL grace periods, reports incomplete cleanup separately, and preserves
  the original startup failure.

#### app

- Starting runs from the palette or guided launch no longer stops working after
  about 1,000 runs. The encrypted run-intent journal now drops abandoned intents when it
  next writes, including ones an earlier version left behind, and its 1,000 limit counts
  only retained intents, which are never pruned. At that limit the refusal says too many
  intents are retained instead of pointing at the OS keychain.
- **Always deny** on a permission card no longer lets the call through. It sent the
  selected option, usually **Allow once**, with a deny rule; it now answers with the deny
  option, and **Always allow** with an allow option. When the ask names no single option that
  goes that way, the button is disabled and says why.
- On an Attention card, `Enter` on a focused button presses that button. It used to
  answer with the card's selected option instead, so tabbing to **Deny** or **Always deny** on a
  permission ask and pressing `Enter` sent **Allow once**. The same holds in every list and
  canvas: `Enter` on a focused button or link is the control's, while a list's or a tree's own
  `Enter` on its selected row is unchanged.
- A push no longer moves focus while a person is working in an Attention card. A new
  permission ask, or a gate answered from somewhere else, used to move focus to another card or
  out of a half-typed note, so the next letters became card shortcuts and `Enter` could answer
  the wrong card. Focus now stays put, and moves to the next card only when the focused card
  itself goes.
- A palette row for an Attention card acts on the card it names, or on nothing. It
  used to act on whichever card was current when it ran, so a card answered elsewhere while the
  palette was open could turn "Answer" or "Cancel the run" into an answer or a cancel for a
  different run. When the named card has gone or changed, nothing is sent and the surface says
  so.
- Holding `Enter` in the command palette no longer confirms a destructive row. The
  key's auto-repeat counted as the second press, so a cancel could run without its confirmation
  being read.
- Keep keyboard focus in Attention when its final focused gate or permission
  card is removed, while preserving focus the user moved elsewhere (PR #646).
- Buttons, menu items, the sidebar's surfaces, segmented controls and the Plan's
  filters are set in the 13px label style the design gives them, rather than the 14px body
  text a font reset gave them by accident, and the schedule's **why** in its caption size.
  Plain buttons set as machine text — validation findings, the editor's graph trail and edge
  links — are in mono again, as everything ORCA produced is.
- Counts agree with their nouns and stay on one line with them. The workflow editor's
  inspector said "1 edges" and "1 nodes", the Plan's decision list "0 of 1 decisions", the
  template editor "1 changed sources", and the workflow inspector "up to 1 attempts"; a count
  such as "4 changes" or "16 nodes" could also break between the number and its word. Every
  count is now written through one helper that picks the noun and joins the two with a no-break
  space, so a line can wrap between counts but never inside one.
- The object header's crumbs and its `…` are set in the 13px label style the design
  gives them, rather than the 14px body text they inherited by accident.
- Run tree rows for a step that never ran line up with the status column again,
  the run summary no longer says its status twice, and a permission rule cut short in a
  narrow panel shows its whole text on hover.
- Deleting from the workflow editor's inspector no longer drops keyboard focus on the
  page. After **Delete** or **Delete with its connections** the selection moves to the next node
  in file order (the previous one if it was the last), after **Delete edge** to the node the
  edge left from, and focus goes to the canvas, where `⌘Z` takes the delete back. The canvas's
  own Delete key moves the selection the same way. Focus moved elsewhere while the delete was
  out stays where it was put.
- **Delete** and **Delete edge** in the workflow editor's inspector are quiet buttons
  instead of red ones on every selection. They still do not ask first, on purpose: each takes
  something out of the unsaved draft, **Undo** (`⌘Z`) brings it back, and nothing reaches the
  workflow file until **Review and publish**.
- First-run setup's **Connect selected local workspace** now says when `ORCA_DAEMON_URL`
  is what stopped it. With that variable set, the launch is pinned to that daemon and setup
  cannot start its own, but the card showed the generic "could not verify the selected
  directories" refusal, which pointed at the folders instead.
- The first-run ownership journal no longer stops the workspace after about 255
  launches. A reservation folds settled history into a verified checkpoint that keeps the
  claim chain head and effective configuration, and a journal that already reached the old
  limit is folded on its next start.
- A commit, pull or branch switch in the selected project no longer invalidates
  the saved first-run selection and strands its store. Reopening checks the repository's
  directory identity; the reviewed branch and base stay in the receipt as provenance.
- A first-run workspace whose last session ended uncleanly before a restart is no
  longer blocked for good. Config offers **Mark previous session ended**, which asks on
  its own row. On confirmation it checks that nothing holds the workspace's startup fence,
  then records a person-confirmed settlement. Startup continues, and retained runs wait
  for explicit inspection. It never happens automatically.
- First-run project setup now says why it refused (for example a non-empty app
  workspace, a project with no branch checked out, Git missing, or an app update in
  progress) instead of one generic "Setup was refused" message. Raw operating system and
  Git text still never reaches the screen.
- The window no longer draws an OS title bar above its own on macOS and Windows.
  The traffic lights and the Windows caption buttons now sit inside the title bar's
  platform insets, follow the theme, and Linux keeps its window manager's frame.
- Graph nodes on the workflow viewer, the workflow editor and the Plan dependency
  graph keep a fixed height, so edges meet them where the layout drew them. A long name used
  to wrap onto as many lines as it took, and a running node's meta line ("running · attempt
  2 · 3 nested graphs") onto several more, growing the box past its slot. Now a node's name
  is at most two lines and its kind and meta line one each, all cut at their end with the
  full text in a tooltip. The full name is still in the node's accessible name, after its
  status, and in the inspector. The node height token, `node-h`, goes from 64px to 96px, and
  a node's padding from 8px to 6px above and below, so the kind, a two-line name and a meta
  line with a status chip fit whole; start and end pills stay as tall as their text and are
  centred in their slot.
- Typing or pasting a run id into the command palette now jumps to runs admitted
  through a request or a direct launch, whose ids are `run_` and a UUID. Only the 26-character
  form was recognised, so the runs started from the app were the ones that could not be
  found by id. A bare UUID without `run_` is still not taken for a run.
- On macOS, only a packaged app mounts the update-recovery startup gate, so
  development runs and the app smoke tests start normally instead of opening only the
  recovery shell.
- A packaged Mac app no longer opens only the recovery shell after Migration
  Assistant, a Time Machine restore, a renamed home folder, a moved or deleted workspace,
  or a crash during first-launch setup or enrollment. An open update window that no
  update attempt holds is re-anchored to its directories' new identities; when its
  records are lost or unreadable, the recovery shell offers a confirmed reset. A recorded
  update attempt still keeps startup closed. Source- and offline-tested only; no packaged
  Mac acceptance is claimed.
- Menus are no longer see-through. Every popover stood on the dialog scrim's
  translucent grey; menus now stand on the raised surface with the popover shadow. A
  destructive menu item is drawn with a `✕` in the danger tone and is never the item focus
  lands on when the menu opens. The guided launch's workspace-root menu says why a root is
  unavailable in a note that wraps, instead of an uppercase line past the menu's edge.
- Menu hints that are machine text are no longer uppercased. A workflow's
  `ai-sdlc · v3 · 7 nodes` in the palette's picker, a run's `status · vN` in the workflow
  viewer, a retained launch's intent id and the crumb menu's `orca://` were set in the
  eyebrow style, which re-cased them; they are now mono and verbatim. Runs in the workflow
  viewer's picker also carry their id token, since runs of one workflow share a name.
- Fix the native updater journal's storage namespace and envelope limit;
  retain interrupted recovery evidence and seal ordinary bootstrap before journal
  commits or handle closure. Native installation and protected-state restore remain
  disabled pending complete writer ownership and recovery contracts.
- The type icons on workflow and dependency graph nodes, and in the editor's palette,
  are drawn with the 1.5px stroke the design gives inline icons, as the canvas controls are,
  rather than a 1px hairline.
- Hovering a command palette row no longer moves the selection, so a stray mouse
  cannot change what `Enter` runs. Clicking a row selects it, so a destructive row armed
  by a click is the one the next `Enter` confirms.
- Saving the Agents policy panel no longer erases a grant written while the draft was
  open, or puts back one somebody revoked. The draft holds the rules of the agents a person
  edited rather than a copy of `orca.permissions.json`, and Save writes them onto the file as
  it is now, so an "allow always" answered meanwhile for another agent is kept; one that
  changed the same agent's rules stops the save with a conflict and **Reload**. What is typed
  while a save is out stays in the draft, and **Discard** waits for the write instead of
  hiding a save that still lands.
- The permission editor now labels wildcard sidecar allows as ignored and explains
  why they do not grant permission, including while editing a draft. Existing saved rules
  remain intact, and permission evaluation is unchanged. Title patterns do not establish
  exact-command approval evidence; that support remains unavailable under #594.
- **Remove** on a written grant in the permission policy panel is a quiet button
  instead of a red one on every grant. It still does not ask first, on purpose: it takes the
  grant out of the unsaved draft, nothing is written until **Save**, and **Discard** brings
  it back.
- Removing a grant in the permission policy panel no longer drops keyboard focus on
  the page. Focus moves to the next grant's **Remove**, to the previous one's if it was the
  last grant, or to **Add a grant** if the list is now empty, and the same happens when a
  re-read takes away the grant focus was in. Focus moved elsewhere stays where it was put.
- Releasing a claim on the Agents surface no longer drops keyboard focus on the page.
  When the release goes through and the claim leaves the list, focus moves to the next row's
  **Release**, to the previous row's if it was the last row, or to the "Claimed work" section
  if the list is now empty. Focus moved elsewhere while the release was in flight stays where
  it was put, and a refused release keeps its row and its focus. The result, which used to
  vanish with the row, is shown under the section's heading.
- Releasing a claim on the Agents surface asks on the row instead of in a menu.
  **Release** is a quiet button at rest; pressing it arms the row in the danger tone, with
  **Keep** (focused, so a second `Enter` keeps the claim) and **✕ Confirm release**, and a
  second line saying what releasing does: the work item goes back to the scheduler, its run
  loses the claim, and another run may claim it. Keep, `Esc`, moving focus away or arming
  another row disarms it, and nothing is sent until Confirm. The controls are named by the
  work item's title. The command palette's release row on the Agents surface now arms on the
  first `Enter` and sinks below the safe commands, as the Plan surface's already did.
- Keep the reader's run and step selection after following a link, while still
  honoring the same link opened again. Hold live lists when keyboard, minimap or output
  search navigation moves to earlier content, so new output does not pull the view away.
- A copied Mac update namespace with missing or torn enrollment cannot take over
  roots whose original namespace still exists. A confirmed reset removes enrollment before
  removing the last startup guard, so an interrupted reset can be retried or provisioned again.
- Run tree rows indent by their depth again. `.orca-tree-row` pads by `--level`,
  which nothing set, so every row sat at level 0 and only the hairline guides moved.
- **Save** and **Discard** on the Config surface and in the permission policy panel no
  longer drop keyboard focus on the page when they empty the draft and the save bar goes away.
  Focus moves back to what the draft was editing: the form's first section or the YAML text on
  the Config surface, the written grants in the policy panel. Focus moved elsewhere while a
  save was out stays where it was put.
- The Plan schedule's **why** links line up. A classified item drew its why inside the
  tinted schedule badge and a settled item drew it after its outcome chip, so the tint ended
  after "why" on some rows and before it on others. Every row is now the mark, then the why —
  a control is never drawn on a state's tint — and the badge and the settled item's chip take
  one width in that column (the longest schedule word, "waiting on deps"), so every why starts
  at one edge. A schedule badge is also never narrower than its word.
- Status chips no longer clip their word, on any surface. The run tree and the Agents
  claims list each held the chip to a 12ch column, narrower than "✓ succeeded"; the run tree
  was fixed on its own and the claims list kept the bug. The chip now sizes itself and is never
  narrower than its glyph and word, and a list whose statuses form one column asks the chip for
  it (`StatusChip`'s `aligned`) rather than setting a width.
- The run summary in step detail no longer scrolls sideways. An object or array
  variable is set as indented JSON in a sunken well under its name, clamped to eight lines
  with a "Show all" button, instead of one compact line that held the pane open; a long
  artifact name truncates inside its chip, whole in its title; and long ids, paths, error
  messages and tool-call bodies break inside the pane rather than running past it.
- An agent card with many roles wraps them inside the card instead of running them
  past its edge and under the card beside it. The card's name no longer breaks at a hyphen
  ("scripted-" over "slow"): it keeps one line and the host label gives way, truncating at
  its end with the whole value in its title. The same fix covers the other places a row of
  labels could outgrow its box: the workflow inspector's kind and attempt chips wrap, a
  request id filter on the Plan rail truncates at its end instead of running past the rail,
  and the titles of the step, run and workflow-editor inspectors, the editor's node list and
  the permission panel's agent id stay on one line, cut at the end with the full text in
  their titles. A run of chips is one class in the component layer, `.orca-chips`, rather
  than a copy per surface.
- Text that does not fit is handled one way everywhere. A label in an outline (a
  chip, a badge, the "pinned" pill, the waiting count in the title bar, a key, a button) stays
  on one line and inside its outline. The save bars and the status bar stay one line: when a
  narrow window runs out of room, their explanatory sentences are cut at the end, with the
  whole sentence on hover, and the change count and the buttons keep their place.
- Upgrade electron-updater to 6.8.11, picking up its upstream fixes for cached
  filename validation, multipart differential downloads and consistent installer/blockmap
  caches. ORCA's update behaviour and Windows recovery contract are unchanged.
- The connection bars and a link's landing notice sit in the primary pane under the
  object header, as `docs/design/40-connection-states.md` places them, instead of stretching
  across the window above the sidebar and squeezing the app into the status bar's row. The
  landing notice appears only when a link could not be honoured (an unknown URL, no daemon
  answering, a work item the plan does not hold, a counterpart the app cannot follow yet);
  a link that worked no longer says "Opened …". Dismissing the notice no longer closes the
  workflow it was about. The Runs left column also no longer spills under the step detail
  when the detail is dragged wide.
- Support reviewed first-run creation of a new private Windows workspace
  under a selected safe parent, using verified token SID and native NTFS identities.
  Native lifetime writer fencing preserves duplicate-writer refusal and receipt
  verification across reopen; unsupported ancestry and legacy Windows receipts refuse.
  Validated on a source-built Windows app, not from a release artifact.
- Keep malformed structured-form scalar values blank instead of coercing objects or
  arrays, and display launch Request identifiers only when they are strings.
- Keep reference selectors focused after structured array and record edits, and
  fit Config fields and review actions within narrow windows and 200% zoom.
- Resolve authorized Request override choices in the mounted launch route, retain
  typed drafts across navigation, verify the reviewed selection provenance before protected
  admission, and recover pending intents under their independent inspection grants.
  Consume confirmed intent abandonment across same-target authority refresh so the next
  explicit launch can be edited while preserving target and permission checks.
- Show authoritative template diagnostics and permit authorized fixture previews
  when source writes are unavailable.
- Yield bounded diagnostics report serialization and exact validation between
  batches, preserving all retained events and exact local export bytes. Capture remains
  disabled pending packaged native performance, memory and privacy acceptance.
- The artifact panel's `[` and `]` keys step through the versions on screen as
  soon as a new version is committed, instead of a stale list.
- Keep the latest adjacent edit to the same configuration field so extended
  typing does not exhaust the structured operation limit. Preserve typed paths,
  structural operation order and review invalidation.
- Windows update timeout and ambiguous installer errors keep admission closed
  instead of silently reconnecting. A proven non-launch abort recovers a first-run
  workspace only after exact-child termination and ownership settlement, through its
  verified saved selection. Uncertain recovery retains evidence and reports failure.
- Keep the selected option and rationale when a plan decision is refused, and
  disable submission while the daemon cannot accept writes. Late responses leave newer
  drafts intact.
- Update a selected step's tool-call rows live as calls start, run, finish or
  fail, while preserving buffered output and permission transitions.
- Committing a matching buffered-output search with Enter focuses the output
  lines, so `n` and `Shift+N` navigate matches without editing the query.
- Plan's Waive and Reopen confirmations focus Keep on opening, return to
  their trigger after cancellation or refusal, and preserve focus in the inspector
  when a dependency or decision changes. Late results leave newer questions and
  focus moved elsewhere alone.
- Keep configuration variant reviews available through unchanged rerenders while
  invalidating reviews when the union value, path or schema changes.
- Refresh mounted Produced artifact chips and panel version lists when matching
  artifacts are recorded, preserving the selected version, comparison and immutable bodies.
  Show metadata failures beside the version choices while keeping loaded bodies and diffs visible.
- Keep uncommitted workflow inspector text and selection while the definition
  refreshes, with visible refresh errors and changed-definition status.
- Connect a workflow pointer wire once under StrictMode. Cancelled or
  unrelated pointers cannot complete the wire or move its node (PR #686).
- Keep workflow inspector text and validation errors with their selected node or edge,
  so leaving an equal-valued field cannot write another selection's text. Preserve focused Id
  input during renaming and unsent text while the current selection refreshes.
- Retire workflow publish reviews when the draft changes or write access is lost,
  and ignore late review responses after editing resumes.
- Retire configuration review evidence queued during setup reads before a new
  action, so a failed rereview cannot leave a stale saved-configuration Bind control.
- Ship a `.deb` for Linux x64 and arm64 and make it the supported Linux install.
  On stock Ubuntu 24.04 the `tar.gz` aborted before its first window because Chromium's
  sandbox could not start; the package's install script loads an AppArmor profile for
  `/opt/ORCA/orca-desktop` alone, so the app starts with its sandbox on and nothing else on
  the system changes. The Linux executable, package and desktop entry are now
  `orca-desktop`, apart from Ubuntu's `orca` screen reader. See `docs/INSTALL-LINUX.md`.
  (#853)
- a refused protected-storage key is now a specific, actionable state in guided
  launch instead of a generic error. Cancelling or ignoring the Linux keyring prompt, a
  locked keyring or one not set up yet, a session with only `basic_text` storage and an
  unavailable OS keychain each name their cause and say what to do. On Linux that is quit
  and reopen ORCA and follow the system prompt to create or unlock the keyring, because the
  keyring is asked only once per app start; an unavailable OS keychain offers Retry launch
  with the same reviewed command. If the refusal happens before submission, nothing is
  submitted, and there is still no plain-text fallback. A launch the daemon accepted before
  storage refused its receipt, or one that may already be retained, stays on the recover
  path until ORCA has read its retained launches.
- On Linux under Wayland (stock Ubuntu 24.04 Desktop), the app no longer starts with
  no window. The window was shown only when Electron reported its first paint, and a hidden
  Wayland window often never paints, so the daemon and renderer ran with nothing on screen.
  The window is now also shown half a second after its page loads, or four seconds after it
  was created, whichever comes first.

#### cli

- Safely render malformed event and plan journal display fields without object
  stringification. Legacy gate labels, structured journal JSON and stored events are preserved.
- With `humanInput: { mode: cli }`, the terminal prompt shows the published question
  and options, with sensitive values withheld as `orca status` shows them. Answers are
  unchanged.
- `orca validate` preserves absolute workflow filenames and globs instead
  of prefixing the working directory. Relative arguments still resolve from the
  working directory, and configured defaults from the config directory.

#### daemon

- `config.get` leaves a sidecar wildcard `allow` out of the effective policy, as
  evaluation does.
- `inputs.answer` refuses an `always` whose one-time answer goes the other way
  (`NOT_SUPPORTED`), before anything is answered or written.
- Reject fresh stale continuation intent before reserving a retry operation
  or continuation ID, while retaining successful replay and lost-ack recovery.
- Closing a daemon now waits for dispatched RPC method handlers after
  closing HTTP and WebSocket transports. A caller disconnect still does not cancel
  an admitted operation; shutdown no longer reports settlement while its handler
  can still write.
- Require raw configuration read authority for every Save/validation receipt.
  Recheck credentials and grants after reads and before configuration or permission-sidecar
  replacement and generation activation; remove staged files on refusal. Apply continues
  to require configuration write authority alone and returns no raw editor bytes.
- Validate Request descriptors and selections against the exact captured
  configuration and workflow before admission. Suppress sensitive schema defaults and refuse
  overrides for direct workflows that cannot carry them.
- Track exact partial consumers, reject blank template IDs, and record Apply
  history from the reviewed source revisions.
- A competing continuation reconciliation refused with `RUN_LEASED`
  preserves the winning receipt, including before execution lease acquisition.
  Retained-key replay no longer publishes a transient blocked state; the winning
  continuation still records one decision, attachment, execution and settlement.
- Graceful shutdown now settles background direct-admission receipt
  verification before exiting, so its event-lock owner publication cannot be
  interrupted by a normal restart. Workflow execution keeps its existing lifecycle.
- A socket closed or revoked while subscription authorization is pending
  no longer attaches a source listener or starts replay when authorization finishes.

#### engine

- Permission-ask options from an ACP `reject_once` / `reject_always` kind are marked
  `destructive`.
- A `parallel` branch or `custom:plan-dispatch` item that starts after another
  has finished no longer sees that sibling's artifacts, and neither do sequential siblings
  bound to different work items. A program dispatching two items at a time no longer hands
  the third item an earlier item's `testReport` and `review` as feedback for its first build.
- Skip dependency reconciliation for unchanged artifact signals while
  retaining replay recovery after a saved decision encounters a journal or reconciliation failure.
- Validate all builtin plan and program custom-node fields at workflow
  load time and before execution, preserving omitted defaults, templates and
  sparse scheduling policy overrides.
- Refuse unregistered Request item-workflow defaults and caller selections
  before admission, using the captured configuration's workflow registry.
- Reject malformed artifact YAML through the existing bounded repair prompt;
  skip malformed optional deliverables and preserve operational error propagation.

#### examples

- The beta first-job fixture (`examples/beta-first-job/fixture.js`) runs on Windows.
  It pointed Git's global configuration at `NUL` there, which Git for Windows refuses as a
  config path; it now uses `/dev/null`, which Git for Windows also reads as the null device.

#### integrations

- Preserve original ACP permission option IDs, kinds, labels and
  order in non-live forwarding; refuse invalid metadata and unknown answers rather
  than fabricating allow/reject choices. Exact-command live approval remains
  unsupported (PR #674).

#### store

- Discard failed document mutation batches when directory setup or lock
  acquisition fails, so reads and later writes do not revive rejected changes.
  Preserve mutations queued for subsequent writes.
- Publish content-addressed artifact blobs without overwriting shared bytes,
  synchronize them before indexing, and reject corrupted bodies on read or reuse.
  Existing blob paths and index records remain compatible; no migration is required.
- For a run with sensitive launch inputs, `agent.turn.started` publishes
  `promptPreview` as `[REDACTED]`. A rendered prompt can hold a sensitive value formatted as
  YAML, transformed by a template function or cut at the 400-character preview bound, which
  literal scrubbing cannot recognize. `promptHash` and the encrypted original are unchanged,
  and event logs written earlier are not rewritten.
- A sensitive `itemWorkflow` input is withheld from public launch provenance. Its
  source, and an explicit `itemWorkflow` override, stay visible.
- Replay validated accepted retry receipts during catalog acquisition
  contention, retaining authorization, intent comparison, operation locking and
  durable receipt checks without allocating or repairing retry state.

#### testing

- Serialize shared scripted-agent counter transactions across processes,
  preserving failure and cancellation consumption behavior in concurrent demos.

## 0.6.0 - 2026-09-29

### Store format

`PlanKeySchema` is stricter: a plan key is now at most 48 characters and cannot end in `-`.
Keys ORCA generates through `slugify` always had that shape, so a store built by ORCA is
unaffected. A store whose plan journal holds a hand-written key (front matter `key:` or a work
item `slug`) longer than 48 characters or ending in `-` fails to parse on replay and has to be
edited by hand; there is no migration.

`run.created` payloads may now carry `workspace.previousBranch`, an optional string: the branch
(or detached commit) a `local` workspace was on before ORCA checked out the work item's
`orca/<slug>` branch. It is additive; existing stores need no migration, and runs created
before this change simply lack it.

The store gains a `workflows/` directory: `startRun` keeps the definition each run starts on
as `workflows/<id>@v<version>.json`, written once, and a resumed run walks that definition
rather than the file on disk when the file has moved to another version. `run.created` gains
an optional `workflowStored: true` saying the definition was kept. Runs that predate this
carry no `workflowStored` and have no stored definition; they resume on whatever workflow file
is current, exactly as before. Nothing needs migrating. A run that does carry
`workflowStored` but whose version is neither in `workflows/` nor on disk (a store copied
without that directory) refuses to resume with `WORKFLOW_VERSION_NOT_FOUND`.

`run.created` gains an optional `overrides` field carrying the run's selection record (role
→ agent, model, item workflow, template pack), so a replay resolves the same agents the live
run did even after the config's role mapping changes. It is additive: run logs written before
v0.6.0 have no such field and read as a run with no overrides, and nothing needs migrating.
An older ORCA reading a v0.6.0 store drops the unknown key rather than failing, so such a
run replays there with the config's role mapping instead of its recorded selection.

`agent.session.opened` gains an optional `model`: the model the session was opened on — the
run's selection as applied, or the agent's own current model when the run selected none. Logs
written before v0.6.0 have no `model` and read as before; nothing needs migrating.

### Added

- cli: Add the standalone Debian `orca-release` deployment adapter with versioned staging, pinned-toolchain builds, CLI/ACP launch locking, atomic activation, hello checks and compatibility-aware recovery. Resolve shipped workflow and template paths to the selected concrete release.
- protocol: Add protocol 1.8 daemon admission preparation for safe local maintenance, with no installation endpoint. 1.8 also covers the v0.6.0 additive fields (#312: `resultIsPreview`, `workflowPinned`, step `model`, workflow `pinned`, `WORKFLOW_VERSION_NOT_FOUND`).
- app: Add explicit Windows NSIS update checks, downloads and guarded restart from the header and command palette. Private HTTPS feed credentials stay in the main process; drafts and bundled-daemon work block restart.

#### agents

- an agent session keeps the config options its agent advertises in `session/new`
  (a model list, a mode, a reasoning level) as `AgentSession.configOptions`, normalised into
  ORCA's own `SessionConfigOption`; legacy `modes` become one select with `category: "mode"`,
  and `configOptions` wins when an agent sends both. `setConfigOption(configId, value)` sends
  `session/set_config_option`, an unsolicited `config_option_update` refreshes the cache and
  is logged as an agent update, and ORCA now tells agents it can set boolean options. The
  scripted agent advertises a configurable option set (`configOptions` on the playbook and on
  `scriptedAgentSpec`).

#### app

- Plan gains a Dependencies mode: the plan's dependencies as a derived, layered
  graph (pan, zoom and select, never dragged) with work items, decisions and external targets
  as nodes of their own kind, each dependency's kind as its stroke and its state as its colour
  and in words, and the `blocks` cycles `schedule.get` reports drawn heavy. The selected
  schedule row is the focused node and back, the row filters are shared and a second rail
  holds the graph's own controls, a pinned strip under the canvas shows the selected item's
  row, and the docked panel holds the relationship inspector — blocked by, blocks, and a waive
  that names what it unblocks and updates the graph from its own answer. The canvas's keys
  live in a new `plan-graph` scope. `orca://plan?mode=deps&focus=<id>` opens it, and a work
  item's "Dependencies" counterpart now follows that link.
- the workflow canvas's layout is now `layoutGraph`, a plain `{ nodes, edges }`
  layout with many roots; `layoutWorkflow` is a thin adapter over it. No new dependency.
- Plan gains a Risks mode: the plan's likelihood × impact matrix, sized by its own
  `riskMatrix.scale` and banded by its own thresholds, with every risk labelled in place (key
  in mono, title in sans), cells above the plan's risk appetite outlined, and the critical band
  hatched so it separates in greyscale. The risk register sits under it behind a stacked,
  remembered splitter (`plan-risk`), the filter rail is the schedule's, and selecting a risk
  opens its status, the work items it holds and the journal entries that name it in the docked
  panel, whose head now names what it is showing.
- Plan gains a Decisions mode: the plan's decisions as a list over the selected
  one's weighted matrix — criteria with weights and direction, options with scores, the
  weighted totals, and the recommended column outlined in accent, with `close` or `tie` said
  beside a recommendation that was not clear, and a preview labelled as one. A person decides
  from a column (with an optional rationale, sent exactly as `orca plan decide` sends it) or
  from the palette; a decided decision shows who, when and why, and reopening asks once,
  naming the items whose dependencies it reopens. The list and the matrix are split by a
  stacked, remembered splitter (`plan-decision`).

#### cli

- `orca status` names each step's agent and model, and `orca events` shows the model
  on the session line; the daemon's `runs.get` step view carries `model`.
- `orca run` takes `--agent <role>=<agentId>` and `--model <agentId>=<modelId>`, both
  repeatable, plus `--model <modelId>` alone when the run uses exactly one agent and
  `--template-pack <name>`; `orca submit` and `orca plan dispatch` take the same flags and
  `--item-workflow <id>`. They become the run's selection record, so an unknown role, agent,
  model or workflow is refused with the known set before the run starts.
- `orca plan dispatch --workflow` is documented as choosing the *program* workflow,
  and one without a `custom:plan-dispatch` node is refused with `CONFIG_INVALID`.
- `orca agents` lists each agent's declared models with the default marked, and the
  models a running daemon has discovered, or "not probed".
- `orca validate --template-pack <name>` reports which templates the pack overrides
  and which the validated workflows inherit, and fails with `TEMPLATE_NOT_FOUND` on a pack that
  overrides nothing; `orca run`/`submit`/`plan dispatch --template-pack` refuse such a pack
  the same way.
- `orca validate` loads the configured plugins first, so it reports what an
  executor says about its node under the node's path (`nodes.jevShadow.rubric`), and
  bootstrap refuses to start on the same errors, the way it does for a missing template.

#### core

- `RunOverrides`, a per-run selection record — `roles` (role → agent id), `model`
  (one model id, or agent id → model id), `itemWorkflow` and `templatePack` — recorded in
  `run.created` and projected onto `Run.overrides` and `RunSummary.overrides`. `AgentSpec`
  gains optional `models` and `defaultModel` declarations.
- `TemplateRegistry.packs()` lists the packs present, which the CLI's pack check and the
  ACP facade now share.
- Template packs. `TemplateRegistry.get(id, { pack })` tries `<pack>/<id>` and falls
  back to `<id>`, so a pack overriding one template inherits the rest; an agent step renders
  from the run's `overrides.templatePack`. `templates/strict/` ships an example pack with a
  stricter `sdlc/review`, loaded by the default `templates` glob.

#### daemon

- `workflows.get({ id, version })` answers a stored older version instead of
  refusing it, and `WorkflowView` carries `pinned` (the view is not the version on disk);
  `runs.get` adds `run.workflowPinned`, and its traversal edges come from the run's pinned
  definition.

#### design

- `stroke-dash-soft` and `stroke-dash-informs`, the `.orca-dep-edge--*` stroke
  and state rules and `.orca-dep--open|failed`; `DependencyNodeProps` corrected against the
  graph (no `kind`, no `onWaive`).
- `RiskMatrixProps` in `component-api.d.ts` corrected against the wire — a variable
  `scale`, `thresholds`, an `appetite` level word, and risks by `key` and `title` — and the four
  `risk-*` grounds documented as the four core levels rather than fixed 5×5 score bands.
- `DecisionMatrixProps` corrected against the wire (`key`/`name`, criterion
  `direction`, `scale`, `result`, `onChoose`), and the recommended column of `.orca-matrix`
  outlined in accent.

#### engine

- a run is pinned to the workflow version it started on. Publishing a new version
  affects runs started afterwards; a run already under way resumes and finishes on the
  definition it began with, kept in the store's workflow-version store. `orca resume` on a run
  whose version is neither stored nor on disk fails with `WORKFLOW_VERSION_NOT_FOUND`, naming
  the versions that exist.
- `startRun` takes `overrides`, refuses an unknown agent or an unfilled role with
  `AGENT_NOT_FOUND` before the run is created, and hands every step a run-scoped view of the
  agent registry (`AgentRegistry.withOverrides`) instead of changing the shared one. Child
  runs inherit their parent's overrides. `plan-dispatch` picks its item workflow from the
  node's pin, then `overrides.itemWorkflow`, then `vars.itemWorkflow`; `ProgramService.submit`
  accepts `overrides`.
- a run's selected model reaches the agent. After `session/new` the model from
  `run.overrides.model` (or the agent's `defaultModel`) is set through the session's
  `category: "model"` config option; an agent that offers none runs only on a model its config
  declares in `models`. A model in neither place fails the step with `AGENT_MODEL_NOT_FOUND`,
  listing what is available, before any turn starts and without a retry. A pooled per-run
  session whose agent drifted off the run's model has it re-applied before the next step, and
  is closed and reopened if the agent refuses.
- `Orchestrator.onAgentSessionOpened(listener)` hands each downstream
  `AgentSession` to in-process listeners as it opens.
- a `NodeExecutor` may declare `validate(node) => { errors?, warnings? }`, and
  `NodeExecutorRegistry.validateNode` hands it to `validateWorkflow` through the new
  `ValidationContext.validateCustomNode` hook, so a plugin's custom node is checked when the
  workflows are loaded rather than when a run reaches it. A `custom:*` type no executor
  registers is a warning saying its fields were not checked.
- a decision's `source: { kind: artifact }` (and `kind: agent`) reads `field` as
  a dotted path into the artifact's data, so `field: answers.conflict.choice` routes on a
  nested record such as a `custom:jev-eval` evaluation without an expression that names the
  producing node. An exact top-level key wins over a nested path, preserving literal dotted
  front-matter keys. A deliverable's `validate.requiredFields` and `validate.fieldValues`
  use the same rule.

#### integrations

- the ACP facade advertises session config options in `session/new` and
  handles `session/set_config_option`: `orca/workflow` (category `mode`: submit a Request
  through the program workflow, or run one workflow directly with the prompt as `vars.prompt`),
  `orca/item-workflow`, one `orca/agent.<role>` per role the configured agents fill (grouped
  by host when the candidates span hosts), `orca/model` (category `model`) and
  `orca/template-pack`. A client that advertises boolean config options also gets
  `orca/use-client-cwd`. The choices become the next run's `overrides`; a client that sets
  nothing gets exactly the previous behaviour.
- the ACP facade's `orca/template-pack` option lists the template packs in the
  registry (the shipped `strict` pack among them); choosing one records `overrides.templatePack`
  for the next run.
- the ACP facade's `orca/model` lists real models. At `session/new` it offers
  each agent's declared `models` (or just "agent default"); when an agent's first downstream
  session opens, its advertised options replace the declaration and every open facade session
  receives a `config_option_update`, cached per agent for the facade's life. The select is
  grouped by agent when more than one agent offers models, and choosing one records
  `overrides.model` as `{ <agentId>: <modelId> }` for the next run. Downstream options in the
  other reserved categories (`mode`, `model_config`, `thought_level`) are proxied as
  `orca/<agentId>/<configId>`.
- the ACP facade advertises `/run <workflowId> [key=value ...]` and `/status`
  as ACP `available_commands_update` after `session/new`, so clients render them as real slash
  commands. An unknown `/word …` prompt (or a bare `/run`) now answers with the command list
  instead of being submitted as a Request titled `/word …`.
- `custom:jev-eval`, a proof-of-concept node that judges explicitly selected
  artifacts with TypeSafe's JEV primitives (Choice, Score, Noul) and records an `evaluation`
  artifact carrying the rubric version, input provenance, resolved model, answers,
  distributions, confidence and token usage — never a credential. Opt-in through
  `plugins: ["@orca/integrations/jev-eval"]` with `TYPESAFE_API_KEY`; thresholds and routing
  stay in `decision` nodes reading `steps.<node>.result.data.answers`. An example shadow
  workflow lives in `examples/jev/`; `docs/INTEGRATIONS.md` has the setup, the bounded-input
  rule and the live smoke procedure.
- `custom:jev-eval` validates its node at load time with the schema it
  already parses at run time; a missing `rubric:` or a `model: jev-latest` now fails
  `orca validate` instead of the run.

#### protocol

- `DecisionView.resultIsPreview`. A decision with no stored `result` now
  carries the matrix's recommendation computed on read (`core`'s `evaluateDecisionMatrix`),
  flagged `resultIsPreview: true`; nothing is written.

### Fixed

#### core

- `PlanKeySchema` now bounds a plan key to `SLUG_MAX_LENGTH` (48) characters and
  rejects a trailing hyphen, so a key authored in front matter has the same shape as one
  `slugify` generates. `SLUG_MAX_LENGTH` moved next to the schema in `model/plan.ts` and is
  still exported from `@orca/core`.

#### engine

- the `local` workspace provider, when its directory is a git checkout and the run
  is for a work item, checks out `orca/<slug>` (creating it from the current HEAD, or reusing
  it) and returns it as `workspace.branch`, recording the branch it replaced as
  `workspace.previousBranch`. The build agent no longer picks a branch of its own and leaves
  the shared checkout on it; the previous branch is recorded, not restored.

#### templates

- `sdlc/build` and `sdlc/deploy` name `{{ workspace.branch }}` when there is
  one, instead of "the current branch".

## 0.5.2 - 2026-09-22

### Store format

Event logs, artifact indexes and claim records retain their existing schemas.
Lease records add backward-readable `guardedTtlMs`, `guardedHost` and `guardedId`
coordination metadata. Existing on-disk TTL and host fields contain sentinels that
prevent older automatic TTL/PID takeover; upgraded readers restore the actual values.
All legacy or unreadable leases require quiesced recovery, even after a legacy PID
has died. Mutexes use transient directories with unique owner tokens, preventing a
delayed stale remover from deleting a successor. Abandoned legacy lock files and
empty/unknown mutex directories also fail closed. Stop old writers and use upgraded
administration tools; see `docs/v0.5.2-ownership-compatibility.md` for recovery and
downgrade limits.

### Changed

#### tools

- Gate release publication on Electron smoke and all three platform type proofs of the release merge commit, without automatically updating baselines.

### Fixed

#### agents

- Resolve Windows drive and UNC paths against the workspace when evaluating and
  recording permission rules, preserving configured rule precedence.
- Reject silent initialize and session/new handshakes at their configured timeout
  and clean up the failed transport.

#### app

- Keep pending run-detail reads alive across ordinary rerenders and make renderer test synchronization deterministic; reduce redundant queries in the ten-thousand-event paging regression.
- Announce pane restoration through the shared accessibility channel, including the count restored by the palette command.
- Reconcile missed run, input, agent and selected-run state after subscription reattachment, including outages too short to show a connection banner.
- Preserve newer notifications across delayed initial snapshots and resolving reads; a stale read no longer rolls back completion or reopens an answered input.

#### cli

- Reject unknown flags and values on boolean flags. Command help now describes the
  selected command, including the plan subcommands (#113).
- Decode the demo's repository file URL correctly on Windows, so its generated
  configuration locates the shipped workflows and templates.

#### core

- Reject malformed dependency references at decomposition and artifact-signal input boundaries with a field path, while keeping previously stored raw references readable.

#### design

- Ignore CSS comments when checking declaration literals, preserving accurate locations for real violations.

#### engine

- Preserve decided choices and their rationale during automated matrix evaluation; explicit human overrides and reopening remain available.
- Render decomposition, risk assessment and design prompts with the current plan risk scale instead of a hard-coded 1–5 range.
- Clear stale decision rankings when matrix inputs change or a decision is reopened, recording the invalidation in the plan journal.
- Repair abandoned work-item projections before releasing claims: missing children become pending, unowned interrupted children are durably cancelled before redispatch, and recorded terminal outcomes are preserved. Live or parked children remain in progress.
- Reopen failed as well as satisfied dependencies when their decision is reopened, keeping persisted state and the journal consistent with scheduling.
- Warn when a plan-dispatch node pin shadows the configured item workflow, and record the selected default and its source in the step result.
- Resolve a declared work-item input from the stored item or validated
  `vars.workItem`. Missing or malformed task context fails before an agent opens,
  rather than rendering an unspecified task and collapsed artifact paths.
- The shipped SDLC workflow checks the deployment report before reporting
  delivery success. A blocked or unrecognized status produces a failure outcome;
  the deploy report remains the evidence for PR and CI status.
- Collect agent deliverables from a fresh directory for each run and
  step visit, including retries and back-edges. Old reports remain explicit stored
  inputs and cannot satisfy a new output contract in either completion mode.
- Fence execution writes, artifact recording and work-item projection
  under the same ownership guard as lease mutation. Expired heartbeats stop local
  execution even when renewals fail or hang; obsolete holders cannot replace a
  successor's lease or append after a forced takeover.
- Accept one answer to a parked human-input request under concurrent
  callers. Validation rereads the durable log under ownership, shared with resume
  and cancellation, so a later answer cannot replace the accepted choice.
- Recover a persisted terminal step's outcome and message after a crash
  before run completion, without rerunning its executor or side effects.
- Settle Requests using the program's actual outcome and return the updated
  persisted Request. ACP submissions now use the same settlement as CLI submissions (#292).

#### integrations

- Show child-run workflow nodes in ACP plans beneath their owning container,
  prefixed with the workflow chain.
- Suppress identical ACP plan snapshots, preserve update order, and label
  failed, cancelled and skipped steps explicitly instead of showing them as pending.

#### store

- Serialize artifact-index appends across processes, recover torn trailing
  writes, warn on corrupt JSON, and refresh readers after another writer appends.
- Retry transient Windows sharing violations while waiting for a mutation lock, preserving the current holder and the existing bounded wait.

## 0.5.1 - 2026-09-21

### Store format

No change.

### Added

#### app

- Every pane boundary in the window is draggable, and the width is remembered. The
  sidebar, the docked panel, the Runs step detail, the run tree over the event timeline, the
  Plan request rail and the workflow node inspector each carry a `role="separator"` with a tab
  stop, `←`/`→` (or `↑`/`↓`) by one grid step, and `Enter` or a double-click to put the
  boundary back where the design had it. Each has a floor and a ceiling so a drag cannot make
  either pane unusable, each stays out of the way of the collapsed sidebar and the overlaid
  panel below their breakpoints, and each size is kept per boundary in the app's own
  preferences file beside the density choices.
- Config's **App preferences** section now lists every pane boundary that has been
  dragged — its size, and a **restore** that puts it back where the design had it. A pane
  width is the one remembered appearance a person can set by accident, and until now the only
  way back was `Enter` or a double-click on the boundary itself, which nothing said. A
  boundary still at its default is not listed, so the section does not grow five rows that all
  read "default".
- **Restore the pane widths** in the command palette, with no key, forgets every
  remembered boundary at once.

#### design

- `--splitter-thickness`, `--pane-step` and the five `--pane-min-*` / `--pane-max-*`
  size tokens, with `PANE_GEOMETRY` in `@orca/design` for the arithmetic a `var()` cannot do;
  `.orca-splitter` in the component layer. A pane's width is now
  `var(--pane-<boundary>, var(--<token>))`, so the token stays the single statement of the
  default and a dragged width is an override of it.

### Changed

#### app

- the Electron smoke test now *measures* scrolling rather than taking the
  stylesheet's word for it. With the window shrunk too short for any surface, each surface and
  the docked panel have to overflow the box they say they scroll, take a scroll to its end,
  and have their last content on screen when they get there. The renderer's sweep runs under
  happy-dom, which has no layout engine and so can only check the declaration.
- the run tree's share of the Runs left column is remembered as a **ratio** rather
  than a height in pixels, so a split chosen on a tall monitor is the same split on a laptop.
  It is the one boundary between two stacked panes, where what a person chooses is "more tree
  than timeline" and not a length; the four boundaries between two columns are still px,
  because a side pane is sized to what it holds. The drag, the arrow keys and the separator's
  reported position are unchanged.

#### design

- `.orca-attn__row` is bound to `--row-h` like every other row class, rather than
  being padded to a height of its own. The Attention surface's failed-runs and running-runs
  lists are virtualised, and the virtualiser reads a row's height back off that token, so a
  padded row was a row the window arithmetic was wrong about. The app's own correcting
  modifier is gone with it.
- `.orca-agent__health` — the glyph-and-word an agent card leads with — is in the
  component layer next to `.orca-agent__name`, where the rest of the card already was. It was
  written in the Agents surface's own stylesheet because nothing named it here.

### Fixed

#### app

- surfaces no longer clip content that outgrows the window. The Attention surface
  scrolls at its root, so gates and permission asks below the fold are reachable instead of
  silently cut off, and the failed-runs list keeps a floor rather than being squeezed out by
  a tall stack of cards.
- the docked panel scrolls its body, so anything a surface puts in the dock — the
  Plan inspector today — is readable to the end whatever the window height, with the panel's
  header staying put above it.
- the Agents surface scrolls its cards again in a short window. It is a split
  layout — cards beside the policy inspector — but it scrolled at its root, and the split
  under that root shrank to the window while the host sections and the claims inside it
  spilled out below its bottom edge: the scrollbar moved a box the content had already left,
  so the claims were unreachable. The cards column is the scroll region now, the summary
  above it stays put, and the inspector beside it still scrolls on its own. Found by the
  measuring smoke test in the same release (#277).

#### design

- `.orca-main` and `.orca-panel` are bounded by the window (`min-height: 0`)
  rather than stretching past it, which is what gives a scroll region inside a surface a
  height to scroll against; `.orca-panel__body` is the dock's scroll region.

## 0.5.0 - 2026-09-21

### Store format

A `.orca` store now has a `<file>.lock` beside each of its document collections —
`requests.json.lock`, `work-items.json.lock`, `plans.json.lock` and so on — because every
`JsonFileDocumentStore` mutation runs inside that lock (#196). The lock is created when a
write happens and removed when it finishes, so one is only on disk while somebody is
writing, or after a process died mid-write; a stale one is broken by the next writer on the
same rules the JSONL logs have always used, and a lock file is never a thing to clean up by
hand. Nothing reads them but ORCA, they carry no data, and a store copied or committed with
one in it loads exactly as it would without.

The collections themselves are written through a temp file named with a random tag rather
than the writing process's pid alone, and flushed before the rename, so a crash or a power
loss mid-write can leave a `<file>.<pid>.<tag>.tmp` behind but can never leave the
collection itself half-written. A leftover `.tmp` is safe to delete.

An artifact's body is now bytes rather than a UTF-8 string, so a PNG, a PDF or any other
binary an agent produces round-trips through the store intact. **No field was added to
`artifacts/index.jsonl` and no blob has to be rewritten:** a blob is still a file named by
the sha-256 of its content, and hashing a string in Node hashes its UTF-8 bytes, so every
blob an existing `.orca` store holds is already the same file under the same name. An index
written by an earlier ORCA loads unchanged.

One value written into the index does change meaning. `size` is now the body's length in
**bytes**; it was its length in characters, which was the same number only for pure ASCII.
Nothing computes with it — it is what the artifact panel shows and what `artifacts.get`
quotes when it declines to carry a body — so an old row's `size` is read as it was written
and is at most slightly low on prose with an em dash in it. New rows are exact.

### Added

#### agents

- `replacePermissionPolicyFile` and `parsePermissionPolicyDocument`, the
  operator's half of the sidecar writer.

#### app

- `window.orca.plan` and `window.orca.claims.release` on the preload bridge, so the
  Plan surface (#170) and the palette's write actions (#178) have something to call.
- the Plan surface — what is coming, why it is not moving, and what it depends on.
  The schedule table lists every work item in the order the scheduler put it, with its
  classification, slug, title, priority score, risk exposure and the run holding its claim;
  the badge's **why** opens the scheduler's own explanation, word for word, in the app's one
  popover. `orca://item/<slug-or-id>` lands here with that item selected and its explanation
  open, which is the last line of the deep-link table that named an unbuilt screen.
- the Plan sidebar is requests and filters, not a list of sub-screens (option B in
  `docs/design/80-dependency-graph-options.md`). Classification, status and request are
  `items.list` parameters the daemon applies to the whole plan; the text field narrows what
  is held, and the count says which — "3 of 9 items". The counts beside each classification
  are the plan's own.
- selecting a row opens the work-item inspector in the docked panel — the panel is
  a Plan surface as well as a Runs surface now. It shows the priority reasons verbatim, the
  item's dependencies with **both** the status stored on the document and the scheduler's
  live evaluation of it, the risks that name the item, and the claim as a link to the run.
  Every write on this surface is still the palette's (#178).
- a Journal mode over the plan journal: newest first, one row per entry with the
  daemon's own summary line and the origin that wrote it, paging backwards with "Load
  earlier entries". The surface repaints from `plan.changed` and never polls — a frame's
  `kinds` say which lists went stale, and a sequence number already folded is dropped.
- the object header gained a mode segmented control, a new `ObjectHeader` variant
  (`ObjectHeaderProps.mode`). It has two positions; the dependency graph (#171), the risk
  matrix (#172) and the decision matrix (#173) are absent from it rather than disabled,
  because a segment that never does anything is a dead end.
- a `plan-journal` scope in the keyboard map, for the second list on the screen —
  one `VirtualList` per scope, so `J` means "next" in whichever of the two the focus is in.
  `Enter` on a schedule row explains it. `docs/design/50-accessibility-and-keyboard.md` has
  the table; every key in it is in the command palette.
- the schedule table carries the **request** an item was decomposed from and the
  item's **own status**, which is not the classification beside it — the classification is
  where the scheduler put the item, the status is what the item says about itself, and an
  item is routinely `pending` *and* `ready`. The status is a plain chip with its own word
  and glyph; the tinted chips still mean a run status and nothing else.
- the table pages. `items.list` answers a window, so the surface sends its own
  `limit` and walks it with `offset`; "Load more items" appends the next page in place,
  leaving the rows and the selection where they are. The count is about what is held, so it
  no longer claims rows that were never read.
- a `plan.changed` frame re-reads the table *in place*. It used to blank it, which
  dropped the selection, tore the inspector out of the dock and put it back a tick later —
  a repaint is not somebody asking a different question. A filter still blanks it, because
  that is one. The inspector's dependencies and risks re-read on a frame too, so the stored
  status and the live evaluation beside it cannot drift apart.
- the plan journal's rows are selectable. `J`, `K` and the arrows moved the scroll
  but never the selection, and `aria-activedescendant` was never set. `Enter` on a journal
  row still does nothing — those acts are #171's and #178's — but a screen reader is now
  told where it is.
- the docked panel opens on a *selection*, not on the inspector's content
  changing, so `⌘\` right after clicking a row no longer closes a panel that comes straight
  back. And a deep link is acted on once: `orca://item/<slug>` no longer drags the surface
  back to Schedule on every later frame.
- a `schedule.explain` that fails is shown as an error rather than as one of the
  scheduler's lines — an error among them was a menu row a person could choose and copy, as
  though ORCA had said it about their work item.
- `window.orca.config.get` / `.set` on the preload bridge and `DaemonClient`.
  Plumbing for the Configuration and Agents surfaces (#175, #176); no UI yet.
- `workflows.list` and `workflows.get` on the daemon client and the preload bridge
  (`window.orca.workflows`), ready for the workflow viewer. No UI yet.
- the Config surface. `orca.config.yaml` as a form over the schema the daemon
  describes — a field per key with its dotted path shown, a `Menu` for an enum, a card per
  element of `agents:`, and whatever the schema cannot describe as read-only JSON — beside
  the raw file, editable, with **raw** on any field jumping to the line that key is written
  on. The save bar counts what would be written rather than what was typed, validates
  without writing, places the daemon's errors on the fields they name, and refuses to lose a
  draft when somebody else edited the file: `CONFIG_STALE` shows the conflict and offers
  **Reload**. `⌘S` saves, and the command palette lists it.
- Config shows the ADR 0009 permission sidecar as its second document (#266): each
  agent's effective policy in the order ORCA evaluates it, every rule chipped `config` or
  `sidecar`, the machine-written ones carrying when they were added and which tool call was
  answered "always", and the fallthrough named as the config's. It is readable here;
  editing grants is still to come.
- the app's own preferences — theme and per-surface density — are a section of
  Config, labelled as stored by the app rather than in `orca.config.yaml`, and save the
  moment they are chosen. There is still no settings screen.
- `orca://config` and `orca://config/permissions` open the surface on the document
  they name.
- the form and the save bar are absent, not disabled, in file mode and against a
  daemon whose `hello.methods` has no `config.set` — the method the button calls, which the
  connection snapshot now carries, rather than the `runs.control` capability above it.
  Disconnected and reconnecting keep the bar and the change count, with the reason on
  Validate and Save.
- a configuration draft survives going to another surface and coming back: the
  draft model is mounted above the surface switch, and the Agents surface's policy panel
  reads the same one rather than a second copy.
- an agent card carries **Permissions**, which opens that agent's policy as an
  inspector beside the cards: the whole effective policy in the order ORCA evaluates it, with
  the configured rules read-only — they are `orca.config.yaml`'s, and the panel links to the
  Config form rather than rewriting an array a person curated — and the `orca.permissions.json`
  grants editable. A grant can be removed, narrowed or widened by kind, path, path prefix,
  scope or title pattern, or added by hand, in which case it records the time and
  `granted for added by hand in the app` so a reader of the diff can tell it from one a run
  wrote (ADR 0009, #266).
- saving a grant sends the whole sidecar as `config.set` on the `permissions`
  document, over the Config surface's own draft model: the same `expectedRevision`, and the
  same refusal that never costs a draft — `CONFIG_STALE` shows the conflict, offers
  **Reload**, and what was edited is still there afterwards. Rules nobody touched keep when
  they were added and what for, and a fallthrough is never written into the sidecar.
- ORCA's own default rules are drawn as their own read-only group, **ORCA's
  defaults**, on the policy panel and on the Config surface's read-only view: no file holds
  them and `config.set` cannot address them, so there is no link out of the group and nothing
  to edit — writing a fallthrough in the config is what opts out of them (#140).
- the sidecar's round trip is lossless or it is refused. A key this app does not
  recognise rides through a save untouched, so editing one grant cannot delete a field on
  another; and a document with an unknown `version`, or a rule with no `match` or an unknown
  decision, shows the "cannot be edited here" state and points at the raw view rather than
  being rewritten into a shape it guessed at. A sidecar somebody hand-wrote with its keys in
  another order now counts one edit as one change rather than counting every row.
- a read-only daemon's policy panel shows its grants as text throughout. The enum
  menus already degraded; the path and pattern fields were boxes that quietly refused typing.
- a run answering "allow always" reaches the open policy panel through
  `config.changed`, so the rows are the file's rather than the ones that were read.
- a claim whose owning run cannot resume gets **Release**, with a confirmation
  naming the work item, the run it is taken from and what happens next; a claim the daemon
  would refuse says why on the control instead. What releasing did *not* fix comes back from
  the daemon in words and is both announced and shown on the row — a dead run's log never
  moves on, so the item can still read in-progress. Forcing a release out of a run that could
  still resume stays `orca claims release --force`.
- both are in the command palette as keyless actions on the object — *Edit
  permissions for `<agent>`* and *Release claim on `<work item>`*.
- neither control is drawn at all against a daemon with no `config.set` or
  `claims.release`; the policy is still readable there, because reading it is a read.
- ORCA still does not count auto-approvals. The policy panel says so where a count
  would have gone rather than tallying one in the client.
- the workflow viewer. `orca://workflow/<name>` draws a workflow as a graph —
  derived layout, never dragged — and `orca://workflow/<name>?run=<id>` draws the same graph
  with that run's path over it: the status glyph and word on each node it visited, the
  attempt count where it went round more than once, the node it is at now marked, and the
  nodes and edges it never reached faded. Pan by dragging the canvas or with a shifted arrow,
  zoom with `+` / `-` / `0`, move the selection with the arrows; the selected node's
  configuration is in the inspector beside it. The run header's "the workflow it executes"
  now opens the viewer with that run overlaid, instead of saying it cannot.
- the graph's layout is ORCA's own — `renderer/src/workflow/layout.ts`, no new
  dependency. Layers are longest-path dependency depth, order within a layer is the
  barycentre of a node's predecessors, and an edge that returns to a layer it has passed —
  `ai-sdlc`'s review verdict going back to the build — is drawn as a back edge routed above
  the graph rather than through it.
- a `subworkflow` or a `parallel` is collapsed by default and says how many graphs
  it is hiding; expanding one draws each nested graph in a group box of its own, named by the
  `parent::node::branch` id the daemon addresses it by.
- a run pinned to a version that is no longer the newest carries the `◷ pinned`
  chip, and the viewer says in words which definition is on screen instead — ORCA records the
  version a run started with but keeps no copy of it, so the graph drawn is always the one on
  disk and the viewer never implies otherwise.
- a `workflow` scope in the keyboard map, for a canvas whose arrows move between
  nodes rather than between rows. `docs/design/50-accessibility-and-keyboard.md` has the
  table; every one of its keys is in the command palette. A shortcut on a punctuation key now
  matches the press a keyboard actually makes: `+` is Shift and Equal, so the shift is
  spelling the character rather than modifying it and is dropped — `Shift+ArrowUp` and
  `Shift+Enter` are unchanged.
- the run header names the workflow a run executes *with the version it is pinned
  to* — `sdlc v2` on the run crumb, from the version the run recorded. Whether that version
  is still the newest is the viewer's `◷ pinned` chip, which needs the definition on disk and
  so stays where it is read.
- every write the daemon serves is in the command palette, as a keyless action on
  the object in focus: **Answer `<gate>`: `<option>`** for each option a selected card
  offers, **Cancel** and **Resume** on the run a card is waiting on or the run selected on
  Runs, **Start a run**, and on the Plan surface **Waive dependency on `<target>`**,
  **Decide `<key>`**, **Reopen decision `<key>`**, **Update risk `<key>`** and **Release
  claim on `<item>`**. Nothing was added to the chrome of any screen: the palette is the
  only place a phase-2 write has to be discoverable.
- the answer rows are the card's own options in the card's own order — the
  destructive one last, as `bindOptions` puts it — and they call the same `inputs.answer`
  path the card does. A free-text ask gets no rows: there is nothing to type into in a list
  of commands. "Always" stays on the card, where the button can say what it will actually
  promise.
- a destructive row confirms inside the palette rather than in a dialog. Choosing
  it swaps its label for the confirmation — *Cancel run-42 — confirm* — in the danger tone,
  and a second **Enter** commits; typing, moving the selection or **Esc** disarms it and
  nothing has been sent. A destructive row also never sorts first, for the same reason a
  gate's destructive option is never bound to `1`.
- **Start a run** replaces the palette's list with a picker of the daemon's
  workflows — name, id, version and node count — and starts the chosen one with the
  workflow's own vars, then opens the new run through the route table. **There is no vars
  form**: nothing in the protocol says what a workflow's inputs are called, so the row says
  what it starts with rather than offering fields it would have had to invent.
- a write the daemon does not serve has no row at all, and a daemon that is not
  answering keeps the rows with `useWritability()`'s own sentence beside them — absent where
  ORCA is a viewer, disabled with a reason where it is waiting.
- `runs.start` reaches the app for the first time: the daemon has served it since
  protocol 1.4 and nothing could call it until there was a workflow picker.

#### daemon

- `orca serve` answers all fourteen over `PlanService`. A plan read is one
  snapshot and one schedule per call, so an item arrives with the scheduler's classification,
  its priority score and reasons, its risk exposure and the run holding its claim at once; a
  `schedule.explain` returns `orca plan explain`'s lines word for word rather than a
  paraphrase. The writes journal with `origin: { kind: "human", actor: "daemon" }`.
  `orca serve --read-only` omits all five, from the dispatch table and from `hello.methods`.
- `orca serve` serves the workspace's configuration. `config.get` returns the
  raw text, the parsed document and a description of the config schema — field paths, types,
  enums, defaults — walked off `OrcaConfigSchema` rather than written out by hand.
  `config.set` takes a whole document or a list of field patches; a patch edits the YAML in
  place, so comments and formatting survive and no schema default is materialised into the
  file. A schema failure comes back as `CONFIG_INVALID` with the errors keyed by dotted path
  (`hosts[1].type`), and `validateOnly` reports them without writing. A write against a
  revision the file no longer has is refused with `CONFIG_STALE` rather than overwriting
  what landed in between.
- `config.set` reloads nothing — the daemon goes on serving the configuration it
  booted with until the next `orca serve`. It takes no run lease and appends no event, so
  editing the config while a run is in flight disturbs neither.
- `config.get` returns the ADR 0009 permission sidecar
  (`orca.permissions.json`) as a second document beside `orca.config.yaml`, each with its own
  path and its own revision, and reports the effective permission policy per agent — the
  configured rules first, then the sidecar's, then the built-in defaults, in the order
  `decidePermission` matches them, each labelled with where it came from (`config`,
  `permissions`, `default`) and carrying its `addedAt` / `grantedFor`. A client can now show
  why an agent was allowed something without re-implementing the layering.
- `config.set` on the `permissions` document writes it through the existing
  writer in `@orca/agents`, under the same `link()` lock and in the same fixed key order, so
  an operator editing a grant and a run answering "allow always" both land instead of one
  silently overwriting the other. A document carrying a `default` is refused: answering one
  prompt must not change the answer to every other one.
- `config.changed` is pushed when ORCA writes the sidecar itself, not only when
  a client does, so a screen watching the policy sees a grant a run just recorded.

#### daemon/cli

- `claims.release` over the wire — the daemon half of `orca claims release`
  (#88). Refused while the owning run could still resume unless `force`, and it answers with
  the same "still in-progress" note the CLI prints.

#### design

- `SCHEDULE_PRESENTATION` carries a glyph as well as a word for each of the five
  classifications, so a schedule badge is never its tint alone (rule 4). The wire's two
  settled classifications, `done` and `failed`, have no badge and are drawn with
  `StatusChip`'s succeeded and failed; `component-api.d.ts` says so. Five `col-*` tokens for
  the schedule table's fixed columns, and a `plan` crumb type.
- a `workItemStatus` vocabulary in `semantics.json` — the word and glyph for
  each of the seven work-item statuses, reusing the glyphs of the run statuses and schedule
  classes that mean the same thing. No `fg` or `bg`: it is drawn as a plain chip, so colour
  is not one of its channels. `col-request` and `col-status` size the two new columns.
- `Menu` takes an optional `note` — something a popover has to *say* rather than
  offer, for an error where a list of choices was expected. It is not a `menuitem`, is never
  focused, typed to or chosen, and a menu with a note and no items still opens; focus lands
  on the list itself so `Esc` still returns to the trigger.
- `Menu` takes an optional controlled `open` / `onOpenChange`, for the one case
  a surface cannot press a trigger itself: a deep link that has to arrive with the
  explanation already open. Everything else — focus in and back, `Esc` through the layer
  stack, the roving keys, the placement — stays the primitive's.
- `node-w`, `node-h`, `layer-gap` and `rank-gap` tokens, and `GRAPH_GEOMETRY` in
  `@orca/design` — the four of them as numbers, because an SVG path's `d` cannot reference a
  custom property. `WorkflowNode` is built and `component-api.d.ts` says so.
- a back edge is dotted, not dashed — `--stroke-dash-back` beside
  `--stroke-dash-untaken`, and a legend row for it. "Runs backwards" and "was not taken" are
  different facts about an edge and an edge can be either, so they are no longer one stroke.
  A pinned run's chip is a chip tone rather than `--status-running`, and a selected node is
  `--surface-selected` plus an accent rail rather than an accent outline that read as the
  focus ring.

#### protocol

- the plan surface, at protocol 1.7. Nine reads under the `plan.read`
  capability — `plans.list`, `plan.get`, `items.list`, `schedule.get`, `schedule.explain`,
  `dependencies.list`, `risks.list`, `decisions.list`, `journal.list` — five writes under
  `plan.write` — `dependencies.waive`, `decisions.decide`, `decisions.reopen`,
  `risks.update`, `claims.release` — and a `plan.changed` notification carrying which kinds
  of thing moved. Nothing in the new views carries a date estimate.
- `config.get` and `config.set`, the `config.changed` notification and the
  `CONFIG_STALE` error code; protocol 1.7. `config.get` is a read under `runs.read` and
  `config.set` a write under `runs.control`, so a `--read-only` daemon answers the first and
  does not have the second.
- `workflows.list` and `workflows.get` (protocol 1.7), the workflow files as a
  display graph: nodes with the per‑type fields a viewer shows, edges with their conditions
  and labels, and the graphs written inline inside a `loop` or a `parallel` carried under the
  `parent::node` ids the engine addresses them by — so a nested graph can be drawn where it
  is or fetched again by id. Both are `READ_METHODS`, so `orca serve --read-only` answers
  them. `WorkflowView.versions` is which versions of a workflow the daemon can *see* — the
  one on disk plus the ones the store's runs recorded — and `workflows.get` still serves only
  the one on disk, because ORCA keeps no copy of the definition a finished run used.
- `runs.get` gains an optional `traversal`: the nodes a run took, in order, one
  entry per attempt, with the status, the timestamps, the child runs a container spawned and
  `viaEdge` — which edge of the definition the run arrived on. An edge nobody authored is
  never invented: a retry, a run resumed mid‑graph and a workflow the daemon no longer has
  all leave it absent.
- the `workflows.changed` notification. Nothing emits it yet and that is
  deliberate — there is no workflow reload path in the runtime — so a client may subscribe
  now and will hear one when workflow editing can honestly send it.

### Changed

#### agents

- an `ask` that has no human-input channel at all is now recorded as
  `ask:no-answerer` rather than a bare `ask:cancelled`, because "the policy wanted a person
  and there was none" is the one a reader of the log has to act on. It was already refused
  rather than parked — a permission cannot outlive the session that raised it — so it fails
  the tool call and not the run.
- the ACP session evaluates the *effective* policy rather than the configured one.
  It read `agents[].permissions` straight from the parsed config, which was right only for as
  long as parsing injected the default rules into it; now that they are an explicit layer,
  `openAcpSession` applies it. Without this an agent with no `permissions:` block would have
  been asked about reading files in its own workspace.

#### app

- Attention lists the runs that are in flight when nothing is waiting and nothing
  has failed, instead of saying "nothing needs you" over a blank page. It is the app's
  landing screen, and a person whose runs are all moving was being told the one thing they
  did not need to know while the one thing they did — what is actually running — was
  withheld. The rows are the failures' rows, `Enter` opens the selected run, and a running
  run is still not a tier and is still not in the waiting count: it appears here and only
  here, and the moment anything waits or fails the tiers above take the screen back. No
  second subscription — one more read on the page, folded into the feed the surface and the
  title bar already share. With nothing waiting, nothing failed and nothing running, the
  empty state stands, because then it is true.
- the sidebar reads its order, words and glyphs from `@orca/design` instead of
  declaring them. Every item keeps its label as its accessible name and its `⌘1`–`⌘5`
  address at every width; the expanded sidebar is unchanged.

#### build

- a rendered release section is grouped twice — by change type, which is the
  fragment's `<section>` and has always been `### Added`, and inside that by change target,
  which is the bullet's own area prefix and is now `#### app`. The prefix is lifted out of
  the bullet into the heading, so nothing is said twice, and a fragment whose bullets name
  different targets is split between them rather than filed under the first. Targets render
  alphabetically; entries inside one keep their issue order. This is the body of the
  `release: vX.Y.Z` pull request as much as it is `CHANGELOG.md` — v0.4.0 was fifty bullets
  under four headings, and "what moved in the part I use?" had no heading to answer it.
  Bullets with no prefix, which is what `store` prose is, render ungrouped above the
  headings exactly as before.

#### core

- an agent that declares no `permissions:`, or declares one and leaves `default:`
  unset, no longer gets `default: allow`. The policy it gets instead allows reads, searches, edits, deletes
  and moves **inside the run's workspace** and asks about everything else — `execute`
  wherever it runs, the network, any path outside the workspace. `execute` is asked about
  because ORCA sees a shell command only as the permission title: the agents that matter run
  commands in their own process rather than through ACP's `terminal`, so there is nothing to
  scope the grant by. This is a property of the agent and not of how the run was launched, so
  one config behaves one way. The defaults are ordinary rules and they are the **last** layer:
  configured rules are matched first, then `orca.permissions.json`, then these, and then
  `default:` decides whatever none of them matched. So a hand‑written `deny` still wins, and a
  `reject_always` recorded in the sidecar beats the default allow that made the prompt appear
  (ADR 0009). Spelling the default rules out in your own `rules:` is not a no‑op: it moves them
  ahead of the sidecar, where a recorded `reject_always` can no longer reach them.
- **writing `default:` at all opts an agent out of those default rules** — `ask`
  exactly as much as `allow`. `permissions: { default: ask }` with no rules now means what it
  says: ask about everything, in‑workspace reads included; it is no longer the same policy as
  leaving `permissions:` off. `permissions: { default: allow }` is the other end and is the
  right thing for a sandbox. If you had `default: ask` written down and want the workspace
  allows back, delete the line.
- `orca.config.yaml` parses to exactly what it says. The default rules used to be
  injected into the parsed config, so anything that read it back — `orca demo`'s generated
  config, `config.get`'s per‑rule provenance — reported rules nobody had written as if an
  operator had written them.
- a permission rule can match on `scope: workspace | outside-workspace` — whether
  every location of the tool call is inside the run's workspace or any of them is not. It is
  the one match that needs no path written down, because the path it is about is the run's
  own. A call with no locations at all matches neither and falls through to `default`.

#### daemon

- `runs.events` and a subscription resuming from a cursor take that page rather
  than reading the whole log and cutting it in memory. Scrolling a run whose log is tens of
  thousands of `agent.update` lines now costs a page; the answers are unchanged.
- `artifacts.get` still declines a binary body — it is the JSON-RPC wire that
  will not carry 200 MB, not the store any more — and the size and media type it names in
  `omitted.detail` are now the real ones.

#### design

- the five surfaces have designed glyphs — ◆ Attention, ☰ Runs, ⬡ Plan,
  ◉ Agents, ❋ Config — declared in `semantics.json` and bundled in the symbol face, so the
  rail the sidebar collapses to below 960px draws the same five shapes on every platform.
  They replace the placeholders the app had picked for itself, among them a ⚙ that no
  bundled face carried and so came from whatever the operating system had, and a filled and
  an outlined diamond that differed by a hairline on the two surfaces a person moves between
  most. The five are now told apart in greyscale at icon size: a solid diamond, three bars,
  a hollow hexagon, a ring round a dot, a radial burst. Attention keeps the waiting status's
  ◆ on purpose.

#### engine

- `humanInput: { mode: auto }` refuses an agent `ask` permission rather than
  answering it with the agent's first option. A permission request's options are the agent's,
  in the agent's order, and the first of them is conventionally "allow once" — so taking it
  turned every `ask` in an unattended run back into an `allow`. Gates and questions are
  unchanged, and `option:` still answers a permission when it names an id the agent offered.
- an artifact's `size` is its length in bytes, not in characters.

#### store

- `EventStore.readRange(runId, { after, before, limit, types, match })` reads one
  page of a run's log, and `lastSeq(runId)` reads the end of it. The JSONL store scans to the
  page a chunk at a time and stops there — forward from the start for `after`, backward from
  the end for `before` — so neither the file nor its parsed events are ever held whole.
- `ArtifactStore.put` takes a `string` or a `Uint8Array`, and `bytes(id)` reads a
  body back byte for byte. `content(id)` still returns UTF-8 text and is unchanged for every
  caller ORCA has today.

### Fixed

#### agents

- "Allow always" now takes effect. The `orca.permissions.json` sidecar (ADR
  0009) was written but never read at session time, so a standing grant a person recorded
  was asked about again on the very next tool call. `session/request_permission` now
  evaluates the agent's configured rules, the sidecar and the defaults together, re-reading
  the file per ask, so a grant recorded mid-run applies to that run's next tool call.

#### app

- an artifact diff against an empty version no longer counts a removed line that
  does not exist. `"".split("\n")` is one empty string, so v1 of an artifact — or a body a
  tool recorded as the empty string — diffed as a file of one blank line and the panel said
  "1 added, 1 removed" for what is a pure creation. An empty *body* now contributes no
  lines, in either direction: a creation reads "1 added", an emptied artifact reads "1
  removed", and two empty versions are no change at all. The gutters and the line bodies
  were always right; only the sentence above them lied. Splitting is unchanged, so a file
  whose one line is blank is still a file with a line in it.
- a chosen store whose daemon will not start is a failed open rather than a silent
  attachment to whatever else is listening. **File ▸ Open a store…** used to report the
  failure and then carry on to `ORCA_DAEMON_URL` or `127.0.0.1:6722`, so a store on a USB
  drive that could not be served showed some other store's runs under a banner naming the USB
  path as read-only. It now builds no client and opens no stream: the daemon it stopped on the
  way in stays stopped, the status bar reads `disconnected`, and the reason names the path on
  the console. The fallback is unchanged for the launch case, where the daemon that would not
  start was the placeholder over the home directory and the one on the default port is the
  daemon the app expected anyway.

#### cli

- `orca serve` advertises `plan.read` / `plan.write` only when it actually serves
  the plan methods, instead of always. A client hiding a plan surface on the capability now
  hides it at the right times.
- `orca` installs `unhandledRejection` and `uncaughtException` handlers at its
  entry point. Anything that escapes a command is logged with its ORCA code instead of
  arriving as Node's default crash, and `orca serve` keeps serving through it — one run's
  failed append used to lapse the lease of every other run the daemon was driving.

#### daemon

- `config.set` no longer drops a permission grant recorded while the operator's
  form was open. The `CONFIG_STALE` revision check and the write were two unsynchronised
  steps, so a run answering "allow always" between a client's `config.get` and its
  `config.set` landed in the window between them — and since `config.set` is a replace and
  not a merge, the save then wrote the grant away with nobody told. The revision is now
  re-hashed inside the lock the write takes: the sidecar's own `link()` lock, via a new
  `expectedRevision` on `replacePermissionPolicyFile`, and `<configFile>.lock` for
  `orca.config.yaml`. Two saves made against one revision can no longer both land; the second
  is refused with `CONFIG_STALE` and both revisions, which is what it was always supposed to
  be.
- `runs.start` and `runs.resume` report a lease taken by (or taken away for)
  another process as `RUN_LEASED_ELSEWHERE`, the way `runs.cancel` already did, instead of an
  unclassified internal fault with no run id on it.
- `claims.release` is served by any daemon that drives runs, not only one that
  also has a plan. It has always been in the `runs.control` capability's method list on the
  wire, and it needs no plan at all — but it was behind the plan's writing half, so a daemon
  over a store with no plan in it advertised the method and then answered "unknown method".

#### design

- the command palette's field draws a focus ring again. It carried the system's
  one `outline: none`, deferring to a ring on the palette that was never written — so ⌘K put
  focus into the only focusable thing on screen and nothing indicated it. The suppression is
  gone rather than the compensating ring being invented: the field takes the same
  `:focus-visible` ring as everything else, from `--border-focus`, because one ring keyed the
  way the spec keys it is better than a second one on the overlay that would also draw itself
  after a mouse click. Its offset is inset by the ring's own width, since the overlay clips
  its content and a full-width field would otherwise lose three sides of an outward ring.
  Nothing in the component layer or the app's stylesheets suppresses focus now (RULES.md
  rule 10), and the test that allowlists suppressions is down to an empty list.
- the component layer has a `.orca-visually-hidden` utility — in the
  accessibility tree, nowhere on screen — so nothing app-side has to rewrite the clip. The
  polite announcer wears it and `app.css` is back to the window filling the window, which
  takes the app's `orca-allow-literal` count to zero. One note moved with the class and is
  now the only one in the tree: a single exemption covering the `1px` box that keeps the
  element rendered, arguing the permanent case rather than naming an issue to wait on —
  `display: none`, a zero box and `visibility: hidden` each drop the element out of the
  accessibility tree in some screen reader, which for a live region is not "hidden" but
  "off". It is a class and deliberately not a component: its callers are a `div`, an `h2`
  and a `label`, and a wrapper would have to pick one.

#### engine

- an interpreter whose run lease is taken away stops without writing to the log
  it no longer owns. It used to abort the run and then append `step.cancelled` and
  `run.cancelled` through the same context — into the log the operator had just handed to
  another interpreter, which cancelled the run the takeover was meant to continue. A lost
  lease is now told apart from a cancel we own: the interpreter logs why, closes its agent
  sessions, writes nothing, and raises `RUN_LEASED` to whoever called `run()`. The run is
  left exactly as its last write found it, for the new holder to re-attempt.
- attaching to a run takes the lease *before* it reduces the run's log, so an
  attach refused with `RUN_LEASED` leaves no half-read state behind for the next one to
  reuse. A finished run is still read without a lease and still never leaves one on file.
- a lease lost in the moment between being taken and the run's log being loaded
  refuses the run rather than driving it. That window was the one the heartbeat could not act
  on — it fired, found no interpreter to stop, and returned — and the attach then went on to
  execute, and write, holding no lease. It now raises `RUN_LEASED` as soon as there is a
  context to stop, having written nothing.
- a failed `agent.update` append no longer ends the process. The streamed
  output of a turn goes onto one serialised chain rather than a fire-and-forget promise per
  update, so a store that refuses a write — a torn lock file, a full disk, a store directory
  that went away — is caught, logged once against the step, and surfaced when the turn ends
  as a `STORE_WRITE` failure of that step, which the node's retry budget then applies to.
  Coalescing is unchanged: the buffer still flushes at 4000 characters and when the kind of
  update changes.
- an artifact that is in the index but whose body cannot be read no longer renders as
  an empty string. The read raises `ARTIFACT_MISSING` naming the artifact, its version and its
  content hash, so the step fails and the retry policy or a person decides, and the failed read is
  not cached — the next render tries again once the store is whole.

#### store

- two processes over one store no longer lose each other's documents. A
  `JsonFileDocumentStore` collection used to be read once and rewritten whole from that
  first view, so a long-lived `orca serve` beside a one-shot `orca plan decide` wrote back a
  stale map and dropped whatever the other had written in between — and never saw it on a
  read either. The cache is now trusted only while the file's `{ino, size, mtimeMs}` is
  unchanged, so every `get`/`list` picks up another writer's work, and every
  `put`/`putMany`/`delete` runs inside the `<file>.lock` lock, re-reading under it before it
  renames the new collection into place. Requests, work items, plans, dependencies, risks
  and decisions are all covered; writes are still coalesced, still atomic (tmp + rename) and
  the on-disk format is unchanged.

## 0.4.0 - 2026-09-21

### Store format

Two event payloads grew, and both old shapes still read, so **an existing `.orca` store needs
no migration** — point this release at one and it replays as it did, including runs parked at a
gate.

`agent.update` now carries the tool call's arguments and its result alongside the title and
status it already had. Each is capped at 2,000 characters when the event is written, and stored
with the length it had before the cap, so a reader can say "this was 48,000 characters, you are
seeing 2,000" rather than guess: a tool call that reads a large file does not put the file in the
log. Both fields are optional, and every `agent.update` written before this release simply has
neither — a tool call row from an older run shows its title and offers nothing to expand.

`human.requested.options` was a list of strings and is now a list of records —
`{ id, label, consequence?, destructive? }`. `id` is what an answer carries, so a label can be
reworded without invalidating a `human.answered` already in a log. A bare string in an older log
reads as `{ id: s, label: s }`, which is exactly what it meant: the words were both the identity
and the label, and the answer recorded against them still matches. Gates written from here on
store records, so the two shapes coexist in one log without either being rewritten. Nothing in
this release produces a `consequence` or a `destructive` option yet; the fields exist so the
attention surface can carry them without a second store change.

Both changes are in the same discriminated union and landed together, deliberately: this is the
only store-format change in v0.4.0, and the cost of one grows with every real event log.

No change to an existing `.orca` store: the event log, plan journal and artifact index are
untouched, and so is `orca.config.yaml`.

There is one new file, and it is not in the store. `orca.permissions.json` appears beside
`orca.config.yaml` the first time someone answers an agent's permission prompt with
"always"; until then it does not exist, and a workspace without one evaluates permissions
exactly as before. It is a project file rather than store state on purpose — the grants in
it are meant to be reviewed — so decide whether to commit it or ignore it the way you would
any other file in the repository. Committing it is the intended default.

The `permissions:` rules in `orca.config.yaml` keep their meaning and keep their precedence:
they are evaluated before anything in the sidecar. A rule may now match on `path:` (one
exact location, resolved against the run's workspace when relative) as well as the existing
`pathPrefix:`; configs written before this release parse and behave unchanged.

Two event payloads grew, both additively, and neither old shape stops reading, so **an
existing `.orca` store needs no migration** — point this release at one and it replays as it
did, including runs parked at a gate.

`human.answered` gains `note`: the free text a person writes beside their answer. It was
accepted by `inputs.answer` and by `orca answer` before, and it went to the *operator's* log,
because the event had nowhere to put it — reasoning that a person believed they had attached
to a decision, living instead in whichever terminal the daemon was logging to. It is now
recorded with the answer. The run still branches on the answer alone. The field is absent on
every answer written before this release and on every answer given without a note, and it
must stay absent rather than render as empty.

`human.requested` gains `agent`: `{ id, hostId }`, the agent whose turn a permission ask is
holding open (#248). It is recorded rather than looked up because the `input.opened`
notification is a pure function of this one event, and a push that had to scan a log to say
who is waiting would turn every append into a projection. Only what the moment of asking
knows is stored; a host's *transport* is configuration, so it is resolved from the registry on
a read and never frozen here. A workflow gate has no agent and writes no field, and a
permission ask recorded before this release has none either — `inputs.list` answers for those
logs from the `agent.session.opened` scan it already did.

Not a store change, but in the same area and worth reading together: a workflow's gate and
decision options may now be records rather than words (#247). That is the *authoring* shape
in `orca.config.yaml`'s workflows; what the log holds has been
`{ id, label, consequence?, destructive? }` since v0.4.0's wave zero, and a bare word still
reads as an option that is its own id and label.

### Added

- **app:** `VirtualList`, the list substrate every list surface is built on: a window over
  fixed-height rows read from `--row-h`, a clickable status minimap over the whole list, a
  sticky context header that lifts only once content is beneath it, and `J`/`K`, the arrows,
  `Home`/`End` and the page keys registered in the keyboard map's `list` scope. The Runs
  surface is the first to adopt it, so a store of fifty thousand runs is a few dozen rows in
  the document.
- **app:** the Runs surface is a run tree. A run opens into its step groups, its earlier
  attempts, its child runs and the fan-out branches that never ran, from one `runs.get` per
  run and then `run.changed` and `step.changed` — never `agent.update`. `→`, `←`, `⇧→`,
  `Enter` and `F` are registered in the `run-tree` scope beside the substrate's movement
  keys, indentation stops at six levels with the ancestor chain in the sticky header, and a
  running run draws an indeterminate meter: ORCA has no completion percentage and none is
  invented.
- **app:** the event timeline, under the run tree: the selected run's log, paged backwards
  from `runs.events` and tailed forwards from `event.appended` and `agent.update`. A
  coalesced batch of agent updates is one row and says how many; a gate a policy settled
  renders quietly and names `gate:auto` rather than a condition the event does not carry.
  The sticky header shows the current step and the run's own cursor — "as of event *n*" —
  because sequence numbers are per run and the status bar's store-wide cell has no single
  number to show.
- **protocol/daemon:** `runs.events` takes a `stepRunId` filter beside `types`, which is how a
  step's output is read (#158). A step's output *is* the `agent.update` events it appended, so
  it is one filter on one method rather than the `steps.output` method the issue sketched — a
  second method would have meant a second cursor semantics for file mode and the read-only
  daemon to support. The filters are an AND, run-level events match no step, and the cursors
  stay the run's own sequence numbers, so paging back from a page's `prevCursor` crosses a trim
  boundary with no gap and no duplicate. One consequence worth knowing: a client buffers
  **events, not lines** — one `agent.update` renders many lines, so the design's "last 50,000
  lines" is a count of events on this wire.
- **app:** step detail and the agent output pane. A step says its node, attempt, agent, host
  and duration, lists the artifacts it produced as chips, folds its `agent.update` events into
  tool-call rows — arguments, result, and the permission ask that settled it — and streams its
  output as fixed-height lines at `row-log` over the list substrate. The stream follows or is
  held, offers **Jump to latest** with the count of new lines, buffers the last 50,000 events
  and pages backwards across the trim boundary with **Load earlier output**; `G`, `⇧G`, `/`
  and `N` / `⇧N` are on the keyboard map in the `stream` scope. A reconnection leaves
  `◷ paused — reconnecting` and `── reconnected hh:mm:ss ──` inline, where the gap fell. With
  a run selected and no step, the same pane is a minimal run summary. No cost and no token
  count: ORCA cannot supply either, so the header's sixth metric slot stays empty.
- **app:** the docked artifact panel. An artifact chip, a version strip and the panel's open
  state are one seam: the artifact is an address — `{ runId, name, version, compareWith? }` —
  held above every surface, so a step's chip opens it today and a deep link can open it later.
  `[` and `]` step versions in the `panel` scope, a body the daemon declines shows its reason
  in words where the body would have been, consumed-by links come from the run's steps, and a
  comparison renders as a line diff with `+` / `−` gutters, never colour alone. Markdown is
  raw: the rendered toggle is absent rather than disabled, because a renderer is a dependency
  decision (#245).
- **protocol/daemon:** `artifacts.list` and `artifacts.get` — the artifact index filtered by
  run, name, kind or producing step, and one artifact with its body (#159). `version` is
  monotonic per (run, name), so asking `artifacts.list` for one name in one run is the version
  list the docked panel steps through, and `artifacts.get` takes either an `artifactId` or the
  `runId`/`name`/`version?` triple a deep link carries. A body that is not text, or is past the
  call's `maxBytes`, is declined with the reason rather than served or refused: the panel still
  shows what the artifact is. Both are in `READ_METHODS`, so `hello` advertises them and a
  read-only daemon answers them; protocol version is now 1.3.
- **app:** `inputs.answer`, `runs.cancel` and `runs.resume` on the preload bridge, and an
  `alerts` channel beside it for the OS-notification half. `runs.start` is deliberately not
  there: starting a run needs a workflow picker the app does not have yet (#178).
- **protocol/daemon:** the control methods (protocol 1.4) — `inputs.answer`, `runs.resume`,
  `runs.cancel` and `runs.start`. The daemon takes each run's single-writer lease before it
  appends and refuses a run another live process holds, with that holder's pid and host,
  rather than waiting on it. Four new error codes say which refusal it was:
  `INPUT_ANSWERED`, `INPUT_OPTION_UNKNOWN`, `RUN_NOT_WAITING`, `RUN_LEASED_ELSEWHERE`.
- **cli:** `orca serve` drives runs by default and `--read-only` opts out, leaving the
  control methods out of the dispatch table *and* out of `hello.methods` and dropping
  `runs.control` from `hello.capabilities`. The port carries no authentication: any local
  process can call them, and the lease guards against a second writer rather than against a
  caller — said plainly in `orca serve --help` and in ADR 0008.
- **cli/daemon:** `orca answer` and `inputs.answer` are one shared function, so the CLI and
  the wire cannot drift on what answering a gate does.
- **app:** the Attention surface, and the first writes the desktop app makes. Permission
  asks and gates are cards — the question, the run and work item it belongs to, how long it
  has waited, the artifacts the decision is about as chips that open the docked panel, and
  the options with their consequence clauses — answered in place with `1`–`9`, `Enter`,
  `⇧Enter` for a note and `J`/`K` between cards, so five gates clear in five keystrokes and
  the count goes five to zero without navigating. The destructive option is never bound to
  `1` and is never the selection a card opens with — a person may still choose it, and then
  `Enter` sends it, because the rule is that it is never hit by accident, not that it is
  unreachable. A gate whose artifacts did not load has its
  options disabled with that reason on the control, and so does every answer when the
  connection cannot write — `useWritability()`'s sentence, verbatim, on a read-only daemon
  as much as on a dead socket. Answering "always" writes a standing rule into the workspace
  sidecar and the card reports what was actually written: it says "ORCA will not ask again"
  only when a rule was added, and says ORCA *will* ask again when the daemon could derive
  none. Failed runs are listed below the waits, out of the count. The same two cards are
  exported for step detail to render inline in a run.
- **app:** a step parked on a gate or an agent's permission ask renders that ask **inline in
  the run**, as the same card the Attention list draws and with the same controls — the
  design's requirement that a card be answerable where a person finds it, rather than only
  on the surface that collects them. It reads the one waiting feed the title bar's count
  comes from, so answering in either place moves the other and neither holds a second
  opinion about the number.
- **app:** one waiting count, in three places. `inputs.list` sends the number so that no
  client recounts it, and the title bar's `◆ n waiting`, the sidebar's Attention row and the
  dock badge are all that number — permission asks and gates summed, hidden at zero. It is
  read once, in the chrome, so it is live on whichever surface is showing.
- **app:** OS notifications, per the tier table and opt-in per tier. A permission ask
  notifies immediately, a gate sixty seconds after it was asked, a failed run when it fails;
  the default is permission asks only, with an unfocused-escalation interval that lets gates
  through when the window has been ignored. They coalesce — a second ask updates the count on
  the notification already showing rather than stacking a second behind it — and clicking one
  goes through the same route table a pasted link does: a waiting ask lands on its card, a
  failed run on that run, and an alert whose ask has since been answered on the surface,
  which is all there is left to say about it. A permission ask may take the person's attention
  only inside a window that already has focus, and nothing in the app raises a window at
  anybody. The preference lives beside the theme and the densities in `preferences.json`.
- **app:** the five connection states, decided once. A state machine in the main process
  (`src/main/connection-state.ts`) folds the WebSocket's own state, the bundled daemon's
  exit and the `hello` handshake into `live`, `reconnecting`, `disconnected` or `mismatch`,
  and pushes it to every window over a new `connection` bridge namespace. Leaving `live` is
  silent for five seconds, so a blip that resolves in 400ms changes nothing on screen; after
  that the status bar changes and a 2px stale rule appears under the chrome. The connection
  indicator has moved from the title bar to the status bar and carries the event cursor. A
  daemon that comes back speaking a protocol the app cannot type-check blocks once, with
  both versions, and leaves a persistent bar behind. The app also derives "can write, or why
  not" from the state plus the daemon's `runs.control` capability — absent means writes are
  unavailable and says so calmly, which is every daemon today.
- **app:** file mode. **File ▸ Open a store…** points the running app at any workspace,
  read-only: the daemon this process started is stopped, one is started with `--read-only` on
  the chosen directory, the client and the push stream are rebuilt and the connection machine
  is reset — with every bridge call in flight waiting on the switch rather than reading from a
  daemon that is being killed. There is no second store path in the renderer (ADR 0008): the
  read-only daemon omits `runs.control`, so every write is already absent, and the banner names
  the store and offers **Connect to a daemon**. The app also has an application menu for the
  first time, which is what carries those two commands and the standard clipboard roles.
- **app:** `orca://` deep links. The scheme is registered, the app takes the single-instance
  lock — so a second launch focuses the window that is open rather than opening another onto
  the same store — and a URL arriving on a cold start, through macOS's `open-url` or through a
  second launch's command line is resolved by one route table with the palette's jump row and
  **Copy link**, which every object header now offers. A link that arrives while no daemon is
  answering lands on the object's surface with its id shown rather than being dropped, and a
  URL this version does not understand says so with the URL in it. Two corrections to the
  design's table, made in the same pull request: an artifact link carries `?run=`, because
  versions are monotonic per (run, name) and a bare name addresses nothing; and
  `orca://item/…` and `orca://workflow/…` land on their unbuilt surfaces honestly rather than
  being errors.
- **app:** an `orca://run/<id>/step/<node>[.<attempt>]` link selects the row it names, not
  just the surface it is on: the run in the tree, the step in the pane beside it, and the
  timeline moved to that step's first event. Without an attempt the link means the latest
  one, which is the row the tree shows. A notification click is the same journey — it builds
  the ask's canonical URL and goes through the one route table every other arrival uses.
- **app:** the Agents surface. Every configured agent as a health card, grouped by the host
  it is spawned on, with the handshake state as a glyph and a word, both of its timestamps,
  the round trip of the last successful handshake, and — on a card that is down — the error
  that explains it. An agent nothing has contacted reads `unknown` and says so ("not
  contacted since the daemon started"): health is tracked in the daemon's process and never
  persisted, so that is the honest answer rather than a missing one. The list is read once
  and every later change arrives as an `agent.changed` push; nothing polls and nothing
  re-reads. What is claimed right now travels with the same read and is shown beside the
  agents, as the work item and the run holding it.
- **app:** the app has one polite live region, and the output pane is a `log` region that
  never speaks. The announcer is mounted once by the chrome and fed from the notification
  stream every surface already listens on — step transitions and terminal states only, in the
  design's own words ("build step failed, 3 attempts"), with a step's node name remembered
  from the frame that introduced it and its id said when no frame ever named it. The output
  pane now carries `role="log"` and the name of the step it belongs to, with an explicit
  `aria-live="off"` beside it: the role is what puts a step's output in the region list a
  person navigates by, and the `off` is what keeps forty lines a second out of their ear
  (RULES.md rule 11).
- **app:** an interruption card is named by its tier first — "gate, Ship release 1?" — the
  same status-first ordering the run rows and the agent cards already take, which is what
  makes a greyscale screenshot and a screen reader say the same thing.
- **release:** desktop and daemon artifacts, built from the tagged commit and attached to
  the release. The desktop app is packaged per platform by electron-builder — AppImage and
  archive on Linux, dmg and zip on macOS, NSIS installer and zip on Windows — and the
  daemon is the CLI bundled to one ESM file, shipped both inside the app and beside it.
  **Both are unsigned**: macOS quarantines them and Windows SmartScreen warns about them,
  and `docs/RELEASING.md` names the secrets that fixing it needs.
- **app:** a packaged desktop app starts its own daemon. It picks `ORCA_DAEMON_URL` if set,
  then the bundled daemon on a free loopback port, then the default local `orca serve`, and
  stops what it started when it quits. The workspace it serves is `ORCA_WORKSPACE` or the
  user's home directory until the app can choose one.
- **app:** a shortcut may have no key. `Shortcut.key` is optional, a keyless command takes a
  slot of its own in the registry (so the duplicate-key throw that finds real collisions is
  untouched), `handle()` cannot dispatch to one, and the palette renders its row with no chip
  beside it. **Cancel the run this is waiting on** and **Resume the run this is waiting on**
  are the first two: real write actions, reachable from the palette and nowhere else.
- **app:** the command palette lists objects. Navigation carries the ten most recent runs and
  the configured agents with their handshake health; Search covers step and artifact names.
  Every row is a canonical `orca://` URL opened through the route table, which is what keeps
  one resolver rather than three, and nothing polls: each source reads once and a `run.changed`
  or `agent.changed` drops what it holds. Event text and artifact contents are not searched —
  the protocol has no text-search method, and scanning every log in the store per keystroke is
  not a search.
- **app:** the bundled faces are checked by machine on Linux, macOS and Windows. A second
  job in the app smoke workflow launches the dev-only `#type` surface on all three runners
  and diffs committed per-platform screenshots of its two theme columns, with the bundled
  faces on and off, so a glyph that quietly falls through to the operating system fails a
  pull request instead of going unnoticed on the machine that happens to have the typeface
  installed (#213). It also asserts, without needing a baseline, that no bundled
  `@font-face` ended at `error` and that flipping the fallback toggle actually changes what
  is drawn. `#type` stays out of production builds exactly as before: the spec starts a Vite
  dev server and points the main process at it through `ORCA_RENDERER_URL`, the seam
  `pnpm --filter @orca/app dev` already uses. `docs/DEVELOPMENT.md` ("Screenshot baselines")
  has how the baselines are created and the one honest way to update them.
- **core:** a permission policy can be written, not only read. Answering an agent's
  permission prompt with "always" derives a rule from that one request and appends it to
  `orca.permissions.json`, a sidecar beside `orca.config.yaml`, layered *after* the agent's
  configured `permissions:` rules so configuration always wins. Rules carry the time they
  were added and the tool call they were granted for, because a standing permission grant
  should be readable in a diff. Paths are workspace-relative, so a grant still applies in the
  next run's git worktree; a `path:` match on a rule is new and exact, where `pathPrefix:`
  stays the hand-written broad form. The derivation refuses to widen — never a parent
  directory, never anything outside the workspace, and an `execute` grant is scoped to its
  command rather than to the directory it ran in — and refuses to write a rule around a run
  id or a temp path that could never match again, reporting the refusal so the caller can
  honour the answer just once. See ADR 0009.
- **agents:** handshake health per agent (#222). `AgentRegistry` now carries an
  `AgentHealthTracker`: every agent session the interpreter opens records a successful
  handshake with its round trip, and every spawn or handshake that fails records the
  opposite, so the Agents surface has a state to read instead of inventing one. The states
  are `unknown`, `ok`, `degraded` and `down`. `degraded` means the handshake succeeded only
  after a retry — there is deliberately no latency threshold, because ORCA has no data yet
  for a defensible round-trip bound over ssh; the round trip is recorded either way so one
  can be added later. Nothing polls: health only ever reflects sessions a run asked for.
  Health is held in memory only, so a restarted daemon reports every agent as `unknown`
  until it is next contacted rather than claiming `ok`.
- **protocol/daemon:** `agents.list` and `agents.ping`, and the `agent.changed` push behind
  them. Both are answered by a `--read-only` daemon: neither touches a run, a lease or a log.
  `agents.list` reports every *configured* agent — `unknown` for one nothing has contacted,
  never a fabricated default — alongside the claims that say what is being worked right now.
- **agents:** two timestamps per agent instead of one. `lastHandshakeAt` is when ORCA last
  established a connection; `lastSeenAt` moves with the agent's output, so a pooled per-run
  session that handshook an hour ago and spoke a second ago can say both. `agent.changed`
  fires from a listener on the health tracker — a handshake succeeding or failing, never the
  per-batch `lastSeenAt` refresh.
- **cli:** `orca ping <agentId>` calls the daemon's `agents.ping` when one answers on the
  configured address, so the result lands where the Agents surface can see it. With no
  daemon it handshakes in-process as before and says, in those words, that it recorded
  nothing.
- **app:** `VirtualList` takes a `scope` — `list`, `run-tree` or `stream` — so one screen can
  hold three lists and `J` still means "next" in whichever one the focus is in. One list per
  *scope* rather than one per screen; two in one scope still throws, which remains how a
  collision is found. It also takes `follow` with an `onHold` that fires once when a scroll
  leaves the end, and exposes `reveal(index)` and `shiftBy(rows)` on a ref — `shiftBy` being
  what a list that pages *backwards* needs, since without it "load earlier" throws a person
  back by exactly the page they asked for.
- **protocol/daemon:** `OpenInputView` and the `input.opened` notification carry `agent` —
  `{ id, hostId, hostType? }`, the same three fields and the same names as `AgentView`, so a
  client folds one vocabulary. A permission ask holds an agent's turn open and the card has
  to say whose; until now that was an `agents.list` away, and the attention surface's design
  forbids a card that needs a further call. It is optional because a workflow gate is nobody's
  agent: absence means no agent is blocked, never a field that failed to load. `hostType` is
  absent when the host has left the config, rather than guessing the commoner transport.
  Protocol version 1.6.

### Changed

- **tests:** the suite caps itself at four workers, or the machine's own default where that
  is lower (`VITEST_MAX_WORKERS` overrides). Vitest's default is one worker per core less
  one, so the suite's memory footprint was a property of whichever machine it ran on and
  nothing bounded what two concurrent runs cost. Measured on an 8-core box: 7 workers is 45s
  at 3,249 MB peak, 4 is 50s at 2,217 MB — 11% slower for a third less memory, since the
  suite is startup- and I/O-bound well before it is CPU-bound. The cap can only reduce
  concurrency, never add to it, so a 2- or 4-core CI runner is unaffected.
- **protocol:** `OpenInputView.options` and `input.opened`'s `options` carry the whole
  `GateOption` — `{ id, label, consequence?, destructive? }` — instead of an array of ids.
  A client could answer a gate it had no way to render; it can now show the label, the
  consequence clause and the destructive flag the design requires before offering a choice.
  `id` is still the whole of the answer, and a log written before the model changed still
  reads as options that are their own ids and labels.
- **app:** the Electron smoke test audits every surface that has been built rather than
  whichever one the window opened on. axe runs over Attention, Runs and Agents in both
  themes, with the failing rule ids in the message so a red run says what broke without
  anyone opening the report, and Plan and Config are asserted to be the unbuilt `StateView`s
  they still are — a screen that says "not built yet" would pass an audit and mean nothing
  by it. Alongside it, the greyscale guarantee is now checked rather than eyeballed: every
  status on the attention list, the run tree and the status bar is read out of the DOM and
  compared against the design system's own presentation maps, so a status carried by colour
  alone fails the build, and a `filter: grayscale(1)` screenshot of each is attached beside
  the assertion for the times the guarantee turns out wrong (#167). The audit's fixture adds
  a parked gate, a failed run and a second host on top of the `orca demo` store — the demo
  itself is unchanged, because it runs the workflow to completion on purpose.
- **app:** every element in the renderer that takes a component class now also takes the
  `.orca-text-*` class that class expects (#211). `components.css` stopped setting a type size
  in wave zero, so until now the chrome, the command palette, the Runs surface and the `ui/`
  primitives were all inheriting the shell's 14px instead of the chip's, the crumb's or the
  row's intended size — visible, but not obviously wrong, and nothing failed. 46 elements
  across 16 files change class names only; no markup, behaviour, prop or accessible name
  moved. `#preview` now renders each primitive at the size the design system intends.
- **app:** a test sweeps the `type:` notes out of `components.css` and asserts, over the
  rendered chrome, palette, Runs surface and every `ui/` primitive, that nothing carrying a
  noted class is missing its type class, carrying the wrong one, or carrying two (#211). The
  expected side is read from the stylesheet with `querySelectorAll`, so adding a `type:` note
  to a new component class is enough to put every element that takes it under the test — this
  is the guard the later v0.4.0 surfaces inherit rather than re-deriving.
- **design:** `components.css` no longer sets a type size anywhere (#211). The scale in
  `tokens.json` reaches CSS only as the `.orca-text-*` classes, so a style has one definition
  rather than two: a component class carries the ground, the box, the weight and the track,
  and the element it sits on carries its type class, named by a `type:` note on the rule. The
  two rules that need a size without the rest of a style — the shell root and the empty-state
  glyph — reference the new `--text-<style>-size` and `--text-<style>-line-height` custom
  properties, which the token build now emits beside the classes. 117 literal `font-size` and
  `line-height` declarations and 23 literal box dimensions went; `pnpm run lint:css` checks
  `components.css` in full, colours and lengths both, rather than for colours only.
- **build:** release notes are written as fragments in `changelog.d/`, one file per entry
  named `<issue>-<slug>.<section>.md`, and `node tools/release.js prepare` renders them into
  the dated `CHANGELOG.md` section and deletes them (#216). Two pull requests in flight no
  longer edit the same region of the same file; `## Unreleased` holds a pointer instead of a
  list, and `node tools/release.js notes --unreleased` prints what is pending. `notes
  <version>` still reads the committed changelog, so the published release body is unchanged.
- **build:** CI fails a pull request that changes `packages/` and adds no fragment under
  `changelog.d/`, so a missing release note is caught while the change is fresh rather than
  at release time (#218). Label the pull request `no-changelog` when the change genuinely
  needs no note.
- **cli/daemon:** the note on an answered gate is recorded in the run's log. `orca answer`
  takes `--note <text>` and `inputs.answer`'s existing `note` reaches `human.answered`
  instead of the daemon's own logger, so a client may show it as something the run holds —
  which the field's documentation previously had to tell it not to do. The run still branches
  on the option id alone; the note is the record of why.
- **app:** `reconnecting` becomes `disconnected` at backoff saturation — three consecutive
  failures at the 5s cap, about twenty seconds of silence. Against a daemon that has gone for
  good the status bar no longer reads "reconnecting… 4m" indefinitely. The rule is a fact about
  the retry loop rather than a stopwatch, so it survives a change to the backoff, and the
  subscription keeps retrying: this changes what is rendered, not what is attempted.
- **design:** the eight classes v0.4.0 wave 1 had to write in the app because nothing in the
  component layer named them are now in `components.css`, beside the things they vary:
  `.orca-stale-rule` (the 2px bar a reconnecting screen wears), the `.orca-dialog` family,
  `.orca-list` / `__scroller` / `__rows` and the two-line row variant, `.orca-bare` (the reset
  a mark that is also a button needs), and `.orca-minimap__tick--current`.
  `.orca-pane__head--sticky` no longer carries the lift — that is `--lifted`, so "sticks" and
  "something is passing under it" are two statements rather than one. `renderer/src/list.css`
  and `renderer/src/chrome/connection.css` are gone; the app writes no CSS of its own again.
- **design:** five tokens the layer kept reaching past — `row-log` (a line of streamed output
  is a row, derived from `mono-log`'s line height rather than restating it), `hit-min`,
  `mark-sm`, `col-time` and `col-lineno`. Five `orca-allow-literal` notes went with them, 38
  to 33. The minimap gutter is no longer a 4×3px click target: the mark still draws at
  `mark-sm` and the button around it is `hit-min` tall.
- **design:** `semantics.json` gains `agentHealth` — `unknown`, `ok`, `degraded`, `down`, each
  with the word and the glyph an agent health card renders, never colour alone, exported as
  `AGENT_HEALTH_PRESENTATION`. `unknown` is first because it is the honest default: health is
  tracked in the daemon's process and never persisted, so a daemon that has just started knows
  nothing about an agent until it contacts one. All four glyphs were already bundled.
- **protocol:** `agent.changed` is now one of the notification methods rather than a push
  beside them. It joins `NOTIFICATION_METHODS` and the `DaemonNotification` union, so
  `parseNotification` validates it and a client routes it off the one stream by name;
  `parseAgentChanged` is gone. It still carries no `runId` and no `seq`, because agent health
  lives in the daemon's memory and has nothing to resume from — a client that folds the
  cursor now tests for a `seq` rather than assuming one, which is the bug this fixes: the
  previous guard compared `runId`s, and on a store-wide subscription that comparison was
  already true. A daemon still sends it only to subscriptions that did not scope themselves
  to a run, and now honours `methods` for it like any other notification.
- **protocol:** `AgentView` gains `hostType` (`local` or `ssh`), taken from the host spec the
  agent's `hostId` names. It is absent when that host has left the config, rather than
  guessing the commoner transport.
- **protocol:** version 1.5. Both changes are additions — a method joins a list clients read
  by name, an optional field joins a view — so a 1.4 client keeps working and goes on dropping
  `agent.changed` as a method it has never heard of.
- **design:** the 32 `orca-allow-literal` notes left in `components.css` are gone, and the
  count is now zero (#244). They were never 32 numbers. `size` gains `bar-*` for a band of
  chrome — `bar-status`, `bar-pane`, `bar-title`, `bar-object` — because a bar is a height you
  read, not a height you click; `badge-*` (`badge-sm`, `badge-md`) for a mark that carries a
  word, which is why a chip, a key cap and a schedule badge sit below `hit-min` on purpose and
  a control may never borrow one; `mark-md` beside `mark-sm`, with `mark-port`,
  `mark-skeleton` and `mark-swatch` for the marks whose size is dictated by what they sit on;
  and `col-label`, `col-label-narrow`, `col-node-kind` and `col-matrix-axis` beside `col-time`
  and `col-lineno`. `control-*` keeps meaning "pointer target" and grows two rungs that do not
  loosen it — `control-xs` (a segment inside a group, where the group is the target) and
  `control-sm-5` (the half rung, named the way `space-0-5` is). `spacing` gains the other two
  half rungs, `space-1-5` and `space-2-5`, for the inline padding of a chip and of a button —
  `10px` had been written out twice for the same button. `border` gains `stroke-double`,
  because `border-style: double` needs three widths to draw two lines.
- **design:** two of those literals were arithmetic someone had written out as a number, and
  are now the arithmetic: a config label's top inset is half of what the control beside it is
  taller by, and the log caret is one hairline proud of the mono-log glyph. Both follow the
  type scale now instead of being re-measured against it.
- **design:** the hatch over the risk matrix's severe band is `hatch-period` with a
  `stroke-hairline` stripe rather than #244's proposed first permanent exemption. Rule 4 makes
  that hatch the second channel on severity, so its geometry is a design decision the system
  should be able to name, and a token it is. `components.css` and `docs/DEVELOPMENT.md` both
  say what a new note would now have to argue: not "no token names this yet" but "no token
  could sensibly name this".
- **core:** a `gate` or `decision` node's `options` may now be records —
  `{ id, label, consequence?, destructive? }` — as well as bare words. A workflow can
  therefore say what choosing an option *does*, and mark the one that destroys something, so
  the attention surface's two safety properties (show the consequence, never bind the
  destructive option to a number key) are properties of real gates rather than of fixtures.
  A bare word still reads as an option that is its own id and its own label: every workflow
  on disk keeps working and there is no migration.
- **core/engine:** everything mechanical about an option is its **id**, and always was —
  `defaultOption`, `autoOption`, the `when: "choice == '<option>'"` on an outgoing edge, the
  value a decision source has to produce, and the answer recorded on `human.answered`. A
  label is for a person and may be reworded without touching the graph or invalidating an
  answer already in a log. `vars.options` and the `fieldValues` an agent-sourced decision is
  validated against carry the ids, so a consequence clause never reaches a prompt as though
  it were a choice.

### Fixed

- **design:** `prefers-contrast: more` is honoured. `docs/design/50-accessibility-and-keyboard.md`
  has asked for it since the design system was written — swap `border-hairline` for
  `border-control`, fold `ink-tertiary` into `ink-secondary`, introduce no new palette — and
  nothing in the tree did it; only the `prefers-reduced-motion` half of that paragraph was
  ever implemented. It is two custom properties rebound on the shell root under the media
  query, so both themes keep their own values and no rule has to know the preference exists.
- **design:** stream rules and run-tree guides are drawn with CSS hairline borders instead of
  box-drawing glyphs, so a continuous guide reads as continuous (#212). At `mono-log`'s
  12px/18px a `│` is shorter than its line box, which left a gap at every line boundary and
  made a guide read as dashed. The line height stays — it is what makes a screen of log worth
  scrolling — and `docs/design/30-long-running-content.md` now records why the structure is
  borders rather than glyphs. The `#type` proof surface still draws its frame with real
  U+2500–257F glyphs, because proving the bundled faces carry them is its job, and it now says
  on the page that the gap there is expected.
- **cli:** `orca --version`, the `orca serve` banner and `hello.orcaVersion` report the
  release version — the root `package.json`, the one the tag and this changelog carry —
  instead of `@orca/cli`'s own `0.1.0`, which no release has ever been. Observable output
  changes: a `v0.4.0` daemon now announces `orca daemon 0.4.0` where it announced
  `orca daemon 0.1.0`, and the desktop app's connection details show the same string.
  `orca --version` is also a flag the CLI now answers at all: it printed the usage text and
  exited 1.
- **app:** a run that ended cancelled no longer reads as a run that failed. The timeline's
  gutter derived its marker from `run.completed` by treating every outcome that was not
  `success` as a failure, but `RunOutcome` has three values — so a run somebody stopped on
  purpose drew the same red tick as one that broke, while the *same* run ending through
  `run.cancelled` drew it correctly. The two now agree, which matters because the gutter is
  what a long run is scanned with (#249).

## 0.3.0 - 2026-09-19

### Store format

New directory `.orca/leases/`, one JSON file per held lease. Nothing reads it except the
process that wrote it, and an ORCA that never sees it behaves as before, so an existing
store needs no migration; leftover files from a killed process lapse and are cleaned up on
the next attach.

Nothing else in this release touches the store. The daemon and the desktop app only read
it — the read methods and the notification stream both project from the event log without
writing to it — and the app's own preferences live in `preferences.json` under the Electron
user-data directory, deliberately not in the workspace. An existing `.orca` store works
unchanged with everything below.

### Added

- **store:** `LeaseStore` — a single-writer lease with a TTL and a heartbeat
  (`InMemoryLeaseStore`, `FileLeaseStore`, `keepLease`), reusing the lock file's
  holder-identity and take-over logic. `Stores.leases` is new.
- **engine:** driving a run now takes the lease `run:<runId>` and heartbeats while attached,
  so a second interpreter over one store is refused with `RUN_LEASED` instead of
  interleaving its steps into the same log (#101). A lease whose holder stopped heartbeating
  — or whose process is gone on this host — lapses and is taken over on the next attach.
  `Orchestrator.listLeases()` / `breakLease()` are the operator's way in.
- **cli:** `orca leases [list | break <runId> [--force] [--keep]]`.
- **daemon:** `orca serve` and the packages behind the desktop app — `protocol` (the wire
  contract: envelope, `hello` handshake, versioning, error codes), `daemon` (HTTP transport
  and the method table; only `hello` so far) and `app` (an Electron shell that completes
  the handshake through the protocol package and nothing else). ADR 0008 records the
  layering.
- **design:** the desktop app's design system — `packages/design` (token sources, the
  generator, generated CSS and TypeScript tokens for light and dark, the CSS component
  layer, WCAG AA contrast tests) and `docs/design/` (the brief, brand book, UI rules and
  surface specs). `pnpm run design:check` in CI keeps the generated files current.
- **app:** the renderer is React, bundled by Vite, with `pnpm --filter @orca/app dev` for a
  hot-reloading dev loop against a running daemon (#145). Main and preload stay on the
  workspace's `tsc -b`; `pnpm run build` produces `packages/app/dist/renderer` alongside
  them. The production CSP (`default-src 'self'`, no `unsafe-inline`) is what ships — the
  dev server's wider policy exists only in memory. The import boundary from ADR 0008 now
  covers the renderer as well as `packages/app/src`.
- **app:** the React primitives over `components.css`, in `packages/app/renderer/src/ui`
  (#147) — `StatusChip` and `StatusDot`, `ScheduleBadge`, `ConnectionIndicator`, `Button`,
  `Chip`, `Card`, `Well`, `ConfigField`, `ObjectHeader` with the counterpart menu per crumb
  type, `StateView`, and `Text` / `Duration` / `Time` over the generated type styles. No
  primitive carries a literal colour, size or glyph: the statuses come from
  `STATUS_PRESENTATION` and the durations render two units at most, ticking at 1Hz off one
  clock shared by the whole renderer.
- **app:** `#preview` in a dev build renders every primitive in both themes side by side,
  driven by the design system's own lists. It is the visual review surface for the rest of
  the desktop-app milestone and is dead code in a production build.
- **design:** `STATE_VIEW_PRESENTATION` and `CHROME_GLYPHS` are generated from a new
  `stateView` and `chrome` section in `semantics.json`, so the state views' glyphs and the
  breadcrumb separator are covered by the bundled-font check like every other glyph.
  `components.css` gains `orca-well`, `orca-menu` and the object header's trail and
  disclosure classes.
- **app:** theme and density (#146). `data-theme` on `<html>` with a persisted preference of
  system, light or dark, cycled by `⌘⇧L`; `data-density="compact"` per surface root,
  toggled on the focused surface by `⌘⇧D` and remembered per surface. Preferences live in
  `preferences.json` under the Electron user-data directory, never in the ORCA YAML. The
  window's native background is the theme's `surface-canvas`, so opening in dark no longer
  flashes white. `installAppearance` sets the attributes before React mounts and
  `AppearanceProvider` hands components its actions, never its state; the keyboard map
  every shortcut registers with (`KeyboardMap`) is the seed of the palette's registry (#149).
- **design:** the generated `prefers-color-scheme` block now sets `color-scheme` too, so
  native scrollbars and form controls follow the OS theme when no `data-theme` is set.
- **app:** the window chrome (#148) — title bar (drag region, platform-detected insets, the
  connection state, the ⌘K affordance), a sidebar over the five surfaces that collapses to
  icon-only below 960px, a primary pane with an object-header slot, a docked panel that
  becomes an overlay below 1100px, and a status bar. Routing between the five surfaces
  lands on Attention by default; the primary pane is the surface root density is remembered
  by, and ⌘1–⌘5 and ⌘\ register in the keyboard map like every other shortcut, so the
  palette (#149) will list them. New tokens: `sidebar-width-collapsed`, the title bar's
  platform insets, and a `breakpoint` family for the two layout thresholds, exported as
  `BREAKPOINTS` in plain numbers because a CSS media query cannot read a custom property.
- **app:** the command palette and the keyboard map registry (#149). `⌘K` opens a palette
  on `surface-raised` over a scrim, with three sections in the order the information
  architecture sets — actions on the current object, navigation, search — and every
  registered shortcut listed with its key beside it. It opens and drives entirely from the
  keyboard, focus returns to where it was on close, and the title bar's `⌘K` affordance is
  now a button, so nothing here is reachable by keyboard alone or by mouse alone. Typing a
  run id or an `orca://` URL offers a jump row; resolving it is #165, so until then the row
  is listed and disabled rather than silently doing nothing. Search sources arrive with the
  surfaces that hold the data — no source is registered yet and the palette says so rather
  than inventing results.
- **app:** the keyboard map now resolves a keypress's scope from focus. A component owns a
  scope by marking its subtree `data-kbd-scope` (`scopeProps`), and a press is offered to
  each scope from the focused element outwards before `global`, so two surfaces can bind
  `F` without colliding. Inside a text entry only modified keys and `Escape` dispatch.
  `Shortcut` gained `section` and `detail`, for where the palette files it and what it
  says underneath.
- **app:** `Esc` goes through a transient layer stack (`LayerStack`): it closes the layer
  that opened last — the palette above an overlaid panel — and a layer holding an unsent
  draft swallows the key instead of discarding it. Nothing takes a draft yet; the rule now
  has somewhere to live when gate cards do.
- **design:** a `z` token family (`z-panel-overlay`, `z-palette`) so a floating layer's
  stacking order is a token like every other value, and `palette-width`,
  `palette-max-height` and `palette-offset-top` for the palette itself.
- **daemon:** the five read methods over `Orchestrator` — `runs.list`, `runs.get`,
  `runs.events`, `inputs.list`, `claims.list` (#150). They answer display read models from
  `@orca/protocol` (`packages/protocol/README.md` is the reference), not `RunState`: a run
  carries a name (work item, else request, else workflow), the eight-value `DisplayStatus`,
  durations and the wait it is in; a run tree carries every attempt, its child runs and the
  fan-out branches that never ran; `runs.events` pages a log by sequence number in both
  directions. `orca serve` now bootstraps the workspace's store, reports `runs.read` and
  lists the methods it serves in `hello`.
- **protocol:** `DisplayStatus` and the one fold onto it (`displayStatusForRun`,
  `displayStatusForStep`) — the engine's run statuses, outcomes and step statuses become the
  eight words `packages/design/semantics.json` draws, in one place, tested against that file
  so the two lists cannot drift. A run that claims to be running with no live lease behind it
  is `stale`.
- **core:** `@orca/core/schemas`, a node-free subpath carrying the domain model and event
  schemas. `protocol` takes its runtime schemas from there rather than the package root, so
  bundling the protocol for the renderer no longer drags `node:crypto` and `node:fs` in with
  it. The root still re-exports every one of them; only a browser bundle needs the subpath.

- **daemon:** `WS /socket` beside the HTTP endpoint, carrying the six `notification`
  messages off `Orchestrator.subscribe()` — `run.changed`, `step.changed`, `agent.update`,
  `input.opened`, `input.answered`, `event.appended`, each with the sequence number (#151).
  The HTTP path is unchanged and a read-only client never opens a socket; `subscribe` over
  `/rpc` answers `NOT_SUPPORTED` rather than "unknown method", and `hello` advertises the
  methods either way. Reconnect costs latency and never data: the daemon attaches its
  listener before reading the log and drops what it already replayed, so resume from cursor
  `n` yields `n+1` onwards with no gap and no duplicate. Agent output is coalesced to one
  frame per step per 100ms, and a held batch is flushed before any other notification for
  the run, so output never lands after the `step.completed` that ended it. `run.changed`
  and `step.changed` never carry `stale` — a lapsed lease is the absence of events, which
  no stream can announce. The socket fans out this process's event store, so a run appended
  by a separate CLI process still appears only on the next read (#196).
- **app:** the Runs surface (#152) — the first screen with real data behind it, and the
  proof of the whole path live. Fixed-height rows from `--row-h` with a status chip, the run
  name in mono, the workflow and version, elapsed or total duration and the agent; `J`/`K`
  and the arrows select, in the `list` scope of the keyboard map. Status filtering is a
  `runs.list` parameter so the daemon filters the whole store; text filtering is local to
  what is held, because the protocol has no text parameter. Updates arrive on `run.changed`
  and nothing re-reads the list; a notification for an unknown run is resolved with one
  `runs.get` and inserted. A lost connection keeps the rows, marks them stale and stops the
  clock rather than accruing an elapsed time against a daemon that is not talking.
- **app:** one `Menu` primitive carrying the popover contract for every popover after it
  (#202) — roving focus, `Home`/`End`, typeahead, `Enter`, and focus returning to the
  trigger on close including on `Esc`. Placement flips rather than clips, decided by a pure
  function over rects so it is testable where there is no layout engine. `ObjectHeader`
  consumes it; its own open state, `Escape` handler and outside-click listener are gone, and
  `Esc` is now only the layer stack's.
- **design:** `#type` in a dev build (#194), the proof surface for the bundled faces — every
  type style with real sample text, the statuses and connection states with their glyphs,
  `mono-id` pairs and a `mono-log` block, in both themes, all derived from `tokens.json` and
  `semantics.json` rather than re-declared. Its toggle swaps the bundled faces for the OS
  stack, which is the only way to see the silent failure #144 could not rule out: a glyph
  that falls through still renders, just in another typeface.
- **tests:** the renderer test kit (#154) — a helper that mounts a component in both themes
  against the real `tokens.css` and asserts on the token it resolves to, and a fake preload
  bridge whose read methods page and filter the way the daemon's does, from fixtures dumped
  from a real `ReadModel` run. Plus an Electron smoke test (Playwright's Electron driver
  against the built app and a demo daemon: the bridge loaded, the handshake reached the
  daemon, both themes, axe clean) in its own workflow, since `ci.yml` installs without the
  Electron binary. The renderer joins the coverage report.
- **tooling:** `pnpm run lint` now enforces rule 1 of `docs/design/RULES.md` (#153) — a CSS
  check rejecting hex colours, colour functions and names, `px`/`rem`/`ms`/`s` quantities
  and bare `z-index` values, and an ESLint rule rejecting colour and length literals in
  inline `style` objects. `0`, percentages and the relative units are allowed. The escape
  hatch is to add the token and rebuild, and both messages say so. `components.css` is
  checked for colours and stacking order only for now; the ~190 literal type sizes and box
  heights it still carries need a type-scale vocabulary `tokens.json` does not have yet.

### Changed

- **protocol:** version 1.2 — `subscribe` / `unsubscribe` and the notification schemas.
  Additive, like 1.1 before it.
- **protocol:** version 1.1 — `HelloResult.methods` lists the methods a daemon answers, so a
  newer client can degrade per screen rather than per daemon. Additive: a 1.0 client is
  unaffected.
- **app:** the preload is built as CommonJS to `dist/preload/index.cjs` (#198). `packages/app`
  is `"type": "module"`, so it was emitted as ESM while the window was created with
  `sandbox: true` — and Electron refuses an ESM preload in a sandboxed window, reporting it
  to the renderer's console rather than failing the launch. `window.orca` was therefore
  `undefined` and every screen would have landed on a renderer with no bridge. The sandbox
  is kept and the module format gives way; the source is now `src/preload/index.cts` with
  its own tsconfig project.
- **engine:** `Orchestrator.cancel()` on a run this process is *not* driving now takes the
  run's lease before closing it, so cancelling a run another interpreter holds fails with
  `RUN_LEASED` rather than racing `run.cancelled` into a log that keeps growing.

### Fixed

- **engine:** `Orchestrator.pendingInputs()` no longer fails for a whole run tree when one
  child's log is missing from the store; that child is skipped, as `runTree` already did.

## 0.2.0 - 2026-09-19

### Store format

No change since the groundwork commit, but two additions an existing store predates:
the plan journal (`plan-journal.jsonl`), and work-item claims. Event sequence numbers are
now assigned on disk under a lock file rather than from an in-process counter, so two
processes writing one store no longer collide (#97).

### Added

- **plan:** a planning layer over the engine — cross-request dependencies, a risk matrix,
  decision matrices and an explainable scheduler that orders work by dependency, risk and
  priority (#85).
- **plan:** `custom:plan-dispatch` drives work items through the same fan-out `parallel`
  uses, so `failFast` cancels in-flight items and `onWaiting: wait` logs one event per
  reason under a default timeout (#96).
- **cli:** `orca claims` lists who holds which work item and `orca claims release <id>`
  frees an item whose owning run died (#88).
- **engine:** human waits survive the process in `pause` mode; `orca answer <requestId>
  <option>` resumes a parked run (#35).
- **agents:** a wedged agent that ignores `session/cancel` is killed rather than hung on
  (#50), with SIGKILL escalation after SIGTERM actually taking effect (#41).
- **build:** ESLint, Prettier and coverage reporting, with thresholds enforced in CI and
  a per-package coverage table on the run summary (#43).

### Changed

- **engine:** one fan-out implementation behind `parallel`, loops and plan dispatch, and
  work-item status projected from the event log rather than tracked twice (#70, #74).
- **engine:** a work item is claimed before it is launched, so two dispatchers cannot run
  the same item twice (#72); artifact intake is serialised per plan (#73).
- **store:** the JSONL event store and plan journal share one on-disk sequencing and
  append primitive, guarded by a lock file (#97).
- **build:** migrated from npm to pnpm, which lets several checkouts on one machine share
  a content-addressed store instead of a full `node_modules` each (#48).
- **cli:** `orca --help` exits 0, and `orca demo` cleans up its temporary workspace unless
  `--keep` is passed (#93).
- **perf:** `orca runs` reads a summary projection instead of replaying every event (#61);
  artifact-presence checks are batched and paced (#54).

### Fixed

- **plan:** `custom:decision-matrix` no longer re-decides a decision that artifact intake
  already settled (#79); risk-matrix thresholds follow the configured scale and reject
  out-of-range ratings (#81).
- **plan:** object-form dependency refs honour `on`, and every intake path rejects what the
  dependency grammar rejects (#77).
- **plan:** scheduler explanations, the critical path and cycle messages agree with each
  other (#80); cycle detection ignores `soft` edges (#71).
- **plan-resume:** dispatch reads `vars.itemWorkflow`, so `program.itemWorkflow` actually
  steers `orca plan dispatch` (#92).
- **engine:** `cancel()` unblocks a run parked on human input (#34); resume re-attaches
  container steps to their child runs (#40); retries and run termination no longer
  hard-code node types (#69); loop iterations see earlier siblings' artifacts (#68).
- **core:** artifact ids are merged on `step.completed` instead of overwritten (#37).
- **acp-facade:** human input is routed per run rather than to one global target (#57).
