# Spike: tailnet HTTPS ingress to the daemon (#1232)

Status: findings, 2026-12-03. Part of #1225. No code has changed. This note records a
**design option only**: it approves no implementation and enables nothing. The option would
change the daemon's transport contract (`docs/daemon-security.md`), so it needs the owner's
explicit decision before any implementation.

Decision, 2026-12-03: the owner approved this option for 0.9.0. Implementation is tracked in
#1644 (daemon listener), #1645 (CLI and setup) and #1646 (clients); the open decisions below
are settled in those issues. Enablement still waits for #1645's vetted-version check.

## Question

Can a client that cannot run SSH (for example a future iOS companion) reach a daemon over the
user's own tailnet, without weakening the daemon's transport rules?

## Short answer

Yes, on Linux hosts, with a **second, opt-in listener on a Unix socket** that only
`tailscale serve` is configured to reach. The loopback API stays exactly as it is. Windows hosts
cannot use this route today, because `tailscale serve` does not proxy to Unix sockets there.
The option is conditional on a vetted, supported Tailscale release (see
[Tailscale version requirement](#tailscale-version-requirement)); on any other version the
ingress stays disabled.

## What `tailscale serve` actually does

Read from the Tailscale source (`ipn/ipnlocal/serve.go` and `cmd/tailscale/cli/serve_v2.go`
on `main`, 2026-12). This is `main` behavior, not a release guarantee: the implementation must
re-check each row against the release it vets (next section).

| Behavior | Finding |
| --- | --- |
| Backend targets | A port, `host:port`, a URL, or `unix:/path` (Linux, macOS, BSD only; added late 2025). |
| Who may configure a `unix:` target | Root only (local admin check since mid-2026, tightened to root in November 2026). tailscaled dials the socket as root and refuses its own LocalAPI socket. |
| `Host` header | TCP backends get the original `Host` (the `*.ts.net` name). Unix backends get `Host: localhost`. The original is always in `X-Forwarded-Host`. |
| `X-Forwarded-Proto` | Set to `https` only when the tailnet client connected over TLS. Go's `ReverseProxy` strips any client-supplied `X-Forwarded-*` before serve rewrites them, so a tailnet peer cannot forge it. |
| `X-Forwarded-For` | Set (not appended) to the tailnet peer's 100.x address. |
| `Tailscale-User-Login` / `-Name` | Set for user-owned devices only. **Absent for tagged devices.** Client-supplied copies are stripped (including `_` variants). |
| `Tailscale-App-Capabilities` | Sent only for capability names listed with `--accept-app-caps`; the value is the JSON of the peer's matching grants. Stripped from client input first. Works for tagged devices too, because it is keyed by peer address, not user. |
| Funnel | A Funnel request carries `Tailscale-Funnel-Request: ?1` and never carries identity or capability headers. |
| WebSocket | Proxied (`httputil.ReverseProxy` handles `Upgrade`). `Authorization` and `Sec-WebSocket-Protocol` pass through, so both bearer forms keep working. |
| Certificates | HTTPS needs MagicDNS and HTTPS certificates turned on for the tailnet. The certificate is public, so the machine's `<name>.<tailnet>.ts.net` appears in Certificate Transparency logs. A Tailscale Service (`--service svc:<name>`) publishes the service name instead, but needs a tagged host. |

## Tailscale version requirement

Serve's Unix-socket backends and its app-capability forwarding both had security fixes in
2026. Tailscale's [security bulletins](https://tailscale.com/security-bulletins) and
[changelog](https://tailscale.com/changelog) are the authority; the entries that bear on this
design, as reported at the time of writing:

| Bulletin | What it fixed | Fixed in |
| --- | --- | --- |
| TS-2026-005 | Serve's root-only check for filesystem targets did not cover Unix-socket proxy targets, so a non-root operator could proxy root-only sockets ([tailscale#19977](https://github.com/tailscale/tailscale/pull/19977), [#20378](https://github.com/tailscale/tailscale/pull/20378)). | 1.98.9 |
| TS-2026-016 | `serve --tcp` to a Unix socket skipped the tailscaled-socket guard, and backend paths were resolved once, not on every dial ([#21966](https://github.com/tailscale/tailscale/pull/21966), [#21999](https://github.com/tailscale/tailscale/pull/21999)). | 1.104.4 |
| TS-2026-017 | Over TLS with HTTP/2, one mount's `Tailscale-App-Capabilities` could be sent on a request to another mount ([#21931](https://github.com/tailscale/tailscale/pull/21931)). | 1.104.4 |

Not yet tied to a release: [#22117](https://github.com/tailscale/tailscale/pull/22117) (merged
2026-11-03) removes the sudo-operator allowance, so only root can configure a Unix-socket or
path target.

So the **minimum is 1.104.4**, and before any implementation the owner or implementer must
confirm these rows against the official bulletin pages (this spike could only read them through
secondary reports) and record the vetted version range in the implementation. Rules for the
implementation:

- The daemon and setup read the host's Tailscale version (`tailscale version --json`) and leave
  the ingress listener **disabled** unless it is inside the vetted range. An unknown,
  unparseable or newer-than-vetted version counts as unverified, with a message naming the
  vetted range. Raising the range is a reviewed change, not a setting.
- The app-capability gate must not be offered on a version below the TS-2026-017 fix, and the
  generated serve command uses a single mount (`/`) so no cross-mount capability can apply.
- A future bulletin touching Serve, Unix-socket backends or app capabilities lowers the range's
  upper bound until it is re-vetted.

## Why the existing rules cannot simply list serve

`tailscale serve` runs on the daemon's own host, so its peer address is `127.0.0.1`. Listing it
in `trustedProxies` would make every local process "the proxy": the direct-backend-bypass guard
would refuse every ordinary local client that does not claim `X-Forwarded-Proto: https`, and
any local process could claim it. A separate listener avoids both problems.

## Recommended design

1. **Separate listener.** `orca serve --tailnet-ingress <socket>` (Linux only) opens a second
   HTTP server on a Unix socket in a private directory, socket mode `0600`, alongside the
   unchanged loopback listener. Same handlers, its own `TransportGate` profile. The path is
   checked against the `sun_path` limit.
   - **Directory check, fail closed.** The directory must already be a real directory (not a
     symlink, checked with `lstat`), owned by the daemon's user and not group- or
     world-accessible (`0700`); every parent up to the daemon's root must be owned by that user
     or root and not group- or world-writable. Anything else refuses to start the ingress.
   - **Stale socket, fail closed.** An existing entry at the socket path is removed only if
     `lstat` shows a socket (not a symlink, file or directory) owned by the daemon's user,
     and a connect attempt is refused (no live listener). Any other entry, or a socket that
     still answers, refuses to start the ingress with a message naming the path. Never an
     unconditional unlink.
2. **Token mode only.** Refused at startup with `--unauthenticated-loopback`. Every request still
   needs a bearer credential and passes operation and resource authorization unchanged.
3. **Ingress gate rules**, on that listener only:
   - `X-Forwarded-Proto` must be `https` (plain `serve --http` is refused, which also keeps
     iOS App Transport Security happy).
   - `Tailscale-Funnel-Request` present: refused. The daemon is never reachable from the
     public internet through this path.
   - The loopback `Host` rule does not apply (serve sends `localhost` to a Unix backend);
     the `Origin` rule and the no-credential-in-URL rule still apply.
   - `X-Forwarded-For` becomes the audit record's client address, as with a trusted proxy.
   - Optional extra gate: when an app capability name is configured, the request must carry
     it in `Tailscale-App-Capabilities` (serve started with `--accept-app-caps <name>`).
     This lets the tailnet policy say which devices may even try. It never replaces the
     credential, and the daemon never treats Tailscale identity as an ORCA principal.
4. **Setup.** One root step on the host, which ORCA's setup can run when it already has root
   (for example over Tailscale SSH as root) and otherwise shows as a single command:
   `sudo tailscale serve --bg --https=443 [--accept-app-caps <name>] unix:<socket>`.
   ORCA still never edits tailnet policy or holds Tailscale keys.
5. **Clients.** A connection profile of kind `https` with the `*.ts.net` URL and a credential
   issued with `orca auth issue <principal> --preset client`. Pairing a phone is separate work.

### What the socket boundary does and does not prove

Only root and the daemon's own user can connect to a `0600` socket. tailscaled is root, so it
can. Any process running as the daemon's user can too, and could forge every header on that
listener. That is no new exposure: such a process can already read `local-client.token` and
call the loopback API as the owner (see "Agents and the auth directory"). So the forwarded
headers, the app-capability gate and the audit address are assurances about **tailnet peers**,
not about local processes. The credential remains the only identity.

Node has no portable `SO_PEERCRED`, so the daemon cannot check that the connecting process is
root without a native addon. Not worth it for this boundary.

## Options considered and not recommended

| Option | Why not |
| --- | --- |
| `trustedProxies: ["127.0.0.1"]` on the main listener | Breaks every local client and lets any local process claim to be the proxy. |
| Second listener on a loopback TCP port | Works on Windows, but any local user (not only the daemon's user) can reach it and forge headers. Acceptable only if the credential is the sole gate; revisit if Windows hosts need this. |
| Daemon binds its 100.x address and asks tailscaled `WhoIs` | Needs LocalAPI access, has no TLS (iOS ATS refuses plain HTTP to 100.x), and makes Tailscale identity part of ORCA auth. |
| Embedding `tsnet` / libtailscale | A Go runtime in the daemon, its own node identity and auth key: against bring-your-own-tailnet. |
| Funnel | Public internet exposure. Refused outright. |

## Open decisions for the owner

Nothing in this note is approved. Each item needs the owner's explicit decision.

1. Approve the contract change: a second, Linux-only, token-only ingress listener with the
   rules above.
2. App capability name. It must sit under a domain the project controls (Tailscale's
   convention is `<domain>/cap/<name>`). After the rename this should be the Orrery domain.
3. Whether the capability gate is required whenever ingress is on, or optional (recommended:
   optional, on by default in generated setup commands).
4. Scheduling. Nothing in 0.9.0 consumes this listener (no non-SSH client ships yet), so the
   recommendation is to file the implementation issues on the backlog.

5. The vetted Tailscale version range (minimum 1.104.4, upper bound the newest release checked
   against the bulletins).

## Proposed implementation issues (if approved)

1. Daemon: Unix-socket tailnet ingress listener and its gate profile, with the fail-closed
   directory and stale-socket checks, tests for every refusal above, and a
   `docs/daemon-security.md` section.
2. CLI and setup: `--tailnet-ingress`, the vetted-version check (ingress stays disabled
   outside it), the optional capability name, the `tailscale serve` command (run when root,
   shown otherwise), and a check that tailnet HTTPS is enabled.
3. Clients: `https` connection profiles for a tailnet daemon in the desktop app (and later
   the companion), including the Certificate Transparency note in the docs.
