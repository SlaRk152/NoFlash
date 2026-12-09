//! Saving the firmware boot menu before NoFlash touches it, and putting back
//! entries that the firmware dropped afterwards.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use noflash_core::boot::{BootMenuSnapshot, MissingEntry};
use noflash_core::{Error, Result};

use crate::firmware::FirmwareVars;
use crate::load_option::{self, boot_var_name};

/// How many `Boot####` numbers are read when taking a snapshot (plus all in `BootOrder`).
const PROBE: u16 = 0x0100;

/// `%ProgramData%\NoFlash\boot-menu-backup.txt` on Windows,
/// `/var/lib/noflash/boot-menu-backup.txt` on Linux.
pub fn default_backup_file() -> PathBuf {
    #[cfg(unix)]
    {
        PathBuf::from("/var/lib/noflash/boot-menu-backup.txt")
    }
    #[cfg(not(unix))]
    {
        std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("NoFlash")
            .join("boot-menu-backup.txt")
    }
}

fn parse_order(bytes: &[u8]) -> Vec<u16> {
    bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
}

fn encode_order(order: &[u16]) -> Vec<u8> {
    order.iter().flat_map(|id| id.to_le_bytes()).collect()
}

pub(crate) fn take(vars: &dyn FirmwareVars) -> Result<BootMenuSnapshot> {
    let boot_order = vars.get("BootOrder")?.map(|b| parse_order(&b)).unwrap_or_default();
    let mut ids: Vec<u16> = (0..PROBE).chain(boot_order.iter().copied()).collect();
    ids.sort_unstable();
    ids.dedup();
    let mut entries = Vec::new();
    for id in ids {
        if let Some(bytes) = vars.get(&boot_var_name(id))? {
            entries.push((id, bytes));
        }
    }
    Ok(BootMenuSnapshot { entries, boot_order })
}

pub(crate) fn to_text(s: &BootMenuSnapshot) -> String {
    let mut out = String::from("# NoFlash boot menu backup v1\n");
    let order: Vec<String> = s.boot_order.iter().map(|id| format!("{id:04X}")).collect();
    let _ = writeln!(out, "order={}", order.join(","));
    for (id, bytes) in &s.entries {
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let _ = writeln!(out, "entry={id:04X}:{hex}");
    }
    out
}

pub(crate) fn from_text(text: &str) -> Result<BootMenuSnapshot> {
    let bad = |what: &str| Error::Boot(format!("boot menu backup is damaged: {what}"));
    let hex_u16 = |s: &str| u16::from_str_radix(s, 16).map_err(|_| bad("number"));
    let mut snap = BootMenuSnapshot::default();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(order) = line.strip_prefix("order=") {
            snap.boot_order = order.split(',').filter(|s| !s.is_empty()).map(hex_u16).collect::<Result<_>>()?;
        } else if let Some(entry) = line.strip_prefix("entry=") {
            let (id, hex) = entry.split_once(':').ok_or_else(|| bad("entry"))?;
            if hex.len() % 2 != 0 {
                return Err(bad("hex"));
            }
            let bytes = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| bad("hex")))
                .collect::<Result<Vec<u8>>>()?;
            snap.entries.push((hex_u16(id)?, bytes));
        }
    }
    Ok(snap)
}

pub(crate) fn save(path: &Path, s: &BootMenuSnapshot) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, to_text(s))?;
    Ok(())
}

