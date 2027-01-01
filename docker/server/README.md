# The Orrery server image

The headless Orrery daemon as a container image (#1857), built from the signed server bundle
(#876). User documentation lives in Orrery-Docs (#1868); this page is for contributors.

| File | What it is |
| --- | --- |
| `Dockerfile` | Two stages: `verify` checks the bundle offline and lays it out; `server` is the image. |
| `Dockerfile.dockerignore` | The build context is the repository root; the build reads only this directory and `tools/deploy/orrery-release.py`. |
| `debian-packages.lock` | The Debian packages (and source versions) the image's apt layer must install; the build stops on any other set. |
| `verify-bundle.py` | The `verify` stage: `orrery-release.py`'s own offline verification, then the unpacked tree checked file for file. |
| `orrery` | `/usr/local/bin/orrery`: the bundle's CLI under the bundle's own Node. |
| `entrypoint` | `/usr/local/bin/orrery-entrypoint`, under tini: `serve` by default, `orrery …` for flags and commands, or any program on `PATH`. |
| `healthcheck.mjs` | The `HEALTHCHECK`: `GET /health` with the bundled Node. |
| `orrery-agents` | `/usr/local/bin/orrery-agents`: install, status and sign-in of the pinned agents (#1861), through the managed host's own `tools/deploy/orrery-host-agents.py` and its lock, both copied into `/usr/local/lib/orrery-image/`. |

## Build

```sh
tools/docker/build-image.sh --release 0.9.0              # a published release's signed bundle
tools/docker/build-image.sh --signed DIR                 # signed bundle files already in DIR
tools/docker/build-image.sh --unsigned-dev DIR           # a bundle server-bundle.py assembled
tools/docker/build-image.sh --unsigned-dev --from-checkout   # assemble from this checkout first
node tools/docker/smoke.mjs --image orrery-server:0.9.0
```

Building needs a Linux host (x64 or arm64) with Docker and buildx: `--release` and `--signed`
run the adapter's pinned Linux cosign on the build machine, so they do not work on macOS.

`build-image.sh` owns what is built: the Dockerfile, the `bundle` build context, every build
argument (so the verification mode and the labels), the platforms and the target. After `--` it
passes only `--builder`, `--no-cache`, `--pull`, `--progress`, more `--tag`s, `--push`,
`--load`, `--output type=docker|image|registry` (no annotations), `--provenance`, `--sbom` and
`--metadata-file`; anything else is refused before Docker runs. After the build it reads the
image back (a loaded image by its id, a pushed one by its pushed digest), and reports it only
when its labels and `/usr/local/share/orrery-image/bundle.json` say the staged trust, version,
commit and platform. `--from-checkout` refuses a working tree with uncommitted changes, because
the labels name HEAD.

`tools/docker/stage-bundle.py` stages the `bundle` build context: the bundle files, plus, for a
signed bundle, the pinned cosign and Sigstore's trusted root. The `verify` stage runs with no
network and checks cosign and the trusted root against the digests `orrery-release.py` pins, the
signature against `BUNDLE_SIGNER`, then the manifest and the archive digest. A tampered file, a
signature from anyone else, or a build argument (`ORRERY_VERSION`, `ORRERY_REVISION`,
`SOURCE_DATE_EPOCH`, `ORRERY_CREATED`) that is not what the bundle says stops the build.
`--unsigned-dev` checks only the manifest's archive digest and labels the image
`io.github.cschadewitz.orrery.bundle-trust=unsigned-dev`.

`TARGETARCH` picks the bundle (`amd64` → `linux-x64`, `arm64` → `linux-arm64`); nothing in the
Dockerfile is architecture-specific.

## CI and the vulnerability gate (#1864)

`.github/workflows/docker-image.yml` builds the image natively, `linux/amd64` on `ubuntu-24.04`,
whenever a pull request or a push to `main` changes `docker/`, `tools/docker/`, the bundle
tooling or the packages the daemon is built from. A `linux/arm64` job on `ubuntu-24.04-arm` is
planned only when the commit's `tools/deploy/server-bundle.py` can assemble `linux-arm64`
(#1858); otherwise the run builds amd64 alone and says so, and arm64 is not tested by that run.
Each job assembles an unsigned bundle from the commit, builds with `--unsigned-dev`, runs
`tools/docker/smoke.mjs` and `tools/docker/hardening-check.mjs`, writes an SPDX SBOM with Syft,
scans with Grype, and rebuilds with `--no-cache`: the job fails unless the two builds have the
same image id. Container logs, the SBOM and the scan report are kept as run artifacts. Another
job runs hadolint (`docker/server/hadolint.yaml`) and `docker compose config` on every compose
file.

The gate (`tools/docker/scan-gate.mjs`) fails on a Critical or High finding in an OS package
that has a fix. Other findings are reported in the job summary. A finding can be allowed only by
an entry in `docker/server/vulnerability-exceptions.json` that gives a reason and expires within
90 days. An entry names either one id in one package, or a pending package update:

```json
{ "id": "CVE-2026-12345", "package": "libexample1", "reason": "not reachable: …", "expires": "2027-02-28" }
{ "package": "openssl", "version": "3.5.9-1~deb13u1", "fixedIn": "3.5.10-1~deb13u1", "upTo": "high", "reason": "…", "expires": "2027-01-10" }
```

The second form covers only findings in exactly that installed version whose fix is exactly
`fixedIn`, up to High. A Critical, or a finding that needs a later version, still fails. It is for
the weeks between Debian's fix and the next base-digest bump, when new advisories against the same
version keep arriving. After an entry expires, its findings fail again until someone reviews them.
Usually the fix is the next base-digest bump (Dependabot) with its `debian-packages.lock`. Every
Monday the same workflow scans the newest published image for both architectures, both pinned to
the index digest it resolved, and fails on a new fixable Critical. It skips the scan only when
`tools/docker/published-image.mjs` verifies that nothing is published (each release tag answers
404, or there is no public repository and no published release records an image). It reads every
page of the release list until it finds an image, so an image on an older release is never missed;
when the registry or any page of the release list cannot be read, the run fails instead of passing
unscanned.

## Reproducibility

The base images are pinned by digest. Debian packages come from `snapshot.debian.org` at the
snapshot the base image names in its own `/etc/apt/sources.list.d/debian.sources` (the build
reads it there and stops if there is no single one), so they always match the base. The install
must add exactly the packages and source versions in `debian-packages.lock`: apt checks the
snapshot's signatures, and the lock stops an older, validly signed index (replayed over plain
HTTP) from installing older packages. When Dependabot moves the Debian digest, the build stops
and prints the new lines; check them and commit them to `debian-packages.lock`. When Debian has fixed a gating
finding but no base digest carries the fix yet, the Dockerfile may install exactly the fixed
versions from one pinned debian-security snapshot (a security overlay, as shadow had for
CVE-2026-150246 until the 20261218 base, #2270); those versions are in the lock too, and the step
stops the build once the base itself has them, so the overlay is removed with that digest bump. The bundle's
files carry its commit time, and `build-image.sh` exports with `rewrite-timestamp=true` at
`SOURCE_DATE_EPOCH`. Two builds from the same inputs give the same image id (the configuration
digest). CI enforces this: it rebuilds with `--no-cache` and fails when the id differs. A pushed
manifest's digest also depends on layer compression, and is compared once images are pushed
(#1864/#1865).

## Run

```sh
docker run -d --name orrery \
  -v orrery-state:/var/lib/orrery -v orrery-workspaces:/workspaces -v orrery-home:/home/orrery \
  orrery-server:0.9.0
docker exec orrery orrery runs
docker stop -t 30 orrery
```

The image runs as `orrery` (uid and gid 10001), with tini as PID 1, and the daemon on
`127.0.0.1:6722` inside the container. Set another port with `-e ORRERY_DOCKER_PORT=…`, not
`serve --port`: the healthcheck asks the port `ORRERY_DOCKER_PORT` names. Run Orrery commands as
`orrery …` (`docker exec orrery orrery runs`, `docker run --rm IMAGE orrery --version`): a bare
word runs a program of that name on `PATH` first. It stops on `SIGTERM`; give it a 30-second grace period
(`docker stop -t 30`, `stop_grace_period: 30s`).

### Volumes (#1860)

| Volume | Path | Holds |
| --- | --- | --- |
| `orrery-state` | `/var/lib/orrery` | The config directory: `orrery.config.yaml`, `auth/`, the store (`.orrery`), `format-backups/`. |
| `orrery-workspaces` | `/workspaces` | `workspace.root`. It never contains `/var/lib/orrery`, so agents' roots stay outside `auth/`. |
| `orrery-home` | `/home/orrery` | Agent profiles and caches, kept across image upgrades. |

A new named volume takes the image directory's owner (10001) and mode (0700).

### Start checks

`docker/server/entrypoint` checks everything below before it writes anything. Each refusal exits
78 and names the fix.

- **Account.** The process must run as a named, non-root account: Orrery identifies the OS
  user by uid and name. `--user` with a uid that has no account in the image is refused, and so
  is root. Leave `--user` out, or use `--user 10001:10001` (compose: `user: "10001:10001"`).
- **Ownership.** `/var/lib/orrery` must be owned by the running uid and not writable by group or
  others. `/workspaces` and `/home/orrery` must be writable by it. The entrypoint never chowns
  anything. A bind-mounted host directory needs `chown 10001:10001 DIR && chmod 0700 DIR`.
- **One writer.** The daemon holds an exclusive lock (`flock`) on the state directory
  `/var/lib/orrery` itself for as long as it runs, so a second container on the same state volume
  is refused. Never share `orrery-state` between containers, or with an Orrery on the host. The
  lock opens only that directory, and checks the open descriptor (a directory, owned by the
  running uid, the one the start checks passed) before locking it. No entry inside the volume is
  opened or created for the lock, so nothing a restored volume holds can redirect or block it.
- **First start.** With no `orrery.config.yaml`, one is written once: `workspace.root:
  /workspaces`, the shipped templates from `${ORRERY_RELEASE}`, and the workflows
  `ORRERY_DOCKER_WORKFLOWS` names: `none` (the default) or `release`. The shipped workflows need
  agents for their roles. A config that already exists is never rewritten, whether it was
  generated or mounted (`-v ./orrery.config.yaml:/var/lib/orrery/orrery.config.yaml:ro`). The
  new config is written to a temporary file of its own and published with a hard link, which
  never replaces anything: a config restored or created there meanwhile is kept as it is, and
  used if it is a regular file (anything else is refused). The state volume's filesystem must
  support hard links.
  `ORRERY_DOCKER_*` variables are read only when the config is created.

### Credentials and secrets

- The daemon's owner credential and its local token stay in `auth/` (mode 0700, files 0600). Run
  CLI commands in the container as the daemon's owner with `docker exec orrery orrery …`.
- Issue a client credential with
  `docker exec orrery orrery auth issue NAME --preset client --expires-at 2027-01-01T00:00:00Z`.
  The token is printed once. Give it to the client as a file
  (`ORRERY_DAEMON_TOKEN_FILE`, or **Import credential…** in the app). Never pass a token as a
  `docker run -e` value: it is visible in `docker inspect`.
- Secrets for agents: use a compose or Docker secret, which is mounted at `/run/secrets/NAME`, with
  the `file` provider:
  ```yaml
  secrets:
    github-token: { host: local, provider: file, path: /run/secrets/github-token }
  ```
  Grant it with `orrery auth issue … --secret github-token@local`. The `env` provider and env
  files also work, but they are weaker: their values are visible in `docker inspect`.

### Agents (#1861)

The image ships no agent. `orrery-agents` installs Codex, GitHub Copilot CLI and Claude Code on
demand, from the lock this image carries (`tools/deploy/host-agents.lock.json`), onto the
`orrery-home` volume. The layout is a managed host's: `~/.local/share/orrery-server/agents/
<agent>/<version>`, with the agent's own profile in `…/<agent>/home` (0700).

```sh
docker exec orrery orrery-agents install codex copilot   # or ORRERY_DOCKER_AGENTS=codex,copilot at first start
docker exec orrery orrery-agents status                  # the same report as a managed host
docker exec -it orrery orrery-agents login codex         # device code: open the link, enter the code
docker exec orrery orrery-agents config codex            # the `agents:` entry for orrery.config.yaml
```

- Install downloads each tarball the lock names from the npm registry. It checks each one
  against the lock's sha512 before anything is unpacked, then hands them to the managed host's
  installer, which checks them again and unpacks member by member. No install script runs, and
  npm never runs. A tampered tarball is refused and nothing is installed.
- Every request stays on `https://registry.npmjs.org`: a lock entry elsewhere is refused, and so
  is a redirect to any other origin (another host, port or scheme), before it is followed.
- The installer and its lock are the image's own, at `/usr/local/lib/orrery-image`. No
  environment variable selects another program or lock.
- Codex and Copilot sign in with their own device code (`docker exec -it`), with no browser in
  the container. Codex uses the file credential store (`cli_auth_credentials_store="file"`).
  Each credential is written in the agent's profile on `orrery-home`.
- Claude Code is never signed in by Orrery. Run its own sign-in yourself: `orrery-agents login
  claude` prints the command (`docker exec -it orrery env CLAUDE_CONFIG_DIR=… claude auth
  login`). Or give it an API key as a Docker secret file, with
  `ORRERY_DOCKER_CLAUDE_API_KEY_FILE=/run/secrets/anthropic-api-key` at first start. That
  configures the key through the `file` provider. Never pass the key with `-e`.
- Installs and sign-ins live on `orrery-home`, so they survive `docker compose down` and new
  images. Agent versions move only with the lock in a new image. Until `install` runs, `status`
  and `config` report the pinned version as not installed, and the configured older version keeps
  working until `orrery-agents remove AGENT VERSION`.
- The lock pins `linux-x64` packages only. On arm64, `install` and `status` report every agent as
  unavailable for the platform, and first start leaves them out of the config. arm64 pins are a
  follow-up (#1802).

### Backup and restore

Stop the container first, so the store is not being written, then copy the state volume:

```sh
docker stop -t 30 orrery
docker run --rm --entrypoint tar -v orrery-state:/var/lib/orrery -v "$PWD":/backup \
  orrery-server:0.9.0 -C /var/lib/orrery -cf /backup/orrery-state.tar .
docker start orrery
```

Restore into a new, empty volume (`… -v orrery-state-restored:/var/lib/orrery … -xpf
/backup/orrery-state.tar`), then start a container on it. Include `.workspace-identified` and
`workspace-identity/` (the tar above takes everything). A restored copy keeps the workspace
identity. Never serve it while the original is still running (`docs/daemon-connection.md`,
"Backup, independent clone and repair"). While the daemon runs,
`docker exec orrery orrery store sqlite backup FILE` takes a consistent copy of the SQLite
metadata alone. Carrying a store across image versions: [below](#updating-and-going-back-1866).

## Updating and going back (#1866)

**Tags** (ghcr.io/cschadewitz/orrery-server, #1865):

| Tag | Moves? | Points at |
| --- | --- | --- |
| `X.Y.Z`, `X.Y.Z-rc.N` | Never | That release's signed, recorded image index. |
| `X.Y` | Forward only | The newest final on that line that the server `stable` ring offers to everyone. |
| `latest` | Forward only | The same, across lines. |
| `preview` | Forward only | The newest version (final or rc) the server `preview` ring offers to everyone. |

The floating tags follow the update feed's server rings, the rollout managed servers get. When
Desktop feed (promote) (`feed-promote.yml`) takes the server channel's `stable` or `preview` ring
to 100%, it dispatches Release (image tags) (`release-image-tags.yml`), which moves the ring's
tags to the version's recorded index (`tools/docker/floating-tags.mjs`). At the write itself, after
the registry reads that prepare it and immediately before the registry request that moves the tag
(and before any retry of that request), it rechecks the feed's live ring state, so a tag moves
only while that ring still offers the version to everyone and servers are not stopped. That check
is just in time, not atomic: the feed and the registry share no transaction, so a ring change in
the moment between the last check and the registry applying the write is not seen. A rollout below 100%, a halt, or the
`internal` ring moves nothing; pin `X.Y.Z` to follow `internal`. A move to an older
version, or to other bytes for the same version, is refused and the run fails. Tooling that
follows a tag should follow `X.Y.Z` (exact) or `X.Y` (patches only).

**No self-update.** The container never updates itself; the managed-server updater (systemd timer,
SSH) does not apply. To update, pull and recreate:

```sh
docker compose pull && docker compose up -d
```

The labels `io.github.cschadewitz.orrery.protocol` (`major.minor`) and
`io.github.cschadewitz.orrery.store-epoch` come from the bundle's signed manifest
(`release-compatibility.json`), so tooling can read them from the registry before pulling. The same
store epoch opens the same state volume in place.

**Carryover.** On each start, before the daemon, the entrypoint runs `orrery store format`
(read-only). If the store was written in the previous format (`CARRYOVER_REQUIRED`), it runs
`orrery store carry-forward` once and logs where the backup went
(`/var/lib/orrery/.orrery/format-backups/<time>-from-<format>/`). The command refuses, changing
nothing, if anything else is using the store; the container is its only writer. With
`ORRERY_DOCKER_CARRY_FORWARD=0` the start is refused instead and prints the command to run.

**Going back.** An older image cannot open a store a newer one converted. It refuses before
writing anything, names the backup, and prints the restore commands:

```sh
docker compose stop orrery
docker compose run --rm --no-deps --entrypoint sh orrery -c \
  'mv /var/lib/orrery/.orrery /var/lib/orrery/.orrery.newer-TIME &&
   cp -a /var/lib/orrery/.orrery.newer-TIME/format-backups/BACKUP /var/lib/orrery/.orrery &&
   rm /var/lib/orrery/.orrery/format-backup.json'
docker compose up -d
```

Work done after the backup is not in it. The newer store stays beside it, so moving forward again
means putting that one back and running the newer image. The backup covers the store only;
`auth/`, the config and `orrery-home` stay as they are. Images from before #1866 print only the
daemon's own refusal, which names the backup.

CI (`docker-image.yml`) runs the previous minor's published image, then the new one, on the same
volumes (`smoke.mjs --upgrade-from`). It checks that the credential, runs and an agent sign-in are
kept, that the carryover runs once, and that the older image then refuses the store unchanged.
Until an earlier minor has a published image, the step says so and passes. The `storeFormat` smoke
check runs the carryover, the opt-out, the refusal and the printed restore inside one image.

**What the app shows.** The image sets `ORRERY_DEPLOYMENT_KIND=container`, and `compose.yaml`
passes `ORRERY_DEPLOYMENT_IMAGE: ${ORRERY_IMAGE}`. With the `docker-images` flag on, the daemon
reports `deployment: { kind: "container", image, digest }` in `hello` (protocol 2.183, to a
credential holding `config.read`; the digest only when `ORRERY_IMAGE` is pinned
`name@sha256:…`). The app's connection dialog shows the image and its short digest, says to pull
a newer image and recreate the container, and offers no SSH update. With `docker run`, pass
`-e ORRERY_DEPLOYMENT_IMAGE=<the image you ran>` for the same.

## Compose: hardened defaults and sidecars (#1862, #1863)

Run these from this directory, so that the relative paths resolve. Set `ORRERY_IMAGE` to the
image to run. [docs/docker-security.md](../../docs/docker-security.md) is the threat model and
explains each setting.

| File | What it adds |
| --- | --- |
| `compose.yaml` | The daemon, hardened: uid 10001, read-only root, `/tmp` on tmpfs, `cap_drop: [ALL]`, `no-new-privileges`, the seccomp profile below, `init`, process, memory and CPU limits, and no published port. |
| `compose.caddy.yaml` | Caddy in front of the daemon's proxy socket, with your own certificate in `caddy/certs/` (`cert.pem`, `key.pem`) and `ORRERY_HOSTNAME`. Caddy publishes 443; the daemon publishes nothing. |
| `compose.tailscale.yaml` | **Unverified at run time** (CI only parses it): Tailscale in front of the proxy socket: `https://<TS_HOSTNAME>.<tailnet>.ts.net`, with the auth key from the Docker secret file `tailscale/authkey` and `tailscale/serve.json`. |
| `compose.egress.yaml` | An example egress policy: the daemon on an internal network, and a Squid proxy (`egress/`) that allows only HTTPS to `egress/allowed-domains.txt`. |
| `compose.host-ssh.yaml` | Linux only: host networking, for an SSH profile to the Docker host instead of a sidecar. |
| `compose.apparmor.yaml`, `apparmor/orrery-server` | On a host with AppArmor: Docker's `docker-default` AppArmor profile with the mount rules agents' sandboxes need. Load it once as root (`sudo apparmor_parser -r -W apparmor/orrery-server`). |
| `seccomp/orrery.json` | Docker's default profile (`seccomp/docker-default.json`) plus user namespaces for agents' own sandboxes; written by `tools/docker/seccomp-profile.mjs`. |

```sh
ORRERY_IMAGE=orrery-server:0.9.0 ORRERY_HOSTNAME=orrery.example.com \
  docker compose -f compose.yaml -f compose.caddy.yaml up -d
docker exec orrery orrery auth issue laptop --preset client --expires-at 2027-06-01T00:00:00Z
```

Both sidecars share the proxy socket's directory, a tmpfs volume owned by uid 10001 with mode
0700, and run as uid 10001 with no capabilities. The daemon listens there with
`orrery serve --proxy-socket` (incubating flag `docker-images`, set in `compose.yaml`). Pair a
client by saving the issued credential to a file: use it as `ORRERY_DAEMON_TOKEN_FILE` with
`ORRERY_DAEMON_URL=https://…`, or with **Import credential…** on a saved HTTPS connection in the
app.

`tools/test/docker-compose-hardening.test.js` fails if a hardening setting is removed.
`tools/docker/hardening-check.mjs --image IMAGE` checks a running container: settings, the daemon
process's capabilities, the read-only root, the user-namespace probe under both profiles, and the
Caddy route with a test CA (`--caddy required`, the default, fails an image without
`--proxy-socket`; `--caddy skip` is a pre-integration smoke that does not exercise the route).
`.github/workflows/docker-hardening.yml` runs the end-to-end check on the combined tree and the
smoke on stacked pull requests, and runs the probe on amd64 and arm64. Nothing starts the
Tailscale overlay ([what CI verifies](../../docs/docker-security.md#what-ci-verifies-and-what-it-does-not)).
