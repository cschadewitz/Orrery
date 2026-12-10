# The Orrery server image (#1859): the headless daemon from the signed server bundle (#876),
# non-root, under tini, on debian:trixie-slim.
#
# Build it with tools/docker/build-image.sh, which stages the bundle and passes everything below.
# By hand, from the repository root:
#
#   docker buildx build -f docker/server/Dockerfile --build-context bundle=STAGED_DIR \
#     --build-arg ORRERY_VERSION=X.Y.Z --build-arg ORRERY_REVISION=SHA \
#     --build-arg SOURCE_DATE_EPOCH=COMMIT_TIME --build-arg ORRERY_CREATED=ISO_TIME .
#
# The `bundle` build context holds the release's signed files for each target platform
# (orrery-server-X.Y.Z-linux-x64.tar.xz, its manifest and .manifest.json.sigstore.json), the
# pinned cosign for the build machine and Sigstore's trusted_root.json. The verify stage checks
# them offline with tools/deploy/orrery-release.py's own verification (pinned cosign, pinned
# trusted root, BUNDLE_SIGNER, manifest, archive digest) before anything reaches the image, so
# /opt/orrery holds exactly the released bytes. ORRERY_BUNDLE_TRUST=unsigned-dev takes a locally
# assembled bundle instead and labels the image a development build.
#
# Nothing here is architecture-specific: TARGETARCH picks the bundle (amd64 -> linux-x64,
# arm64 -> linux-arm64), and the verify stage runs on the build machine.

# A stage of its own so that `--build-context bundle=DIR` replaces it; empty when none is given.
FROM scratch AS bundle

