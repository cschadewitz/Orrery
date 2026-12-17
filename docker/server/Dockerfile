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
# Debian packages come from snapshot.debian.org at the snapshot this base image names in its own
# debian.sources (`# http://snapshot.debian.org/archive/debian/<time>`), so the packages always
# match the pinned base and a rebuild installs the same versions; when Dependabot moves the
# base digest, the snapshot moves with it. The build stops if the base names no single snapshot
# or the sources cannot be pointed at it, and unless the install added or changed exactly the
# packages and versions in debian-packages.lock (signed indexes over plain HTTP, with the
# snapshot's expired Valid-Until accepted, could otherwise be replayed from an older snapshot).
# Security overlay (#2270): the base's shadow 1:4.17.4-2 has CVE-2026-150246 and no base digest carries
# Debian's fix yet, so passwd and login.defs come at exactly 1:4.17.5-0+deb13u1 from one pinned
# debian-security snapshot, and the same lock check covers them. The step stops the build once the
# base itself has that version: then delete it with that digest bump.
# git and openssh-client for agents' repositories; tini as PID 1; root-owned, non-set-user-ID
# bwrap (bubblewrap) and unshare (util-linux) in /usr/bin for agents' own sandboxes (#1862);
# python3 for orrery-agents, which installs agents with the managed host's own program (#1861).
# DL4006: this is dash, which has no pipefail; a failing pipe gives an empty or short list, which
# the snapshot check or the comparison with debian-packages.lock refuses.
# hadolint ignore=DL4006
RUN --mount=type=bind,source=docker/server/debian-packages.lock,target=/tmp/debian-packages.lock \
    set -eu; \
    sources=/etc/apt/sources.list.d/debian.sources; \
    snapshots=$(sed -n 's|^# http://snapshot\.debian\.org/archive/debian\(-security\)\{0,1\}/\([0-9]\{8\}T[0-9]\{6\}Z\)$|\2|p' "$sources" | sort -u); \
    [ -n "$snapshots" ] && [ "$(printf '%s\n' "$snapshots" | wc -l)" = 1 ] || \
      { echo "the base image's $sources names no single snapshot.debian.org time: '$snapshots'" >&2; exit 1; }; \
    cp "$sources" /tmp/debian.sources; \
    sed -E "s#^URIs: http://deb\.debian\.org/(debian|debian-security)\$#URIs: http://snapshot.debian.org/archive/\1/$snapshots#" \
      /tmp/debian.sources > "$sources"; \
    [ "$(grep -c "^URIs: http://snapshot\.debian\.org/archive/debian\(-security\)\{0,1\}/$snapshots\$" "$sources")" = 2 ] && \
      [ "$(grep -c '^URIs:' "$sources")" = 2 ] || \
      { echo "could not point $sources at snapshot $snapshots:" >&2; cat "$sources" >&2; exit 1; }; \
    installed() { dpkg-query -W -f '${db:Status-Abbrev} ${Package} ${source:Version}\n' | awk '$1 == "ii" { print $2, $3 }' | LC_ALL=C sort; }; \
    installed > /tmp/packages.before; \
    apt-get -o Acquire::Check-Valid-Until=false -o Acquire::Retries=5 update; \
    DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=5 install -y --no-install-recommends \
      bubblewrap ca-certificates git openssh-client python3 tini util-linux; \
    overlay_snapshot=20261215T210359Z; overlay_version=1:4.17.5-0+deb13u1; \
    base_version=$(dpkg-query -W -f '${Version}' passwd); \
    if dpkg --compare-versions "$base_version" ge "$overlay_version"; then \
      echo "the base image already has passwd $base_version (>= $overlay_version): remove the shadow security overlay from docker/server/Dockerfile (#2270)" >&2; \
      exit 1; \
    fi; \
    printf '%s\n' 'Types: deb' "URIs: http://snapshot.debian.org/archive/debian-security/$overlay_snapshot" \
      'Suites: trixie-security' 'Components: main' 'Signed-By: /usr/share/keyrings/debian-archive-keyring.pgp' \
      > /etc/apt/sources.list.d/security-overlay.sources; \
    apt-get -o Acquire::Check-Valid-Until=false -o Acquire::Retries=5 update; \
    DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=5 install -y --no-install-recommends \
      "passwd=$overlay_version" "login.defs=$overlay_version"; \
    rm /etc/apt/sources.list.d/security-overlay.sources; \
    installed | LC_ALL=C comm -13 /tmp/packages.before - > /tmp/packages.added; \
    grep -v -e '^#' -e '^$' /tmp/debian-packages.lock | LC_ALL=C sort > /tmp/packages.locked; \
    if ! diff -u /tmp/packages.locked /tmp/packages.added; then \
      echo "snapshot $snapshots installed other packages than docker/server/debian-packages.lock; after checking them, its lines are:" >&2; \
      cat /tmp/packages.added >&2; \
      exit 1; \
    fi; \
    echo "installed $(wc -l < /tmp/packages.added) locked packages from snapshot $snapshots and security overlay $overlay_snapshot"; \
    mv /tmp/debian.sources "$sources"; \
    rm -f /tmp/packages.before /tmp/packages.added /tmp/packages.locked; \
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
# ORRERY_DEPLOYMENT_KIND tells the daemon it runs in a container (#1866): it reports that in its
# hello, with ORRERY_DEPLOYMENT_IMAGE when the compose file passes it, and the app offers no
# in-place update. A container is updated by pulling a newer image and recreating it.
ENV ORRERY_RELEASE=/opt/orrery \
    HOME=/home/orrery \
    ORRERY_DOCKER_PORT=6722 \
    ORRERY_DEPLOYMENT_KIND=container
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
# The bundle's protocol (major.minor) and store epoch, from its signed manifest (#1866): images
# with the same store epoch open each other's state volume; a different one needs a carryover.
ARG ORRERY_PROTOCOL=""
ARG ORRERY_STORE_EPOCH=""
LABEL org.opencontainers.image.title="Orrery server" \
      org.opencontainers.image.description="The Orrery daemon, from the signed server bundle, as a sandbox for coding agents" \
      org.opencontainers.image.source="https://github.com/cschadewitz/Orrery" \
      org.opencontainers.image.url="https://github.com/cschadewitz/Orrery" \
      org.opencontainers.image.licenses="MIT" \
      org.opencontainers.image.version="$ORRERY_VERSION" \
      org.opencontainers.image.revision="$ORRERY_REVISION" \
      org.opencontainers.image.created="$ORRERY_CREATED" \
      io.github.cschadewitz.orrery.bundle-trust="$ORRERY_BUNDLE_TRUST" \
      io.github.cschadewitz.orrery.protocol="$ORRERY_PROTOCOL" \
      io.github.cschadewitz.orrery.store-epoch="$ORRERY_STORE_EPOCH"
