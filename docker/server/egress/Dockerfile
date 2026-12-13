# The egress proxy of compose.egress.yaml (#1862): Squid from Debian, run as an unprivileged
# account with its configuration mounted read-only. An example, not part of the server image.
FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
RUN set -eu; \
    apt-get -o Acquire::Retries=5 update; \
    DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=5 install -y --no-install-recommends squid; \
    apt-get clean; \
    rm -rf /var/lib/apt/lists/*
USER 10001:10001
ENTRYPOINT ["/usr/sbin/squid", "-N", "-f", "/etc/squid/squid.conf"]
