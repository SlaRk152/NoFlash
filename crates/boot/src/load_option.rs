//! Encoding of `EFI_LOAD_OPTION` (UEFI spec 2.10, section 3.1.3) for a loader
//! on a GPT partition. Pure functions, fully unit-tested.

use noflash_core::{Error, Result};

/// `LOAD_OPTION_ACTIVE`.
pub const LOAD_OPTION_ACTIVE: u32 = 0x0000_0001;

/// The partition a boot entry points at, as UEFI sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardDrive {
    /// 1-based GPT partition number.
    pub partition_number: u32,
    pub start_lba: u64,
    pub size_lba: u64,
    /// GPT unique partition GUID, in on-disk (mixed-endian) byte order.
    pub signature: [u8; 16],
}

/// Parses `{8BE4DF61-93CA-11D2-AA0D-00E098032B8C}` (braces optional) into
/// the on-disk byte order UEFI uses: the first three fields little-endian.
pub fn parse_guid(text: &str) -> Result<[u8; 16]> {
    let bad = || Error::Boot(format!("invalid GUID: {text}"));
    let t = text.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = t.split('-').collect();
    let lens = [8, 4, 4, 4, 12];
    if parts.len() != 5 || parts.iter().zip(lens).any(|(p, l)| p.len() != l) {
        return Err(bad());
    }
    let hex: String = parts.concat();
    let mut raw = [0u8; 16];
    for (i, byte) in raw.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| bad())?;
    }
    let mut out = raw;
    out[0..4].copy_from_slice(&[raw[3], raw[2], raw[1], raw[0]]);
    out[4..6].copy_from_slice(&[raw[5], raw[4]]);
    out[6..8].copy_from_slice(&[raw[7], raw[6]]);
    Ok(out)
}

fn utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect()
}

/// Device path: `HD(...)/File(path)/End`.
pub fn device_path(hd: &HardDrive, loader_path: &str) -> Vec<u8> {
    let mut dp = Vec::new();
    // Media device path, Hard Drive (type 4, subtype 1), length 42.
    dp.extend_from_slice(&[0x04, 0x01]);
    dp.extend_from_slice(&42u16.to_le_bytes());
    dp.extend_from_slice(&hd.partition_number.to_le_bytes());
    dp.extend_from_slice(&hd.start_lba.to_le_bytes());
    dp.extend_from_slice(&hd.size_lba.to_le_bytes());
    dp.extend_from_slice(&hd.signature);
    dp.push(0x02); // partition format: GPT
    dp.push(0x02); // signature type: GUID

    // Media device path, File Path (type 4, subtype 4).
    let path = utf16z(loader_path);
    dp.extend_from_slice(&[0x04, 0x04]);
    dp.extend_from_slice(&((4 + path.len()) as u16).to_le_bytes());
    dp.extend_from_slice(&path);

    // End of entire device path.
    dp.extend_from_slice(&[0x7F, 0xFF, 0x04, 0x00]);
    dp
}

/// A complete `EFI_LOAD_OPTION` with no optional data.
pub fn encode(description: &str, hd: &HardDrive, loader_path: &str) -> Vec<u8> {
    let dp = device_path(hd, loader_path);
    let mut out = Vec::new();
    out.extend_from_slice(&LOAD_OPTION_ACTIVE.to_le_bytes());
    out.extend_from_slice(&(dp.len() as u16).to_le_bytes());
    out.extend_from_slice(&utf16z(description));
    out.extend_from_slice(&dp);
    out
}

/// Reads the description of an `EFI_LOAD_OPTION`, if the bytes are well-formed.
pub fn description(option: &[u8]) -> Option<String> {
    let rest = option.get(6..)?;
    let units: Vec<u16> = rest
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    // The description must be terminated inside the buffer.
    if units.len() * 2 + 2 > rest.len() {
        return None;
    }
    String::from_utf16(&units).ok()
}

/// The inverse of [`parse_guid`]: canonical lower-case text from the on-disk byte order.
pub fn format_guid(sig: &[u8; 16]) -> String {
    let b = sig;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// Reads the `HD(...)` node (GPT partitions only) and the file path of an `EFI_LOAD_OPTION`
/// that [`encode`] could have written. `None` for anything else or malformed bytes.
pub fn decode_target(option: &[u8]) -> Option<(HardDrive, Option<String>)> {
    let dp_len = usize::from(u16::from_le_bytes([*option.get(4)?, *option.get(5)?]));
    let rest = option.get(6..)?;
    let units: Vec<u16> = rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
    let dp_start = units.len() * 2 + 2;
    let dp = rest.get(dp_start..dp_start.checked_add(dp_len)?)?;
    let mut hd = None;
    let mut path = None;
    let mut at = 0;
    while at + 4 <= dp.len() {
        let (ty, sub) = (dp[at], dp[at + 1]);
        let len = usize::from(u16::from_le_bytes([dp[at + 2], dp[at + 3]]));
        if len < 4 || at + len > dp.len() {
            return None;
        }
        let body = &dp[at + 4..at + len];
        match (ty, sub) {
            (0x04, 0x01) if len == 42 && body[36] == 0x02 && body[37] == 0x02 => {
                let mut sig = [0u8; 16];
                sig.copy_from_slice(&body[20..36]);
                hd = Some(HardDrive {
                    partition_number: u32::from_le_bytes(body[0..4].try_into().ok()?),
                    start_lba: u64::from_le_bytes(body[4..12].try_into().ok()?),
                    size_lba: u64::from_le_bytes(body[12..20].try_into().ok()?),
                    signature: sig,
                });
            }
            (0x04, 0x04) => {
                let u: Vec<u16> = body.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&x| x != 0).collect();
                path = String::from_utf16(&u).ok();
            }
            (0x7F, _) => break,
            _ => {}
        }
        at += len;
    }
    Some((hd?, path))
}

