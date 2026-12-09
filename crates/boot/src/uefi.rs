use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use noflash_core::boot::{ENTRY_PREFIX, BootEntry, EntryTarget, FoundEntry, BootManager, BootMenuGuard, BootMenuSnapshot, MissingEntry, SecureBootState};
use noflash_core::disk::PreparedPartition;
use noflash_core::{Error, ExecutionMode, Result};

use crate::firmware::{DryRunVars, FirmwareVars, SystemVars};
use crate::load_option::{self, HardDrive};

/// The removable-media loader every UEFI ISO carries.
pub const DEFAULT_LOADER: &str = r"\EFI\BOOT\BOOTX64.EFI";

/// How many `Boot####` numbers to probe for a free one.
const MAX_PROBE: u16 = 0x0400;

/// Creates one `Boot####` entry per NoFlash partition and points `BootNext` at the chosen one.
/// `BootOrder` is never changed, so after one boot the firmware returns to Windows.
pub struct UefiBootManager {
    vars: Arc<dyn FirmwareVars>,
    backup_file: PathBuf,
    /// Numbers handed out in a dry run, so several dry-run entries get different ids
    /// although nothing is written.
    dry_ids: Mutex<Vec<u16>>,
}

impl Default for UefiBootManager {
    fn default() -> Self {
        Self::with_vars(Arc::new(SystemVars), crate::guard::default_backup_file())
    }
}

impl UefiBootManager {
    /// For tests: any variable store and backup file.
    pub fn with_vars(vars: Arc<dyn FirmwareVars>, backup_file: PathBuf) -> Self {
        Self { vars, backup_file, dry_ids: Mutex::new(Vec::new()) }
    }

    fn real_mode_allowed(&self, mode: ExecutionMode) -> Result<()> {
        debug_assert_eq!(mode, ExecutionMode::Real);
        if !crate::sys::is_elevated() {
            return Err(Error::NotElevated);
        }
        Ok(())
    }
}

fn is_dry(partition_mode: ExecutionMode, mode: ExecutionMode) -> bool {
    partition_mode == ExecutionMode::DryRun || mode == ExecutionMode::DryRun
}

pub(crate) fn hard_drive(p: &PreparedPartition) -> Result<HardDrive> {
    let guid = p
        .partition_guid
        .as_deref()
        .ok_or_else(|| Error::Boot("the partition has no GPT GUID".into()))?;
    let sector = u64::from(p.sector_size);
    if sector == 0 || p.offset_bytes % sector != 0 || p.size_bytes % sector != 0 || p.size_bytes == 0 {
        return Err(Error::Boot(format!(
            "partition is not sector-aligned (offset {}, size {}, sector {})",
            p.offset_bytes, p.size_bytes, p.sector_size
        )));
    }
    Ok(HardDrive {
        partition_number: p.partition_number,
        start_lba: p.offset_bytes / sector,
        size_lba: p.size_bytes / sector,
        signature: load_option::parse_guid(guid)?,
    })
}

fn free_boot_id(vars: &dyn FirmwareVars, reserved: &[u16]) -> Result<u16> {
    for id in 0..MAX_PROBE {
        if !reserved.contains(&id) && vars.get(&load_option::boot_var_name(id))?.is_none() {
            return Ok(id);
        }
    }
    Err(Error::Boot("no free Boot#### slot found".into()))
}

/// Writes a new `Boot####` for the partition. `BootOrder` and `BootNext` stay as they are.
pub(crate) fn add_entry_with(
    vars: &dyn FirmwareVars,
    partition: &PreparedPartition,
    description: &str,
    reserved: &[u16],
) -> Result<BootEntry> {
    let hd = hard_drive(partition)?;
    let id = free_boot_id(vars, reserved)?;
    vars.set(&load_option::boot_var_name(id), &load_option::encode(description, &hd, DEFAULT_LOADER))?;
    Ok(BootEntry { id, description: description.to_owned(), loader_path: DEFAULT_LOADER.to_owned() })
}

/// Points `BootNext` at an existing NoFlash entry. The entry must exist and still carry
/// the description NoFlash gave it; anything else is not ours to boot.
pub(crate) fn set_boot_next_with(vars: &dyn FirmwareVars, entry: &BootEntry) -> Result<()> {
    if !entry.description.starts_with(ENTRY_PREFIX) {
        return Err(Error::Boot(format!("\"{}\" is not a NoFlash entry", entry.description)));
    }
    let name = load_option::boot_var_name(entry.id);
    let existing = vars.get(&name)?.ok_or_else(|| Error::Boot(format!("{name} does not exist")))?;
    if load_option::description(&existing).as_deref() != Some(entry.description.as_str()) {
        return Err(Error::Boot(format!("{name} does not belong to NoFlash; not touching it")));
    }
    vars.set("BootNext", &entry.id.to_le_bytes())
}

