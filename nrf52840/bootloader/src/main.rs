#![no_std]
#![no_main]

use core::cell::RefCell;
use core::mem::MaybeUninit;

use defmt::info;
use embassy_boot::{
    AlignedBuffer, BlockingFirmwareState, BlockingFirmwareUpdater, BootLoader, BootLoaderConfig,
    FirmwareUpdaterConfig, State,
};
use embassy_boot_nrf::WatchdogFlash;
use embassy_nrf::config::{Config as NrfConfig, HfclkSource};
use embassy_nrf::gpio::{Level, Output, OutputDrive};
use embassy_nrf::nvmc::{Nvmc, PAGE_SIZE};
use embassy_nrf::usb::vbus_detect::HardwareVbusDetect;
use embassy_nrf::usb::{self, Driver};
use embassy_nrf::{Peri, bind_interrupts, peripherals, wdt};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::{NoopRawMutex, ThreadModeRawMutex};
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Timer};
use embassy_usb::{Builder, msos};
use embassy_usb_dfu::consts::DfuAttributes;
use embassy_usb_dfu::{Reset, new_state, usb_dfu};
use static_cell::StaticCell;

use {defmt_rtt as _, panic_probe as _};

#[used]
#[unsafe(link_section = ".uicr_bootloader_start_address")]
pub static BOOTLOADER_START: u32 = 0x000F_7000;

const WDT_TIMEOUT_SECS: u32 = 15;
const WDT_PET_INTERVAL: Duration = Duration::from_secs(WDT_TIMEOUT_SECS as u64 / 3);
const DBL_RESET_MAGIC: u32 = 0x5A11_DF00;
const MSOS_VENDOR_CODE: u8 = 0x01;
const DFU_BOOTLOADER_GUID: &str = "{9F4E2D1C-6B5A-4C3D-8E7F-1A2B3C4D5E6F}";
/// Loop iterations for a ~500 ms double-click window at the default 64 MHz HFINT clock
/// (`cortex_m::asm::delay` takes ~3 cycles per iteration on Cortex-M4).
const DBL_RESET_DELAY_ITERS: u32 = (64_000 * 500) / 3;

/// Retained across nRF52840 pin resets (unlike `POWER.GPREGRET`, which is cleared on pin reset).
#[unsafe(link_section = ".uninit.dbl_reset")]
static mut DBL_RESET_RAM: MaybeUninit<u32> = MaybeUninit::uninit();

fn wdt_config() -> wdt::Config {
    let mut config = wdt::Config::default();
    config.timeout_ticks = 32_768 * WDT_TIMEOUT_SECS;
    config.action_during_sleep = wdt::SleepConfig::Run;
    config.action_during_debug_halt = wdt::HaltConfig::Pause;
    config
}

/// Detects a quick double-tap on the hardware reset button via `POWER.RESETREAS` and
/// an uninitialized RAM marker (`.uninit.dbl_reset`), which is retained across nRF52840
/// pin resets whereas `POWER.GPREGRET` is cleared.
fn check_double_reset(already_entering_dfu: bool) -> bool {
    let power = nrf_pac::POWER;
    let resetreas = power.resetreas().read();
    // Clear latched reset reason bits (write-1-to-clear) so a prior pin reset does not
    // masquerade as a pin reset after a later soft or watchdog reset. Note that this means
    // the application will read `RESETREAS == 0` after boot.
    power.resetreas().write_value(resetreas);

    let marker_ptr = (&raw mut DBL_RESET_RAM).cast::<u32>();
    // SAFETY: Single-threaded bare-metal entry before any tasks/interrupts; volatile access
    // ensures the compiler does not optimize away writes before the delay loop.
    let marker = unsafe { marker_ptr.read_volatile() };
    unsafe { marker_ptr.write_volatile(0) };

    if already_entering_dfu || !resetreas.resetpin() {
        return false;
    }

    if marker == DBL_RESET_MAGIC {
        return true;
    }

    unsafe { marker_ptr.write_volatile(DBL_RESET_MAGIC) };
    cortex_m::asm::delay(DBL_RESET_DELAY_ITERS);
    unsafe { marker_ptr.write_volatile(0) };
    false
}

bind_interrupts!(struct Irqs {
    USBD => usb::InterruptHandler<peripherals::USBD>;
    CLOCK_POWER => usb::vbus_detect::InterruptHandler;
});

type FlashMutex = Mutex<NoopRawMutex, RefCell<WatchdogFlash<Nvmc<'static>>>>;

static FLASH: StaticCell<FlashMutex> = StaticCell::new();
static EXECUTOR: StaticCell<embassy_executor::Executor> = StaticCell::new();
static RESET_SIGNAL: Signal<ThreadModeRawMutex, ()> = Signal::new();

struct ResetDelayed;

impl Reset for ResetDelayed {
    fn sys_reset(&self) {
        RESET_SIGNAL.signal(());
    }
}

unsafe extern "C" {
    static __bootloader_active_start: u32;
}

