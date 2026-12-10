//! The order of the install steps. Generic over the traits, so it is the same
//! in dry-run tests and in the real application.

use crate::boot::{entry_description, BootEntry, BootManager, BootMenuGuard, ENTRY_PREFIX};
use crate::disk::{DiskManager, InstallPlan, PreparedPartition, MAX_SLOTS};
use crate::iso::{DataTarget, IsoExtractor};
use crate::progress::{CancelToken, ProgressEvent, ProgressSink, Stage};
use crate::{ExecutionMode, Result};

pub struct Services<'a> {
    pub disk: &'a dyn DiskManager,
    pub iso: &'a dyn IsoExtractor,
    pub boot: &'a dyn BootManager,
    pub boot_guard: &'a dyn BootMenuGuard,
}

/// One finished slot: its partition and its boot entry. Slots found after a restart can
/// miss one of them (an entry whose partition is gone, a partition without an entry).
#[derive(Debug, Clone)]
pub struct InstalledSlot {
    pub name: String,
    pub partition: Option<PreparedPartition>,
    /// The NTFS partition for files of 4 GiB or more, when the image needed one.
    pub data_partition: Option<PreparedPartition>,
    pub boot_entry: Option<BootEntry>,
}

#[derive(Debug, Clone)]
pub struct InstallOutcome {
    /// In plan order.
    pub slots: Vec<InstalledSlot>,
    /// Index into `slots` of the entry `BootNext` points at.
    pub boot_next: usize,
}