/// `Boot0007` style variable name.
pub fn boot_var_name(id: u16) -> String {
    format!("Boot{id:04X}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_is_mixed_endian() {
        let g = parse_guid("{8BE4DF61-93CA-11D2-AA0D-00E098032B8C}").unwrap();
        assert_eq!(
            g,
            [0x61, 0xDF, 0xE4, 0x8B, 0xCA, 0x93, 0xD2, 0x11, 0xAA, 0x0D, 0x00, 0xE0, 0x98, 0x03, 0x2B, 0x8C]
        );
        assert_eq!(parse_guid("8be4df61-93ca-11d2-aa0d-00e098032b8c").unwrap(), g);
        assert!(parse_guid("not-a-guid").is_err());
        assert!(parse_guid("{8BE4DF61-93CA-11D2-AA0D-00E098032B8}").is_err());
    }

    fn hd() -> HardDrive {
        HardDrive { partition_number: 5, start_lba: 2048, size_lba: 4096, signature: [0xAB; 16] }
    }

    #[test]
    fn device_path_layout() {
        let dp = device_path(&hd(), r"\EFI\BOOT\BOOTX64.EFI");
        assert_eq!(&dp[0..4], &[0x04, 0x01, 42, 0]);
        assert_eq!(&dp[4..8], &5u32.to_le_bytes());
        assert_eq!(&dp[8..16], &2048u64.to_le_bytes());
        assert_eq!(&dp[16..24], &4096u64.to_le_bytes());
        assert_eq!(&dp[40..42], &[0x02, 0x02]);
        // File path node: 21 chars + NUL = 44 bytes + 4 header.
        assert_eq!(&dp[42..46], &[0x04, 0x04, 48, 0]);
        assert_eq!(&dp[dp.len() - 4..], &[0x7F, 0xFF, 0x04, 0x00]);
        assert_eq!(dp.len(), 42 + 48 + 4);
    }

    #[test]
    fn load_option_roundtrip_description() {
        let opt = encode("NoFlash installer", &hd(), r"\EFI\BOOT\BOOTX64.EFI");
        assert_eq!(&opt[0..4], &LOAD_OPTION_ACTIVE.to_le_bytes());
        let dp_len = u16::from_le_bytes([opt[4], opt[5]]) as usize;
        let desc_len = ("NoFlash installer".len() + 1) * 2;
        assert_eq!(opt.len(), 6 + desc_len + dp_len);
        assert_eq!(description(&opt).as_deref(), Some("NoFlash installer"));
        assert_eq!(description(&[1, 0, 0, 0, 0, 0, b'A', 0]), None);
    }

    #[test]
    fn target_roundtrip() {
        let g = "8be4df61-93ca-11d2-aa0d-00e098032b8c";
        let hd = HardDrive { partition_number: 7, start_lba: 123456, size_lba: 654321, signature: parse_guid(g).unwrap() };
        let opt = encode("NoFlash: x", &hd, r"\EFI\BOOT\BOOTX64.EFI");
        let (got, path) = decode_target(&opt).unwrap();
        assert_eq!(got, hd);
        assert_eq!(path.as_deref(), Some(r"\EFI\BOOT\BOOTX64.EFI"));
        assert_eq!(format_guid(&got.signature), g);
        // Truncated or foreign data decodes to nothing.
        assert!(decode_target(&opt[..opt.len() - 10]).is_none());
        assert!(decode_target(&[1, 0, 0, 0, 0, 0]).is_none());
        // A device path without an HD node (some other entry) gives nothing.
        let mut other = opt.clone();
        let hd_at = 6 + ("NoFlash: x".len() + 1) * 2;
        other[hd_at + 1] = 0x02;
        assert!(decode_target(&other).is_none());
    }

    #[test]
    fn var_names() {
        assert_eq!(boot_var_name(7), "Boot0007");
        assert_eq!(boot_var_name(0xBEEF), "BootBEEF");
    }
}