pub(crate) fn load(path: &Path) -> Result<Option<BootMenuSnapshot>> {
    match std::fs::read_to_string(path) {
        Ok(text) => from_text(&text).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Entries of the snapshot whose slot is now empty. A slot now used by some
/// other entry is not "missing": restoring it would overwrite that entry.
pub(crate) fn missing(vars: &dyn FirmwareVars, saved: &BootMenuSnapshot) -> Result<Vec<MissingEntry>> {
    let mut out = Vec::new();
    for (id, bytes) in &saved.entries {
        if vars.get(&boot_var_name(*id))?.is_none() {
            let description = load_option::description(bytes).unwrap_or_else(|| boot_var_name(*id));
            out.push(MissingEntry { id: *id, description });
        }
    }
    Ok(out)
}

/// `current` with each of `restored` put back after its nearest predecessor
/// in `saved` that is still there (or first, if there is none).
pub(crate) fn merge_order(saved: &[u16], current: &[u16], restored: &[u16]) -> Vec<u16> {
    let mut order = current.to_vec();
    for (pos, id) in saved.iter().enumerate() {
        if !restored.contains(id) || order.contains(id) {
            continue;
        }
        let at = saved[..pos]
            .iter()
            .rev()
            .find_map(|prev| order.iter().position(|x| x == prev))
            .map_or(0, |i| i + 1);
        order.insert(at, *id);
    }
    order
}

/// Writes the missing entries back. Caller handles dry runs and rights.
pub(crate) fn restore(vars: &dyn FirmwareVars, saved: &BootMenuSnapshot) -> Result<Vec<MissingEntry>> {
    let gone = missing(vars, saved)?;
    if gone.is_empty() {
        return Ok(gone);
    }
    for m in &gone {
        let bytes = &saved.entries.iter().find(|(id, _)| *id == m.id).expect("from snapshot").1;
        vars.set(&boot_var_name(m.id), bytes)?;
    }
    let current = vars.get("BootOrder")?.map(|b| parse_order(&b)).unwrap_or_default();
    let ids: Vec<u16> = gone.iter().map(|m| m.id).collect();
    let order = merge_order(&saved.boot_order, &current, &ids);
    if order != current {
        vars.set("BootOrder", &encode_order(&order))?;
    }
    Ok(gone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firmware::MemoryVars;
    use crate::load_option::{HardDrive, encode};

    fn entry(desc: &str) -> Vec<u8> {
        let hd = HardDrive { partition_number: 1, start_lba: 2048, size_lba: 4096, signature: [1; 16] };
        encode(desc, &hd, r"\EFI\x.efi")
    }

    fn firmware() -> MemoryVars {
        let v = MemoryVars::default();
        v.set("Boot0000", &entry("Windows Boot Manager")).unwrap();
        v.set("Boot0003", &entry("Limine")).unwrap();
        v.set("Boot0001", &entry("EFI USB Device")).unwrap();
        v.set("BootOrder", &encode_order(&[3, 0, 1])).unwrap();
        v
    }

    #[test]
    fn text_roundtrip() {
        let snap = take(&firmware()).unwrap();
        assert_eq!(snap.entries.len(), 3);
        assert_eq!(snap.boot_order, vec![3, 0, 1]);
        assert_eq!(from_text(&to_text(&snap)).unwrap(), snap);
        assert!(from_text("entry=0001:abc").is_err());
    }

    #[test]
    fn finds_and_restores_dropped_entry() {
        let v = firmware();
        let snap = take(&v).unwrap();
        // Firmware drops Limine and rewrites the order.
        v.delete("Boot0003").unwrap();
        v.set("BootOrder", &encode_order(&[0, 1])).unwrap();

        let gone = missing(&v, &snap).unwrap();
        assert_eq!(gone, vec![MissingEntry { id: 3, description: "Limine".into() }]);
        restore(&v, &snap).unwrap();
        assert_eq!(v.get("Boot0003").unwrap().unwrap(), entry("Limine"));
        assert_eq!(parse_order(&v.get("BootOrder").unwrap().unwrap()), vec![3, 0, 1]);
        assert!(missing(&v, &snap).unwrap().is_empty());
    }

    #[test]
    fn never_overwrites_reused_slot() {
        let v = firmware();
        let snap = take(&v).unwrap();
        v.set("Boot0003", &entry("Something else")).unwrap();
        assert!(missing(&v, &snap).unwrap().is_empty());
        restore(&v, &snap).unwrap();
        assert_eq!(v.get("Boot0003").unwrap().unwrap(), entry("Something else"));
    }

    #[test]
    fn order_merge() {
        assert_eq!(merge_order(&[3, 0, 1], &[0, 1], &[3]), vec![3, 0, 1]);
        assert_eq!(merge_order(&[0, 3, 1], &[1, 0], &[3]), vec![1, 0, 3]);
        assert_eq!(merge_order(&[0, 1, 3], &[0, 1], &[3]), vec![0, 1, 3]);
    }

    #[test]
    fn save_and_load_file() {
        let path = std::env::temp_dir().join(format!("noflash-guard-{}.txt", std::process::id()));
        assert!(load(&path).unwrap().is_none());
        let snap = take(&firmware()).unwrap();
        save(&path, &snap).unwrap();
        assert_eq!(load(&path).unwrap(), Some(snap));
        std::fs::remove_file(&path).unwrap();
    }
}
