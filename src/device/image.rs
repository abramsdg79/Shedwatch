//! Checks on a firmware image before it is stored or sent: the ESP-IDF app
//! image header and descriptor, read at fixed offsets with every access
//! bounds-checked. The device checks the signature; this only stops files that
//! are obviously not ours.

use serde::Serialize;

/// One OTA slot: the largest image the device accepts (`0x180000`).
pub const MAX_IMAGE_BYTES: usize = 1_572_864;
/// The project name every Shedwatch image carries.
pub const PROJECT_NAME: &str = "shedwatch-esp32";

const IMAGE_MAGIC: u8 = 0xE9;
const DESC_MAGIC: u32 = 0xABCD_5432;
const CHIP_ID_OFFSET: usize = 12;
const DESC_MAGIC_OFFSET: usize = 32;
const VERSION: std::ops::Range<usize> = 48..80;
const PROJECT: std::ops::Range<usize> = 80..112;
const ELF_SHA: std::ops::Range<usize> = 176..208;
/// The shortest input with every field above present.
const MIN_LEN: usize = 208;

/// The chips Shedwatch firmware is made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Chip {
    Esp32,
    Esp32S3,
}

impl Chip {
    pub const ALL: [Chip; 2] = [Chip::Esp32, Chip::Esp32S3];

    /// The chip ID in an image's header.
    pub fn from_id(id: u16) -> Option<Chip> {
        match id {
            0 => Some(Chip::Esp32),
            9 => Some(Chip::Esp32S3),
            _ => None,
        }
    }

