use defmt::{error, info};
use embassy_executor::Spawner;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Timer};
use embassy_usb::class::cdc_acm::{CdcAcmClass, State};
use embassy_usb::{Builder, UsbDevice, msos};
use embassy_usb_dfu::application::{DfuAttributes, DfuState, Handler, usb_dfu};
use static_cell::StaticCell;

use yaroc_common::RawMutex;
use yaroc_common::usb::{SendPunchUsb, UsbDriver};

use crate::flash::{BootloaderState, NrfFlash};
use crate::send_punch::{Bg77Type, FLASH_MUTEX, SEND_PUNCH_MUTEX};

static DFU_DETACH_SIGNAL: Signal<RawMutex, ()> = Signal::new();

struct DfuRuntimeHandler;

impl Handler for DfuRuntimeHandler {
    fn enter_dfu(&mut self) {
        DFU_DETACH_SIGNAL.signal(());
    }
}

/// The main USB task.
///
/// This task manages the USB device and must be spawned for USB to work.
#[embassy_executor::task]
pub async fn usb_task(mut usb: UsbDevice<'static, UsbDriver>) -> ! {
    usb.run().await
}

static CONFIG_DESCRIPTOR: StaticCell<[u8; 256]> = StaticCell::new();
static BOS_DESCRIPTOR: StaticCell<[u8; 256]> = StaticCell::new();
static CONTROL_BUF: StaticCell<[u8; 128]> = StaticCell::new();
static MSOS_DESCRIPTOR: StaticCell<[u8; 256]> = StaticCell::new();
static MAIN_STATE: StaticCell<State<'static>> = StaticCell::new();
static LOG_STATE: StaticCell<State<'static>> = StaticCell::new();
static DFU_STATE: StaticCell<DfuState<DfuRuntimeHandler>> = StaticCell::new();
const PACKET_LEN: u16 = 64;
const MSOS_VENDOR_CODE: u8 = 0x01;
const DFU_RUNTIME_GUID: &str = "{7C6A5B8E-3D4F-4E2A-9B1C-8A7D6E5F4C3B}";

fn builder(driver: UsbDriver) -> Builder<'static, UsbDriver> {
    // TODO: figure out how to pick vendor and product ID
    let mut config = embassy_usb::Config::new(0xc0de, 0xcafe);
    config.device_release = 0x0020;
    config.manufacturer = Some("Sokol Pezinok");
    config.product = Some("Yaroc USB Serial");

    Builder::new(
        driver,
        config,
        CONFIG_DESCRIPTOR.init([0; _]).as_mut_slice(),
        BOS_DESCRIPTOR.init([0; _]).as_mut_slice(),
        MSOS_DESCRIPTOR.init([0; _]).as_mut_slice(),
        CONTROL_BUF.init([0; _]).as_mut_slice(),
    )
}

/// A wrapper around the USB device and class.
pub struct Usb {
    device: UsbDevice<'static, UsbDriver>,
    class: CdcAcmClass<'static, UsbDriver>,
    log_class: CdcAcmClass<'static, UsbDriver>,
}

impl Usb {
    /// Creates a new `Usb` instance.
    pub fn new(driver: UsbDriver) -> Self {
        let mut builder = builder(driver);
        builder.msos_descriptor(msos::windows_version::WIN8_1, MSOS_VENDOR_CODE);
        let state = MAIN_STATE.init(State::new());
        let logger_state = LOG_STATE.init(State::new());
        let main_class = CdcAcmClass::new(&mut builder, state, PACKET_LEN);
        let log_class = CdcAcmClass::new(&mut builder, logger_state, PACKET_LEN);
        let dfu_state = DFU_STATE.init(DfuState::new(
            DfuRuntimeHandler,
            DfuAttributes::WILL_DETACH,
            Duration::from_millis(1000),
        ));
        usb_dfu(&mut builder, dfu_state, |func| {
            func.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
            func.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
                "DeviceInterfaceGUIDs",
                msos::PropertyData::RegMultiSz(&[DFU_RUNTIME_GUID]),
            ));
        });
        let device = builder.build();

        Self {
            device,
            class: main_class,
            log_class,
        }
    }

    /// Spawns the USB tasks.
    ///
    /// This spawns `usb_task()`, `usb_packet_reader_loop()`, `usb_logger_loop()`, and `dfu_detach_task()`.
    pub fn spawn(
        self,
        spawner: Spawner,
        bootloader_state: BootloaderState<'static>,
        mac_address: heapless::String<12>,
    ) {
        spawner.spawn(usb_task(self.device).expect("Failed to spawn task"));
        spawner.spawn(
            usb_packet_reader_loop(SendPunchUsb::new(
                self.class,
                &SEND_PUNCH_MUTEX,
                &FLASH_MUTEX,
                mac_address,
                crate::VERSION,
            ))
            .expect("Failed to spawn task"),
        );
        spawner.spawn(usb_logger_loop(self.log_class).expect("Failed to spawn task"));
        spawner.spawn(dfu_detach_task(bootloader_state).expect("Failed to spawn task"));
    }
}

const BOOT_CONFIRM_DELAY: Duration = Duration::from_secs(5);
const MARK_BOOTED_RETRIES: usize = 3;

#[embassy_executor::task]
async fn dfu_detach_task(mut bootloader_state: BootloaderState<'static>) -> ! {
    // Wait briefly so all spawned tasks (USB, modem, SAADC, etc.) survive initial startup
    // before committing BOOT_MAGIC and disabling automatic rollback.
    Timer::after(BOOT_CONFIRM_DELAY).await;
    let mut booted = false;
    for attempt in 1..=MARK_BOOTED_RETRIES {
        match bootloader_state.mark_booted().await {
            Ok(()) => {
                booted = true;
                break;
            }
            Err(err) => {
                error!(
                    "Failed to mark firmware as booted (attempt {}/{}): {:?}",
                    attempt, MARK_BOOTED_RETRIES, err
                );
                Timer::after(Duration::from_millis(500)).await;
            }
        }
    }
    if !booted {
        error!("Could not confirm boot state, resetting to allow bootloader recovery...");
        cortex_m::peripheral::SCB::sys_reset();
    }

    DFU_DETACH_SIGNAL.wait().await;
    info!("USB DFU detach requested, resetting into bootloader...");
    if let Err(e) = bootloader_state.mark_dfu().await {
        error!("Failed to mark DFU state: {:?}", e);
    }
    Timer::after(Duration::from_millis(100)).await;
    cortex_m::peripheral::SCB::sys_reset();
}

type SendPunchUsbType = SendPunchUsb<CdcAcmClass<'static, UsbDriver>, Bg77Type, NrfFlash<'static>>;

/// A task that reads packets from the USB and handles them.
#[embassy_executor::task]
async fn usb_packet_reader_loop(usb_packet_reader: SendPunchUsbType) -> ! {
    usb_packet_reader.run().await
}

#[embassy_executor::task]
async fn usb_logger_loop(log_class: CdcAcmClass<'static, UsbDriver>) -> ! {
    embassy_usb_logger::with_class!(1024, log::LevelFilter::Debug, log_class).await
}
