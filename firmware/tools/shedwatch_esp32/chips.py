"""The chips a bundle can be for."""

from dataclasses import dataclass


@dataclass(frozen=True)
class Chip:
    name: str  # as in the manifest and for esptool
    label: str
    chip_id: int  # in the app image header
    bootloader_offset: int
    flash_freq: str  # as the firmware is built, for esptool


CHIPS = {
    "esp32": Chip("esp32", "ESP32", 0, 0x1000, "40m"),
    "esp32s3": Chip("esp32s3", "ESP32-S3", 9, 0x0, "80m"),
}
