//! Disks and partitions. Implementations live in `noflash-disk`.

use std::path::PathBuf;

use crate::iso::IsoImage;
use crate::progress::{CancelToken, ProgressSink};
use crate::{ExecutionMode, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeInfo {
    pub disk_number: u32,
    pub partition_number: u32,
    pub drive_letter: Option<char>,
    pub label: Option<String>,
    pub filesystem: Option<String>,
    pub size_bytes: u64,
    pub free_bytes: u64,
    /// The largest size Windows will let this volume shrink by.
    pub max_shrink_bytes: Option<u64>,
    pub bitlocker_on: bool,
    pub is_system: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartitionStyle {
    Gpt,
    Mbr,
}

/// Most images one install can take: one partition and one boot entry each.
pub const MAX_SLOTS: usize = 4;

/// Label prefix of the NTFS data partitions NoFlash creates: "NOFLASH-DATA", "NOFLASH-DATA2"...
/// Discovery after a restart recognises a data partition by it.
pub const DATA_LABEL_PREFIX: &str = "NOFLASH-DATA";

/// The second partition of a slot: NTFS, for files of 4 GiB or more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataPlan {
    /// Size of the NTFS partition.
    pub bytes: u64,
    /// Its label, unique within one install (see [`DATA_LABEL_PREFIX`]).
    pub label: String,
}

/// One image and the partition it gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsoSlot {
    pub iso: IsoImage,
    /// Short name for the user and the boot entry ("NoFlash: <name>").
    pub name: String,
    /// Size of the new FAT32 partition.
    pub partition_bytes: u64,
    /// Label of the new partition. Unique within one install: the ISO's own label
    /// when it is valid and not taken, otherwise "NOFLASH" (one image) or "NOFLASH1", "NOFLASH2"...
    pub label: String,
    /// An extra NTFS partition for files FAT32 cannot store, created right below the FAT32 one.
    pub data: Option<DataPlan>,
}

impl IsoSlot {
    /// What this slot takes from the system volume: the FAT32 partition and the data partition.
    pub fn total_bytes(&self) -> u64 {
        self.partition_bytes + self.data.as_ref().map_or(0, |d| d.bytes)
    }
}

/// What NoFlash is about to do, shown to the user before anything changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPlan {
    /// One slot per image, in creation order (1..=[`MAX_SLOTS`]).
    pub slots: Vec<IsoSlot>,
    /// Index of the slot the computer starts at the next restart.
    pub boot_first: usize,
    pub source_volume: VolumeInfo,
    pub partition_style: PartitionStyle,
    /// BitLocker is on for the source volume: protection is suspended for one
    /// restart right before the boot step, so Windows does not ask for the recovery key.
    pub suspend_bitlocker: bool,
    pub mode: ExecutionMode,
}

impl InstallPlan {
    /// How much the source volume shrinks in total.
    pub fn total_bytes(&self) -> u64 {
        self.slots.iter().map(IsoSlot::total_bytes).sum()
    }
}

/// The partition NoFlash created and filled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedPartition {
    pub disk_number: u32,
    pub partition_number: u32,
    /// Where the partition is mounted while files are copied.
    pub mount_path: PathBuf,
    /// GPT partition GUID, needed to point a boot entry at it.
    pub partition_guid: Option<String>,
    pub label: String,
    /// Start of the partition on the disk, in bytes.
    pub offset_bytes: u64,
    pub size_bytes: u64,
    /// Logical sector size of the disk (usually 512).
    pub sector_size: u32,
    /// The mode the partition was prepared in. In `DryRun` nothing exists on
    /// disk, and later steps (extract, boot) must not write anything either.
    pub mode: ExecutionMode,
}

/// Prepares space for the installer. Every method must honour `ExecutionMode::DryRun`.
pub trait DiskManager: Send + Sync {
    /// The volume Windows runs from (usually C:).
    fn system_volume(&self) -> Result<VolumeInfo>;

    /// Checks the system (admin rights, BitLocker, free space, FAT32 limits)
    /// and builds a plan for one partition per image. Changes nothing.
    fn plan(&self, isos: &[IsoImage], mode: ExecutionMode) -> Result<InstallPlan>;

    /// Shrinks the source volume by the size of the FAT32 partition of `plan.slots[slot]`,
    /// creates and formats it and mounts it. Does not copy files. Called once per slot,
    /// in order: each partition is created right below the previous one.
    fn prepare(
        &self,
        plan: &InstallPlan,
        slot: usize,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PreparedPartition>;

    /// Only for a slot with `data`: shrinks the source volume by the data partition's size
    /// and creates, formats (NTFS) and mounts it right below the FAT32 partition of the same
    /// slot, so call it right after `prepare` for that slot. Does not copy files.
    fn prepare_data(
        &self,
        _plan: &InstallPlan,
        _slot: usize,
        _progress: &dyn ProgressSink,
        _cancel: &CancelToken,
    ) -> Result<PreparedPartition> {
        Err(crate::Error::Unsupported(
            "this platform cannot create the NTFS partition that an image with a file of 4 GiB or more needs".into(),
        ))
    }

    /// Finds the NTFS data partition NoFlash created for the FAT32 partition `fat`: the one
    /// that ends where `fat` begins and carries a [`DATA_LABEL_PREFIX`] label. Read-only.
    /// `None` when the slot has none.
    fn find_data_partition(&self, _fat: &PreparedPartition) -> Result<Option<PreparedPartition>> {
        Ok(None)
    }

    /// Suspends BitLocker on the system volume for exactly one restart, so the
    /// boot configuration change does not trigger the recovery-key prompt.
    /// Protection resumes by itself after that restart. Does nothing in `DryRun`.
    fn suspend_bitlocker_once(&self, mode: ExecutionMode) -> Result<()>;

    /// Undo: deletes the NoFlash partition and gives the space back to the source volume.
    /// With several partitions, remove the one nearest the end of the disk first
    /// (see [`crate::pipeline::remove_installed`]), so the freed space is always next to the volume.
    fn remove(&self, partition: &PreparedPartition, mode: ExecutionMode) -> Result<()>;

    /// Looks up an existing partition by its GPT GUID (text, with or without braces), as a
    /// partition that `remove` accepts. Read-only. `None` when there is no such partition.
    fn find_partition(&self, _guid: &str) -> Result<Option<PreparedPartition>> {
        Ok(None)
    }

    /// NoFlash partitions that are not in `known` (by GUID) and that NoFlash can recognise
    /// as its own without a boot entry. Read-only. Not every platform can tell.
    fn find_orphans(&self, _known: &[PreparedPartition]) -> Result<Vec<PreparedPartition>> {
        Ok(Vec::new())
    }

    /// Called once per partition after its files are copied, before the boot entries are
    /// written. Lets the platform release the partition (Linux unmounts it). Does nothing
    /// in `DryRun`.
    fn finish_partition(&self, _partition: &PreparedPartition, _mode: ExecutionMode) -> Result<()> {
        Ok(())
    }
}
