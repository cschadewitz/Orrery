#!/usr/bin/env bash
# Prepare a GitHub-hosted Ubuntu runner for the Windows power-cut test (#947): QEMU, KVM access
# for the runner user, and room on /mnt (the runner's larger scratch disk) for the VM's disks.
set -euo pipefail
sudo apt-get update -qq
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
  qemu-system-x86 qemu-utils xorriso dmsetup >/dev/null
echo 'KERNEL=="kvm", GROUP="kvm", MODE="0666", OPTIONS+="static_node=kvm"' | sudo tee /etc/udev/rules.d/99-orrery-kvm.rules >/dev/null
sudo udevadm control --reload-rules
sudo udevadm trigger --name-match=kvm
sudo udevadm settle
test -e /dev/kvm || { echo "::error::This runner has no /dev/kvm"; ls -l /dev | head -50; exit 1; }
# The rule can lose a race with the trigger; the node itself is what matters.
test -r /dev/kvm -a -w /dev/kvm || sudo chmod 0666 /dev/kvm
ls -l /dev/kvm
test -r /dev/kvm -a -w /dev/kvm || { echo "::error::/dev/kvm is not usable on this runner"; exit 1; }
for dir in /mnt/power-cut-work /mnt/power-cut-image; do
  sudo mkdir -p "$dir"
  sudo chown "$(id -u):$(id -g)" "$dir"
done
qemu-system-x86_64 --version | head -1
uname -r
df -h / /mnt
