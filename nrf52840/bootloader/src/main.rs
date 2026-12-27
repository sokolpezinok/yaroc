#![no_std]
#![no_main]

use core::cell::RefCell;

use defmt::info;
use embassy_boot::{
    AlignedBuffer, BlockingFirmwareUpdater, BootLoader, BootLoaderConfig, FirmwareUpdaterConfig,
    State,
};
use embassy_boot_nrf::WatchdogFlash;
use embassy_nrf::config::{Config as NrfConfig, HfclkSource};
use embassy_nrf::gpio::{Level, Output, OutputDrive};
use embassy_nrf::nvmc::{Nvmc, PAGE_SIZE};
use embassy_nrf::usb::vbus_detect::HardwareVbusDetect;
use embassy_nrf::usb::{self, Driver};
use embassy_nrf::{Peri, bind_interrupts, peripherals, wdt};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_time::{Duration, Timer};
use embassy_usb::Builder;
use embassy_usb_dfu::consts::DfuAttributes;
use embassy_usb_dfu::{ResetImmediate, new_state, usb_dfu};
use static_cell::StaticCell;

use {defmt_rtt as _, panic_probe as _};

#[used]
#[unsafe(link_section = ".uicr_bootloader_start_address")]
pub static BOOTLOADER_START: u32 = 0x000F_4000;

const WDT_TIMEOUT_SECS: u32 = 15;
const WDT_PET_INTERVAL: Duration = Duration::from_secs(WDT_TIMEOUT_SECS as u64 / 3);

fn wdt_config() -> wdt::Config {
    let mut config = wdt::Config::default();
    config.timeout_ticks = 32_768 * WDT_TIMEOUT_SECS;
    config.action_during_sleep = wdt::SleepConfig::Run;
    config.action_during_debug_halt = wdt::HaltConfig::Pause;
    config
}

bind_interrupts!(struct Irqs {
    USBD => usb::InterruptHandler<peripherals::USBD>;
    CLOCK_POWER => usb::vbus_detect::InterruptHandler;
});

type FlashMutex = Mutex<NoopRawMutex, RefCell<WatchdogFlash<Nvmc<'static>>>>;

static FLASH: StaticCell<FlashMutex> = StaticCell::new();
static EXECUTOR: StaticCell<embassy_executor::Executor> = StaticCell::new();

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

    // TODO: Detect double-click on hardware reset button (via POWER.GPREGRET) to manually force DFU mode.
    if state == State::DfuDetach || !active_present {
        info!("Entering USB DFU bootloader mode (state: {})", state);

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
async fn dfu_task(usbd: Peri<'static, peripherals::USBD>, flash: &'static FlashMutex) -> ! {
    let updater_config = FirmwareUpdaterConfig::from_linkerfile_blocking(flash, flash);
    let mut magic_buf = AlignedBuffer([0; 4]);
    let updater = BlockingFirmwareUpdater::new(updater_config, magic_buf.as_mut());

    let driver = Driver::new(usbd, Irqs, HardwareVbusDetect::new(Irqs));
    let mut usb_config = embassy_usb::Config::new(0xc0de, 0xcafe);
    usb_config.manufacturer = Some("Sokol Pezinok");
    usb_config.product = Some("Yaroc DFU Bootloader");

    let mut config_descriptor = [0; 64];
    let mut bos_descriptor = [0; 32];
    let mut msos_descriptor = [0; 64];
    let mut control_buf = [0; PAGE_SIZE];

    let mut dfu_state = new_state::<_, _, _, PAGE_SIZE>(
        updater,
        DfuAttributes::CAN_DOWNLOAD | DfuAttributes::WILL_DETACH,
        ResetImmediate,
    );

    let mut builder = Builder::new(
        driver,
        usb_config,
        &mut config_descriptor,
        &mut bos_descriptor,
        &mut msos_descriptor,
        &mut control_buf,
    );

    usb_dfu(&mut builder, &mut dfu_state, |_| {});

    let mut dev = builder.build();
    dev.run().await
}

#[defmt::panic_handler]
fn panic() -> ! {
    cortex_m::asm::udf()
}
