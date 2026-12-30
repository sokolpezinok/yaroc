# Hardware Recommendations

> [!WARNING]
> **DRAFT — Work in progress.** This page is an unfinished outline — photos, exact links, wiring details, and notes still need to be filled in and verified before publishing. Tracked in [issue #62](https://github.com/sokolpezinok/yaroc/issues/62).

## 1. Which Setup Should I Choose?

| Use Case | Recommended Setup | Connectivity | Power | Est. Cost (EUR) |
| :--- | :--- | :--- | :--- | :--- |
| **Compact online control** | [RAK Link.One](#2-rak-linkone--cellular-online-control-yaroc-nrf52840) | LTE-M / NB-IoT | LiPo battery | ~165 € (new SRR) / ~125 € (old SRR) |
| **Radio control** | [RAK4631 + RAK19007](#3-rak4631--rak19007--meshtastic-radio-control-lora) | LoRa (Meshtastic) | LiPo battery + solar panel | ~140 € (new SRR) / ~100 € (old SRR) |
| **Finish area / race office** | [Raspberry Pi (`yarocd`)](#4-raspberry-pi--finish-area-unit-yarocd) | Ethernet / Wi-Fi (optional LoRa) | USB (from a computer) | ~65–75 € |
| **Online control** | [Raspberry Pi (`send-punch`)](#5-raspberry-pi--online-control-send-punch--usb-srr-dongle) | LTE or NB-IoT | Power bank | ~150–170 € (new SRR) / ~110–130 € (old SRR) |

*Estimates assume **70 €** for a new SportIdent SRR sensor/dongle or **30 €** when reusing an old SRR dongle, and exclude shipping, SIM cards, and optional add-ons.*

**Why LTE-M and NB-IoT?** Compared to standard LTE, both networks are built for low-data IoT devices and work much better for online controls:

- **Better coverage** in forests and remote terrain (stronger link budget and signal penetration).
- **Much lower power draw**, allowing small LiPo batteries to last all day without a power bank.
- **Lower running cost** with cheap prepaid IoT SIM cards instead of regular mobile data plans (see [Section 7](#7-sim-card-recommendations)).

---

## 2. RAK Link.One — Cellular Online Control (`yaroc-nrf52840`)

**Best for:** Remote, compact, online controls with LTE-M / NB-IoT coverage.

### What you need

- [RAK Link.One](https://store.rakwireless.com/products/link-one-lte-m-nb-iot-lorawan-device-based-on-nrf52840-sx1262-and-bg77-arduino-ide-compatible?variant=42659406446790) (EU868 for Europe, US915 for the US; or the variant matching your region) — order the version with the Unify Enclosure included
- SportIdent SRR sensor (the standalone sensor module, **not** the USB dongle version — see [Section 6](#6-sportident-srr-sensors) for pictures and how to convert a USB dongle)
- Hybrid LTE-M / NB-IoT SIM card, see [Section 7](#7-sim-card-recommendations).
- 3.7 V LiPo battery, size **603450** (6×34×50 mm, ~1200 mAh) with a **`JST-PH 2.0`** connector <!-- TODO: add verified EU shop link with JST-PH 2.0 plug -->
- *Optional:* replacement antenna, e.g. [2J Antennas 2J0B24-C885G (TME)](https://www.tme.eu/sk/details/0b24c885gsma/anteny-gsm/2j-antennas/2j0b24-c885g/)
- *Optional (for development/recovery):* [RAKDAP1 debug probe](https://store.rakwireless.com/products/daplink-tool) ([docs](https://docs.rakwireless.com/product-categories/accessories/rakdap1/quickstart/)). Alternatively, any SWD probe (such as a [Raspberry Pi Debug Probe](https://www.raspberrypi.com/products/debug-probe/)) works.

> [!WARNING]
> Always double-check the **connector type (`JST-PH 2.0`) and wire polarity** before plugging a third-party LiPo battery into a RAK19007 base board — some cells ship with a different plug or reversed polarity, which can damage the board.

### Wiring & assembly

For basic hardware assembly, follow the official RAKwireless documentation: [Link.One (RAK10715) Datasheet](https://docs.rakwireless.com/Product-Categories/WisTrio/RAK10715/Datasheet/) and [Quick Start Guide](https://docs.rakwireless.com/Product-Categories/WisTrio/RAK10715/Quickstart/).

Wire the SRR sensor to the **RAK19007 `J12`** header (**red** to `VDD`, **black** to `GND`, **yellow** to `SCL`) — this is the default configuration of the YAROC firmware. The **green** wire is not used. Alternatively, `nrf52840.toml` also allows setting `srr_rx_pin` to **`"sda"`** (`SDA`) or **`"ain1"`** (`AIN1`).

<!-- TODO: add better photo of assembled board inside enclosure -->
<!-- ![Assembled RAK Link.One inside enclosure](images/link-one-assembled.jpg) -->

<img src="images/link-one-srr-wiring.jpg" alt="SRR wiring to RAK19007 J12 header" width="600">

<!-- TODO: add better photo of closed enclosure and replacement antenna -->
<!-- ![Closed LTE-M / NB-IoT enclosure next to a dev board with the replacement antenna](images/link-one-enclosure-antenna.jpg) -->

### Practical notes

- **Battery life:** 12 to 18 hours, depending on signal strength.
- **SIM card:** A hybrid LTE-M / NB-IoT SIM gives better coverage than NB-IoT-only or LTE-M-only cards. See [Section 7](#7-sim-card-recommendations) for tested providers.
- **Flashing & setup:** See [Installation on RAK devices](../README.md#rak-linkone-nb-iotlte-m) in the README (first-time `.uf2` install, then USB DFU updates).

---

## 3. RAK4631 + RAK19007 — Meshtastic Radio Control (LoRa)

**Best for:** Forest controls without cellular coverage, or hopping punches over LoRa back to a finish gateway.

### What you need

- [RAK4631 + RAK19007 (Meshtastic Starter Kit)](https://store.rakwireless.com/products/wisblock-meshtastic-starter-kit) (EU868 for Europe, US915 for the US; or the variant matching your region)
- [Unify Enclosure 100×75×38 mm with solar panel](https://store.rakwireless.com/products/unify-enclosure-ip65-100x75x38-solar?variant=42533523587270)
- SportIdent SRR sensor (the standalone sensor module, **not** the USB dongle version — see [Section 6](#6-sportident-srr-sensors) for pictures and how to convert a USB dongle)
- 3.7 V LiPo battery, size **603450** (6×34×50 mm, ~1200 mAh) with a **`JST-PH 2.0`** connector <!-- TODO: add verified EU shop link with JST-PH 2.0 plug -->; double-check `JST-PH 2.0` connector and polarity before plugging in
- *Optional:* [RAK12500 GPS module](https://store.rakwireless.com/products/rak12500-wisblock-gnss-location-module) for LoRa signal/range testing before the competition
- *Optional:* [RAK13002 IO module](https://store.rakwireless.com/products/rak13002-wisblock-io-module) ([docs](https://docs.rakwireless.com/Product-Categories/WisBlock/RAK13002/Overview/)) — breaks out `UART0` (pins 19/20) so you can use the GPS module at the same time as the SRR sensor (requires updating `serial.rxd`/`serial.txd` in Meshtastic — see [README](../README.md#rak4631))

### Wiring & assembly

For basic hardware assembly, follow the official RAKwireless documentation: [RAK4631 Datasheet](https://docs.rakwireless.com/Product-Categories/WisBlock/RAK4631/Datasheet/), [RAK4631 Installation Guide](https://docs.rakwireless.com/Product-Categories/WisBlock/RAK4631/Installation/), and [RAK19007 Datasheet](https://docs.rakwireless.com/Product-Categories/WisBlock/RAK19007/Datasheet/).

Wire the SRR sensor using **`J12`** (**red** to `VDD`, **black** to `GND`) and **`J10`** (**yellow** to `TX1`). The **green** wire is not used.

<!-- TODO: add better photo of assembled node in solar enclosure -->
<!-- ![RAK4631 node with optional RAK13002 IO module in solar enclosure](images/rak4631-assembled.jpg) -->

<!-- TODO: add close-up photo of SRR wiring (J12: VDD / GND, J10: TX1) -->
<!-- ![SRR UART1 wiring](images/rak4631-srr-wiring.jpg) -->

<!-- TODO: add photo of optional GPS module mounted for field testing -->
<!-- ![Optional RAK12500 GPS mounted](images/rak4631-gps.jpg) -->

### Practical notes

- **Antenna tips:** The LoRa antenna is internal, so no separate antenna purchase is needed. <!-- TODO: add regional placement/orientation notes -->
- **Battery life:** 30+ hours with a bit of sun (from April to October).
- **Configuration:** See [Send punches using LoRa radio](../README.md#send-punches-using-lora-radio) in the README.

---

## 4. Raspberry Pi — Finish Area Unit (`yarocd`)

**Best for:** Race office / finish tent receiving punches and feeding timing software (MeOS, QuickEvent, etc.).

### What you need

- [Raspberry Pi](https://rpishop.cz/raspberry-pi-3b/896-raspberry-pi-3-model-b-plus-64-bit-1gb-ram.html) (Model 2 or 3 recommended; Models 4 and 5 also work but draw more power)
- *Optional:* [Waveshare 2.66" e-Paper Module](https://www.waveshare.com/2.66inch-e-paper-module.htm) (install with `yaroc[display]`)
- [Waveshare CP2102 USB UART Board (Type A)](https://www.waveshare.com/cp2102-usb-uart-board-type-a.htm)
- microSD card (at least 4 GiB; 8 GiB recommended)
- Powered directly over USB from the readout computer, via the Waveshare USB UART board
- *Optional LoRa gateway add-on:* [RAK6421 Raspberry Pi HAT](https://store.rakwireless.com/products/wisblock-adapter-board-raspberry-pi-rak6421) + [RAK13300](https://store.rakwireless.com/products/rak13300-wisblock-lpwan) to receive LoRa (Meshtastic) punches directly on the Raspberry Pi

### Wiring & assembly

- **e-Paper display:** Follow the [Waveshare 2.66" e-Paper Module wiki](https://www.waveshare.com/wiki/2.66inch_e-Paper_Module) for Raspberry Pi wiring.
- **CP2102 USB UART board:** See the [Waveshare CP2102 USB UART Board (type A) wiki](https://www.waveshare.com/wiki/CP2102_USB_UART_Board_(type_A)). Connect to Raspberry Pi physical pins **4** (`5V`, or pin **2**), **6** (`GND`), **8** (`TXD` → `RXD`), and **10** (`RXD` → `TXD`).
- **Pinout reference:** See [pinout.xyz](https://pinout.xyz/) for the full Raspberry Pi GPIO header layout.

<!-- TODO: add better photo of complete finish unit with e-Paper display -->
<!-- ![Finish area Raspberry Pi unit with e-Paper display](images/rpi-finish-unit.jpg) -->

<img src="images/rpi-finish-wiring.jpg" alt="e-Paper and CP2102 USB UART wiring on Raspberry Pi" width="600">

<img src="images/rpi-rak6421.jpg" alt="Optional RAK6421 and RAK13300 HAT stacked on Raspberry Pi" width="600">

**Using the e-Paper display with the RAK6421 + RAK13300 HAT:**

- Mount the **RAK13300** in **slot 2** so it uses `CE1` (GPIO 7) instead of colliding with the display's `CE0` (GPIO 8).
- Slot 2 uses **GPIO 24** for `Reset`, conflicting with the e-Paper's default `BUSY` pin (**GPIO 24**). Rewire `BUSY` to a free pin such as BCM **`5`** (pin 29), **`22`** (pin 15), **`23`** (pin 16), or **`27`** (pin 13) and set `busy_pin` in `yarocd.toml` (`yarocd` overrides `waveshare-epaper`'s import-time GPIO 24 claim automatically when `busy_pin` is set):

  ```toml
  [display]
  model = "epd2in66"
  busy_pin = 23  # 5, 22, 23, or 27 (or any other free BCM GPIO)
  ```

- If `lgpio` is not installed, `gpiozero` may print a harmless `PinFactoryFallback: Falling back from lgpio` warning at startup.

### Practical notes

- **Networking:** Ethernet is preferred in the finish area; Wi-Fi works as a fallback.
- **Software setup:** See [Installation on a Raspberry Pi or a PC](../README.md#installation-on-a-raspberry-pi-or-a-pc) in the README. If you attach the optional e-paper module, install the `yaroc[display]` extra.

---

## 5. Raspberry Pi — Online Control (`send-punch` + USB SRR Dongle)

**Best for:** Reusing an existing SportIdent USB SRR dongle, **repurposing old ROC units**, or setups needing **two SRR sensors at the same time** (this is the only option that supports it).

### What you need

- [Raspberry Pi](https://rpishop.cz/raspberry-pi-3b/896-raspberry-pi-3-model-b-plus-64-bit-1gb-ram.html) (Model 2 or 3 — a used board or an existing ROC unit's Pi works great)
- SportIdent USB SRR dongle
- Connectivity option (pick one):
  - USB LTE modem (e.g. Huawei E3372), **or**
  - [Waveshare SIM7020 NB-IoT HAT](https://www.waveshare.com/sim7020e-nb-iot-hat.htm)
- 10 Ah power bank
- microSD card (at least 4 GiB; 8 GiB recommended)

### Wiring & assembly

<img src="images/rpi-online-control.jpg" alt="Raspberry Pi online control with USB LTE modem and power bank in weatherproof box" width="460">

### Practical notes

- **Repurposing old ROC units:** You can reuse existing ROC Raspberry Pi setups directly — just swap the SD card (or install `send-punch`) and keep the existing USB SRR dongle and modem.
- **Pi 2 vs Pi 3:** Pi 2 has no Wi-Fi and slightly lower power draw; Pi 3 adds Wi-Fi for easier setup in the field. Models 4 and 5 are unnecessarily power-hungry for this role.
- **SIM7020 vs USB LTE modem:** The SIM7020 HAT is for **NB-IoT** (if you have an IoT SIM card), while USB modems are for standard **LTE**. IoT SIM cards are typically cheaper and offer better signal coverage in remote areas. See [Section 7](#7-sim-card-recommendations) for tested providers.
- **Power banks:** Watch out for power banks that auto-shutoff at low current draw.

---

## 6. SportIdent SRR Sensors

The compact units (RAK Link.One and RAK4631 + RAK19007) require a standalone **SportIdent SRR sensor** module (not the USB dongle). You can either buy one from any SportIdent distributor or make one yourself from an old USB SRR dongle.

<img src="images/srr-module.jpg" alt="SportIdent SRR module for developers (item 11146)" width="360">

*Source: [SPORTident CZ — SRR module for developers (11146)](https://www.sportident.cz/view.php?Page=Detail&Zbozi=40458).*

<!-- TODO: add photo comparing standalone SRR sensor module vs USB SRR dongle -->
<!-- ![SportIdent USB SRR dongle next to standalone SRR sensor module](images/srr-sensor.jpg) -->

### Making an SRR sensor from an old USB SRR dongle

#### What you need

- Old SportIdent USB SRR dongle
- <!-- TODO: list connector/wires/heat-shrink/etc. used for the mod -->

#### Steps

<!-- TODO: add step-by-step teardown and wiring instructions -->
<!-- TODO: add photo of opened USB SRR dongle -->
<!-- ![Opened USB SRR dongle](images/srr-dongle-opened.jpg) -->

<!-- TODO: add close-up photo of soldered UART wires / pinout -->
<!-- ![SRR dongle UART wiring](images/srr-dongle-wiring.jpg) -->

<!-- TODO: add photo of finished sensor ready to connect to a RAK node -->
<!-- ![Finished DIY SRR sensor](images/srr-dongle-finished.jpg) -->

#### Notes

- <!-- TODO: add voltage/baud rate/protection notes (3.3 V vs 5 V, baud 38400, etc.) -->

---

## 7. SIM Card Recommendations

A **hybrid LTE-M / NB-IoT** IoT SIM card generally gives the best coverage across venues and lowest cost for cellular online controls.

Running **5–10 competitions per year** at up to **0.5 MiB each** uses only **2.5–5 MiB/year** per unit — so **monthly SIM fees (not data rates)** dominate the annual cost. Prepaid, no-monthly-fee plans are by far the cheapest option.

| Region | Provider | Verified | Technologies | Est. cost (2.5–5 MiB / year) & notes |
| :--- | :--- | :--- | :--- | :--- |
| **Czech Republic** | [Vodafone IoT Easy Connect](https://www.ioteasyconnect.cz/) | ✅ | NB-IoT / LTE-M | **~45 Kč/year** (prepaid 449 Kč ex. VAT for 1 GB + 250 SMS / 10 years; no monthly fee; Czech IČO required). <!-- TODO: add APN / roaming notes --> |
| **Germany** | [Vodafone Business IoT Easy Connect](https://www.vodafone.de/business/internet-of-things/iot-easy-connect.html) | ✅ | NB-IoT / LTE-M | **~1.30 €/year** (prepaid 12.99 € ex. VAT for 750 MB + 250 SMS / 10 years; no monthly fee; business registration required). <!-- TODO: add APN notes --> |
| **Slovakia** | [Orange Slovakia](https://www.orange.sk/) | ✅ | LTE-M / NB-IoT | **~3–4 €/year** on *IoT Connect* (LTE-M: 0.26 €/mo incl. VAT + 0.25 €/MB, 1.02 € activation) or **~14.76 €/year** on *NB-IoT Smart* (1.23 €/mo incl. VAT, 1.02 € activation). <!-- TODO: add direct link to IoT plans & APN notes --> |
| **United Kingdom** | [InfiSIM](https://www.infisim.com/) | Not verified | NB-IoT / LTE-M (also 4G/5G) | **~£1.30/year** (prepaid £5.00 for 500 MB / 5 years + £1.50 SIM fee, ex. VAT; no monthly fee). |
| **Sweden** | [1NCE](https://1nce.com/) | Not verified | LTE-M / NB-IoT (also 4G) | **~1.20 €/year** (12 € flat for 10 years, 500 MB + 250 SMS). Local carriers (Telia/Tele2) are quote-based B2B plans; check [1NCE's coverage list](https://www.1nce.com/en-eu/1nce-connect/coverage). |
| **Norway** | [1NCE](https://1nce.com/) | Not verified | LTE-M / NB-IoT (also 4G) | **~1.20 €/year** (12 € flat for 10 years, 500 MB + 250 SMS). Local carriers (Telenor/Com4) are quote-based B2B plans; check [1NCE's coverage list](https://www.1nce.com/en-eu/1nce-connect/coverage). |
| **Finland** | [1NCE](https://1nce.com/) | Not verified | LTE-M / NB-IoT (also 4G) | **~1.20 €/year** (12 € flat for 10 years, 500 MB + 250 SMS). Local carriers (Telia/Elisa) require B2B contracts; check [1NCE's coverage list](https://www.1nce.com/en-eu/1nce-connect/coverage). |

> [!NOTE]
> Only the **Czech Republic**, **Germany**, and **Slovakia** entries above have been tested in the field. If you try one of the unverified SIM cards (or another provider in your country), please report back whether you are happy with it so we can update this table.

<!-- TODO: add APN settings, roaming experience, and standard LTE SIM tips for USB modems -->

---

## 8. Shared Field Tips & Accessories

- **External antennas & placement:** Make sure external antennas are **tightly screwed** to the cable or connector, and instruct **control hangers** to check this when deploying controls. Place the unit ideally **right on the control stand**.
- **Race-day spare parts checklist:**
  - Keep **one complete online control** as a backup.
  - Spare RAK modules: **RAK19007** base board, **RAK4631** MCU, and **BG77** modem (for Link.One).
  - Spare **LiPo batteries**.
