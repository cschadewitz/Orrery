# The Orrery server image

The headless Orrery daemon as a container image (#1857), built from the signed server bundle
(#876). User documentation lives in Orrery-Docs (#1868); this page is for contributors.

| File | What it is |
| --- | --- |
| `Dockerfile` | Two stages: `verify` checks the bundle offline and lays it out; `server` is the image. |
| `Dockerfile.dockerignore` | The build context is the repository root; the build reads only this directory and `tools/deploy/orrery-release.py`. |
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

The base images are pinned by digest, Debian packages come from `snapshot.debian.org` at
`DEBIAN_SNAPSHOT` (the snapshot the base digest was built from), the bundle's files carry its
commit time, and `build-image.sh` exports with `rewrite-timestamp=true` at `SOURCE_DATE_EPOCH`.
Two builds from the same inputs give the same image digest. When Dependabot moves the Debian
digest, move `DEBIAN_SNAPSHOT` to the snapshot named in the new base image's
`/etc/apt/sources.list.d/debian.sources`.

## Run

```sh
docker run -d --name orrery orrery-server:0.9.0
docker exec orrery orrery runs
docker stop -t 30 orrery
```

The image runs as `orrery` (uid and gid 10001), with tini as PID 1, and the daemon on
`127.0.0.1:6722` inside the container. It stops on `SIGTERM`; give it a 30-second grace period
(`docker stop -t 30`, `stop_grace_period: 30s`).
