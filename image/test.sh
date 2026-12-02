#!/usr/bin/env bash
# Verifies the ambar-drbd image without loading the kernel module.
set -euo pipefail

KVER="${KVER:-6.12.116+deb13-arm64}"
IMAGE="${IMAGE:-ambar-drbd:dev}"

run() { docker run --rm --platform linux/arm64 "$IMAGE" bash -c "$1"; }

fail() { echo "FAIL: $1" >&2; exit 1; }

vermagic="$(run "modinfo -F vermagic /opt/ambar/modules/$KVER/drbd.ko")"
[[ "$vermagic" == "$KVER SMP "* ]] || fail "drbd.ko vermagic: $vermagic"

modver="$(run "modinfo -F version /opt/ambar/modules/$KVER/drbd.ko")"
[[ "$modver" == 9.3.4 ]] || fail "drbd.ko version: $modver"

run "test -f /opt/ambar/modules/$KVER/drbd_transport_tcp.ko" \
  || fail "drbd_transport_tcp.ko is missing"

admver="$(run "drbdadm --version | sed -n 's/^DRBDADM_VERSION=//p'")"
[[ "$admver" == 9.35.0 ]] || fail "drbdadm version: $admver"

run "grep -q 'usage-count no' /etc/drbd.conf" || fail "usage-count is not disabled"
run "command -v losetup mkfs.ext4 blkid mount umount modprobe insmod drbdadm drbdsetup drbdmeta lvcreate lvs lvremove blkdiscard wipefs tini >/dev/null" \
  || fail "host tools are missing"
run "lvm config activation/udev_sync | grep -q 'udev_sync=0'" \
  || fail "lvm udev_sync is not disabled"
run "lvm config devices/global_filter | grep -qF 'r|^/dev/drbd|'" \
  || fail "lvm global_filter does not reject /dev/drbd*"
# The agent formats a volume with `mkfs.ext4 -q -E nodiscard <device>` (options
# of the code: -q, -E nodiscard); the type is read with `blkid -p -o value -s
# TYPE`. -F is used here only because the target is a plain scratch file, not a
# block device.
run "f=\$(mktemp) && truncate -s 16M \$f && mkfs.ext4 -q -F -E nodiscard \$f && blkid -p -o value -s TYPE \$f | grep -qx ext4" \
  || fail "mkfs.ext4 -E nodiscard does not work"
run "test -x /opt/ambar/load-module.sh" || fail "load-module.sh is missing"

agent="$(run "ambar --version" 2>&1)" || fail "ambar binary: $agent"
[[ "$agent" == "ambar "* ]] || fail "ambar binary: $agent"
run "grep -q '^install drbd /bin/false' /etc/modprobe.d/ambar-blacklist-drbd.conf" \
  || fail "the in-tree drbd module is not blacklisted in the image"

echo "OK: $IMAGE module $modver for $KVER, drbd-utils $admver"
