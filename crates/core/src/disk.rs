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

/// What NoFlash is about to do, shown to the user before anything changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPlan {
    pub iso: IsoImage,
    pub source_volume: VolumeInfo,
    pub partition_style: PartitionStyle,
    /// Size of the new FAT32 partition.
    pub new_partition_bytes: u64,
    /// Label of the new partition, such as "NOFLASH".
    pub label: String,
    /// BitLocker is on for the source volume: protection is suspended for one
    /// restart right before the boot step, so Windows does not ask for the recovery key.
    pub suspend_bitlocker: bool,
    pub mode: ExecutionMode,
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
    /// and builds a plan. Changes nothing.
    fn plan(&self, iso: &IsoImage, mode: ExecutionMode) -> Result<InstallPlan>;

    /// Shrinks the source volume, creates and formats the FAT32 partition
    /// and mounts it. Does not copy files.
    fn prepare(
        &self,
        plan: &InstallPlan,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PreparedPartition>;

    /// Suspends BitLocker on the system volume for exactly one restart, so the
    /// boot configuration change does not trigger the recovery-key prompt.
    /// Protection resumes by itself after that restart. Does nothing in `DryRun`.
    fn suspend_bitlocker_once(&self, mode: ExecutionMode) -> Result<()>;

    /// Undo: deletes the NoFlash partition and gives the space back to the source volume.
    fn remove(&self, partition: &PreparedPartition, mode: ExecutionMode) -> Result<()>;
}
