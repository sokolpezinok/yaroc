#![no_std]
#![no_main]

use core::arch::asm;
use core::panic::PanicInfo;
use core::ptr;

use cortex_m_rt::entry;
use nrf_pac::gpio::regs::{Outclr, Outset};
use nrf_pac::gpio::vals::Dir;
use nrf_pac::nvmc::vals::Wen;
use nrf_pac::wdt::regs::Rr;

include!(concat!(env!("OUT_DIR"), "/payloads.rs"));

const PAGE_SIZE: usize = 4096;

const SOFTDEVICE_ADDR: usize = 0x0000_0000;
const APP_ADDR: usize = 0x0002_7000;
const BOOTLOADER_STATE_ADDR: usize = 0x000C_4000;
const DATA_FLASH_ADDR: usize = 0x000C_5000;
const DATA_FLASH_PAGES: usize = 50;
const BOOTLOADER_ADDR: usize = 0x000F_7000;
const MBR_PARAM_ADDR: usize = 0x000F_F000;

const UICR_BASE: usize = 0x1000_1000;
const UICR_WORDS: usize = 195; // 0x1000_1000..0x1000_130C
const UICR_NRFFW0_IDX: usize = 5; // 0x1000_1014
const UICR_NRFFW1_IDX: usize = 6; // 0x1000_1018

const WDT_RR_VALUE: u32 = 0x6E52_4635;

const SCB_AIRCR: *mut u32 = 0xE000_ED0C as *mut u32;
const SCB_AIRCR_SYSRESETREQ: u32 = 0x05FA_0004;

// Active-high status LEDs on RAK Link.One
const LED_GREEN_MASK: u32 = 1 << 3; // P1.03
const LED_BLUE_MASK: u32 = 1 << 4; // P1.04

#[entry]
fn main() -> ! {
    cortex_m::interrupt::disable();

    // Configure P1.03 (Green LED) and P1.04 (Blue LED) as outputs, turn Blue LED on.
    let p1 = nrf_pac::P1;
    p1.dir().write(|w| {
        w.set_pin(3, Dir::Output);
        w.set_pin(4, Dir::Output);
    });
    p1.outclr().write_value(Outclr(LED_GREEN_MASK));
    p1.outset().write_value(Outset(LED_BLUE_MASK));

    // SAFETY: Interrupts are disabled, payloads reside above 0x0007_5000 (untouched until reset),
    // and flash_and_reset runs entirely from RAM with all helpers inlined.
    unsafe {
        flash_and_reset(
            SOFTDEVICE.as_ptr(),
            SOFTDEVICE.len(),
            BOOTLOADER.as_ptr(),
            BOOTLOADER.len(),
            APP.as_ptr(),
            APP.len(),
        );
    }
}

#[inline(always)]
fn dsb() {
    unsafe {
        asm!("dsb sy", options(nostack, preserves_flags));
    }
}

#[inline(always)]
fn isb() {
    unsafe {
        asm!("isb sy", options(nostack, preserves_flags));
    }
}

#[inline(always)]
fn nop() {
    unsafe {
        asm!("nop", options(nomem, nostack, preserves_flags));
    }
}

#[inline(always)]
fn wait_nvmc_ready() {
    while !nrf_pac::NVMC.ready().read().ready() {
        nop();
    }
}

#[inline(always)]
fn pet_wdt() {
    nrf_pac::WDT.rr(0).write_value(Rr(WDT_RR_VALUE));
}

#[inline(always)]
unsafe fn erase_page(page_addr: usize) {
    let nvmc = nrf_pac::NVMC;
    wait_nvmc_ready();
    nvmc.config().write(|w| w.set_wen(Wen::Een));
    dsb();
    isb();
    nvmc.erasepage().write_value(page_addr as u32);
    wait_nvmc_ready();
    nvmc.config().write(|w| w.set_wen(Wen::Ren));
    dsb();
    isb();
    pet_wdt();
}

#[inline(always)]
unsafe fn flash_region(src: *const u8, len: usize, dst: usize) {
    if len == 0 {
        return;
    }

    let pages = len.div_ceil(PAGE_SIZE);
    let mut page = 0usize;
    while page < pages {
        unsafe {
            erase_page(dst + page * PAGE_SIZE);
        }
        page += 1;
    }

    let nvmc = nrf_pac::NVMC;
    wait_nvmc_ready();
    nvmc.config().write(|w| w.set_wen(Wen::Wen));
    dsb();
    isb();

    let mut offset = 0usize;
    let mut words_written = 0usize;
    while offset < len {
        let mut bytes = [0xFFu8; 4];
        let mut i = 0usize;
        while i < 4 && offset + i < len {
            bytes[i] = unsafe { ptr::read_volatile(src.add(offset + i)) };
            i += 1;
        }
        let word = u32::from_le_bytes(bytes);
        if word != 0xFFFF_FFFF {
            unsafe {
                ptr::write_volatile((dst + offset) as *mut u32, word);
            }
            wait_nvmc_ready();
        }
        offset += 4;
        words_written += 1;
        if words_written.is_multiple_of(256) {
            pet_wdt();
        }
    }

    nvmc.config().write(|w| w.set_wen(Wen::Ren));
    dsb();
    isb();
    wait_nvmc_ready();
}

#[inline(always)]
unsafe fn verify_region(src: *const u8, len: usize, dst: usize) -> bool {
    let mut i = 0usize;
    while i < len {
        let expected = unsafe { ptr::read_volatile(src.add(i)) };
        let actual = unsafe { ptr::read_volatile((dst + i) as *const u8) };
        if expected != actual {
            return false;
        }
        i += 1;
        if i.is_multiple_of(1024) {
            pet_wdt();
        }
    }
    true
}