FROM --platform=$BUILDPLATFORM python:3.13-slim-trixie@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7 AS verify
ARG TARGETARCH
ARG ORRERY_VERSION=""
ARG ORRERY_REVISION=""
ARG ORRERY_CREATED=""
ARG SOURCE_DATE_EPOCH=""
ARG ORRERY_BUNDLE_TRUST=signed
COPY tools/deploy/orrery-release.py docker/server/verify-bundle.py /verify/
RUN --network=none --mount=type=bind,from=bundle,target=/bundle \
    python3 -I /verify/verify-bundle.py --bundle /bundle --adapter /verify/orrery-release.py \
      --arch "$TARGETARCH" --version "$ORRERY_VERSION" --revision "$ORRERY_REVISION" \
      --source-date-epoch "$SOURCE_DATE_EPOCH" --created "$ORRERY_CREATED" \
      --trust "$ORRERY_BUNDLE_TRUST" --out /out

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS server
ARG SOURCE_DATE_EPOCH=""
# Debian packages come from snapshot.debian.org at this time, so a rebuild installs the same
# versions. It is the snapshot the base image digest above was built from, or a later one when
# the vulnerability gate (#1864, tools/docker/scan-gate.mjs) needs a security fix before the next
# base digest: 20261210 carries openssl 3.5.10-1~deb13u1. Empty: the base image's own mirrors
# (not reproducible; only for when the snapshot service is down).
ARG DEBIAN_SNAPSHOT=20261210T000000Z
# git and openssh-client for agents' repositories; tini as PID 1; root-owned, non-set-user-ID
# bwrap (bubblewrap) and unshare (util-linux) in /usr/bin for agents' own sandboxes (#1862);
# python3 for orrery-agents, which installs agents with the managed host's own program (#1861).
RUN set -eu; \
    cp /etc/apt/sources.list.d/debian.sources /tmp/debian.sources; \
    if [ -n "$DEBIAN_SNAPSHOT" ]; then \
      sed -E "s#^URIs: http://deb\.debian\.org/(debian|debian-security)\$#URIs: http://snapshot.debian.org/archive/\1/$DEBIAN_SNAPSHOT#" \
        /tmp/debian.sources > /etc/apt/sources.list.d/debian.sources; \
    fi; \
    apt-get -o Acquire::Check-Valid-Until=false -o Acquire::Retries=5 update; \
    DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=5 install -y --no-install-recommends \
      bubblewrap ca-certificates git openssh-client python3 tini util-linux; \
    mv /tmp/debian.sources /etc/apt/sources.list.d/debian.sources; \
    apt-get clean; \
    rm -rf /var/lib/apt/lists/* /var/cache/apt/*.bin /var/cache/debconf/*-old /var/lib/dpkg/*-old \
      /var/cache/ldconfig/aux-cache /var/log/apt /var/log/dpkg.log /var/log/alternatives.log; \
    for tool in /usr/bin/bwrap /usr/bin/unshare; do \
      [ "$(stat -c %u "$tool")" = 0 ] && [ ! -u "$tool" ] || { echo "$tool is not root-owned and non-set-user-ID" >&2; exit 1; }; \
    done; \
    groupadd --gid 10001 orrery; \
    useradd --uid 10001 --gid 10001 --home-dir /home/orrery --create-home --no-log-init --shell /bin/bash orrery; \
    chmod 0700 /home/orrery; \
    install -d -m 0700 -o 10001 -g 10001 /var/lib/orrery /workspaces

COPY --from=verify /out/opt/orrery /opt/orrery
COPY --from=verify /out/usr/local/share/orrery-image /usr/local/share/orrery-image
COPY --chmod=0755 docker/server/orrery /usr/local/bin/orrery
COPY --chmod=0755 docker/server/entrypoint /usr/local/bin/orrery-entrypoint
COPY docker/server/healthcheck.mjs /usr/local/lib/orrery-image/healthcheck.mjs
# Agents (#1861): installed on demand onto the orrery-home volume from this pinned lock, by the
# managed host's own installer; none is in the image.
COPY tools/deploy/orrery-host-agents.py tools/deploy/host-agents.lock.json /usr/local/lib/orrery-image/
COPY --chmod=0755 docker/server/orrery-agents /usr/local/bin/orrery-agents

# Three volumes, each created owned by orrery from these directories (#1860):
#   orrery-state       /var/lib/orrery  the config directory: orrery.config.yaml, auth/, the store,
#                                       format-backups/. One container only; never shared.
#   orrery-workspaces  /workspaces      workspace.root; never contains /var/lib/orrery
#   orrery-home        /home/orrery     agent profiles and caches, kept across image upgrades
# The shipped workflows and templates resolve as ${ORRERY_RELEASE}/... (release-assets.ts).
ENV ORRERY_RELEASE=/opt/orrery \
    HOME=/home/orrery \
    ORRERY_DOCKER_PORT=6722
WORKDIR /var/lib/orrery
USER 10001:10001

# The daemon stops on SIGTERM. Give it the stop grace period the docs name:
# `docker stop -t 30` / `stop_grace_period: 30s`.
STOPSIGNAL SIGTERM
HEALTHCHECK --interval=15s --timeout=5s --start-period=60s --start-interval=2s --retries=3 \
  CMD ["/opt/orrery/runtime/bin/node", "/usr/local/lib/orrery-image/healthcheck.mjs"]
# tini reaps agent children even without `docker run --init`; -s keeps that true when another
# init is PID 1.
ENTRYPOINT ["/usr/bin/tini", "-s", "--", "/usr/local/bin/orrery-entrypoint"]
CMD ["serve"]

ARG ORRERY_VERSION=""
ARG ORRERY_REVISION=""
ARG ORRERY_CREATED=""
ARG ORRERY_BUNDLE_TRUST=signed
LABEL org.opencontainers.image.title="Orrery server" \
      org.opencontainers.image.description="The Orrery daemon, from the signed server bundle, as a sandbox for coding agents" \
      org.opencontainers.image.source="https://github.com/cschadewitz/Orrery" \
      org.opencontainers.image.url="https://github.com/cschadewitz/Orrery" \
      org.opencontainers.image.licenses="MIT" \
      org.opencontainers.image.version="$ORRERY_VERSION" \
      org.opencontainers.image.revision="$ORRERY_REVISION" \
      org.opencontainers.image.created="$ORRERY_CREATED" \
      io.github.cschadewitz.orrery.bundle-trust="$ORRERY_BUNDLE_TRUST"
