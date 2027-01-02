# Running Orrery across machines

Orrery can use more than one machine in five ways. They differ in where the daemon runs, where
the agents run, and which machine owns the run history. Pick the smallest one that does
the job. They also combine: a parent daemon can delegate to one machine and run SSH-hosted
agents on another, and the app or a hub's web page can watch all of them.

| Setup | Daemons | Agents run on | Run history lives on | Reach |
| --- | --- | --- | --- | --- |
| [1. Local only](#1-local-only) | one, on this machine | this machine | this machine | nothing remote |
| [2. Remote agents over SSH](#2-local-daemon-remote-agents-over-ssh) | one, on this machine | other machines over `ssh` | this machine | sshd and the agent binary there |
| [3. App watching several daemons](#3-the-app-watching-several-daemons) | one per machine, independent | each daemon's own machine | each machine | the app's SSH profiles |
| [4. Parent delegating to remote daemons](#4-a-parent-daemon-delegating-to-remote-daemons) | a parent and one or more workers | each worker | the worker owns the work; the parent records the step | sshd on each worker, enrolled |
| [5. A hub (experimental)](#5-a-hub-one-dashboard-for-several-daemons-experimental) | a hub and its members, each independent | each member's own machine | each member | sshd on each member, enrolled for the dashboard; a browser reaches the hub |

Commands below are written as `orrery …`, the command line the Windows and Ubuntu desktop
installs put on `PATH` (#1207): on Windows the installer adds `resources\bin` under the install
directory to your user `PATH` (open a new terminal after installing), and on Ubuntu the
package installs `/usr/bin/orrery`. In a source checkout, `pnpm run orrery …` runs the same CLI.

The server's CLI is a remote's `serverCommand`. A profile you create in the app uses `orrery`
when you leave it empty; a server made by the app's server setup uses its own launcher's full
path. Where it is left out, in a workspace config's `remotes[]` or on a profile saved before
0.8.1, it means `orca`, the CLI's name before 0.9.0, as it always has, so a remote set up <!-- rename-keep: the legacy default command -->
earlier keeps working while its server still runs an older release. Write
`serverCommand: orrery` for any server on 0.9.0 or later, and always for a server with a desktop
install, because on Ubuntu Desktop `orca` there is the GNOME screen reader. <!-- rename-keep: the legacy command, which is the screen reader -->

## 1. Local only

The desktop app starts its bundled daemon, or you run `orrery serve` in a workspace. Agents
are local processes (`hosts` omitted, or `type: local`).

```yaml
# orrery.config.yaml
version: 1
workflows: [workflows/*.yaml]
agents:
  - { id: claude, command: claude-agent-acp }
limits:
  maxAgentSessions: 4      # optional; unlimited when absent
```

Limits: one machine's CPU, memory and accounts. Nothing below is needed.

## 2. Local daemon, remote agents over SSH

A machine that only runs agents does not need Orrery's daemon. Declare it as an SSH host, and
each agent session there is `ssh … -- bash -lc 'cd <cwd> && exec <agent>'`. The ssh
child's stdin and stdout carry ACP, and files come back over SFTP. See
[integrations](INTEGRATIONS.md#remote-agents-over-ssh) for the details.

```yaml
hosts:
  - id: buildbox
    type: ssh
    host: build.internal
    user: ci
    identityFile: ~/.ssh/orrery
    workspaceRoot: /srv/work
    maxSessions: 3           # optional cap on sessions on that host
agents:
  - { id: claude-remote, command: claude-agent-acp, hostId: buildbox }
```

The same host can run **`orrery acp`** as the agent, so that the remote machine runs a whole
Orrery workflow for a step, without a daemon there:

```yaml
agents:
  - { id: remote-orrery, command: orrery, args: [acp], hostId: buildbox }
```

Use this when the remote machine has no daemon and you do not want one: the work happens
inside that ssh session and ends with it. The remote keeps no daemon-owned record of the
step that another parent could reattach to. It enforces no caps of its own across parents,
and it needs nothing but key-based ssh and the binaries on the login PATH.

Limits: the repository must already be on the remote (Orrery does not sync code). A dropped
connection ends that agent session, as with any SSH-hosted agent. The run history stays on
this machine.

## 3. The app watching several daemons

Each machine runs its own daemon and owns its own runs. The desktop app connects to one
**focused** daemon to show and change things, and the **Machines** surface (`⌘7`) watches
more of them read-only. See [daemon connections](daemon-connection.md#watching-several-daemons-882).

1. Make each machine a managed server once: in the app, **Add a machine…** in the
   connection dialog. From a source checkout, use
   `orrery remote add user@host` and then `orrery remote add user@host --confirm CODE`
   ([one-step setup](daemon-connection.md#add-a-machine-one-step-server-setup-881)). This
   pins the host keys you confirmed and installs the signed server bundle.
2. Save an SSH profile for each one. The app signs in automatically
   ([#875](daemon-connection.md#automatic-sign-in-875)), and the daemon stays on the
   server's loopback.
3. **Watch a machine…** on the Machines surface adds a profile, or a saved
   [HTTPS connection](daemon-connection.md#saved-https-connections-1646), to the watched list (at
   most 16 in all). For a machine added from your tailnet, or an HTTPS connection whose URL has a
   tailnet machine's name, the surface also says whether it is online there, read
   from this computer's Tailscale client every 30 seconds while the surface is open
   and never over ssh. An offline machine says "Offline on your tailnet" and when it was last
   seen, beside why the connection failed. This is a hint only: whether the app is connected
   still comes from its own connection (#1230).

Limits: the daemons do not talk to each other, and a run never moves between them. Choose
the focused machine to start or answer work there.

## 4. A parent daemon delegating to remote daemons

A step whose agent is `type: orrery-daemon` becomes a run on another daemon, called the worker.
The worker runs a named workflow with its own agents, store and limits. The parent forwards
the worker's gates, cancels the worker's run when the step is cancelled, reattaches after a
dropped connection, and brings the step's artifacts back. The full contract is in
[workflow authoring](WORKFLOWS.md#delegating-steps-to-another-daemon).

Worker (`build-box`), set up as in setup 3 or by hand, with its daemon on loopback port 6722.
A server set up in one step starts with no agents and no workflows, so add them to its
`orrery.config.yaml` (under `~/.local/share/orrery-server`) first:

```yaml
# build-box: orrery.config.yaml
version: 1
workflows: [workflows/*.yaml]          # includes `build`, the workflow parents delegate to
agents:
  - { id: claude, command: claude-agent-acp }
limits:
  maxAgentSessions: 2                  # parents are held to this too
```

Parent:

```yaml
# this machine: orrery.config.yaml
remotes:
  - id: build-box
    destination: ci@build-box.example
    identityFile: /home/me/.ssh/id_ed25519
    serverCommand: orrery             # the worker's CLI on the ssh login's PATH (omitted: the pre-0.9 name, so always set it)
    # serverConfig: /srv/orrery/orrery.config.yaml
agents:
  - { id: remote-builder, type: orrery-daemon, profile: build-box, workflow: build }
```

One-time enrollment. First get the worker's host key fingerprint from a source you already
trust, not over the connection you are about to trust: the worker's console, or its
administrator. An `ssh` command to the worker is not a check yet, because nothing has
verified that endpoint.

```sh
# on build-box itself (console, or a session already pinned to its key)
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
# on the parent, in its workspace
orrery remote enroll build-box --host-key SHA256:...
```

A CLI-owned workspace (one you run with `orrery serve`) enrolls with the command above. A
workspace the desktop app set up in first-run enrolls from the app instead: only the daemon the
app launched may write that workspace, so its first-run fence refuses `orrery remote enroll`
("First-run mutation requires owned daemon admission"). Add the `remotes:` entry and the
`type: orrery-daemon` agent in Settings › Advanced › Edit YAML, then Validate and review and Save and apply. A new remote takes effect when the app's daemon next starts, so quit
and reopen the app. The remote is then listed under **Remote daemons** on the Settings surface.
Choose **Enroll**, enter the fingerprint (and the jump host's, if the route has one), and choose
**Enroll remote**. The app's daemon pins the key and has the worker issue the credential exactly
as `orrery remote enroll` does. On Windows, where the worker cannot issue the credential during
enrollment, paste the output of `orrery auth issue <name> --preset client --json` from the worker
(its `serverCommand`) into the Credential field. The daemon proves it first and saves it, readable only by you, in its
own file (`auth/remotes/<id>.<credential id>.token`) only when the enrollment commits, so a
refused credential never replaces the one in use
([#1206](https://github.com/cschadewitz/Orrery/issues/1206)).

Enrollment pins exactly that host key and has the worker issue the parent a credential over
ssh. The credential is scoped to the workflows this config delegates and to the runs the
parent itself starts. After that, delegation needs nobody.

With the experimental `coordinator` feature on and the incubating `coordinator-remote` flag
(`ORRERY_INCUBATING=coordinator-remote`, here and on the worker), the same remote can also be
enrolled for this workspace's coordinator ([COORDINATOR.md](COORDINATOR.md)), which reaches it as a linked daemon (#1897):
`orrery remote enroll build-box --coordinator`. The worker issues a second, separate credential
with the `coordinator` preset (read runs, artifacts, workflows, plans and agents; nothing else: it
cannot start, control or answer anything there yet), kept in `auth/remotes/<id>.coordinator.json` and its own token file. Either
credential can be rotated or revoked without touching the other: `orrery remote unenroll build-box
--coordinator` here, or `orrery auth revoke <id>` on the worker.

The coordinator reaches the remote once its configuration lists it as a linked daemon (#1898):

```yaml
coordinator:
  linkedDaemons: [build-box]
```

`list_daemons` (and `orrery coordinator daemons`) then shows it with whether it answered just now,
when it was last heard, its protocol, when its credential expires (90 days after issue; enroll again
to replace it) and the read tools it offers. A linked daemon that is not enrolled, whose route or
workspace changed, or whose credential is missing or expired is refused before any credential is
sent. Settings > Remote daemons can enroll it for the coordinator too.

The coordinator's tools then take `daemon: "build-box"` (#1899); `here`, the default, is this
daemon, and `list_runs` and `list_approvals` also take `daemon: "all"`, which answers one group per
daemon. The first call a thread makes on a linked daemon is a card: approving it lets that thread use
the daemon, at the store (workspace and instance) its discovery named. Every call after that opens
its own pinned connection, checks the link, route, enrollment, credential and workspace again
before it sends anything, and is refused if the daemon now serves another store. A linked daemon
that cannot be reached shows when it was last heard and no rows, never an empty list. While the
coordinator credential is read-only, nothing that changes a linked daemon is proposed; answering
inputs and workflow drafts stay on the daemon that owns them.

A link belongs to the person who enrolled it. The enrollment record names them (`enrolledBy`: the
principal the Settings call authenticated as, or `local-owner` for `orrery remote enroll
--coordinator`), and only that person's coordinator threads may use the link: anyone else's thread
gets no read, no fan-out group, no first-use card and no approval through it, and nothing is sent.
A link enrolled before this was recorded names nobody and is refused for everyone until it is
enrolled again; enrolling it as another person issues a new credential rather than reusing the last.

A coordinator on a remote daemon cannot dial the desktop app's bundled daemon: it listens on
loopback only and exists only while the app runs. The open app can relay for it instead (#1903,
protocol 2.90): on its own connection to the coordinator's daemon it offers itself as a relay
(`coordinator.relay.offer`), and that daemon then sends each call down that connection for the app to
forward. The relay is a linked daemon with `link: "relay"` and an id like `app-0b3e4d6a6f0e`, listed
and usable only for the person whose credential offered it, for as long as the connection lasts.
It adds no listener and opens no port. It carries only the handshake and the coordinator's read
methods, with a `coordinator` preset credential the bundled daemon issued for this workspace's
coordinator; through the relay the coordinator's daemon checks, on every session, that the daemon
behind it is the store the app offered and that the credential is exactly that preset, and before
every call that the relay and the offering credential are still the ones in force. Quitting the app,
or turning its relay off, makes the bundled daemon unreachable to the coordinator, never empty.

In the app, the switch is **File › Relay this computer to <remote>'s coordinator**, shown while a
remote daemon is focused and the app's own daemon runs behind it. It is off by default, kept per
remote by that remote's verified workspace id, and asks before it turns on. While it is on the app
issues the relay's credential from its own daemon, keeps it in its main process only, checks every
relayed call again (the method, the store, the switch, the focused remote), and revokes the credential
when the relay ends. A relay that drops is reported with a notification and tried again. When the
coordinator asks to start a workflow on this computer (after you approved the action in its thread),
the app asks you again in a review laid over its window that names the remote, the thread, the action,
the workflow and all of its inputs. **Start workflow** is available once you have scrolled to the end of
the request; only if you choose it does the app start exactly what it showed you, with its own
credential, recording which coordinator asked. Deny, Escape, closing the window and letting it expire
start nothing. With no app window open, the request is refused rather than asked.

A coordinator's watch (`watch_run`) may name a linked daemon too (#1900), once the thread has
approved that daemon: the first use is a card, as for any routed call, and a turn a watch started
never asks for one. A linked daemon has no event stream to subscribe to, so the coordinator's
daemon polls the run's public events on a verified connection of its own every 30 seconds; before
each page is sent it checks again that the owner's credential and grant, the link's ownership and
the thread's approval still hold, and sends nothing more once one does not. A poll whose pages the
run's log keeps moving under stops after three restarts without counting as a completed read: the
watch acts on the events it did read in order, backs off and reads on from there. When the
daemon cannot be reached (a dropped tunnel, a sleeping laptop, a closed app relay connection), the
watch records it once as unreachable, with when it was last heard, and polls again with backoff up to
five minutes; it never reads that as the run finishing. When the daemon answers again, the run is
read on from where the watch left off, so an event missed meanwhile wakes the coordinator once.
After 6 hours unreachable the watch ends (`unreachable`). It also ends, without firing, when the link
is unlinked, enrolled again by someone else, changes route, credential or store, or, for an app
relay, when the relay ends. Each fire is checked against the owner's credential and the link's
ownership when it is recorded, when the coordinator is woken and again just before its prompt is
sent.

What to expect:

- **Capacity.** The parent never holds more delegated sessions open to a worker than the
  worker's `limits.maxAgentSessions`, and waits with
  `waiting for an agent slot: 2 of 2 in use on remote build-box`. Several parents
  sharing one worker are bounded by the worker's own enforcement. A worker without a cap is
  unlimited.
- **Connection loss.** The step keeps the worker's run id and reattaches when ssh comes
  back, before the turn's deadline (`turnTimeoutMs`, 30 minutes by default). It never
  submits the work a second time. An answer you give meanwhile is sent when the connection
  returns. If the parent's run ended meanwhile, the parent keeps trying to stop the worker's run
  until it is seen ended, and that work does not block enrolling the worker again.
  Enrolling again only stops that run if the new credential may control it. One that
  `orrery remote enroll` issues may, because it keeps the same name. A `client` credential
  you issue by hand under another name sees only its own runs, so the old run goes on. Use the
  same name, or cancel the run on the worker. Until the run list there shows it as ended,
  assume that it is still working and spending.
- **History.** The work is in the worker's run list, owned by the parent's principal and
  stating the parent run as its `origin`. The parent's step shows its progress and keeps
  its artifacts.

- **Files.** Text artifacts come back. With the incubating flag `remote-files` on at both daemons,
  binary ones and the pictures and recordings agents returned do too, and a file in the worker's
  workspace can be read through the parent
  ([details](WORKFLOWS.md#files-from-a-delegated-run-2543)).

Limits: the worker needs the repository, or an allowed `gitRef` to
fetch. Windows parents do not issue credentials during enrollment, so save one by hand
([details](WORKFLOWS.md#delegating-steps-to-another-daemon)).

### Hooks on other machines (experimental, #1947)

Hooks ([docs/hooks.md](hooks.md#delegated-runs-and-ssh-hosts-1947)) run only on the host of the
daemon whose run they belong to:

- **SSH hosts (setup 2):** the agent runs on the SSH host, but its `tool.pre` and
  `permission.request` hooks run on the daemon's machine, as the daemon's account. A hook is shown
  the call's paths relative to the workspace on the SSH host; a path outside it is `<outside>`, even
  to a `payload: full` hook. The host's address and user are never in a hook's payload.
- **Delegation (setup 4):** the worker runs its own hooks for the delegated run, from its own
  configuration and trust. The parent's hooks see the parent's own events for that step, and
  `remote.changed` when a remote becomes reachable or unreachable or refuses a step.
- **No hook definition leaves its daemon.** Nothing on the delegation link, in a workflow's view or
  in the hub's reads carries one, and a workflow is offered and copied to a server only once
  its exact file is shown to be a valid workflow with no hooks: one that declares hooks, or that
  cannot be read as a workflow, is neither offered nor copied. Declare and trust hooks on each machine that should run them.

### SSH host or delegation?

| You want… | Use |
| --- | --- |
| an agent binary on a machine with no Orrery daemon, and history on this machine | SSH host (setup 2) |
| a whole Orrery workflow on a machine with no daemon, for the length of one session | `orrery acp` on an SSH host (setup 2) |
| work that survives a dropped connection, a worker that enforces its own caps for every parent, and history on the worker | daemon delegation (setup 4) |
| to see several machines' own work side by side | the app's Machines surface (setup 3) |
| to see several machines' work in a browser, without the app | a hub's dashboard (setup 5, experimental) |

## 5. A hub: one dashboard for several daemons (experimental)

Behind the experimental `daemon-dashboard` flag, each daemon can serve a read-only web page, the
[daemon dashboard](daemon-dashboard.md). One daemon can be made the **hub**: it reads the other
daemons, its members, so a browser that signs in to the hub sees how each of them stands without
the desktop app open. The daemons still own their own runs, as in setup 3. A hub only reads; it
starts, answers and changes nothing on a member.

On each member, run the daemon with the flag on: `experimental: { daemon-dashboard: true }` in its
`orrery.config.yaml`, which its CLI on the ssh login's `PATH` reads too (or
`ORRERY_EXPERIMENTAL=daemon-dashboard` for both). The hub's configuration needs the same opt-in. On the hub, add the member to `remotes:` as in setup 4, and
list it under `dashboard.members`:

```yaml
# the hub: orrery.config.yaml
remotes:
  - id: build-box
    destination: ci@build-box.example
    identityFile: /home/me/.ssh/id_ed25519
    serverCommand: orrery
dashboard:
  members: [build-box]   # ids from remotes:, at most 16; read when the daemon starts
```

Then, on the hub:

```sh
orrery remote enroll build-box --dashboard --host-key SHA256:...
orrery serve --dashboard          # add --tailnet-ingress or --dashboard-lan to reach it from other devices
orrery dashboard status           # role: hub, and each member's state
```

Enrolling for the dashboard has the member issue the hub a separate, read-only credential that
expires; delegation's credential is not touched (details below, in
[Enrolling a member for a hub's dashboard](#enrolling-a-member-for-a-hubs-dashboard-experimental)).
The hub reads each member every 5 seconds while someone watches and every 60 seconds otherwise.
A member that stops answering keeps its last answer, marked with when it was last heard; one not
read yet says so. Neither counts as zero work.

Limits: one level only, so a hub never shows another hub's members, and a member never pushes.
A member's change shows after the hub's next read. The hub's page shows its members on the Fleet
screen (#2013), and `orrery dashboard status` lists them too. The two-daemon acceptance matrix
(#2014) runs a hub and two members in CI; on test machines a hub on loopback has been run with one
member over ssh (2026-12-21). The [dashboard guide](daemon-dashboard.md#make-a-daemon-the-hub)
has the full steps.

## Using your own tailnet (experimental, #1225)

> **Experimental, off by default.** Everything in this section is the experimental
> `tailnet-hosts` feature (docs/WORKSTREAMS.md). Turn it on in two places, each read when that
> process starts:
>
> - **The desktop app:** Settings › App › **Tailnet hosts (experimental)**, then restart
>   the app. This turns on the app's tailnet machine list, setup, **Agents**, the Configuration
>   offers for a managed server and **Add from your tailnet**.
> - **A daemon, and the command line in its workspace:** `experimental: { tailnet-hosts: true }`
>   in `orrery.config.yaml`, then restart the daemon (the key is not reloadable). This turns on
>   pools, tailnet-bound `remotes[]` entries, `remotes.tailnetBinding`, pool use in `agents.list`,
>   and the command line's `--tailnet`, `--push-bundle`, `push-repo` and
>   `agent`. Outside a workspace, `ORRERY_EXPERIMENTAL=tailnet-hosts` turns it on for one command.

If you use [Tailscale](https://tailscale.com) (or a Headscale server), you can grow your pool of
daemon hosts over your own tailnet. Orrery hosts nothing for this: it **reads** the Tailscale
client you are already signed in to, by its fixed install path, and never changes it, your
tailnet or its policy. It runs no relay or coordination server, holds no Tailscale auth key, and
never treats tailnet membership as permission: every connection is still Orrery's own pinned SSH
tunnel, and every daemon call still needs an Orrery credential.

**Adding a host, step by step.** Each step is safe to run again:

1. On the host: install Tailscale and join your tailnet with Tailscale SSH on
   (`sudo tailscale up --ssh`). A Windows host instead turns on its OpenSSH Server
   ([Windows hosts](#windows-hosts)).
2. From your machine: set it up as a managed server (`orrery remote add … --tailnet`, or
   **Add a machine…** in the app).
3. Put your repository there ([below](#putting-your-repository-there)).
4. Install and sign in the agents it runs ([below](#installing-and-signing-in-agents)).
5. Enroll it as a delegation worker of your daemon and add it to a pool
   ([below](#delegating-to-it-and-pools)).
6. Watch it in the app's Machines surface, which says whether it is online on your tailnet
   (setup 3).

After step 1 everything is driven from your machine: you do not log in to the host again,
though the later steps still change it (they install the daemon, put your repository there and
install agents), and signing an agent in can still need you in your browser, or, for Claude
Code, on the host. Steps 2 to 5 also run as one resumable command
("All of it in one command", below), and in the app **Add a machine** lists what is left after
setup and offers each step ("In the app", below). The user guide's "Add a host to
your pool" page walks through the app path.

**On the new host** (Linux x64): install Tailscale and join your tailnet with Tailscale SSH on.
For a Windows x64 host, see [Windows hosts](#windows-hosts) below.

```sh
sudo tailscale up --ssh
```

That is all. No sshd setup, no SSH keys, no GitHub access.

**From your own machine:**

```sh
orrery remote add you@build-1 --tailnet                 # inspect: prints the host key and a code
orrery remote add you@build-1 --tailnet --confirm CODE  # set it up
orrery remote add you@build-1 --tailnet --push-bundle --confirm CODE   # host with no internet access
orrery remote enroll build-1 --tailnet                  # a remotes[] entry whose host is build-1 (setup 4)
```

**In the app (#1233).** Machines' **Add a machine** opens the same setup in the connection
dialog. When the machine is set up and this computer is signed in, the dialog lists what is left
and offers each step: **Agents** installs and signs in agents there, **Connect** lets the
Configuration surface give the server's own config its pushed repositories and installed agents,
and **Add to this workspace** (a machine from your tailnet) opens Configuration's Remote daemons
with **Add from your tailnet** on that machine, filled from its profile, to add it to the
workspace you are connected to and then enroll it.

**All of it in one command (#1233).** In your workspace, the same `remote add` carries on after
the install: `--pool ID` (or `--join`, with `--remote-id ID` to choose the id) adds the machine
to this workspace's `remotes[]` and that pool, editing `orrery.config.yaml` in place (comments
kept, no YAML to copy), and enrolls it as a delegation worker with the host keys you just
confirmed; `--repo DIR` pushes a repository there, and each `--agent ID` installs that agent and
signs it in (Claude Code prints the command to sign it in yourself). Then it sets the server's
own `workspace:` (the pushed checkout) and `agents:` (the installed agents) in its config, adds
each workflow `--workflow ID` names, copied from this workspace (see "Copying your workflows
there"), and applies them on its daemon, with the same plans as the app's Settings surface: over
the pinned ssh, the server's CLI issues a credential for this one change (`config.read` and
`config.write` only, plus `workflows.read` when it copies workflows, expiring in 15 minutes), and it is revoked as soon as the change is made; if the revoke cannot be
confirmed, the command says so with the expiry and exits 1. A workspace, agent or workflow entry
you wrote yourself is left as it is, with the reason, and the command exits 2. When the server's saved
configuration is not the one its daemon runs (a change saved and not applied, or one that waits
for a restart), nothing is written and the command says which: it never applies other saved
changes along with its own.

```sh
orrery remote add you@build-1 --tailnet --pool builders --repo . --agent codex                 # inspect
orrery remote add you@build-1 --tailnet --pool builders --repo . --agent codex --confirm CODE  # everything
```

Each step that finishes is recorded under `~/.local/state/orrery/host-setup/` (or
`$XDG_STATE_HOME`), bound to the machine's node ID, the account, the directory and the host keys
you confirmed. Run the same command again after an interruption and it carries on after the last
finished step, without asking you to confirm again; if the machine now presents another key,
account or directory, nothing recorded is reused and the command stops until you check it and
pass `--restart`. Enrollment waits (exit 4) until an agent delegates to the machine, through
`pool:` or `profile:`; add one and run the command again. The config edit names the machine
`remotes[]` and a running daemon uses it once the configuration is applied.

**In the desktop app:** Connect to a daemon → **Add a machine…** lists the machines on your
tailnet. Pick one, enter the account to log in as (`you@`), and save: the app checks the machine,
shows the host keys your tailnet advertises for it, and sets it up once you confirm, carrying the
signed bundle over the tunnel. When Tailscale asks you to approve the login, the dialog says so
and **Open approval page** opens it in your browser. Offline machines, and machines that are not
Linux or Windows, cannot be picked for setup. **Add profile…** offers the same list for a machine that
already runs a daemon.

- `build-1` is the machine's name on your tailnet (its short or full MagicDNS name, or its node
  ID). The profile is bound to that machine's stable node ID: ssh dials its current Tailscale
  address on every connect, and a name that now belongs to a different machine is refused.
- **Login approval.** Tailscale's default rule for your own devices asks you to approve an SSH
  login in your browser (check mode). Orrery shows the approval link and waits for you. Only for a
  machine on your tailnet, and only a page on Tailscale's coordination server
  (`https://login.tailscale.com`): any server can print a login banner, so a link anywhere else is
  never offered. With a self-hosted control plane such as Headscale, name its https origin in
  `ORRERY_TAILNET_LOGIN_ORIGIN`.
- **Host keys.** A machine running Tailscale SSH advertises its SSH host keys to your tailnet.
  Orrery checks the server against exactly those keys, so you do not compare a fingerprint by
  hand; you still confirm the setup. These keys are vouched for by your tailnet's coordination
  server. Tailnet Lock does **not** sign them (it signs node keys only), so they are as
  trustworthy as that server. A machine without Tailscale SSH, or one shared in from another
  tailnet, uses the ordinary confirm-the-fingerprint flow; Orrery prints `sudo tailscale set --ssh`
  for the first case.
- **No internet on the host.** `--push-bundle` makes your machine fetch the signed server bundle,
  the pinned cosign and Sigstore's trusted root, and copy them over the pinned SSH connection
  into a new directory under `~/.cache/orrery-courier/` on the host (on Windows,
  `%LOCALAPPDATA%\orrery-courier\`), removed afterwards. The host
  takes the carried trusted root only if this Orrery release pins its digest. When Sigstore
  publishes a new root, an offline setup refuses until you update Orrery; one with internet access
  is unaffected.
  The host still checks the bundle's signature itself. Such a host is updated from the app, not
  by its own timer.

### Putting your repository there

The host needs no git credentials and no access to where your code is hosted (#1235):

```sh
cd ~/src/app
orrery remote push-repo you@build-1 --tailnet                    # the current branch
orrery remote push-repo you@build-1 --tailnet --ref refs/heads/release/1.2 --name app
```

This computer writes the branch (or each `--ref`, a full branch or tag name) into a git bundle,
copies it over the host key `remote add` pinned, and the host fetches it into
`~/.local/share/orrery-server/repos/<name>.git`. A checkout beside it,
`~/.local/share/orrery-server/checkouts/<name>`, has that repository as `origin`. A later push
moves both forward. A branch the host has at a commit your push does not build on is refused,
never overwritten, and with several refs none of them moves. A checkout with changes of its own is
left as it is, and so is anything at that path whose `origin` is another repository. The host
needs `git`. When there is a checkout of the pushed repository, the command prints the
`workspace:` settings (`provider: git-worktree`, `repo:` the checkout,
`allowedRefs:` the pushed branches) for the server's `orrery.config.yaml`, so delegated steps can
name a pushed `gitRef`. To set them from this computer, connect the app to the machine's profile:
Settings lists the repositories pushed there, and **Use as workspace** puts those settings into
the draft, with `baseBranch` the branch the checkout there is on, named in full (`refs/heads/…`). If the workspace is already that
checkout and fetches from `origin`,
**Allow pushed branches** only adds the pushed branches it does not allow yet; any other workspace
is left alone and Settings says why. Review, save and apply the draft as with any other change.

### Copying your workflows there

While the app is connected to the machine's profile and
its own workspace's daemon is running on this computer, Settings lists that workspace's workflows.
**Copy to configuration** copies the workflow's file, and the prompt templates it uses (with the
partials they include) that the server does not have, over the pinned host key into
`~/.local/share/orrery-server/copied/`, each named by its id and the start of its sha256. Each file
is read once on this computer and checked against what was offered; if any of them changed,
nothing is sent. What is sent is exactly the checked bytes. A file already on the server is used
only if it is a regular file (not a link, directory or anything else) with exactly the same bytes;
nothing there is overwritten. If some files are installed and others are not, Settings says which,
and changes nothing in the draft. Otherwise it adds those files to the draft's `workflows:` and
`templates:` lists. They do nothing on the
server until you review, save and apply the draft. Settings refuses, and says why, before anything
is copied: a workflow id the server already has (Orrery cannot tell whether it is the same, and
never copies over it), a template the server has with other text or does not show, one neither
side has, another copy of the same id already in the draft, a workflow it runs that the server
does not have yet (copy that one first), and a configuration that leaves `workflows:` or
`templates:` to their defaults. A template pack (`<pack>/<id>`) chosen at run time is not
copied (#1235).

From a terminal, in your workspace:

```sh
orrery remote copy-workflows you@build-1 --tailnet --workflow review --workflow release
```

This copies the same way, then writes the server's own configuration and applies it on its
daemon, as `remote add` does for its workspace and agents: a credential the server's Orrery CLI
issues for this one change (reading and saving its configuration and listing its workflows,
15 minutes) is used through the tunnel and revoked afterwards. A workflow one of them runs that
the server does not have yet is copied too, before it. If any file did not arrive intact, none of
the workflows is listed. When the server's saved configuration is not the one its daemon runs,
nothing is copied or written. `orrery remote add … --tailnet --workflow ID` does the same as
part of the setup, through the connection and host keys that setup confirmed; if the server's
directory is no longer the one confirmed, nothing is copied or changed. Running either again
changes nothing that is already there.

### Installing and signing in agents

The host needs no npm, no access to the npm registry and no terminal (#1236):

```sh
orrery remote agent install you@build-1 --tailnet --agent codex      # or copilot, or claude
orrery remote agent login you@build-1 --tailnet --agent codex
orrery remote agent status you@build-1 --tailnet
```

`install` downloads the agent's pinned npm packages on this computer (the versions Orrery's
acceptance runs use, each checked against npm's sha512 integrity, and kept in
`~/.cache/orrery/courier/agents/` so the next host needs no download), copies them over the host
key `remote add` pinned. On the host, the program Orrery sends checks the carried list against the
package lock shipped with this Orrery (`tools/deploy/host-agents.lock.json`), not against what was
carried, and every tarball against its sha512 there. It unpacks them member by member (one
package directory, plain files and directories only, no path twice, bounded in entries and
bytes) into `~/.local/share/orrery-server/agents/<agent>/<version>`, and records every file it
wrote. No package's install script runs. Nothing installed is reused, reported as installed or
run (status, sign-in) unless it is still exactly that record, owned by the account and closed
to other writers, with the profile closed to other accounts. The
command prints the `agents:` entry for the server's `orrery.config.yaml`. Each agent gets its own
profile on the host, `~/.local/share/orrery-server/agents/<agent>/home` (`CODEX_HOME`,
`COPILOT_HOME`, `CLAUDE_CONFIG_DIR`), never the account's everyday one.

`login` runs the agent's own sign-in on the host with no terminal, so it uses a device code: the
command prints the agent's sign-in page (only a link on that agent's own sign-in site is shown)
and the code, and you approve it in your browser here. The agent writes its credential on the
host; no key or token goes from this computer to the host. Whether your agent plan allows the
same account on several machines is between you and its provider. Codex (`codex login
--device-auth`) and GitHub Copilot CLI (`copilot login --device-code`) are supported.

Claude Code is installed the same way (the `claude-agent-acp` adapter, with the unmodified Claude
Code binary its SDK ships), but Orrery never signs it in: `login` refuses it. You sign it in
yourself, with your own account, on the host: `install` and `status` print the one command to run
there (over `tailscale ssh`, or your own SSH session on Windows, say), which runs its own `auth
login` with its profile. Orrery never reads what it writes, so `status` reports its sign-in as
unknown. A Linux host needs `python3` 3.8.17, 3.9.17, 3.10.12, 3.11.4 or later, for safe
unpacking.

In the app, the same is under **Agents** on the machine's profile in the connection dialog. It
lists each agent with its pinned version, whether it is installed and signed in (or why an
install is not usable), with **Install** and **Sign in**. During a sign-in it shows the code and
the sign-in page's host, and **Open sign-in page** opens that page in your browser. For Claude
Code there is no **Sign in**: it shows the command to run on the machine instead. While the app
is connected to that machine's profile, Settings lists the agents installed there: **Add to
configuration** puts the agent's `agents:` entry (the one `install` prints) into the draft. If an
earlier install there added an agent with that id, **Update in configuration** changes only its
`command`, `args` and the agent's own `env` keys, keeping its permissions, name and other
settings. Any other agent with that id, including one you configured yourself, is left alone and
Settings says why: remove or rename it to add the installed one. Review, save and
apply it as with any other change (#1235).

The Machines surface shows the same status for each connected machine that Orrery set up (its
profile's host key pinned and its server command the managed launcher): every agent with its
name, kind and command as the Agents surface shows them, the version installed, and whether it is
signed in. It reads it once while the surface is open, over the same pinned connection as
**Agents**, and again on **Check again**; nothing is read in the background. A status that could
not be read (the machine is busy with another agent action, say) says unknown and why, and a
reading is dropped as soon as the app connects elsewhere or the profile is edited.

### Delegating to it, and pools

To hand steps to the new host (setup 4), add it to your daemon's `remotes:` and enroll it with
the host keys your tailnet advertises, instead of a fingerprint read off its console (#1229).
To spread steps over several hosts, group them in a pool (#1237):

```yaml
# this machine: orrery.config.yaml
remotes:
  - id: build-1
    destination: you@build-1          # its MagicDNS name on your tailnet
    tailnet: { node: nAbC123CNTRL }   # optional: bind to the machine's stable node ID
    serverCommand: /home/you/.local/share/orrery-server/orrery   # the server command `remote add` printed
  - id: build-2
    destination: you@build-2
    serverCommand: /home/you/.local/share/orrery-server/orrery
pools:
  - id: builders
    remotes: [build-1, build-2]       # tried in this order
agents:
  - { id: remote-builder, type: orrery-daemon, pool: builders, workflow: build, sessionMode: per-step }
```

```sh
orrery remote enroll build-1 --tailnet
orrery remote enroll build-2 --tailnet
```

`--tailnet` pins exactly the keys your tailnet advertises for the machine `destination` names
(or, for an entry bound with `tailnet:`, for that node), and the enrollment connection then
refuses any other key. It refuses a name that matches no
single machine, and a machine that advertises no keys (it does not run Tailscale SSH) or is
shared in from another tailnet: those enroll with `--host-key` as before.

**Binding an entry to its machine.** With `tailnet: { node: <stable node ID> }`, delegation and
enrollment dial that node's current Tailscale address, looked up at each connect, instead of
`destination`'s host (its `you@` is still the account). A machine renamed or given a new address
on your tailnet keeps working; one that left the tailnet, is offline, or whose name now belongs
to another machine is refused, never dialled under the name. `tailnet.name` (optional) is the
name it had when bound, used only to explain a refusal. Not with `jump:`. Binding an entry, or
binding it to another node, changes its route, so enroll it again. The zero-touch setup
(`remote add … --tailnet --join`) and the app's **Add from your tailnet** write the binding for
you; `tailscale status --json` shows a machine's node ID as `ID`. Without the `tailnet-hosts`
feature a bound entry is refused rather than dialled at its typed host.

A `type: orrery-daemon` agent names either one remote (`profile:`) or a pool (`pool:`), not both.
Each of a pool agent's steps goes to a member with a free slot under that worker's own session
cap, the least used first; when every member is full the step waits with a message naming the
pool. Once a step has gone to a member it stays there: a retried or reattached step goes back to
the same worker, never to another one, so its gates, cancellation and artifacts stay with the
worker that has them. So a pool agent opens a session per step (`sessionMode: per-step`, the
default). Every member is enrolled as usual, must have the agent's `workflow`, and is listed in
`remotes:` once. Adding a host to the pool adds capacity without changing any agent. Pools are
part of the experimental `tailnet-hosts` feature: without it, a pool agent's step is refused and
nothing is sent. Pools work for any enrolled remote, on a tailnet or not.

**Check mode and unattended steps.** Your daemon logs in to a worker with nobody watching, so it
cannot show a check-mode approval link the way the app and `remote add` do. A delegated step whose
login needs approval does not wait for one: that member is refused at once, saying so, and the step
fails when no other member can take it. (With a self-hosted control plane, set
`ORRERY_TAILNET_LOGIN_ORIGIN` in the daemon's environment too, or the login only times out.) Before you rely on a worker, approve a login yourself from
this computer, to that machine, as the account in its `remotes:` entry (connect to its profile
in the app, or `tailscale ssh you@build-1` here), then retry any step that failed. Under a rule
with a check period (12 hours by default), that approval also covers this computer's later
logins to that machine and account until the period ends; the daemon's logins come from this
computer too. Under a rule that checks every time (`checkPeriod: always`), no approval carries
over, so unattended delegation to that machine cannot work. For a worker that should take steps
at any hour, the choice is yours to make in your policy: for example, an `accept` rule from only
your own devices to only that host's tag and account. Orrery never changes it.

In the app, with `tailnet-hosts` on, Settings › Remote daemons has **Add from your tailnet**: pick a
machine your tailnet reports, optionally choose a pool for it or name a new one, and the remote (and
pool membership) is added to the draft for you to review, save and apply. For a pool that no agent
delegates to yet, name the workflow its machines run, and that agent is added too. Its **Enroll** form can then
use the host keys your tailnet advertises for that machine instead of a typed fingerprint; the
enrollment is held to the remote you reviewed, and refused if that entry changed since (#1229).

The Machines surface shows a daemon's pools when it has any (#1237): each pool's members, how
many drain, and the sessions this daemon holds on each member against its cap. **Check again**
reads them again. The counts are only this daemon's own
sessions, so a member at none may still be busy with other work.

**Taking a host out of a pool.** Drain it first: list it under the pool's `draining:`, and the
pool sends it no new step, while steps already bound to it finish there (a waiting step goes to
another member). Machines shows the pools on the focused daemon, which members drain, and the
sessions this daemon holds on each. Once its sessions are done, take it out of the pool's
`remotes:`; its `remotes[]` entry can stay, so a step bound to it can still be recovered there. A
run that started under an older configuration also sends no new step to a member the current
configuration took out of its pool. In the app, Settings › Remote daemons lists the draft's pools
with **Drain**, **Stop draining** and, once a member drains, **Remove from pool**: each changes the
draft, for you to review, save and apply (#1237).

```yaml
pools:
  - id: builders
    remotes: [build-1, build-2]
    draining: [build-1] # no new steps; then remove it from remotes
```

### Trust and policy

**What Orrery never does.** Orrery uses your tailnet the way you would by hand, from your own
machine. It never:

- hosts or operates a tailnet, coordination server, relay or tunnel service for you;
- holds, asks for or creates a Tailscale auth key, OAuth client or admin API token;
- edits your tailnet policy, or runs `tailscale up`, `set`, `serve` or `funnel` for you (it only
  prints a command for you to run on the host, such as `sudo tailscale set --ssh`);
- exposes the daemon on your tailnet: it still listens on the host's loopback only, reached
  through Orrery's own SSH tunnel;
- copies an agent's API key, token or sign-in from your machine to a host: agents sign in on the
  host itself;
- treats being on your tailnet as permission: every daemon call still needs an Orrery credential.

**Policy notes.** The default tailnet policy lets you SSH to machines you own, with check mode
(the browser approval above). If you tag a host (for example `tag:orrery-server`), it leaves
`autogroup:self`, so add a narrow SSH rule that lets only your own devices log in to that tag,
as the account Orrery logs in as. Avoid broad rules such as `autogroup:member` as the source:
they let everyone on your tailnet log in to the host, and from there to its agents' sign-ins.

**Tailnet Lock.** Turn on [Tailnet Lock](https://tailscale.com/kb/1226/tailnet-lock) if you rely
on advertised host keys. It means a new node key, and so a new machine under an old name, needs
a signature from one of your own devices, not only your coordination server's word. It does not
sign the advertised SSH host keys themselves (above), so they remain as trustworthy as your
coordination server; Tailnet Lock narrows what that server can do on its own.

**Headscale.** Discovery reads the same local client, so a Headscale tailnet lists its machines
too. Orrery never assumes a `ts.net` name: it uses the names and node IDs your client reports.
Set `ORRERY_TAILNET_LOGIN_ORIGIN` to your control plane's https origin so a check-mode approval
link from it is shown. Whether Tailscale SSH works and machines advertise their host keys
depends on your Headscale version: both, and check mode, are tested with 0.29.9 (below), so check an
older one before you rely on them. Where a machine advertises no keys, Orrery falls back to
confirming the fingerprint by hand. The advertised keys are then as trustworthy as your Headscale server.

**Machines shared in from another tailnet.** A machine someone shares with you is listed, but
its advertised keys come from another tailnet's coordination server, so Orrery does not pin them:
you confirm the fingerprint by hand (`remote add`), or enroll with `--host-key`. Tailscale SSH
to a shared machine follows the owner's policy, not yours.

**One tailnet at a time.** Orrery reads the tailnet this computer's Tailscale client is signed in
to now. A profile bound to a machine on another tailnet does not connect while you are switched
away; switch back with `tailscale switch`.

**Other overlays.** Without Tailscale (WireGuard, ZeroTier, Nebula, a corporate VPN or a plain
LAN), typed SSH profiles keep working: give the host's address, confirm its fingerprint, and
everything above that does not say "tailnet" works the same.

### Reaching a Linux host without SSH (HTTPS ingress)

A client that cannot run SSH can reach a Linux daemon host over HTTPS through
`tailscale serve` (#1644, #1645). The daemon opens a second listener on a private Unix socket;
serve terminates TLS with the tailnet's certificate and proxies to it. The loopback API and SSH
profiles are unchanged, and every request still needs an Orrery credential. The rules are in
[daemon security](daemon-security.md#tailnet-ingress-behind-tailscale-serve-linux).

Needs the experimental `tailnet-https` flag (opting in to `tailnet-hosts` turns it on too, unless
`tailnet-https: false` turns it off), a running `tailscaled` on the host that is a release build of
1.104.4 or a later 1.104.x with the `tailscale` CLI on the same release (other releases are not
vetted yet; `orrery serve` checks the running daemon with `tailscale version --daemon --json` and
refuses to open the ingress otherwise), and MagicDNS with HTTPS certificates turned on for your
tailnet.

On the host, first check what Serve and Funnel already do. The command below takes over HTTPS
port 443 on this machine: if `tailscale serve status` or `tailscale funnel status` shows anything
on 443 that is not this daemon, stop and resolve that first rather than replacing it.

```sh
mkdir -m 0700 -p ~/.orrery-ingress
orrery serve --tailnet-ingress ~/.orrery-ingress/daemon.sock
# orrery serve prints this once it listens; run it once, as root (it survives restarts):
sudo /usr/bin/tailscale serve --bg --https=443 unix:/home/you/.orrery-ingress/daemon.sock
# a credential for the client, shown once:
orrery auth issue laptop --preset client --expires-at 2027-06-01T00:00:00Z
```

On the client, in the desktop app's connection dialog, add an **HTTPS connection** with
`https://<machine>.<tailnet>.ts.net`, save the printed credential to a file and import it there:
the app keeps it in the system keychain and sends it only to that URL
([daemon connection](daemon-connection.md#saved-https-connections-1646)). **Watch a machine…** on
the Machines surface can then watch it beside your other machines. Delete the file
afterwards. Any other client can connect to the same URL with the credential in a file named by
`ORRERY_DAEMON_TOKEN_FILE` (mode `0600`), as for any remote URL.

Three separate things let a client in, and each is needed:

1. **Network access (tailnet policy).** A grant that lets the client devices reach TCP 443 on the
   host. Keep it to a narrow, named group rather than everyone in the tailnet.
2. **Optional app capability (tailnet policy).** A second grant that tells serve which of those
   devices carry a capability under a domain you control. It gives no network access by itself.
   Start the daemon with `--tailnet-app-capability example.com/cap/orrery` (the printed serve
   command then adds `--accept-app-caps`) and the daemon refuses requests without it.
3. **The Orrery credential.** Always required. Tailnet membership and the capability only narrow
   who may try; they never replace the credential.

```json
"groups": { "group:orrery-clients": ["you@example.com"] },
"tagOwners": { "tag:orrery-server": ["you@example.com"] },
"grants": [
  { "src": ["group:orrery-clients"], "dst": ["tag:orrery-server"], "ip": ["tcp:443"] },
  { "src": ["group:orrery-clients"], "dst": ["tag:orrery-server"], "app": { "example.com/cap/orrery": [{}] } }
]
```

Things to know:

- The machine's `*.ts.net` name appears in public Certificate Transparency logs once serve gets
  a certificate for it. Name the machine accordingly.
- Funnel (public internet) requests are refused by the daemon. Do not turn Funnel on for it.
- Windows hosts cannot use this: `tailscale serve` does not proxy to Unix sockets on Windows.

#### The dashboard over the ingress (experimental)

The daemon dashboard (#2010, flag `daemon-dashboard`) rides the same ingress: nothing new
listens. Start the daemon with `--dashboard` beside `--tailnet-ingress`, then open the printed
`https://<machine>.<tailnet>.ts.net/dashboard/` from a device the grants above admit, and sign in
with a credential:

```sh
# with experimental: { daemon-dashboard: true } in orrery.config.yaml
orrery serve --tailnet-ingress ~/.orrery-ingress/daemon.sock --dashboard
# prints the loopback and tailnet dashboard addresses, and the serve command as above
orrery auth issue phone --preset viewer --expires-at 2027-06-01T00:00:00Z
orrery dashboard status   # the addresses and the daemon's role; never a credential
```

A `viewer` credential is the least that signs in, and the page shows "no access" on the host
panel. For the host panel, issue `--preset dashboard` instead: the viewer's grants plus
`host.telemetry.read`.

Know what the token is. The browser's session cookie only reaches the dashboard's own allowlist
(`dashboard.session`, `dashboard.overview`, `dashboard.runs`, `dashboard.run`,
`dashboard.attention`, `dashboard.agents` and, on a hub, `dashboard.fleet` and the row reads of
one member under `/dashboard/api/`). The token you paste to
sign in is not limited that way: it is an ordinary bearer credential, accepted by every daemon
API. A `viewer` token reads every workflow and run; a `dashboard` token reads those and the
host's telemetry. Give it an expiry, keep it off shared devices, and `orrery auth revoke` it when
the device no longer needs it.

The daemon takes the tailnet HTTPS name from `tailscale status --json` and refuses requests whose
forwarded name or `Origin` is anything else, requests not forwarded as https, and Funnel
requests. It warns at start if serve shows Funnel on for that name. The rules are in
[daemon security](daemon-security.md#dashboard-experimental).

The tests for this route use a synthetic listener harness that speaks as `tailscale serve` over
the Unix socket; they are not a live tailnet. The route was also run once through a real
`tailscale serve` on test machines before the flag was promoted; the result is on the checklist in
[daemon security](daemon-security.md#dashboard-experimental).

#### Enrolling a member for a hub's dashboard (experimental)

One daemon can show other daemons' work on its dashboard: the hub reads its members (#2012). The
first step is a credential for the hub on each member, separate from the one delegation uses
(#2011). A member is an entry in the hub's `remotes:`, as in setup 4; it does not need a
delegating agent. On the hub, with the flag on for both machines' Orrery:

```sh
# the first time, with the member's host key fingerprint (or --tailnet); later, the pin on file is enough
orrery remote enroll build-box --dashboard --host-key SHA256:...
```

The member's own CLI issues the credential over the pinned ssh, from the `dashboard` preset: it
reads and can change nothing. It is saved for your user alone in
`auth/remotes/build-box.dashboard.<credential id>.token` and expires after 90 days (or at
`--expires-at <date>`). Run the same command again to renew it: within 30 days of the expiry it
issues a new one and revokes the old one on the member, and `--issue` replaces it at once.

It is independent of delegation. `orrery auth revoke <id>` on the member for either credential
leaves the other working, and enrolling one never touches the other's files. If the member's
Orrery is older than the `dashboard` preset, or its CLI runs without the flag, enrollment says
so and saves nothing.

The hub sends that credential only to the workspace it enrolled. Before each use, the member's
daemon first proves, without being sent the credential, that it is that workspace; a member
that serves another workspace now, or whose daemon runs without the flag and so cannot answer,
is not sent the credential and is not read. Enroll it again if the change is intended. The
details are in [daemon security](daemon-security.md#dashboard-experimental).

### Windows hosts

Tailscale SSH has no Windows server, so a Windows x64 host uses the OpenSSH Server that Windows
itself ships (#1238). Orrery does not bundle, update or reconfigure it: Windows Update installs and
updates it, and you maintain nothing for it beyond Windows Update.

**On the Windows host**, install Tailscale and sign in to your tailnet. Then turn its OpenSSH
Server on with the line your own Orrery gives you, run once in an administrator PowerShell there:

- In the desktop app, **Add a machine…** shows it when you pick a Windows machine, with what it
  does, and copies it for you.
- From a source checkout, `orrery remote windows-ssh` prints it (`--json` for the command and
  digest alone).

The line fetches `tools/deploy/orrery-windows-ssh.ps1` from your Orrery version's tag into memory,
checks its SHA-256 against the copy your Orrery install ships, and runs exactly those bytes only if
they match. Nothing is written to disk on the way, so nothing can replace the file between the
check and the run. A failed download, or bytes that differ, run nothing, and the line says
which. To read the script first, it is in your Orrery install's `resources/server-setup/` folder, and it runs the same
way with `powershell -NoProfile -ExecutionPolicy Bypass -File orrery-windows-ssh.ps1`.

- If the OpenSSH Server is already installed, starts automatically and is running, it changes
  nothing, its firewall rules included, and says so. It does not then claim SSH is limited to
  Tailscale: that policy is yours. The one exception is a machine it set up itself whose
  adapter rule or guard task is out of date; then it offers to put them back, as below.
- Otherwise it lists exactly what it would change and asks first. Anything but `y` changes
  nothing ("Nothing was changed"). The changes, only those still needed, in this order:
  1. Install the OpenSSH Server Windows feature from Windows Update. Its `sshd` service stays
     stopped.
  2. Allow inbound SSH (TCP 22) over the Tailscale adapter, with the firewall rule
     "Orrery: OpenSSH Server over Tailscale". Block inbound SSH on every other network adapter the
     machine has, named one by one, with the rule "Orrery: Block OpenSSH Server on other network
     adapters". Block it from every address outside Tailscale's (`100.64.0.0/10` and
     `fd7a:115c:a1e0::/48`) on any adapter, with the rule "Orrery: Block OpenSSH Server outside
     Tailscale". Disable the rule the feature adds for every network (`OpenSSH-Server-In-TCP`).
  3. Check that SSH is then blocked on every other adapter, and only then set `sshd` to start
     automatically and start it.
- A Windows Firewall block rule wins over every allow rule, so other rules that allow inbound
  connections, such as the ones Windows adds for its own apps, cannot open SSH on another
  adapter. It lists them and leaves them as they are.
- Adapters come and go (a new VPN, say), so it also adds the scheduled task `\Orrery\orrery-ssh-guard`,
  which runs as SYSTEM at startup, whenever a network connects and every minute. It brings the
  adapter rule up to the adapters there are, and tries to stop `sshd` when it cannot. The task carries its
  script itself, so there is no file anyone else could change, and nothing in it needs maintaining.
- It is best-effort repair, for a machine you trust on the networks it joins, not a
  Tailscale-only boundary. It says so before it asks and again once `sshd` is on:
  - Setup blocks the adapters there are at the time; the task updates that list later. At
    startup, or when an adapter appears, `sshd` (which starts by itself at boot) can be running
    before the task has run.
  - Until then only the address rule covers the new adapter. That rule checks the address a
    connection comes from, which is not the same as checking that it arrived over Tailscale.
  - The task runs about every minute, but Windows does not promise when, so the minute is not a
    deadline.
- When the task cannot keep the block, it tries to stop `sshd`. Its last result in Task Scheduler says
  which way that went: `1` when `sshd` was stopped (or is not installed), `3` when it could not
  confirm `sshd` stopped. On `3`, stop it yourself (`Stop-Service sshd` in an administrator
  PowerShell). To recover either way, run the setup line again: it puts the rules and the task
  back and starts `sshd` only once the block holds. If one of its own rules is still there but
  no longer blocks what it should (disabled or edited, rather than deleted), that run refuses,
  changes nothing and names the rule. Its refusal does not stop `sshd`, so recover from the
  machine's local console, not over SSH:
  1. In an administrator PowerShell, run `Stop-Service sshd`, then check that
     `(Get-Service sshd).Status` is `Stopped`. If it won't stop, stop here and change no rule.
  2. Remove only the rule the refusal named, and only if it is one of this setup's own (its
     name starts with `Orrery-OpenSSH-Server-`): `Remove-NetFirewallRule -Name <that name>`. If
     the named rule is anything else, stop here and change no policy.
  3. Run the setup line again. It puts the rule back and starts `sshd` only once it has
     checked that the block holds.
- It refuses, changing nothing, outside an administrator session, without the Tailscale
  adapter, on a Windows too old to have the feature (before Windows 10 1809 or Windows Server
  2019), or when the block would not hold: a firewall profile that is off or does not block
  inbound connections by default, a policy that turns local firewall rules off (the Orrery rules
  would not apply), an enabled rule that allows SSH and lets connections past block rules
  (`OverrideBlockRules`; it changes no rule it did not make), a rule by one of its own names
  with another scope, or a firewall it cannot read. It also refuses an `sshd_config` that
  listens on any port but 22, or that it cannot read in full (an `Include`, say). It reads the
  effective policy (Windows' `ActiveStore`), Group Policy and other managed rules included, and
  changes only local rules.
- A step that fails stops the run before `sshd` is started; run it again to finish.

**From your own machine**, add it as above (`orrery remote add you@desk-1 --tailnet`, or **Add
a machine…**). Its host key is not advertised by your tailnet, so you compare the fingerprint by
hand before you confirm, as for any first-seen key. Signing in uses the key or password your
Windows account accepts over SSH. For an administrator account, Windows reads its keys from
`C:\ProgramData\ssh\administrators_authorized_keys`, not from the account's own
`.ssh\authorized_keys`.

**Use an administrator account.** Over SSH, Windows doesn't let a standard account read scheduled
tasks and processes, which the setup needs. It refuses such an account before it changes anything
(#2659).

The setup then runs as that account: it installs under `%LOCALAPPDATA%\orrery-server`, downloads
and verifies the signed Windows server bundle on the host (with `--push-bundle`, or **Copy the signed bundle from this computer** in the app, your
machine carries it there and the host only verifies it), and registers the scheduled task
`\Orrery\orrery-server`.
- **At boot, or at logon.** Where the account may register a task that starts at boot, the
  daemon runs whether or not anyone is logged on. Otherwise the task starts when the account
  logs on, and the setup says so; setting it up again while the account is an administrator
  moves it to boot.
- **Stop or restart it by hand** through that task, in Task Scheduler or with
  `Stop-ScheduledTask` and `Start-ScheduledTask` (`-TaskPath "\Orrery\" -TaskName "orrery-server"`).
  The daemon notices that its task was stopped and closes within about 20 seconds. Servers set up
  by 0.10.0 or earlier leave it running until they are updated: end the `node.exe` under
  `%LOCALAPPDATA%\orrery-server\releases` as well, before you start the task again.
- **After a crash** the daemon starts again by itself after about 10 seconds. After more than five
  crashes within the same hour it stays stopped: find out why, then start the task by hand.
  Servers set up by 0.11.0 or earlier stay stopped after any crash until they are updated (#2727).
- A setup directory whose path has a space is refused for now.
- **The rest of the setup (#2415).** `remote add`'s `--join`, `--pool`, `--remote-id`, `--repo` and
  `--workflow` work as on Linux, and so do `remote push-repo`, `remote copy-workflows` and the
  app's **Use as workspace** and **Copy to configuration**. Repositories and copied workflows go
  under `%LOCALAPPDATA%\orrery-server`, in the same `repos`, `checkouts` and `copied`
  directories, and the config names them with `/` (`C:/Users/you/AppData/Local/…`). Pushing a
  repository needs [Git for Windows](https://git-scm.com/downloads/win) on the host, on the
  `PATH`. Each check on the host starts its own PowerShell, so a push or a copy takes longer than
  on Linux. A directory there that is a link or junction is refused.
- **Agents (#2414).** `--agent`, `orrery remote agent` and **Agents** in the app install and sign in
  Codex, GitHub Copilot CLI and Claude Code as
  [on Linux](#installing-and-signing-in-agents), at the same versions, in their Windows x64 builds
  and against their own shipped lock (`tools/deploy/host-agents.win-x64.lock.json`). The host needs
  neither Python nor npm: Windows' own PowerShell does the work. They go under
  `%LOCALAPPDATA%\orrery-server\agents`. Codex and Claude Code run through adapters that need
  Node, so their installs hold a copy of the server's own `node.exe`, which the next server update
  does not move. A package path Windows would change, or one too long for it, is refused.
- Update it from the desktop app ([Windows servers](UPDATING.md#windows-servers)). Setup itself
  never changes which release a server runs.

#### Alternative: WSL 2 with Tailscale SSH

If you would rather not turn on the Windows OpenSSH Server, a WSL 2 distribution such as Ubuntu
can join your tailnet as a Linux machine of its own, with `sudo tailscale up --ssh` inside it.
Orrery then sets it up by the Linux path above and does not know it runs under Windows. WSL runs
the Windows host's own architecture, so on an x64 Windows host the distribution is a Linux x64
machine; **Add a machine** sets up Linux x64 hosts only, so a distribution on an Arm64 Windows host
cannot be set up this way. The distribution is a tailnet node of its own, and your tailnet's access rules and
Tailscale SSH rules must allow your login to it: turning on Tailscale SSH there grants no access by
itself. Orrery does not build for or test this setup, and it has costs you take on yourself:

- Tailscale's own guide for WSL 2 recommends running Tailscale on the Windows host only, and
  says WSL 2's default interface MTU (1280) is too small for Tailscale until you raise it.
- The distribution is a second node on your tailnet, beside the Windows host if that runs
  Tailscale too.
- WSL stops a distribution once nothing is using it, and systemd services do not keep it
  running. While it is stopped, the machine shows as offline and its daemon is not running, so
  keeping it running is up to you.

See [Install Tailscale on Windows with WSL 2](https://tailscale.com/kb/1295/install-windows-wsl2).

## Peer collaboration across machines (experimental)

With the experimental `peer-collaboration` flag on (`experimental: { peer-collaboration: true }`
in each workspace's configuration, or `ORRERY_EXPERIMENTAL=peer-collaboration`) on the CLI and
every daemon involved, agents in
one request can message each other ([Peer collaboration](peer-collaboration.md)). Across
machines:

- **The mailbox is the root run's daemon's.** Whatever machine an agent runs on, its messages are
  stored and delivered by the daemon that drives the request's root run. Inspect and cancel there.
- **Agents on SSH hosts** (section 2) use that mailbox through the SSH connection their step
  already has. Nothing new listens on the host, and the agent's short-lived peer credential is
  passed to it, never written to the workspace.
- **Agents in a delegated run** (section 4) join through the delegation bridge and show as
  participants bridged from the other daemon's workspace. A dropped tunnel holds their
  deliveries `pending` until it returns. A worker daemon that refuses one sends the sender a
  `status` message saying why. The worker daemon needs peer collaboration on, the same group in
  its configuration, and a credential for the parent issued with `--peers`; a worker that does not
  list the `collaboration` admit field is refused before anything is admitted
  ([Delegated and remote agents](peer-collaboration.md#delegated-and-remote-agents)).
- **The app** shows a run's Messages tab from the daemon it is connected to. Open the root run on
  the daemon that started it to see the whole conversation.

The **Two daemons** workflow below also runs on pull requests into `feature/**` branches. It runs
the delegation bridge between two real daemons (a cut link and a delegating session recovered from its receipt included), not
the five-agent peer proof, which is in-process ([Evidence](peer-collaboration.md#evidence)).

## Coordinator topologies (incubating)

With the experimental `coordinator` feature, the coordinator a person talks to is the one on the
daemon the app is focused on. Reaching any other daemon needs the incubating `coordinator-remote`
flag as well (#1908). That daemon reaches other daemons only by dialling them over a link
enrolled for it (`orrery remote enroll <id> --coordinator`, section 4), or, for the app's bundled
daemon that nothing can dial, through the open app's relay. Each topology is a pair: how the person
reaches the coordinator's daemon, and how that daemon reaches the daemon that holds the runs.

Remote use stays incubating, behind `coordinator-remote`, until every dialled row below has a
passing test or a recorded manual run (#1902). The automated rows run real `orrery serve` processes from the compiled CLI, each with
its own store, port and credentials, and the Claude Agent SDK stand-in as the coordinator's agent.
The stand-in uses no account and no model, and plays one scripted tool call per turn. Every linked
daemon is reached through a throwaway loopback sshd over the route its `remotes[]` entry names, and
enrolled by its own CLI over that ssh. All daemons run on one machine, except in the tailnet row.

| Row | How it is proven | Test or manual run | Limits |
| --- | --- | --- | --- |
| Local coordinator, local runs | The coordinator reads its own daemon's runs, and no link is opened. | `coordinator-topology-1902`: *local coordinator, local runs*, plus the single-daemon suites of phases 1 to 3 | The bundled daemon stops with the app, so watches and waits pause until the app is opened again. A standing `orrery serve` has no such limit. |
| Local coordinator, remote runs, over SSH | Three daemons. The first use of a linked daemon in a thread is a card that the person approves. Reads then return that daemon's rows, labelled with it, from the store its discovery named. A cancel or an answer there is refused, nothing is proposed, and the run is unchanged. A credential revoked there is reported as refused and never as an empty daemon. `orrery coordinator daemons` prints the same list. | `coordinator-topology-1902`: *lists the linked daemons…*, *…first use is approved…*, *…a change or an answer there is refused…*, *…credential revoked…* | The coordinator credential is read-only: no start, cancel, message or answer is offered or routed on a dialled daemon, so a live ask there is answered on that daemon, not through the coordinator. Approval is per thread. The coordinator list reuses a probe for up to 10 s, and its `checkedAt` says when it was made. Watches on a linked daemon poll (#1900), since the link has no push: every 30 s, ending after 6 hours unreachable. The credential expires after 90 days; `--issue` replaces it. |
| Local coordinator, remote runs, over a tailnet | Enrollment with the keys the tailnet advertises. The coordinator list then shows the link reachable, advertising `list_runs` and no tool outside the reviewed read-only inventory (`tools/coordinator-topology/daemon-row.mjs`; a missing or empty tool list, or any other tool, stops the run). The remote is taken off the tailnet and shows as unreachable with when it was last heard. Once back, it is reachable and read again without a new enrollment or approval. | `coordinator-tailnet-1902`, in the **Tailnet** workflow: two containers with the official Tailscale client on a tailnet of their own, and the stand-in as the agent. For a run on your own tailnet, with an optional question to a real coordinator: `tools/coordinator-topology/tailnet-manual.sh <remote-id> [--ask]`. No such run is recorded. The read-only check both use runs against fixtures in `tools/test/coordinator-topology-daemon-row-1902.test.js`, which also keeps the inventory equal to what the registry lets a linked daemon offer. | The test's control plane is Headscale, not Tailscale's own. Needs `experimental: { tailnet-hosts: true }` and Tailscale SSH on the remote. A login over Tailscale SSH has none of the service's environment, so the remote's `serverCommand` must set `ORRERY_INCUBATING=coordinator-remote` itself while remote use is incubating. An unattended tailnet login under check mode can be refused, as for delegation. Orrery changes neither the tailnet nor its policy. |
| Remote coordinator, runs beside it | The person's thread on the coordinator's daemon is reached through an ssh port forward, as an SSH profile reaches it. The coordinator reads the runs beside it. | `coordinator-topology-1902`: *remote coordinator, runs beside it and on another remote…* | The coordinator's agent needs its own login on that server, and one person's subscription must not serve other people's work there. The flag must be on in that daemon's environment. The saved-HTTPS ingress route is not exercised here. |
| Remote coordinator, runs on another remote | The same forwarded daemon dials a second daemon over its own enrollment. The thread asks for that daemon's first use again (approvals are per thread) and then reads its rows. | `coordinator-topology-1902`: *remote coordinator, runs beside it and on another remote…* | As the SSH row. Server-to-server SSH must be allowed by the person's own network or tailnet policy. In the test, both remotes are on one machine. |
| Remote coordinator, runs on this computer, standing daemon | The linked daemon goes off the network while it keeps running: a read and a fan-out say it is unreachable, with when it was last heard and no rows, and the other daemons are unaffected. Back on the network, it is read again with no new enrollment or approval. After a restart, the daemon is another store instance: the thread that approved it asks the person again, on a card naming the new and the old store, and then reads it. | `coordinator-topology-1902`: *a standing daemon off the network…*, *a standing daemon that restarted…* | Nothing wakes the machine. Every restart of the linked daemon needs a new approval in each thread that uses it. A turn a watch started asks for none and is refused (`TARGET_CHANGED`). |
| Remote coordinator, runs on this computer, through the app relay | Two daemons, with the app's own main-process relay (`CoordinatorRelayClient`) between them. The remote lists this computer as a `relay` link. After the person approves the first use, it reads this computer's runs. A cancel is refused. A start is a card in the thread and then a prompt in the app, and the app admits the run with its own credential, recording the remote's thread and action. Quitting the app withdraws the relay. | `packages/app/test/coordinator-relay-topology-1902.test.ts` | Only while the app is open. The relay's credential is read-only. A start needs the person twice: in the thread, and again in the app. Once the app quits, the remote no longer lists this computer. A dropped connection is covered by the relay's own tests (`coordinator-relay-1903`). |
| Several run-holding daemons at once | `list_runs` with `daemon: "all"` gives one group per daemon, each with its own `checkedAt` and store and only that daemon's rows. A change aimed at `"all"` is refused. Losing one daemon leaves the others answering. | `coordinator-topology-1902`: *several run-holding daemons…*, *a standing daemon off the network…* | Only `list_runs` and `list_approvals` fan out. A change names exactly one daemon. At most 16 linked daemons. |
| A step delegated onward to a worker | Not a separate dial. The worker is reached as a linked daemon in its own right (the SSH row). | Covered by the SSH row; the parent's view of the step is single-daemon | Status always. The coordinator cannot message the worker's agent, because the link is read-only. |
| A run driven by another process on the same store | Not dialled. | `coordinator-answers-1889`: *answers a live question only on the daemon that owns its turn* | Live sessions and live asks belong to the owning process. The daemon answers `owner-unavailable`, and the coordinator says so. |

The automated matrix runs in the **Two daemons** workflow (below), with sshd required, in the step
"Coordinator topology matrix". It takes about half a minute. The main check runs the same files and
skips the SSH rows where the runner has no sshd. To run it locally: `pnpm run build`, then
`ORRERY_REQUIRE_SSHD=1 pnpm exec vitest run packages/cli/test/coordinator-topology-1902.test.ts
packages/app/test/coordinator-relay-topology-1902.test.ts`, with `openssh-server` installed.

## How this is tested

The **Two daemons** workflow (`.github/workflows/two-daemons.yml`) runs on every pull
request into `main` or a `feature/**` branch that touches the daemon, CLI, protocol, host or
delegation code:

- **Two daemons over loopback ssh:** two daemons on one runner, with one behind a throwaway
  sshd. These are the enrollment, refusal and recovery cases from
  `packages/cli/test/delegation-883.test.ts`. The same job runs the daemon dashboard's hub matrix
  (`packages/cli/test/dashboard-two-daemons-2014.test.ts`) and opens its page in a browser against
  live daemons (`pnpm run dashboard:live`).
- **Two machines in containers:** `packages/cli/test/delegation-machines-885.test.ts`
  builds this checkout's server bundle (unsigned) and installs it in separate Ubuntu 24.04 containers
  (`packages/testing/machine/Dockerfile`) on a private network. A parent and a second parent
  each enroll with the worker's host key and an issued credential. The test then checks
  delegation with the artifact brought back, a forwarded gate, cancellation, the parent
  dropping off the network mid-step and reattaching without a second submission, and both
  parents together never exceeding the worker's cap of 2.

To run the container test locally: `pnpm run build`, then
`ORRERY_TWO_MACHINES=1 pnpm exec vitest run packages/cli/test/delegation-machines-885.test.ts`
with Docker running. `ORRERY_SERVER_BUNDLE` reuses a built bundle, and `ORRERY_MACHINE_BASE` names
a base image that already has the packages, for a host without the Ubuntu archive.
Both jobs run on pull requests that change the paths listed in that workflow:
the daemon, CLI, protocol, engine, core, store and agent sources, the testing fixtures, the
bundle build, and the lockfile and package manifests. A change outside those paths does not
start them.

The **Tailnet** workflow (`.github/workflows/tailnet.yml`) runs delegation over a real tailnet
(#1225): `packages/cli/test/tailnet-hosts-1225.test.ts` joins the same containers to a tailnet of
their own, with the official Tailscale client in each and a Headscale control plane. The workers run
Tailscale SSH and no sshd. It checks enrollment with the advertised host keys, a pool spreading
steps, a renamed machine, one that goes offline, one that drops off mid-step, a login held in check
mode, and the refusal of a machine with other host keys or of another machine under the same name.
Pull requests that touch this code run it on Tailscale 1.104.7 and 1.106.6 with Headscale 0.29.9; a
weekly run uses Tailscale's current stable release. `packages/cli/test/tailnet-setup-2448.test.ts` sets
a server up there: `orrery remote add --tailnet --push-bundle` on a machine with systemd and no
Orrery, from the signed bundle of a pinned published release (0.10.0), then a pool, the repository, a workflow, a
daemon restart and a delegated step. `packages/cli/test/coordinator-tailnet-1902.test.ts` is the coordinator's
tailnet row above. None covers Tailscale's own coordination server, the app or
Windows hosts. To run them locally: `pnpm run build`, then
`ORRERY_TAILNET_MACHINES=1 pnpm exec vitest run packages/cli/test/tailnet-hosts-1225.test.ts` (or
another of its files) with Docker running and `/dev/net/tun` present. `ORRERY_SERVER_MACHINE_BASE` names
a base image that has the server machine's packages.

The **Hooks acceptance** workflow's `reach` job (`.github/workflows/hooks-acceptance.yml`, also on
dispatch from any branch) runs a parent and a real remote `orrery serve` with hooks on each, a wire
capture of the delegation link (`packages/cli/test/hooks-two-daemons-1947.test.ts`), and `tool.pre`
on a Claude Agent SDK session on a loopback SSH host (`packages/cli/test/hooks-tool-pre-ssh-1947.test.ts`),
with sshd required.

This container test is not release acceptance. It installs an unsigned bundle built from the
checkout and does not verify a signature or a native install. Signed bundles and installs on
real hosts are accepted separately, with the project's release-testing approach.
