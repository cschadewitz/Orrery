# The daemon dashboard (experimental)

The daemon dashboard is a read-only web page that a daemon serves itself, under `/dashboard/`.
Open it in a browser on this computer, on a device on your tailnet or on your local network to
see what the daemon is doing: runs and their steps, what is waiting on a person, agents and
sessions, and the host's load. One daemon can also be made the hub, which reads other daemons
(its members) and shows how each of them stands.

The listeners it supports do not expose it to the public internet by themselves (do not put a
public forward or tunnel in front of one: see [On your local network](#on-your-local-network)),
it always needs a sign-in with an Orrery credential, and it changes nothing. The design is in [ADR 0015](adr/0015-daemon-dashboard.md); the security rules,
which this guide does not repeat, are in
[daemon security](daemon-security.md#dashboard-experimental).

**Status.** Experimental behind the flag `daemon-dashboard` (tracking issue #2002, promoted in
#2020), off by default. The owner opts in with `experimental: { daemon-dashboard: true }` in
`orrery.config.yaml` (or `ORRERY_EXPERIMENTAL=daemon-dashboard`); the incubating switch
`ORRERY_INCUBATING` no longer reaches it. With the flag off a daemon behaves as it did before the
dashboard landed. Names and behaviour can still change before it is stable.

A change in the app's Settings that turns the flag on shows this warning in the review, and Save
waits until the owner accepts it. Editing `orrery.config.yaml` directly or setting
`ORRERY_EXPERIMENTAL` passes through no review. Whichever path turned it on, the daemon logs the
warning (a `warn` with `feature: "daemon-dashboard"`) when it starts with the flag on, and when an
applied configuration turns it on:

> The daemon dashboard is experimental. It is a read-only web page of this daemon's work: a
> signed-in browser reads status and can change nothing. It is served only when you start the
> daemon with `orrery serve --dashboard`: on loopback by default, and on your local network or
> tailnet only when you also pass --dashboard-lan or --tailnet-ingress. Every browser must sign
> in, with a credential or with your approval. The supported listeners do not expose it to the
> public internet by themselves, and you must not expose it either: no port forward, no tunnel,
> no Tailscale Funnel. The daemon refuses requests that carry a Funnel or relay header, but it
> cannot detect a plain TCP forward.

The flag by itself serves no page: that takes `orrery serve --dashboard`. A change to
`experimental:` waits for a restart.

- [Before you start](#before-you-start)
- [Turn it on](#turn-it-on)
- [Sign in](#sign-in)
- [Approve a browser instead of pasting a credential](#approve-a-browser-instead-of-pasting-a-credential)
- [See and end browser sessions](#see-and-end-browser-sessions)
- [Over your tailnet](#over-your-tailnet)
- [On your local network](#on-your-local-network)
- [Make a daemon the hub](#make-a-daemon-the-hub)
- [What the page shows](#what-the-page-shows)
- [The files of a run](#the-files-of-a-run)
- [What the page never shows and never does](#what-the-page-never-shows-and-never-does)
- [What has been run, and what has not](#what-has-been-run-and-what-has-not)
- [When a start is refused](#when-a-start-is-refused)

## Before you start

- **A daemon you start with `orrery serve`.** The dashboard is an option of `orrery serve`. The
  desktop app's bundled daemon does not serve it.
- **Token authentication.** That is `orrery serve`'s default. A daemon started with
  `--unauthenticated-loopback` cannot serve the dashboard, because a browser signs in with a
  credential.
- **The flag, in each workspace that takes part.** In the workspace's `orrery.config.yaml`:

  ```yaml
  experimental:
    daemon-dashboard: true
  ```

  The daemon reads it when it starts, and `orrery auth issue --preset dashboard` and
  `orrery remote enroll --dashboard` read it from the workspace they run in. For a hub, each
  member's workspace needs it too. `ORRERY_EXPERIMENTAL=daemon-dashboard` in the environment of
  each of those processes does the same without the configuration entry.
- **From a source checkout, build the page first.** `pnpm run build` builds the web bundle
  (`packages/dashboard`) along with everything else; `pnpm --filter @orrery/dashboard run build`
  builds only the page. Without it the daemon answers 503 for the page under `/dashboard/` and
  serves everything else as usual. The daemon's single-file bundle always carries the page.

## Turn it on

In a workspace whose configuration opts in, start the daemon with `--dashboard`:

```sh
orrery serve --dashboard
```

It prints the dashboard's address beside the usual start-up lines:

```text
orrery daemon … listening on http://127.0.0.1:6722 (protocol 2.…)
dashboard (main): http://127.0.0.1:6722/dashboard/
dashboard: sign in with a viewer credential: 'orrery auth issue <name> --preset viewer'
dashboard: '--preset dashboard' adds host telemetry for the host panel; its token is a bearer credential on every daemon API, not only the dashboard
```

With `--dashboard` alone the page is served on the daemon's loopback listener, so only processes
on this computer can reach it. The main listener must stay loopback-only: `--dashboard` is
refused with a `--host` off loopback or with `--trusted-proxy`. To reach the page from another
device, use the [tailnet](#over-your-tailnet) or the
[local network listener](#on-your-local-network); both are separate opt-ins.

`--port` moves the main listener, and the dashboard with it. With the flag off, or without
`--dashboard`, `/dashboard/` is an unknown path, exactly as before.

Check it from another terminal in the same workspace:

```sh
orrery dashboard status
```

```text
dashboard: on (pid 4242, since 2026-12-12T10:00:00.000Z)
  main             http://127.0.0.1:6722/dashboard/
role: standalone
browser sessions: 0 of 32
```

`orrery dashboard status` reads a status file `orrery serve --dashboard` writes in `auth/`
(`auth/dashboard.json`, which holds no credential) and asks the daemon over loopback with the
workspace's local client credential. It prints each listener and its address, the daemon's role
(`standalone` or `hub`), the open browser sessions, and, on a hub, each member's state. It never
prints a credential. `--json` gives the same as JSON.

## Sign in

The page asks for one thing: an Orrery credential, pasted once into its sign-in field. Issue one
for each device that will open the page, with an expiry:

```sh
orrery auth issue phone --preset viewer --expires-at 2027-06-01T00:00:00Z
```

The token is printed once. Paste it into the page and sign in. Which preset to choose:

| Preset | What the page shows |
| --- | --- |
| `viewer` | Every workflow and run, what waits on a person, and agents. The host panel says it has no access. The least credential that signs in. |
| `dashboard` | The same, plus the host's readings (`host.telemetry.read`). Issuing it also needs the flag. |

Both also hold `artifacts.read`, so while the incubating flag `remote-files` is on too, a browser
signed in with either can see and download [the files of a run](#the-files-of-a-run).

A narrower credential signs in too, and each part of the page it may not read says so instead of
showing a number. A credential with more grants (an owner's) signs in, but the page still only
reads.

What happens when you sign in:

- The page sends the credential once, in the body of a `POST` to `/dashboard/api/session`. It is
  never put in a URL, and the page does not keep it.
- The daemon checks it with its credential store and answers with a session cookie, never the
  token. The cookie is `HttpOnly` and `SameSite=Strict`, and on https listeners it is also
  `Secure` and named `__Host-orrery-dash`. On the plain-HTTP loopback listener it is
  `orrery-dash`.
- The session is that credential's principal and grants, clamped to the dashboard's fixed list
  of reads. It ends after 12 hours unused, 7 days after sign-in, when the credential expires, or
  when the daemon restarts (sessions are held in memory only). A daemon holds at most 32.
- Every request reads the credential again, so `orrery auth revoke <credential id>` ends every
  session made from it on the next request.
- The cookie is set with `Path=/` (a `__Host-` cookie must be). Cookies are scoped to a host,
  not a port, so the browser may also send it to other services on the same host when its
  `Secure` and path rules allow. The daemon accepts it only on the dashboard listener it was
  made on and only under `/dashboard/`; `/rpc` and `/socket` never read it.
- Five failed sign-ins in a minute from one address, or 30 in all, and the daemon answers "Too
  many attempts" for a while.

**The token is not the cookie.** The cookie can only make the dashboard's reads. The token you
pasted is an ordinary bearer credential, accepted by every daemon API with all its grants. Keep
it off shared devices, give it an expiry, and revoke it when the device no longer needs it.

Sign out with **Sign out** in the page's header. That ends the session on the daemon and clears
the cookie; the credential still works.

## Approve a browser instead of pasting a credential

A browser can also ask to be let in without any credential typed into it (#2018). The owner
approves it from a terminal, and the daemon issues a credential for that browser that nobody
sees.

1. On the sign-in page, under **Or ask the owner**, press the button. The page shows a short
   code, eight letters and digits such as `ABCD-EFGH`, and waits.
2. On the daemon's machine, in the workspace, list the browsers that are waiting:

   ```sh
   orrery dashboard pending
   ```

   Each line has the code, the listener the request arrived on, the address that listener saw,
   when the request was made and when it ends.
3. Check that the code is the one on the device you mean to let in, then approve it, or deny it:

   ```sh
   orrery dashboard approve ABCD-EFGH
   orrery dashboard deny ABCD-EFGH
   ```

   A code is accepted with its dash, a space or neither, in either case. `approve` takes `--preset
   dashboard` (the default) or `--preset viewer`, both read-only, and `--expires-at <date>`.

The page notices within a couple of seconds and signs in. What approval does:

- The daemon issues a fresh credential from the read-only preset for a principal named after the
  browser (`browser-<listener>-<random>`), binds it to the browser that asked, and throws the
  token away as it issues it. No answer, log or audit record carries the token; `approve` prints
  the credential id, principal, preset and end. The credential lasts 7 days unless you name an
  end, and never outlives the credential that approved it.
- Only the browser that asked can use the approval: it holds a pre-session cookie that names the
  request, and the code alone names nothing a browser can use.
- It appears in `orrery auth list` like any other credential. `orrery auth revoke <credential id>`
  ends the browser's session.

Who may approve: `approve` asks the daemon with the credential `orrery` commands use in this
workspace (the daemon's local owner credential, unless `ORRERY_DAEMON_TOKEN` names another). It
needs `permissions.grant` and `config.write`, an unrestricted scope, and every permission of the
preset it issues, which in practice means an owner's credential. `pending` needs `config.read`;
`deny` needs `config.write`.

Limits: a request waits 5 minutes and is used once; at most 5 wait at once; one address may ask 3
times a minute and the daemon takes 12 a minute in all; and a code that matches nothing counts as
a wrong answer against every waiting request, the third of which voids it. A daemon started with
`--read-only` offers none of this, and pasting a credential is then the only way in.

A client that wants to show the waiting browsers as they change subscribes to the
`dashboard.signin.changed` notification (protocol 2.106), sent to a subscriber holding
`config.read` whenever a request is made, approved, denied, voided or ends. It carries no code: the
client reads `dashboard.signin.pending` again.

### From the desktop app

With the flag on, Settings has a **Dashboard** row. It shows whether the daemon serves the
dashboard and where (each listener's address, and the local network listener's certificate
fingerprint), the browsers waiting to sign in with the same code, listener, address and end as
`orrery dashboard pending`, and the browser sessions open now. For each waiting browser, choose
**Dashboard** or **Viewer** access and how long its credential lasts (1 day, 7 days or 30 days),
then **Approve**, or **Deny** it. **Copy address** copies a listener's address. **Sign out** asks
on the row first, then ends that browser session, as `orrery dashboard sessions revoke` does; the
credential still works for a new sign-in.

The row refreshes when the daemon says the waiting list changed (`dashboard.signin.changed`) and
when you press **Refresh**; it never asks on a timer. A request whose end has passed shows as
ended and cannot be approved. Approving needs the same grants as `orrery dashboard approve`,
checked against the credential the app connects with; when it lacks one, the daemon refuses
(`AUTH_FORBIDDEN`) and the row says which grant is missing.

## See and end browser sessions

```sh
orrery dashboard sessions
orrery dashboard sessions revoke ds_…
```

`orrery dashboard sessions` lists the open browser sessions, one per line: the session's public
id (`ds_` and 16 characters), the principal, the credential id it was made from, the listener,
the address it signed in from, when it was made and last used, and when it ends. The public id
is not the cookie and cannot be used as one.

`orrery dashboard sessions revoke <id>` ends that session. Its credential keeps working, so the
device can sign in again. To stop that too, revoke the credential with `orrery auth revoke
<credential id>`, which ends every session made from it.

Both commands talk to the daemon over loopback under the workspace's local client credential.
Listing needs `config.read` (`dashboard.sessions.list`) and revoking needs `config.write`
(`dashboard.sessions.revoke`). A browser session can call neither.

## Over your tailnet

The page can ride the daemon's tailnet HTTPS ingress, the same Unix socket `tailscale serve`
proxies to. Nothing new listens. Set up the ingress first as
[Running across machines](MULTI-MACHINE.md#reaching-a-linux-host-without-ssh-https-ingress)
describes: Linux only, the experimental `tailnet-https` flag (`experimental: { tailnet-https:
true }` in the workspace's `orrery.config.yaml`), a vetted `tailscaled` release, MagicDNS and HTTPS
certificates on for the tailnet, and a tailnet policy that lets only the devices you choose reach
port 443 on the host.

Then add `--dashboard`:

```sh
mkdir -m 0700 -p ~/.orrery-ingress
orrery serve --tailnet-ingress ~/.orrery-ingress/daemon.sock --dashboard
```

`orrery serve` prints a second address, `dashboard (tailnet-ingress):
https://<machine>.<tailnet>.ts.net/dashboard/`, and the `tailscale serve` command to run once, as
root. Open that address from a device the tailnet policy admits, and sign in as above.

- The daemon takes the tailnet's HTTPS name from `tailscale status --json`. With no HTTPS
  certificate domain there, the start is refused.
- Requests forwarded under any other name or `Origin`, requests not forwarded as https, and
  Funnel requests are refused. `orrery serve` also warns at start if `tailscale serve` shows
  Funnel on for that name. Do not turn Funnel on for it.
- `--tailnet-app-capability` narrows who may try, as it does for the rest of the ingress. The
  credential is still required.
- The cookie is `__Host-orrery-dash`, `Secure`, and bound to the ingress: a session made on
  loopback is no session here.

Orrery never runs `tailscale serve` for you and never edits your tailnet policy.

## On your local network

For devices on your local network that are not on a tailnet, the daemon can open one more
listener of its own. It is opt-in at start-up only, never a configuration key, so a
`config.set` from another machine cannot open it.

```sh
orrery serve --dashboard --dashboard-lan 192.168.1.20:6723
```

The address is one this machine holds on its local network interface; the port is your choice.

- **Dashboard routes only.** The listener serves the page, sign-in and sign-out, the event
  stream and the dashboard's reads ([a run's files](#the-files-of-a-run) among them while
  `remote-files` is on), and 404 for everything else, including `/rpc` and
  `/socket`. No request there is authenticated by an `Authorization: Bearer` header. The one
  place a credential is accepted is the one-time exchange at sign-in, where the page sends it in
  the JSON body of `POST /dashboard/api/session` and gets a cookie back; every later call uses
  the cookie.
- **One private address.** The address must be in `10.0.0.0/8`, `172.16.0.0/12`,
  `192.168.0.0/16`, `169.254.0.0/16`, `fc00::/7` or `fe80::/10`, held by an interface of this
  machine. A link-local IPv6 address needs its zone: `--dashboard-lan '[fe80::1%en0]:6723'`. The
  start is refused for `0.0.0.0`, `::`, loopback, a public address, an address no interface holds
  and tailnet addresses (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`), whose route is the ingress.
- **Who may connect.** Only peers on the bound interface's own subnet, read from its netmask.
  `--dashboard-allow <cidr>` (repeatable) adds more ranges; each must lie wholly inside one of
  the private ranges above and share no address with a tailnet range. Anything else gets 403.
  Requests that carry a relay header (`X-Forwarded-*`, `Forwarded`, `Via`, `Tailscale-*` and
  similar) are refused too, so an HTTP proxy that adds them fails closed. A plain TCP forward
  adds none and is not detected (see below).
- **Names.** Browsers may use the bound address, or a name you add with `--dashboard-name
  <name>` (repeatable, such as `orrery.lan`). Any other `Host` is refused. Orrery does not
  publish the name; that is your DNS or hosts file.
- **TLS always.** With `--dashboard-tls-cert <file> --dashboard-tls-key <file>` (both or
  neither) the daemon serves your certificate. Otherwise it makes its own: self-signed, P-256,
  naming the address and the names, kept in `auth/dashboard-lan.cert.pem` and
  `auth/dashboard-lan.key.pem` and reused across restarts while it still names the same address
  and names and has more than 30 days left. On Windows they are kept in `auth\dashboard-lan`, a
  folder only you and the system can open, made and checked by the same protected-storage layer
  the desktop app uses. Where that folder cannot be made private (the workspace sits under a
  folder others can change, or Orrery runs from a source checkout without that layer), no key is
  kept: each start makes one in memory and the fingerprint changes every time; name your own
  certificate to keep one.

At start, `orrery serve` prints the address (under the first `--dashboard-name`, when you gave
one), the certificate's SHA-256 fingerprint and the peer ranges it admits:

```text
dashboard (lan): https://192.168.1.20:6723/dashboard/
dashboard (lan): certificate SHA-256 AB:CD:…
dashboard (lan): the daemon made this certificate itself; compare the fingerprint with the one your browser shows before you accept it
dashboard (lan): peers allowed from 192.168.1.0/24
```

The first visit shows a certificate warning, because no authority signed the daemon's own
certificate. Before you accept it, open the certificate in the browser and compare its SHA-256
fingerprint with the one `orrery serve` printed (`orrery dashboard status` prints it again). If
they differ, do not continue.

What the daemon cannot see: someone who tunnels the port out by hand (an SSH reverse forward, a
VPN or a tunnelling agent on the same network) so that outside traffic arrives from an address
that looks local. Sign-in is still required in every case. Orrery opens no port in your firewall
and does no discovery on the network.

## Make a daemon the hub

A hub is a daemon that also reads other daemons, its members, for its dashboard. It pulls: a
member never sends anything to the hub, and a hub never shows another hub's members. Each member
is an entry in the hub's `remotes:`, reached the way delegation reaches a remote (an ssh tunnel to
the member's loopback port, or its tailnet binding). A member needs no delegating agent.

**On each member.** Run Orrery's daemon with the flag on and token authentication (`orrery serve`
in a workspace whose configuration has `experimental: { daemon-dashboard: true }`). It does not
need `--dashboard` unless you also want its own page. Its Orrery CLI on the ssh login's `PATH`
must run with the flag too, because it issues the hub's credential during enrollment: it reads
the same opt-in from the member's workspace configuration (the one `serverConfig` names, when the
remote has one), or `ORRERY_EXPERIMENTAL=daemon-dashboard` from the environment of the ssh
command. Get the member's host key fingerprint from a
source you already trust, such as its console:

```sh
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

**On the hub,** in `orrery.config.yaml`, name the member under `remotes:` and list it under
`dashboard.members` (at most 16):

```yaml
remotes:
  - id: build-box
    destination: ci@build-box.example
    identityFile: /home/me/.ssh/id_ed25519
    serverCommand: orrery
dashboard:
  members: [build-box]
```

Each entry under `dashboard.members` must be the `id` of a `remotes:` entry, listed once.
`dashboard.members` is not on the app's Settings form yet; edit the YAML.

Then enroll the member for the dashboard:

```sh
orrery remote enroll build-box --dashboard --host-key SHA256:...
```

- The member's own CLI issues a separate, read-only credential from its `dashboard` preset over
  the pinned ssh. The hub keeps it readable only by your user in
  `auth/remotes/build-box.dashboard.<credential id>.token`, with the record in
  `auth/remotes/build-box.dashboard.json`.
- It expires after 90 days, or at `--expires-at <date>`. Enrolling again within 30 days of the
  expiry renews it; `--issue` replaces it at once.
- It is independent of delegation. Revoking either credential on the member
  (`orrery auth revoke <credential id>`) leaves the other working, and enrolling one never
  touches the other's files.
- Once the host key is pinned, later enrollments need no `--host-key`. With the experimental
  `tailnet-hosts` flag, `--tailnet` takes the host key from the tailnet instead.
- On Windows, a hub cannot enroll a member for the dashboard yet.

Restart the hub's daemon (`dashboard.members` is read when it starts), with `--dashboard` so its
own page is served. Until it restarts, `orrery dashboard status` ends with a `restart needed` line
naming the members the configuration lists and the ones the running daemon reads, the **Fleet**
screen says that a restart is pending and which members it adds or removes, and
`orrery remote enroll --dashboard` reminds you of the same. A daemon that started with no members
is not a hub yet and has no Fleet screen, so there only the first and the last say so. After the restart, `orrery dashboard
status` on the hub says `role: hub` and lists each member's state:

| State | Meaning |
| --- | --- |
| `current` | The hub read it recently. |
| `stale` | It stopped answering. Its last answer is kept, marked with when it was last heard. |
| `never` | Not read yet since the hub started. This is not zero work. |
| `refused` | Its credential was refused, has expired, or now holds more than reads. |
| `identity-changed` | The daemon behind the link is not the workspace that was enrolled. Only the unauthenticated identity proof request reached it; no bearer credential and no authenticated read was sent. |
| `unsupported` | It serves no dashboard: an earlier release, or its flag is off. |
| `forbidden` | Your credential's scope on the hub is restricted, so you see no members. |

A state other than `current` comes with a fixed reason word, such as `unreachable`,
`timed-out`, `expired` or `no-dashboard`, never the error's text, a host name or an address. A
hub never adds members' numbers together.

An `unsupported` member shows its release only when it proved which workspace it is and then signed
the hub in. With the flag off, or on a release before the dashboard, a daemon does not answer that
proof (`POST /link/proof`), so the hub never sends it the credential, and a daemon tells its release
only to a signed-in caller. The hub then says `no-dashboard` and no release: run
`orrery --version` on that machine to see it.

How often the hub reads: each member every 5 seconds while someone is watching the fleet and
every 60 seconds otherwise, at most four members at once, backing off after a failure. A
member's change therefore shows after the next read, not at once.

Before every read, the member proves it is the enrolled workspace, and the hub checks that the
credential still holds nothing but reads. Only then is the credential sent. The details are in
[daemon security](daemon-security.md#dashboard-experimental).

On a hub the page has a **Fleet** screen (#2013): a card for the hub and one for each member, in
the configured order, each with its key counts, how it is linked and how current it is, and
links into that daemon's runs, attention and agents. Totals above the cards say how many daemons
they cover; a member that is not `current` is left out of them and says why in words, and a stale
one keeps its last numbers, dimmed, with when it was last heard. On the runs, run, attention and
agents screens a daemon switcher says which daemon you are looking at, and a member's rows are
read through the hub on demand. `orrery dashboard status` lists the members too.

## What the page shows

- **Overview.** The daemon's name, release, protocol, uptime and mode; a count for each of the
  eight run statuses, each linking to the runs with that status; how many things wait on a
  person; agent sessions against the cap; agent health; and the host's readings, with the host
  snapshot's own warnings. **Partial data** names each reading that is missing. "CPU limit not
  measured here" and "Memory limit not measured here" are usual on Linux: they are limits on the
  daemon's own cgroup, and the daemon reads them only where cgroup v2 exposes them at every level,
  which many machines and containers do not. "Warming-up" readings need a second sample and fill in
  by themselves.
- **Runs** and **a run.** The runs list, filterable by status, and one run's steps and their
  status and structure.
- **Attention.** What is waiting on a person.
- **Agents.** Agents and their sessions.
- **Fleet**, on a hub only. Every daemon at once, as in [Make a daemon the hub](#make-a-daemon-the-hub),
  and a switcher on the row screens to read one member's runs, attention and agents.

The page follows the daemon's event stream (`/dashboard/api/events`) and rereads what changed. A
part the session may not read says so instead of showing a number. Every count is a link to the
rows it counts.

## The files of a run

This part is incubating behind a second flag, `remote-files` (#2533, #2547), and off by default.
Start the daemon with both flags to have it: `daemon-dashboard` as above, and
`ORRERY_INCUBATING=remote-files` in the daemon's environment. With `remote-files` off, the page, the
daemon's methods and its addresses are as if it did not exist.

With it on, a run's page has a **Files** section below its steps: the deliverables the run made, and
the pictures and audio its agents returned. Files in a run's workspace are not among
them. Each has its name, type, size, the step it is from and when it was made.

- **Who sees them.** A session whose credential holds `artifacts.read`, for the runs in its scope.
  That is every preset, so a browser you let in to look at statuses can read the runs' deliverables
  too once the flag is on. A session without the grant reads "No access" there.
- **Pictures** (PNG, JPEG, GIF, WebP, AVIF, up to 20 MiB) are shown in a frame of a fixed height and
  load when they come into view. One that may move waits for a button when your system asks for
  reduced motion. **Audio** has a player that loads nothing until you press play. **Video** and
  **text** are shown when you ask. Nothing plays by itself.
- **HTML, SVG and Markdown** are shown as text, as they are written, never as a page or a picture.
  Text is the first 64 KiB of the file, without its invisible and direction-changing characters. When a
  value in it becomes protected, the text on the page is replaced at the list's next reading.
- **Download** saves the file as the daemon sends it, under its own name. In text, the values the run
  protects are replaced, and the row says so. A file that is not text and holds such a value is not
  sent, and the row says why.
- **The list** is read every 10 seconds while the run is open. It holds the newest 100 files and says
  when there are more. Past the newest 64 MiB together, a text can be downloaded and not shown. A dry
  run has no list; the address of a file one recorded still works for a caller who may read that run.
- **Signing out, revoking the credential or taking a permission from it** ends a download that is
  running, at its next piece of at most 1 MiB. What already arrived stays on the device.
- **On a hub** a member's files are listed (both daemons need the flag), but not shown or downloaded: the hub does not hold them,
  and does not pass their bytes on. The page says to open the run on the machine itself.
  Without `runs.read` and `artifacts.read` on the hub, the member is not asked.

A browser must send fetch metadata (`Sec-Fetch-Site`) for a preview or a download to work. Browsers
send it only to an https address or to this computer itself, which is what the three listeners are.

The rules that keep a file from acting as the page, and another site from reading one, are in
[daemon security](daemon-security.md#the-address-of-a-file-2547).

## What the page never shows and never does

**Never shows:** agent output, prompts, a run's inputs or launch variables, configuration, secrets,
memory, or the raw text of an error. The dashboard's reads carry status and structure only, through
one allowlist of fields. The one exception is [the files of a run](#the-files-of-a-run), only while
`remote-files` is on; with it off, no artifact body is shown either.

**Never does:** anything but read. Besides signing in and out, the page has no write of any
kind: it cannot answer a gate, start, cancel or steer a run, or change configuration. A browser
session can call only these methods, a fixed list in code that no option widens:
`dashboard.session`, `dashboard.overview`, `dashboard.runs`, `dashboard.run`,
`dashboard.attention`, `dashboard.agents` and `dashboard.fleet`, and `dashboard.files` while
`remote-files` is on. Every other method is refused, whatever the credential holds.

**No public listener of its own.** No dashboard listener starts on an unspecified or public
address, Funnel requests are refused on every dashboard route, and every route but the page's
own static files and sign-in needs a signed-in session. Orrery cannot see a forward or tunnel
you set up separately (see [On your local network](#on-your-local-network)), so do not put a
public one in front of it.

The daemon methods behind all this (`hello.methods` lists them on a daemon with the flag on and
token authentication): `dashboard.session`, `dashboard.overview`, `dashboard.runs`,
`dashboard.run`, `dashboard.attention`, `dashboard.agents` and `dashboard.watch` on every such
daemon; `dashboard.files` with the `remote-files` flag on too; `dashboard.fleet` on a hub; the owner's `dashboard.status`, `dashboard.sessions.list`
and `dashboard.sessions.revoke`; and, on a daemon that is not `--read-only`,
`dashboard.signin.pending`, `dashboard.signin.approve` and `dashboard.signin.deny`. With the flag
off, none of them exists.

## What has been run, and what has not

This guide was checked against the code as it landed on `main` (#2020), in a Linux cloud
container. Before the flag was promoted to experimental, the tailnet route, the local network
listener and a hub were then run on test machines, on 2026-12-21, with the Desktop CI build of
`main` at commit 106a8169 (Desktop run 50035611762). Fixes found during that qualification are in
#2306, #2318 and PR 2320. The results are recorded in
[daemon security](daemon-security.md#dashboard-experimental).

| Step | Run? |
| --- | --- |
| Turning it on over loopback, `orrery dashboard status`, signing in with a `dashboard` credential, a read through the page's API, a mutation refused, `orrery dashboard sessions` and `sessions revoke`, `orrery auth revoke` ending the session, `hello.methods`, the page served after `pnpm --filter @orrery/dashboard run build` | Run once, in a Linux cloud container from a source checkout, with `curl` in place of a browser. |
| The refusals without the flag, with `--unauthenticated-loopback`, `--dashboard-name` without `--dashboard-lan`, and `--dashboard-lan 0.0.0.0:…` | Run in the same container. |
| Over a tailnet | Run on test machines, 2026-12-21, through `tailscale serve` 1.104.7: the page was opened from a second tailnet device. Without a credential the device got the sign-in page and no data; it then signed in by the owner's approval, not a pasted credential. A wrong `Host` and a wrong `Origin` were refused. **Not run:** a real Funnel request (Funnel was left off). The Funnel refusal was checked at the daemon's ingress socket and is covered by the tests' synthetic listener, which speaks as `tailscale serve`. |
| The local network listener | Run on test machines, 2026-12-21, from a separate Windows machine on a private link-local subnet: the certificate fingerprint matched `orrery dashboard status`. It was read with a TLS client on that machine before the browser's warning was accepted, not in the browser's certificate viewer. A wrong `Host`, requests with a relay header, a reverse proxy that adds relay headers, and a peer outside the admitted ranges were refused. The same proxy adding no headers was not detected: a plain forward cannot be told apart. |
| Making a second daemon a member and reading it from a hub | Run on test machines, 2026-12-21: a hub with one member, both on the same machine, the member reached over ssh to loopback. The hub showed the member `current`, then unreachable, then `current` again once it recovered. Run again on 2026-12-25 from a source checkout in a Linux cloud container, following the steps above with two members on the same machine: `orrery dashboard status` asked for the restart, then listed both as `current`, and the Fleet screen covered 3 of 3 daemons. **Not run:** a member on another machine. Separately, the two-daemon acceptance matrix (#2014, `two-daemons.yml`) runs a hub and two members over loopback SSH in CI, a member on the published 0.10.0 server bundle, and members bound to a tailnet node through a stand-in Tailscale client. |
| The Fleet screen and the daemon switcher | The Fleet screen was read in the hub run above. In CI (`two-daemons.yml`), `pnpm run dashboard:live` opens the page in Electron's Chromium against live daemons on one machine: a member stopped and restarted behind loopback SSH, and a run whose status changes, each shown without a reload. The daemon switcher is covered by component tests and the browser policy suite (`pnpm run dashboard:policy`) against fixtures. |
| Approve-in-app sign-in (`orrery dashboard pending`, `approve`, `deny`) | A browser was signed in by the owner's approval in the local network run above. `deny` and the limits are covered by tests against a real daemon in-process over 127.0.0.1 and by the browser policy suite. |
| Sign-in in a real browser, and the certificate warning | Run on the local network listener, in a browser on the Windows machine: the certificate warning, sign-in by the owner's approval, and sign-out. Pasting a credential was run on 2026-12-25 in headless Chromium 159 on the loopback listener, by a script: a `viewer` and a `dashboard` credential, a wrong one refused, sign-out, `sessions revoke` and `auth revoke` each returning the page to sign-in, and `approve` and `deny`. **Not run:** pasting a credential by hand, or over the tailnet or local network listener. |
| The files of a run (#2547) | Covered by tests against a real daemon in-process on all three kinds of listener (the tailnet one through the tests' synthetic listener), and by the browser policy suite in Chromium over loopback, with a real run. **Not run:** on a phone or another machine, over a real tailnet, or in a browser other than Chromium. |

## When a start is refused

| `orrery serve` says | Do this |
| --- | --- |
| `--dashboard needs the experimental 'daemon-dashboard' flag` | Add `experimental: { daemon-dashboard: true }` to the workspace's `orrery.config.yaml`, or set `ORRERY_EXPERIMENTAL=daemon-dashboard` for the daemon. |
| `--dashboard signs browsers in with a credential, so it needs token authentication` | Drop `--unauthenticated-loopback`. |
| `--dashboard is served on the loopback listener and the tailnet ingress only` | Drop a `--host` off loopback and `--trusted-proxy`, or use `--tailnet-ingress` or `--dashboard-lan`. |
| `--dashboard with --tailnet-ingress needs the tailnet's HTTPS name` | Turn on MagicDNS and HTTPS certificates for the tailnet, then start again. |
| `--dashboard-lan serves the dashboard, so it needs --dashboard too` | Add `--dashboard`. |
| `--dashboard-name refines --dashboard-lan, which was not given` (also `-allow`, `-tls-cert`, `-tls-key`) | Add `--dashboard-lan`, or drop the flag. |
| `--dashboard-tls-cert and --dashboard-tls-key go together` | Give both, or neither. |
| `the dashboard's local network listener cannot bind it: …` | Bind one private address this machine holds, not a tailnet, public or every-address one. |

If `orrery dashboard status` says `off`, either no daemon in this workspace was started with
`orrery serve --dashboard`, or that daemon has stopped.
