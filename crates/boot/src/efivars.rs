//! The efivarfs file format (Linux): `/sys/firmware/efi/efivars/<Name>-<guid>` holds
//! 4 bytes of little-endian attributes followed by the variable data.
//! Pure helpers, compiled everywhere so they can be tested on any OS.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::path::PathBuf;

pub(crate) const EFIVARS_DIR: &str = "/sys/firmware/efi/efivars";

/// `<Name>-<guid>`: the GUID without braces, in lower case (as efivarfs names it).
pub(crate) fn file_name(name: &str, guid: &str) -> String {
    let guid = guid.trim().trim_start_matches('{').trim_end_matches('}').to_ascii_lowercase();
    format!("{name}-{guid}")
}

pub(crate) fn var_path(name: &str, guid: &str) -> PathBuf {
    PathBuf::from(EFIVARS_DIR).join(file_name(name, guid))
}

/// Attributes followed by data, as written to the file in one call.
pub(crate) fn encode(attributes: u32, value: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(4 + value.len());
    raw.extend_from_slice(&attributes.to_le_bytes());
    raw.extend_from_slice(value);
    raw
}

/// Splits file content into attributes and data. `None` when shorter than the attributes.
pub(crate) fn decode(raw: &[u8]) -> Option<(u32, &[u8])> {
    let (attrs, data) = raw.split_first_chunk::<4>()?;
    Some((u32::from_le_bytes(*attrs), data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_use_lowercase_guid_without_braces() {
        assert_eq!(
            file_name("BootOrder", "{8BE4DF61-93CA-11D2-AA0D-00E098032B8C}"),
            "BootOrder-8be4df61-93ca-11d2-aa0d-00e098032b8c"
        );
        assert_eq!(file_name("Boot0001", "8be4df61-93ca-11d2-aa0d-00e098032b8c"), "Boot0001-8be4df61-93ca-11d2-aa0d-00e098032b8c");
        assert!(var_path("BootNext", "{8BE4DF61-93CA-11D2-AA0D-00E098032B8C}").ends_with("BootNext-8be4df61-93ca-11d2-aa0d-00e098032b8c"));
    }

    #[test]
    fn attributes_roundtrip() {
        let raw = encode(0x7, &[1, 0]);
        assert_eq!(raw, [7, 0, 0, 0, 1, 0]);
        assert_eq!(decode(&raw), Some((7, &[1u8, 0][..])));
        assert_eq!(decode(&[7, 0, 0, 0]), Some((7, &[][..])));
        assert_eq!(decode(&[7, 0]), None);
    }
}
