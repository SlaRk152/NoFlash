use std::path::PathBuf;
use std::sync::Arc;

use noflash_core::boot::{BootEntry, BootManager, BootMenuGuard, BootMenuSnapshot, MissingEntry, SecureBootState};
use noflash_core::disk::PreparedPartition;
use noflash_core::{Error, ExecutionMode, Result};

use crate::firmware::{DryRunVars, FirmwareVars, SystemVars};
use crate::load_option::{self, HardDrive};

/// The removable-media loader every UEFI ISO carries.
pub const DEFAULT_LOADER: &str = r"\EFI\BOOT\BOOTX64.EFI";

/// How many `Boot####` numbers to probe for a free one.
const MAX_PROBE: u16 = 0x0400;

/// Creates a `Boot####` entry for the NoFlash partition and points `BootNext` at it.
/// `BootOrder` is never changed, so after one boot the firmware returns to Windows.
pub struct UefiBootManager {
    vars: Arc<dyn FirmwareVars>,
    backup_file: PathBuf,
}

impl Default for UefiBootManager {
    fn default() -> Self {
        Self { vars: Arc::new(SystemVars), backup_file: crate::guard::default_backup_file() }
    }
}

impl UefiBootManager {
    /// For tests: any variable store and backup file.
    pub fn with_vars(vars: Arc<dyn FirmwareVars>, backup_file: PathBuf) -> Self {
        Self { vars, backup_file }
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

fn free_boot_id(vars: &dyn FirmwareVars) -> Result<u16> {
    for id in 0..MAX_PROBE {
        if vars.get(&load_option::boot_var_name(id))?.is_none() {
            return Ok(id);
        }
    }
    Err(Error::Boot("no free Boot#### slot found".into()))
}

pub(crate) fn boot_once_with(
    vars: &dyn FirmwareVars,
    partition: &PreparedPartition,
    description: &str,
) -> Result<BootEntry> {
    let hd = hard_drive(partition)?;
    let id = free_boot_id(vars)?;
    let name = load_option::boot_var_name(id);
    vars.set(&name, &load_option::encode(description, &hd, DEFAULT_LOADER))?;
    if let Err(err) = vars.set("BootNext", &id.to_le_bytes()) {
        let _ = vars.delete(&name);
        return Err(err);
    }
    Ok(BootEntry { id, description: description.to_owned(), loader_path: DEFAULT_LOADER.to_owned() })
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
    Ok(())
}

impl BootManager for UefiBootManager {
    fn is_uefi(&self) -> Result<bool> {
        crate::sys::is_uefi()
    }

    fn secure_boot(&self) -> Result<SecureBootState> {
        Ok(crate::sys::secure_boot())
    }

    fn boot_once(
        &self,
        partition: &PreparedPartition,
        description: &str,
        mode: ExecutionMode,
    ) -> Result<BootEntry> {
        if is_dry(partition.mode, mode) {
            return boot_once_with(&DryRunVars::new(&*self.vars), partition, description);
        }
        self.real_mode_allowed(mode)?;
        boot_once_with(&*self.vars, partition, description)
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
    use crate::firmware::{MemoryVars, PlannedWrite};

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

    #[test]
    fn creates_entry_in_first_free_slot_and_sets_boot_next() {
        let v = vars_with_existing();
        let e = boot_once_with(&v, &partition(ExecutionMode::Real), "NoFlash installer").unwrap();
        assert_eq!(e.id, 2);
        let opt = v.get("Boot0002").unwrap().unwrap();
        assert_eq!(load_option::description(&opt).as_deref(), Some("NoFlash installer"));
        assert_eq!(v.get("BootNext").unwrap().unwrap(), vec![2, 0]);
        // BootOrder untouched: boot-once only.
        assert_eq!(v.get("BootOrder").unwrap().unwrap(), vec![0, 0, 1, 0]);
    }

    #[test]
    fn dry_run_writes_nothing() {
        let v = vars_with_existing();
        let before = v.0.lock().unwrap().clone();
        let dry = DryRunVars::new(&v);
        let e = boot_once_with(&dry, &partition(ExecutionMode::DryRun), "NoFlash installer").unwrap();
        assert_eq!(e.id, 2);
        assert_eq!(*v.0.lock().unwrap(), before);
        let writes = dry.writes.lock().unwrap();
        assert_eq!(writes.len(), 2);
        assert!(matches!(&writes[1], PlannedWrite::Set { name, .. } if name == "BootNext"));
    }

    #[test]
    fn manager_in_dry_run_never_touches_store() {
        let v = Arc::new(vars_with_existing());
        let before = v.0.lock().unwrap().clone();
        let m = UefiBootManager::with_vars(v.clone(), std::env::temp_dir().join("noflash-unused.txt"));
        // Partition prepared in dry run, even if the caller says Real.
        m.boot_once(&partition(ExecutionMode::DryRun), "NoFlash installer", ExecutionMode::Real).unwrap();
        let entry = BootEntry { id: 0, description: "x".into(), loader_path: DEFAULT_LOADER.into() };
        let _ = m.remove_entry(&entry, ExecutionMode::DryRun);
        assert_eq!(*v.0.lock().unwrap(), before);
    }

    #[test]
    fn remove_deletes_own_entry_and_boot_next() {
        let v = vars_with_existing();
        let e = boot_once_with(&v, &partition(ExecutionMode::Real), "NoFlash installer").unwrap();
        remove_with(&v, &e).unwrap();
        assert!(v.get("Boot0002").unwrap().is_none());
        assert!(v.get("BootNext").unwrap().is_none());
        assert!(v.get("Boot0000").unwrap().is_some());
    }

    #[test]
    fn remove_refuses_foreign_entry() {
        let v = vars_with_existing();
        let foreign = BootEntry { id: 0, description: "NoFlash installer".into(), loader_path: DEFAULT_LOADER.into() };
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
}
