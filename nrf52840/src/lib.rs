#![doc = "This crate contains the firmware for the YAROC sport-tracking device, based on the nRF52840 chip."]
#![no_std]
#![no_main]

pub mod ble;
pub mod device;
pub mod flash;
pub mod send_punch;
pub mod si_uart;
pub mod system_info;
pub mod usb;

pub use yaroc_common::error;
type Result<T> = yaroc_common::Result<T>;

/// The crate version injected at compile time from Cargo.toml.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

use defmt_rtt as _;
use panic_probe as _;

#[defmt::panic_handler]
fn panic() -> ! {
    cortex_m::asm::udf()
}

/// Hardfault handler.
///
/// Resets the MCU so the bootloader can recover or roll back a faulty image.
/// When a debug probe is attached, `probe-rs` catches `udf()` via vector catch
/// before entering `HardFault`.
#[cortex_m_rt::exception]
unsafe fn HardFault(_frame: &cortex_m_rt::ExceptionFrame) -> ! {
    cortex_m::peripheral::SCB::sys_reset();
}
