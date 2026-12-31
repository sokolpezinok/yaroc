# Development Guide

## Rust Toolchain

Install Rust via [rustup](https://rustup.rs/):

- **Linux:**
  ```sh
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
  ```
- **Windows:**
  ```powershell
  winget install rustup
  winget install --id Microsoft.VisualStudio.2022.BuildTools --silent --override "--wait --quiet --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
  ```

The toolchain version is pinned in `rust-toolchain.toml` and selected automatically by Cargo.

## Pure Rust Crates (`common`, `receiver`)

From the repository root:

```sh
cargo check
cargo test
cargo build -p yaroc-common
cargo build -p yaroc-receiver
```

## nRF52840 Firmware

Add the Cortex-M4F target:

```sh
rustup target add thumbv7em-none-eabihf
```

**Hardware:** A [RAKDAP1 debug probe](https://store.rakwireless.com/products/daplink-tool) (or any compatible SWD probe).

**Install `probe-rs`:**

```sh
cargo install probe-rs-tools
```

On Linux, install the `udev` rules so you don't need `sudo`:

```sh
sudo curl -L https://probe.rs/files/69-probe-rs.rules -o /etc/udev/rules.d/69-probe-rs.rules
sudo udevadm control --reload-rules && sudo udevadm trigger
```

**Build, flash, and stream RTT logs:**

```sh
cd nrf52840
DEFMT_LOG=debug cargo run --release
```

## Python Bindings & Maturin

Install dependencies with [uv](https://docs.astral.sh/uv/getting-started/installation/):

```sh
cd python
uv sync --all-groups
```

The Rust extension (`yaroc.rs`, under `python/src/`) is built with [maturin](https://www.maturin.rs/). Running commands via `uv` (e.g. `uv run pytest`) rebuilds it automatically. To install maturin globally or build in editable mode manually:

```sh
uv tool install maturin
cd python
uv run maturin develop -r
```

**Cross-compiling a wheel on Linux (e.g. for ARMv7):**

Install the Rust target and [zig](https://ziglang.org/), then run:

```sh
rustup target add armv7-unknown-linux-gnueabihf
cd python
uv run maturin build -r --target armv7-unknown-linux-gnueabihf --zig --out dist --strip --compatibility pypi --auditwheel skip
```

**Installing a local wheel with `uv tool`:**

`uv tool install` replaces the tool environment to match the exact requirement you pass, so any previously installed extras are removed unless included again. To keep the `display` extra when installing a local wheel:

```sh
uv tool install "yaroc[display] @ file:///path/to/yaroc-<version>-cp311-abi3-linux_armv7l.whl"
```

## TypeScript / Node.js Bindings

Published to npm as [`@lukasp47/yaroc`](https://www.npmjs.com/package/@lukasp47/yaroc) and built with [NAPI-RS](https://napi.rs/). See [typescript/README.md](../typescript/README.md) for usage and API details:

```sh
cd typescript
npm install
npm run mqtt_example
```
