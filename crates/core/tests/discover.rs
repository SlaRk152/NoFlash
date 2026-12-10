//! Finding what an earlier run left behind, and removing it.

use std::path::PathBuf;
use std::sync::Mutex;

use noflash_core::boot::{BootEntry, BootManager, EntryTarget, FoundEntry, SecureBootState};
use noflash_core::disk::{DiskManager, InstallPlan, PreparedPartition, VolumeInfo};
use noflash_core::pipeline::{discover_installed, remove_installed};
use noflash_core::{Error, ExecutionMode, Result};

#[derive(Default)]
struct Fake {
    entries: Vec<FoundEntry>,
    partitions: Vec<PreparedPartition>,
    orphans: Vec<PreparedPartition>,
    /// NTFS data partitions, found by position next to a FAT32 partition.
    data: Vec<PreparedPartition>,
    log: Mutex<Vec<String>>,
}

impl BootManager for Fake {
    fn is_uefi(&self) -> Result<bool> {
        Ok(true)
    }
    fn secure_boot(&self) -> Result<SecureBootState> {
        Ok(SecureBootState::Unknown)
    }
    fn add_entry(&self, _: &PreparedPartition, _: &str, _: ExecutionMode) -> Result<BootEntry> {
        unreachable!()
    }
    fn set_boot_next(&self, _: &BootEntry, _: ExecutionMode) -> Result<()> {
        unreachable!()
    }
    fn remove_entry(&self, e: &BootEntry, _: ExecutionMode) -> Result<()> {
        self.log.lock().unwrap().push(format!("entry{}", e.id));
        Ok(())
    }
    fn list_noflash_entries(&self) -> Result<Vec<FoundEntry>> {
        Ok(self.entries.clone())
    }
}

impl DiskManager for Fake {
    fn system_volume(&self) -> Result<VolumeInfo> {
        unreachable!()
    }
    fn plan(&self, _: &[noflash_core::iso::IsoImage], _: ExecutionMode) -> Result<InstallPlan> {
        unreachable!()
    }
    fn prepare(
        &self,
        _: &InstallPlan,
        _: usize,
        _: &dyn noflash_core::progress::ProgressSink,
        _: &noflash_core::progress::CancelToken,
    ) -> Result<PreparedPartition> {
        unreachable!()
    }
    fn suspend_bitlocker_once(&self, _: ExecutionMode) -> Result<()> {
        Ok(())
    }
    fn remove(&self, p: &PreparedPartition, _: ExecutionMode) -> Result<()> {
        self.log.lock().unwrap().push(format!("part{}", p.partition_number));
        Ok(())
    }
    fn find_partition(&self, guid: &str) -> Result<Option<PreparedPartition>> {
        Ok(self.partitions.iter().find(|p| p.partition_guid.as_deref() == Some(guid)).cloned())
    }
    fn find_data_partition(&self, fat: &PreparedPartition) -> Result<Option<PreparedPartition>> {
        Ok(self.data.iter().find(|d| d.offset_bytes + d.size_bytes == fat.offset_bytes).cloned())
    }
    fn find_orphans(&self, known: &[PreparedPartition]) -> Result<Vec<PreparedPartition>> {
        Ok(self.orphans.iter().filter(|o| !known.iter().any(|k| k.partition_guid == o.partition_guid)).cloned().collect())
    }
}

fn part(n: u32, guid: &str, offset_lba: u64) -> PreparedPartition {
    PreparedPartition {
        disk_number: 0,
        partition_number: n,
        mount_path: PathBuf::new(),
        partition_guid: Some(guid.into()),
        label: format!("L{n}"),
        offset_bytes: offset_lba * 512,
        size_bytes: 2048 * 512,
        sector_size: 512,
        mode: ExecutionMode::Real,
    }
}

fn found(id: u16, desc: &str, guid: &str, n: u32, start: u64) -> FoundEntry {
    FoundEntry {
        entry: BootEntry { id, description: desc.into(), loader_path: r"\EFI\BOOT\BOOTX64.EFI".into() },
        target: Some(EntryTarget { partition_guid: guid.into(), partition_number: n, start_lba: start, size_lba: 2048 }),
    }
}

