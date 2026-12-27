#![no_std]
#![no_main]

use defmt::{error, info};
use embassy_executor::Spawner;
use embassy_nrf::gpio::Output;
use embassy_sync::watch::Receiver;
use embassy_time::{Duration, Instant, Timer};
use heapless::format;
use yaroc_common::{
    RawMutex,
    backoff::{BackoffRetries, PUNCH_QUEUE_SIZE},
    bg77::{
        connection::{CELLULAR_CONNECTION_STATUS, MQTT_CONNECTION_STATUS},
        modem::Bg77,
        modem_manager::ModemConfig,
    },
    flash::Flash,
    mqtt::{MqttClientConfig, MqttConfig},
    send_punch::SendPunch,
};
use yaroc_nrf52840::{
    VERSION,
    device::Device,
    send_punch::{
        Bg77SendPunchFn, FLASH_MUTEX, SEND_PUNCH_MUTEX, backoff_retries_loop, flash_log_task,
        send_punch_event_handler,
    },
    si_uart::read_si_uart,
    system_info::{SoftdeviceTemp, battery_update, minicallhome_loop, sysinfo_update},
};

#[embassy_executor::task(pool_size = 2)]
async fn led_task(mut led: Output<'static>, mut status: Receiver<'static, RawMutex, bool, 1>) -> ! {
    loop {
        let connected = status.try_get().unwrap_or_default();
        let (period_ms, off_ms) = if connected { (3500, 500) } else { (332, 166) };

        let now_ms = Instant::now().as_millis();
        let phase_ms = now_ms % period_ms;
        let (turn_off, delay_ms) = if phase_ms < off_ms {
            (true, off_ms - phase_ms)
        } else {
            (false, period_ms - phase_ms)
        };

        if turn_off {
            led.set_low();
        } else {
            led.set_high();
        }
        Timer::after(Duration::from_millis(delay_ms)).await;
    }
}

/// The main entry point of the application.
#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let device = Device::new().await;
    let Device {
        mut blue_led,
        mut green_led,
        mac_address,
        bg77,
        modem_pin,
        si_uart,
        ble,
        usb,
        saadc,
        mut flash,
        mut bootloader_state,
        watchdog,
        device_config,
    } = device;
    blue_led.set_high();
    green_led.set_high();

    ble.spawn(spawner);
    watchdog.spawn(spawner);

    if let Err(err) = bootloader_state.mark_booted().await {
        error!("Failed to mark firmware as booted: {:?}", err);
    }

    let mut mqtt_config = MqttClientConfig {
        name: format!(24; "nrf52840-{mac_address}").unwrap(),
        mac_address,
        ..Default::default()
    };
    info!(
        "Device initialized: {}, firmware v{}",
        mqtt_config.name.as_str(),
        VERSION
    );

    match flash.read::<MqttConfig>().await {
        Ok(Some(reduced_config)) => {
            mqtt_config.update(reduced_config);
        }
        Ok(None) => {}
        Err(err) => {
            error!("Error while reading MQTT config from flash: {}", err);
        }
    }

    let modem_config = match flash.read::<ModemConfig>().await {
        Ok(config) => config.unwrap_or_default(),
        Err(err) => {
            error!("Error while reading modem config from flash: {}", err);
            let _ = flash
                .write(ModemConfig::default())
                .await
                .inspect_err(|e| error!("Error while writing modem config: {}", e));
            ModemConfig::default()
        }
    };

    usb.spawn(spawner, bootloader_state);
    spawner.spawn(
        minicallhome_loop(device_config.minicallhome_interval).expect("Failed to spawn task"),
    );
    spawner.spawn(read_si_uart(si_uart).expect("Failed to spawn task"));

    let send_punch_fn = Bg77SendPunchFn::new(mqtt_config.packet_timeout);
    let backoff_retries = BackoffRetries::new(
        send_punch_fn,
        Duration::from_secs(10),
        PUNCH_QUEUE_SIZE - 1,
        spawner,
    );
    spawner.spawn(backoff_retries_loop(backoff_retries).expect("Failed to spawn task"));

    let bg77 = Bg77::new(bg77, modem_pin);
    let send_punch = SendPunch::new(bg77, &FLASH_MUTEX, spawner, mqtt_config, modem_config);
    {
        *(FLASH_MUTEX.lock().await) = Some(flash);
        *(SEND_PUNCH_MUTEX.lock().await) = Some(send_punch);
    }
    spawner.spawn(send_punch_event_handler().expect("Failed to spawn task"));
    spawner.spawn(flash_log_task().expect("Failed to spawn task"));

    let temp = SoftdeviceTemp::new(ble);
    spawner.spawn(sysinfo_update(temp).expect("Failed to spawn task"));
    spawner.spawn(battery_update(saadc).expect("Failed to spawn task"));
    info!("All background tasks are running");

    let mqtt_status = MQTT_CONNECTION_STATUS.receiver().expect("Only one watcher of MQTT status");
    let cellular_status = CELLULAR_CONNECTION_STATUS
        .receiver()
        .expect("Only one watcher of cellular status");
    spawner.spawn(led_task(green_led, mqtt_status).expect("Failed to spawn task"));
    spawner.spawn(led_task(blue_led, cellular_status).expect("Failed to spawn task"));
}