pub(crate) fn remove_with(vars: &dyn FirmwareVars, entry: &BootEntry) -> Result<()> {
    let name = load_option::boot_var_name(entry.id);
    if let Some(existing) = vars.get(&name)? {
        // Never delete an entry that is not ours.
        if load_option::description(&existing).as_deref() != Some(entry.description.as_str()) {
            return Err(Error::Boot(format!("{name} does not belong to NoFlash; not touching it")));
        }
        vars.delete(&name)?;
    }
    if vars.get("BootNext")?.as_deref() == Some(&entry.id.to_le_bytes()[..]) {
        vars.delete("BootNext")?;
    }
    // Firmware or other tools may have put the entry into BootOrder: take it out again.
    if let Some(raw) = vars.get("BootOrder")? {
        let order: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        if order.contains(&entry.id) {
            let kept: Vec<u8> = order.iter().filter(|&&i| i != entry.id).flat_map(|i| i.to_le_bytes()).collect();
            vars.set("BootOrder", &kept)?;
        }
    }
    Ok(())
}

/// Every NoFlash entry in the variable store, with the partition it points at.
pub(crate) fn list_with(vars: &dyn FirmwareVars) -> Result<Vec<FoundEntry>> {
    let order = vars.get("BootOrder")?.map(|b| b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<u16>>()).unwrap_or_default();
    let mut ids: Vec<u16> = (0..MAX_PROBE).chain(order).collect();
    ids.sort_unstable();
    ids.dedup();
    let mut out = Vec::new();
    for id in ids {
        let Some(raw) = vars.get(&load_option::boot_var_name(id))? else { continue };
        let Some(description) = load_option::description(&raw) else { continue };
        if !description.starts_with(ENTRY_PREFIX) {
            continue;
        }
        let (target, loader) = match load_option::decode_target(&raw) {
            Some((hd, loader)) => (
                Some(EntryTarget {
                    partition_guid: load_option::format_guid(&hd.signature),
                    partition_number: hd.partition_number,
                    start_lba: hd.start_lba,
                    size_lba: hd.size_lba,
                }),
                loader,
            ),
            None => (None, None),
        };
        out.push(FoundEntry {
            entry: BootEntry { id, description, loader_path: loader.unwrap_or_else(|| DEFAULT_LOADER.to_owned()) },
            target,
        });
    }
    Ok(out)
}

impl BootManager for UefiBootManager {
    fn list_noflash_entries(&self) -> Result<Vec<FoundEntry>> {
        // Reading needs administrator rights on Windows (the variable API says so itself).
        list_with(&*self.vars)
    }

    fn is_uefi(&self) -> Result<bool> {
        crate::sys::is_uefi()
    }

    fn secure_boot(&self) -> Result<SecureBootState> {
        Ok(crate::sys::secure_boot())
    }

    fn add_entry(
        &self,
        partition: &PreparedPartition,
        description: &str,
        mode: ExecutionMode,
    ) -> Result<BootEntry> {
        if is_dry(partition.mode, mode) {
            let mut ids = self.dry_ids.lock().unwrap_or_else(|e| e.into_inner());
            let entry = add_entry_with(&DryRunVars::new(&*self.vars), partition, description, &ids)?;
            ids.push(entry.id);
            return Ok(entry);
        }
        self.real_mode_allowed(mode)?;
        add_entry_with(&*self.vars, partition, description, &[])
    }

    fn set_boot_next(&self, entry: &BootEntry, mode: ExecutionMode) -> Result<()> {
        if mode == ExecutionMode::DryRun {
            // Nothing exists in a dry run (or the entry is a real one that must not be touched).
            return Ok(());
        }
        self.real_mode_allowed(mode)?;
        set_boot_next_with(&*self.vars, entry)
    }

    fn remove_entry(&self, entry: &BootEntry, mode: ExecutionMode) -> Result<()> {
        if mode == ExecutionMode::DryRun {
            return remove_with(&DryRunVars::new(&*self.vars), entry);
        }
        self.real_mode_allowed(mode)?;
        remove_with(&*self.vars, entry)
    }
}

impl BootMenuGuard for UefiBootManager {
    fn snapshot(&self) -> Result<BootMenuSnapshot> {
        crate::guard::take(&*self.vars)
    }

