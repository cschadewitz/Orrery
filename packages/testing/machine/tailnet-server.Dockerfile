# A machine for `orrery remote add` to set up over a tailnet (#2448): Ubuntu 24.04 as a server has it,
# with systemd as the first process, logind and Python, the Tailscale client as a system service,
# and no Orrery anywhere. MACHINE is the tailnet machine's image, for its client only.
# BASE may already hold the packages below, as base.Dockerfile's does for the others.
ARG MACHINE
ARG BASE=ubuntu@sha256:9c7f200c07e3d4a03e7249d2c16bf66a51120fb876aa2242cf31451412543289
FROM ${MACHINE} AS machine
FROM ${BASE}
RUN if ! [ -x /usr/lib/systemd/systemd ] || ! [ -x /usr/sbin/sshd ]; then \
      apt-get -o Acquire::Retries=5 -o Acquire::http::Timeout=30 update -q --error-on=any \
      && DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=5 -o Acquire::http::Timeout=30 \
         install -yq --no-install-recommends \
         systemd systemd-sysv dbus dbus-user-session libpam-systemd polkitd python3 \
         openssh-server openssh-client git procps xz-utils ca-certificates \
      && rm -rf /var/lib/apt/lists/*; \
    fi \
 && rm -f /etc/ssh/ssh_host_* \
 && systemctl mask ssh.service ssh.socket \
 && useradd --create-home --shell /bin/bash orrery
COPY --from=machine /usr/bin/tailscale /usr/bin/tailscale
COPY --from=machine /usr/sbin/tailscaled /usr/sbin/tailscaled
RUN printf '[Service]\nExecStart=/usr/sbin/tailscaled\nRuntimeDirectory=tailscale\nStateDirectory=tailscale\n' \
    > /etc/systemd/system/tailscaled.service
CMD ["/sbin/init"]
