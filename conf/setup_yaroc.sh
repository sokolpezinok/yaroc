#!/bin/bash
# setup_yaroc.sh - Clones yaroc sample config files and installs systemd services and dependencies
set -e

REPO_URL=${1:-"https://github.com/sokolpezinok/yaroc"}
YAROC_SPEC=${2:-${YAROC_SPEC:-"yaroc[display]"}}
YAROC_REF=${YAROC_REF:-}
YAROC_CONF_DIR=${YAROC_CONF_DIR:-}

if [ ! -d "/etc/systemd/system" ]; then
    echo "Error: This script must be run on a system with /etc/systemd/system directory."
    exit 1
fi

export DEBIAN_FRONTEND=noninteractive

echo "Installing and configuring meshtasticd..."
apt update
apt install -y --no-install-recommends curl gpg git ca-certificates fonts-dejavu-core \
  libjpeg62-turbo libopenjp2-7 libtiff6 liblcms2-2 libwebp7 libfreetype6 libimagequant0 libraqm0

# Enable SPI, I2C (RAK6421 Pi HAT), and hardware UART (/dev/serial0)
CONFIG_TXT=""
if [ -f /boot/firmware/config.txt ]; then
  CONFIG_TXT=/boot/firmware/config.txt
elif [ -f /boot/config.txt ]; then
  CONFIG_TXT=/boot/config.txt
fi
if [ -n "$CONFIG_TXT" ]; then
  grep -q "^dtparam=spi=on" "$CONFIG_TXT" || echo "dtparam=spi=on" >> "$CONFIG_TXT"
  grep -q "^dtparam=i2c_arm=on" "$CONFIG_TXT" || echo "dtparam=i2c_arm=on" >> "$CONFIG_TXT"
  grep -q "^enable_uart=1" "$CONFIG_TXT" || echo "enable_uart=1" >> "$CONFIG_TXT"
fi

# Disable Linux serial console so /dev/serial0 is free for CP2102 / SIM7020
CMDLINE_TXT=""
if [ -f /boot/firmware/cmdline.txt ]; then
  CMDLINE_TXT=/boot/firmware/cmdline.txt
elif [ -f /boot/cmdline.txt ]; then
  CMDLINE_TXT=/boot/cmdline.txt
fi
if [ -n "$CMDLINE_TXT" ]; then
  sed -i -E 's/(^| )console=(serial[0-9]+|ttyAMA[0-9]+|ttyS[0-9]+)(,[^ ]*)?//g; s/^ +//' "$CMDLINE_TXT"
fi

# Install meshtasticd
DEB_VERSION=$(. /etc/os-release && echo "$VERSION_ID")
ARCH=$(dpkg --print-architecture)
if [ "$ARCH" = "armhf" ]; then
    OS_TYPE="Raspbian"
else
    OS_TYPE="Debian"
fi
REPO_TARGET="${OS_TYPE}_${DEB_VERSION}"

echo "Configuring meshtasticd repository for ${REPO_TARGET} (${ARCH})..."
mkdir -p /usr/share/keyrings
curl -fsSL "https://download.opensuse.org/repositories/network:Meshtastic:beta/${REPO_TARGET}/Release.key" \
  | gpg --dearmor --yes -o /usr/share/keyrings/meshtastic-beta.gpg
rm -f /etc/apt/trusted.gpg.d/network_Meshtastic_beta.gpg
echo "deb [signed-by=/usr/share/keyrings/meshtastic-beta.gpg] https://download.opensuse.org/repositories/network:/Meshtastic:/beta/${REPO_TARGET}/ /" \
  > /etc/apt/sources.list.d/network:Meshtastic:beta.list
apt update
apt install -y --no-install-recommends meshtasticd

# Configure for RAK6421 and RAK13300 in slot 2
mkdir -p /etc/meshtasticd/config.d
if [ -f /etc/meshtasticd/available.d/lora-RAK6421-13300-slot2.yaml ]; then
  ln -sf /etc/meshtasticd/available.d/lora-RAK6421-13300-slot2.yaml /etc/meshtasticd/config.d/
