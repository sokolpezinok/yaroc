#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/../.." && pwd)"

OUT_UF2_ARG="${1:-target/yaroc-nrf52840-installer.uf2}"
if [[ "$OUT_UF2_ARG" = /* ]]; then
    OUT_UF2="$OUT_UF2_ARG"
else
    OUT_UF2="$PWD/$OUT_UF2_ARG"
fi

S140_URL="https://micropython.org/resources/nrf-soft-device/s140_nrf52_7.3.0.zip"
S140_SHA256="5a8e57717add4ba02ef45af23536bf1ea2b2786d35b34d0d2b3993a3afa9a857"

UF2_BASE_URL="https://raw.githubusercontent.com/microsoft/uf2/master/utils"
UF2CONV_SHA256="ad36ba2d61fb2ea371832262392088281eee474c609df4142adbee4ea3c20f26"
UF2FAMILIES_SHA256="fde2af2deed903f67efedd06c7658cf3af1b2feb3a39ad20b4dbd9efaec52903"

S140_DIR="$REPO_ROOT/target/softdevice"
S140_ZIP="$S140_DIR/s140_nrf52_7.3.0.zip"
S140_HEX="$S140_DIR/s140_nrf52_7.3.0_softdevice.hex"
S140_BIN="$S140_DIR/s140_nrf52_7.3.0_softdevice.bin"

UF2_DIR="$REPO_ROOT/target/uf2"
UF2CONV_PY="$UF2_DIR/uf2conv.py"
UF2FAMILIES_JSON="$UF2_DIR/uf2families.json"

TARGET="thumbv7em-none-eabihf"
RELEASE_DIR="$REPO_ROOT/target/$TARGET/release"
APP_BIN="$RELEASE_DIR/yaroc-nrf52840.bin"
BOOTLOADER_BIN="$RELEASE_DIR/yaroc-nrf52840-bootloader.bin"
INSTALLER_ELF="$RELEASE_DIR/yaroc-nrf52840-installer"
INSTALLER_HEX="$RELEASE_DIR/yaroc-nrf52840-installer.hex"

cd "$REPO_ROOT"

mkdir -p "$S140_DIR"
if [[ ! -f "$S140_ZIP" ]]; then
    echo "Downloading S140 v7.3.0 from $S140_URL..."
    curl -fsSL -o "$S140_ZIP" "$S140_URL"
fi

echo "${S140_SHA256}  ${S140_ZIP}" | sha256sum -c -

unzip -oj "$S140_ZIP" s140_nrf52_7.3.0_softdevice.hex -d "$S140_DIR" >/dev/null
rust-objcopy -I ihex -O binary --gap-fill 0xFF "$S140_HEX" "$S140_BIN"

echo "Building yaroc-nrf52840 and yaroc-nrf52840-bootloader release binaries..."
DEFMT_LOG=debug cargo objcopy --release -p yaroc-nrf52840 --target "$TARGET" -- -O binary "$APP_BIN"
DEFMT_LOG=debug cargo objcopy --release -p yaroc-nrf52840-bootloader --target "$TARGET" -- --remove-section=.uicr_bootloader_start_address -O binary "$BOOTLOADER_BIN"

echo "Payload sizes:"
wc -c "$S140_BIN" "$BOOTLOADER_BIN" "$APP_BIN"

echo "Building yaroc-nrf52840-installer (embed-payloads)..."
YAROC_SOFTDEVICE_BIN="$S140_BIN" \
YAROC_BOOTLOADER_BIN="$BOOTLOADER_BIN" \
YAROC_APP_BIN="$APP_BIN" \
cargo build --release -p yaroc-nrf52840-installer --features embed-payloads --target "$TARGET"

# Safety gate: confirm flash_and_reset is RAM-resident (0x2000xxxx) and .data
# contains no bl, b.w, or blx instructions that could branch back into flash.
NM_TOOL="$(command -v rust-nm || command -v nm)"
OBJDUMP_TOOL="$(command -v rust-objdump || command -v llvm-objdump || command -v arm-none-eabi-objdump || command -v objdump)"

FLASH_SYM="$("$NM_TOOL" "$INSTALLER_ELF" | grep -E 'flash_and_reset' | grep -v 'Thunk' || true)"
if [[ -z "$FLASH_SYM" ]]; then
    echo "ERROR: flash_and_reset symbol not found in $INSTALLER_ELF" >&2
    exit 1
fi
echo "RAM flasher symbol: $FLASH_SYM"
if ! echo "$FLASH_SYM" | grep -Eq '^2000[0-9a-fA-F]{4}[[:space:]]'; then
    echo "ERROR: flash_and_reset is not in RAM (0x2000xxxx)!" >&2
    exit 1
fi

DISASM="$("$OBJDUMP_TOOL" -d -j .data "$INSTALLER_ELF")"
BAD_BRANCHES="$(echo "$DISASM" | grep -E '^[[:space:]]*[0-9a-fA-F]+:.*[[:space:]](bl|b\.w|blx)([[:space:]]|$)' || true)"
if [[ -n "$BAD_BRANCHES" ]]; then
    echo "ERROR: .data contains forbidden branch instructions (bl/b.w/blx):" >&2
    echo "$BAD_BRANCHES" >&2
    exit 1
fi
echo "RAM-residency check PASSED: flash_and_reset at 0x2000xxxx and zero bl/b.w/blx in .data"

rust-objcopy -O ihex "$INSTALLER_ELF" "$INSTALLER_HEX"

mkdir -p "$(dirname -- "$OUT_UF2")" "$UF2_DIR"
if [[ ! -f "$UF2CONV_PY" ]]; then
    curl -fsSL -o "$UF2CONV_PY" "$UF2_BASE_URL/uf2conv.py"
fi
if [[ ! -f "$UF2FAMILIES_JSON" ]]; then
    curl -fsSL -o "$UF2FAMILIES_JSON" "$UF2_BASE_URL/uf2families.json"
fi
printf '%s  %s\n%s  %s\n' \
    "$UF2CONV_SHA256" "$UF2CONV_PY" \
    "$UF2FAMILIES_SHA256" "$UF2FAMILIES_JSON" | sha256sum -c -

python3 "$UF2CONV_PY" --convert --family 0xADA52840 --output "$OUT_UF2" "$INSTALLER_HEX"

ls -lh "$OUT_UF2"