#[test]
fn pairs_entries_with_partitions_and_keeps_orphans_of_both_kinds() {
    let fake = Fake {
        entries: vec![
            found(3, "NoFlash: ubuntu", "g1", 5, 4096),
            // The partition behind this entry is gone.
            found(4, "NoFlash: fedora", "g2", 6, 8192),
            // The GUID matches but the partition sits elsewhere: it is not ours to touch.
            found(5, "NoFlash: mint", "g3", 7, 100),
            FoundEntry { entry: BootEntry { id: 6, description: "NoFlash".into(), loader_path: String::new() }, target: None },
        ],
        partitions: vec![part(5, "g1", 4096), part(7, "g3", 999)],
        orphans: vec![part(5, "g1", 4096), part(9, "g9", 20000)],
        ..Fake::default()
    };
    let slots = discover_installed(&fake, &fake).unwrap();
    assert_eq!(slots.len(), 5);
    assert_eq!(slots[0].name, "ubuntu");
    assert_eq!(slots[0].partition.as_ref().unwrap().partition_number, 5);
    assert!(slots[1].partition.is_none());
    assert!(slots[2].partition.is_none(), "offset mismatch must not match");
    assert!(slots[3].partition.is_none());
    assert_eq!(slots[3].name, "NoFlash");
    // Only the orphan that no entry claimed is added, without an entry.
    assert!(slots[4].boot_entry.is_none());
    assert_eq!(slots[4].partition.as_ref().unwrap().partition_number, 9);
}

#[test]
fn removal_handles_missing_parts_and_goes_lowest_offset_first() {
    let fake = Fake {
        entries: vec![found(3, "NoFlash: a", "g1", 5, 4096), found(4, "NoFlash: b", "g2", 6, 2048), found(8, "NoFlash: c", "g3", 7, 1)],
        partitions: vec![part(5, "g1", 4096), part(6, "g2", 2048)],
        ..Fake::default()
    };
    let slots = discover_installed(&fake, &fake).unwrap();
    let report = remove_installed(&fake, &fake, &slots, ExecutionMode::Real);
    assert!(report.error.is_none() && report.removed.len() == 3);
    // The entry without a partition first, then lowest offset first.
    assert_eq!(*fake.log.lock().unwrap(), ["entry8", "entry4", "part6", "entry3", "part5"]);
}

#[test]
fn data_partition_is_paired_and_removed_before_its_fat32_partition() {
    // Slot a: FAT32 part 5 at LBA 8192, data part 6 right below it (LBA 8192 - 2048).
    // Slot b: FAT32 part 7 at LBA 2048 (the lowest), no data partition.
    let data = part(6, "gd", 8192 - 2048);
    let fake = Fake {
        entries: vec![found(3, "NoFlash: kubuntu", "g1", 5, 8192), found(4, "NoFlash: mint", "g2", 7, 2048)],
        partitions: vec![part(5, "g1", 8192), part(7, "g2", 2048)],
        data: vec![data],
        ..Fake::default()
    };
    let slots = discover_installed(&fake, &fake).unwrap();
    assert_eq!(slots.len(), 2);
    assert_eq!(slots[0].data_partition.as_ref().unwrap().partition_number, 6);
    assert!(slots[1].data_partition.is_none());
    let report = remove_installed(&fake, &fake, &slots, ExecutionMode::Real);
    assert!(report.error.is_none() && report.removed.len() == 2);
    // Slot b is nearest the system volume; then slot a's data partition, then its FAT32 partition.
    assert_eq!(*fake.log.lock().unwrap(), ["entry4", "part7", "entry3", "part6", "part5"]);
}

#[test]
fn defaults_find_nothing() {
    struct Nothing;
    impl BootManager for Nothing {
        fn is_uefi(&self) -> Result<bool> {
            Ok(true)
        }
        fn secure_boot(&self) -> Result<SecureBootState> {
            Err(Error::Cancelled)
        }
        fn add_entry(&self, _: &PreparedPartition, _: &str, _: ExecutionMode) -> Result<BootEntry> {
            unreachable!()
        }
        fn set_boot_next(&self, _: &BootEntry, _: ExecutionMode) -> Result<()> {
            unreachable!()
        }
        fn remove_entry(&self, _: &BootEntry, _: ExecutionMode) -> Result<()> {
            unreachable!()
        }
    }
    assert!(discover_installed(&Nothing, &Fake::default()).unwrap().is_empty());
}