/// Runs a plan the user has confirmed: prepare one partition per image, copy the
/// images, add one boot entry each and set boot-once to the chosen one.
///
/// If a step fails, everything created in this run is removed again: entries first,
/// then partitions, last created first, so the space flows back to the system volume.
pub fn run_install(
    services: &Services<'_>,
    plan: &InstallPlan,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<InstallOutcome> {
    if plan.slots.is_empty() || plan.slots.len() > MAX_SLOTS || plan.boot_first >= plan.slots.len() {
        return Err(crate::Error::Unsupported(format!("an install takes 1 to {MAX_SLOTS} images")));
    }
    progress.report(ProgressEvent::new(Stage::CheckingSystem));
    if !services.boot.is_uefi()? {
        return Err(crate::Error::NotUefi);
    }
    cancel.check()?;

    // Save the current boot menu before anything changes, so entries the firmware
    // may drop later can be restored. In a dry run a failed read (no admin rights) is fine.
    match services.boot_guard.snapshot() {
        Ok(snapshot) => services.boot_guard.save_snapshot(&snapshot, plan.mode)?,
        Err(err) if plan.mode == ExecutionMode::Real => return Err(err),
        Err(_) => {}
    }

    let mut partitions: Vec<PreparedPartition> = Vec::new();
    // Parallel to `partitions`; one shorter while a slot's data partition is being created.
    let mut data_partitions: Vec<Option<PreparedPartition>> = Vec::new();
    let mut entries: Vec<BootEntry> = Vec::new();

    let result = (|| -> Result<()> {
        let count = plan.slots.len();
        for i in 0..count {
            cancel.check()?;
            partitions.push(services.disk.prepare(plan, i, progress, cancel)?);
            // The data partition goes right below its FAT32 partition.
            let data = match plan.slots[i].data {
                Some(_) => Some(services.disk.prepare_data(plan, i, progress, cancel)?),
                None => None,
            };
            data_partitions.push(data);
        }
        for (i, (slot, partition)) in plan.slots.iter().zip(&partitions).enumerate() {
            cancel.check()?;
            if count > 1 {
                progress.report(
                    ProgressEvent::new(Stage::Extracting)
                        .with_message(format!("Copying image {} of {count}: {}", i + 1, slot.name)),
                );
            }
            let data = data_partitions[i].as_ref().map(|d| DataTarget { root: &d.mount_path, label: &d.label });
            services.iso.extract(&slot.iso, &partition.mount_path, &slot.label, data, partition.mode, progress, cancel)?;
        }
        cancel.check()?;
        progress.report(ProgressEvent::new(Stage::ConfiguringBoot));
        if plan.suspend_bitlocker {
            services.disk.suspend_bitlocker_once(plan.mode)?;
            cancel.check()?;
        }
        for (partition, data) in partitions.iter().zip(&data_partitions) {
            services.disk.finish_partition(partition, plan.mode)?;
            if let Some(data) = data {
                services.disk.finish_partition(data, plan.mode)?;
            }
        }
        for (slot, partition) in plan.slots.iter().zip(&partitions) {
            entries.push(services.boot.add_entry(partition, &entry_description(&slot.name), plan.mode)?);
        }
        services.boot.set_boot_next(&entries[plan.boot_first], plan.mode)
    })();

    match result {
        Ok(()) => {
            progress.report(ProgressEvent::new(Stage::Done));
            let slots = plan
                .slots
                .iter()
                .zip(partitions)
                .zip(data_partitions)
                .zip(entries)
                .map(|(((s, partition), data_partition), boot_entry)| InstalledSlot {
                    name: s.name.clone(),
                    partition: Some(partition),
                    data_partition,
                    boot_entry: Some(boot_entry),
                })
                .collect();
            Ok(InstallOutcome { slots, boot_next: plan.boot_first })
        }
        Err(err) => {
            // Best effort rollback; the original error is what the user needs to see.
            for entry in entries.iter().rev() {
                let _ = services.boot.remove_entry(entry, plan.mode);
            }
            // Last created first: a slot's data partition lies below its FAT32 partition.
            for (i, partition) in partitions.iter().enumerate().rev() {
                if let Some(Some(data)) = data_partitions.get(i) {
                    if let Err(e) = services.disk.remove(data, plan.mode) {
                        eprintln!("noflash: rollback could not remove the data partition {}: {e}", data.label);
                    }
                }
                if let Err(e) = services.disk.remove(partition, plan.mode) {
                    eprintln!("noflash: rollback could not remove the partition {}: {e}", partition.label);
                }
            }
            Err(err)
        }
    }
}

/// What [`remove_installed`] managed to do.
#[derive(Debug)]
pub struct RemoveReport {
    /// Indexes (into the given slice) of slots fully removed.
    pub removed: Vec<usize>,
    /// The error that stopped the removal, if any. Slots not in `removed` are still there.
    pub error: Option<crate::Error>,
}

/// Removes the boot entries and partitions of installed slots. Each slot's entry goes
/// before its partitions, so the firmware never points at a missing partition. NoFlash
/// stacks its partitions right after the system volume (a slot's data partition right
/// below its FAT32 one), so slots go from the one next to that volume outwards and the
/// partitions of a slot lowest offset first: every freed gap then lies next to the
/// volume that grows into it. Stops at the first error.
pub fn remove_installed(
    boot: &dyn BootManager,
    disk: &dyn DiskManager,
    slots: &[InstalledSlot],
    mode: ExecutionMode,
) -> RemoveReport {
    let mut order: Vec<usize> = (0..slots.len()).collect();
    // Slots without a partition have nothing on the disk: they go first.
    order.sort_by_key(|&i| {
        let s = &slots[i];
        s.partition.iter().chain(&s.data_partition).map(|p| (p.disk_number, p.offset_bytes)).min()
    });
    let mut removed = Vec::new();
    for i in order {
        let slot = &slots[i];
        let step = (|| -> Result<()> {
            if let Some(entry) = &slot.boot_entry {
                boot.remove_entry(entry, mode)?;
            }
            let mut parts: Vec<&PreparedPartition> = slot.data_partition.iter().chain(&slot.partition).collect();
            parts.sort_by_key(|p| p.offset_bytes);
            for partition in parts {
                disk.remove(partition, mode)?;
            }
            Ok(())
        })();
        match step {
            Ok(()) => removed.push(i),
            Err(error) => return RemoveReport { removed, error: Some(error) },
        }
    }
    RemoveReport { removed, error: None }
}

/// The part of a name after "NoFlash: ".
fn slot_name(description: &str) -> String {
    let rest = description.strip_prefix(ENTRY_PREFIX).unwrap_or(description);
    let rest = rest.trim_start_matches(':').trim();
    if rest.is_empty() { description.to_owned() } else { rest.to_owned() }
}

/// Finds what earlier runs left behind: every NoFlash boot entry together with the partition
/// it points at, plus partitions the disk manager recognises as NoFlash's own that no entry
/// points at. A partition counts only when its GUID, start and size all match what the entry
/// says; otherwise the entry is returned alone (and a mismatching partition is left untouched).
/// Read-only.
pub fn discover_installed(boot: &dyn BootManager, disk: &dyn DiskManager) -> Result<Vec<InstalledSlot>> {
    let mut slots = Vec::new();
    for found in boot.list_noflash_entries()? {
        let partition = match &found.target {
            Some(t) => disk.find_partition(&t.partition_guid)?.filter(|p| {
                let sector = u64::from(p.sector_size.max(1));
                p.offset_bytes % sector == 0
                    && p.size_bytes % sector == 0
                    && p.offset_bytes / sector == t.start_lba
                    && p.size_bytes / sector == t.size_lba
            }),
            None => None,
        };
        let data_partition = match &partition {
            Some(p) => disk.find_data_partition(p)?,
            None => None,
        };
        slots.push(InstalledSlot {
            name: slot_name(&found.entry.description),
            partition,
            data_partition,
            boot_entry: Some(found.entry),
        });
    }
    let known: Vec<PreparedPartition> = slots.iter().filter_map(|s| s.partition.clone()).collect();
    for partition in disk.find_orphans(&known)? {
        slots.push(InstalledSlot {
            name: format!("{} (no boot entry)", partition.label),
            partition: Some(partition),
            data_partition: None,
            boot_entry: None,
        });
    }
    Ok(slots)
}
