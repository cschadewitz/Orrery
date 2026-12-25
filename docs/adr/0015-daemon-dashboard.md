# ADR 0015 — Daemon dashboard: a read-only web page each daemon serves, never on a public address

**Status:** proposed (experimental behind the `daemon-dashboard` flag, #2002; promoted from
incubating in #2020). The six decisions
below shape every issue of the workstream. The answers under "Scope answers" are recommended and
pending the owner's confirmation.

## Context
A person who wants to see the work in progress has the desktop app, which shows it on one
computer while the app is open, and the CLI. The owner asked for a dashboard that each daemon
hosts as a web site, with one daemon that can be made the top-level host for several, reachable
only on the local network or the tailnet.

The daemon already has most of what such a page needs, and none of what a browser needs:

- One HTTP handler per listener (`handlerFor(gate)` in `packages/daemon/src/server.ts`), each
  with its own `TransportGate`, serving `GET /health`, `POST /rpc` and `/socket`. Every other
  path answers one 404 envelope.
- Transport rules (`packages/daemon/src/auth/transport.ts`): token or loopback mode, no
  credential in a URL, an `Origin` refused unless allow-listed, a loopback `Host` check, and a
  non-loopback bind refused without `trustedProxies`.
- An opt-in tailnet ingress (#1644): a second listener on a 0600 Unix socket that only
  `tailscale serve` reaches, with HTTPS required and Funnel refused.
- Credentials with presets, expiry, rotation and revocation (`auth/credentials.ts`), and an
  operation inventory that denies by default.
- Bounded, allowlisted read projections (`operator-read-model.ts`), agents and host resources.
- Daemon-to-daemon links for delegation: a pinned, enrolled link per remote, checked before use.
- No cookie, session or static file code, and no request rate limiter. A browser is refused
  outright unless its origin is in `allowedOrigins`, which is empty by default.

## Decision
- **A route table in the daemon's existing HTTP server.** No second server and no second process
  for loopback and the tailnet. `startDaemon` takes `DaemonOptions.dashboard`. On a listener
  that carries the dashboard, `handlerFor(gate)` gives a path under `/dashboard/` to the
  dashboard's route table before its own 404; everything else behaves as it does today. Static
  files reach the daemon through an `AssetSource` (`get(path)` answers bytes, a content type and
  a content hash) that the caller passes in, so `@orrery/daemon` depends on no UI package and
  the bundled daemon needs no files beside it. Nothing is mounted unless the flag is on, the
  option is given and the option lists a listener by name. No listener is a default: an option
  that lists none, or an empty list, serves nothing anywhere.
  - The mount is resolved against what the daemon opens, and fails closed. A listener's name
    says nothing about who can reach it, so `dashboardMount` reads the bind address and the
    proxy policy before any listener opens. `main` carries the dashboard only while it is
    loopback-only: bound to a loopback address, with no reverse proxy named in `trustedProxies`.
    Listing `main` on any other daemon is a `DaemonSecurityError` and the daemon does not start.
    `tailnet-ingress` carries it when the ingress socket is open. Any further listener is a
    later, explicit opt-in of its own.
  - The route table sits behind the listener's transport gate. A dashboard path is looked up
    only after that listener's `TransportGate` admitted the request (`admitTransport`): the
    trusted-proxy, peer and loopback `Host` rules on the main listener; https, no Funnel and the
    app capability on the tailnet ingress; no credential in a URL on both. On the main listener
    it also refuses a request that carries forwarding headers, because a proxy the policy does
    not name is relaying it. A refused request gets the gate's refusal, is audited as a `/rpc`
    refusal is, and reaches no route.
  - Each route adds its own checks. The gate decides no caller for these paths, so every route
    slice keeps the ingress restrictions above and adds its own: a route cannot be registered
    without a guard, which checks its session cookie and requires an `Origin` equal to the
    listener's own on anything that is not a plain read.
- **The page reads only the `dashboard.*` facade.** The facade is an allowlisted projection over
  read models that exist: runs and steps, what waits on a person, agents, host resources. A
  browser session dispatches only a fixed list of `dashboard.*` reads. The clamp is that list,
  not the credential: an owner's session still cannot call a mutation, and cannot reach `/rpc`,
  configuration, artifact bodies or agent output. One exception is incubating: while the
  `remote-files` flag is on as well, the list has one more read, `dashboard.files`, and one address
  sends the bytes of a run's deliverables and agent-returned media to a session that holds
  `artifacts.read` (#2547).
- **Sign-in makes a server-side session from an existing credential.** A person pastes an Orrery
  credential once, in a `POST` body. The daemon checks it with the existing `CredentialStore`
  and sets an opaque `HttpOnly`, `SameSite=Strict` cookie (`Secure` off loopback). The session
  is that credential's principal and scope, clamped to reads, and is rechecked against the
  credential on every request, so revoking the credential ends it. Sessions are held in memory
  only. No token is ever in a URL, and there is no second principal store.
- **The hub pulls from members over enrolled links.** A daemon is a top-level host when its
  configuration lists members from its own `remotes:`. It reads each member's `dashboard.*` over
  the pinned, enrolled link delegation already uses, with a separate read-only credential under
  its own enrollment purpose, so revoking one leaves the other working. Members never push, and
  a hub never re-exports another hub's members: one level, no cycles, no transitive trust. A
  member that is not current keeps its last answer, marked as such, and is left out of totals;
  it never reads as zero work.
- **Exposure: loopback, the tailnet ingress, an opt-in local network listener, never public.**
  - Loopback: the daemon's main listener, when the caller lists it and it is loopback-only (see
    the mount rule above). A main listener bound off loopback or behind a reverse proxy carries
    no dashboard; a proxied route would need an opt-in of its own and is not decided here.
  - Tailnet: the ingress socket that already ships. Nothing new listens.
  - Local network: a separate listener, opt-in per machine by a start-up flag (never a
    configuration key, so a remote `config.set` cannot open it). It serves dashboard routes only
    (`/rpc` and `/socket` answer 404 there), always terminates TLS itself, binds one address of
    the machine in a private range, and refuses peers outside it.
  - Never the public internet: no dashboard listener starts on an unspecified or non-private
    address, a Funnel request is refused on every dashboard route, and the main and local
    network listeners refuse dashboard requests that carry forwarding headers. Authentication is
    required on every route regardless.
- **Read-only.** The dashboard has no write besides signing in and out. That is enforced by the
  route's method list, stated as `mode: "read-only"` in the session's own answer, and has to be
  proven by a table-driven test over the whole operation inventory. A write mode is a separate,
  later decision with its own requirements.

The work landed through pull requests into `feature/daemon-dashboard`, with everything also
behind the then-incubating flag, so the branch could land on `main` dark at any point. The branch
numbered its protocol minors from a block reserved for it (2.150 to 2.159); on landing (#2020)
they were renumbered 2.92 to 2.99, above the coordinator's block 2.83 to 2.90 and its 2.91 on `main`
(`version.ts` has the table). The HTTP routes under `/dashboard/` are not protocol methods
and take none.

## Deliberately not changed
- **`validateDeployment`.** The daemon's control API still never binds off loopback without
  `trustedProxies`. The local network listener is a listener of its own with its own checks, not
  a relaxation of this one.
- **The `/rpc` and `/socket` rules.** Token or loopback mode, no credential in a URL, the
  `Origin` and `Host` checks: all as they are, on every listener that has them. Neither route
  ever accepts a cookie. The dashboard's paths reuse the same gate's listener rules; the one
  rule added for them (forwarding headers on the main listener) applies to no other path.
- **`allowedOrigins`.** It stays empty by default and is not how the dashboard is admitted. The
  page is same-origin only: the dashboard's own gate requires an `Origin` equal to its
  listener's origin on every write, and sends no CORS headers, so no other origin can read a
  reply.

Also unchanged: credentials and presets keep their meaning (a new `dashboard` preset is
additive), delegation's enrollment and its credential are not shared with the hub, and the
desktop app still has no dashboard of its own (`docs/design/10-information-architecture.md`);
this is a separate surface in a browser.

## Scope answers (recommended, pending owner confirmation)

| Question | Recommended answer |
| --- | --- |
| Local network: a built-in TLS listener, or a documented reverse proxy only? | Built in, as the last network route: dashboard routes only, TLS always. |
| Who builds enrollment purposes and the linked-daemon reader the coordinator also plans (#1897, #1898)? | This workstream, generically; the coordinator consumes them. |
| Share row schemas with the mobile read contract? | Yes: one neutral module of shared rows and limits, so the two do not drift. |
| Is approve-in-app sign-in in this milestone, or is pasting a credential enough? | In, but last. Pasting a credential comes first. |
| Does the desktop app's bundled daemon serve the dashboard beyond loopback? | No. Loopback only; the other routes are for daemons started with `orrery serve`. |
| How deep does a run go? | Status and structure only. No agent output and no artifact text. #2547 widens this to a run's files, only while the incubating `remote-files` flag is on; promoting that flag needs the owner's confirmation of this answer. |
| Is any write (answer a gate, cancel a run) wanted in this milestone? | No. A later write mode takes its own protocol minor when it comes; none is held for it. |
| When the flag is promoted, is the loopback dashboard on by default? | Yes for loopback, which still needs a credential. The local network listener is always explicit. |

An answer the owner changes is recorded here, with the issues it adds or drops.

## Consequences
+ One server, one set of transport rules and one credential store: the dashboard adds a gate
  profile and a route table, not a second way in.
+ What a browser can read is one reviewable list of methods and one field allowlist, the same on
  a daemon and through a hub.
+ The hub needs no new transport and no new trust decision, and a compromised hub holds nothing
  that can start, steer or configure anything on a member.
+ With the flag off, with no option, or with an option that lists no listener, a daemon behaves
  as it did before: `/dashboard/` is an unknown path.
− A daemon behind a reverse proxy cannot serve the dashboard on its main listener at this seam,
  and the daemon cannot detect an undeclared proxy that strips its forwarding headers and
  rewrites `Host`; the documentation has to say so.
− The daemon gains what it never had: cookies, sessions, static files and rate limits, each a
  new surface to test and to keep strict.
− A second read facade beside the operator reads, kept honest by sharing its projection with the
  mobile contract.
− The local network route costs a certificate warning on first visit when the daemon makes its
  own certificate, and the daemon cannot detect a person who tunnels the port out by hand; the
  documentation has to say so.
− A hub polls: daemon-to-daemon reads are HTTP only, so a member's change shows after the next
  poll, not at once.