#[inline(always)]
unsafe fn update_uicr() -> bool {
    let cur_nrffw0 = unsafe { ptr::read_volatile((UICR_BASE + UICR_NRFFW0_IDX * 4) as *const u32) };
    let cur_nrffw1 = unsafe { ptr::read_volatile((UICR_BASE + UICR_NRFFW1_IDX * 4) as *const u32) };
    if cur_nrffw0 == BOOTLOADER_ADDR as u32 && cur_nrffw1 == MBR_PARAM_ADDR as u32 {
        return true;
    }

    let mut snapshot = [core::mem::MaybeUninit::<u32>::uninit(); UICR_WORDS];
    let mut idx = 0usize;
    while idx < UICR_WORDS {
        snapshot[idx].write(unsafe { ptr::read_volatile((UICR_BASE + idx * 4) as *const u32) });
        idx += 1;
    }

    snapshot[UICR_NRFFW0_IDX].write(BOOTLOADER_ADDR as u32);
    snapshot[UICR_NRFFW1_IDX].write(MBR_PARAM_ADDR as u32);

    let nvmc = nrf_pac::NVMC;
    wait_nvmc_ready();
    nvmc.config().write(|w| w.set_wen(Wen::Een));
    dsb();
    isb();
    nvmc.eraseuicr().write(|w| w.set_eraseuicr(true));
    wait_nvmc_ready();

    nvmc.config().write(|w| w.set_wen(Wen::Wen));
    dsb();
    isb();

    idx = 0;
    while idx < UICR_WORDS {
        let word = unsafe { snapshot[idx].assume_init() };
        if word != 0xFFFF_FFFF {
            unsafe {
                ptr::write_volatile((UICR_BASE + idx * 4) as *mut u32, word);
            }
            wait_nvmc_ready();
        }
        idx += 1;
        if idx.is_multiple_of(32) {
            pet_wdt();
        }
    }

    nvmc.config().write(|w| w.set_wen(Wen::Ren));
    dsb();
    isb();
    wait_nvmc_ready();

    idx = 0;
    while idx < UICR_WORDS {
        let expected = unsafe { snapshot[idx].assume_init() };
        let actual = unsafe { ptr::read_volatile((UICR_BASE + idx * 4) as *const u32) };
        if actual != expected {
            return false;
        }
        idx += 1;
    }
    true
}

#[inline(always)]
fn error_blink() -> ! {
    let p1 = nrf_pac::P1;
    loop {
        p1.outset()
            .write_value(Outset(LED_GREEN_MASK | LED_BLUE_MASK));
        let mut i = 0u32;
        while i < 400_000 {
            nop();
            i += 1;
        }
        pet_wdt();
        p1.outclr()
            .write_value(Outclr(LED_GREEN_MASK | LED_BLUE_MASK));
        i = 0;
        while i < 400_000 {
            nop();
            i += 1;
        }
        pet_wdt();
    }
}

#[inline(always)]
unsafe fn sys_reset() -> ! {
    dsb();
    unsafe {
        ptr::write_volatile(SCB_AIRCR, SCB_AIRCR_SYSRESETREQ);
    }
    dsb();
    loop {
        nop();
    }
}

#[unsafe(link_section = ".data.ramfunc")]
#[inline(never)]
unsafe fn flash_and_reset(
    sd_ptr: *const u8,
    sd_len: usize,
    bl_ptr: *const u8,
    bl_len: usize,
    app_ptr: *const u8,
    app_len: usize,
) -> ! {
    pet_wdt();

    if sd_len == 0 && bl_len == 0 && app_len == 0 {
        error_blink();
    }

    // 1. S140 v7.3.0 -> 0x0000_0000
    if sd_len > 0 {
        unsafe {
            flash_region(sd_ptr, sd_len, SOFTDEVICE_ADDR);
            if !verify_region(sd_ptr, sd_len, SOFTDEVICE_ADDR) {
                error_blink();
            }
        }
    }

    // 2. App -> 0x0002_7000
    if app_len > 0 {
        unsafe {
            flash_region(app_ptr, app_len, APP_ADDR);
            if !verify_region(app_ptr, app_len, APP_ADDR) {
                error_blink();
            }
        }
    }

    // 3. Bootloader -> 0x000F_7000
    if bl_len > 0 {
        unsafe {
            flash_region(bl_ptr, bl_len, BOOTLOADER_ADDR);
            if !verify_region(bl_ptr, bl_len, BOOTLOADER_ADDR) {
                error_blink();
            }
        }
    }

    // 4. Preserve factory UICR while updating NRFFW[0]=0x000F_7000, NRFFW[1]=0x000F_F000
    unsafe {
        if !update_uicr() {
            error_blink();
        }
    }

    // 5. Erase BOOTLOADER_STATE (1 page) and DATA_FLASH (50 pages, includes old Adafruit 0x000F_4000..0x000F_7000)
    unsafe {
        erase_page(BOOTLOADER_STATE_ADDR);
        let mut page = 0usize;
        while page < DATA_FLASH_PAGES {
            erase_page(DATA_FLASH_ADDR + page * PAGE_SIZE);
            page += 1;
        }
    }

    // Leave NVMC in read-only mode, turn off LEDs, and reset.
    nrf_pac::NVMC.config().write(|w| w.set_wen(Wen::Ren));
    nrf_pac::P1
        .outclr()
        .write_value(Outclr(LED_GREEN_MASK | LED_BLUE_MASK));
    dsb();
    isb();

    unsafe {
        sys_reset();
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {
        nop();
    }
}
