MEMORY {
  /* NOTE 1 K = 1 KiBi = 1024 bytes */
  /* NRF52840 with Softdevice S140 7.3.0 */
  /* Bootloader reserves the last 36K (32K code + 4K MBR params), so 988K of flash is available */
  /* Softdevice S140 reserves 156K flash in the beginning and 31K of RAM. */
  /* The 632K between Softdevice (156K) and DATA_FLASH (788K) is split into: */
  /*   FLASH (Active): 312K, DFU: 316K (Active + 4K), BOOTLOADER_STATE: 4K */
  FLASH : ORIGIN = 0x0 + 156K, LENGTH = 312K
  DFU : ORIGIN = 0x0 + 156K + 312K, LENGTH = 316K
  BOOTLOADER_STATE : ORIGIN = 0x0 + 988K - 200K - 4K, LENGTH = 4K
  DATA_FLASH : ORIGIN = 0x0 + 988K - 200K, LENGTH = 200K
  RAM : ORIGIN = 0x20000000 + 31K, LENGTH = 256K - 31K
}

__bootloader_state_start = ORIGIN(BOOTLOADER_STATE);
__bootloader_state_end = ORIGIN(BOOTLOADER_STATE) + LENGTH(BOOTLOADER_STATE);
__bootloader_active_start = ORIGIN(FLASH);
__bootloader_active_end = ORIGIN(FLASH) + LENGTH(FLASH);
__bootloader_dfu_start = ORIGIN(DFU);
__bootloader_dfu_end = ORIGIN(DFU) + LENGTH(DFU);

SECTIONS {
  PROVIDE(_data_flash_start = ORIGIN(DATA_FLASH));
  PROVIDE(_data_flash_size = LENGTH(DATA_FLASH));
}
