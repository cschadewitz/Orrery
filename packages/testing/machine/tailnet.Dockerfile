# A machine of the two-machine test (Dockerfile in this directory) that can join a tailnet: the
# official Tailscale client, taken from Tailscale's own image, at the path Orrery reads it from.
ARG MACHINE
ARG TAILSCALE
FROM ${TAILSCALE} AS tailscale
FROM ${MACHINE}
COPY --from=tailscale /usr/local/bin/tailscale /usr/bin/tailscale
COPY --from=tailscale /usr/local/bin/tailscaled /usr/sbin/tailscaled
