# Docker security

This page is for anyone who runs the Orrery daemon in Docker as a sandbox for coding agents
(#1857). It says what the container protects, what it does not, and why each setting in
`docker/server/compose.yaml` is there (#1862). It builds on
[daemon security](daemon-security.md). The connection routes are in
[daemon security](daemon-security.md#proxy-socket-behind-a-tls-sidecar-containers-linux) and
`docker/server/compose.*.yaml` (#1863).

## What is protected

| Asset | Where it lives in the container |
| --- | --- |
| The daemon's credentials: the owner and local-client tokens, issued client credentials, the audit trail | `auth/` in the `orrery-state` volume (`/var/lib/orrery/auth`, mode 0700) |
| Agent sign-ins: Claude Code, Codex and Copilot CLI logins and their caches | the `orrery-home` volume (`/home/orrery`) |
| Repository contents and the work agents do on them | the `orrery-workspaces` volume (`/workspaces`) |
| Secret values that runs are granted | Docker secrets at `/run/secrets/<name>`, read by the `file` secret provider |
| The Docker host and its other workloads | outside the container |

## Adversaries

- **A prompt-injected agent.** An agent session runs commands chosen by text it read: a
  README, an issue, a web page or a dependency. Treat every agent as able to run any program
  the daemon's account can run.
- **Other workloads on the Docker host.** Other containers and local users who are not root.
  Root on the host, and anyone in the `docker` group, control every container and are trusted.
- **The network.** Anything that can reach the daemon's route: the tailnet, the LAN or the
  internet in front of the TLS sidecar, and anything an agent connects out to.

## Boundaries

There are two boundaries, one inside the other.

1. **The container is the outer boundary.** It stands between agents and the host: its own
   file system, process table and network namespace, no capabilities, `no-new-privileges`, a
   seccomp filter, a read-only root and resource limits. Anything that escapes the container
   escapes Orrery's control too.
2. **Orrery's permission policy is the inner boundary.** Every agent session refuses `auth/`
   outright, treats the config and the store as read-only, and asks before the actions its
   policy reserves ([daemon security](daemon-security.md#agents-and-the-auth-directory)). That
   covers what an agent asks Orrery for. An agent's own tools are held by its own sandbox
   (bubblewrap for Codex's closed executor and the Claude route's sandbox), where the container
   allows one: see [Nested agent sandboxes](#nested-agent-sandboxes).

The credential is the only identity at the daemon's transport. A Tailscale identity or a TLS
client is never an Orrery principal.

## Hardened defaults

`docker/server/compose.yaml` ships these settings. `tools/test/docker-compose-hardening.test.js`
fails if one is removed, and `tools/docker/hardening-check.mjs` checks them in a running container
in CI ([what CI verifies](#what-ci-verifies-and-what-it-does-not)).

| Setting | What it does |
| --- | --- |
| `user: "10001:10001"` | The image's own `orrery` account. The entrypoint refuses root and a uid with no account. |
| `read_only: true`, `tmpfs: /tmp` | Nothing in the image can be changed at run time. State is in the three volumes and scratch is in a size-limited `/tmp`. |
| `cap_drop: [ALL]` | The daemon has an empty effective, permitted and bounding capability set (`CapEff` 0). |
| `security_opt: no-new-privileges:true` | No set-user-ID program or file capability can raise privileges (`NoNewPrivs` 1). |
| `security_opt: seccomp=./seccomp/orrery.json` | Docker's default system call filter, plus user namespaces for agents' sandboxes. |
| `security_opt: systempaths=unconfined` | Lets bubblewrap mount a new `/proc`, by unmasking `/proc` paths for the whole container: a relaxation of Docker's outer boundary, not only of bubblewrap's inner one (see below). |
| `compose.apparmor.yaml` (AppArmor hosts) | `apparmor=orrery-server`: Docker's AppArmor profile, with the mounts agents' sandboxes need. |
| `init: true` | Docker's init reaps orphaned agent processes, in addition to the image's `tini -s`. |
| `pids_limit`, `mem_limit`, `cpus` | A runaway agent cannot take the host's processes, memory or CPU. Adjust them to your host. |
| No `ports` | The daemon listens on `127.0.0.1` inside the container. Only a sidecar reaches it, through the proxy socket. |

Never run the container with `--privileged` or with `CAP_SYS_ADMIN`. Nothing in Orrery needs
them, and either one makes the container a weak boundary.

## Nested agent sandboxes

Agents' own sandboxes use Linux user namespaces. Codex's closed executor runs in bubblewrap
with its own user, pid and mount namespaces (`packages/agents/src/codex-exec-isolation.ts`). The
Claude route's sandbox uses bubblewrap on Linux and refuses a session when it cannot start
(`failIfUnavailable`). Docker's defaults stop an unprivileged process from making a user
namespace, so inside a default container those sandboxes are unavailable.

- **The hardened compose file enables them.** `docker/server/seccomp/orrery.json` is Docker's
  default profile (`docker-default.json`, byte for byte, from `moby/profiles` at the version
  Docker Engine 29.9 uses) with one rule added. That rule allows `clone`, `unshare`, `mount`,
  `umount2`, `pivot_root` and the new mount API calls to a container without `CAP_SYS_ADMIN`.
  Without that capability, the kernel still refuses every new namespace except a user
  namespace. It also refuses a mount, an unmount or a root change in any mount namespace that
  is not owned by a user namespace of the calling process. So the rule adds user-namespace
  creation and what a process may do inside its own namespaces. It adds nothing over the
  container's own mounts, other namespaces or the host. `tools/docker/seccomp-profile.mjs`
  writes the file, and a test fails if it differs from the default plus that rule.
- **`systempaths=unconfined` is the price of a new `/proc`, and it weakens the outer boundary.**
  bubblewrap mounts a fresh `/proc` for its pid namespace. The kernel allows that only where the
  existing `/proc` is not partly hidden, and Docker hides `/proc/kcore`, `/proc/keys`,
  `/proc/timer_list` and others by default, and mounts `/proc/sys`, `/proc/sysrq-trigger` and
  others read-only. This setting turns off that masking and those read-only mounts for the whole
  container, not just inside bubblewrap: it relaxes Docker's outer boundary, which every process
  in the container sees, including the daemon and any agent tool running outside a sandbox.
  The container can then read kernel information such as key names, timer lists and scheduler
  statistics, which helps an attacker aim a kernel exploit. What still holds is the container's
  other settings: without capabilities a process cannot write `/proc/sys` or
  `/proc/sysrq-trigger`, or read `/proc/kcore`. If you choose the container as the only boundary
  (below), drop this setting too.
- **The daemon runs an advisory namespace preflight.** At start, `orrery serve` logs
  `agent namespace preflight: passed via bubblewrap (advisory: …)` or, as a warning,
  `agent namespace preflight: failed (<reason>) (advisory: …)`. A pass shows only that a user,
  pid and mount namespace can be made in the container, not that either agent's complete sandbox
  works. The reason names a namespace refusal (the seccomp profile, a host setting or AppArmor's
  userns restriction), a refused `/proc` mount, an AppArmor profile that denies the mounts, or a
  missing bubblewrap. Each route still checks its own sandbox when a session starts and refuses
  without it, so no route runs unsandboxed while claiming a sandbox.
- **Choosing the container as the only boundary.** Remove the `seccomp=` and
  `systempaths=unconfined` lines to keep Docker's default profile and `/proc` masking. The
  preflight then fails, and routes that need a sandbox refuse.
- **AppArmor hosts.** On hosts with AppArmor (Ubuntu, and Debian with AppArmor enabled), Docker
  confines containers with its `docker-default` AppArmor profile, which denies `mount`. bubblewrap
  then fails ("Failed to make / slave: Permission denied"), and the preflight says AppArmor is
  the reason. `docker/server/apparmor/orrery-server` is `docker-default` with that one denial
  replaced by `mount` and `pivot_root` rules. The kernel limits those to the mount namespace of
  the process's own user namespace, as above, and every other rule is kept. Load it once, as root,
  on the host (`sudo apparmor_parser -r -W apparmor/orrery-server`), and add
  `compose.apparmor.yaml`. That is the one host step this route needs. Never use
  `apparmor=unconfined` instead: it drops every rule, not only the mount denial. Ubuntu 24.04's
  `kernel.apparmor_restrict_unprivileged_userns=1` does not stop the probe under either profile,
  because both are written for AppArmor ABI 3.0, which does not mediate user namespaces. Do not
  turn the restriction off host-wide for Orrery. `.github/workflows/docker-hardening.yml` checks
  all of this on GitHub-hosted Ubuntu 24.04 amd64 and arm64: refused under Docker's default
  profiles, and made under `orrery.json` with `apparmor/orrery-server`.

## Network egress

The image enforces no egress policy: agents can reach whatever the container's network can.
`docker/server/compose.egress.yaml` is an example of one. It moves the daemon to an internal
network with no route out and adds a Squid proxy. The proxy allows only HTTPS to the hosts in
`docker/server/egress/allowed-domains.txt`: the agent providers, the npm registry and GitHub.
The proxy sees only the host name a client connects to, never the traffic. Programs that ignore
`HTTPS_PROXY` get no network at all. Edit the list for your agents and repositories.

## Workspaces

- **The default is to clone into the `orrery-workspaces` volume.** Agents work on copies that
  live in Docker. Give Git credentials as a Docker secret file
  (`/run/secrets/<name>`), never as an environment value, which `docker inspect` shows.
- **Bind-mounting a host repository is supported, with risks.** Agents can then write host
  files, including the repository's hooks and configuration, which run the next time you use
  Git on the host. The directory must be owned by uid 10001 or writable by it, so the host's uid
  usually differs from yours. On Docker Desktop (macOS and Windows), bind mounts are much slower
  than volumes. Mount only the repository the work needs, never a home directory, and never a
  directory that holds credentials (`~/.ssh`, `~/.config`, cloud credentials).

## Residual risks

These remain with every setting above:

- **Everything uid 10001 can read, an agent's own tools can read.** That includes other agents'
  sign-ins and profiles in `/home/orrery`, every workspace in `/workspaces`, and `auth/` itself
  for a tool running outside Orrery's permission checks and outside a sandbox. Orrery's
  permission policy refuses `auth/` to what an agent asks Orrery for. Only a sandbox that hides
  `auth/`, or agents running as their own OS user (#1773, out of scope here), keep an agent's
  own tools out.
- **Agents' sandboxes depend on the host kernel.** User namespaces enlarge the kernel's attack
  surface. A kernel bug reachable from a user namespace is a container escape. Keep the host
  kernel patched, or choose the container as the only boundary.
- **Secrets granted to a run are visible to that run's agent.** That is the purpose of a grant.
  Grant per run, and prefer short-lived tokens.
- **The network.** Without an egress policy an agent can send what it reads anywhere. With the
  example policy it can still send it to an allowed host, such as a GitHub repository it can
  push to.
- **Docker and the host.** Root on the host and members of the `docker` group can read every
  volume and run commands in the container. The Docker daemon and the host kernel are trusted.
- **The TLS sidecar.** It holds the TLS key (Caddy) or the tailnet node key (Tailscale), and it
  sees the daemon's traffic in the clear on the shared socket. It runs as the daemon's account
  with no capabilities, so a compromised sidecar can connect to the socket. It still needs a
  credential for anything but a refusal.
- **Who can reach the sidecar.** The daemon cannot tell a private route from a public one: the
  sidecar's private ingress, its forwarded scheme and the forwarded client address are its
  [deployment requirements](daemon-security.md#what-the-socket-cannot-prove-the-sidecars-deployment-requirements).
  `compose.caddy.yaml` publishes 443 on every interface of the Docker host, so the Caddy route
  is internet-facing wherever the host is: bind it to a private address or firewall it. A
  credential is still required for every request.

## What CI verifies, and what it does not

`.github/workflows/docker-hardening.yml`:

- **Every compose combination parses** (`docker compose config`), including the Tailscale
  overlay. Parsing is all it does for that overlay.
- **The user-namespace probe** is refused under Docker's default profiles and made under
  `orrery.json` (with `apparmor/orrery-server` where AppArmor is on), on Ubuntu 24.04 amd64 and
  arm64.
- **End-to-end, on the combined tree** (pushes to `feature/docker-images`, pull requests into it
  or `main`): an image built from the commit runs hardened (`hardening-check.mjs`), and the Caddy
  route with a test CA answers 401 without a credential, `hello` and `runs.list` with one, and 403
  to a Funnel-marked request, with no daemon port published. An image without
  `--proxy-socket` fails it.
- **Pre-integration smoke, on a stacked pull request** whose tree may not have the proxy socket
  yet: the hardened container only. It does not exercise the Caddy route and is not evidence for
  the sidecar contract.
- **The Tailscale overlay is unverified at run time.** No job starts it, so its startup, the
  auth key's secret mount, and Funnel refusal through Tailscale itself have no runtime receipt
  yet. Treat `compose.tailscale.yaml` as an unverified example until one exists.

## Rootless Docker and Podman

CI runs rootful Docker on GitHub-hosted Ubuntu 24.04 runners (amd64 and arm64). Rootless
Docker and Podman are not tested yet. In rootless mode uid 10001 maps to a subordinate uid on
the host, and the host user's own limits on user namespaces apply to agents' sandboxes in
addition to the settings above.
