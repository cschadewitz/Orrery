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

## Reproducibility

The base images are pinned by digest. Debian packages come from `snapshot.debian.org` at the
snapshot the base image names in its own `/etc/apt/sources.list.d/debian.sources` (the build
reads it there and stops if there is no single one), so they always match the base. The install
must add exactly the packages and source versions in `debian-packages.lock`: apt checks the
snapshot's signatures, and the lock stops an older, validly signed index (replayed over plain
HTTP) from installing older packages. When Dependabot moves the Debian digest, the build stops
and prints the new lines; check them and commit them to `debian-packages.lock`. The bundle's
files carry its commit time, and `build-image.sh` exports with `rewrite-timestamp=true` at
`SOURCE_DATE_EPOCH`. Two builds from the same inputs give the same image id (the configuration
digest the CI compares; a pushed manifest's digest also depends on layer compression, and is
compared once images are pushed, #1864/#1865).

## Run

```sh
docker run -d --name orrery orrery-server:0.9.0
docker exec orrery orrery runs
docker stop -t 30 orrery
```

The image runs as `orrery` (uid and gid 10001), with tini as PID 1, and the daemon on
`127.0.0.1:6722` inside the container. Set another port with `-e ORRERY_DOCKER_PORT=…`, not
`serve --port`: the healthcheck asks the port `ORRERY_DOCKER_PORT` names. Run Orrery commands as
`orrery …` (`docker exec orrery orrery runs`, `docker run --rm IMAGE orrery --version`): a bare
word runs a program of that name on `PATH` first. It stops on `SIGTERM`; give it a 30-second grace period
(`docker stop -t 30`, `stop_grace_period: 30s`).