fi

# Tune CPU governor and meshtasticd scheduling/startup to avoid SPI init races and missed RX_DONE interrupts
cat <<'EOF' > /etc/systemd/system/cpu-performance.service
[Unit]
Description=Set CPU scaling governor to performance
Before=meshtasticd.service

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/bin/sh -c 'for gov in /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor; do [ -w "$gov" ] && echo performance > "$gov" || true; done'
EOF

mkdir -p /etc/systemd/system/meshtasticd.service.d
cat <<'EOF' > /etc/systemd/system/meshtasticd.service.d/override.conf
[Unit]
Wants=systemd-udev-settle.service cpu-performance.service
After=local-fs.target systemd-modules-load.service systemd-udev-settle.service network.target cpu-performance.service

[Service]
ExecStartPre=/bin/sh -c '[ "$(cut -d. -f1 /proc/uptime)" -lt 30 ] && sleep 15 || true'
CPUSchedulingPolicy=rr
CPUSchedulingPriority=50
Restart=always
RestartSec=10
EOF

# Leave meshtasticd disabled by default so Pis without a LoRa HAT don't crash-loop
# or force the performance CPU governor on battery power.
systemctl disable meshtasticd.service 2>/dev/null || true


echo "Installing uv and $YAROC_SPEC for pi user..."
runuser -u pi -- bash -c '
  set -e
  export HOME=/home/pi
  unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME XDG_STATE_HOME
  YAROC_SPEC="$1"
  curl -LsSf https://astral.sh/uv/install.sh | sh
  export UV_LINK_MODE=copy
  "$HOME/.local/bin/uv" tool install --force --no-cache "$YAROC_SPEC" \
    --extra-index-url https://www.piwheels.org/simple \
    --index-strategy unsafe-best-match
  if ! grep -q "\.local/bin" "$HOME/.bashrc"; then
    echo '\''export PATH="$HOME/.local/bin:$PATH"'\'' >> "$HOME/.bashrc"
  fi
' _ "$YAROC_SPEC"

TEMP_DIR=""
if [ -n "$YAROC_CONF_DIR" ]; then
    CONF_DIR="$YAROC_CONF_DIR"
else
    echo "Cloning $REPO_URL..."
    TEMP_DIR=$(mktemp -d)
    if [ -n "$YAROC_REF" ]; then
        git clone --depth 1 --branch "$YAROC_REF" "$REPO_URL" "$TEMP_DIR"
    else
        git clone --depth 1 "$REPO_URL" "$TEMP_DIR"
    fi
    CONF_DIR="$TEMP_DIR/conf"
fi

echo "Copying service files to /etc/systemd/system/..."
cp "$CONF_DIR/send-punch.service" "/etc/systemd/system/"
cp "$CONF_DIR/yarocd.service" "/etc/systemd/system/"

echo "Installing ModemManager polkit rule..."
mkdir -p /etc/polkit-1/rules.d
cp "$CONF_DIR/01-org.freedesktop.ModemManager1.rules" "/etc/polkit-1/rules.d/"

echo "Reloading systemd manager configuration..."
systemctl daemon-reload || true

echo "Copying sample configuration files to /home/pi/.config/yaroc/..."
mkdir -p /home/pi/.config/yaroc
[ -f /home/pi/.config/yaroc/send-punch.toml ] || cp "$CONF_DIR/send-punch.toml.example" "/home/pi/.config/yaroc/send-punch.toml"
[ -f /home/pi/.config/yaroc/yarocd.toml ] || cp "$CONF_DIR/yarocd.toml.example" "/home/pi/.config/yaroc/yarocd.toml"
chown -R pi:pi /home/pi/.config

if [ -n "$TEMP_DIR" ]; then
    rm -rf "$TEMP_DIR"
fi
echo "YAROC services installed."
