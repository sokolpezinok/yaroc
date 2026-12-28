MEMORY
{
  /* NOTE 1 K = 1 KiBi = 1024 bytes */
  /* Entry point placed at Adafruit nRF52840 bootloader's app base (0x00026000) */
  FLASH   : ORIGIN = 0x00026000, LENGTH = 4K
  /* Embedded payloads live below Adafruit bootloader (0x000F4000) and above ACTIVE (0x00075000) */
  PAYLOAD : ORIGIN = 0x00075000, LENGTH = 508K
  /* First 8 bytes of RAM are reserved for the Nordic SoftDevice MBR interrupt forwarding */
  RAM     : ORIGIN = 0x20000008, LENGTH = 256K - 8
}

SECTIONS
{
  .payload : ALIGN(4)
  {
    KEEP(*(.payload .payload.*));
  } > PAYLOAD
}
