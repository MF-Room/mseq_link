/* The NOR server runs from SRAM: the ROM bootloader writes the image at FLASH's origin, then jumps
   to it. Up to 0x2000_8000 is left to the bootloader, whose own RAM is the first 12 KiB. */
MEMORY
{
  FLASH : ORIGIN = 0x20008000, LENGTH = 64K
  RAM   : ORIGIN = 0x20018000, LENGTH = 224K
}