    fn save_snapshot(&self, snapshot: &BootMenuSnapshot, mode: ExecutionMode) -> Result<()> {
        if mode == ExecutionMode::DryRun {
            return Ok(());
        }
        crate::guard::save(&self.backup_file, snapshot)
    }

    fn missing_entries(&self) -> Result<Vec<MissingEntry>> {
        match crate::guard::load(&self.backup_file)? {
            Some(saved) => crate::guard::missing(&*self.vars, &saved),
            None => Ok(Vec::new()),
        }
    }

    fn restore_missing(&self, mode: ExecutionMode) -> Result<Vec<MissingEntry>> {
        let Some(saved) = crate::guard::load(&self.backup_file)? else {
            return Ok(Vec::new());
        };
        if mode == ExecutionMode::DryRun {
            return crate::guard::restore(&DryRunVars::new(&*self.vars), &saved);
        }
        self.real_mode_allowed(mode)?;
        crate::guard::restore(&*self.vars, &saved)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::firmware::{DryRunVars, MemoryVars, PlannedWrite};

    fn partition(mode: ExecutionMode) -> PreparedPartition {
        PreparedPartition {
            disk_number: 0,
            partition_number: 5,
            mount_path: PathBuf::from("X:\\"),
            partition_guid: Some("{11111111-2222-3333-4444-555555555555}".into()),
            label: "NOFLASH".into(),
            offset_bytes: 512 * 2048,
            size_bytes: 512 * 4096,
            sector_size: 512,
            mode,
        }
    }

    fn vars_with_existing() -> MemoryVars {
        let v = MemoryVars::default();
        v.set("Boot0000", b"windows").unwrap();
        v.set("Boot0001", b"other").unwrap();
        v.set("BootOrder", &[0, 0, 1, 0]).unwrap();
        v
    }

    const DESC: &str = "NoFlash: ubuntu";

    #[test]
    fn creates_entries_in_free_slots_and_sets_boot_next_only_when_asked() {
        let v = vars_with_existing();
        let e = add_entry_with(&v, &partition(ExecutionMode::Real), DESC, &[]).unwrap();
        assert_eq!(e.id, 2);
        let e2 = add_entry_with(&v, &partition(ExecutionMode::Real), "NoFlash: fedora", &[]).unwrap();
        assert_eq!(e2.id, 3);
        let opt = v.get("Boot0002").unwrap().unwrap();
        assert_eq!(load_option::description(&opt).as_deref(), Some(DESC));
        assert!(v.get("BootNext").unwrap().is_none());
        set_boot_next_with(&v, &e2).unwrap();
        assert_eq!(v.get("BootNext").unwrap().unwrap(), vec![3, 0]);
        // Changing it later to the other NoFlash entry.
        set_boot_next_with(&v, &e).unwrap();
        assert_eq!(v.get("BootNext").unwrap().unwrap(), vec![2, 0]);
        // BootOrder untouched: boot-once only.
        assert_eq!(v.get("BootOrder").unwrap().unwrap(), vec![0, 0, 1, 0]);
    }

    #[test]
    fn boot_next_refuses_foreign_or_missing_entries() {
        let v = vars_with_existing();
        let foreign = BootEntry { id: 0, description: "NoFlash: x".into(), loader_path: DEFAULT_LOADER.into() };
        assert!(set_boot_next_with(&v, &foreign).is_err());
        let not_ours = BootEntry { id: 0, description: "Windows Boot Manager".into(), loader_path: DEFAULT_LOADER.into() };
        assert!(set_boot_next_with(&v, &not_ours).is_err());
        let missing = BootEntry { id: 9, description: DESC.into(), loader_path: DEFAULT_LOADER.into() };
        assert!(set_boot_next_with(&v, &missing).is_err());
        assert!(v.get("BootNext").unwrap().is_none());
    }

    #[test]
    fn dry_run_writes_nothing() {
        let v = vars_with_existing();
        let before = v.0.lock().unwrap().clone();
        let dry = DryRunVars::new(&v);
        let e = add_entry_with(&dry, &partition(ExecutionMode::DryRun), DESC, &[]).unwrap();
        assert_eq!(e.id, 2);
        assert_eq!(*v.0.lock().unwrap(), before);
        let writes = dry.writes.lock().unwrap();
        assert_eq!(writes.len(), 1);
        assert!(matches!(&writes[0], PlannedWrite::Set { name, .. } if name == "Boot0002"));
    }

    #[test]
    fn manager_in_dry_run_never_touches_store() {
        let v = Arc::new(vars_with_existing());
        let before = v.0.lock().unwrap().clone();
        let m = UefiBootManager::with_vars(v.clone(), std::env::temp_dir().join("noflash-unused.txt"));
        // Partition prepared in dry run, even if the caller says Real.
        let a = m.add_entry(&partition(ExecutionMode::DryRun), DESC, ExecutionMode::Real).unwrap();
        let b = m.add_entry(&partition(ExecutionMode::DryRun), "NoFlash: fedora", ExecutionMode::Real).unwrap();
        assert_ne!(a.id, b.id);
        m.set_boot_next(&b, ExecutionMode::DryRun).unwrap();
        let entry = BootEntry { id: 0, description: "x".into(), loader_path: DEFAULT_LOADER.into() };
        let _ = m.remove_entry(&entry, ExecutionMode::DryRun);
        assert_eq!(*v.0.lock().unwrap(), before);
    }

    #[test]
    fn remove_deletes_own_entry_and_boot_next() {
        let v = vars_with_existing();
        let e = add_entry_with(&v, &partition(ExecutionMode::Real), DESC, &[]).unwrap();
        set_boot_next_with(&v, &e).unwrap();
        remove_with(&v, &e).unwrap();
        assert!(v.get("Boot0002").unwrap().is_none());
        assert!(v.get("BootNext").unwrap().is_none());
        assert!(v.get("Boot0000").unwrap().is_some());
    }

    #[test]
    fn remove_refuses_foreign_entry() {
        let v = vars_with_existing();
        let foreign = BootEntry { id: 0, description: "NoFlash: installer".into(), loader_path: DEFAULT_LOADER.into() };
        assert!(remove_with(&v, &foreign).is_err());
        assert!(v.get("Boot0000").unwrap().is_some());
    }

    #[test]
    fn rejects_unaligned_or_guidless_partition() {
        let mut p = partition(ExecutionMode::Real);
        p.offset_bytes += 1;
        assert!(hard_drive(&p).is_err());
        let mut p = partition(ExecutionMode::Real);
        p.partition_guid = None;
        assert!(hard_drive(&p).is_err());
    }

    #[test]
    fn lists_only_noflash_entries_with_their_partitions() {
        let v = MemoryVars::default();
        let mut p = partition(ExecutionMode::Real);
        p.partition_guid = Some("{11111111-2222-3333-4444-555555555555}".into());
        let e = add_entry_with(&v, &p, "NoFlash: arch", &[]).unwrap();
        // A foreign entry and a broken one.
        v.set("Boot0003", &load_option::encode("Windows Boot Manager", &hard_drive(&p).unwrap(), DEFAULT_LOADER)).unwrap();
        v.set("Boot0009", &[1, 0, 0, 0, 0, 0, b'N', 0, b'o', 0, 0, 0]).unwrap();
        let found = list_with(&v).unwrap();
        assert_eq!(found.len(), 1);
        let ours = found.iter().find(|f| f.entry.id == e.id).unwrap();
        assert_eq!(ours.entry.description, "NoFlash: arch");
        let t = ours.target.as_ref().unwrap();
        assert_eq!(t.partition_guid, "11111111-2222-3333-4444-555555555555");
        assert_eq!((t.start_lba, t.size_lba, t.partition_number), (p.offset_bytes / 512, p.size_bytes / 512, p.partition_number));
        assert_eq!(ours.entry.loader_path, DEFAULT_LOADER);
        assert!(found.iter().all(|f| f.entry.description.starts_with("NoFlash")));
    }

    #[test]
    fn remove_drops_the_id_from_boot_order_and_dry_run_only_records() {
        let v = MemoryVars::default();
        let p = partition(ExecutionMode::Real);
        let e = add_entry_with(&v, &p, "NoFlash: arch", &[]).unwrap();
        v.set("BootOrder", &[3, 0, e.id as u8, 0, 1, 0]).unwrap();
        // A dry run records the rewrite and leaves the store alone.
        let dry = DryRunVars::new(&v);
        remove_with(&dry, &e).unwrap();
        assert!(dry.writes.lock().unwrap().iter().any(|w| matches!(w, PlannedWrite::Set { name, value } if name == "BootOrder" && value == &[3, 0, 1, 0])));
        assert_eq!(v.get("BootOrder").unwrap().unwrap(), vec![3, 0, e.id as u8, 0, 1, 0]);
        remove_with(&v, &e).unwrap();
        assert_eq!(v.get("BootOrder").unwrap().unwrap(), vec![3, 0, 1, 0]);
        assert!(v.get(&load_option::boot_var_name(e.id)).unwrap().is_none());
    }
}
