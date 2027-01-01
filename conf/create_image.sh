#!/bin/bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# Configuration
IMAGE_TYPE=${IMAGE_TYPE:-lite} # "lite" or "desktop"
DEB_ARCH=${DEB_ARCH:-armhf}    # "armhf" or "arm64"
MOUNT_POINT=${MOUNT_POINT:-rpi_image}
DATE=${DATE:-2025-12-04}
PI_PASSWORD=${PI_PASSWORD:-yaroc}
REPO_URL=${REPO_URL:-https://github.com/sokolpezinok/yaroc}
YAROC_REF=${YAROC_REF:-master}
OUTPUT_IMAGE=${OUTPUT_IMAGE:-custom-${DEB_ARCH}.img}
COMPRESS=${COMPRESS:-0}        # Set to 1 to compress output image with xz
YAROC_WHEEL=${YAROC_WHEEL:-}   # Optional path to .whl file
YAROC_EXTRAS=${YAROC_EXTRAS:-display} # Optional comma-separated extras (empty for none)

WORK_IMAGE="${OUTPUT_IMAGE}.work"
LOOP_DEV=""
COPIED_QEMU=""

unmount_mounts() {
    if [ -n "$COPIED_QEMU" ] && [ -e "$COPIED_QEMU" ]; then
        sudo rm -f "$COPIED_QEMU" 2>/dev/null || true
        COPIED_QEMU=""
    fi
    sudo umount "$MOUNT_POINT/dev/shm" 2>/dev/null || sudo umount -l "$MOUNT_POINT/dev/shm" 2>/dev/null || true
    sudo umount "$MOUNT_POINT/dev/pts" 2>/dev/null || sudo umount -l "$MOUNT_POINT/dev/pts" 2>/dev/null || true
    sudo umount "$MOUNT_POINT/proc" 2>/dev/null || sudo umount -l "$MOUNT_POINT/proc" 2>/dev/null || true
    sudo umount "$MOUNT_POINT/sys" 2>/dev/null || sudo umount -l "$MOUNT_POINT/sys" 2>/dev/null || true
    sudo umount "$MOUNT_POINT/dev" 2>/dev/null || sudo umount -l "$MOUNT_POINT/dev" 2>/dev/null || true
    sudo umount "$MOUNT_POINT/boot/firmware" 2>/dev/null || sudo umount -l "$MOUNT_POINT/boot/firmware" 2>/dev/null || true
    sudo umount "$MOUNT_POINT" 2>/dev/null || sudo umount -l "$MOUNT_POINT" 2>/dev/null || true
}

cleanup() {
    echo "Cleaning up..."
    unmount_mounts
    if [ -n "$LOOP_DEV" ]; then
        sudo losetup -d "$LOOP_DEV" 2>/dev/null || true
        LOOP_DEV=""
    fi
    rm -f "$WORK_IMAGE"
}
trap cleanup EXIT

find_qemu_bin() {
    local candidates=()
    if [ "$DEB_ARCH" = "arm64" ]; then
        candidates=(/usr/bin/qemu-aarch64-static /usr/bin/qemu-aarch64)
    elif [ "$DEB_ARCH" = "armhf" ]; then
        candidates=(/usr/bin/qemu-arm-static /usr/bin/qemu-arm /usr/bin/qemu-armhf)
    else
        echo "Unsupported DEB_ARCH: $DEB_ARCH (expected armhf or arm64)" >&2
        exit 1
    fi

    for bin in "${candidates[@]}"; do
        if [ -x "$bin" ]; then
            echo "$bin"
            return 0
        fi
    done

    echo "Could not find QEMU user-mode binary (checked: ${candidates[*]})." >&2
    echo "Install qemu-user and qemu-user-binfmt (Debian/Ubuntu) or qemu-user (Arch)." >&2
    exit 1
}

QEMU_BIN="$(find_qemu_bin)"
echo "Using QEMU binary: $QEMU_BIN"

if [ "$IMAGE_TYPE" = "lite" ]; then
    IMAGE_FILE="${DATE}-raspios-trixie-${DEB_ARCH}-lite.img.xz"
    URL="https://downloads.raspberrypi.com/raspios_lite_${DEB_ARCH}/images/raspios_lite_${DEB_ARCH}-${DATE}/${IMAGE_FILE}"
elif [ "$IMAGE_TYPE" = "desktop" ]; then
    IMAGE_FILE="${DATE}-raspios-trixie-${DEB_ARCH}.img.xz"
    URL="https://downloads.raspberrypi.com/raspios_${DEB_ARCH}/images/raspios_${DEB_ARCH}-${DATE}/${IMAGE_FILE}"
else
    echo "Unsupported IMAGE_TYPE: $IMAGE_TYPE (expected lite or desktop)" >&2
    exit 1
fi

# Download if missing
if [ ! -f "$IMAGE_FILE" ]; then
    echo "Downloading $IMAGE_FILE..."
    wget --progress=dot:giga -O "${IMAGE_FILE}.tmp" "$URL"
    mv "${IMAGE_FILE}.tmp" "$IMAGE_FILE"
else
    echo "$IMAGE_FILE already exists, skipping download."
fi

# Extract and resize working image (moved to $OUTPUT_IMAGE only on success)
echo "Extracting $IMAGE_FILE to $WORK_IMAGE..."
xz -d -c "$IMAGE_FILE" > "$WORK_IMAGE"
echo "Expanding $WORK_IMAGE by 2048 MiB..."
dd if=/dev/zero bs=1M count=2048 >> "$WORK_IMAGE"

LOOP_DEV=$(sudo losetup -fP --show "$WORK_IMAGE")
echo "Using loop device: $LOOP_DEV"

sudo parted -s "$LOOP_DEV" resizepart 2 100%
sudo partprobe "$LOOP_DEV" 2>/dev/null || true
sudo e2fsck -fy "${LOOP_DEV}p2" || { rc=$?; [ "$rc" -le 1 ]; }
sudo resize2fs "${LOOP_DEV}p2"

# Mount the .img
mkdir -p "$MOUNT_POINT"
sudo mount "${LOOP_DEV}p2" "$MOUNT_POINT"
sudo mkdir -p "$MOUNT_POINT/boot/firmware"
sudo mount "${LOOP_DEV}p1" "$MOUNT_POINT/boot/firmware"

sudo cp "$QEMU_BIN" "${MOUNT_POINT}${QEMU_BIN}"
COPIED_QEMU="${MOUNT_POINT}${QEMU_BIN}"

# Mount virtual filesystems
pushd "$MOUNT_POINT" >/dev/null
sudo mount --bind /dev dev
sudo mount --bind /sys sys
sudo mount --bind /proc proc
sudo mount --bind /dev/pts dev/pts
sudo mount --bind /dev/shm dev/shm
popd >/dev/null

# Automated setup inside chroot
sudo chroot "$MOUNT_POINT" env -i \
  PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
  HOME=/root \
  DEBIAN_FRONTEND=noninteractive \
  bash -c '
  set -e
  echo "Acquire::Retries \"5\"; Acquire::http::Timeout \"15\";" > /etc/apt/apt.conf.d/99-ci-retries
  sed -i "s|http://raspbian.raspberrypi.com/raspbian|http://archive.raspbian.org/raspbian|g" /etc/apt/sources.list /etc/apt/sources.list.d/* 2>/dev/null || true
  apt-get update
  apt-get install -y --no-install-recommends vim git build-essential python3-dev curl gpg
  if [ -f /etc/locale.gen ]; then
    sed -i "s/^# *en_US.UTF-8 UTF-8/en_US.UTF-8 UTF-8/" /etc/locale.gen
    locale-gen
  fi
  touch /boot/firmware/ssh
  echo "pi:$1" | chpasswd
  systemctl disable userconfig.service 2>/dev/null || true
  systemctl enable getty@tty1.service 2>/dev/null || true
  rm -f /etc/ssh/sshd_config.d/rename_user.conf /var/lib/userconf-pi/autologin
' _ "$PI_PASSWORD"

sudo cp "$SCRIPT_DIR/setup_yaroc.sh" "$MOUNT_POINT/tmp/setup_yaroc.sh"
sudo mkdir -p "$MOUNT_POINT/tmp/yaroc-conf"
sudo cp \
    "$SCRIPT_DIR/send-punch.service" \
    "$SCRIPT_DIR/yarocd.service" \
    "$SCRIPT_DIR/send-punch.toml.example" \
    "$SCRIPT_DIR/yarocd.toml.example" \
    "$SCRIPT_DIR/01-org.freedesktop.ModemManager1.rules" \
    "$MOUNT_POINT/tmp/yaroc-conf/"

WHEEL_NAME=""
if [ -n "$YAROC_WHEEL" ]; then
    if [ ! -f "$YAROC_WHEEL" ]; then
        echo "YAROC_WHEEL file not found: $YAROC_WHEEL" >&2
        exit 1
    fi

    WHEEL_NAME="$(basename "$YAROC_WHEEL")"
    echo "Copying local wheel $WHEEL_NAME into chroot..."
    sudo cp "$YAROC_WHEEL" "$MOUNT_POINT/tmp/$WHEEL_NAME"
    YAROC_BASE="/tmp/$WHEEL_NAME"
else
    YAROC_BASE="yaroc"
fi

if [ -n "$YAROC_EXTRAS" ]; then
    YAROC_SPEC="${YAROC_BASE}[${YAROC_EXTRAS}]"
else
    YAROC_SPEC="$YAROC_BASE"
fi

sudo chmod +x "$MOUNT_POINT/tmp/setup_yaroc.sh"
sudo chroot "$MOUNT_POINT" env -i \
    PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    HOME=/root \
    DEBIAN_FRONTEND=noninteractive \
    YAROC_REF="$YAROC_REF" \
    YAROC_CONF_DIR=/tmp/yaroc-conf \
    /tmp/setup_yaroc.sh "$REPO_URL" "$YAROC_SPEC"

sudo sed -i "s|http://archive.raspbian.org/raspbian|http://raspbian.raspberrypi.com/raspbian|g" "$MOUNT_POINT"/etc/apt/sources.list "$MOUNT_POINT"/etc/apt/sources.list.d/* 2>/dev/null || true
sudo rm -rf "$MOUNT_POINT/etc/apt/apt.conf.d/99-ci-retries" "$MOUNT_POINT/tmp/setup_yaroc.sh" "$MOUNT_POINT/tmp/yaroc-conf"
if [ -n "$WHEEL_NAME" ]; then
    sudo rm -f "$MOUNT_POINT/tmp/$WHEEL_NAME"
fi

echo "Cleaning caches and build dependencies inside chroot..."
sudo chroot "$MOUNT_POINT" env -i \
    PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    HOME=/root \
    DEBIAN_FRONTEND=noninteractive \
    bash -c '
  set -e
  apt-get purge -y build-essential python3-dev
  apt-get autoremove -y --purge
  apt-get clean
  rm -rf /var/lib/apt/lists/* /root/.cache /home/pi/.cache/uv /tmp/* /var/tmp/*
'

echo "Running post-cleanup smoke test inside chroot..."
sudo chroot "$MOUNT_POINT" env -i \
    PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    HOME=/root \
    YAROC_EXTRAS="$YAROC_EXTRAS" \
    bash -c '
  set -e
  runuser -u pi -- /home/pi/.local/bin/yarocd --version
  runuser -u pi -- /home/pi/.local/bin/send-punch --version
  runuser -u pi -- /home/pi/.local/bin/yaroc --version
  if ldd "$(command -v meshtasticd)" | grep -q "not found"; then
    echo "meshtasticd has missing shared libraries!" >&2
    ldd "$(command -v meshtasticd)" >&2
    exit 1
  fi
  if [[ ",${YAROC_EXTRAS}," == *",display,"* ]]; then
    runuser -u pi -- /home/pi/.local/share/uv/tools/yaroc/bin/python -c \
      "from PIL import ImageFont; ImageFont.truetype(\"DejaVuSans.ttf\", 13)"
  fi
'

echo "Zeroing free space..."
sudo dd if=/dev/zero of="$MOUNT_POINT/zero.fill" bs=1M status=none 2>/dev/null || true
sync
sudo rm -f "$MOUNT_POINT/zero.fill"
sync

# Unmount filesystems while keeping $LOOP_DEV attached for shrinking
unmount_mounts

echo "Shrinking root filesystem and image..."
sudo e2fsck -fy "${LOOP_DEV}p2" || { rc=$?; [ "$rc" -le 1 ]; }
BLOCK_SIZE=$(sudo dumpe2fs -h "${LOOP_DEV}p2" 2>/dev/null | awk -F: '/^Block size:/ {gsub(/ /,"",$2); print $2}')
CURRENT_BLOCKS=$(sudo dumpe2fs -h "${LOOP_DEV}p2" 2>/dev/null | awk -F: '/^Block count:/ {gsub(/ /,"",$2); print $2}')
MIN_BLOCKS=$(sudo resize2fs -P "${LOOP_DEV}p2" 2>/dev/null | awk -F: '/Estimated minimum size/ {gsub(/ /,"",$2); print $2}')
if [ -z "$BLOCK_SIZE" ] || [ -z "$CURRENT_BLOCKS" ] || [ -z "$MIN_BLOCKS" ]; then
    echo "Failed to inspect ext4 geometry on ${LOOP_DEV}p2" >&2
    exit 1
fi
# Leave 128 MiB headroom for first boot before rootfs auto-resize runs
TARGET_BLOCKS=$((MIN_BLOCKS + 128 * 1024 * 1024 / BLOCK_SIZE))
SHRUNK=0
if [ "$TARGET_BLOCKS" -lt "$CURRENT_BLOCKS" ]; then
    sudo resize2fs "${LOOP_DEV}p2" "$TARGET_BLOCKS"
    sudo e2fsck -fy "${LOOP_DEV}p2" || { rc=$?; [ "$rc" -le 1 ]; }
    SHRUNK=1
fi

sudo losetup -d "$LOOP_DEV"
LOOP_DEV=""

if [ "$SHRUNK" -eq 1 ]; then
    PART_START_SEC=$(sudo sfdisk -d "$WORK_IMAGE" | awk -F'[=,]' -v p="${WORK_IMAGE}2 :" 'index($0, p) == 1 {gsub(/ /,"",$2); print $2}')
    if [ -z "$PART_START_SEC" ] || [ "$PART_START_SEC" -le 0 ]; then
        echo "Failed to determine partition 2 start sector for $WORK_IMAGE" >&2
        exit 1
    fi
    FS_BYTES=$((TARGET_BLOCKS * BLOCK_SIZE))
    # Round partition size up to 1 MiB boundary with 1 MiB slack beyond the filesystem
    NEW_PART_SECTORS=$(( (((FS_BYTES + 511) / 512 + 2048 + 2047) / 2048) * 2048 ))
    echo ",${NEW_PART_SECTORS}" | sudo sfdisk --no-reread -N 2 "$WORK_IMAGE" >/dev/null
    NEW_IMG_BYTES=$(( (PART_START_SEC + NEW_PART_SECTORS) * 512 ))
    truncate -s "$NEW_IMG_BYTES" "$WORK_IMAGE"
fi

mv -f "$WORK_IMAGE" "$OUTPUT_IMAGE"
trap - EXIT

if [ "$COMPRESS" = "1" ] || [ "$COMPRESS" = "true" ]; then
    echo "Compressing $OUTPUT_IMAGE..."
    xz -T0 -z -f "$OUTPUT_IMAGE"
    echo "Image creation complete: ${OUTPUT_IMAGE}.xz"
else
    echo "Image creation complete: $OUTPUT_IMAGE"
fi