    /// The name in a device's status.
    pub fn from_name(name: &str) -> Option<Chip> {
        match name {
            "esp32" => Some(Chip::Esp32),
            "esp32s3" => Some(Chip::Esp32S3),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInfo {
    pub chip: Chip,
    /// Printable ASCII (0x20..=0x7e) only, 1 to 31 bytes.
    pub version: String,
    /// 64 lowercase hex digits: the image's ELF SHA-256.
    pub build_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ImageError {
    #[error("the file is larger than one firmware slot")]
    TooLarge,
    #[error("the file is not an ESP32 firmware image")]
    NotImage,
    #[error("the image is not for an ESP32 or ESP32-S3")]
    WrongChip,
    #[error("the image is not Shedwatch ESP32 firmware")]
    WrongProject,
}

/// The text of a NUL-padded fixed field: up to the first NUL, which must exist.
fn c_field(field: &[u8]) -> Option<&[u8]> {
    let end = field.iter().position(|&b| b == 0)?;
    Some(&field[..end])
}

/// Checks `bytes` and returns the chip, version and build ID. A version that is
/// unterminated, empty or containing any byte outside printable ASCII is
/// `NotImage`: that also rules out control characters and look-alike or
/// direction-changing Unicode (such as U+202E), so nothing odd can reach a
/// terminal or the page.
pub fn inspect(bytes: &[u8]) -> Result<ImageInfo, ImageError> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(ImageError::TooLarge);
    }
    if bytes.len() < MIN_LEN || bytes[0] != IMAGE_MAGIC {
        return Err(ImageError::NotImage);
    }
    let desc = u32::from_le_bytes(bytes[DESC_MAGIC_OFFSET..DESC_MAGIC_OFFSET + 4].try_into().unwrap());
    if desc != DESC_MAGIC {
        return Err(ImageError::NotImage);
    }
    let chip = u16::from_le_bytes(bytes[CHIP_ID_OFFSET..CHIP_ID_OFFSET + 2].try_into().unwrap());
    let chip = Chip::from_id(chip).ok_or(ImageError::WrongChip)?;
    if c_field(&bytes[PROJECT]) != Some(PROJECT_NAME.as_bytes()) {
        return Err(ImageError::WrongProject);
    }
    let version = c_field(&bytes[VERSION])
        .filter(|v| !v.is_empty() && v.iter().all(|b| (0x20..=0x7e).contains(b)))
        .ok_or(ImageError::NotImage)?;
    Ok(ImageInfo {
        chip,
        version: String::from_utf8_lossy(version).into_owned(),
        build_id: bytes[ELF_SHA].iter().map(|b| format!("{b:02x}")).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT: &[u8] = b"shedwatch-esp32";

    /// A minimal valid image: 208 bytes, with the given version and build ID bytes.
    fn image() -> Vec<u8> {
        let mut b = vec![0u8; 208];
        b[0] = 0xE9;
        b[32..36].copy_from_slice(&0xABCD_5432u32.to_le_bytes());
        b[48..48 + 5].copy_from_slice(b"0.1.0");
        b[80..80 + PROJECT.len()].copy_from_slice(PROJECT);
        for (i, x) in b[176..208].iter_mut().enumerate() {
            *x = i as u8 + 1;
        }
        b
    }

    #[test]
    fn valid_image_gives_version_and_build_id() {
        let info = inspect(&image()).unwrap();
        assert_eq!(info.version, "0.1.0");
        assert_eq!(
            info.build_id,
            "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20"
        );
    }

    #[test]
    fn the_chip_is_recorded() {
        assert_eq!(inspect(&image()).unwrap().chip, Chip::Esp32);
        let mut b = image();
        b[12] = 9;
        assert_eq!(inspect(&b).unwrap().chip, Chip::Esp32S3);
        for (chip, name) in [(Chip::Esp32, "esp32"), (Chip::Esp32S3, "esp32s3")] {
            assert_eq!(serde_json::to_value(chip).unwrap(), name);
        }
    }

    #[test]
    fn each_error() {
        let mut b = image();
        b[0] = 0xE8;
        assert_eq!(inspect(&b), Err(ImageError::NotImage));
        let mut b = image();
        b[32] ^= 1;
        assert_eq!(inspect(&b), Err(ImageError::NotImage));
        for id in [2u8, 5, 13] {
            let mut b = image();
            b[12] = id; // S2, C3, C6
            assert_eq!(inspect(&b), Err(ImageError::WrongChip), "{id}");
        }
        assert_eq!(ImageError::WrongChip.to_string(), "the image is not for an ESP32 or ESP32-S3");
        let mut b = image();
        b[13] = 1;
        assert_eq!(inspect(&b), Err(ImageError::WrongChip));
        let mut b = image();
        b[12] = 9;
        b[13] = 1;
        assert_eq!(inspect(&b), Err(ImageError::WrongChip));
        let mut b = image();
        b[80] = b'x';
        assert_eq!(inspect(&b), Err(ImageError::WrongProject));
        let mut b = image();
        b[80 + PROJECT.len()] = b'2'; // "shedwatch-esp322"
        assert_eq!(inspect(&b), Err(ImageError::WrongProject));
    }

    #[test]
    fn project_must_be_terminated_and_exact() {
        let mut b = image();
        b[80..112].fill(b'a');
        b[80..80 + PROJECT.len()].copy_from_slice(PROJECT);
        b[80 + PROJECT.len()..112].fill(b'z'); // unterminated, longer
        assert_eq!(inspect(&b), Err(ImageError::WrongProject));
    }

    #[test]
    fn short_inputs_are_not_images() {
        assert_eq!(inspect(&[]), Err(ImageError::NotImage));
        assert_eq!(inspect(&image()[..207]), Err(ImageError::NotImage));
    }

    #[test]
    fn size_limit() {
        let mut b = image();
        b.resize(MAX_IMAGE_BYTES, 0);
        assert!(inspect(&b).is_ok());
        b.push(0);
        assert_eq!(inspect(&b), Err(ImageError::TooLarge));
        assert_eq!(MAX_IMAGE_BYTES, 1_572_864);
    }

    #[test]
    fn too_large_wins_over_other_faults() {
        assert_eq!(inspect(&vec![0u8; MAX_IMAGE_BYTES + 1]), Err(ImageError::TooLarge));
    }

    #[test]
    fn every_prefix_length_is_safe() {
        let full = image();
        for n in 0..=full.len() {
            let r = inspect(&full[..n]);
            if n < 208 {
                assert_eq!(r, Err(ImageError::NotImage), "length {n}");
            } else {
                assert!(r.is_ok());
            }
        }
        // And garbage of every length.
        for n in 0..300 {
            let junk: Vec<u8> = (0..n).map(|i| (i * 7 + 3) as u8).collect();
            let _ = inspect(&junk);
        }
    }

    #[test]
    fn version_with_control_chars_or_bad_utf8_is_rejected() {
        for bad in [&b"1.\x1b[31m"[..], b"1\n2", b"\xff\xfe", b"1.0\x7f", b"\xc2\x85"] {
            let mut b = image();
            b[48..80].fill(0);
            b[48..48 + bad.len()].copy_from_slice(bad);
            assert_eq!(inspect(&b), Err(ImageError::NotImage), "{bad:?}");
        }
    }

    #[test]
    fn version_must_be_terminated_and_non_empty() {
        let mut b = image();
        b[48..80].fill(b'1');
        assert_eq!(inspect(&b), Err(ImageError::NotImage));
        let mut b = image();
        b[48..80].fill(0);
        assert_eq!(inspect(&b), Err(ImageError::NotImage));
    }

    #[test]
    fn version_of_31_chars_is_fine() {
        let mut b = image();
        b[48..79].fill(b'9');
        b[79] = 0;
        assert_eq!(inspect(&b).unwrap().version, "9".repeat(31));
    }

    #[test]
    fn version_is_printable_ascii_only() {
        // Valid UTF-8 that can still mislead a reader: accents, bidi overrides,
        // zero-width and line separators, non-breaking space.
        for bad in ["1.0-é", "1.0\u{202E}", "\u{202E}0.1", "1\u{200B}0", "1\u{2028}0", "1\u{a0}0", "1.0\u{feff}"] {
            let mut b = image();
            b[48..80].fill(0);
            b[48..48 + bad.len()].copy_from_slice(bad.as_bytes());
            assert_eq!(inspect(&b), Err(ImageError::NotImage), "{bad:?}");
        }
        // Every printable ASCII byte is fine; 0x1f, 0x7f and high bytes are not.
        for c in 0x20u8..=0x7e {
            let mut b = image();
            b[48..80].fill(0);
            b[48] = c;
            assert_eq!(inspect(&b).unwrap().version.as_bytes(), &[c]);
        }
        for c in [0x1fu8, 0x7f, 0x80, 0xff] {
            let mut b = image();
            b[48..80].fill(0);
            b[48] = c;
            assert_eq!(inspect(&b), Err(ImageError::NotImage), "{c:#x}");
        }
    }
}
