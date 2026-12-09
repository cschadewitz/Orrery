#!/usr/bin/env bash
# Prepare a GitHub-hosted Ubuntu runner for the Windows 11 restart check (#1768): the power-cut
# test's QEMU and KVM setup, plus what a Windows 11 PC needs (UEFI with Secure Boot, a TPM 2.0),
# and room on /mnt for the ISO and the VM's disk.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
"$here/../power-cut/runner-setup.sh"
for attempt in 1 2 3 4; do
  if sudo DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=3 install -y -qq --no-install-recommends \
    ovmf swtpm swtpm-tools >/dev/null; then
    break
  fi
  [ "$attempt" -lt 4 ] || exit 1
  sleep $((attempt * 15))
done
# Ubuntu confines swtpm with an AppArmor profile written for libvirt's paths; this VM keeps its
# TPM state and socket under /mnt. The runner is disposable, so the profile is unloaded here.
if [ -e /etc/apparmor.d/usr.bin.swtpm ]; then
  sudo apparmor_parser -R /etc/apparmor.d/usr.bin.swtpm || true
fi
for file in /usr/share/OVMF/OVMF_CODE_4M.secboot.fd /usr/share/OVMF/OVMF_VARS_4M.ms.fd; do
  test -r "$file" || { echo "::error::$file is missing"; ls -l /usr/share/OVMF; exit 1; }
done
for dir in /mnt/windows-restart-work /mnt/windows-restart-image; do
  sudo mkdir -p "$dir"
  sudo chown "$(id -u):$(id -g)" "$dir"
done
swtpm --version | head -1