#[cortex_m_rt::entry]
fn main() -> ! {
    // SAFETY: Stealing NVMC and WDT before conditional `embassy_nrf::init()` avoids touching
    // peripherals on the normal boot path. In the DFU branch, `p.NVMC` is immediately discarded
    // so only `FLASH` accesses NVMC, and `WDT.RR[0]` reload writes are atomic and idempotent on
    // single-core Cortex-M4.
    let nvmc = unsafe { peripherals::NVMC::steal() };
    let wdt = unsafe { peripherals::WDT::steal() };
    let flash = WatchdogFlash::start(Nvmc::new(nvmc), wdt, wdt_config());
    let flash = FLASH.init(Mutex::new(RefCell::new(flash)));
    let boot_config = BootLoaderConfig::from_linkerfile_blocking(flash, flash, flash);

    let mut page_buf = AlignedBuffer([0; PAGE_SIZE]);
    let mut boot = BootLoader::new(boot_config);
    let state = boot.prepare_boot(page_buf.as_mut()).expect("Boot prepare error");

    let active_start_ptr = &raw const __bootloader_active_start;
    let active_start = active_start_ptr as u32;
    let active_present = unsafe { active_start_ptr.read_volatile() != 0xFFFF_FFFF };

    let enter_dfu = state == State::DfuDetach || !active_present;
    let double_reset = check_double_reset(enter_dfu);

    if enter_dfu || double_reset {
        if state == State::DfuDetach {
            // Clear DFU_DETACH_MAGIC so a single reset exits DFU mode back to the app.
            let updater_config = FirmwareUpdaterConfig::from_linkerfile_blocking(flash, flash);
            let mut magic_buf = AlignedBuffer([0; 4]);
            let mut fw_state =
                BlockingFirmwareState::from_config(updater_config, magic_buf.as_mut());
            fw_state.mark_booted().expect("Failed to clear DFU detach state");
        }

        info!(
            "Entering USB DFU bootloader mode (state: {}, double_reset: {})",
            state, double_reset
        );

        let mut config = NrfConfig::default();
        config.hfclk_source = HfclkSource::ExternalXtal;
        let p = embassy_nrf::init(config);
        let _ = p.NVMC;

        // Turn on both green and blue LEDs (active-high) to indicate DFU mode.
        let _green_led = Output::new(p.P1_03, Level::High, OutputDrive::Standard);
        let _blue_led = Output::new(p.P1_04, Level::High, OutputDrive::Standard);

        let (_wdt, [wdt_handle]) =
            wdt::Watchdog::try_new(p.WDT, wdt_config()).expect("Watchdog config mismatch");

        let executor = EXECUTOR.init(embassy_executor::Executor::new());
        executor.run(|spawner| {
            spawner.spawn(watchdog_task(wdt_handle).unwrap());
            spawner.spawn(reset_task().unwrap());
            spawner.spawn(dfu_task(p.USBD, flash).unwrap());
        });
    }

    info!(
        "Booting application at 0x{:08x} (state: {})",
        active_start, state
    );
    unsafe {
        cortex_m::Peripherals::steal().SCB.vtor.write(0);
        embassy_boot_nrf::BootLoader::<PAGE_SIZE>.load(active_start)
    }
}

#[embassy_executor::task]
async fn watchdog_task(mut wdt: wdt::WatchdogHandle) -> ! {
    loop {
        wdt.pet();
        Timer::after(WDT_PET_INTERVAL).await;
    }
}

#[embassy_executor::task]
async fn reset_task() -> ! {
    RESET_SIGNAL.wait().await;
    Timer::after(Duration::from_millis(100)).await;
    cortex_m::peripheral::SCB::sys_reset();
}

#[embassy_executor::task]
async fn dfu_task(usbd: Peri<'static, peripherals::USBD>, flash: &'static FlashMutex) -> ! {
    let updater_config = FirmwareUpdaterConfig::from_linkerfile_blocking(flash, flash);
    let mut magic_buf = AlignedBuffer([0; 4]);
    let updater = BlockingFirmwareUpdater::new(updater_config, magic_buf.as_mut());

    let driver = Driver::new(usbd, Irqs, HardwareVbusDetect::new(Irqs));
    let mut usb_config = embassy_usb::Config::new(0xc0de, 0xcafe);
    usb_config.composite_with_iads = false;
    usb_config.device_class = 0x00;
    usb_config.device_sub_class = 0x00;
    usb_config.device_protocol = 0x00;
    usb_config.device_release = 0x0021;
    usb_config.manufacturer = Some("Sokol Pezinok");
    usb_config.product = Some("Yaroc DFU Bootloader");

    let mut config_descriptor = [0; 64];
    let mut bos_descriptor = [0; 64];
    let mut msos_descriptor = [0; 256];
    let mut control_buf = [0; PAGE_SIZE];

    let mut dfu_state = new_state::<_, _, _, PAGE_SIZE>(
        updater,
        DfuAttributes::CAN_DOWNLOAD | DfuAttributes::WILL_DETACH,
        ResetDelayed,
    );

    let mut builder = Builder::new(
        driver,
        usb_config,
        &mut config_descriptor,
        &mut bos_descriptor,
        &mut msos_descriptor,
        &mut control_buf,
    );

    builder.msos_descriptor(msos::windows_version::WIN8_1, MSOS_VENDOR_CODE);
    builder.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
    builder.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
        "DeviceInterfaceGUIDs",
        msos::PropertyData::RegMultiSz(&[DFU_BOOTLOADER_GUID]),
    ));

    usb_dfu(&mut builder, &mut dfu_state, |_| {});

    let mut dev = builder.build();
    dev.run().await
}

#[defmt::panic_handler]
fn panic() -> ! {
    cortex_m::asm::udf()
}
