# YAROC

![yaroc-logo](https://github.com/user-attachments/assets/2765a80f-fc0c-4b2d-97a1-495be607f95a)

Yet Another [ROC](https://roc.olresultat.se). Radio Online Control for orienteering and other sports that use SportIdent timing (trail running, MTB enduro).

[![Python (Linux)](https://github.com/sokolpezinok/yaroc/actions/workflows/linux-python.yml/badge.svg)](https://github.com/sokolpezinok/yaroc/actions/workflows/linux-python.yml)
[![Python (Windows)](https://github.com/sokolpezinok/yaroc/actions/workflows/windows-python.yml/badge.svg)](https://github.com/sokolpezinok/yaroc/actions/workflows/windows-python.yml)
[![Rust](https://github.com/sokolpezinok/yaroc/actions/workflows/rust.yml/badge.svg)](https://github.com/sokolpezinok/yaroc/actions/workflows/rust.yml)
[![TypeScript](https://github.com/sokolpezinok/yaroc/actions/workflows/typescript.yaml/badge.svg)](https://github.com/sokolpezinok/yaroc/actions/workflows/typescript.yaml)

It's as if [ROC](https://roc.olresultat.se) and [jSh.radio](http://radio.jsh.de) had a baby.

# Features

* **Very low latency, very low bandwidth**: Wi-Fi or LTE/LTE-M can achieve latencies as low as 100–200ms. Bandwidth usage under 1 MB per day allows the use of cheap IoT SIM cards. Uses Protobuf for data serialization to minimize packet size.
* **Support for multiple physical layers**: NB-IoT, LTE-M, Radio (LoRa), LTE, Wi-Fi, LAN. Also supports BLE and USB for short-range communication.
* **Radio mesh**: Seamless integration with **Meshtastic** allows for LoRa-based mesh networks. Data travels across multiple nodes to reach a gateway, which can then bridge the data to the internet or directly to orienteering software (MeOs, etc.).
* **Simple integration via USB** recognizable by most orienteering software. Plug an ethernet cable into a Raspberry Pi in the finish area, connect it via USB cable to a computer and you are done!
* **Broad hardware compatibility**: Runs on everything from Linux machines (Raspberry Pi, PC), Windows, to specialized microcontrollers like the nRF52840.
* **Reliability**: Features built-in retries, exponential backoff, and buffering to ensure no punch is lost during network outages.
* **Multiple output protocols**: Integration with ROC, SIRAP, MQTT, and MeOS (MOP) protocols.
* **Generator of fake SportIdent punches**: Very useful for basic testing or for load testing.
* **Open-source**


# How It Works

```mermaid
%%{init: {'flowchart': {'nodeSpacing': 35, 'rankSpacing': 40, 'padding': 18, 'htmlLabels': true}}}%%
flowchart LR
    ctrl["<b>Online / Radio Control</b>"]
    net["<b>Transport</b><br/>Cellular network · LoRa (radio) mesh"]
    finish["<b>Finish Area</b><br/>Raspberry Pi · Orienteerfeed.com connector"]
    timing["<b>Timing Software</b><br/>MeOS · QuickEvent · OLA<br/>USB · ROC · SIRAP"]

    ctrl --> net --> finish --> timing
```

1. **In the forest**: A SportIdent SRR sensor reads runner punches and sends them over cellular (RAK Link.One or Raspberry Pi`) or LoRa radio (Meshtastic).
2. **In transit**: Cellular units publish punches over MQTT; LoRa units hop across the Meshtastic mesh to either a finish-area LoRa HAT/USB node or a phone/gateway bridging to MQTT.
3. **At the finish**: `yarocd` collects punches from MQTT, USB, or `meshtasticd`, and forwards punches to your timing software over USB serial, ROC and SIRAP.


# Etymology

YAROC is pronounced phonetically as **"jarok"** (/'jarɔk/), which is the Slovak word for a small ditch or minor water channel. 

Reflecting this name, the project's logo is based on the orienteering ISOM map symbol **[306 Minor/seasonal water channel](https://omapwiki.orienteering.sport/symbols/306-minor-seasonal-water-channel/)**.

# Hardware Recommendations

> [!WARNING]
> The detailed [Hardware Recommendations](docs/hardware.md) guide is still incomplete and a work in progress. Progress and remaining items are tracked in [issue #62](https://github.com/sokolpezinok/yaroc/issues/62).

Here is a short list of recommended setups:

* **Finish Area, running `yarocd`**: [Raspberry Pi](https://rpishop.cz/) with a [Waveshare 2.66inch e-Paper Module](https://www.waveshare.com/2.66inch-e-paper-module.htm?srsltid=AfmBOoomFRnIrLDNmAqFSNwTLLluj7piMe67DC6wXiycHHUCPPDH4UsE) and a [Waveshare CP2102 USB UART Board (Type A)](https://www.waveshare.com/cp2102-usb-uart-board-type-a.htm) to display status and receive punches via USB (directly to MeOS, QuickEvent, etc.). Optionally, include a [RAK6421 Raspberry Pi HAT](https://store.rakwireless.com/products/wisblock-adapter-board-raspberry-pi-rak6421) + [RAK13300](https://store.rakwireless.com/products/rak13300-wisblock-lpwan) to listen to Meshtastic punches directly in `yarocd`.
* **Online Controls (NB-IoT/LTE-M variant), running YAROC nRF52840 firmware**: [RAK Link.One](https://store.rakwireless.com/products/link-one-lte-m-nb-iot-lorawan-device-based-on-nrf52840-sx1262-and-bg77-arduino-ide-compatible?variant=42659406446790) (EU868 for Europe, US915 for the US; or the variant matching your region) with Unify Enclosure, and a SportIdent SRR sensor connected to the RAK19007 base board UART pins. We recommend using a hybrid LTE-M / NB-IoT SIM card if available. Flashing is done directly over USB (no debug probe required).
* **Online Controls (LTE/USB Modem or NB-IoT HAT), running `send-punch`**: [Raspberry Pi](https://rpishop.cz/raspberry-pi-2b/5584-recyberry-raspberry-pi-2-model-b-1gb-ram-v11.html) with a USB modem (e.g. Huawei E3372) or a [SIM7020 NB-IoT](https://www.waveshare.com/sim7020e-nb-iot-hat.htm) modem. SportIdent USB SRR dongle in the USB port. We recommend using Raspberry Pi Model 2 (doesn't have Wi-Fi) or Model 3 (has Wi-Fi). Higher models 4 and 5 are unnecessarily power-hungry.
* **Radio Controls (LoRa / radio), running Meshtastic**: [RAK4631 + RAK19007 (Meshtastic Starter Kit)](https://store.rakwireless.com/products/wisblock-meshtastic-starter-kit) (EU868 for Europe, US915 for the US; or the variant matching your region) inside a [Unify Enclosure 100x75x38mm with solar panel](https://store.rakwireless.com/products/unify-enclosure-ip65-100x75x38-solar?variant=42533523587270), with a SportIdent SRR sensor connected to the RAK19007 base board UART pins. Optionally, include a [RAK12500 GPS module](https://store.rakwireless.com/products/rak12500-wisblock-gnss-location-module) for LoRa signal testing before the competition.


# Status Matrix

The tables below summarize the maturity and field-testing status of different components, input sources, and output clients across the YAROC ecosystem.

### Core Executables & Firmware

| Component / Platform | Status | Notes |
| :--- | :---: | :--- |
| **`send-punch` (Raspberry Pi)** | 🟢 Stable | Highly tested in the field over 2+ seasons with SIM7020 & SRR dongles. Tested less with USB modems, but they work, too. |
| **nRF52840 Firmware (Cellular)** | 🟢 Stable | Very stable with LTE-M and NB-IoT networks; field-tested over 1.5+ seasons. |
| **nRF52840 Flash Logging & `yaroc` CLI** | 🟡 Beta | Logging punches to internal flash and dumping via `yaroc` CLI is new. Flash format & USB protocol subject to change. |
| **`yarocd` Daemon** | 🟢 Stable | Core daemon and event processing are well tested over 2+ seasons. |

### Input Sources

| Input Source | Supported In | Status | Notes |
| :--- | :--- | :---: | :--- |
| **SportIdent USB / SRR** | `send-punch` | 🟢 Stable | Main physical punch receiver; highly tested over 2+ seasons. |
| **MQTT Broker** | `yarocd` | 🟢 Stable | Receives punches bridged from remote units or Meshtastic; well tested over 2+ seasons. |
| **Meshtastic (USB)** | `yarocd`, `send-punch` | 🟢 Stable | Direct USB connection to a Meshtastic node; well tested over 1.5+ seasons. |
| **Meshtastic (TCP)** | `yarocd`, `send-punch` | 🟡 Beta | Network TCP connection to `meshtasticd` is a new feature and not well tested yet. |

### Output Clients

| Output / Client | Supported In | Status | Notes |
| :--- | :--- | :---: | :--- |
| **ROC Client** | `yarocd`, `send-punch` | 🟢 Stable | Sends punches to ROC online service; well tested over 2+ seasons. |
| **MQTT Client** | `send-punch`, nRF52840 | 🟢 Stable | Publishes punches to MQTT brokers using SIM7020 or Quectel BG77 modems. Well tested over 2+ seasons. |
| **Serial / USB Output** | `yarocd` | 🟢 Stable | Outputs punches to timing software (MeOS, QuickEvent, etc.) via USB UART. |
| **SIRAP Output** | `yarocd` | 🟡 Beta | Implemented SIRAP client protocol; not well tested, use with caution. |
| **MeOS (MOP) Output** | `yarocd` | 🟡 Beta | Publishes splits using the MeOS Online Protocol (MOP); under active testing. |


# Installation on a Raspberry Pi or a PC

Install the `yaroc` package from PyPI, which provides the `send-punch`, `yarocd`, and `yaroc` commands. We recommend using [uv](https://docs.astral.sh/uv/getting-started/installation/) for easy installation:

```sh
uv tool install yaroc
```

If you are using a Raspberry Pi with a Waveshare e-paper display, install with the `display` extra (which also includes `rpi` dependencies). If you only need GPIO support without a display (e.g. CPU temperature monitoring, modem reset), include the `rpi` extra:

```sh
uv tool install "yaroc[display]"
# or for headless with GPIO only:
uv tool install "yaroc[rpi]"
```

> [!TIP]
> On 32-bit Raspberry Pi OS (`armhf` / `armv7l` / `armv6l`), add **piwheels** when installing with `uv` so dependencies like `pillow` and `RPi.GPIO` use prebuilt wheels instead of compiling from source (`pip` on Raspberry Pi OS already configures piwheels automatically):
>
> ```sh
> uv tool install "yaroc[display]" \
>   --extra-index-url https://www.piwheels.org/simple \
>   --index-strategy unsafe-best-match
> ```

To install a beta version, use the `--pre` flag:

```sh
uv tool install --pre yaroc
```

Alternatively, you can use `pip` within a virtual environment:

```sh
python -m venv .venv
source .venv/bin/activate  # On Windows use `.venv\Scripts\activate`
pip install yaroc
# or for beta versions:
pip install --pre yaroc
```

## Prebuilt Raspberry Pi image

Prebuilt Raspberry Pi OS images with `yaroc[display]`, `meshtasticd`, SPI/I2C/UART enabled, and systemd services pre-installed are attached to [GitHub Releases](https://github.com/sokolpezinok/yaroc/releases):

- **`yaroc-raspios-arm64-<version>.img.xz`**: Raspberry Pi 3, 4, Zero 2 W (64-bit)
- **`yaroc-raspios-armhf-<version>.img.xz`**: Raspberry Pi 2 (32-bit, ARMv7+)

Flash the image to a microSD card (4 GiB or larger) using Raspberry Pi Imager or `dd`. If using Raspberry Pi Imager's OS customization, **keep the username as `pi`**—the preinstalled tools, sample configs (`/home/pi/.config/yaroc/`), and systemd services expect user `pi`.

> [!WARNING]
> SSH is enabled by default with user `pi` and password `yaroc`. Change the `pi` password (`passwd`) before connecting the Pi to a shared race network.

All YAROC services are disabled by default. After editing `/home/pi/.config/yaroc/yarocd.toml` or `/home/pi/.config/yaroc/send-punch.toml`, enable the service(s) for your unit:

```sh
sudo systemctl enable --now yarocd        # finish-area unit
# or:
sudo systemctl enable --now send-punch    # online control unit
# optional, if using a RAK6421 + RAK13300 LoRa HAT in slot 2:
sudo systemctl enable --now meshtasticd
```

# Installation on RAK devices

## RAK Link.One NB-IoT/LTE-M

### First-time installation (no debug probe required)

A factory RAK Link.One ships with the Adafruit UF2 bootloader and Nordic SoftDevice S140 v6.1.1. The one-step `.uf2` installer replaces those with SoftDevice S140 v7.3.0, the YAROC DFU bootloader, and the YAROC firmware in a single drag-and-drop step.

> [!NOTE]
> The `.uf2` installer bundles Nordic Semiconductor's SoftDevice S140 v7.3.0 binary, redistributed under Nordic's 5-clause SoftDevice license.

1. Download `yaroc-nrf52840-installer-X.Y.Z.uf2` from [GitHub Releases](https://github.com/sokolpezinok/yaroc/releases).
2. Connect the Link.One to your computer via USB and quickly **double-tap the Reset button**. A USB drive named `RAK4631` should appear.
3. Copy `yaroc-nrf52840-installer-X.Y.Z.uf2` onto the `RAK4631` drive (and run `sync` on Linux).
4. Wait ~10 seconds without unplugging USB: the drive unmounts, the **blue LED** stays solid on while flashing, then the LEDs turn off and the board reboots into YAROC firmware.

> [!WARNING]
> Do not unplug USB while the blue LED is solid on during first-time installation. If flashing is interrupted while updating the SoftDevice/bootloader, a debug probe is required to recover the board. If both green and blue LEDs blink rapidly, flash verification failed.

5. Refer to [Send punches using RAK Wireless Link.One](#send-punches-using-rak-wireless-linkone) to configure the device's network and MQTT parameters.

### Updating firmware over USB DFU

Once the YAROC bootloader is installed, future firmware updates can be flashed via **WebDFU** in a browser or with `dfu-util`. Both options detach into the bootloader automatically, swap the image, and roll back automatically on startup crash/hang.

#### Prerequisites

- Download `yaroc-nrf52840-X.Y.Z.bin` from [GitHub Releases](https://github.com/sokolpezinok/yaroc/releases).
- **Linux**: add a `udev` rule so your browser and `dfu-util` can access the device without `sudo`:
  ```sh
  echo 'SUBSYSTEM=="usb", ATTR{idVendor}=="c0de", ATTR{idProduct}=="cafe", MODE="0666"' | sudo tee /etc/udev/rules.d/70-yaroc-dfu.rules
  sudo udevadm control --reload-rules && sudo udevadm trigger
  ```
- **Windows**: Windows 10/11 automatically binds the WinUSB driver via MS OS 2.0 descriptors—no manual Zadig setup is required.

#### Option 1: Browser (WebDFU)

Using a Chromium-based browser (Chrome, Edge, Brave), open [WebDFU](https://devanlai.github.io/webdfu/dfu-util/):

1. Optionally enter `0xc0de` as the Vendor ID, click **Connect**, and select **Yaroc USB Serial**.
2. Click **Detach DFU** to reboot the board into bootloader mode (both green and blue LEDs stay solid on).
3. Click **Connect** again and select **Yaroc DFU Bootloader**.
4. Choose `yaroc-nrf52840-X.Y.Z.bin` and click **Download**.

#### Option 2: Command line (`dfu-util`)

1. Install `dfu-util`:
   - **Linux**: install via your package manager (e.g., `sudo apt install dfu-util`).
   - **Windows**: run `winget install dfu-util.dfu-util` (or download from [dfu-util.sourceforge.net](https://dfu-util.sourceforge.net/)).
2. Flash the new firmware while the device is running:
   ```sh
   dfu-util -d c0de:cafe -a 0 -D yaroc-nrf52840-X.Y.Z.bin
   ```

> [!TIP]
> You can also force the board into DFU mode manually by quickly **double-tapping the Reset button** (both green and blue LEDs stay solid on). A single Reset tap exits back to the application.

### Flashing and logs with a debug probe (optional)

For development, viewing RTT logs, or recovering a board, connect a [RAKDAP1 debug probe](https://store.rakwireless.com/products/daplink-tool) following [the official docs](https://docs.rakwireless.com/product-categories/accessories/rakdap1/quickstart/) and install `probe-rs`:

1. Install `probe-rs`:
   - **Linux**:
     ```sh
     curl --proto '=https' --tlsv1.2 -LsSf https://github.com/probe-rs/probe-rs/releases/latest/download/probe-rs-tools-installer.sh | sh
     sudo curl -L https://probe.rs/files/69-probe-rs.rules -o /etc/udev/rules.d/69-probe-rs.rules
     sudo udevadm control --reload-rules && sudo udevadm trigger
     ```
   - **Windows (PowerShell)**:
     ```powershell
     irm https://github.com/probe-rs/probe-rs/releases/latest/download/probe-rs-tools-installer.ps1 | iex
     ```
   - Or via Cargo: `cargo install probe-rs-tools --locked`

2. Download `yaroc-nrf52840-X.Y.Z.hex`, `yaroc-nrf52840-X.Y.Z.elf`, and (if needed) `yaroc-nrf52840-bootloader-X.Y.Z.hex` from [GitHub Releases](https://github.com/sokolpezinok/yaroc/releases).

3. Flash the firmware (substitute `X.Y.Z` with the actual version):
   ```sh
   probe-rs download --verify --binary-format hex --chip nRF52840_xxAA yaroc-nrf52840-X.Y.Z.hex
   ```

4. View RTT logs from the running MCU:
   ```sh
   probe-rs attach yaroc-nrf52840-X.Y.Z.elf --chip nRF52840_xxAA
   ```

## LoRa / Meshtastic
> [!NOTE]
> Meshtastic runs on many devices other than RAK Wireless; see [the official list](https://meshtastic.org/docs/hardware/devices/) for all supported hardware.

Follow the [official documentation for nRF52](https://meshtastic.org/docs/getting-started/flashing-firmware/nrf52/).


# Usage

## Configuration Files Location

By default, YAROC commands (`send-punch`, `yarocd` and `yaroc`) search for their respective configuration files (`send-punch.toml`, `yarocd.toml` and `nrf52840.toml`) in the following locations, in order:

1. **Current Working Directory (pwd)**: The local folder where the command is executed.
2. **Platform Configuration Directory**:
   - **Linux**: Checks `$XDG_CONFIG_HOME/yaroc/` if the environment variable is set, falling back to `~/.config/yaroc/`.
   - **Windows**: Checks `%APPDATA%\yaroc\` (Roaming Application Data), falling back to `%USERPROFILE%\.config\yaroc\`.

## Send punches using RAK Wireless Link.One

When running the nRF52840 firmware on a RAK Link.One device, you can configure device settings, erase flash storage, and dump device logs using the `yaroc` command-line tool.

The `yaroc` command (installed automatically as part of the `yaroc` package) uses subcommands to interact with the device over USB serial.

### Configuration File (`nrf52840.toml`)

A template configuration is available at [conf/nrf52840.toml.example](https://github.com/sokolpezinok/yaroc/blob/master/conf/nrf52840.toml.example). Here is an example:

```toml
minicallhome_interval = 30           # Mini-call-home status interval in seconds
# srr_rx_pin = "scl"                 # SRR UART RX pin on RAK19007: "scl" (default), "sda", or "ain1"

[modem]
apn = "internet.iot"   # The APN of your SIM card
rat = "NB-IoT"         # Radio Access Technology: "NB-IoT", "LTE-M", or "both"
# rat = "LTE-M"
# rat = "nbiot"        # Dashes are ignored and capitalization does not matter

[modem.bands]
ltem = [3, 8, 20]            # LTE-M frequency bands
nbiot = [3, 8, 20]           # NB-IoT frequency bands

# Optional MQTT configuration (if omitted, default broker `broker.emqx.io` is used)
[mqtt]
url = "mqtt.example.com"
port = 1883
# username = "username"              # Optional MQTT username
# password = "password"              # Optional MQTT password
packet_timeout = 35                  # Packet transmission timeout in seconds
```

> [!WARNING]
> The default `broker.emqx.io` broker is a shared public server—anyone can read or publish on `yar/...` topics. For real competitions, use your own MQTT broker with `username` and `password`.

### Running the `yaroc` command

Connect the RAK Link.One board to your computer via USB and run one of the subcommands. When a single YAROC device is plugged in, the serial port is auto-detected; pass `--port` (or `-p`) when multiple devices are connected or if auto-detection doesn't match your port:

#### 1. Erase internal flash (`erase-flash` or `erase`)
Erase internal flash storage on the device. This might be necessary after or before a firmware update (for example, if the flash format changes):

```sh
yaroc erase-flash
```

#### 2. Check device status (`node-info` or `info`)
Show MAC address, firmware versions, cellular/MQTT connection state, signal strength, battery voltage, CPU temperature, and uptime:

```sh
yaroc node-info
# Or specify the serial port explicitly:
yaroc -p /dev/ttyACM0 info
```

#### 3. Configure device (`configure` or `config`)
Transmit modem, MQTT, and device parameters from a configuration file (defaults to `nrf52840.toml` in current directory or config path):

```sh
yaroc configure
# Or specify a custom config file path and serial port:
yaroc -p /dev/ttyACM0 configure --config /path/to/custom-config.toml
```

#### 4. Export current configuration (`export-config`)
Read the configuration currently stored in flash and print it as TOML:

```sh
yaroc export-config > nrf52840.toml
```

#### 5. Dump logs (`dump-logs` or `dump`)
Fetch and print device logs:

```sh
# Dump MiniCallHome status logs as CSV
yaroc dump-logs mch

# Dump MiniCallHome logs and geotag them with a GPX track file
yaroc dump-logs mch --gpx track.gpx

# Dump modem (AT command) logs
yaroc dump-logs modem

# Dump punch logs as CSV
yaroc dump-logs punches
```

For more details on available subcommands and options, run `yaroc --help`, `yaroc --version`, or `yaroc <subcommand> --help`.

## Send punches using LoRa radio

Follow the official [Meshtastic documentation](https://meshtastic.org/docs/introduction/):

1. [Flash firmware](https://meshtastic.org/docs/getting-started/flashing-firmware)
2. [Configure the radio](https://meshtastic.org/docs/configuration/radio/). We recommend using a **private encrypted channel** to avoid unnecessary traffic on public meshes. The following shows configuration using the `meshtastic` CLI utility but you can configure the same parameters using [phone apps or the web client](https://meshtastic.org/docs/getting-started/initial-config/).

    1. Choose your region, e.g. `EU_868` (for Europe) or `US` (for the US). We recommend using the Long Fast setting, it has the best range to bandwidth ratio for orienteering, i.e. 300 to 400 meters in the forest and able to transmit a couple hundred punches per hour. See [the docs](https://meshtastic.org/docs/overview/radio-settings/) for more radio settings.
       ```sh
       meshtastic --set lora.region EU_868 --set lora.modem_preset LONG_FAST  # or --set lora.region US
       ```
    2. Use the [client role](https://meshtastic.org/docs/configuration/radio/device/#role-comparison) and the [LOCAL_ONLY rebroadcast mode](https://meshtastic.org/docs/configuration/radio/device/#rebroadcast-mode):
       ```sh
       meshtastic --set device.role CLIENT --set device.rebroadcast_mode LOCAL_ONLY
       ```
     
    3. Set name and password for the primary channel (index 0), e.g. using your club name or official abbreviation:
       ```sh
       meshtastic --ch-index 0 --ch-set name ClubName --ch-set psk base64:your_password_....
       ```

    4. Add a channel named `serial`, it'll be used to transport punches through LoRa. Set **Uplink Enabled** to `true` for the `serial` channel (and any other channel you want to bridge). The following will add such a channel at index 1:

       ```sh
       meshtastic --ch-index 1 --ch-set name serial --ch-set uplink_enabled true
       ```

    5. Set **Ok to MQTT** to `true` in the LoRa configuration to allow your packets to be bridged by MQTT:

       ```sh
       meshtastic --set lora.config_ok_to_mqtt true
       ```

    6. Enable device telemetry (every 5 minutes) to monitor mesh health and battery status:
       ```sh
       meshtastic --set telemetry.device_telemetry_enabled true --set telemetry.device_update_interval 300
       ```

> [!WARNING]
> This is not a bug, but a "feature" of some Meshtastic versions: the telemetry interval is scaled down to 60% for small meshes, so an interval of 5 minutes becomes 3 minutes in reality. To achieve a 5-minute update interval, set it to `500` instead of `300` (see [issue #8619](https://github.com/meshtastic/firmware/issues/8619)).

3. Attach SportIdent's SRR module to a UART pin—see [Hardware Recommendations: Meshtastic Radio Control](docs/hardware.md#3-rak4631--rak19007--meshtastic-radio-control-lora) for wiring details—and configure it using the instructions below.

4. Gateway/MQTT configuration: If you want to forward Meshtastic packets over the internet, at least one node in the mesh needs to be connected to the internet (usually via phone using Bluetooth) to bridge the packets to MQTT.
    1. [Enable MQTT](https://meshtastic.org/docs/configuration/module/mqtt/) in the Meshtastic settings, set the broker URL and root topic to `yar`.

       ```sh
       meshtastic --set mqtt.enabled true --set mqtt.root yar \
                  --set mqtt.proxy_to_client_enabled true --set mqtt.encryption_enabled false
       ```
    2. Set the **MQTT server** to the one you use in `yarocd.toml` (e.g., `broker.emqx.io`) and the same username and password. Or set it to empty, if not used.

       ```sh
       meshtastic --set mqtt.address broker.emqx.io --set mqtt.username "" --set mqtt.password ""
       ```
    3. Enable uplink from the main channel, in order to monitor the device fleet for battery status, signal strength, etc.
       ```sh
       meshtastic --ch-index 0 --ch-set uplink_enabled true
       ```


### Configure Meshtastic UART

To forward SportIdent's SRR punches over LoRa, we need to configure Meshtastic to send them over LoRa. First, enable the right serial mode.

```sh
meshtastic --set serial.mode SIMPLE --set serial.enabled true --set serial.baud BAUD_38400 \
           --set serial.timeout 100
```

Next, configure the correct pins based on the device you own.

#### RAK4631
We recommend using UART1: RXD1 (15) and TXD1 (16).

```sh
meshtastic --set serial.rxd 15 --set serial.txd 16
```

You can also use UART0: RXD0 (19) and TXD0 (20).

#### Lilygo T-Beam
We recommend using RXD 13 and TXD 14 for Lilygo T-Beam.

```sh
meshtastic --set serial.rxd 13 --set serial.txd 14
```

## Send punches from Raspberry Pi (or a PC)

First, create a `send-punch.toml` file where you configure punch sources and clients for sending the punches.

```toml
log_level = "info"
# USB sources are enabled by default: SRR dongle, mini-reader or BSM7-USB
# You can disable them using `punch_source.usb.enable = false`

[punch_source.fake] # Source of fake punches, triggered in regular intervals
enable = true
interval = 8

[client.mqtt]
enable = true
broker_url = "broker.emqx.io"
broker_port = 1883
# username = "username"
# password = "password"

[client.sim7020]
# Use the Waveshare SIM7020 NB-IoT HAT (linked in Hardware Recommendations) connected via serial UART
enable = false
port = "/dev/serial0"
# apn = "lpwa.vodafone.com"
# bands = [3, 8, 20]

[meshtastic]
# You can connect a Meshtastic device via USB or TCP and use it as a punch source.
# The meshtastic devices acts as an online gateway for its LoRa mesh.
watch_usb = true  # Defaults to false
# Or connect to meshtasticd over TCP:
# tcp = "127.0.0.1:4403"
# [meshtastic.mac-addresses]
# radio01 = "9e12f8a5"
```

With a config file present, we are able to run `send-punch`:
```sh
send-punch
# Or specify a custom config file path / check version:
send-punch --config /path/to/send-punch.toml
```



## Receive punches

First, create a `yarocd.toml` file where you configure the MAC addresses to receive the punches from, as well as all the clients that should send the punches: ROC, SIRAP, serial, etc.

```toml
log_level = "info"

[display]
# You can use a Waveshare e-ink display to show a status table of all YAROC units.
model = "epd2in66"
# busy_pin = 23  # Set when using the RAK6421 LoRa HAT (avoids GPIO 24 conflict; e.g. 5, 22, 23, or 27)
# ignore = ["radio-gateway"]  # List of device names to ignore on the display

[mqtt]
broker_url = "broker.emqx.io"
# username = joe
# password = mynameisjoe

[mac-addresses]
sim01 = "b827eb78912e"  # YAROC unit with a SIM card
radio1 = "4e18f7a5"     # Meshtastic node (uses a 32-bit ID, which is 8 hex characters)
radio2 = "7bfaf584"

[meshtastic]
main_channel = "spe" # "SPE" is the shortcut for "Sokol Pezinok", our club name. We use it to name things.

# Meshtastic packets are automatically received via MQTT. You can also connect a Meshtastic
# device via USB or TCP. Enable `watch_usb` to turn on USB device monitoring.
# watch_usb = true
# Or connect to meshtasticd over TCP:
# tcp = "127.0.0.1:4403"

[client.roc]
enable = true

[client.roc.override]
# If you don't have a device registered for ROC, you can remap the device MAC address to
# another one. Useful for meshtastic devices, which can't be registered to ROC directly.
radio1 = "b827eba22867"
radio2 = "b827eba22867"

[client.serial]
# Connect a "UART to USB" board to your Raspberry Pi and receive punches directly into
# orienteering software (MeOS, etc.) over USB.
# Each punch is resent after 1 minute and 10 minutes, because the serial interface does not
# acknowledge receiving punches. The times are not yet configurable.
enable = true
port = "/dev/serial0" # Use "/dev/serial0" on Raspberry Pi

[client.sirap]
# Note: SIRAP is not well tested, use with caution
enable = true
ip = "192.168.1.10"
port = 10000
```

With a config file present, we are able to run the YAROC daemon called `yarocd`:
```sh
yarocd
# Or specify a custom config file path / check version:
yarocd --config /path/to/yarocd.toml
```

### Advanced: Listening to multiple MQTT servers

For more advanced setups or redundancy, the `yarocd` daemon can listen to multiple MQTT brokers simultaneously. Instead of a single `[mqtt]` table in `yarocd.toml`, you can define multiple brokers using the TOML array of tables syntax `[[mqtt]]`:

```toml
[[mqtt]]
broker_url = "broker.emqx.io"

[[mqtt]]
broker_url = "another-broker.com"
broker_port = 1883
username = "my_user"
password = "my_password"
```

When configured this way, `yarocd` will establish concurrent connections to all defined brokers.

# Development

See [docs/development.md](docs/development.md) for setting up the Rust toolchain, building the pure Rust crates, flashing the nRF52840 firmware, and developing the Python or TypeScript bindings.

# Other projects

* [ROC](https://roc.olresultat.se)
* [jSh.radio](http://radio.jsh.de)
* [WiRoc](https://wiroc.se)
* [OriLive](https://orilive.live/)
